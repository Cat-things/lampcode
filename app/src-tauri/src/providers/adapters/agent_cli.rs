//! External agent CLIs (Claude Code, Codex, Gemini CLI, ...) as chat backends.
//!
//! Why a `Provider` and not a preset protocol: these backends make no HTTP request from
//! LampCode, so they have no base URL, key, allowlist entry or quirks. A preset would need all
//! of those to be fake. Implementing [`Provider`] directly lets `chat_send` treat them like any
//! other model source: the provider id is `agent:<cli>` and the model id is the CLI name.
//!
//! Safety rules, all enforced here:
//! - Nothing runs at startup. `--version` runs only when the user presses Detect, and before a
//!   chat (after the binary's hash matched a confirmation); each has a timeout. Processes are
//!   spawned directly, no shell.
//! - The user confirms each binary once. The confirmation stores the path, version, SHA-256 and
//!   size. At chat time the hash is compared before anything is executed, so a swapped binary
//!   is never run unconfirmed. (A `.cmd` or `.bat` shim's hash does not cover the script it
//!   launches; the dialog says so.)
//! - The child gets `LAMPCODE_HOP` and none of the environment variables LampCode reads provider
//!   keys from, except the CLI's own documented auth variables when the user opted in. LampCode
//!   never reads a CLI's own config or tokens: the CLI does its own login.
//! - Prompts are delivered on stdin (or a private temp file for aider) wherever the CLI
//!   documents it, so they are not in the process list and cannot hit argument limits.
//! - Cancelling, a timeout, or the CLI exiting kills the whole process tree (a Job Object on
//!   Windows, a process group elsewhere).
//!
//! One-shot flags come from each CLI's own documentation (checked 2026-11-21), see [`SPECS`].

use crate::agent::hop::{self, Hop, HopGuard};
use crate::providers::{ChatEvent, ChatRequest, EventStream, ModelInfo, Provider, ProviderError, Role};
use crate::security::redact;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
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
/// A whole turn may not take longer than this. A coding agent can legitimately work for a
/// while, so the cap is generous; it only exists so a stuck CLI cannot hang a chat forever.
/// Tests shorten it with [`AgentCli::with_timeout`].
pub const TURN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// After the CLI exits, how long to keep reading output that descendants may still be writing.
const DRAIN_GRACE: Duration = Duration::from_millis(500);
const STDERR_TAIL: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The prompt is the last argument (only where no other form is documented).
    Arg,
    /// The prompt is written to stdin.
    Stdin,
    /// The prompt is written to a private temp file whose path is the last argument.
    File,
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
    /// This CLI's own documented API key variables. The user may opt in to passing them; nothing
    /// else from LampCode's scrub list can ever be passed.
    pub auth_env: &'static [&'static str],
}

impl CliSpec {
    pub fn is_unsupported(&self) -> bool {
        self.oneshot.is_none()
    }
}

