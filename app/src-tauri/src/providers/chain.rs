//! Fallback chains: the data type, the built-in free chain and validation at save time.
//! `agent::route` walks a chain; this module decides what is in one and whether it may be saved.
//!
//! What validation can know: LampCode itself must not be a step, an agent backend must not
//! appear twice (it could route back into the same chain), and a provider must not point at one
//! of LampCode's own inbound endpoints (registered by whatever exposes them, such as an MCP
//! export). What it cannot know: whether an external agent CLI is configured, in its own files,
//! to call back into LampCode. The runtime hop counter (`agent::hop`) is the backstop for that.

use crate::providers::adapters::agent_cli::PROVIDER_PREFIX;
use crate::providers::catalog::ModelEntry;
use crate::storage::ModelRef;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashSet;

/// Provider id that stands for LampCode itself.
pub const SELF_ID: &str = "lampcode";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Chain {
    pub name: String,
    pub steps: Vec<ModelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChainError {
    #[error("step {} would route back into this chain: {reason}", step + 1)]
    SelfRouting { step: usize, reason: String },
    #[error("a chain needs at least one step")]
    Empty,
}

/// Looks up the base URL of a provider id.
pub type BaseUrlLookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct ChainContext {
    /// `host:port` of every endpoint LampCode itself serves.
    pub lampcode_endpoints: Vec<String>,
    /// Base URL of a provider id, when known.
    pub base_url_of: BaseUrlLookup,
}

impl Default for ChainContext {
    fn default() -> Self {
        Self {
            lampcode_endpoints: vec![],
            base_url_of: Box::new(|_| None),
        }
    }
}

pub fn validate(chain: &Chain) -> Result<(), ChainError> {
    validate_with(chain, &ChainContext::default())
}

/// Provider id of a chain picked as the model of a chat; the model id is the chain's name.
pub const CHAIN_PROVIDER: &str = "chain";
/// The built-in chain, computed from the free models of the providers that are set up.
pub const FREE_DEFAULT: &str = "free-default";
const FREE_PER_PROVIDER: usize = 2;
const FREE_STEPS: usize = 8;

/// Build the free chain. `providers` holds each ready provider's models, in the user's order;
/// `local` ones go last. Only a listed price of zero counts as free: a free tier with priced
/// models could bill a paid account.
pub fn free_default(providers: Vec<(bool, Vec<ModelEntry>)>) -> Chain {
    let pick = |local: bool, mut models: Vec<ModelEntry>| -> Vec<ModelRef> {
        let live = models.iter().any(|m| m.live);
        models.retain(|m| {
            m.price_in == Some(0.0)
                && m.price_out == Some(0.0)
                && m.text_output()
                // A provider that listed its models no longer serves the ones it left out.
                && (m.live || !live)
                && if local { m.live } else { m.tools == Some(true) }
        });
        models.sort_by(|a, b| {
            (b.context, &b.released)
                .cmp(&(a.context, &a.released))
                .then_with(|| a.id.cmp(&b.id))
        });
        models
            .into_iter()
            .take(FREE_PER_PROVIDER)
            .map(|m| ModelRef {
                provider_id: m.provider_id,
                model_id: m.id,
            })
            .collect()
    };
    let (local, remote): (Vec<_>, Vec<_>) = providers.into_iter().partition(|(local, _)| *local);
    let mut steps = Vec::new();
    for group in [remote, local] {
        let picks: Vec<Vec<ModelRef>> = group.into_iter().map(|(l, m)| pick(l, m)).collect();
        // One model of every provider first, then the second ones.
        for i in 0..FREE_PER_PROVIDER {
            steps.extend(picks.iter().filter_map(|p| p.get(i).cloned()));
        }
    }
    steps.truncate(FREE_STEPS);
    Chain {
        name: FREE_DEFAULT.into(),
        steps,
    }
}

/// Checks that only matter when saving: the name, and steps a chain can not run.
pub fn check_savable(chain: &Chain) -> Result<(), String> {
    let name = chain.name.as_str();
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    if name.is_empty() || name.len() > 40 || !name.chars().all(ok) {
        return Err("Name the chain with letters, digits, dashes, dots or underscores (40 at most).".into());
    }
    if name == FREE_DEFAULT {
        return Err(format!("{FREE_DEFAULT} is the built-in chain. Pick another name."));
    }
    let mut seen = HashSet::new();
    for s in &chain.steps {
        if s.provider_id == CHAIN_PROVIDER {
            return Err("A chain can't contain another chain.".into());
        }
        if s.provider_id.starts_with(PROVIDER_PREFIX) {
            return Err("An agent CLI can't be a chain step: it runs its own tools with its own permissions.".into());
        }
        if !seen.insert(s) {
            return Err(format!("{} is in the chain twice.", s.model_id));
        }
    }
    Ok(())
}

fn host_port(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    Some(match u.port_or_known_default() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    })
}

