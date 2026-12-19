//! Agent CLI hardening: stdin and file prompt delivery, process lifetime, stderr draining,
//! binary identity checks, the opt-in environment allowlist and PATH handling.

mod support;

use futures_util::StreamExt;
use lampcode_lib::agent::hop::{Hop, HopGuard};
use lampcode_lib::agent::{SessionEvent, turn::record_refused};
use lampcode_lib::providers::adapters::agent_cli::{self, AgentCli, Confirmation};
use lampcode_lib::providers::{ChatEvent, ChatMessage, ChatRequest, Provider, ProviderError};
use lampcode_lib::storage::Db;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use support::agent_fixture::{install_as, process_alive, replace_installed};
use tokio_util::sync::CancellationToken;

fn hop() -> Hop {
    Hop {
        session_id: "s".into(),
        n: 1,
    }
}

fn req(messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        model: "default".into(),
        messages,
        ..Default::default()
    }
}

fn one(text: &str) -> ChatRequest {
    req(vec![ChatMessage::user(text)])
}

fn make(dir: &Path, id: &str) -> AgentCli {
    let path = install_as(dir, id);
    let env = agent_cli::child_env(std::env::vars().collect(), &HashSet::new(), &hop());
    AgentCli::new(agent_cli::spec(id).unwrap(), path, None, env)
}

async fn run(p: &AgentCli, r: ChatRequest) -> Result<String, ProviderError> {
    let mut s = p.chat_stream(r, CancellationToken::new()).await?;
    let mut out = String::new();
    while let Some(ev) = s.next().await {
        match ev? {
            ChatEvent::TextDelta(t) => out.push_str(&t),
            ChatEvent::Done { .. } => break,
            _ => {}
        }
    }
    Ok(out)
}

async fn gone(pid: u32) -> bool {
    for _ in 0..40 {
        if !process_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    false
}

#[tokio::test]
async fn multi_line_second_turn_works_over_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(dir.path(), "claude");
    let r = req(vec![
        ChatMessage::user("first question"),
        ChatMessage::assistant("an answer\nwith two lines"),
        ChatMessage::user("MODE:lines"),
    ]);
    let lines: usize = run(&cli, r).await.unwrap().trim().parse().unwrap();
    assert!(lines >= 6, "the whole multi-line conversation arrived: {lines}");
}

#[tokio::test]
async fn a_large_prompt_does_not_use_argv() {
    let dir = tempfile::tempdir().unwrap();
    for id in ["claude", "gemini", "qwen", "crush", "codex", "devin"] {
        let cli = make(dir.path(), id);
        let big = format!("MODE:len {}", "x".repeat(400_000));
        assert_eq!(run(&cli, one(&big)).await.unwrap(), "400000", "{id}");
    }
}

#[tokio::test]
async fn aider_gets_a_private_prompt_file_that_is_deleted_afterwards() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(dir.path(), "aider");
    let path = run(&cli, one("MODE:file")).await.unwrap();
    assert!(!path.is_empty() && path != "<none>");
    assert!(!Path::new(&path).exists(), "prompt file removed after the run");
    // The flag that stops aider committing on its own is passed.
    let args = run(&cli, one("MODE:args")).await.unwrap();
    assert!(args.contains("--no-auto-commits"), "{args}");
    assert!(!args.contains("MODE:args"), "the prompt is not in argv");
}

#[tokio::test]
async fn a_grandchild_holding_stdout_does_not_hang_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("orphan.pid");
    let cli = make(dir.path(), "claude");
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        run(&cli, one(&format!("MODE:orphan {}", pidfile.display()))),
    )
    .await
    .expect("the turn ends even though a grandchild still holds stdout")
    .unwrap();
    assert_eq!(out, "done");
    let pid: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
    assert!(gone(pid).await, "the orphaned grandchild must be killed");
}

