//! The one choke point for outbound HTTP. Every request goes through
//! [`GuardedClient`], which refuses hosts that aren't on the allowlist
//! (including redirect targets) and records blocked attempts.

use crate::security::redact;
use serde::Serialize;
use specta::Type;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BlockedAttempt {
    pub host: String,
    pub reason: String,
    /// Unix seconds.
    #[specta(type = f64)]
    pub at: i64,
}

/// Hosts the app may talk to, each with why it is allowed (shown in
/// Settings > Privacy > Network). A host can have several reasons (a provider and an MCP server
/// on the same machine) and stays allowed until the last one goes.
#[derive(Debug, Default)]
pub struct Allowlist {
    hosts: RwLock<BTreeMap<String, BTreeSet<String>>>,
    blocked: Mutex<VecDeque<BlockedAttempt>>,
}

const BLOCKED_KEEP: usize = 200;

pub fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

impl Allowlist {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn allow(&self, host: &str, reason: &str) {
        self.hosts
            .write()
            .unwrap()
            .entry(normalize_host(host))
            .or_default()
            .insert(reason.to_string());
    }

    pub fn revoke(&self, host: &str) {
        self.hosts.write().unwrap().remove(&normalize_host(host));
    }

    /// Replace every entry with the given source label, keeping the others.
    pub fn replace_source(&self, source: &str, hosts: impl IntoIterator<Item = String>) {
        let mut map = self.hosts.write().unwrap();
        map.retain(|_, reasons| {
            reasons.remove(source);
            !reasons.is_empty()
        });
        for h in hosts {
            map.entry(normalize_host(&h)).or_default().insert(source.to_string());
        }
    }

    pub fn is_allowed(&self, host: &str) -> bool {
        self.hosts.read().unwrap().contains_key(&normalize_host(host))
    }

    pub fn entries(&self) -> Vec<(String, String)> {
        self.hosts
            .read()
            .unwrap()
            .iter()
            .map(|(h, r)| (h.clone(), r.iter().cloned().collect::<Vec<_>>().join(", ")))
            .collect()
    }

    pub fn record_block(&self, host: &str, reason: &str) {
        let host = redact(host).into_owned();
        tracing::warn!(%host, reason, "blocked outbound request");
        let mut q = self.blocked.lock().unwrap();
        if q.len() >= BLOCKED_KEEP {
            q.pop_front();
        }
        q.push_back(BlockedAttempt {
            host,
            reason: reason.into(),
            at: chrono::Utc::now().timestamp(),
        });
    }

    pub fn blocked(&self) -> Vec<BlockedAttempt> {
        self.blocked.lock().unwrap().iter().cloned().collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    #[error("blocked: {0} is not on the outbound allowlist")]
    Blocked(String),
    #[error("invalid URL")]
    BadUrl,
    #[error("refused a redirect from https to plain http ({0})")]
    Downgrade(String),
}

/// Decide whether a redirect to `next` may be followed after `previous` (oldest first). It must
/// stay on the same host or go to an allowed one, and never go from https to plain http, even on
/// the same host: the request (with its auth headers) would then travel unencrypted.
fn check_redirect(previous: &[reqwest::Url], next: &reqwest::Url, list: &Allowlist) -> Result<(), NetError> {
    let host = next.host_str().map(normalize_host).unwrap_or_default();
    if next.scheme() != "https" && previous.iter().any(|u| u.scheme() == "https") {
        list.record_block(&host, "redirect from https to http refused");
        return Err(NetError::Downgrade(host));
    }
    let same_host = previous
        .last()
        .and_then(|u| u.host_str())
        .is_some_and(|h| normalize_host(h) == host);
    if same_host || list.is_allowed(&host) {
        Ok(())
    } else {
        list.record_block(&host, "redirect target not allowed");
        Err(NetError::Blocked(host))
    }
}

/// Addresses that are not on the public internet: this computer, the local network, and ranges
/// that translate to them.
fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let v4 = |hi: u16, lo: u16| is_private_ip(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)).into());
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[..5] == [0; 5] && v4(s[6], s[7]))
                || (s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && v4(s[6], s[7]))
                || (s[0] == 0x2002 && v4(s[1], s[2]))
        }
    }
}

