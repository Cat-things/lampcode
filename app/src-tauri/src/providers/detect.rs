//! Startup detection of local model servers. Probes 127.0.0.1 only, on the
//! default ports of the bundled presets tagged `local`, and reports what
//! answered. Detection never configures anything: results are hints for the
//! Providers page and change neither the allowlist nor any preset state.

use super::preset::{Preset, Protocol, Tag};
use crate::security::net::GuardedClient;
use serde::Serialize;
use specta::Type;
use std::collections::BTreeMap;
use std::time::Duration;

/// Per request, covering connect and body.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const LOOPBACK: &str = "127.0.0.1";
/// Models lists can be long. Anything larger than this is not read.
const MAX_BODY: usize = 1024 * 1024;

/// Defaults that older builds of a server used. The current default always
/// comes from the preset; this only adds the old port to probe. llama.cpp
/// moved from 8080 to 9931.
const LEGACY_PORTS: &[(&str, u16)] = &[("llamacpp", 8080)];

/// Servers whose `/v1/models` entries say `owned_by: "llamacpp"`: llama.cpp
/// itself and llamafile, which is built on it.
const LLAMACPP_FAMILY: &[&str] = &["llamacpp", "llamafile"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Openai,
    Ollama,
}

/// One port to probe, with the presets that use it as their default.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub port: u16,
    pub path: String,
    pub kind: Kind,
    /// `(preset id, preset name)`.
    pub candidates: Vec<(String, String)>,
}

impl Target {
    pub fn url(&self) -> String {
        format!("http://{LOOPBACK}:{}{}", self.port, self.path)
    }
}

/// A local server that answered. `preset_id` is set only when exactly one
/// preset fits; otherwise `candidates` lists the presets to choose from.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectedServer {
    pub port: u16,
    pub preset_id: Option<String>,
    pub candidates: Vec<String>,
    pub label: String,
    /// The server answered 401: it needs a key.
    pub auth_required: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DetectState {
    pub scanning: bool,
    pub servers: Vec<DetectedServer>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ProbeError {
    #[error("{0} is not a loopback address")]
    NotLoopback(String),
    #[error("no answer")]
    NoAnswer,
}

/// Only loopback may be probed: never the LAN, never a hostname that merely
/// starts with "localhost".
pub fn require_loopback(url: &str) -> Result<reqwest::Url, ProbeError> {
    let parsed = reqwest::Url::parse(url).map_err(|_| ProbeError::NotLoopback(url.into()))?;
    let ok = parsed.scheme() == "http" && parsed.host_str().is_some_and(super::preset::is_loopback_host);
    if ok {
        Ok(parsed)
    } else {
        Err(ProbeError::NotLoopback(parsed.host_str().unwrap_or("").to_string()))
    }
}

pub struct Probed {
    pub status: u16,
    /// `None` when the body was not JSON or was too large.
    pub body: Option<serde_json::Value>,
}

/// One GET to a loopback URL through the guarded client. The host is allowed
/// for this request only (`request_once_to`), so nothing is added to the
/// allowlist and no port stays open.
pub async fn probe_get(client: &GuardedClient, url: &str) -> Result<Probed, ProbeError> {
    let parsed = require_loopback(url)?;
    let host = parsed.host_str().unwrap_or(LOOPBACK).to_string();
    let rb = client
        .request_once_to_no_redirect(reqwest::Method::GET, url, &host)
        .map_err(|_| ProbeError::NoAnswer)?;
    let mut resp = rb
        .header("accept", "application/json")
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
        .map_err(|_| ProbeError::NoAnswer)?;
    let status = resp.status().as_u16();
    let mut buf: Vec<u8> = Vec::new();
    let mut too_big = false;
    while let Ok(Some(chunk)) = resp.chunk().await {
        buf.extend_from_slice(&chunk);
        if buf.len() > MAX_BODY {
            too_big = true;
            break;
        }
    }
    let body = if too_big {
        None
    } else {
        serde_json::from_slice(&buf).ok()
    };
    Ok(Probed { status, body })
}

/// The probe list: every local preset on a loopback http URL, grouped by
/// port, plus the legacy ports. Ports come from the presets, not from here.
pub fn targets_from(presets: &[Preset]) -> Vec<Target> {
    let none = BTreeMap::new();
    let mut groups: BTreeMap<(u16, String, Kind), Vec<(String, String)>> = BTreeMap::new();
    let mut keys: BTreeMap<&str, (u16, String, Kind)> = BTreeMap::new();
    for p in presets.iter().filter(|p| p.tags.contains(&Tag::Local)) {
        let kind = match p.protocol {
            Protocol::OpenaiChat => Kind::Openai,
            Protocol::Ollama => Kind::Ollama,
            _ => continue,
        };
        if !p.is_loopback(&none) {
            continue;
        }
        let Ok(url) = url::Url::parse(&p.base_url) else {
            continue;
        };
        if url.scheme() != "http" {
            continue;
        }
        let Some(port) = url.port_or_known_default() else {
            continue;
        };
        let base = url.path().trim_end_matches('/');
        let path = match kind {
            Kind::Openai => format!("{base}/models"),
            Kind::Ollama => format!("{base}/api/tags"),
        };
        let key = (port, path, kind);
        keys.insert(p.id.as_str(), key.clone());
        groups.entry(key).or_default().push((p.id.clone(), p.name.clone()));
    }
    for (id, port) in LEGACY_PORTS {
        let Some(p) = presets.iter().find(|p| p.id == *id) else {
            continue;
        };
        let Some((_, path, kind)) = keys.get(id) else { continue };
        let list = groups.entry((*port, path.clone(), *kind)).or_default();
        if !list.iter().any(|(i, _)| i == id) {
            list.push((p.id.clone(), p.name.clone()));
        }
    }
    groups
        .into_iter()
        .map(|((port, path, kind), candidates)| Target {
            port,
            path,
            kind,
            candidates,
        })
        .collect()
}

/// Keep the candidates that a documented response signature allows. Never
/// narrows to nothing.
pub fn narrow(candidates: &[String], body: &serde_json::Value) -> Vec<String> {
    let owners: Vec<&str> = body["data"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["owned_by"].as_str()).collect())
        .unwrap_or_default();
    if owners.is_empty() {
        return candidates.to_vec();
    }
    let llamacpp = owners.contains(&"llamacpp");
    let kept: Vec<String> = candidates
        .iter()
        .filter(|id| {
            if llamacpp {
                LLAMACPP_FAMILY.contains(&id.as_str())
            } else {
                id.as_str() != "llamacpp"
            }
        })
        .cloned()
        .collect();
    if kept.is_empty() { candidates.to_vec() } else { kept }
}

