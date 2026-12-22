//! Web access for the agent (spec 3.6): read a page, search. Off until the user turns it on.
//!
//! A page is fetched only after the user approved its host, and that approval covers the one
//! request: no web host ever joins the outbound allowlist. The search service the user picked
//! is on the allowlist while search is on.

pub mod html;
pub mod search;

use crate::security::net::{GuardedClient, NetError, is_local_host};
use crate::security::redact;
use futures_util::StreamExt;
use std::time::Duration;
use url::Url;

/// Label of the search service in the outbound allowlist.
pub const ALLOW_SOURCE: &str = "web search";

const MAX_BODY: usize = 3 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(30);

/// What the user turned on, for one turn.
#[derive(Clone)]
pub struct WebAccess {
    pub client: GuardedClient,
    pub fetch: bool,
    pub search: Option<search::Search>,
}

/// A page address the agent may ask for. Plain http is only kept for this computer and the local
/// network. An address that carries a login or something shaped like a key is refused: a page
/// address is the easiest way to leak one.
pub fn page_url(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    let bad = || "That is not a web address. Give a full URL starting with https://.".to_string();
    let mut u = Url::parse(raw).map_err(|_| bad())?;
    if !matches!(u.scheme(), "https" | "http") {
        return Err(bad());
    }
    let host = u.host_str().ok_or_else(bad)?.to_string();
    if !u.username().is_empty() || u.password().is_some() {
        return Err("Addresses with a user name or password in them are not allowed.".into());
    }
    if redact(u.as_str()) != u.as_str() {
        return Err("The address contains something that looks like a key or token, so it was not requested.".into());
    }
    if u.scheme() == "http" && !is_local_host(&host) {
        u.set_scheme("https").map_err(|_| bad())?;
    }
    u.set_fragment(None);
    Ok(u)
}

#[derive(Debug, PartialEq)]
pub enum Fetched {
    Page {
        url: Url,
        title: Option<String>,
        text: String,
        cut: bool,
    },
    /// The page moved to another host, which needs its own approval.
    Moved(Url),
}

pub(crate) fn send_error(e: reqwest::Error, host: &str) -> String {
    let mut cause: Option<&dyn std::error::Error> = Some(&e);
    while let Some(c) = cause {
        if c.to_string().contains(crate::security::net::PRIVATE_ADDRESS) {
            return format!("{host} points to an address inside the local network, so it was not requested.");
        }
        cause = c.source();
    }
    if e.is_timeout() {
        return format!("{host} took too long to answer.");
    }
    redact(&format!("Could not reach {host}: {}", e.without_url())).into_owned()
}

/// Read a page as text. Redirects on the same host are followed; one to another host is returned.
pub async fn fetch(client: &GuardedClient, url: Url) -> Result<Fetched, String> {
    match tokio::time::timeout(TIMEOUT, fetch_inner(client, url)).await {
        Ok(r) => r,
        Err(_) => Err(format!(
            "The page did not finish loading in {} seconds.",
            TIMEOUT.as_secs()
        )),
    }
}

async fn fetch_inner(client: &GuardedClient, mut url: Url) -> Result<Fetched, String> {
    for _ in 0..=MAX_REDIRECTS {
        let host = url.host_str().unwrap_or_default().to_string();
        let resp = client
            .page_request(reqwest::Method::GET, &url)
            .map_err(|e: NetError| e.to_string())?
            .header(
                "accept",
                "text/html, text/plain, text/markdown, application/json;q=0.9, */*;q=0.1",
            )
            .send()
            .await
            .map_err(|e| send_error(e, &host))?;
        let status = resp.status();
        if status.is_redirection()
            && let Some(to) = resp.headers().get("location").and_then(|v| v.to_str().ok())
        {
            let next = page_url(
                url.join(to)
                    .map_err(|_| "The page redirects to a broken address.")?
                    .as_str(),
            )?;
            // `page_url` turns http into https for public hosts, so this can't leave https.
            if next.host_str() != url.host_str() || next.port_or_known_default() != url.port_or_known_default() {
                return Ok(Fetched::Moved(next));
            }
            url = next;
            continue;
        }
        if !status.is_success() {
            return Err(format!("{host} answered with status {}.", status.as_u16()));
        }
        let kind = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/plain")
            .to_ascii_lowercase();
        let mime = kind.split(';').next().unwrap_or_default().trim().to_string();
        let texty = mime.starts_with("text/")
            || ["json", "xml", "yaml", "javascript", "toml"]
                .iter()
                .any(|t| mime.contains(t));
        if !texty {
            return Err(format!("{url} is not text ({mime}), so it can't be read."));
        }
        let (bytes, cut) = body(resp, &host).await?;
        let raw = String::from_utf8_lossy(&bytes);
        let (title, text) = if mime.contains("html") {
            (html::title(&raw), html::to_text(&raw, &url))
        } else {
            (None, raw.into_owned())
        };
        return Ok(Fetched::Page { url, title, text, cut });
    }
    Err("The page redirects too many times.".into())
}

/// The body up to a size limit; true when there was more.
pub(crate) async fn body(resp: reqwest::Response, host: &str) -> Result<(Vec<u8>, bool), String> {
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| send_error(e, host))?;
        let room = MAX_BODY - out.len();
        if chunk.len() > room {
            out.extend_from_slice(&chunk[..room]);
            return Ok((out, true));
        }
        out.extend_from_slice(&chunk);
    }
    Ok((out, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_addresses_are_checked_before_anyone_is_asked() {
        let ok = |s: &str| page_url(s).unwrap().to_string();
        assert_eq!(ok("http://docs.example.com/a#b"), "https://docs.example.com/a");
        assert_eq!(ok("http://localhost:3000/x"), "http://localhost:3000/x");
        for bad in [
            "docs.example.com",
            "file:///etc/passwd",
            "ftp://x.example/",
            "javascript:alert(1)",
            "https://me:pw@example.com/",
            "https://example.com/?k=sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
        ] {
            assert!(page_url(bad).is_err(), "{bad}");
        }
    }
}
