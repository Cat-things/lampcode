//! Which model answers. A chat uses one model or a fallback chain: when a step is rate limited,
//! failing, or at its spend cap, the same request goes to the next one, with the whole context.

use crate::agent::turn::{Partial, SessionEvent, stream_reply, turn_cost};
use crate::providers::ratelimit::RateLimitTracker;
use crate::providers::{ChatRequest, Provider, ProviderError};
use crate::storage::{Db, ModelRef, SpendCap, StorageError};
use age::secrecy::{ExposeSecret, SecretString};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// One model that can answer, ready to call.
pub struct Step {
    pub provider: Box<dyn Provider>,
    /// Shown on approval cards and in notes.
    pub provider_name: String,
    pub model: ModelRef,
    /// USD per 1M tokens (in, out) when known, for cost when the provider doesn't report it.
    pub prices: Option<(f64, f64)>,
    /// The provider key, so an error that echoes it back is scrubbed even when the key has no
    /// recognisable shape (see `ProviderError::display_scrubbed`).
    pub secret: Option<SecretString>,
}

impl Step {
    pub fn error_text(&self, e: &ProviderError) -> String {
        e.display_scrubbed(self.secret.as_ref().map(|k| k.expose_secret()))
    }
}

pub struct Route {
    /// What the user picked: a model, or a chain. Stored as the chat's model.
    pub selected: ModelRef,
    steps: Vec<Step>,
    limits: Arc<RateLimitTracker>,
    caps: BTreeMap<String, SpendCap>,
    /// The step that answered last, so a switch is announced once.
    current: Mutex<usize>,
}

/// What came back from the step that answered (or failed last).
pub(crate) struct Reply<'a> {
    pub step: &'a Step,
    pub message_id: String,
    pub partial: Partial,
    pub outcome: Result<String, ProviderError>,
}

impl Route {
    /// `steps` must not be empty.
    pub fn new(
        selected: ModelRef,
        steps: Vec<Step>,
        limits: Arc<RateLimitTracker>,
        caps: BTreeMap<String, SpendCap>,
    ) -> Self {
        assert!(!steps.is_empty(), "a route needs a step");
        Self {
            selected,
            steps,
            limits,
            caps,
            current: Mutex::new(0),
        }
    }

    /// Just this model, no caps (tests and one-off calls).
    pub fn single(step: Step) -> Self {
        Self::new(step.model.clone(), vec![step], Arc::default(), BTreeMap::new())
    }

