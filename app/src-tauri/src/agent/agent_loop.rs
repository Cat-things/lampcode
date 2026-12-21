//! The agent loop (spec 3.1): model, tool calls, permission check, run, results back, repeat
//! until the model answers without calling a tool.
//!
//! Consecutive read-only calls that need no approval run in parallel; anything that asks or
//! changes something runs in order, so an approval card always reflects what came before it.
//! Cancel is honoured while streaming, while waiting for an approval and inside every tool, and
//! every tool call left without a result gets one, so the history stays valid for the next turn.

use super::permissions::{self, ApprovalAnswer, ApprovalKind, Decision, Mode, Rules};
use super::route::{Reply, Route, Step};
use super::steer::Steering;
use super::turn::{SessionEvent, save_user, turn_cost};
use super::{compact, instructions, prompt};
use crate::media::MediaStore;
use crate::providers::{ChatRequest, ProviderError, Role, ToolCall, ToolSpec};
use crate::pty::Shells;
use crate::security::danger::DangerList;
use crate::security::guard::Guard;
use crate::storage::Db;
use crate::storage::sessions::{Attachment, StoredMessage, ToolMeta};
use crate::tools::checkpoint::{Checkpoints, path_key};
use crate::tools::{self, Effect, Tool, ToolCtx, ToolOutput};
use futures_util::future::join_all;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Model calls per user message before the loop stops and hands back to the user.
pub const MAX_STEPS: usize = 50;

/// Approval cards waiting for an answer, by approval id.
#[derive(Default)]
pub struct Approvals(Mutex<HashMap<String, oneshot::Sender<ApprovalAnswer>>>);

impl Approvals {
    fn register(&self, id: &str) -> oneshot::Receiver<ApprovalAnswer> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().unwrap().insert(id.to_string(), tx);
        rx
    }
    fn drop_pending(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }
    /// Deliver the user's answer. False when nothing is waiting under that id.
    pub fn answer(&self, id: &str, answer: ApprovalAnswer) -> bool {
        match self.0.lock().unwrap().remove(id) {
            Some(tx) => tx.send(answer).is_ok(),
            None => false,
        }
    }
}

pub struct AgentInput<'a> {
    pub db: &'a Db,
    pub route: Route,
    pub session_id: &'a str,
    pub user_text: String,
    pub attachments: Vec<Attachment>,
    /// Where attached images are kept.
    pub files: Option<Arc<MediaStore>>,
    /// The folder with the global memory file.
    pub global_dir: Option<PathBuf>,
    /// Messages the user sends while the agent works.
    pub steer: Arc<Steering>,
    pub cancel: CancellationToken,
    pub project: PathBuf,
    /// The user's additions to the sensitive file deny list.
    pub deny_patterns: Vec<String>,
    pub danger: DangerList,
    /// Environment for commands: provider keys and LampCode's own variables removed.
    pub env: Vec<(String, String)>,
    pub shells: Arc<Shells>,
    pub approvals: Arc<Approvals>,
    /// Where file changes are snapshotted before they happen.
    pub checkpoints: Arc<Checkpoints>,
    /// Image and video models the generate tools may use; `None` or empty offers no such tools.
    pub media: Option<Arc<crate::media::MediaSet>>,
    /// The connections to MCP servers, and the servers this turn may use.
    pub mcp: Option<(Arc<crate::mcp::Manager>, Vec<crate::mcp::Launch>)>,
}

/// The user message a turn answers: its checkpoint is keyed and labelled by it.
struct Turn {
    id: String,
    label: String,
}

type Emit<'a> = &'a (dyn Fn(SessionEvent) + Send + Sync);

fn store_err(e: crate::storage::StorageError) -> String {
    crate::security::redact(&e.to_string()).into_owned()
}

