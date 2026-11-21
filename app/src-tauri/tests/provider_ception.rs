//! Recursion guard, chain validation and the agent CLI adapter against a mock CLI.

mod support;

use futures_util::StreamExt;
use lampcode_lib::agent::hop::{CeptionKind, Hop, HopGuard, MAX_HOPS};
use lampcode_lib::providers::adapters::agent_cli::{self, AgentCli};
use lampcode_lib::providers::chain::{Chain, ChainContext, ChainError, validate, validate_with};
use lampcode_lib::providers::{ChatEvent, ChatMessage, ChatRequest, Provider, ProviderError};
use lampcode_lib::storage::ModelRef;
use std::collections::HashSet;
use std::time::Duration;
use support::agent_fixture::{install_as, process_alive};
use tokio_util::sync::CancellationToken;

fn req(text: &str) -> ChatRequest {
    ChatRequest {
        model: "default".into(),
        messages: vec![ChatMessage::user(text)],
        ..Default::default()
    }
}

fn parent_env(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::env::vars().collect();
    v.extend(extra.iter().map(|(k, val)| (k.to_string(), val.to_string())));
    v
}

fn make(dir: &std::path::Path, id: &str, hop: &Hop, extra_env: &[(&str, &str)], scrub: &[&str]) -> AgentCli {
    let path = install_as(dir, id);
    let scrub: HashSet<String> = scrub.iter().map(|s| s.to_string()).collect();
    let env = agent_cli::child_env(parent_env(extra_env), &scrub, hop);
    AgentCli::new(agent_cli::spec(id).unwrap(), path, None, env)
}

async fn collect(p: &AgentCli, text: &str) -> Result<String, ProviderError> {
    let mut s = p.chat_stream(req(text), CancellationToken::new()).await?;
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

#[tokio::test]
async fn mock_loop_lampcode_scout_lampcode_is_blocked() {
    // LampCode (A) starts an agent backend, which stands in for ScoutCode -> OpenCode and calls
    // back into LampCode with whatever hop it was given.
    let a = HopGuard::new(None);
    let hop = a.outgoing().unwrap();
    assert_eq!(hop.n, 1);
    let dir = tempfile::tempdir().unwrap();
    let cli = make(dir.path(), "opencode", &hop, &[], &[]);
    let relayed = collect(&cli, "MODE:hop").await.unwrap();
    let back = Hop::parse(relayed.trim()).expect("the CLI saw LAMPCODE_HOP");
    assert_eq!(back.session_id, a.own_id());

    // The request comes back to LampCode A: it already went through us.
    let err = a.check(Some(&back)).unwrap_err();
    assert_eq!(err.kind, CeptionKind::Loop);
    // A different LampCode instance is not fooled into thinking it is a loop, but still counts hops.
    let b = HopGuard::new(None);
    assert!(b.check(Some(&back)).is_ok());
}

#[test]
fn fourth_hop_refused() {
    let g = HopGuard::new(None);
    for n in 0..MAX_HOPS {
        let h = Hop {
            session_id: "other-session".into(),
            n,
        };
        assert!(g.check(Some(&h)).is_ok(), "hop {n} is allowed");
    }
    let fourth = Hop {
        session_id: "other-session".into(),
        n: MAX_HOPS,
    };
    assert_eq!(g.check(Some(&fourth)).unwrap_err().kind, CeptionKind::TooDeep);
    assert!(g.check(None).is_ok());

    // A LampCode launched deep inside a chain cannot start another agent backend.
    let deep = HopGuard::new(Some(&format!("other-session:{MAX_HOPS}")));
    assert_eq!(deep.outgoing().unwrap_err().kind, CeptionKind::TooDeep);
    let shallow = HopGuard::new(Some("other-session:1"));
    let out = shallow.outgoing().unwrap();
    assert_eq!((out.session_id.as_str(), out.n), ("other-session", 2));
}

fn step(p: &str) -> ModelRef {
    ModelRef {
        provider_id: p.into(),
        model_id: "m".into(),
    }
}

#[test]
fn self_routing_chain_fails_validation() {
    let chain = |steps: &[&str]| Chain {
        name: "c".into(),
        steps: steps.iter().map(|s| step(s)).collect(),
    };
    assert!(validate(&chain(&["groq", "agent:claude", "agent:codex"])).is_ok());
    // LampCode itself in the chain.
    assert!(matches!(
        validate(&chain(&["groq", "lampcode"])),
        Err(ChainError::SelfRouting { step: 1, .. })
    ));
    assert!(matches!(
        validate(&chain(&["agent:lampcode"])),
        Err(ChainError::SelfRouting { step: 0, .. })
    ));
    // The same agent backend twice can loop back on itself.
    assert!(matches!(
        validate(&chain(&["agent:claude", "groq", "agent:claude"])),
        Err(ChainError::SelfRouting { step: 2, .. })
    ));
    // A provider whose base URL is one of LampCode's own endpoints.
    let ctx = ChainContext {
        lampcode_endpoints: vec!["127.0.0.1:7777".into()],
        base_url_of: Box::new(|id| (id == "mine").then(|| "http://127.0.0.1:7777/v1".to_string())),
    };
    assert!(matches!(
        validate_with(&chain(&["mine"]), &ctx),
        Err(ChainError::SelfRouting { step: 0, .. })
    ));
    assert!(validate_with(&chain(&["groq"]), &ctx).is_ok());
}

#[tokio::test]
async fn agent_cli_streams_stdout_as_text_deltas() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(
        dir.path(),
        "claude",
        &Hop {
            session_id: "s".into(),
            n: 1,
        },
        &[],
        &[],
    );
    let mut s = cli
        .chat_stream(req("MODE:stream"), CancellationToken::new())
        .await
        .unwrap();
    let mut deltas = vec![];
    while let Some(ev) = s.next().await {
        match ev.unwrap() {
            ChatEvent::TextDelta(t) => deltas.push(t),
            ChatEvent::Done { stop_reason } => {
                assert_eq!(stop_reason, "stop");
                break;
            }
            _ => {}
        }
    }
    assert!(deltas.len() >= 2, "output arrives incrementally: {deltas:?}");
    assert_eq!(deltas.concat(), "alpha beta");
}

