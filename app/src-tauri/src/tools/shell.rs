//! `shell` (bash on Linux, PowerShell on Windows) plus `shell_output` and `shell_kill` for
//! background processes.

use super::vault::{VaultEffect, VaultUseKind, pick};
use super::{Effect, Tool, ToolCtx, ToolOutput, parse, truncate_middle};
use crate::providers::ToolSpec;
use crate::pty::{Status, clean};
use crate::security::redact;
use age::secrecy::ExposeSecret;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const DEFAULT_TIMEOUT_SECS: u64 = 120;
pub const MAX_TIMEOUT_SECS: u64 = 600;
const SHELL_CAP_CHARS: usize = 30_000;

fn shell_name() -> &'static str {
    if cfg!(windows) { "PowerShell" } else { "bash" }
}

fn finish(text: &str) -> String {
    truncate_middle(&redact(text), SHELL_CAP_CHARS)
}

fn status_line(s: Status) -> String {
    match s {
        Status::Running => "running".into(),
        Status::Exited(c) => format!("exited with code {c}"),
        Status::Killed => "killed".into(),
    }
}

pub struct Shell;

#[derive(Deserialize)]
struct ShellArgs {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timeout_seconds: Option<u64>,
    #[serde(default)]
    background: bool,
    /// Vault entries to pass as environment variables.
    #[serde(default)]
    vault: Vec<String>,
}

#[async_trait]
impl Tool for Shell {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell".into(),
            description: format!(
                "Run a command in {} inside a terminal, in the project folder unless cwd is given. Waits up to timeout_seconds (default {DEFAULT_TIMEOUT_SECS}, max {MAX_TIMEOUT_SECS}), then kills it. Set background to true for servers and watchers, then use shell_output and shell_kill. Commands can not read input.",
                shell_name()
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "cwd": {"type": "string", "description": "Working folder (default: project root)"},
                    "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT_SECS},
                    "background": {"type": "boolean"},
                    "vault": {"type": "array", "items": {"type": "string"},
                        "description": "Vault entries this command needs, by name. Each becomes an environment variable for this command only."}
                },
                "required": ["command"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        let a: ShellArgs = parse(args)?;
        if a.command.trim().is_empty() {
            return Err("command is empty".into());
        }
        let cwd = ctx.check(a.cwd.as_deref().unwrap_or("."))?;
        let secret = cwd
            .secret
            .clone()
            .map(|p| (cwd.display.clone(), p))
            .or_else(|| ctx.guard.secret_in_command(&a.command, &cwd.path))
            .map(|(word, pattern)| {
                format!(
                    "Uses {word}, which looks like it contains secrets ({pattern}). The model gets what this prints"
                )
            });
        if !a.vault.is_empty() {
            return Ok(Effect::Vault(Box::new(VaultEffect {
                entries: pick(&a.vault, ctx)?,
                action: VaultUseKind::Command {
                    command: a.command,
                    cwd,
                    secret,
                },
            })));
        }
        Ok(Effect::Exec {
            command: a.command,
            cwd,
            secret,
        })
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: ShellArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let cwd = match ctx.check(a.cwd.as_deref().unwrap_or(".")) {
            Ok(c) if c.path.is_dir() => c,
            Ok(c) => return ToolOutput::err(format!("{} is not a folder", c.display)),
            Err(e) => return ToolOutput::err(e),
        };
        let mut env = ctx.env.to_vec();
        for name in &a.vault {
            let Some((_, value)) = ctx.secrets.iter().find(|(n, _)| n == name) else {
                return ToolOutput::err(format!("The vault entry {name} was not unlocked for this command."));
            };
            env.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
            env.push((name.clone(), value.expose_secret().to_string()));
        }
        let session = match ctx.shells.spawn(&a.command, &cwd.path, &env, Arc::clone(&ctx.mask)) {
            Ok(s) => s,
            Err(e) => return ToolOutput::err(e),
        };
        if a.background {
            session.wait(Duration::from_secs(1)).await;
            let early = session.take_new();
            let status = session.status();
            return ToolOutput::ok(format!(
                "Started {} in the background ({}). Use shell_output with id \"{}\" to read more, shell_kill to stop it.\n{}",
                session.id,
                status_line(status),
                session.id,
                finish(&early)
            ));
        }
        let out = Arc::clone(&ctx.on_output);
        session.set_listener(Some(Arc::new(move |chunk: String| {
            let c = clean(&chunk);
            if !c.is_empty() {
                out(c);
            }
        })));
        let timeout = a
            .timeout_seconds
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS);
        let ended = tokio::select! {
            ended = session.wait(Duration::from_secs(timeout)) => ended,
            _ = ctx.cancel.cancelled() => {
                session.kill();
                session.wait(Duration::from_secs(3)).await;
                session.set_listener(None);
                ctx.shells.forget(&session.id);
                return ToolOutput::err(format!("{}\n[cancelled; the command and its child processes were killed]", finish(&session.output())));
            }
        };
        session.set_listener(None);
        if !ended {
            session.kill();
            session.wait(Duration::from_secs(3)).await;
            ctx.shells.forget(&session.id);
            return ToolOutput::err(format!(
                "{}\n[timed out after {timeout}s; the command and its child processes were killed]",
                finish(&session.output())
            ));
        }
        ctx.shells.forget(&session.id);
        let status = session.status();
        let body = finish(session.output().trim_end());
        match status {
            Status::Exited(0) => ToolOutput::ok(if body.is_empty() {
                "[exit code 0, no output]".into()
            } else {
                format!("{body}\n[exit code 0]")
            }),
            s => ToolOutput::err(format!("{body}\n[{}]", status_line(s))),
        }
    }
}

