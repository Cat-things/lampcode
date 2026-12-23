//! One chat turn: store the user message, stream the model's answer to the UI,
//! store the answer with usage and cost.

use crate::agent::compact::{self, ContextInfo};
use crate::agent::hop::CeptionKind;
use crate::agent::instructions;
use crate::agent::prompt::{wrap_result, wrap_untrusted};
use crate::agent::route::{Reply, Route, Step};
use crate::media::MediaStore;
use crate::providers::{
    ChatEvent, ChatMessage, ChatRequest, ImageData, Provider, ProviderError, RateLimitInfo, Role, ToolCall, Usage,
};
use crate::storage::sessions::{Attachment, StoredMessage};
use crate::storage::{Db, ModelRef};
use base64::Engine;
use futures_util::StreamExt;
use serde::Serialize;
use specta::Type;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const SYSTEM_PROMPT: &str = "You are LampCode, a coding assistant running on the user's own computer. \
Be direct and concise. Use Markdown, and fenced code blocks with a language tag for code.";

/// Streamed to the frontend while a turn runs.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SessionEvent {
    UserSaved {
        message: StoredMessage,
    },
    Started {
        message_id: String,
        model: ModelRef,
    },
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    Usage {
        usage: Usage,
    },
    RateLimit {
        provider_id: String,
        info: RateLimitInfo,
    },
    /// A chain moved on to another model. `reason` says why, naming the provider.
    ModelSwitched {
        from: ModelRef,
        to: ModelRef,
        reason: String,
    },
    Finished {
        message: StoredMessage,
        stop_reason: String,
    },
    Error {
        message: String,
        saved: Option<StoredMessage>,
    },
    /// The recursion guard stopped the request: the UI shows the Provider-ception card.
    ProviderCeption {
        kind: CeptionKind,
        hops: u32,
    },
    /// An agent step ended with tool calls; the turn goes on.
    StepSaved {
        message: StoredMessage,
    },
    ToolStarted {
        call_id: String,
        name: String,
    },
    /// Live output of a running tool (shell).
    ToolOutput {
        call_id: String,
        text: String,
    },
    ToolResult {
        message: StoredMessage,
    },
    ApprovalRequested {
        request: crate::agent::permissions::ApprovalReq,
    },
    ApprovalResolved {
        id: String,
    },
    /// An MCP server's tools are missing from this turn.
    McpFailed {
        server: String,
        message: String,
    },
    /// How full the context window is.
    Context {
        info: ContextInfo,
    },
    /// The older messages are being summarised.
    Compacting,
    /// Summarising failed; the turn goes on with the full history.
    CompactFailed {
        message: String,
    },
    /// Steering messages the turn ended without delivering.
    SteerReturned {
        texts: Vec<String>,
    },
    /// The agent replaced its todo list.
    Todos {
        todos: Vec<crate::tools::todo::Todo>,
    },
    /// The agent changed these files (keys relative to the project); a checkpoint holds their
    /// earlier contents.
    FilesChanged {
        paths: Vec<String>,
    },
}

pub struct TurnInput<'a> {
    pub db: &'a Db,
    pub route: Route,
    pub session_id: &'a str,
    pub user_text: String,
    pub attachments: Vec<Attachment>,
    /// Where attached images are kept.
    pub files: Option<Arc<MediaStore>>,
    /// The folder with the global memory file.
    pub global_dir: Option<PathBuf>,
    pub cancel: CancellationToken,
}

/// Stored messages as the model gets them. Images are read from `files`.
pub(crate) fn history(stored: &[StoredMessage], session_id: &str, files: Option<&MediaStore>) -> Vec<ChatMessage> {
    stored
        .iter()
        // Failed turns with no text would only confuse the model.
        .filter(|m| !(m.role == Role::Assistant && m.content.is_empty() && m.tool_calls.is_empty()))
        .map(|m| {
            let mut content = match (&m.role, &m.tool) {
                (Role::Tool, Some(t)) => wrap_result(&t.name, t.is_error, &m.content),
                (Role::Tool, None) => wrap_untrusted("tool", false, &m.content),
                _ => m.content.clone(),
            };
            let mut images = Vec::new();
            for a in &m.attachments {
                match a {
                    Attachment::Text { name, text, truncated } => {
                        let cut = if *truncated { " (only the start)" } else { "" };
                        content.push_str(&format!(
                            "\n\nAttached file {name}{cut}:\n{}",
                            wrap_untrusted("attachment", false, text)
                        ));
                    }
                    Attachment::Image { name, file } => match files.map(|f| f.read(session_id, file)) {
                        Some(Ok((bytes, mime))) => images.push(ImageData {
                            mime: mime.into(),
                            data: base64::engine::general_purpose::STANDARD.encode(bytes),
                        }),
                        _ => content.push_str(&format!("\n\n[The attached image {name} is no longer available.]")),
                    },
                }
            }
            // Several APIs refuse an empty text part next to an image.
            if content.trim().is_empty() && !images.is_empty() {
                content = "(see the attached image)".into();
            }
            ChatMessage {
                role: m.role,
                content,
                reasoning: m.reasoning.clone(),
                tool_calls: m.tool_calls.clone(),
                tool_call_id: m.tool_call_id.clone(),
                images,
            }
        })
        .collect()
}