/// No permission-bypass flag is passed anywhere: a CLI that wants approval it cannot get in
/// one-shot mode declines the action, which is the safe outcome for a chat backend.
///
/// Stdin forms, from the CLIs' docs: claude "Non-interactive mode reads stdin" (`claude -p` with
/// piped input), codex `codex exec -`, gemini `-p` text "appended to stdin input", qwen
/// `echo ... | qwen`, crush `run` "piped from stdin", devin `-p` "reads piped stdin", aider
/// `--message-file`.
pub const SPECS: &[CliSpec] = &[
    CliSpec {
        id: "claude",
        name: "Claude Code",
        binary: "claude",
        oneshot: Some(OneShot {
            args: &["-p"],
            delivery: Delivery::Stdin,
        }),
        docs_url: "https://code.claude.com/docs/en/cli-reference",
        auth_env: &["ANTHROPIC_API_KEY"],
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
        auth_env: &[],
    },
    CliSpec {
        id: "gemini",
        name: "Gemini CLI",
        binary: "gemini",
        // The `-p` text is appended to the stdin input, so stdin carries the real prompt.
        oneshot: Some(OneShot {
            args: &["-p", "Respond to the request on stdin"],
            delivery: Delivery::Stdin,
        }),
        docs_url: "https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/cli-reference.md",
        auth_env: &["GEMINI_API_KEY"],
    },
    CliSpec {
        id: "opencode",
        name: "OpenCode",
        binary: "opencode",
        // Only `opencode run "message"` is documented; no stdin form is.
        oneshot: Some(OneShot {
            args: &["run"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://opencode.ai/docs/cli/",
        auth_env: &[],
    },
    CliSpec {
        id: "kilo",
        name: "Kilo CLI",
        binary: "kilo",
        // Without `--auto` a run auto-rejects permission requests, which is what we want. Only the
        // message argument form is documented.
        oneshot: Some(OneShot {
            args: &["run"],
            delivery: Delivery::Arg,
        }),
        docs_url: "https://kilo.ai/docs/code-with-ai/platforms/cli",
        auth_env: &[],
    },
    CliSpec {
        id: "qwen",
        name: "Qwen Code",
        binary: "qwen",
        // Headless mode starts when stdin is piped (non-TTY): `echo "..." | qwen`.
        oneshot: Some(OneShot {
            args: &[],
            delivery: Delivery::Stdin,
        }),
        docs_url: "https://github.com/QwenLM/qwen-code/blob/main/docs/users/features/headless.md",
        auth_env: &[],
    },
    CliSpec {
        id: "crush",
        name: "Crush",
        binary: "crush",
        // Documented in the `run` command's help text in the official repository.
        oneshot: Some(OneShot {
            args: &["run", "--quiet"],
            delivery: Delivery::Stdin,
        }),
        docs_url: "https://github.com/charmbracelet/crush/blob/main/internal/cmd/run.go",
        auth_env: &[],
    },
    CliSpec {
        id: "devin",
        name: "Devin",
        binary: "devin",
        // `-p` is print mode: "Print response and exit (non-interactive mode)". With no prompt
        // argument it reads piped stdin (changelog v3000.16.11). The default permission mode
        // stays: a tool call that needs approval is denied and the turn still answers
        // (changelog v3000.12.17). `--respect-workspace-trust false` is not passed, so an
        // untrusted folder fails until the user trusts it in Devin itself.
        oneshot: Some(OneShot {
            args: &["-p"],
            delivery: Delivery::Stdin,
        }),
        docs_url: "https://docs.devin.ai/cli/reference/commands",
        // The only documented key variable (`WINDSURF_API_KEY`) is for the ACP server, not
        // `-p`; the CLI signs in with `devin auth login`.
        auth_env: &[],
    },
    CliSpec {
        id: "aider",
        name: "Aider",
        binary: "aider",
        // Not `--yes`: that would answer every edit confirmation with yes. `--no-auto-commits`
        // (documented "Enable/disable auto commit of LLM changes (default: True)") stops aider
        // committing on its own.
        oneshot: Some(OneShot {
            args: &["--no-auto-commits", "--message-file"],
            delivery: Delivery::File,
        }),
        docs_url: "https://aider.chat/docs/scripting.html",
        auth_env: &["OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GEMINI_API_KEY"],
    },
    CliSpec {
        id: "strix",
        name: "Strix (security scan)",
        binary: "strix",
        // A headless pentest of the project folder (the CLI runs there), steered by the chat
        // message as the scan instruction. `-n` is the documented headless flag, `quick` the
        // shortest scan mode; Strix needs Docker running and its own model settings.
        oneshot: Some(OneShot {
            args: &["-n", "--scan-mode", "quick", "--target", ".", "--instruction-file"],
            delivery: Delivery::File,
        }),
        docs_url: "https://github.com/Cat-things/strix/blob/main/AGENTS.md",
        auth_env: &["LLM_API_KEY"],
    },
];

pub fn spec(id: &str) -> Option<&'static CliSpec> {
    SPECS.iter().find(|s| s.id == id)
}

/// Keep only the variables this CLI documents for its own auth.
pub fn sanitize_allow(spec: &CliSpec, requested: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in requested {
        if spec.auth_env.contains(&r.as_str()) && !out.contains(r) {
            out.push(r.clone());
        }
    }
    out
}

// ---- detection ----

/// Directories on PATH, in order.
pub fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default()
}

/// Canonical form of a path, without the `\\?\` prefix Windows adds.
pub fn canonical(p: &Path) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = c.display().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => c,
    }
}

