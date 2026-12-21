//! `web_fetch` and `web_search`, offered only while the user has them turned on.

use super::{Effect, Tool, ToolCtx, ToolOutput, parse};
use crate::providers::ToolSpec;
use crate::security::net::is_local_host;
use crate::security::redact;
use crate::web::search::{MAX_RESULTS, Search};
use crate::web::{self, Fetched, WebAccess};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub const FETCH: &str = "web_fetch";
pub const SEARCH: &str = "web_search";
/// Characters of a page handed over at once.
const PAGE_CHARS: usize = 30_000;

/// What a page request would do, for the permission decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebEffect {
    pub url: String,
    pub host: String,
    /// On this computer or the local network.
    pub local: bool,
}

pub fn tools(web: &WebAccess) -> Vec<Arc<dyn Tool>> {
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    if web.fetch {
        out.push(Arc::new(WebFetch(web.clone())));
    }
    if let Some(s) = &web.search {
        out.push(Arc::new(WebSearch(web.clone(), s.clone())));
    }
    out
}

struct WebFetch(WebAccess);

#[derive(Deserialize)]
struct FetchArgs {
    url: String,
    #[serde(default)]
    offset: usize,
}

#[async_trait]
impl Tool for WebFetch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: FETCH.into(),
            description: "Read a web page or text file by URL, as text. The user approves each new host. Never put \
                          project contents or secrets in the URL."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "Full address, starting with https://"},
                    "offset": {"type": "integer", "minimum": 0,
                        "description": "Character to start from, to read on in a long page"}
                },
                "required": ["url"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, _: &ToolCtx) -> Result<Effect, String> {
        let u = web::page_url(&parse::<FetchArgs>(args)?.url)?;
        let host = u.host_str().unwrap_or_default().to_string();
        Ok(Effect::Web(WebEffect {
            local: is_local_host(&host),
            url: u.to_string(),
            host,
        }))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let (a, url) = match parse::<FetchArgs>(&args).and_then(|a| web::page_url(&a.url).map(|u| (a, u))) {
            Ok(x) => x,
            Err(e) => return ToolOutput::err(e),
        };
        let r = tokio::select! {
            r = web::fetch(&self.0.client, url) => r,
            _ = ctx.cancel.cancelled() => Err("Cancelled by the user.".into()),
        };
        match r {
            Err(e) => ToolOutput::err(e),
            Ok(Fetched::Moved(to)) => ToolOutput::ok(format!(
                "The page redirects to another host: {to}\nCall web_fetch with that address to read it."
            )),
            Ok(Fetched::Page { url, title, text, cut }) => {
                ToolOutput::ok(page(url.as_str(), title, &text, cut, a.offset))
            }
        }
    }
}

fn page(url: &str, title: Option<String>, text: &str, cut: bool, offset: usize) -> String {
    let total = text.chars().count();
    let part: String = text.chars().skip(offset).take(PAGE_CHARS).collect();
    let mut s = format!("{url}\n");
    if let Some(t) = title {
        s.push_str(&format!("Title: {t}\n"));
    }
    s.push('\n');
    if part.trim().is_empty() {
        s.push_str(if offset > 0 {
            "[nothing after this offset]"
        } else {
            "[the page has no readable text]"
        });
    } else {
        s.push_str(&part);
    }
    let end = offset.saturating_add(PAGE_CHARS);
    if end < total {
        s.push_str(&format!(
            "\n\n[characters {offset} to {end} of {total}; read on with offset {end}]"
        ));
    } else if cut {
        s.push_str("\n\n[the page was too large; the rest was not loaded]");
    }
    s
}

struct WebSearch(WebAccess, Search);

#[derive(Deserialize)]
struct SearchArgs {
    query: String,
    count: Option<u32>,
}

#[async_trait]
impl Tool for WebSearch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SEARCH.into(),
            description: format!(
                "Search the web with {}. Returns titles, addresses and short excerpts. The query leaves this \
                 computer, so never put project contents or secrets in it.",
                self.1.engine.name()
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "count": {"type": "integer", "minimum": 1, "maximum": MAX_RESULTS, "description": "Default 5"}
                },
                "required": ["query"]
            }),
        }
    }
    fn read_only(&self) -> bool {
        true
    }
    fn effect(&self, args: &Value, _: &ToolCtx) -> Result<Effect, String> {
        let a: SearchArgs = parse(args)?;
        if a.query.trim().is_empty() {
            return Err("query is empty".into());
        }
        if redact(&a.query) != a.query {
            return Err("The query contains something that looks like a key or token, so it was not sent.".into());
        }
        // Turning search on is the approval: queries go to the service the user picked.
        Ok(Effect::None)
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let a: SearchArgs = match parse(&args) {
            Ok(a) => a,
            Err(e) => return ToolOutput::err(e),
        };
        let r = tokio::select! {
            r = self.1.run(&self.0.client, a.query.trim(), a.count.unwrap_or(5)) => r,
            _ = ctx.cancel.cancelled() => Err("Cancelled by the user.".into()),
        };
        match r {
            Err(e) => ToolOutput::err(e),
            Ok(hits) if hits.is_empty() => ToolOutput::ok("No results."),
            Ok(hits) => {
                let list = hits.iter().enumerate();
                let list = list.map(|(i, h)| format!("{}. {}\n{}\n{}", i + 1, h.title, h.url, h.snippet));
                ToolOutput::ok(list.collect::<Vec<_>>().join("\n\n"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_pages_are_handed_over_in_parts() {
        let text = "é".repeat(PAGE_CHARS + 10);
        let first = page("https://a.example/", Some("T".into()), &text, false, 0);
        assert!(first.contains("Title: T") && first.contains("read on with offset 30000"));
        let rest = page("https://a.example/", None, &text, false, PAGE_CHARS);
        assert_eq!(rest.matches('é').count(), 10);
        assert!(!rest.contains("read on"));
        assert!(page("u", None, "x", false, 5).contains("nothing after"));
    }
}
