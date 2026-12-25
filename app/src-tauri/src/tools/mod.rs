//! Agent tools (spec 3.2). Each tool declares its [`Effect`] before it runs, so the permission
//! layer can decide (and the approval card can show the real command or diff) first.

pub mod checkpoint;
pub mod fs;
pub mod helpers;
pub mod maker;
pub mod mcp;
pub mod media;
pub mod search;
pub mod shell;
pub mod todo;
pub mod vault;
pub mod web;

use crate::providers::ToolSpec;
use crate::pty::Shells;
use crate::security::guard::{Guard, PathCheck};
use age::secrecy::SecretString;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Longest tool result handed back to the model, in characters.
pub const MAX_OUTPUT_CHARS: usize = 60_000;

/// What running a tool would do, for the permission decision.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Read(Vec<PathCheck>),
    Edit(Vec<PathCheck>),
    Exec {
        command: String,
        cwd: PathCheck,
        /// Why the command looks like it uses a secret file, when it does.
        secret: Option<String>,
    },
    /// Generates images or video with a paid model (and may save them into the project).
    Generate(Box<media::GenerateEffect>),
    /// Calls a tool of an MCP server.
    Mcp(Box<mcp::McpEffect>),
    /// Reads a web page.
    Web(web::WebEffect),
    /// Calls a custom tool the user approved.
    Custom(Box<maker::CustomEffect>),
    /// Makes, tests or deletes a custom tool. The flow in `agent/maker.rs` asks, in every mode.
    Maker,
    /// Uses secrets from the vault.
    Vault(Box<vault::VaultEffect>),
    /// Asks the user something; the answer is the result.
    Question {
        question: String,
        options: Vec<String>,
    },
    /// Talks to the session only (background shell output, process list).
    None,
}

/// A file change, for approval cards and the transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    /// Project-relative when inside the project.
    pub path: String,
    pub unified: String,
    pub added: u32,
    pub removed: u32,
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    pub diff: Option<FileDiff>,
    /// Generated files, shown in the chat.
    pub media: Vec<crate::media::MediaItem>,
    /// What a generation cost, recorded in the spend table.
    pub spend: Option<crate::media::MediaSpend>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            diff: None,
            media: Vec::new(),
            spend: None,
        }
    }
    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            diff: None,
            media: Vec::new(),
            spend: None,
        }
    }
}

/// Everything a tool may use while it runs.
#[derive(Clone)]
pub struct ToolCtx {
    pub guard: Arc<Guard>,
    pub cancel: CancellationToken,
    pub shells: Arc<Shells>,
    /// Environment for commands, with provider keys and LampCode's own variables removed.
    pub env: Arc<Vec<(String, String)>>,
    /// Live output of the running call (shell output), for the UI.
    pub on_output: Arc<dyn Fn(String) + Send + Sync>,
    /// The chat the call belongs to (generated files are kept per session).
    pub session_id: String,
    /// What the vault holds (no values).
    pub vault: Arc<Vec<crate::security::vault::VaultEntry>>,
    /// The vault values this one call may use.
    pub secrets: Vec<(String, SecretString)>,
    /// Hides vault values in output.
    pub mask: Arc<crate::security::mask::Mask>,
}

impl ToolCtx {
    pub fn check(&self, raw: &str) -> Result<PathCheck, String> {
        if raw.trim().is_empty() {
            return Err("path is empty".into());
        }
        self.guard.check_path(&PathBuf::from(raw.trim()))
    }
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    /// True when the tool never changes anything (offered in Plan mode).
    fn read_only(&self) -> bool;
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String>;
    /// The steps of a macro, which the agent loop runs instead of calling `run`.
    fn steps(&self) -> Option<&[maker::macro_rt::MacroStep]> {
        None
    }
    /// The change an edit would make, for the approval card. Tools that don't edit return None.
    async fn preview(&self, _args: &Value, _ctx: &ToolCtx) -> Result<Option<FileDiff>, String> {
        Ok(None)
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput;
}

pub fn parse<T: for<'de> Deserialize<'de>>(args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|e| format!("invalid arguments: {e}"))
}

/// Every built-in tool.
pub fn builtin() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(fs::ReadFile),
        Arc::new(fs::WriteFile),
        Arc::new(fs::EditFile),
        Arc::new(fs::MultiEdit),
        Arc::new(fs::ListDir),
        Arc::new(search::Glob),
        Arc::new(search::Grep),
        Arc::new(shell::Shell),
        Arc::new(shell::ShellOutput),
        Arc::new(shell::ShellKill),
        Arc::new(todo::TodoWrite),
        Arc::new(helpers::AskUser),
        Arc::new(helpers::Task),
    ]
}

/// Cut `text` to `max` characters, keeping the head and the tail.
pub fn truncate_middle(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max * 2 / 3).collect();
    let tail: String = text.chars().skip(n - max / 3).collect();
    format!(
        "{head}\n\n[... {} characters cut ...]\n\n{tail}",
        n - head.chars().count() - tail.chars().count()
    )
}

/// Unified diff between two versions of a file.
pub fn diff(path: &str, old: &str, new: &str, created: bool) -> FileDiff {
    use similar::{ChangeTag, TextDiff};
    let d = TextDiff::from_lines(old, new);
    let (mut added, mut removed) = (0, 0);
    for c in d.iter_all_changes() {
        match c.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let a = if created {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let unified = d
        .unified_diff()
        .context_radius(3)
        .header(&a, &format!("b/{path}"))
        .to_string();
    FileDiff {
        path: path.to_string(),
        unified,
        added,
        removed,
        created,
    }
}
