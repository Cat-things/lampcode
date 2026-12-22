//! Sharing tools: a zip of one tool, and a standalone MCP server with several.

use super::manifest::{Definition, FsAccess, Runtime};
use super::pin::{Files, MAX_BYTES};
use serde_json::json;
use std::io::{Cursor, Read, Write};
use zip::write::SimpleFileOptions;

const SERVER: &str = include_str!("mcp_server.mjs");

pub fn to_zip(files: &Files) -> Result<Vec<u8>, String> {
    let fail = |e: zip::result::ZipError| format!("Can't make the zip file: {e}");
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        z.start_file(name.as_str(), SimpleFileOptions::default())
            .map_err(fail)?;
        z.write_all(data).map_err(|e| format!("Can't make the zip file: {e}"))?;
    }
    Ok(z.finish().map_err(fail)?.into_inner())
}

/// Read a tool from a zip file. The files may sit in one folder inside it.
pub fn from_zip(data: &[u8]) -> Result<Files, String> {
    let bad = |e: String| format!("This zip file can't be used: {e}");
    let mut z = zip::ZipArchive::new(Cursor::new(data)).map_err(|e| bad(e.to_string()))?;
    let mut files = Files::new();
    let mut left = MAX_BYTES;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| bad(e.to_string()))?;
        if f.is_dir() {
            continue;
        }
        let name = f.name().map_err(|e| bad(e.to_string()))?.replace('\\', "/");
        let safe = !name.contains(':') && name.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
        if !safe || !f.is_file() {
            return Err(bad(format!("{name} is not a plain file inside it")));
        }
        // The size in the header can lie, so count what comes out.
        let mut buf = Vec::new();
        (&mut f)
            .take(left + 1)
            .read_to_end(&mut buf)
            .map_err(|e| bad(e.to_string()))?;
        left = left
            .checked_sub(buf.len() as u64)
            .ok_or_else(|| bad("it is too large for a tool".into()))?;
        files.insert(name, buf);
        if files.len() > 50 {
            return Err(bad("it has too many files".into()));
        }
    }
    let top = files
        .keys()
        .next()
        .and_then(|k| k.split_once('/'))
        .map(|(t, _)| format!("{t}/"));
    if let Some(top) = top.filter(|t| files.keys().all(|k| k.starts_with(t))) {
        files = files
            .into_iter()
            .map(|(k, v)| (k[top.len()..].to_string(), v))
            .collect();
    }
    Ok(files)
}