pub struct ShellOutput;

#[derive(Deserialize)]
struct OutputArgs {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    wait_seconds: Option<u64>,
}

#[async_trait]
impl Tool for ShellOutput {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell_output".into(),
            description:
                "Read new output from a background command started with shell. Without id, lists background commands."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "wait_seconds": {"type": "integer", "minimum": 0, "maximum": 60, "description": "Wait this long for more output or for it to end"}
                }
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, _args: &Value, _ctx: &ToolCtx) -> Result<Effect, String> {
        Ok(Effect::None)
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: OutputArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let Some(id) = a.id else {
            let list = ctx.shells.list();
            if list.is_empty() {
                return ToolOutput::ok("No background commands.");
            }
            return ToolOutput::ok(
                list.iter()
                    .map(|s| format!("{}: {} ({})", s.id, s.command, status_line(s.status())))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        };
        let Some(s) = ctx.shells.get(&id) else {
            return ToolOutput::err(format!("no background command with id {id}"));
        };
        if let Some(w) = a.wait_seconds.filter(|w| *w > 0) {
            tokio::select! {
                _ = s.wait(Duration::from_secs(w.min(60))) => {}
                _ = ctx.cancel.cancelled() => {}
            }
        }
        let new = s.take_new();
        let status = s.status();
        if status != Status::Running {
            ctx.shells.forget(&id);
        }
        ToolOutput::ok(format!("{}\n[{id} {}]", finish(new.trim_end()), status_line(status)))
    }
}

pub struct ShellKill;

#[derive(Deserialize)]
struct KillArgs {
    id: String,
}

#[async_trait]
impl Tool for ShellKill {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell_kill".into(),
            description: "Stop a background command and everything it started.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn effect(&self, _args: &Value, _ctx: &ToolCtx) -> Result<Effect, String> {
        Ok(Effect::None)
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: KillArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let Some(s) = ctx.shells.get(&a.id) else {
            return ToolOutput::err(format!("no background command with id {}", a.id));
        };
        s.kill();
        s.wait(Duration::from_secs(3)).await;
        ctx.shells.forget(&a.id);
        ToolOutput::ok(format!("{}\n[{} killed]", finish(s.take_new().trim_end()), a.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::fs::tests::ctx;
    use std::sync::Mutex;

    #[tokio::test]
    async fn echo_round_trip_streams_output() {
        let d = tempfile::tempdir().unwrap();
        let mut c = ctx(d.path());
        let seen = Arc::new(Mutex::new(String::new()));
        let s2 = Arc::clone(&seen);
        c.on_output = Arc::new(move |t| s2.lock().unwrap().push_str(&t));
        let out = Shell.run(json!({"command": "echo lamp-round-trip"}), &c).await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("lamp-round-trip"), "{}", out.content);
        assert!(out.content.ends_with("[exit code 0]"), "{}", out.content);
        assert!(seen.lock().unwrap().contains("lamp-round-trip"));
        assert!(c.shells.list().is_empty(), "finished foreground commands are forgotten");
    }

    #[tokio::test]
    async fn failing_command_reports_its_exit_code() {
        let d = tempfile::tempdir().unwrap();
        let out = Shell.run(json!({"command": "exit 3"}), &ctx(d.path())).await;
        assert!(out.is_error);
        assert!(out.content.contains("exited with code 3"), "{}", out.content);
    }

    #[tokio::test]
    async fn commands_run_in_the_project_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("marker-file.txt"), "x").unwrap();
        let cmd = if cfg!(windows) { "Get-ChildItem -Name" } else { "ls" };
        let out = Shell.run(json!({"command": cmd}), &ctx(d.path())).await;
        assert!(out.content.contains("marker-file.txt"), "{}", out.content);
    }

    fn sleeper() -> &'static str {
        if cfg!(windows) {
            "Start-Sleep -Seconds 30"
        } else {
            "sleep 30"
        }
    }

    #[tokio::test]
    async fn timeout_kills() {
        let d = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let out = Shell
            .run(json!({"command": sleeper(), "timeout_seconds": 2}), &ctx(d.path()))
            .await;
        assert!(out.is_error);
        assert!(out.content.contains("timed out after 2s"), "{}", out.content);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn background_list_and_kill() {
        let d = tempfile::tempdir().unwrap();
        let c = ctx(d.path());
        let out = Shell.run(json!({"command": sleeper(), "background": true}), &c).await;
        assert!(
            out.content.starts_with("Started sh1 in the background (running)"),
            "{}",
            out.content
        );
        let pid = c.shells.get("sh1").unwrap().pid.unwrap();
        let list = ShellOutput.run(json!({}), &c).await;
        assert!(
            list.content.starts_with("sh1: ") && list.content.contains("(running)"),
            "{}",
            list.content
        );
        let killed = ShellKill.run(json!({"id": "sh1"}), &c).await;
        assert!(killed.content.ends_with("[sh1 killed]"), "{}", killed.content);
        assert!(c.shells.get("sh1").is_none());
        let mut gone = false;
        for _ in 0..40 {
            if !alive(pid) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(gone, "process {pid} still alive");
    }

    #[tokio::test]
    async fn cancel_kills_the_running_command() {
        let d = tempfile::tempdir().unwrap();
        let c = ctx(d.path());
        let cancel = c.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            cancel.cancel();
        });
        let out = Shell.run(json!({"command": sleeper()}), &c).await;
        assert!(out.is_error && out.content.contains("[cancelled"), "{}", out.content);
    }

    fn alive(pid: u32) -> bool {
        if cfg!(windows) {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
        } else {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    }
}