/// First executable called `binary` in `dirs`, canonicalized. Relative PATH entries are
/// skipped: they would resolve against whatever the current directory happens to be. On
/// Windows, native executables win over `.cmd` shims.
pub fn find_on_path(binary: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs.iter().filter(|d| d.is_absolute()) {
        if cfg!(windows) {
            for ext in ["exe", "com", "cmd", "bat"] {
                let p = dir.join(format!("{binary}.{ext}"));
                if p.is_file() {
                    return Some(canonical(&p));
                }
            }
        } else {
            let p = dir.join(binary);
            if p.is_file() && is_executable(&p) {
                return Some(canonical(&p));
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
/// variables and the names LampCode reads provider keys from. A scrub name ending in `*` is a
/// prefix.
pub fn scrubbed_env(parent: Vec<(String, String)>, scrub: &HashSet<String>) -> Vec<(String, String)> {
    scrubbed_env_allow(parent, scrub, &[])
}

fn scrubbed_env_allow(
    parent: Vec<(String, String)>,
    scrub: &HashSet<String>,
    allow: &[String],
) -> Vec<(String, String)> {
    let scrub: Vec<String> = scrub.iter().map(|s| s.to_ascii_uppercase()).collect();
    let allow: Vec<String> = allow.iter().map(|s| s.to_ascii_uppercase()).collect();
    let env = parent
        .into_iter()
        .filter(|(k, _)| {
            let up = k.to_ascii_uppercase();
            if up.starts_with("LAMPCODE_") {
                return false;
            }
            if allow.contains(&up) {
                return true;
            }
            !scrub.iter().any(|s| match s.strip_suffix('*') {
                Some(prefix) => up.starts_with(prefix),
                None => *s == up,
            })
        })
        .collect();
    without_appimage(env)
}

/// An AppImage starts with library and data paths that point into its own mount. Other programs
/// would load LampCode's libraries through them, so children get the values without those entries.
fn without_appimage(env: Vec<(String, String)>) -> Vec<(String, String)> {
    let Some(mount) = env.iter().find(|(k, _)| k == "APPDIR").map(|(_, v)| v.clone()) else {
        return env;
    };
    // Not a mount: leave everything as it is rather than match every path.
    if !Path::new(&mount).is_absolute() || Path::new(&mount).parent().is_none() {
        return env;
    }
    env.into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "APPDIR" | "APPIMAGE" | "ARGV0" | "OWD"))
        .filter_map(|(k, v)| {
            if !v.split(':').any(|p| Path::new(p).starts_with(&mount)) {
                return Some((k, v));
            }
            let kept: Vec<&str> = v
                .split(':')
                .filter(|p| !p.is_empty() && !Path::new(p).starts_with(&mount))
                .collect();
            (!kept.is_empty()).then(|| (k, kept.join(":")))
        })
        .collect()
}

pub fn child_env(parent: Vec<(String, String)>, scrub: &HashSet<String>, hop: &Hop) -> Vec<(String, String)> {
    child_env_allow(parent, scrub, &[], hop)
}

/// Like [`child_env`], with the variables the user opted in to passing to this CLI.
pub fn child_env_allow(
    parent: Vec<(String, String)>,
    scrub: &HashSet<String>,
    allow: &[String],
    hop: &Hop,
) -> Vec<(String, String)> {
    let mut env = scrubbed_env_allow(parent, scrub, allow);
    env.push((hop::ENV.to_string(), hop.to_string()));
    env
}

pub(crate) fn base_command(path: &Path, env: Vec<(String, String)>) -> Command {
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

// ---- identity of the binary ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileId {
    pub sha256: String,
    pub size: u64,
}

/// SHA-256 and size of a file, read without executing it.
pub fn file_id(path: &Path) -> std::io::Result<FileId> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut ctx = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut buf = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
        size += n as u64;
    }
    let sha256 = ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
    Ok(FileId { sha256, size })
}

/// Identity of a file on disk cheap enough to read on every lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    ino_dev: (u64, u64),
}

fn stamp(meta: &std::fs::Metadata) -> Stamp {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Stamp {
        size: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        ino_dev: (meta.ino(), meta.dev()),
    }
}

/// Hash a file on a blocking thread, never on an async worker.
pub async fn hash_now(path: &Path) -> std::io::Result<FileId> {
    let p = path.to_path_buf();
    tokio::task::spawn_blocking(move || file_id(&p))
        .await
        .map_err(std::io::Error::other)?
}

/// Remembers a file's hash until its size, modification time (or inode) changes. A hit only
/// skips re-reading the file: callers still compare the result with the stored confirmation.
#[derive(Default)]
pub struct HashCache {
    entries: std::sync::Mutex<std::collections::HashMap<PathBuf, (Stamp, FileId)>>,
    runs: std::sync::atomic::AtomicUsize,
}