/// Run one user message through the agent loop.
pub async fn run_agent_turn(input: AgentInput<'_>, emit: Emit<'_>) -> Result<(), String> {
    let result = agent_turn(&input, emit).await;
    // The turn stopped before it could deliver these: the user gets them back.
    let texts = input.steer.close();
    if !texts.is_empty() {
        emit(SessionEvent::SteerReturned { texts });
    }
    result
}

/// Add steering messages to the conversation.
async fn deliver(input: &AgentInput<'_>, texts: Vec<String>, emit: Emit<'_>) -> Result<(), String> {
    for text in texts {
        save_user(input.db, input.session_id, &input.route.selected, &text, &[], emit).await?;
    }
    Ok(())
}

async fn agent_turn(input: &AgentInput<'_>, emit: Emit<'_>) -> Result<(), String> {
    let db = input.db;
    let user = save_user(
        db,
        input.session_id,
        &input.route.selected,
        &input.user_text,
        &input.attachments,
        emit,
    )
    .await?;
    let turn = Turn {
        id: user.id,
        label: user.content,
    };
    let guard = match Guard::new(&input.project, &input.deny_patterns) {
        Ok(g) => Arc::new(g),
        Err(e) => {
            emit(SessionEvent::Error {
                message: e.clone(),
                saved: None,
            });
            return Err(e);
        }
    };
    let mut all_tools = tools::builtin();
    if let Some(set) = &input.media {
        for kind in [crate::media::MediaKind::Image, crate::media::MediaKind::Video] {
            if set.available(kind) {
                all_tools.push(Arc::new(tools::media::Generate {
                    kind,
                    set: Arc::clone(set),
                }));
            }
        }
    }
    if let Some((manager, launches)) = input.mcp.as_ref().filter(|(_, l)| !l.is_empty()) {
        let (servers, failed) = tokio::select! {
            r = manager.for_turn(launches.clone()) => r,
            _ = input.cancel.cancelled() => Default::default(),
        };
        for (server, message) in failed {
            emit(SessionEvent::McpFailed { server, message });
        }
        all_tools.extend(tools::mcp::tools(&servers, input.files.clone()));
    }
    let session_id = input.session_id.to_string();
    let project_notes = instructions::section(&instructions::load(&guard, input.global_dir.as_deref()));
    let mut compact_failed = false;

    for _ in 0..MAX_STEPS {
        let mode = db
            .session(input.session_id)
            .await
            .map_err(store_err)?
            .map(|s| s.mode)
            .unwrap_or_default();
        let offered: Vec<ToolSpec> = all_tools
            .iter()
            .filter(|t| mode != Mode::Plan || t.read_only())
            .map(|t| t.spec())
            .collect();
        let system = format!("{}{project_notes}", prompt::system_prompt(guard.root(), mode));
        let overhead = compact::overhead(&system, &offered);
        let (view, needed) = compact::prepare(
            db,
            input.session_id,
            &input.route,
            overhead,
            &mut compact_failed,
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
            tools: offered.clone(),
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
            .map_err(store_err)?;
        let cost = p.usage.as_ref().and_then(|u| turn_cost(u, step.prices));
        let mut calls: Vec<ToolCall> = p.calls.into_values().collect();
        for (i, c) in calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{}_{i}", &message_id[..8]);
            }
        }
        let mut stored = StoredMessage {
            id: message_id,
            role: Role::Assistant,
            content: p.text,
            reasoning: (!p.reasoning.is_empty()).then_some(p.reasoning),
            tool_calls: calls.clone(),
            tool_call_id: None,
            model: Some(step.model.clone()),
            usage: p.usage,
            cost,
            error: None,
            tool: None,
            attachments: vec![],
            created_at: 0,
        };
        let stop = match outcome {
            Ok(stop) => stop,
            Err(ProviderError::Ception(c)) => {
                emit(SessionEvent::ProviderCeption {
                    kind: c.kind,
                    hops: c.hops,
                });
                return Err(ProviderError::Ception(c).display_redacted());
            }
            Err(e) => {
                let msg = step.error_text(&e);
                stored.error = Some(msg.clone());
                // Calls cut off mid-stream have no results; keep only the text.
                stored.tool_calls.clear();
                let saved = if stored.content.is_empty() && stored.reasoning.is_none() {
                    None
                } else {
                    Some(db.append_message(input.session_id, stored).await.map_err(store_err)?)
                };
                emit(SessionEvent::Error {
                    message: msg.clone(),
                    saved,
                });
                return Err(msg);
            }
        };
        let saved = db.append_message(input.session_id, stored).await.map_err(store_err)?;
        if let Some(u) = &saved.usage {
            db.record_spend(
                &step.model.provider_id,
                &step.model.model_id,
                Some(input.session_id),
                u,
                saved.cost,
            )
            .await
            .map_err(store_err)?;
        }
        if calls.is_empty() {
            let late = input.steer.take_or_close();
            if !late.is_empty() {
                emit(SessionEvent::StepSaved { message: saved });
                deliver(input, late, emit).await?;
                continue;
            }
            compact::report(db, input.session_id, &input.route, overhead, emit).await?;
            emit(SessionEvent::Finished {
                message: saved,
                stop_reason: stop,
            });
            return Ok(());
        }
        emit(SessionEvent::StepSaved { message: saved });

        let ctx = ToolCtx {
            guard: Arc::clone(&guard),
            cancel: input.cancel.clone(),
            shells: Arc::clone(&input.shells),
            env: Arc::new(input.env.clone()),
            on_output: Arc::new(|_| {}),
            session_id: session_id.clone(),
        };
        let results = run_calls(input, &session_id, &turn, &all_tools, &calls, &ctx, emit).await?;
        for (call, out) in calls.iter().zip(&results) {
            if call.name == "todo_write" && !out.is_error {
                let args = serde_json::from_str(&call.arguments).unwrap_or_default();
                if let Ok(todos) = tools::todo::parse_todos(&args) {
                    db.set_todos(input.session_id, &todos).await.map_err(store_err)?;
                    emit(SessionEvent::Todos { todos });
                }
            }
        }
        for out in &results {
            if let Some(spend) = &out.spend {
                db.record_media_spend(spend, Some(input.session_id))
                    .await
                    .map_err(store_err)?;
            }
        }
        for (call, out) in calls.iter().zip(results) {
            let name = call.name.clone();
            let msg = StoredMessage {
                tool_call_id: Some(call.id.clone()),
                tool: Some(ToolMeta {
                    name,
                    is_error: out.is_error,
                    diff: out.diff,
                    media: out.media,
                }),
                ..StoredMessage::new(Role::Tool, out.content)
            };
            let saved = db.append_message(input.session_id, msg).await.map_err(store_err)?;
            emit(SessionEvent::ToolResult { message: saved });
        }
        if input.cancel.is_cancelled() {
            let message = ProviderError::Cancelled.display_redacted();
            emit(SessionEvent::Error {
                message: message.clone(),
                saved: None,
            });
            return Err(message);
        }
        deliver(input, input.steer.take(), emit).await?;
    }
    let message = format!("Stopped after {MAX_STEPS} steps. Send a message to let the agent continue.");
    emit(SessionEvent::Error {
        message: message.clone(),
        saved: None,
    });
    Err(message)
}