/// Does this look like what the target's protocol answers with?
fn shaped(kind: Kind, body: &serde_json::Value) -> bool {
    match kind {
        Kind::Openai => body["data"].is_array() || body["object"] == "list",
        Kind::Ollama => body["models"].is_array(),
    }
}

/// TabbyAPI and text-generation-webui both listen on 5000 with the same
/// `/v1/models`. The OpenAPI document of TabbyAPI is titled "TabbyAPI".
async fn tabby_title(client: &GuardedClient, port: u16) -> Option<String> {
    let url = format!("http://{LOOPBACK}:{port}/openapi.json");
    let p = probe_get(client, &url).await.ok()?;
    if p.status != 200 {
        return None;
    }
    p.body?["info"]["title"].as_str().map(str::to_string)
}

async fn scan_one(client: &GuardedClient, t: &Target) -> Option<DetectedServer> {
    let probed = probe_get(client, &t.url()).await.ok()?;
    let (body, auth_required) = match (probed.status, probed.body) {
        (200, Some(b)) if shaped(t.kind, &b) => (b, false),
        // A key-protected server is still there. Only an error-shaped JSON
        // body counts, since plenty of unrelated services answer 401.
        (401, Some(b)) if t.kind == Kind::Openai && b.get("error").is_some() => (b, true),
        _ => return None,
    };
    let ids: Vec<String> = t.candidates.iter().map(|(id, _)| id.clone()).collect();
    let mut ids = narrow(&ids, &body);
    if ids.len() > 1
        && ids.iter().any(|i| i == "tabbyapi")
        && let Some(title) = tabby_title(client, t.port).await
    {
        // Only a positive match attributes. Any other title proves nothing about the
        // remaining candidate, so both stay listed for the user to choose.
        if title == "TabbyAPI" {
            ids = vec!["tabbyapi".into()];
        }
    }
    let preset_id = (ids.len() == 1).then(|| ids[0].clone());
    let label = match &preset_id {
        Some(id) => {
            let name = t.candidates.iter().find(|(i, _)| i == id).map(|(_, n)| n.as_str());
            format!("{} on :{}", name.unwrap_or(id), t.port)
        }
        None => match t.kind {
            Kind::Openai => format!("a local OpenAI-compatible server on :{}", t.port),
            Kind::Ollama => format!("a local Ollama server on :{}", t.port),
        },
    };
    Some(DetectedServer {
        port: t.port,
        preset_id,
        candidates: ids,
        label,
        auth_required,
    })
}