impl HashCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many files were actually hashed (cache misses).
    pub fn runs(&self) -> usize {
        self.runs.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub async fn file_id(&self, path: &Path) -> std::io::Result<FileId> {
        let now = stamp(&tokio::fs::metadata(path).await?);
        if let Some((s, id)) = self.entries.lock().unwrap().get(path)
            && *s == now
        {
            return Ok(id.clone());
        }
        let id = hash_now(path).await?;
        self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.entries
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), (now, id.clone()));
        Ok(id)
    }
}

/// [`HashCache::file_id`] on the process-wide cache.
pub async fn file_id_cached(path: &Path) -> std::io::Result<FileId> {
    static CACHE: std::sync::OnceLock<HashCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(HashCache::new).file_id(path).await
}

/// What the user agreed to for one binary path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    pub version: String,
    pub sha256: String,
    #[specta(type = u32)] // exported as a plain number; a binary larger than 4 GB is not expected
    pub size: u64,
    /// The CLI's own auth variables the user chose to pass through from LampCode's environment.
    pub env_allow: Vec<String>,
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
    /// The user confirmed this exact path, version and file contents.
    pub confirmed: bool,
    /// Auth variables this CLI documents, which the user may opt in to passing.
    pub auth_env: Vec<String>,
    /// Those the user opted in to.
    pub env_allow: Vec<String>,
}

/// Look for every known CLI and read its version. Only called when the user presses Detect.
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
            auth_env: s.auth_env.iter().map(|v| v.to_string()).collect(),
            env_allow: vec![],
        });
    }
    out
}

/// A confirmation covers one binary path at one version and one file content; any change asks again.
pub fn is_confirmed(confirmed: &BTreeMap<String, Confirmation>, path: &str, version: &str, id: &FileId) -> bool {
    confirmed
        .get(path)
        .is_some_and(|c| c.version == version && c.sha256 == id.sha256 && c.size == id.size)
}

/// CLIs whose binary on PATH has a confirmation. Runs and hashes nothing, so it says "worth
/// offering", not "allowed to run": [`prepare`] checks that when a chat starts.
pub fn ready(confirmed: &BTreeMap<String, Confirmation>, dirs: &[PathBuf]) -> Vec<&'static CliSpec> {
    SPECS
        .iter()
        .filter(|s| !s.is_unsupported())
        .filter(|s| find_on_path(s.binary, dirs).is_some_and(|p| confirmed.contains_key(&p.display().to_string())))
        .collect()
}

/// Forget a confirmation. The CLI must be confirmed again before it can run.
pub fn revoke(confirmed: &mut BTreeMap<String, Confirmation>, path: &str) -> bool {
    confirmed.remove(path).is_some()
}

/// Mark which detected CLIs are confirmed right now (hashes the found files).
pub async fn annotate(found: &mut [AgentCliInfo], confirmed: &BTreeMap<String, Confirmation>) {
    for c in found {
        if let (Some(p), Some(v)) = (&c.path, &c.version)
            && let Ok(id) = file_id_cached(Path::new(p)).await
        {
            c.confirmed = is_confirmed(confirmed, p, v, &id);
            if c.confirmed {
                c.env_allow = confirmed[p].env_allow.clone();
            }
        }
    }
}

/// Build the record for a confirmation the user just gave, checking it against what is installed.
pub async fn build_confirmation(
    id: &str,
    path: &str,
    version: &str,
    requested_allow: &[String],
    scrub: &HashSet<String>,
) -> Result<(String, Confirmation), String> {
    let spec = spec(id).ok_or("unknown agent CLI")?;
    if spec.is_unsupported() {
        return Err(UNSUPPORTED_REASON.into());
    }
    let current = find_on_path(spec.binary, &path_dirs()).ok_or("that CLI is no longer on PATH")?;
    if current.display().to_string() != path {
        return Err("The binary on PATH changed. Detect again.".into());
    }
    let before = hash_now(&current)
        .await
        .map_err(|e| format!("could not read the file: {e}"))?;
    let now = read_version(&current, scrub, VERSION_TIMEOUT).await?;
    if now != version {
        return Err("The version changed. Detect again.".into());
    }
    let after = hash_now(&current)
        .await
        .map_err(|e| format!("could not read the file: {e}"))?;
    if before != after {
        return Err("The file changed while it was being checked. Detect again.".into());
    }
    Ok((
        path.to_string(),
        Confirmation {
            version: now,
            sha256: after.sha256,
            size: after.size,
            env_allow: sanitize_allow(spec, requested_allow),
        },
    ))
}