/// A host on this computer or the local network, judged by the address or name alone. A public
/// name that resolves to a private address is caught when connecting, see [`PublicOnly`].
pub fn is_local_host(host: &str) -> bool {
    let h = normalize_host(host);
    let bare = h.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return is_private_ip(ip);
    }
    !h.contains('.')
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|s| h.ends_with(s))
}

/// Part of the error for a public name with a private address.
pub const PRIVATE_ADDRESS: &str = "the name points to a private address";

/// Name lookup that refuses private addresses, so a web page's name can't be pointed at a
/// service on the user's own network. Checked at connect time: there is no second lookup that
/// could answer differently.
struct PublicOnly {
    /// The user's own proxy may well be on the local network.
    proxies: Vec<String>,
}

impl PublicOnly {
    fn from_env() -> Self {
        let vars = [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ];
        let host = |v: String| {
            let url = if v.contains("://") { v } else { format!("http://{v}") };
            reqwest::Url::parse(&url).ok()?.host_str().map(normalize_host)
        };
        Self {
            proxies: vars
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .filter_map(host)
                .collect(),
        }
    }
}

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        let trusted = self.proxies.contains(&normalize_host(&host));
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if !trusted && found.iter().any(|a| is_private_ip(a.ip())) {
                return Err(PRIVATE_ADDRESS.into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[derive(Clone)]
pub struct GuardedClient {
    client: reqwest::Client,
    /// Never follows a redirect and never connects to a private address (web pages).
    public: reqwest::Client,
    /// Same defaults, but never follows a redirect (used for probes).
    no_redirect: reqwest::Client,
    allowlist: Arc<Allowlist>,
    /// False for probes: redirects are returned to the caller, never followed.
    follow_redirects: bool,
}

impl GuardedClient {
    pub fn new(allowlist: Arc<Allowlist>) -> Self {
        let for_redirects = allowlist.clone();
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            match check_redirect(attempt.previous(), attempt.url(), &for_redirects) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            }
        });
        let client = reqwest::Client::builder()
            .redirect(policy)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(120))
            .user_agent(concat!("LampCode/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client builds");
        let no_redirect = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(120))
            .user_agent(concat!("LampCode/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client builds");
        let public = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(PublicOnly::from_env()))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .user_agent(concat!("LampCode/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("http client builds");
        Self {
            client,
            public,
            no_redirect,
            allowlist,
            follow_redirects: true,
        }
    }

    /// This client, but it never follows a redirect. A redirect would resend custom auth headers
    /// (`x-api-key`) to wherever it points, so probes with a typed key use this.
    pub fn without_redirects(mut self) -> Self {
        self.follow_redirects = false;
        self
    }

    pub fn allowlist(&self) -> &Arc<Allowlist> {
        &self.allowlist
    }

    fn check(&self, url: &str, extra: Option<&str>) -> Result<reqwest::Url, NetError> {
        let parsed = reqwest::Url::parse(url).map_err(|_| NetError::BadUrl)?;
        if !matches!(parsed.scheme(), "https" | "http") {
            return Err(NetError::BadUrl);
        }
        let host = parsed.host_str().map(normalize_host).ok_or(NetError::BadUrl)?;
        let ok = self.allowlist.is_allowed(&host) || extra.is_some_and(|e| normalize_host(e) == host);
        if !ok {
            self.allowlist.record_block(&host, "host not on allowlist");
            return Err(NetError::Blocked(host));
        }
        Ok(parsed)
    }

    pub fn request(&self, method: reqwest::Method, url: &str) -> Result<reqwest::RequestBuilder, NetError> {
        let u = self.check(url, None)?;
        let client = if self.follow_redirects {
            &self.client
        } else {
            &self.no_redirect
        };
        Ok(client.request(method, u))
    }

    /// One request to a host that is allowed only for this call (e.g. the
    /// manual model catalog refresh). Nothing is added to the allowlist.
    pub fn request_once_to(
        &self,
        method: reqwest::Method,
        url: &str,
        host: &str,
    ) -> Result<reqwest::RequestBuilder, NetError> {
        let u = self.check(url, Some(host))?;
        Ok(self.client.request(method, u))
    }
}