/// Probe every target in parallel and return what answered, by port.
pub async fn scan_targets(client: &GuardedClient, targets: &[Target]) -> Vec<DetectedServer> {
    let results = futures_util::future::join_all(targets.iter().map(|t| scan_one(client, t))).await;
    let mut by_port: BTreeMap<u16, DetectedServer> = BTreeMap::new();
    for s in results.into_iter().flatten() {
        by_port.entry(s.port).or_insert(s);
    }
    by_port.into_values().collect()
}

/// Probe 127.0.0.1 on the default port of every local preset.
pub async fn scan(client: &GuardedClient, presets: &[Preset]) -> Vec<DetectedServer> {
    scan_targets(client, &targets_from(presets)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::preset::{PresetRegistry, source_builtin_dir};
    use crate::security::net::{Allowlist, GuardedClient};
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};
    use std::time::{Duration, Instant};

    fn bundled() -> Vec<Preset> {
        PresetRegistry::load(&source_builtin_dir(), None)
            .unwrap()
            .all()
            .cloned()
            .collect()
    }

    fn client() -> GuardedClient {
        GuardedClient::new(Allowlist::new())
    }

    /// A server answering the given paths with a fixed status and body.
    async fn serve(routes: Vec<(&'static str, u16, &'static str)>) -> u16 {
        let mut app = Router::new();
        for (path, status, body) in routes {
            app = app.route(
                path,
                get(move || async move {
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [("content-type", "application/json")],
                        body,
                    )
                        .into_response()
                }),
            );
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    }

    async fn stalled() -> u16 {
        let app = Router::new().fallback(get(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "late"
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    }

    fn target(port: u16, ids: &[&str]) -> Target {
        Target {
            port,
            path: "/v1/models".into(),
            kind: Kind::Openai,
            candidates: ids.iter().map(|i| ((*i).to_string(), format!("{i} name"))).collect(),
        }
    }

    const MODELS: &str = r#"{"object":"list","data":[{"id":"m1","object":"model","owned_by":"someone"}]}"#;

    #[test]
    fn targets_come_from_the_local_presets() {
        let t = targets_from(&bundled());
        let on = |port: u16| t.iter().find(|x| x.port == port).unwrap();
        assert!(on(1234).candidates.iter().any(|(id, _)| id == "lmstudio"));
        assert!(on(9931).candidates.iter().any(|(id, _)| id == "llamacpp"));
        assert_eq!(on(11434).path, "/api/tags");
        assert_eq!(on(11434).kind, Kind::Ollama);
        assert_eq!(on(12434).path, "/engines/v1/models");
        // Every bundled preset tagged local is covered, none invented.
        for p in bundled().iter().filter(|p| p.tags.contains(&Tag::Local)) {
            let port = url::Url::parse(&p.base_url).unwrap().port().unwrap();
            assert!(on(port).candidates.iter().any(|(id, _)| id == &p.id), "{}", p.id);
        }
    }

    #[test]
    fn colliding_ports_list_every_candidate_and_llamacpp_also_probes_its_legacy_port() {
        let t = targets_from(&bundled());
        let ids = |port: u16| -> Vec<String> {
            let mut v: Vec<String> = t
                .iter()
                .find(|x| x.port == port)
                .unwrap()
                .candidates
                .iter()
                .map(|(id, _)| id.clone())
                .collect();
            v.sort();
            v
        };
        assert_eq!(ids(8080), ["llamacpp", "llamafile", "localai", "mlx-lm"]);
        assert_eq!(ids(5000), ["tabbyapi", "textgen-webui"]);
        assert_eq!(ids(9931), ["llamacpp"]);
    }

    #[test]
    fn detect_never_probes_non_loopback() {
        // A pack tagged local that points at the LAN or the internet is ignored.
        let lan = crate::providers::preset::parse_preset(
            "x.json",
            r#"{"id":"lan","name":"Lan","icon":"x","protocol":"openai_chat","base_url":"https://192.168.1.9:1234/v1",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"local",
            "region":"Local","tags":["local"]}"#,
        )
        .unwrap();
        let mut presets = bundled();
        presets.push(lan);
        let targets = targets_from(&presets);
        assert!(targets.iter().all(|t| !t.candidates.iter().any(|(id, _)| id == "lan")));
        assert!(targets.iter().all(|t| t.url().starts_with("http://127.0.0.1:")));

        // The probe itself refuses anything that is not a loopback address.
        let list = Allowlist::new();
        let c = GuardedClient::new(list.clone());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for url in [
            "http://192.168.1.9:1234/v1/models",
            "http://10.0.0.2/v1/models",
            "https://api.groq.com/openai/v1/models",
            "http://localhost.evil.test:1234/v1/models",
            "http://127.0.0.1.evil.test/v1/models",
            "http://0.0.0.0:1234/v1/models",
            "http://[fe80::1]:1234/v1/models",
        ] {
            assert!(rt.block_on(probe_get(&c, url)).is_err(), "{url}");
        }
        assert!(list.blocked().is_empty(), "refused before reaching the network guard");
        assert!(list.entries().is_empty(), "nothing was allowlisted");
        for ok in [
            "http://127.0.0.1:1/x",
            "http://127.9.9.9:1/x",
            "http://localhost:1/x",
            "http://[::1]:1/x",
        ] {
            assert!(require_loopback(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn llamacpp_signature_narrows_a_shared_port() {
        let all: Vec<String> = ["llamacpp", "llamafile", "localai", "mlx-lm"]
            .map(String::from)
            .to_vec();
        let body = serde_json::json!({"data":[{"id":"m","owned_by":"llamacpp"}]});
        assert_eq!(narrow(&all, &body), ["llamacpp", "llamafile"]);
        let other = serde_json::json!({"data":[{"id":"m","owned_by":"someone"}]});
        assert_eq!(narrow(&all, &other), ["llamafile", "localai", "mlx-lm"]);
        let bare = serde_json::json!({"data":[{"id":"m"}]});
        assert_eq!(narrow(&all, &bare), all, "no signature, no narrowing");
        let only = vec!["llamacpp".to_string()];
        assert_eq!(narrow(&only, &other), only, "never narrow to nothing");
    }

    #[tokio::test]
    async fn an_unattributable_port_is_reported_with_its_candidates() {
        let port = serve(vec![("/v1/models", 200, MODELS)]).await;
        let found = scan_targets(&client(), &[target(port, &["localai", "llamafile", "mlx-lm"])]).await;
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!((f.port, f.preset_id.clone()), (port, None));
        assert_eq!(f.candidates, ["localai", "llamafile", "mlx-lm"]);
        assert_eq!(f.label, format!("a local OpenAI-compatible server on :{port}"));
    }

    #[tokio::test]
    async fn a_unique_port_is_attributed() {
        let port = serve(vec![("/v1/models", 200, MODELS)]).await;
        let found = scan_targets(&client(), &[target(port, &["lmstudio"])]).await;
        assert_eq!(found[0].preset_id.as_deref(), Some("lmstudio"));
        assert_eq!(found[0].label, format!("lmstudio name on :{port}"));
    }

    #[tokio::test]
    async fn llamacpp_on_a_shared_port_is_narrowed_but_not_guessed() {
        let body = r#"{"object":"list","data":[{"id":"m","object":"model","owned_by":"llamacpp"}]}"#;
        let port = serve(vec![("/v1/models", 200, body)]).await;
        let found = scan_targets(&client(), &[target(port, &["llamacpp", "llamafile", "localai"])]).await;
        assert_eq!(
            found[0].preset_id, None,
            "llamafile is llama.cpp based, so it cannot be told apart"
        );
        assert_eq!(found[0].candidates, ["llamacpp", "llamafile"]);
    }

    #[tokio::test]
    async fn tabbyapi_is_attributed_only_by_a_positive_openapi_title() {
        let tabby = serve(vec![
            ("/v1/models", 200, MODELS),
            ("/openapi.json", 200, r#"{"info":{"title":"TabbyAPI"}}"#),
        ])
        .await;
        let other = serve(vec![
            ("/v1/models", 200, MODELS),
            ("/openapi.json", 200, r#"{"info":{"title":"FastAPI"}}"#),
        ])
        .await;
        let silent = serve(vec![("/v1/models", 200, MODELS)]).await;
        let ids = ["tabbyapi", "textgen-webui"];
        let found = scan_targets(
            &client(),
            &[target(tabby, &ids), target(other, &ids), target(silent, &ids)],
        )
        .await;
        let by = |p: u16| found.iter().find(|f| f.port == p).unwrap();
        assert_eq!(by(tabby).preset_id.as_deref(), Some("tabbyapi"));
        assert_eq!(
            by(other).preset_id,
            None,
            "a FastAPI title is not a positive match for anything"
        );
        assert_eq!(by(other).candidates, ids);
        assert_eq!(by(silent).preset_id, None);
        assert_eq!(by(silent).candidates, ids);
    }

    #[tokio::test]
    async fn probes_never_follow_redirects() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let app = Router::new().route(
            "/v1/models",
            get(move || {
                let h = h.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, [("content-type", "application/json")], MODELS)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dest = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let location: &'static str = Box::leak(format!("http://127.0.0.1:{dest}/v1/models").into_boxed_str());
        let app = Router::new().route(
            "/v1/models",
            get(move || async move { (StatusCode::FOUND, [("location", location)], "") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let src = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let c = client();
        let p = probe_get(&c, &format!("http://127.0.0.1:{src}/v1/models"))
            .await
            .unwrap();
        assert_eq!(p.status, 302, "the redirect is returned, not followed");
        assert!(scan_targets(&c, &[target(src, &["lmstudio"])]).await.is_empty());
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "the redirect target was never contacted"
        );
    }

    #[tokio::test]
    async fn only_openai_shaped_answers_count() {
        let html = serve(vec![("/v1/models", 200, "<html>hello</html>")]).await;
        let other = serve(vec![("/v1/models", 200, r#"{"hello":"world"}"#)]).await;
        let missing = serve(vec![]).await;
        let forbidden = serve(vec![("/v1/models", 403, r#"{"error":"nope"}"#)]).await;
        let unauth_html = serve(vec![("/v1/models", 401, "<html>login</html>")]).await;
        let t: Vec<Target> = [html, other, missing, forbidden, unauth_html]
            .iter()
            .map(|p| target(*p, &["lmstudio"]))
            .collect();
        assert!(scan_targets(&client(), &t).await.is_empty());
    }

    #[tokio::test]
    async fn a_server_that_wants_a_key_is_still_found_and_flagged() {
        let port = serve(vec![("/v1/models", 401, r#"{"error":"Invalid or missing API key"}"#)]).await;
        let found = scan_targets(&client(), &[target(port, &["lemonade"])]).await;
        assert_eq!(found.len(), 1);
        assert!(found[0].auth_required);
    }

    #[tokio::test]
    async fn ollama_is_detected_through_its_native_tags_endpoint() {
        let port = serve(vec![("/api/tags", 200, r#"{"models":[{"name":"qwen3:8b"}]}"#)]).await;
        let t = Target {
            port,
            path: "/api/tags".into(),
            kind: Kind::Ollama,
            candidates: vec![("ollama".into(), "Ollama".into())],
        };
        let found = scan_targets(&client(), &[t]).await;
        assert_eq!(found[0].preset_id.as_deref(), Some("ollama"));
    }

    #[tokio::test]
    async fn probes_run_in_parallel_and_time_out() {
        let mut targets = vec![];
        for _ in 0..6 {
            targets.push(target(stalled().await, &["lmstudio"]));
        }
        let live = serve(vec![("/v1/models", 200, MODELS)]).await;
        targets.push(target(live, &["jan"]));
        let start = Instant::now();
        let found = scan_targets(&client(), &targets).await;
        let took = start.elapsed();
        assert_eq!(found.len(), 1, "stalled servers are dropped");
        assert!(took < Duration::from_millis(900), "serial or untimed probes: {took:?}");
    }

    #[tokio::test]
    async fn a_closed_port_finds_nothing() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        assert!(scan_targets(&client(), &[target(port, &["lmstudio"])]).await.is_empty());
    }
}