/// Resolve a provider id (`agent:claude`) into a ready provider: not unsupported, hop allowed,
/// found on PATH, and confirmed (same path, file content and version).
pub async fn prepare(
    provider_id: &str,
    confirmed: &BTreeMap<String, Confirmation>,
    cwd: Option<PathBuf>,
    scrub: &HashSet<String>,
) -> Result<AgentCli, ProviderError> {
    prepare_in(
        provider_id,
        &path_dirs(),
        confirmed,
        cwd,
        scrub,
        hop::process(),
        std::env::vars().collect(),
    )
    .await
}

/// [`prepare`] with the PATH directories, hop guard and parent environment passed in.
pub async fn prepare_in(
    provider_id: &str,
    dirs: &[PathBuf],
    confirmed: &BTreeMap<String, Confirmation>,
    cwd: Option<PathBuf>,
    scrub: &HashSet<String>,
    guard: &HopGuard,
    parent_env: Vec<(String, String)>,
) -> Result<AgentCli, ProviderError> {
    let id = provider_id.strip_prefix(PROVIDER_PREFIX).unwrap_or(provider_id);
    let spec = spec(id).ok_or_else(|| ProviderError::Other(format!("unknown agent CLI {id:?}")))?;
    if spec.is_unsupported() {
        return Err(ProviderError::Other(format!("{}: {UNSUPPORTED_REASON}", spec.name)));
    }
    let hop = guard.outgoing().map_err(ProviderError::Ception)?;
    let path = find_on_path(spec.binary, dirs)
        .ok_or_else(|| ProviderError::Other(format!("{} was not found on PATH", spec.name)))?;
    let key = path.display().to_string();
    let not_confirmed = |why: &str| {
        ProviderError::Other(format!(
            "{} at {key} has not been confirmed yet ({why}). Confirm it on the Providers page, under Agent CLIs.",
            spec.name
        ))
    };
    let record = confirmed.get(&key).ok_or_else(|| not_confirmed("new binary"))?;
    // Hash first: nothing is executed, not even --version, until the file matches.
    let file = file_id_cached(&path)
        .await
        .map_err(|e| ProviderError::Other(format!("could not read {key}: {e}")))?;
    if file.sha256 != record.sha256 || file.size != record.size {
        return Err(not_confirmed("the file changed"));
    }
    let version = read_version(&path, scrub, VERSION_TIMEOUT)
        .await
        .map_err(|e| ProviderError::Other(format!("could not check {}: {e}", spec.name)))?;
    if version != record.version {
        return Err(not_confirmed("the version changed"));
    }
    let allow = sanitize_allow(spec, &record.env_allow);
    let env = child_env_allow(parent_env, scrub, &allow, &hop);
    Ok(AgentCli::new(spec, path, cwd, env))
}

// ---- running ----

pub struct AgentCli {
    spec: &'static CliSpec,
    path: PathBuf,
    cwd: Option<PathBuf>,
    /// The complete child environment, hop marker included.
    env: Vec<(String, String)>,
    timeout: Duration,
    /// Test seam: pretend the process tree could not be controlled.
    job_fault: bool,
}

impl AgentCli {
    pub fn new(spec: &'static CliSpec, path: PathBuf, cwd: Option<PathBuf>, env: Vec<(String, String)>) -> Self {
        Self {
            spec,
            path,
            cwd,
            env,
            timeout: TURN_TIMEOUT,
            job_fault: false,
        }
    }

