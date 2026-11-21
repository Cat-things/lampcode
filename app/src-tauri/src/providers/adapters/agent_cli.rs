//! External agent CLIs (Claude Code, Codex, Gemini CLI, ...) as chat backends.
//!
//! Why a `Provider` and not a preset protocol: these backends make no HTTP request from
//! LampCode, so they have no base URL, key, allowlist entry or quirks. A preset would need all
//! of those to be fake. Implementing [`Provider`] directly lets `chat_send` treat them like any
//! other model source: the provider id is `agent:<cli>` and the model id is the CLI name.
//!
//! Safety rules, all enforced here:
//! - Nothing runs at startup. `--version` runs only when the user opens the section or presses
//!   Detect, and before a chat; each has a timeout. Processes are spawned directly, no shell.
//! - The user confirms each binary once, per path and version (stored in settings).
//! - The child gets `LAMPCODE_HOP` and none of the environment variables LampCode reads provider
//!   keys from. LampCode never reads a CLI's own config or tokens: the CLI does its own login.
//! - Cancelling kills the whole process tree.
//!
//! One-shot flags come from each CLI's own documentation (checked 2026-11-21), see [`SPECS`].

use crate::agent::hop::{self, Hop};
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role};
use crate::security::redact;
use async_trait::async_trait;
use serde::Serialize;
use specta::Type;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// Provider ids of agent CLIs look like `agent:claude`.
pub const PROVIDER_PREFIX: &str = "agent:";
pub const UNSUPPORTED_REASON: &str = "unsupported: no documented non-interactive mode";
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The prompt is the last argument.
    Arg,
    /// The prompt is written to stdin (the args end with `-`).
    Stdin,
}

#[derive(Debug)]
pub struct OneShot {
    pub args: &'static [&'static str],
    pub delivery: Delivery,
}

#[derive(Debug)]
pub struct CliSpec {
    pub id: &'static str,
    pub name: &'static str,
    /// Executable name looked up on PATH.
    pub binary: &'static str,
    /// `None` when no documented non-interactive mode could be confirmed.
    pub oneshot: Option<OneShot>,
    /// Where the one-shot flags are documented.
    pub docs_url: &'static str,
}

impl CliSpec {
    pub fn is_unsupported(&self) -> bool {
        self.oneshot.is_none()
    }
}