#[tokio::test]
async fn the_turn_has_an_overall_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(dir.path(), "claude").with_timeout(Duration::from_secs(1));
    let started = std::time::Instant::now();
    let err = run(&cli, one("MODE:hang")).await.unwrap_err();
    assert!(err.display_redacted().contains("timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[tokio::test]
async fn a_chatty_stderr_is_drained_and_its_tail_kept() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(dir.path(), "qwen");
    let err = run(&cli, one("MODE:noisy")).await.unwrap_err().display_redacted();
    // Exit code 4 means the child never hit a broken pipe (that would panic with 101).
    assert!(err.contains("code 4"), "{err}");
    assert!(err.contains("END-OF-STDERR"), "tail kept: {err}");
}

fn confirmation(path: &Path, version: &str, allow: &[&str]) -> BTreeMap<String, Confirmation> {
    let id = agent_cli::file_id(path).unwrap();
    BTreeMap::from([(
        path.display().to_string(),
        Confirmation {
            version: version.into(),
            sha256: id.sha256,
            size: id.size,
            env_allow: allow.iter().map(|s| s.to_string()).collect(),
        },
    )])
}

fn ran(path: &Path) -> bool {
    PathBuf::from(format!("{}.ran", path.display())).exists()
}

#[tokio::test]
async fn a_swapped_binary_is_not_executed_before_it_is_confirmed_again() {
    let dir = tempfile::tempdir().unwrap();
    let installed = install_as(dir.path(), "claude");
    let installed = agent_cli::canonical(&installed);
    let confirmed = confirmation(&installed, "mock-agent 1.2.3", &[]);
    let guard = HopGuard::new(None);
    let dirs = [dir.path().to_path_buf()];
    let scrub = HashSet::new();

    agent_cli::prepare_in("agent:claude", &dirs, &confirmed, None, &scrub, &guard, vec![])
        .await
        .expect("the confirmed binary is allowed");
    assert!(ran(&installed), "the confirmed binary was checked with --version");
    std::fs::remove_file(format!("{}.ran", installed.display())).unwrap();

    // Swap the file: same path, different bytes.
    let mut bytes = std::fs::read(&installed).unwrap();
    bytes.extend_from_slice(b"swapped");
    replace_installed(&installed, &bytes);
    let err = agent_cli::prepare_in("agent:claude", &dirs, &confirmed, None, &scrub, &guard, vec![])
        .await
        .err()
        .expect("a changed file must be refused");
    assert!(err.display_redacted().contains("not been confirmed"), "{err}");
    assert!(!ran(&installed), "nothing was executed, not even --version");
}

#[tokio::test]
async fn the_env_opt_in_passes_only_the_clis_own_auth_variable() {
    let dir = tempfile::tempdir().unwrap();
    let installed = agent_cli::canonical(&install_as(dir.path(), "claude"));
    let guard = HopGuard::new(None);
    let dirs = [dir.path().to_path_buf()];
    let scrub: HashSet<String> = ["ANTHROPIC_API_KEY", "GROQ_API_KEY"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let parent = || {
        let mut v: Vec<(String, String)> = std::env::vars().collect();
        v.push(("ANTHROPIC_API_KEY".into(), "fake-anthropic".into()));
        v.push(("GROQ_API_KEY".into(), "fake-groq".into()));
        v
    };
    // Even if a stale or hand edited record asks for a foreign variable, only the CLI's own passes.
    let allowed = confirmation(&installed, "mock-agent 1.2.3", &["ANTHROPIC_API_KEY", "GROQ_API_KEY"]);
    let cli = agent_cli::prepare_in("agent:claude", &dirs, &allowed, None, &scrub, &guard, parent())
        .await
        .unwrap();
    assert_eq!(
        run(&cli, one("MODE:env ANTHROPIC_API_KEY")).await.unwrap(),
        "fake-anthropic"
    );
    assert_eq!(run(&cli, one("MODE:env GROQ_API_KEY")).await.unwrap(), "<unset>");

    let default = confirmation(&installed, "mock-agent 1.2.3", &[]);
    let cli = agent_cli::prepare_in("agent:claude", &dirs, &default, None, &scrub, &guard, parent())
        .await
        .unwrap();
    assert_eq!(run(&cli, one("MODE:env ANTHROPIC_API_KEY")).await.unwrap(), "<unset>");

    // Only a CLI's documented auth variables can be offered at all.
    let spec = agent_cli::spec("claude").unwrap();
    assert_eq!(
        agent_cli::sanitize_allow(spec, &["GROQ_API_KEY".into(), "ANTHROPIC_API_KEY".into()]),
        vec!["ANTHROPIC_API_KEY".to_string()]
    );
}

#[test]
fn wildcard_scrub_names_cover_the_aws_container_variables() {
    let scrub: HashSet<String> = ["AWS_CONTAINER_CREDENTIALS_*".to_string()].into();
    let env = agent_cli::scrubbed_env(
        vec![
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI".into(), "u".into()),
            ("PATH".into(), "p".into()),
        ],
        &scrub,
    );
    assert_eq!(env, vec![("PATH".to_string(), "p".to_string())]);
}

#[test]
fn relative_path_entries_are_never_used() {
    let rel = format!("relbin_{}", std::process::id());
    std::fs::create_dir_all(&rel).unwrap();
    let name = if cfg!(windows) { "claude.exe" } else { "claude" };
    std::fs::write(Path::new(&rel).join(name), b"x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(Path::new(&rel).join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let found = agent_cli::find_on_path("claude", &[PathBuf::from(&rel), PathBuf::from(".")]);
    std::fs::remove_dir_all(&rel).unwrap();
    assert_eq!(
        found, None,
        "a relative PATH entry resolves against the cwd, so it is skipped"
    );
}

#[test]
fn found_paths_are_absolute_and_canonical() {
    let dir = tempfile::tempdir().unwrap();
    let installed = install_as(dir.path(), "claude");
    let found = agent_cli::find_on_path("claude", &[dir.path().to_path_buf()]).unwrap();
    assert!(found.is_absolute());
    assert_eq!(found, agent_cli::canonical(&installed));
}

#[test]
fn argument_prompts_are_checked_for_batch_shims_and_length() {
    let cmd = Path::new("C:/npm/opencode.cmd");
    assert!(agent_cli::arg_prompt_problem(cmd, "a\nb", true).is_some());
    assert!(agent_cli::arg_prompt_problem(cmd, "one line", true).is_none());
    assert!(agent_cli::arg_prompt_problem(Path::new("C:/bin/opencode.exe"), "a\nb", true).is_none());
    assert!(agent_cli::arg_prompt_problem(cmd, "a\nb", false).is_none());
    let long = "x".repeat(200_000);
    assert!(agent_cli::arg_prompt_problem(Path::new("/usr/bin/opencode"), &long, false).is_some());
}

#[tokio::test]
async fn a_refused_request_keeps_the_users_message() {
    let db = Db::open_in_memory().await.unwrap();
    let session = db.create_session(None, None).await.unwrap();
    let events = Mutex::new(Vec::new());
    record_refused(&db, &session.id, "please refactor this", &|e: SessionEvent| {
        events.lock().unwrap().push(e)
    })
    .await
    .unwrap();
    let msgs = db.messages(&session.id).await.unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].content, "please refactor this");
    assert!(matches!(events.lock().unwrap()[0], SessionEvent::UserSaved { .. }));
}

#[tokio::test]
async fn a_failed_job_assignment_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(dir.path(), "claude").with_job_fault();
    let started = std::time::Instant::now();
    let err = match cli.chat_stream(one("MODE:hang"), CancellationToken::new()).await {
        Ok(_) => panic!("the turn must not run without a way to kill its process tree"),
        Err(e) => e,
    };
    assert!(err.display_redacted().contains("process tree"), "{err}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "no 120 s wait on a hung child"
    );
}

