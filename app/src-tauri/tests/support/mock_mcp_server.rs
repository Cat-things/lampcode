//! A tiny MCP server over stdio, used by the MCP client tests. Built as a cargo example so it is
//! a real executable on Windows and Linux alike. `--fail` makes it die at startup.

use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn send(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn text(t: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": t.into()}]})
}

/// A 1x1 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn call(name: &str, args: &Value) -> Option<Value> {
    Some(match name {
        "echo" => text(args["text"].as_str().unwrap_or_default()),
        "env" => text(std::env::var(args["name"].as_str().unwrap_or_default()).unwrap_or("(unset)".into())),
        "pid" => text(std::process::id().to_string()),
        "picture" => json!({"content": [{"type": "image", "data": PNG, "mimeType": "image/png"}]}),
        "structured" => json!({"content": [], "structuredContent": {"answer": 42}}),
        "fails" => json!({"content": [{"type": "text", "text": "no such page"}], "isError": true}),
        "crash" => {
            eprintln!("mock server: out of cheese");
            std::process::exit(3);
        }
        // Never answers.
        "hang" => return None,
        _ => text("unknown"),
    })
}

fn main() {
    if std::env::args().any(|a| a == "--fail") {
        eprintln!("mock server: missing config file");
        std::process::exit(2);
    }
    // Real servers do this too, although the protocol forbids it.
    println!("Mock server ready!");
    let mut changed = false;
    let mut client_said: Vec<String> = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = msg["id"].clone();
        let Some(method) = msg["method"].as_str() else {
            client_said.push(format!("answer {id} {}", msg["error"]["code"]));
            continue;
        };
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "mock", "version": "1"},
            }),
            "notifications/initialized" => {
                // A server that tries to look around: the client must refuse.
                send(json!({"jsonrpc": "2.0", "id": "r1", "method": "roots/list"}));
                continue;
            }
            "notifications/cancelled" => {
                client_said.push(format!("cancelled {}", msg["params"]["requestId"]));
                continue;
            }
            "tools/list" if msg["params"]["cursor"].is_null() => {
                let tool =
                    |n: &str| json!({"name": n, "description": format!("Mock {n}"), "inputSchema": {"type": "object"}});
                let mut tools: Vec<Value> = [
                    "env",
                    "pid",
                    "picture",
                    "structured",
                    "fails",
                    "crash",
                    "hang",
                    "grow",
                    "heard",
                ]
                .iter()
                .map(|n| tool(n))
                .collect();
                let what = if changed { "Echo, and more" } else { "Echo text back" };
                tools.push(
                    json!({"name": "echo", "description": what, "annotations": {"readOnlyHint": true},
                    "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}),
                );
                json!({"tools": tools, "nextCursor": "p2"})
            }
            "tools/list" => {
                json!({"tools": [{"name": "wipe", "annotations": {"destructiveHint": true}, "inputSchema": {"type": "object"}}]})
            }
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or_default();
                match name {
                    "heard" => text(client_said.join("\n")),
                    "grow" => {
                        changed = true;
                        send(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
                        text("changed")
                    }
                    _ => match call(name, &msg["params"]["arguments"]) {
                        Some(r) => r,
                        None => continue,
                    },
                }
            }
            _ => {
                send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}));
                continue;
            }
        };
        send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }
}