#[tokio::test]
async fn agent_cli_uses_documented_flags_and_stdin_for_codex() {
    let dir = tempfile::tempdir().unwrap();
    let hop = Hop {
        session_id: "s".into(),
        n: 1,
    };
    let claude = make(dir.path(), "claude", &hop, &[], &[]);
    // The prompt travels on stdin, never in argv.
    let args = collect(&claude, "MODE:args").await.unwrap();
    assert_eq!(args, "-p");
    let codex = make(dir.path(), "codex", &hop, &[], &[]);
    assert_eq!(collect(&codex, "MODE:echo via stdin").await.unwrap(), "via stdin");
}

#[tokio::test]
async fn agent_cli_child_gets_hop_and_no_lampcode_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let hop = Hop {
        session_id: "sess".into(),
        n: 2,
    };
    let cli = make(
        dir.path(),
        "gemini",
        &hop,
        &[
            ("FAKE_PROVIDER_KEY", "sk-should-not-leak"),
            ("LAMPCODE_OTHER", "x"),
            ("KEEP_ME", "yes"),
        ],
        &["FAKE_PROVIDER_KEY"],
    );
    assert_eq!(collect(&cli, "MODE:hop").await.unwrap(), "sess:2");
    assert_eq!(collect(&cli, "MODE:env FAKE_PROVIDER_KEY").await.unwrap(), "<unset>");
    assert_eq!(collect(&cli, "MODE:env LAMPCODE_OTHER").await.unwrap(), "<unset>");
    assert_eq!(collect(&cli, "MODE:env KEEP_ME").await.unwrap(), "yes");
}

#[tokio::test]
async fn agent_cli_failure_reports_exit_and_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let cli = make(
        dir.path(),
        "qwen",
        &Hop {
            session_id: "s".into(),
            n: 1,
        },
        &[],
        &[],
    );
    let err = collect(&cli, "MODE:fail").await.unwrap_err();
    let shown = err.display_redacted();
    assert!(shown.contains('3') && shown.contains("boom"), "{shown}");
}

#[tokio::test]
async fn cancel_kills_the_whole_process_tree() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("grandchild.pid");
    let cli = make(
        dir.path(),
        "opencode",
        &Hop {
            session_id: "s".into(),
            n: 1,
        },
        &[],
        &[],
    );
    let cancel = CancellationToken::new();
    let prompt = format!("MODE:spawn {}", pidfile.display());
    let mut s = cli.chat_stream(req(&prompt), cancel.clone()).await.unwrap();
    // Wait until the CLI says it started its grandchild.
    let first = tokio::time::timeout(Duration::from_secs(20), s.next())
        .await
        .expect("output in time");
    assert!(matches!(first, Some(Ok(ChatEvent::TextDelta(_)))));
    let pid: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
    assert!(process_alive(pid), "grandchild is running before the cancel");

    cancel.cancel();
    let end = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(ev) = s.next().await {
            if let Err(e) = ev {
                return Some(e);
            }
        }
        None
    })
    .await
    .expect("stream ends after cancel");
    assert_eq!(end, Some(ProviderError::Cancelled));
    let mut gone = false;
    for _ in 0..40 {
        if !process_alive(pid) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(gone, "the grandchild must be killed with its parent");
}

#[tokio::test]
async fn detect_lists_path_and_version() {
    let dir = tempfile::tempdir().unwrap();
    install_as(dir.path(), "claude");
    let found = agent_cli::detect(&[dir.path().to_path_buf()], &HashSet::new(), Duration::from_secs(20)).await;
    assert_eq!(found.len(), agent_cli::SPECS.len());
    let claude = found.iter().find(|c| c.id == "claude").unwrap();
    assert!(claude.path.as_deref().unwrap().contains("claude"));
    assert_eq!(claude.version.as_deref(), Some("mock-agent 1.2.3"));
    let aider = found.iter().find(|c| c.id == "aider").unwrap();
    assert!(aider.path.is_none() && aider.version.is_none());
}

#[test]
fn unsupported_cli_is_listed_but_marked() {
    assert_eq!(
        agent_cli::UNSUPPORTED_REASON,
        "unsupported: no documented non-interactive mode"
    );
    assert!(
        agent_cli::SPECS
            .iter()
            .all(|s| s.oneshot.is_some() == !s.is_unsupported())
    );
}

#[test]
fn confirmation_is_per_path_and_version() {
    use std::collections::BTreeMap;
    let id = agent_cli::FileId {
        sha256: "aa".into(),
        size: 1,
    };
    let mut m = BTreeMap::new();
    m.insert(
        "/usr/bin/claude".to_string(),
        agent_cli::Confirmation {
            version: "1.0".into(),
            sha256: "aa".into(),
            size: 1,
            env_allow: vec![],
        },
    );
    assert!(agent_cli::is_confirmed(&m, "/usr/bin/claude", "1.0", &id));
    assert!(!agent_cli::is_confirmed(&m, "/usr/bin/claude", "1.1", &id));
    assert!(!agent_cli::is_confirmed(&m, "/opt/claude", "1.0", &id));
}
