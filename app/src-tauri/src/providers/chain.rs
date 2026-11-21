//! Fallback chains: the data type and validation at save time. The fallback runtime that walks
//! a chain arrives with the agent core; this module only decides whether a chain may be saved.
//!
//! What validation can know: LampCode itself must not be a step, an agent backend must not
//! appear twice (it could route back into the same chain), and a provider must not point at one
//! of LampCode's own inbound endpoints (registered by whatever exposes them, such as an MCP
//! export). What it cannot know: whether an external agent CLI is configured, in its own files,
//! to call back into LampCode. The runtime hop counter (`agent::hop`) is the backstop for that.

use crate::providers::adapters::agent_cli::PROVIDER_PREFIX;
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
