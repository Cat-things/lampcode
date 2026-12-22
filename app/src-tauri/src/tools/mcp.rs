//! Tools of connected MCP servers, offered to the agent next to the built-in ones.

use super::{Effect, MAX_OUTPUT_CHARS, Tool, ToolCtx, ToolOutput, truncate_middle};
use crate::mcp::client::{McpError, ToolDef};
use crate::mcp::{Live, McpPolicy};
use crate::media::{MediaItem, MediaKind, MediaStore, decode_b64};
use crate::providers::ToolSpec;
use crate::security::redact;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Providers refuse longer names.
const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 2_000;

/// What a call would do, for the permission decision and the approval card.
#[derive(Debug, Clone, PartialEq)]
pub struct McpEffect {
    pub server_id: String,
    pub server: String,
    pub tool: String,
    /// The exact arguments, as indented JSON.
    pub arguments: String,
    /// Where the arguments go, when the server is not on this computer.
    pub host: Option<String>,
    pub policy: McpPolicy,
    pub destructive: bool,
}

pub struct McpTool {
    name: String,
    def: ToolDef,
    live: Live,
    policy: McpPolicy,
    files: Option<Arc<MediaStore>>,
}

/// `mcp__server__tool`, made of characters every provider accepts.
fn wire_name(server: &str, tool: &str, taken: &mut HashSet<String>) -> String {
    let clean: String = format!("mcp__{server}__{tool}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut name: String = clean.chars().take(MAX_NAME).collect();
    let mut n = 2;
    while !taken.insert(name.clone()) {
        let suffix = format!("_{n}");
        name = clean.chars().take(MAX_NAME - suffix.len()).collect::<String>() + &suffix;
        n += 1;
    }
    name
}

/// The tools of these servers, without the ones turned off.
pub fn tools(servers: &[Live], files: Option<Arc<MediaStore>>) -> Vec<Arc<dyn Tool>> {
    let mut taken = HashSet::new();
    let mut out: Vec<Arc<dyn Tool>> = Vec::new();
    for live in servers {
        for def in live.tools.iter() {
            let policy = live.launch.server.policy(def);
            if policy == McpPolicy::Off {
                continue;
            }
            out.push(Arc::new(McpTool {
                name: wire_name(&live.launch.server.id, &def.name, &mut taken),
                def: def.clone(),
                live: live.clone(),
                policy,
                files: files.clone(),
            }));
        }
    }
    out
}

impl McpTool {
    /// Turn the result's content parts into text for the model and images for the user.
    fn output(&self, r: &Value, session: &str) -> ToolOutput {
        let mut text: Vec<String> = Vec::new();
        let mut media = Vec::new();
        for part in r.get("content").and_then(Value::as_array).into_iter().flatten() {
            let field = |k: &str| part.get(k).and_then(Value::as_str);
            match field("type") {
                Some("text") => text.extend(field("text").map(str::to_string)),
                Some("image") => {
                    let saved = self.files.as_ref().and_then(|store| {
                        let out = decode_b64(field("data")?, MediaKind::Image).ok()?;
                        let file = store.save(session, &out).ok()?;
                        Some((file, out.mime))
                    });
                    match saved {
                        Some((file, mime)) => {
                            media.push(MediaItem {
                                file,
                                mime: mime.to_string(),
                                kind: MediaKind::Image,
                                provider_id: format!("mcp:{}", self.live.launch.server.id),
                                model_id: self.def.name.clone(),
                                saved_to: None,
                            });
                            text.push("[an image, shown to the user in the chat; you can't see it]".into());
                        }
                        None => text.push("[an image that could not be shown]".into()),
                    }
                }
                Some("resource") => {
                    let get = |k: &str| part.pointer(&format!("/resource/{k}")).and_then(Value::as_str);
                    let uri = get("uri").unwrap_or("unnamed");
                    text.push(match get("text") {
                        Some(t) => format!("Resource {uri}:\n{t}"),
                        None => format!("[binary resource {uri}, not shown]"),
                    });
                }
                Some("resource_link") => text.push(format!("Resource link: {}", field("uri").unwrap_or("unnamed"))),
                Some(kind) => text.push(format!("[{kind} content, not shown]")),
                None => {}
            }
        }
        if text.is_empty()
            && let Some(s) = r.get("structuredContent")
        {
            text.push(serde_json::to_string_pretty(s).unwrap_or_default());
        }
        let text = self.live.launch.scrub(&redact(&text.join("\n\n")));
        ToolOutput {
            is_error: r.get("isError").and_then(Value::as_bool).unwrap_or(false),
            media,
            ..ToolOutput::ok(if text.trim().is_empty() {
                "(the tool returned nothing)".to_string()
            } else {
                truncate_middle(&text, MAX_OUTPUT_CHARS)
            })
        }
    }
}

#[async_trait]
impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        let d: String = self.def.description.chars().take(MAX_DESCRIPTION).collect();
        ToolSpec {
            name: self.name.clone(),
            description: format!("[MCP server \"{}\"] {d}", self.live.launch.server.name),
            parameters: self.def.schema.clone(),
        }
    }

    /// `readOnlyHint` is the server's claim, so it doesn't open Plan mode or skip the queue.
    fn read_only(&self) -> bool {
        false
    }

    fn effect(&self, args: &Value, _ctx: &ToolCtx) -> Result<Effect, String> {
        if !args.is_object() {
            return Err("the arguments must be a JSON object".into());
        }
        let server = &self.live.launch.server;
        Ok(Effect::Mcp(Box::new(McpEffect {
            server_id: server.id.clone(),
            server: server.name.clone(),
            tool: self.def.name.clone(),
            arguments: serde_json::to_string_pretty(args).unwrap_or_default(),
            host: server.remote_host(),
            policy: self.policy,
            destructive: self.def.destructive,
        })))
    }

    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let r = self
            .live
            .client
            .call_tool(&self.def.name, args, CALL_TIMEOUT, &ctx.cancel)
            .await;
        match r {
            Ok(r) => self.output(&r, &ctx.session_id),
            Err(McpError::Cancelled) => ToolOutput::err("Cancelled by the user."),
            Err(e) => ToolOutput::err(
                self.live
                    .launch
                    .scrub(&format!("The MCP server {} failed: {e}", self.live.launch.server.name)),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_fit_every_provider_and_never_clash() {
        let mut taken = HashSet::new();
        assert_eq!(wire_name("docs", "get.page/v2", &mut taken), "mcp__docs__get_page_v2");
        assert_eq!(wire_name("docs", "get page v2", &mut taken), "mcp__docs__get_page_v2_2");
        let long = "x".repeat(200);
        let a = wire_name("docs", &long, &mut taken);
        let b = wire_name("docs", &long, &mut taken);
        assert!(a.len() == MAX_NAME && b.len() == MAX_NAME && a != b, "{a} {b}");
    }
}