/// A folder with a Node MCP server (no packages needed) that offers these tools over stdio.
pub fn mcp_server(tools: &[&Definition]) -> Result<Files, String> {
    if tools.is_empty() {
        return Err("Pick at least one tool.".into());
    }
    let mut out = Files::new();
    let mut readme = String::from(
        "# Tools exported from LampCode\n\nAn MCP server without dependencies. It needs Node.js 18 or newer, plus what the \
tools themselves use.\n\nAdd it to an MCP client:\n\n```json\n{\n  \"mcpServers\": {\n    \"lampcode-tools\": {\n      \
\"command\": \"node\",\n      \"args\": [\"/path/to/this/folder/server.mjs\"]\n    }\n  }\n}\n```\n\nThe tools run in the \
folder the client starts the server in. There is no sandbox here and LampCode's approvals don't apply: the client decides \
when to ask.\n\n## Tools\n\n",
    );
    for d in tools {
        let m = &d.manifest;
        if m.runtime == Runtime::Macro {
            return Err(format!(
                "{} is a macro: it uses LampCode's own tools, so it can't run elsewhere.",
                m.name
            ));
        }
        if out.contains_key(&format!("tools/{}/tool.json", m.name)) {
            return Err(format!("Two tools are called {}.", m.name));
        }
        for (name, data) in &d.files {
            out.insert(format!("tools/{}/{name}", m.name), data.clone());
        }
        readme.push_str(&format!("- `{}`: {}\n", m.name, m.description.trim()));
        if !m.permissions.env.is_empty() {
            let env = m.permissions.env.join(", ");
            readme.push_str(&format!("  - Set these in the client's `env` for the server: {env}\n"));
        }
        if m.permissions.fs == FsAccess::ProjectWrite {
            readme.push_str("  - Changes files in the working folder\n");
        }
    }
    let package =
        json!({"name": "lampcode-tools", "version": "1.0.0", "private": true, "type": "module", "bin": "./server.mjs"});
    out.insert(
        "package.json".into(),
        serde_json::to_string_pretty(&package).unwrap_or_default().into_bytes(),
    );
    // CommonJS scripts keep working below a package that uses modules.
    out.insert("tools/package.json".into(), b"{\"type\": \"commonjs\"}\n".to_vec());
    out.insert("server.mjs".into(), SERVER.as_bytes().to_vec());
    out.insert("README.md".into(), readme.into_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::manifest::tests::files;
    use super::*;

    #[test]
    fn a_tool_survives_a_zip_and_bad_zips_are_refused() {
        let f = files("greet", Runtime::Python, "print(1)");
        assert_eq!(from_zip(&to_zip(&f).unwrap()).unwrap(), f);
        let nested: Files = f.iter().map(|(k, v)| (format!("greet/{k}"), v.clone())).collect();
        assert_eq!(from_zip(&to_zip(&nested).unwrap()).unwrap(), f);
        for bad in ["../x", "/etc/x", "a/../../x", "C:/x", "..\\x"] {
            let z = to_zip(&[(bad.to_string(), vec![1])].into()).unwrap();
            assert!(from_zip(&z).is_err(), "{bad}");
        }
        let bomb = to_zip(&[("x".to_string(), vec![0; MAX_BYTES as usize + 1])].into()).unwrap();
        assert!(bomb.len() < 10_000 && from_zip(&bomb).unwrap_err().contains("too large"));
        assert!(from_zip(b"nope").is_err());
    }

    #[test]
    fn macros_and_duplicates_are_not_exported() {
        let d = Definition::parse("greet", files("greet", Runtime::Python, "print(1)")).unwrap();
        assert!(mcp_server(&[&d]).unwrap().contains_key("tools/greet/main.py"));
        assert!(mcp_server(&[&d, &d]).is_err() && mcp_server(&[]).is_err());
        let mut m = d.clone();
        m.manifest.runtime = Runtime::Macro;
        assert!(mcp_server(&[&m]).unwrap_err().contains("macro"));
    }

    #[cfg(windows)]
    #[test]
    fn an_exported_powershell_tool_reads_and_writes_utf8() {
        use crate::providers::adapters::agent_cli::{find_on_path, path_dirs};
        let Some(node) = find_on_path("node", &path_dirs()) else {
            eprintln!("skipped: no Node.js");
            return;
        };
        let code = "$a = [Console]::In.ReadToEnd() | ConvertFrom-Json\nWrite-Output $a.x.ToUpper()";
        // Leaves a file when it outlives its limit.
        let slow = "Start-Sleep 5\nSet-Content \"$PSScriptRoot/survived\" x";
        let mut late = Definition::parse("late", files("late", Runtime::Powershell, slow)).unwrap();
        late.manifest.timeout_secs = 1;
        late.files
            .insert("tool.json".into(), serde_json::to_vec(&late.manifest).unwrap());
        let d = Definition::parse("greet", files("greet", Runtime::Powershell, code)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("server");
        super::super::pin::write(&root, &mcp_server(&[&d, &late]).unwrap()).unwrap();
        let mut child = std::process::Command::new(node)
            .arg(root.join("server.mjs"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let mut input = child.stdin.take().unwrap();
        for (id, name) in [(1, "greet"), (2, "late")] {
            let params = json!({"name": name, "arguments": {"x": "héllo"}});
            let m = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params});
            writeln!(input, "{m}").unwrap();
        }
        drop(input);
        // The server ends when no tool holds its output anymore.
        let done = child.wait_with_output().unwrap();
        let (out, err) = (
            String::from_utf8(done.stdout).unwrap(),
            String::from_utf8_lossy(&done.stderr),
        );
        assert!(
            out.contains("HÉLLO") && out.contains("Stopped after 1 seconds"),
            "{out}"
        );
        let took = started.elapsed();
        assert!(!root.join("tools/late/survived").exists(), "after {took:?}: {out}{err}");
        assert!(err.is_empty(), "{err}");
    }

    /// The exported server, asked the way an MCP client asks it.
    #[tokio::test]
    async fn the_exported_server_speaks_mcp() {
        use crate::providers::adapters::agent_cli::{find_on_path, path_dirs};
        use std::io::{BufRead, BufReader};
        let Some(node) = find_on_path("node", &path_dirs()) else {
            eprintln!("skipped: no Node.js");
            return;
        };
        let code = "let s='';process.stdin.on('data',c=>s+=c).on('end',()=>{const a=JSON.parse(s);\
                    if(a.x==='bad')process.exit(3);console.log(a.x+' '+(process.env.EXTRA??'unset'))})";
        let d = Definition::parse("greet", files("greet", Runtime::Node, code)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("server");
        super::super::pin::write(&root, &mcp_server(&[&d]).unwrap()).unwrap();
        let mut child = std::process::Command::new(node)
            .arg(root.join("server.mjs"))
            .env("EXTRA", "leaked")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut ask = |id: u32, method: &str, params: serde_json::Value| -> serde_json::Value {
            let m = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            writeln!(input, "{m}").unwrap();
            let r: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(r["id"], id);
            r
        };
        let init = ask(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        let list = ask(2, "tools/list", json!({}));
        assert_eq!(list["result"]["tools"][0]["name"], "greet");
        let ok = ask(3, "tools/call", json!({"name": "greet", "arguments": {"x": "$(id)"}}));
        assert_eq!(
            ok["result"],
            json!({"content": [{"type": "text", "text": "$(id) unset"}], "isError": false})
        );
        let bad = ask(4, "tools/call", json!({"name": "greet", "arguments": {"x": "bad"}}));
        assert_eq!(bad["result"]["isError"], true);
        assert!(ask(5, "tools/call", json!({"name": "nope"}))["error"]["code"] == -32602);
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}