/// One call, checked and ready, or already answered.
enum Prepared {
    Done(ToolOutput),
    Run {
        tool: Arc<dyn Tool>,
        args: Value,
        /// Files the call will change, snapshotted first.
        edits: Vec<PathBuf>,
    },
}

const CANCELLED: &str = "Cancelled by the user before this ran.";

/// Decide and run every call of one step. Returns one output per call, in order.
async fn run_calls(
    input: &AgentInput<'_>,
    session_id: &str,
    turn: &Turn,
    all: &[Arc<dyn Tool>],
    calls: &[ToolCall],
    ctx: &ToolCtx,
    emit: Emit<'_>,
) -> Result<Vec<ToolOutput>, String> {
    let mut out: Vec<Option<ToolOutput>> = vec![None; calls.len()];
    // Read-only calls that need no approval, waiting to run together.
    let mut batch: Vec<(usize, Arc<dyn Tool>, Value)> = Vec::new();

    for (i, call) in calls.iter().enumerate() {
        if input.cancel.is_cancelled() {
            out[i] = Some(ToolOutput::err(CANCELLED));
            continue;
        }
        match prepare(input, session_id, all, call, ctx, emit).await? {
            Prepared::Done(o) => out[i] = Some(o),
            Prepared::Run { tool, args, .. } if tool.read_only() => batch.push((i, tool, args)),
            Prepared::Run { tool, args, edits } => {
                flush(&mut batch, &mut out, calls, ctx, emit).await;
                out[i] = Some(run_edit(input, session_id, turn, &tool, args, &edits, &calls[i], ctx, emit).await);
            }
        }
    }
    flush(&mut batch, &mut out, calls, ctx, emit).await;
    Ok(out
        .into_iter()
        .map(|o| o.unwrap_or_else(|| ToolOutput::err(CANCELLED)))
        .collect())
}