/// No permission-bypass flag is passed anywhere: a CLI that wants approval it cannot get in
/// one-shot mode declines the action, which is the safe outcome for a chat backend.
pub const SPECS: &[CliSpec] = &[
    CliSpec {
        id: "claude",
        name: "Claude Code",
        binary: "claude",
        oneshot: Some(OneShot {
            args: &["-p"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://code.claude.com/docs/en/cli-reference",
    },
    CliSpec {
        id: "codex",
        name: "Codex CLI",
        binary: "codex",
        // `codex exec -` reads the prompt from stdin. The default sandbox is read-only.
        oneshot: Some(OneShot {
            args: &["exec", "-"],
            delivery: Delivery::Stdin,
        }),
        docs_url: "https://learn.chatgpt.com/docs/non-interactive-mode",
    },
    CliSpec {
        id: "gemini",
        name: "Gemini CLI",
        binary: "gemini",
        oneshot: Some(OneShot {
            args: &["-p"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/headless.md",
    },
    CliSpec {
        id: "opencode",
        name: "OpenCode",
        binary: "opencode",
        oneshot: Some(OneShot {
            args: &["run"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://opencode.ai/docs/cli/",
    },
    CliSpec {
        id: "kilo",
        name: "Kilo CLI",
        binary: "kilo",
        // Without `--auto` a run auto-rejects permission requests, which is what we want.
        oneshot: Some(OneShot {
            args: &["run"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://kilo.ai/docs/code-with-ai/platforms/cli",
    },
    CliSpec {
        id: "qwen",
        name: "Qwen Code",
        binary: "qwen",
        oneshot: Some(OneShot {
            args: &["--prompt"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://github.com/QwenLM/qwen-code/blob/main/docs/users/features/headless.md",
    },
    CliSpec {
        id: "crush",
        name: "Crush",
        binary: "crush",
        // Documented in the `run` command's help text in the official repository.
        oneshot: Some(OneShot {
            args: &["run", "--quiet"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://github.com/charmbracelet/crush/blob/main/internal/cmd/run.go",
    },
    CliSpec {
        id: "aider",
        name: "Aider",
        binary: "aider",
        // Not `--yes`: that would answer every edit confirmation with yes.
        oneshot: Some(OneShot {
            args: &["--message"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://aider.chat/docs/scripting.html",
    },
];

pub fn spec(id: &str) -> Option<&'static CliSpec> {
    SPECS.iter().find(|s| s.id == id)
}

// ---- detection ----

/// Directories on PATH, in order.
pub fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default()
}

/// First executable called `binary` in `dirs`. On Windows, native executables win over `.cmd`
/// shims because a shim cannot take arbitrary arguments safely.
pub fn find_on_path(binary: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        if cfg!(windows) {
            for ext in ["exe", "com", "cmd", "bat"] {
                let p = dir.join(format!("{binary}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        } else {
            let p = dir.join(binary);
            if p.is_file() && is_executable(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    true
}

/// The environment a CLI child gets, before the hop marker: the parent's, minus LampCode's own
/// variables and the names LampCode reads provider keys from.
pub fn scrubbed_env(parent: Vec<(String, String)>, scrub: &HashSet<String>) -> Vec<(String, String)> {
    let scrub: HashSet<String> = scrub.iter().map(|s| s.to_ascii_uppercase()).collect();
    parent
        .into_iter()
        .filter(|(k, _)| {
            let up = k.to_ascii_uppercase();
            !scrub.contains(&up) && !up.starts_with("LAMPCODE_")
        })
        .collect()
}

pub fn child_env(parent: Vec<(String, String)>, scrub: &HashSet<String>, hop: &Hop) -> Vec<(String, String)> {
    let mut env = scrubbed_env(parent, scrub);
    env.push((hop::ENV.to_string(), hop.to_string()));
    env
}

fn base_command(path: &Path, env: Vec<(String, String)>) -> Command {
    let mut cmd = Command::new(path);
    cmd.env_clear().envs(env).kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// Run `<path> --version` with a timeout and return its first line.
pub async fn read_version(path: &Path, scrub: &HashSet<String>, timeout: Duration) -> Result<String, String> {
    let env = scrubbed_env(std::env::vars().collect(), scrub);
    let mut cmd = base_command(path, env);
    cmd.arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn().map_err(|e| format!("could not start it: {e}"))?;
    let pid = child.id();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Err(_) => {
            // The future (and the child it owns) is dropped; make sure nothing is left behind.
            if let Some(pid) = pid {
                kill_tree(pid).await;
            }
            Err("timed out".into())
        }
        Ok(Err(e)) => Err(format!("could not read its version: {e}")),
        Ok(Ok(out)) => {
            let text = String::from_utf8_lossy(if out.stdout.iter().any(|b| !b.is_ascii_whitespace()) {
                &out.stdout
            } else {
                &out.stderr
            })
            .into_owned();
            let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            if line.is_empty() {
                return Err("it printed no version".into());
            }
            Ok(redact(line).chars().take(120).collect())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentCliInfo {
    pub id: String,
    pub name: String,
    pub path: Option<String>,
    pub version: Option<String>,
    /// Why the version could not be read, when it could not.
    pub version_error: Option<String>,
    /// `Some` when the CLI has no documented non-interactive mode.
    pub unsupported: Option<String>,
    pub docs_url: String,
    /// The user confirmed this exact path and version.
    pub confirmed: bool,
}

/// Look for every known CLI and read its version. Only called when the user asks.
pub async fn detect(dirs: &[PathBuf], scrub: &HashSet<String>, timeout: Duration) -> Vec<AgentCliInfo> {
    let mut out = Vec::new();
    for s in SPECS {
        let path = find_on_path(s.binary, dirs);
        let (version, version_error) = match &path {
            Some(p) => match read_version(p, scrub, timeout).await {
                Ok(v) => (Some(v), None),
                Err(e) => (None, Some(e)),
            },
            None => (None, None),
        };
        out.push(AgentCliInfo {
            id: s.id.into(),
            name: s.name.into(),
            path: path.map(|p| p.display().to_string()),
            version,
            version_error,
            unsupported: s.is_unsupported().then(|| UNSUPPORTED_REASON.to_string()),
            docs_url: s.docs_url.into(),
            confirmed: false,
        });
    }
    out
}

/// A confirmation covers one binary path at one version; either changing asks again.
pub fn is_confirmed(confirmed: &BTreeMap<String, String>, path: &str, version: &str) -> bool {
    confirmed.get(path).map(String::as_str) == Some(version)
}

/// Resolve a provider id (`agent:claude`) into a ready provider: not unsupported, hop allowed,
/// found on PATH, and confirmed at its current version.
pub async fn prepare(
    provider_id: &str,
    confirmed: &BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    scrub: &HashSet<String>,
) -> Result<AgentCli, ProviderError> {
    let id = provider_id.strip_prefix(PROVIDER_PREFIX).unwrap_or(provider_id);
    let spec = spec(id).ok_or_else(|| ProviderError::Other(format!("unknown agent CLI {id:?}")))?;
    if spec.is_unsupported() {
        return Err(ProviderError::Other(format!("{}: {UNSUPPORTED_REASON}", spec.name)));
    }
    let hop = hop::process().outgoing().map_err(ProviderError::Ception)?;
    let path = find_on_path(spec.binary, &path_dirs())
        .ok_or_else(|| ProviderError::Other(format!("{} was not found on PATH", spec.name)))?;
    let version = read_version(&path, scrub, VERSION_TIMEOUT)
        .await
        .map_err(|e| ProviderError::Other(format!("could not check {}: {e}", spec.name)))?;
    if !is_confirmed(confirmed, &path.display().to_string(), &version) {
        return Err(ProviderError::Other(format!(
            "{} ({version}) at {} has not been confirmed yet. Confirm it on the Providers page, under Agent CLIs.",
            spec.name,
            path.display()
        )));
    }
    let env = child_env(std::env::vars().collect(), scrub, &hop);
    Ok(AgentCli::new(spec, path, cwd, env))
}

// ---- running ----

pub struct AgentCli {
    spec: &'static CliSpec,
    path: PathBuf,
    cwd: Option<PathBuf>,
    /// The complete child environment, hop marker included.
    env: Vec<(String, String)>,
}

impl AgentCli {
    pub fn new(spec: &'static CliSpec, path: PathBuf, cwd: Option<PathBuf>, env: Vec<(String, String)>) -> Self {
        Self { spec, path, cwd, env }
    }
}

/// One-shot CLIs take a single prompt, so earlier turns are folded into it.
fn render_prompt(req: &ChatRequest) -> String {
    let text = if req.messages.len() <= 1 {
        req.messages.first().map(|m| m.content.clone()).unwrap_or_default()
    } else {
        let mut s = String::from("Conversation so far:\n\n");
        for m in &req.messages {
            let who = match m.role {
                Role::User => "User",
                Role::Assistant => "Assistant",
                Role::Tool => "Tool",
            };
            s.push_str(&format!("{who}: {}\n\n", m.content));
        }
        s.push_str("Reply to the last user message.");
        s
    };
    // A prompt that starts with `-` would be read as a flag when it is an argument.
    if text.starts_with('-') {
        format!("Request: {text}")
    } else {
        text
    }
}

/// Kill a process and everything it started.
pub async fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let _ = cmd.status().await;
    }
    #[cfg(unix)]
    {
        // The child leads its own process group (see `base_command`), so `-pid` is the group.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
}

/// Split off the longest valid UTF-8 prefix; a character cut by a read boundary stays pending.
fn take_utf8(pending: &mut Vec<u8>) -> String {
    match std::str::from_utf8(pending) {
        Ok(s) => {
            let s = s.to_string();
            pending.clear();
            s
        }
        Err(e) => {
            let valid = e.valid_up_to();
            let mut s = String::from_utf8_lossy(&pending[..valid]).into_owned();
            match e.error_len() {
                // Invalid bytes in the middle: replace them and keep going.
                Some(n) => {
                    s.push('\u{fffd}');
                    pending.drain(..valid + n);
                }
                None => {
                    pending.drain(..valid);
                }
            }
            s
        }
    }
}

#[async_trait]
impl Provider for AgentCli {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let oneshot = self
            .spec
            .oneshot
            .as_ref()
            .ok_or_else(|| ProviderError::Other(format!("{}: {UNSUPPORTED_REASON}", self.spec.name)))?;
        let prompt = render_prompt(&req);
        let mut cmd = base_command(&self.path, self.env.clone());
        cmd.args(oneshot.args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        match oneshot.delivery {
            Delivery::Arg => {
                cmd.arg(&prompt).stdin(std::process::Stdio::null());
            }
            Delivery::Stdin => {
                cmd.stdin(std::process::Stdio::piped());
            }
        }
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| ProviderError::Other(format!("could not start {}: {e}", self.spec.name)))?;
        let pid = child.id();
        if oneshot.delivery == Delivery::Stdin
            && let Some(mut stdin) = child.stdin.take()
        {
            tokio::spawn(async move {
                let _ = stdin.write_all(prompt.as_bytes()).await;
                // Dropping closes the pipe, which tells the CLI the prompt is complete.
            });
        }
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let name = self.spec.name;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<ChatEvent, ProviderError>>(32);

        let errs = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut buf).await;
            let start = buf.len().saturating_sub(2000);
            String::from_utf8_lossy(&buf[start..]).into_owned()
        });

        tokio::spawn(async move {
            let kill = |pid: Option<u32>| async move {
                if let Some(p) = pid {
                    kill_tree(p).await;
                }
            };
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        kill(pid).await;
                        let _ = child.kill().await;
                        let _ = tx.send(Err(ProviderError::Cancelled)).await;
                        return;
                    }
                    n = stdout.read(&mut buf) => match n {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            pending.extend_from_slice(&buf[..n]);
                            let text = take_utf8(&mut pending);
                            if !text.is_empty() && tx.send(Ok(ChatEvent::TextDelta(text))).await.is_err() {
                                // Nobody is listening any more.
                                kill(pid).await;
                                let _ = child.kill().await;
                                return;
                            }
                        }
                    },
                }
            }
            if !pending.is_empty() {
                let text = String::from_utf8_lossy(&pending).into_owned();
                let _ = tx.send(Ok(ChatEvent::TextDelta(text))).await;
            }
            let status = tokio::select! {
                _ = cancel.cancelled() => {
                    kill(pid).await;
                    let _ = child.kill().await;
                    let _ = tx.send(Err(ProviderError::Cancelled)).await;
                    return;
                }
                s = child.wait() => s,
            };
            let tail = tokio::time::timeout(Duration::from_secs(2), errs)
                .await
                .ok()
                .and_then(Result::ok);
            let ev = match status {
                Ok(s) if s.success() => Ok(ChatEvent::Done {
                    stop_reason: "stop".into(),
                }),
                Ok(s) => {
                    let code = s.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into());
                    let detail = tail.as_deref().map(str::trim).filter(|t| !t.is_empty());
                    Err(ProviderError::Other(match detail {
                        Some(d) => format!("{name} exited with code {code}: {d}"),
                        None => format!("{name} exited with code {code}"),
                    }))
                }
                Err(e) => Err(ProviderError::Other(format!("{name} failed: {e}"))),
            };
            let _ = tx.send(ev).await;
        });

        let stream = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));
        Ok(Box::pin(stream))
    }

    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(vec![ModelInfo {
            id: self.spec.id.into(),
            name: Some(self.spec.name.into()),
            ..Default::default()
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ChatMessage;

    #[test]
    fn every_spec_has_docs_and_a_distinct_id() {
        let ids: HashSet<_> = SPECS.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), SPECS.len());
        for s in SPECS {
            assert!(s.docs_url.starts_with("https://"), "{}", s.id);
        }
        let wanted = [
            "claude", "codex", "gemini", "opencode", "kilo", "qwen", "crush", "aider",
        ];
        for w in wanted {
            assert!(spec(w).is_some(), "{w}");
        }
    }

    #[test]
    fn stdin_specs_end_with_dash() {
        for s in SPECS {
            if let Some(o) = &s.oneshot
                && o.delivery == Delivery::Stdin
            {
                assert_eq!(o.args.last(), Some(&"-"));
            }
        }
    }

    #[test]
    fn prompts_never_start_with_a_dash() {
        let r = ChatRequest {
            messages: vec![ChatMessage::user("--help me")],
            ..Default::default()
        };
        assert!(!render_prompt(&r).starts_with('-'));
    }

    #[test]
    fn split_utf8_keeps_partial_characters() {
        let bytes = "aé".as_bytes().to_vec();
        let mut pending = bytes[..2].to_vec();
        assert_eq!(take_utf8(&mut pending), "a");
        pending.push(bytes[2]);
        assert_eq!(take_utf8(&mut pending), "é");
    }
}
