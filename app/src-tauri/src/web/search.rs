//! Web search through a service the user picked: Brave, Tavily, or their own SearXNG.

use crate::security::net::{GuardedClient, is_local_host};
use crate::security::redact;
use age::secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use specta::Type;
use std::time::Duration;
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_RESULTS: u32 = 10;
const MAX_SNIPPET: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SearchEngine {
    Brave,
    Tavily,
    /// The user's own server.
    Searxng {
        url: String,
    },
}

impl SearchEngine {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Brave => "Brave Search",
            Self::Tavily => "Tavily",
            Self::Searxng { .. } => "SearXNG",
        }
    }

    /// Where its key is in the key store; `None` when it takes none.
    pub fn key_id(&self) -> Option<&'static str> {
        match self {
            Self::Brave => Some("web:brave"),
            Self::Tavily => Some("web:tavily"),
            Self::Searxng { .. } => None,
        }
    }

    fn endpoint(&self) -> Result<Url, String> {
        let fixed = |u: &str| Url::parse(u).map_err(|e| e.to_string());
        match self {
            Self::Brave => fixed("https://api.search.brave.com/res/v1/web/search"),
            Self::Tavily => fixed("https://api.tavily.com/search"),
            Self::Searxng { url } => {
                let u = Url::parse(url.trim()).map_err(|_| "Enter the address of your SearXNG server.")?;
                let host = u.host_str().unwrap_or_default();
                if host.is_empty() || !matches!(u.scheme(), "http" | "https") {
                    return Err("Enter the address of your SearXNG server.".into());
                }
                if !u.username().is_empty() || u.password().is_some() {
                    return Err("Leave the user name and password out of the address.".into());
                }
                if u.scheme() == "http" && !is_local_host(host) {
                    return Err("A SearXNG server on the internet needs an https address.".into());
                }
                let base = u.path().trim_end_matches('/').trim_end_matches("/search").to_string();
                let mut u = u;
                u.set_path(&format!("{base}/search"));
                u.set_query(None);
                u.set_fragment(None);
                Ok(u)
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        self.endpoint().map(|_| ())
    }

    pub fn host(&self) -> Option<String> {
        self.endpoint().ok()?.host_str().map(str::to_string)
    }
}

/// Every key a search service may have stored, for wiping.
pub const KEY_IDS: &[&str] = &["web:brave", "web:tavily"];

#[derive(Clone)]
pub struct Search {
    pub engine: SearchEngine,
    pub key: Option<SecretString>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// Results from a reply; the services differ only in where the list is and one field name.
fn hits(engine: &SearchEngine, v: &Value) -> Option<Vec<Hit>> {
    let (list, text) = match engine {
        // Brave leaves `web` out when it finds nothing.
        SearchEngine::Brave if v.get("web").is_none() && v.is_object() => return Some(vec![]),
        SearchEngine::Brave => (&v["web"]["results"], "description"),
        SearchEngine::Tavily | SearchEngine::Searxng { .. } => (&v["results"], "content"),
    };
    let clean = |s: &Value| {
        let plain = s
            .as_str()
            .unwrap_or_default()
            .replace("<strong>", "")
            .replace("</strong>", "");
        let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
        plain.chars().take(MAX_SNIPPET).collect::<String>()
    };
    Some(
        list.as_array()?
            .iter()
            .filter_map(|r| {
                Some(Hit {
                    url: r["url"].as_str()?.to_string(),
                    title: clean(&r["title"]),
                    snippet: clean(&r[text]),
                })
            })
            .collect(),
    )
}

impl Search {
    pub async fn run(&self, client: &GuardedClient, query: &str, count: u32) -> Result<Vec<Hit>, String> {
        self.run_at(client, self.engine.endpoint()?, query, count).await
    }

    async fn run_at(&self, client: &GuardedClient, url: Url, query: &str, count: u32) -> Result<Vec<Hit>, String> {
        let name = self.engine.name();
        let count = count.clamp(1, MAX_RESULTS);
        let key = self.key.as_ref().map(|k| k.expose_secret());
        // A key must not follow a redirect to another host.
        let client = client.clone().without_redirects();
        let mut url = url;
        match &self.engine {
            SearchEngine::Tavily => {}
            SearchEngine::Brave => {
                url.query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("count", &count.to_string());
            }
            SearchEngine::Searxng { .. } => {
                url.query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("format", "json");
            }
        }
        let req = match &self.engine {
            SearchEngine::Tavily => client.request(reqwest::Method::POST, url.as_str()).map(|r| {
                r.bearer_auth(key.unwrap_or_default())
                    .json(&json!({"query": query, "max_results": count}))
            }),
            SearchEngine::Brave => client
                .request(reqwest::Method::GET, url.as_str())
                .map(|r| r.header("X-Subscription-Token", key.unwrap_or_default())),
            SearchEngine::Searxng { .. } => client.request(reqwest::Method::GET, url.as_str()),
        }
        .map_err(|e| e.to_string())?;
        let scrub = |s: String| {
            let s = redact(&s).into_owned();
            match key {
                Some(k) if !k.is_empty() => s.replace(k, "[REDACTED]"),
                _ => s,
            }
        };
        let resp = req
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|e| scrub(format!("Could not reach {name}: {}", e.without_url())))?;
        match resp.status().as_u16() {
            200 => {}
            403 if key.is_none() => {
                return Err(format!(
                    "{name} refused the request. JSON results have to be turned on in its settings (search.formats)."
                ));
            }
            401 | 403 => return Err(format!("{name} did not accept the key.")),
            429 => return Err(format!("{name} says there were too many requests. Try again later.")),
            s => return Err(format!("{name} answered with status {s}.")),
        }
        let v: Value = resp
            .json()
            .await
            .map_err(|_| format!("{name} sent an answer that is not JSON."))?;
        let mut found = hits(&self.engine, &v).ok_or_else(|| format!("{name} sent an answer LampCode can't read."))?;
        found.truncate(count as usize);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::net::Allowlist;
    use axum::{Json, Router, extract::Request};

    /// A server that answers with `reply` and what it was asked.
    async fn serve(reply: Value) -> (Url, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let app = Router::new().fallback(move |r: Request| async move {
            let (p, b) = r.into_parts();
            let h = |n: &str| {
                p.headers
                    .get(n)
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default()
            };
            let line = format!(
                "{} {} {}{}",
                p.method,
                p.uri,
                h("x-subscription-token"),
                h("authorization")
            );
            let body = axum::body::to_bytes(b, 10_000).await.unwrap();
            log.lock()
                .unwrap()
                .push(format!("{line} {}", String::from_utf8_lossy(&body)));
            Json(reply)
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/search", l.local_addr().unwrap())).unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (url, seen)
    }

    fn client() -> GuardedClient {
        let list = Allowlist::new();
        list.allow("127.0.0.1", ALLOW);
        GuardedClient::new(list)
    }
    const ALLOW: &str = crate::web::ALLOW_SOURCE;

    #[tokio::test]
    async fn each_service_gets_its_own_request_and_its_reply_is_read() {
        let row =
            |field: &str| json!({"title": "T <strong>x</strong>", "url": "https://a.example/", field: "some\n text"});
        let cases = [
            (
                SearchEngine::Brave,
                json!({"web": {"results": [row("description")]}}),
                "GET /search?q=a+b&count=3 k-1",
            ),
            (
                SearchEngine::Tavily,
                json!({"results": [row("content")]}),
                "POST /search Bearer k-1",
            ),
            (
                SearchEngine::Searxng {
                    url: "http://127.0.0.1".into(),
                },
                json!({"results": [row("content"), row("content"), row("content"), row("content")]}),
                "GET /search?q=a+b&format=json",
            ),
        ];
        for (engine, reply, want) in cases {
            let (url, seen) = serve(reply).await;
            let s = Search {
                key: engine.key_id().map(|_| SecretString::from("k-1")),
                engine,
            };
            let found = s.run_at(&client(), url, "a b", 3).await.unwrap();
            assert!(found.len() == 1 || found.len() == 3);
            assert_eq!(
                found[0],
                Hit {
                    title: "T x".into(),
                    url: "https://a.example/".into(),
                    snippet: "some text".into()
                }
            );
            let line = seen.lock().unwrap()[0].clone();
            assert!(line.starts_with(want), "{line}");
            if s.engine == SearchEngine::Tavily {
                assert!(
                    line.contains(r#""query":"a b""#) && line.contains(r#""max_results":3"#),
                    "{line}"
                );
            }
        }
    }

    #[tokio::test]
    async fn an_unreadable_answer_is_an_error_and_no_results_is_not() {
        let (url, _) = serve(json!({"oops": 1})).await;
        let s = |engine| Search { engine, key: None };
        assert!(
            s(SearchEngine::Tavily)
                .run_at(&client(), url.clone(), "q", 5)
                .await
                .is_err()
        );
        assert_eq!(s(SearchEngine::Brave).run_at(&client(), url, "q", 5).await.unwrap(), []);
    }

    #[test]
    fn searxng_addresses_are_normalised_and_checked() {
        let e = |u: &str| {
            SearchEngine::Searxng { url: u.into() }
                .endpoint()
                .map(|u| u.to_string())
        };
        assert_eq!(e("https://s.example/").unwrap(), "https://s.example/search");
        assert_eq!(
            e("http://localhost:8080/x/search?q=1").unwrap(),
            "http://localhost:8080/x/search"
        );
        for bad in [
            "",
            "s.example",
            "http://s.example",
            "https://u:p@s.example",
            "file:///x",
        ] {
            assert!(e(bad).is_err(), "{bad}");
        }
    }
}