    /// Test seam: make process tree setup fail, to check the turn fails closed.
    pub fn with_job_fault(mut self) -> Self {
        self.job_fault = true;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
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

/// Why a prompt cannot be passed as a command-line argument, if it cannot. Used only for the
/// CLIs that document no stdin or file form (opencode, kilo).
///
/// A Windows `.cmd` or `.bat` shim (what npm installs) cannot carry a line break in an argument:
/// Rust refuses it to avoid command injection through `cmd.exe`. We report that instead of
/// flattening newlines, because newlines in a coding prompt (code blocks, earlier turns) carry
/// meaning and silently rewriting the prompt would change what the user asked.
pub fn arg_prompt_problem(path: &Path, prompt: &str, windows: bool) -> Option<String> {
    let batch = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if windows && batch && prompt.contains(['\r', '\n']) {
        return Some(
            "this install is a Windows batch shim, which cannot take a multi-line prompt as an argument. \
             Install the native executable or pick another agent CLI."
                .into(),
        );
    }
    // cmd.exe stops at 8191 characters for a whole batch-file command line.
    let limit = match (windows, batch) {
        (true, true) => 8_000,
        (true, false) => 30_000,
        _ => 100_000,
    };
    (prompt.len() > limit).then(|| {
        format!(
            "the conversation is too long to pass to this CLI as an argument ({limit} bytes at most). Start a new chat."
        )
    })
}

/// A prompt file only this user can read, removed when dropped.
struct PromptFile(PathBuf);

impl PromptFile {
    fn create(text: &str) -> std::io::Result<Self> {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("lampcode-prompt-{}.txt", uuid::Uuid::new_v4().simple()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&path)?;
        let file = Self(path);
        f.write_all(text.as_bytes())?;
        Ok(file)
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Kill a process and everything it started, by pid.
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
        // The child leads its own process group (see `base_command`), so its pid is the group id.
        // SAFETY: `killpg` takes plain integers and touches no memory.
        let rc = unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
        if rc != 0 {
            let e = std::io::Error::last_os_error();
            // ESRCH: the group is already gone, which is the outcome we wanted.
            if e.raw_os_error() != Some(libc::ESRCH) {
                tracing::warn!("could not kill process group {pid}: {e}");
            }
        }
    }
}

#[cfg(windows)]
mod job {
    //! A Windows Job Object: every process the CLI starts joins it, and closing or terminating
    //! the job kills them all, even after the CLI itself has exited.
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    pub struct Job(HANDLE);

    // The handle is only used through these methods, which are safe to call from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        /// `limit` caps the memory of the whole job, in bytes, and the number of processes.
        pub fn new(process: HANDLE, limit: Option<(usize, u32)>) -> Option<Job> {
            // SAFETY: plain Win32 calls with valid arguments; the handle is closed in Drop.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let job = Job(h);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Some((memory, processes)) = limit {
                    info.BasicLimitInformation.LimitFlags |=
                        JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                    info.BasicLimitInformation.ActiveProcessLimit = processes;
                    info.JobMemoryLimit = memory;
                }
                let ok = SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 || AssignProcessToJobObject(h, process) == 0 {
                    return None;
                }
                Some(job)
            }
        }