/// Run a call that may change files: snapshot them first (no snapshot, no change), then record
/// what the call left behind and tell the UI.
#[allow(clippy::too_many_arguments)]
async fn run_edit(
    input: &AgentInput<'_>,
    session_id: &str,
    turn: &Turn,
    tool: &Arc<dyn Tool>,
    args: Value,
    edits: &[PathBuf],
    call: &ToolCall,
    ctx: &ToolCtx,
    emit: Emit<'_>,
) -> ToolOutput {
    if edits.is_empty() || ctx.cancel.is_cancelled() {
        return run_one(tool, args, call, ctx, emit).await;
    }
    let root = ctx.guard.root();
    let checkpoint = match input
        .checkpoints
        .snapshot(session_id, &turn.id, &turn.label, root, edits)
        .await
    {
        Ok(id) => id,
        Err(e) => return ToolOutput::err(format!("Could not save a checkpoint, so nothing was changed: {e}")),
    };
    let out = run_one(tool, args, call, ctx, emit).await;
    // Recorded even when the call failed: it may have changed some files before failing. A
    // failure here only weakens the "changed since" note on a later restore; the snapshot that
    // makes undo work is already saved, so the call's result stands.
    let _ = input.checkpoints.record_after(&checkpoint, root, edits).await;
    // A generate call lists every name its output could get; only the written ones changed.
    let generated = call.name.starts_with("generate_");
    let changed: Vec<String> = edits
        .iter()
        .filter(|p| !generated || p.exists())
        .map(|p| path_key(root, p))
        .collect();
    if !changed.is_empty() {
        emit(SessionEvent::FilesChanged { paths: changed });
    }
    out
}

async fn flush(
    batch: &mut Vec<(usize, Arc<dyn Tool>, Value)>,
    out: &mut [Option<ToolOutput>],
    calls: &[ToolCall],
    ctx: &ToolCtx,
    emit: Emit<'_>,
) {
    let jobs = std::mem::take(batch);
    let results = join_all(
        jobs.iter()
            .map(|(i, tool, args)| run_one(tool, args.clone(), &calls[*i], ctx, emit)),
    )
    .await;
    for ((i, _, _), r) in jobs.iter().zip(results) {
        out[*i] = Some(r);
    }
}

async fn run_one(tool: &Arc<dyn Tool>, args: Value, call: &ToolCall, ctx: &ToolCtx, emit: Emit<'_>) -> ToolOutput {
    if ctx.cancel.is_cancelled() {
        return ToolOutput::err(CANCELLED);
    }
    emit(SessionEvent::ToolStarted {
        call_id: call.id.clone(),
        name: call.name.clone(),
    });
    // Live output for this call only. `emit` is borrowed, so forward through a channel.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut call_ctx = ctx.clone();
    call_ctx.on_output = Arc::new(move |t| {
        let _ = tx.send(t);
    });
    let call_id = call.id.clone();
    let run = tool.run(args, &call_ctx);
    tokio::pin!(run);
    loop {
        tokio::select! {
            out = &mut run => {
                while let Ok(text) = rx.try_recv() {
                    emit(SessionEvent::ToolOutput { call_id: call_id.clone(), text });
                }
                return out;
            }
            Some(text) = rx.recv() => emit(SessionEvent::ToolOutput { call_id: call_id.clone(), text }),
        }
    }
}