impl GuardedClient {
    /// One request to a web page or API whose host the user (or their mode) approved for this call.
    /// Nothing is added to the allowlist and redirects are returned, never followed. Unless the
    /// address itself is a local one, a connection to a private address is refused.
    pub fn page_request(
        &self,
        method: reqwest::Method,
        url: &reqwest::Url,
    ) -> Result<reqwest::RequestBuilder, NetError> {
        let host = url.host_str().ok_or(NetError::BadUrl)?;
        let u = self.check(url.as_str(), Some(host))?;
        let client = if is_local_host(host) {
            &self.no_redirect
        } else {
            &self.public
        };
        Ok(client.request(method, u))
    }

    /// Like [`request_once_to`](Self::request_once_to), but a redirect is returned
    /// to the caller as a plain response and never followed.
    pub fn request_once_to_no_redirect(
        &self,
        method: reqwest::Method,
        url: &str,
        host: &str,
    ) -> Result<reqwest::RequestBuilder, NetError> {
        let u = self.check(url, Some(host))?;
        Ok(self.no_redirect.request(method, u))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_host_is_refused_and_logged() {
        let list = Allowlist::new();
        list.allow("api.groq.com", "provider: groq");
        let c = GuardedClient::new(list.clone());
        assert!(
            c.request(reqwest::Method::GET, "https://api.groq.com/openai/v1/models")
                .is_ok()
        );
        assert!(c.request(reqwest::Method::GET, "https://API.GROQ.COM./x").is_ok());
        let err = c
            .request(reqwest::Method::GET, "https://evil.example.com/steal")
            .unwrap_err();
        assert_eq!(err, NetError::Blocked("evil.example.com".into()));
        let blocked = list.blocked();
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].host, "evil.example.com");
    }

    #[test]
    fn local_hosts_are_told_apart_from_public_ones() {
        for h in [
            "localhost",
            "LOCALHOST.",
            "a.localhost",
            "printer.local",
            "db.internal",
            "nas",
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "[::1]",
            "[fd00::1]",
            "[fe80::1]",
            "[::ffff:10.0.0.1]",
            "[64:ff9b::7f00:1]",
            "[2002:7f00:1::]",
        ] {
            assert!(is_local_host(h), "{h}");
        }
        for h in [
            "example.com",
            "localhost.example.com",
            "8.8.8.8",
            "[2606:4700::1111]",
            "172.32.0.1",
            "100.128.0.1",
        ] {
            assert!(!is_local_host(h), "{h}");
        }
    }

    #[tokio::test]
    async fn a_public_name_with_a_private_address_is_refused_when_connecting() {
        use reqwest::dns::Resolve;
        let name = || "localhost".parse::<reqwest::dns::Name>().unwrap();
        let strict = PublicOnly { proxies: vec![] };
        let Err(e) = strict.resolve(name()).await else {
            panic!("must refuse")
        };
        assert_eq!(e.to_string(), PRIVATE_ADDRESS);
        let proxy = PublicOnly {
            proxies: vec!["localhost".into()],
        };
        assert!(proxy.resolve(name()).await.is_ok());
    }

    #[test]
    fn a_page_request_adds_nothing_to_the_allowlist() {
        let list = Allowlist::new();
        let c = GuardedClient::new(list.clone());
        let u = reqwest::Url::parse("https://docs.example.com/x").unwrap();
        assert!(c.page_request(reqwest::Method::GET, &u).is_ok());
        assert!(!list.is_allowed("docs.example.com"));
        assert!(c.request(reqwest::Method::GET, u.as_str()).is_err());
    }

    #[test]
    fn lookalike_hosts_are_not_allowed() {
        let list = Allowlist::new();
        list.allow("api.groq.com", "p");
        let c = GuardedClient::new(list);
        for url in [
            "https://api.groq.com.evil.net/",
            "https://evil.net/?h=api.groq.com",
            "https://api.groq.com@evil.net/",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(c.request(reqwest::Method::GET, url).is_err(), "{url}");
        }
    }

    #[test]
    fn one_off_host_is_not_remembered() {
        let list = Allowlist::new();
        let c = GuardedClient::new(list.clone());
        assert!(
            c.request_once_to(reqwest::Method::GET, "https://models.dev/api.json", "models.dev")
                .is_ok()
        );
        assert!(!list.is_allowed("models.dev"));
        assert!(c.request(reqwest::Method::GET, "https://models.dev/api.json").is_err());
    }

    #[test]
    fn replace_source_keeps_other_sources() {
        let list = Allowlist::new();
        list.replace_source("providers", ["a.com".to_string(), "b.com".to_string()]);
        list.allow("mcp.local", "mcp");
        list.replace_source("providers", ["b.com".to_string()]);
        assert!(!list.is_allowed("a.com"));
        assert!(list.is_allowed("b.com") && list.is_allowed("mcp.local"));
    }

    #[test]
    fn a_host_shared_by_two_sources_stays_until_both_drop_it() {
        let list = Allowlist::new();
        list.replace_source("providers", ["127.0.0.1".to_string()]);
        list.replace_source("mcp", ["127.0.0.1".to_string()]);
        list.replace_source("mcp", []);
        assert_eq!(list.entries(), [("127.0.0.1".to_string(), "providers".to_string())]);
        list.replace_source("providers", []);
        assert!(!list.is_allowed("127.0.0.1"));
    }

    #[test]
    fn blocked_log_is_bounded() {
        let list = Allowlist::new();
        for i in 0..(BLOCKED_KEEP + 50) {
            list.record_block(&format!("h{i}.com"), "x");
        }
        assert_eq!(list.blocked().len(), BLOCKED_KEEP);
    }

    #[test]
    fn redirect_rules_refuse_https_to_http_even_on_the_same_host() {
        let list = Allowlist::new();
        list.allow("api.example.com", "p");
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        let https = [u("https://api.example.com/v1/models")];
        assert_eq!(
            check_redirect(&https, &u("http://api.example.com/v1/models"), &list),
            Err(NetError::Downgrade("api.example.com".into()))
        );
        // A downgrade later in the chain is refused too.
        let chain = [u("https://api.example.com/a"), u("https://api.example.com/b")];
        assert!(check_redirect(&chain, &u("http://api.example.com/c"), &list).is_err());
        assert!(list.blocked().iter().any(|b| b.reason.contains("https to http")));
        // Same host https to https, http to https, and plain http on the same host are fine.
        assert_eq!(check_redirect(&https, &u("https://api.example.com/v2"), &list), Ok(()));
        let http = [u("http://127.0.0.1:1234/v1")];
        assert_eq!(check_redirect(&http, &u("http://127.0.0.1:1234/v2"), &list), Ok(()));
        assert_eq!(check_redirect(&http, &u("https://api.example.com/v1"), &list), Ok(()));
        assert_eq!(
            check_redirect(&https, &u("https://evil.example.com/"), &list),
            Err(NetError::Blocked("evil.example.com".into()))
        );
    }

    #[tokio::test]
    async fn redirect_to_unlisted_host_is_blocked() {
        use axum::{Router, response::Redirect, routing::get};
        let app = Router::new().route(
            "/go",
            get(|| async { Redirect::temporary("http://localhost.invalid.test/x") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let list = Allowlist::new();
        list.allow("127.0.0.1", "test");
        let c = GuardedClient::new(list.clone());
        let res = c
            .request(reqwest::Method::GET, &format!("http://{addr}/go"))
            .unwrap()
            .send()
            .await;
        assert!(res.is_err());
        assert!(list.blocked().iter().any(|b| b.host == "localhost.invalid.test"));
    }
}