    /// Every provider the conversation may be sent to, for approval cards: a secret file the user
    /// approves can reach any step of a chain.
    pub fn provider_names(&self) -> String {
        let mut names: Vec<&str> = Vec::new();
        for s in &self.steps {
            if !names.contains(&s.provider_name.as_str()) {
                names.push(&s.provider_name);
            }
        }
        match names.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
            _ => names.concat(),
        }
    }

    /// Ask the first step that can answer. The request is built per step, because the model id
    /// differs. An answer cut off by a failure is dropped and the next step starts over.
    pub(crate) async fn reply(
        &self,
        db: &Db,
        session_id: &str,
        cancel: &CancellationToken,
        request: impl Fn(&Step) -> ChatRequest,
        emit: &(dyn Fn(SessionEvent) + Send + Sync),
    ) -> Result<Reply<'_>, StorageError> {
        let chain = self.steps.len() > 1;
        // Why steps were passed over, by index.
        let mut passed: BTreeMap<usize, String> = BTreeMap::new();
        let mut failed: Option<Reply<'_>> = None;
        for (i, step) in self.steps.iter().enumerate() {
            let capped = db.caps_hit(&self.caps).await?.remove(&step.model.provider_id);
            let cooling = if chain {
                self.limits.cooling_secs(&step.model)
            } else {
                None
            };
            if let Some(why) = capped.or_else(|| cooling.map(|s| format!("resting for {}", short_secs(s)))) {
                passed.insert(i, why);
                continue;
            }
            self.announce(i, &passed, emit);
            let message_id = uuid::Uuid::new_v4().to_string();
            emit(SessionEvent::Started {
                message_id: message_id.clone(),
                model: step.model.clone(),
            });
            let watch = |ev: SessionEvent| {
                if let SessionEvent::RateLimit { info, .. } = &ev {
                    self.limits.observe(&step.model, info);
                }
                emit(ev);
            };
            let (partial, outcome) = stream_reply(
                step.provider.as_ref(),
                request(step),
                cancel.clone(),
                &step.model.provider_id,
                &watch,
            )
            .await;
            let reply = Reply {
                step,
                message_id,
                partial,
                outcome,
            };
            let Err(e) = &reply.outcome else { return Ok(reply) };
            self.limits.failed(&step.model, e);
            if !e.can_fall_back() || cancel.is_cancelled() {
                return Ok(reply);
            }
            passed.insert(i, reason(e));
            // The dropped answer still cost something.
            if chain && let Some(u) = &reply.partial.usage {
                db.record_spend(
                    &step.model.provider_id,
                    &step.model.model_id,
                    Some(session_id),
                    u,
                    turn_cost(u, step.prices),
                )
                .await?;
            }
            failed = Some(reply);
        }
        if let Some(mut reply) = failed {
            if chain {
                // Nothing of the partial answer is kept: its usage is already counted.
                reply.partial = Partial::default();
                reply.outcome = Err(ProviderError::Other(self.exhausted(&passed)));
            }
            return Ok(reply);
        }
        Ok(Reply {
            step: &self.steps[0],
            message_id: uuid::Uuid::new_v4().to_string(),
            partial: Partial::default(),
            outcome: Err(ProviderError::Other(self.exhausted(&passed))),
        })
    }

    fn announce(&self, to: usize, passed: &BTreeMap<usize, String>, emit: &(dyn Fn(SessionEvent) + Send + Sync)) {
        let from = std::mem::replace(&mut *self.current.lock().unwrap(), to);
        if from != to {
            emit(SessionEvent::ModelSwitched {
                from: self.steps[from].model.clone(),
                to: self.steps[to].model.clone(),
                reason: passed
                    .get(&from)
                    .map(|why| format!("{} {why}", self.steps[from].provider_name))
                    .unwrap_or_else(|| format!("{} is available again", self.steps[to].provider_name)),
            });
        }
    }

    fn exhausted(&self, passed: &BTreeMap<usize, String>) -> String {
        let why = |i: usize| passed.get(&i).map(String::as_str).unwrap_or("not tried");
        if self.steps.len() == 1 {
            return format!(
                "{}: {}. Raise the cap on the Providers page or pick another model.",
                self.steps[0].provider_name,
                why(0)
            );
        }
        let list: Vec<String> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{} on {} ({})", s.model.model_id, s.provider_name, why(i)))
            .collect();
        format!("No model in this chain can answer right now: {}.", list.join("; "))
    }
}

fn reason(e: &ProviderError) -> String {
    match e {
        ProviderError::RateLimited { .. } => "rate limited".into(),
        ProviderError::Server { status, .. } => format!("error {status}"),
        ProviderError::Timeout => "timed out".into(),
        _ => "unreachable".into(),
    }
}

fn short_secs(s: u64) -> String {
    match s {
        0..=99 => format!("{s}s"),
        100..=5999 => format!("{}m", s.div_ceil(60)),
        _ => format!("{}h", s.div_ceil(3600)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{EventStream, ModelInfo};

    struct Never;
    #[async_trait::async_trait]
    impl Provider for Never {
        async fn chat_stream(&self, _: ChatRequest, _: CancellationToken) -> Result<EventStream, ProviderError> {
            Err(ProviderError::Timeout)
        }
        async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
            Ok(vec![])
        }
    }

    #[test]
    fn approval_cards_name_every_provider_a_chain_can_reach() {
        let step = |name: &str| Step {
            provider: Box::new(Never),
            provider_name: name.into(),
            model: ModelRef {
                provider_id: name.into(),
                model_id: "m".into(),
            },
            prices: None,
            secret: None,
        };
        let names = |l: &[&str]| {
            let steps: Vec<Step> = l.iter().map(|n| step(n)).collect();
            Route::new(steps[0].model.clone(), steps, Arc::default(), BTreeMap::new()).provider_names()
        };
        assert_eq!(names(&["Groq"]), "Groq");
        assert_eq!(
            names(&["Groq", "OpenRouter", "Groq", "Ollama"]),
            "Groq, OpenRouter or Ollama"
        );
    }
}