async fn prepare(
    input: &AgentInput<'_>,
    session_id: &str,
    all: &[Arc<dyn Tool>],
    call: &ToolCall,
    ctx: &ToolCtx,
    emit: Emit<'_>,
) -> Result<Prepared, String> {
    let Some(tool) = all.iter().find(|t| t.spec().name == call.name).cloned() else {
        return Ok(Prepared::Done(ToolOutput::err(format!(
            "There is no tool named `{}`.",
            call.name
        ))));
    };
    let args: Value = if call.arguments.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => {
                return Ok(Prepared::Done(ToolOutput::err(format!(
                    "The arguments are not valid JSON: {e}"
                ))));
            }
        }
    };
    let effect = match tool.effect(&args, ctx) {
        Ok(e) => e,
        Err(e) => return Ok(Prepared::Done(ToolOutput::err(e))),
    };
    let db = input.db;
    let session = db.session(session_id).await.map_err(store_err)?;
    let mode = session.map(|s| s.mode).unwrap_or_default();
    let allow = db.allow_rules(session_id).await.map_err(store_err)?;
    let edits: Vec<PathBuf> = match &effect {
        Effect::Edit(checks) => checks.iter().map(|c| c.path.clone()).collect(),
        Effect::Generate(g) => g.save.iter().map(|c| c.path.clone()).collect(),
        _ => Vec::new(),
    };
    let decision = permissions::decide(
        mode,
        &effect,
        &Rules {
            danger: &input.danger,
            allow: &allow,
        },
    );
    let mut req = match decision {
        Decision::Run => return Ok(Prepared::Run { tool, args, edits }),
        Decision::Deny(why) => return Ok(Prepared::Done(ToolOutput::err(why))),
        Decision::Ask(req) => *req,
    };
    req.id = uuid::Uuid::new_v4().to_string();
    req.call_id = call.id.clone();
    req.tool = call.name.clone();
    req.provider = input.route.provider_names();
    // The card shows the real change. An edit that can't apply is reported without asking.
    let preview = match tool.preview(&args, ctx).await {
        Ok(d) => d,
        Err(e) => return Ok(Prepared::Done(ToolOutput::err(e))),
    };
    if let ApprovalKind::Edit { diff, .. } = &mut req.kind {
        *diff = preview;
    }
    let rx = input.approvals.register(&req.id);
    let id = req.id.clone();
    let always = req.always.clone();
    emit(SessionEvent::ApprovalRequested { request: req });
    let answer = tokio::select! {
        a = rx => a.ok(),
        _ = input.cancel.cancelled() => None,
    };
    input.approvals.drop_pending(&id);
    emit(SessionEvent::ApprovalResolved { id });
    Ok(match answer {
        None => Prepared::Done(ToolOutput::err(CANCELLED)),
        Some(ApprovalAnswer::AllowOnce) => Prepared::Run { tool, args, edits },
        Some(ApprovalAnswer::AlwaysAllow) => {
            if let Some(rule) = always {
                db.add_allow_rule(session_id, rule).await.map_err(store_err)?;
            }
            Prepared::Run { tool, args, edits }
        }
        Some(ApprovalAnswer::Deny) => Prepared::Done(ToolOutput::err("The user denied this.")),
        Some(ApprovalAnswer::DenyWithFeedback { feedback }) => Prepared::Done(ToolOutput::err(format!(
            "The user denied this and said: {}",
            feedback.trim()
        ))),
    })
}