/// The user's message the way it was saved and the model gets it: without the keys in it.
fn as_stored(mut m: StoredMessage) -> StoredMessage {
    m.content = crate::security::redact(&m.content).into_owned();
    m
}

/// The guard (or another check) refused to start this turn. The user's message is still saved,
/// so the transcript and the composer's text are not lost.
pub async fn record_refused(
    db: &Db,
    session_id: &str,
    user_text: &str,
    emit: &(dyn Fn(SessionEvent) + Send + Sync),
) -> Result<(), String> {
    let err = |e: crate::storage::StorageError| crate::security::redact(&e.to_string()).into_owned();
    let session = db.session(session_id).await.map_err(err)?.ok_or("session not found")?;
    if session.title.is_empty() {
        let title: String = user_text.lines().next().unwrap_or("").chars().take(60).collect();
        db.rename_session(session_id, &title).await.map_err(err)?;
    }
    let user = db
        .append_message(session_id, StoredMessage::new(Role::User, user_text))
        .await
        .map_err(err)?;
    emit(SessionEvent::UserSaved {
        message: as_stored(user),
    });
    Ok(())
}

/// Stream one model reply to the UI. Returns what arrived and how the stream ended.
pub(crate) async fn stream_reply(
    provider: &dyn Provider,
    req: ChatRequest,
    cancel: CancellationToken,
    provider_id: &str,
    emit: &(dyn Fn(SessionEvent) + Send + Sync),
) -> (Partial, Result<String, ProviderError>) {
    let mut p = Partial::default();
    let outcome: Result<String, ProviderError> = async {
        let mut stream = provider.chat_stream(req, cancel).await?;
        let mut stop = String::from("eof");
        while let Some(ev) = stream.next().await {
            match ev? {
                ChatEvent::TextDelta(t) => {
                    p.text.push_str(&t);
                    emit(SessionEvent::TextDelta { text: t });
                }
                ChatEvent::ReasoningDelta(t) => {
                    p.reasoning.push_str(&t);
                    emit(SessionEvent::ReasoningDelta { text: t });
                }
                ChatEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    args_delta,
                } => {
                    let c = p.calls.entry(index).or_insert_with(|| ToolCall {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                    if let Some(id) = id {
                        c.id = id;
                    }
                    if let Some(n) = name {
                        c.name = n;
                    }
                    c.arguments.push_str(&args_delta);
                }
                ChatEvent::Usage(u) => {
                    p.usage = Some(u);
                    emit(SessionEvent::Usage { usage: u });
                }
                ChatEvent::RateLimit(info) => {
                    emit(SessionEvent::RateLimit {
                        provider_id: provider_id.to_string(),
                        info,
                    });
                }
                ChatEvent::Done { stop_reason } => {
                    stop = stop_reason;
                    break;
                }
            }
        }
        Ok(stop)
    }
    .await;

    (p, outcome)
}

pub fn turn_cost(usage: &Usage, prices: Option<(f64, f64)>) -> Option<f64> {
    usage
        .cost
        .or_else(|| prices.map(|(i, o)| (usage.input as f64 * i + usage.output as f64 * o) / 1_000_000.0))
}

#[derive(Default)]
pub(crate) struct Partial {
    pub text: String,
    pub reasoning: String,
    pub calls: BTreeMap<u32, ToolCall>,
    pub usage: Option<Usage>,
}

/// Store the user's message (naming the session after its first line and recording the model),
/// then tell the UI. Shared by plain chat turns and agent turns.
pub(crate) async fn save_user(
    db: &Db,
    session_id: &str,
    model: &ModelRef,
    user_text: &str,
    attachments: &[Attachment],
    emit: &(dyn Fn(SessionEvent) + Send + Sync),
) -> Result<StoredMessage, String> {
    let err = |e: crate::storage::StorageError| crate::security::redact(&e.to_string()).into_owned();
    let session = db.session(session_id).await.map_err(err)?.ok_or("session not found")?;
    if session.title.is_empty() {
        let first = user_text.trim().lines().next().unwrap_or("");
        let named = attachments.first().map_or("", |a| a.name());
        let title: String = if first.is_empty() { named } else { first }.chars().take(60).collect();
        db.rename_session(session_id, &title).await.map_err(err)?;
    }
    if session.model.as_ref() != Some(model) {
        db.set_session_model(session_id, model).await.map_err(err)?;
    }
    let user = db
        .append_message(
            session_id,
            StoredMessage {
                attachments: attachments.to_vec(),
                ..StoredMessage::new(Role::User, user_text)
            },
        )
        .await
        .map_err(err)?;
    let user = as_stored(user);
    emit(SessionEvent::UserSaved { message: user.clone() });
    Ok(user)
}

/// Run one turn. Returns the stored assistant message. Errors and
/// cancellation still store whatever text arrived, marked with `error`.
pub async fn run_turn(
    input: TurnInput<'_>,
    emit: &(dyn Fn(SessionEvent) + Send + Sync),
) -> Result<StoredMessage, String> {
    let db = input.db;
    let err = |e: crate::storage::StorageError| crate::security::redact(&e.to_string()).into_owned();
    save_user(
        db,
        input.session_id,
        &input.route.selected,
        &input.user_text,
        &input.attachments,
        emit,
    )
    .await?;
    let memory = instructions::global_memory(input.global_dir.as_deref(), usize::MAX);
    let system = format!("{SYSTEM_PROMPT}{}", instructions::section(memory.as_slice()));
    let (view, needed) = compact::prepare(
        db,
        input.session_id,
        &input.route,
        compact::tokens(&system),
        &mut false,
        &input.cancel,
        emit,
    )
    .await?;
    let messages = view.chat(input.session_id, input.files.as_deref());
    let request = |step: &Step| ChatRequest {
        model: step.model.model_id.clone(),
        system: Some(system.clone()),
        messages: step.visible(&messages),
        max_tokens: None,
        temperature: None,
        tools: vec![],
    };
    let Reply {
        step,
        message_id,
        partial: p,
        outcome,
    } = input
        .route
        .reply(db, input.session_id, needed, &input.cancel, request, emit)
        .await
        .map_err(err)?;
    let cost = p.usage.as_ref().and_then(|u| turn_cost(u, step.prices));
    let mut stored = StoredMessage {
        id: message_id,
        role: Role::Assistant,
        content: p.text,
        reasoning: (!p.reasoning.is_empty()).then_some(p.reasoning),
        tool_calls: p.calls.into_values().collect(),
        tool_call_id: None,
        model: Some(step.model.clone()),
        usage: p.usage,
        cost,
        error: None,
        tool: None,
        attachments: vec![],
        created_at: 0,
    };
    match outcome {
        Ok(stop) => {
            let saved = db.append_message(input.session_id, stored).await.map_err(err)?;
            if let Some(u) = &saved.usage {
                db.record_spend(
                    &step.model.provider_id,
                    &step.model.model_id,
                    Some(input.session_id),
                    u,
                    saved.cost,
                )
                .await
                .map_err(err)?;
            }
            compact::report(db, input.session_id, &input.route, compact::tokens(&system), emit).await?;
            emit(SessionEvent::Finished {
                message: saved.clone(),
                stop_reason: stop,
            });
            Ok(saved)
        }
        Err(ProviderError::Ception(c)) => {
            emit(SessionEvent::ProviderCeption {
                kind: c.kind,
                hops: c.hops,
            });
            Err(ProviderError::Ception(c).display_redacted())
        }
        Err(e) => {
            let msg = step.error_text(&e);
            stored.error = Some(msg.clone());
            // Keep what arrived so the transcript matches what the user saw.
            let saved = if stored.content.is_empty() && stored.reasoning.is_none() {
                None
            } else {
                Some(db.append_message(input.session_id, stored).await.map_err(err)?)
            };
            emit(SessionEvent::Error {
                message: msg.clone(),
                saved,
            });
            Err(msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_prefers_provider_value() {
        let u = Usage {
            input: 1_000_000,
            output: 500_000,
            cached: 0,
            cost: None,
        };
        assert_eq!(turn_cost(&u, Some((1.0, 4.0))), Some(3.0));
        assert_eq!(
            turn_cost(&Usage { cost: Some(0.01), ..u }, Some((1.0, 4.0))),
            Some(0.01)
        );
        assert_eq!(turn_cost(&u, None), None);
    }

    #[test]
    fn empty_failed_turns_are_left_out_of_history() {
        let mk = |role, text: &str| StoredMessage::new(role, text);
        let h = history(
            &[mk(Role::User, "a"), mk(Role::Assistant, ""), mk(Role::User, "b")],
            "s",
            None,
        );
        assert_eq!(h.len(), 2);
    }
}