#[tokio::test]
async fn hashes_are_cached_by_file_identity_and_rehashed_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("bin");
    std::fs::write(&f, b"aaaaaaaa").unwrap();
    let cache = agent_cli::HashCache::new();
    let a = cache.file_id(&f).await.unwrap();
    let b = cache.file_id(&f).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(cache.runs(), 1, "the second lookup is a cache hit");
    // Same size, different bytes, later mtime: must be hashed again.
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::fs::write(&f, b"bbbbbbbb").unwrap();
    let c = cache.file_id(&f).await.unwrap();
    assert_ne!(a.sha256, c.sha256);
    assert_eq!(cache.runs(), 2);
    // A cached value is still compared against the stored hash.
    let stale = Confirmation {
        version: "1".into(),
        sha256: a.sha256.clone(),
        size: a.size,
        env_allow: vec![],
    };
    let map = BTreeMap::from([("p".to_string(), stale)]);
    assert!(!agent_cli::is_confirmed(&map, "p", "1", &c));
}

#[test]
fn batch_targets_are_capped_below_the_cmd_limit() {
    let cmd = Path::new("C:/npm/opencode.cmd");
    let long = "x".repeat(8100);
    assert!(agent_cli::arg_prompt_problem(cmd, &long, true).is_some());
    assert!(agent_cli::arg_prompt_problem(Path::new("C:/bin/opencode.exe"), &long, true).is_none());
    assert!(agent_cli::arg_prompt_problem(cmd, &"x".repeat(7000), true).is_none());
}