        pub fn terminate(&self) {
            // SAFETY: the handle is valid until Drop.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: closes the handle once; KILL_ON_JOB_CLOSE kills anything still inside.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Everything a CLI run started, so all of it can be killed together.
pub(crate) struct ProcessTree {
    #[cfg(not(windows))]
    pid: Option<u32>,
    #[cfg(windows)]
    job: job::Job,
}

impl ProcessTree {
    /// Fails closed: if the process cannot be placed under tree control, there is no safe way to
    /// guarantee its descendants die, so the caller must not run the turn. `fault` is a test seam
    /// that simulates that failure.
    pub(crate) fn attach(child: &tokio::process::Child, fault: bool) -> Result<Self, String> {
        if fault {
            return Err("simulated failure".into());
        }
        Self::take(child, false)
    }

    /// Like `attach`, with limits on Windows: 2 GB of memory and 64 processes. Elsewhere the
    /// sandbox does the limiting.
    pub(crate) fn attach_limited(child: &tokio::process::Child) -> Result<Self, String> {
        Self::take(child, true)
    }

    #[cfg_attr(not(windows), allow(unused_variables))]
    fn take(child: &tokio::process::Child, limited: bool) -> Result<Self, String> {
        #[cfg(windows)]
        {
            let job = child
                .raw_handle()
                .and_then(|h| job::Job::new(h as _, limited.then_some((2 << 30, 64))))
                .ok_or("could not place the process in a job object")?;
            Ok(Self { job })
        }
        #[cfg(not(windows))]
        Ok(Self { pid: child.id() })
    }

    pub(crate) async fn kill(&self) {
        #[cfg(windows)]
        self.job.terminate();
        #[cfg(not(windows))]
        if let Some(p) = self.pid {
            kill_tree(p).await;
        }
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

type Item = Result<ChatEvent, ProviderError>;

#[async_trait]
impl Provider for AgentCli {
    async fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> Result<EventStream, ProviderError> {
        let oneshot = self
            .spec
            .oneshot
            .as_ref()
            .ok_or_else(|| ProviderError::Other(format!("{}: {UNSUPPORTED_REASON}", self.spec.name)))?;
        let name = self.spec.name;
        let prompt = render_prompt(&req);
        let mut cmd = base_command(&self.path, self.env.clone());
        cmd.args(oneshot.args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut prompt_file = None;
        let mut stdin_text = None;
        match oneshot.delivery {
            Delivery::Arg => {
                if let Some(why) = arg_prompt_problem(&self.path, &prompt, cfg!(windows)) {
                    return Err(ProviderError::Other(format!("{name}: {why}")));
                }
                cmd.arg(&prompt).stdin(std::process::Stdio::null());
            }
            Delivery::Stdin => {
                cmd.stdin(std::process::Stdio::piped());
                stdin_text = Some(prompt);
            }
            Delivery::File => {
                let f = PromptFile::create(&prompt)
                    .map_err(|e| ProviderError::Other(format!("could not write the prompt file: {e}")))?;
                cmd.arg(&f.0).stdin(std::process::Stdio::null());
                prompt_file = Some(f);
            }
        }
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| ProviderError::Other(format!("could not start {name}: {e}")))?;
        let tree = match ProcessTree::attach(&child, self.job_fault) {
            Ok(t) => t,
            Err(why) => {
                if let Some(pid) = child.id() {
                    kill_tree(pid).await;
                }
                let _ = child.kill().await;
                return Err(ProviderError::Other(format!(
                    "{name} was not run: LampCode could not take control of its process tree ({why})"
                )));
            }
        };
        if let (Some(text), Some(mut stdin)) = (stdin_text, child.stdin.take()) {
            tokio::spawn(async move {
                let _ = stdin.write_all(text.as_bytes()).await;
                // Dropping closes the pipe, which tells the CLI the prompt is complete.
            });
        }
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let timeout = self.timeout;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Item>(32);

        // Drain stderr to EOF (a closed pipe would hurt the child) and keep only the tail.
        let errs = tokio::spawn(async move {
            let mut tail: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > STDERR_TAIL * 2 {
                    tail.drain(..tail.len() - STDERR_TAIL);
                }
            }
            let start = tail.len().saturating_sub(STDERR_TAIL);
            String::from_utf8_lossy(&tail[start..]).into_owned()
        });

        tokio::spawn(async move {
            let _prompt_file = prompt_file; // removed when this task ends, however it ends
            let deadline = tokio::time::sleep(timeout);
            tokio::pin!(deadline);
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            let mut status: Option<std::io::Result<std::process::ExitStatus>> = None;
            let mut grace_end: Option<tokio::time::Instant> = None;
            let far = tokio::time::Instant::now() + Duration::from_secs(3600);

            // Why the run ended early, if it did.
            let mut stopped: Option<ProviderError> = None;
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => { stopped = Some(ProviderError::Cancelled); break; }
                    _ = &mut deadline => {
                        let mins = (timeout.as_secs() / 60).max(1);
                        stopped = Some(ProviderError::Other(format!("{name} timed out (limit {} s, about {mins} min)", timeout.as_secs())));
                        break;
                    }
                    _ = tokio::time::sleep_until(grace_end.unwrap_or(far)), if grace_end.is_some() => break,
                    s = child.wait(), if status.is_none() => {
                        // The CLI is gone. Descendants may still hold the pipe, so only drain briefly.
                        status = Some(s);
                        grace_end = Some(tokio::time::Instant::now() + DRAIN_GRACE);
                    }
                    n = stdout.read(&mut buf) => match n {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            pending.extend_from_slice(&buf[..n]);
                            let text = take_utf8(&mut pending);
                            if !text.is_empty() && tx.send(Ok(ChatEvent::TextDelta(text))).await.is_err() {
                                // Nobody is listening any more.
                                stopped = Some(ProviderError::Cancelled);
                                break;
                            }
                        }
                    },
                }
            }
            if stopped.is_none() && status.is_none() {
                // Output closed first; wait for the CLI itself.
                tokio::select! {
                    _ = cancel.cancelled() => stopped = Some(ProviderError::Cancelled),
                    _ = &mut deadline => stopped = Some(ProviderError::Other(format!("{name} timed out"))),
                    s = child.wait() => status = Some(s),
                }
            }
            // Whatever is still running under the CLI goes with it.
            tree.kill().await;
            if stopped.is_some() {
                let _ = child.kill().await;
            }
            if let Some(e) = stopped {
                errs.abort();
                let _ = tx.send(Err(e)).await;
                return;
            }
            if !pending.is_empty() {
                let text = String::from_utf8_lossy(&pending).into_owned();
                let _ = tx.send(Ok(ChatEvent::TextDelta(text))).await;
            }
            let tail = tokio::time::timeout(Duration::from_secs(2), errs)
                .await
                .ok()
                .and_then(Result::ok);
            let ev = match status {
                Some(Ok(s)) if s.success() => Ok(ChatEvent::Done {
                    stop_reason: "stop".into(),
                }),
                Some(Ok(s)) => {
                    let code = s.code().map(|c| c.to_string()).unwrap_or_else(|| "a signal".into());
                    // The end of stderr is what explains the failure; errors shown to the user are
                    // cut from the front, so keep only a short tail.
                    let short: Option<String> = tail.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(|t| {
                        let n = t.chars().count();
                        t.chars().skip(n.saturating_sub(400)).collect()
                    });
                    let detail = short.as_deref();
                    Err(ProviderError::Other(match detail {
                        Some(d) => format!("{name} exited with code {code}: {d}"),
                        None => format!("{name} exited with code {code}"),
                    }))
                }
                Some(Err(e)) => Err(ProviderError::Other(format!("{name} failed: {e}"))),
                None => Err(ProviderError::Other(format!("{name} did not report an exit status"))),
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

    #[test]
    fn children_do_not_get_the_appimage_paths() {
        let env = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        let got = scrubbed_env(
            env(&[
                ("APPDIR", "/tmp/.mount_LampAb"),
                ("APPIMAGE", "/home/u/LampCode.AppImage"),
                ("LD_LIBRARY_PATH", "/tmp/.mount_LampAb/usr/lib:"),
                ("PATH", "/tmp/.mount_LampAb/usr/bin:/usr/bin:/bin"),
                ("XDG_DATA_DIRS", "/tmp/.mount_LampAb/usr/share:/usr/share"),
                ("GTK_PATH", "/tmp/.mount_LampAb/usr/lib/gtk-3.0"),
                ("NOTE", "/tmp/.mount_LampAbc:x"),
                ("EMPTY", ""),
            ]),
            &HashSet::new(),
        );
        let want = [
            ("PATH", "/usr/bin:/bin"),
            ("XDG_DATA_DIRS", "/usr/share"),
            ("NOTE", "/tmp/.mount_LampAbc:x"),
            ("EMPTY", ""),
        ];
        assert_eq!(got, env(&want));
        // Installed from a package: nothing changes.
        let plain = env(&[("LD_LIBRARY_PATH", "/opt/lib:"), ("ARGV0", "x")]);
        assert_eq!(scrubbed_env(plain.clone(), &HashSet::new()), plain);
    }
    use crate::providers::ChatMessage;

    #[test]
    fn every_spec_has_docs_and_a_distinct_id() {
        let ids: HashSet<_> = SPECS.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), SPECS.len());
        for s in SPECS {
            assert!(s.docs_url.starts_with("https://"), "{}", s.id);
        }
        let wanted = [
            "claude", "codex", "gemini", "opencode", "kilo", "qwen", "crush", "devin", "aider", "strix",
        ];
        for w in wanted {
            assert!(spec(w).is_some(), "{w}");
        }
    }

    #[test]
    fn strix_scans_the_project_headless_with_a_private_instruction_file() {
        let o = spec("strix").unwrap().oneshot.as_ref().unwrap();
        assert_eq!(o.delivery, Delivery::File);
        assert_eq!(o.args.first(), Some(&"-n"));
        assert_eq!(o.args.last(), Some(&"--instruction-file"));
        assert!(o.args.windows(2).any(|w| w == ["--target", "."]));
    }

    #[test]
    fn devin_runs_print_mode_on_stdin_without_bypassing_permissions_or_trust() {
        let o = spec("devin").unwrap().oneshot.as_ref().unwrap();
        assert_eq!(o.delivery, Delivery::Stdin);
        assert_eq!(o.args, ["-p"]);
        for banned in [
            "dangerous",
            "yolo",
            "bypass",
            "--permission-mode",
            "--respect-workspace-trust",
        ] {
            assert!(!o.args.contains(&banned), "{banned}");
        }
    }

    #[test]
    fn argument_delivery_is_kept_only_where_nothing_else_is_documented() {
        let arg: Vec<_> = SPECS
            .iter()
            .filter(|s| s.oneshot.as_ref().is_some_and(|o| o.delivery == Delivery::Arg))
            .map(|s| s.id)
            .collect();
        assert_eq!(arg, ["opencode", "kilo"]);
    }

    #[test]
    fn auth_env_never_lists_another_providers_key() {
        for s in SPECS {
            for v in s.auth_env {
                assert!(!v.contains("GROQ") && !v.contains("OPENROUTER"), "{} {v}", s.id);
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