pub fn validate_with(chain: &Chain, ctx: &ChainContext) -> Result<(), ChainError> {
    if chain.steps.is_empty() {
        return Err(ChainError::Empty);
    }
    let own: HashSet<String> = ctx.lampcode_endpoints.iter().map(|e| e.to_ascii_lowercase()).collect();
    let mut agents = HashSet::new();
    for (i, s) in chain.steps.iter().enumerate() {
        let id = s.provider_id.as_str();
        let bad = |reason: &str| ChainError::SelfRouting {
            step: i,
            reason: reason.into(),
        };
        let agent = id.strip_prefix(PROVIDER_PREFIX);
        if id == SELF_ID || agent == Some(SELF_ID) {
            return Err(bad("LampCode cannot be a step in its own chain"));
        }
        if let Some(a) = agent
            && !agents.insert(a.to_string())
        {
            return Err(bad("the same agent backend appears twice"));
        }
        if let Some(hp) = (ctx.base_url_of)(id).as_deref().and_then(host_port)
            && own.contains(&hp)
        {
            return Err(bad("its base URL is a LampCode endpoint"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(p: &str, id: &str, price: f64, context: u32, live: bool) -> ModelEntry {
        ModelEntry {
            provider_id: p.into(),
            id: id.into(),
            name: id.into(),
            price_in: Some(price),
            price_out: Some(price),
            pricing_known: true,
            free: price == 0.0,
            context: Some(context),
            tools: Some(true),
            vision: None,
            reasoning: None,
            released: None,
            live,
            output_modalities: None,
        }
    }

    #[test]
    fn the_free_chain_mixes_providers_and_puts_local_models_last() {
        let c = free_default(vec![
            (
                true,
                vec![
                    entry("ollama", "qwen", 0.0, 9, true),
                    entry("ollama", "gone", 0.0, 99, false),
                ],
            ),
            (
                false,
                vec![
                    entry("a", "small", 0.0, 10, true),
                    entry("a", "big", 0.0, 20, true),
                    entry("a", "paid", 1.0, 99, true),
                    entry("a", "retired", 0.0, 50, false),
                ],
            ),
            (false, vec![entry("b", "one", 0.0, 5, false)]),
        ]);
        let ids: Vec<&str> = c.steps.iter().map(|s| s.model_id.as_str()).collect();
        assert_eq!(ids, ["big", "one", "small", "qwen"]);
    }

    #[test]
    fn unsavable_chains() {
        let step = |p: &str| ModelRef {
            provider_id: p.into(),
            model_id: "m".into(),
        };
        let chain = |name: &str, steps: Vec<ModelRef>| Chain {
            name: name.into(),
            steps,
        };
        assert!(check_savable(&chain("free-coding", vec![step("groq"), step("ollama")])).is_ok());
        for bad in [
            chain("", vec![step("groq")]),
            chain("has space", vec![step("groq")]),
            chain(FREE_DEFAULT, vec![step("groq")]),
            chain("x", vec![step("groq"), step("groq")]),
            chain("x", vec![step("agent:claude")]),
            chain("x", vec![step(CHAIN_PROVIDER)]),
        ] {
            assert!(check_savable(&bad).is_err(), "{bad:?}");
        }
    }
}
