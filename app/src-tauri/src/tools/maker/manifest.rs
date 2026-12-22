//! What a custom tool is (spec 3.8): a folder with `tool.json`, a script or `steps.json`,
//! `README.md` and `tests.json`. Everything here checks files in memory; nothing runs.

use super::macro_rt::{self, MacroStep};
use super::pin::Files;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

pub const MANIFEST: &str = "tool.json";
pub const STEPS: &str = "steps.json";
pub const TESTS: &str = "tests.json";
pub const README: &str = "README.md";
pub const MAX_TIMEOUT: u32 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Python,
    Node,
    Bash,
    Powershell,
    Macro,
}

impl Runtime {
    /// The file `create_tool` writes the code to.
    pub fn file(self) -> &'static str {
        match self {
            Self::Python => "main.py",
            Self::Node => "main.js",
            Self::Bash => "main.sh",
            Self::Powershell => "main.ps1",
            Self::Macro => STEPS,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "kebab-case")]
pub enum FsAccess {
    #[default]
    None,
    ProjectRead,
    ProjectWrite,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    pub fs: FsAccess,
    /// Starts other programs.
    pub exec: bool,
    /// Hosts it talks to.
    pub network: Vec<String>,
    /// Environment variables it needs.
    pub env: Vec<String>,
}

fn default_timeout() -> u32 {
    60
}
fn first() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub description: String,
    #[serde(default = "first")]
    pub version: u32,
    pub input_schema: Value,
    pub runtime: Runtime,
    pub entry: String,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u32,
    /// Asks before every call, in Auto mode too.
    #[serde(default)]
    pub danger: bool,
}

/// One sample call. `expect` is a regular expression the output has to match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolTest {
    pub input: Value,
    pub expect: String,
}

/// A tool folder that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    pub manifest: Manifest,
    pub tests: Vec<ToolTest>,
    /// For the macro runtime.
    pub steps: Vec<MacroStep>,
    pub files: Files,
}

/// Names a custom tool can't take: every tool LampCode has or may offer. Some of them are
/// trusted more than others (what `skill` returns isn't marked as untrusted, for one).
pub fn reserved(name: &str) -> bool {
    const OTHERS: &[&str] = &[
        "generate_image",
        "generate_video",
        "web_fetch",
        "web_search",
        "vault_list",
        "http_request",
        "skill",
        "bash",
        "powershell",
    ];
    const DEVICES: &[&str] = &["con", "prn", "aux", "nul"];
    let device = |n: &str| DEVICES.contains(&n) || (n.len() == 4 && (n.starts_with("com") || n.starts_with("lpt")));
    OTHERS.contains(&name)
        || super::NAMES.contains(&name)
        || device(name)
        || name.starts_with("mcp_")
        || crate::tools::builtin().iter().any(|t| t.spec().name == name)
}

pub fn check_name(name: &str) -> Result<(), String> {
    let shaped = name.starts_with(|c: char| c.is_ascii_lowercase())
        && (3..=48).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !shaped {
        return Err(
            "A tool name has 3 to 48 characters: small letters, digits and underscores, like deploy_to_pi.".into(),
        );
    }
    if reserved(name) {
        return Err(format!("{name} is the name of a built-in tool. Pick another name."));
    }
    Ok(())
}

fn schema(value: &Value) -> Result<jsonschema::Validator, String> {
    if value.get("type").and_then(Value::as_str) != Some("object") {
        return Err("input_schema must be a JSON Schema with \"type\": \"object\".".into());
    }
    jsonschema::validator_for(value).map_err(|e| format!("input_schema is not a valid JSON Schema: {e}"))
}

impl Manifest {
    pub fn check(&self) -> Result<(), String> {
        check_name(&self.name)?;
        if self.description.trim().is_empty() || self.description.len() > 1000 {
            return Err("description must have 1 to 1000 characters.".into());
        }
        schema(&self.input_schema)?;
        if !(1..=MAX_TIMEOUT).contains(&self.timeout_secs) {
            return Err(format!("timeout_secs must be between 1 and {MAX_TIMEOUT}."));
        }
        let plain = |s: &str| {
            !s.is_empty()
                && !s.starts_with(['.', '-'])
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        };
        if !plain(&self.entry) {
            return Err("entry must be the name of a file in the tool's folder.".into());
        }
        if (self.runtime == Runtime::Macro) != (self.entry == STEPS) {
            return Err(format!("A macro has {STEPS} as its entry, and only a macro does."));
        }
        for host in &self.permissions.network {
            let ok = url::Url::parse(&format!("https://{host}/")).is_ok_and(|u| u.host_str() == Some(host.as_str()));
            if !ok {
                return Err(format!(
                    "{host} in permissions.network is not a host name like api.example.com."
                ));
            }
        }
        for name in &self.permissions.env {
            crate::security::vault::check_name(name).map_err(|e| format!("permissions.env: {e}"))?;
        }
        if self.runtime == Runtime::Macro && self.permissions != Permissions::default() {
            return Err("A macro takes no permissions: each step is checked like any other call.".into());
        }
        Ok(())
    }

    /// Check the arguments of a call.
    pub fn check_args(&self, args: &Value) -> Result<(), String> {
        let v = schema(&self.input_schema)?;
        let problems: Vec<String> = v
            .iter_errors(args)
            .take(5)
            .map(|e| match e.instance_path().to_string() {
                p if p.is_empty() => e.to_string(),
                p => format!("{p}: {e}"),
            })
            .collect();
        if problems.is_empty() {
            return Ok(());
        }
        Err(format!(
            "The arguments don't fit the tool's schema: {}",
            problems.join("; ")
        ))
    }
}

fn json<T: for<'de> Deserialize<'de>>(files: &Files, name: &str) -> Result<T, String> {
    let bytes = files.get(name).ok_or_else(|| format!("{name} is missing."))?;
    serde_json::from_slice(bytes).map_err(|e| format!("{name}: {e}"))
}

impl Definition {
    /// Read and check a tool folder's files. `folder` is the folder's name.
    pub fn parse(folder: &str, files: Files) -> Result<Self, String> {
        let manifest: Manifest = json(&files, MANIFEST)?;
        manifest.check()?;
        if manifest.name != folder {
            return Err(format!(
                "The folder is called {folder}, but {MANIFEST} says {}.",
                manifest.name
            ));
        }
        if !files.contains_key(&manifest.entry) {
            return Err(format!("{} is missing.", manifest.entry));
        }
        let tests: Vec<ToolTest> = if files.contains_key(TESTS) {
            json(&files, TESTS)?
        } else {
            vec![]
        };
        for (i, t) in tests.iter().enumerate() {
            regex::Regex::new(&t.expect).map_err(|e| format!("{TESTS}, test {}: {e}", i + 1))?;
            manifest
                .check_args(&t.input)
                .map_err(|e| format!("{TESTS}, test {}: {e}", i + 1))?;
        }
        let steps = if manifest.runtime == Runtime::Macro {
            let steps: Vec<MacroStep> = json(&files, STEPS)?;
            macro_rt::check(&steps)?;
            steps
        } else {
            vec![]
        };
        Ok(Self {
            manifest,
            tests,
            steps,
            files,
        })
    }

    /// What the tool may do, in plain words. `sandboxed` decides between "can" and "says it".
    pub fn access(&self, sandboxed: bool) -> Vec<String> {
        let p = &self.manifest.permissions;
        if self.manifest.runtime == Runtime::Macro {
            let tools: Vec<&str> = self.steps.iter().map(|s| s.tool.as_str()).collect();
            return vec![
                format!("Runs these tools in order: {}", tools.join(", ")),
                "Each step asks for permission the same way as when the agent calls it".into(),
            ];
        }
        let mut out = Vec::new();
        if !sandboxed {
            out.push("Runs without a sandbox: it can do anything your user account can".into());
        }
        let says = if sandboxed { "Can" } else { "Says it needs to" };
        out.push(match (p.fs, sandboxed) {
            (FsAccess::None, true) => "Can't see your files".into(),
            (FsAccess::None, false) => "Says it doesn't use your files".into(),
            (FsAccess::ProjectRead, _) => format!("{says} read the project folder, secret files included"),
            (FsAccess::ProjectWrite, _) => format!("{says} read and change the project folder, secret files included"),
        });
        out.push(match (p.network.is_empty(), sandboxed) {
            (true, true) => "Can't use the network".into(),
            (true, false) => "Says it doesn't use the network".into(),
            // The sandbox turns the network on or off; it can't tell hosts apart.
            (false, true) => format!("Can use the network. It says it needs {}", p.network.join(", ")),
            (false, false) => format!("Says it needs to reach {}", p.network.join(", ")),
        });
        if p.exec {
            out.push("Says it starts other programs".into());
        }
        if !p.env.is_empty() {
            out.push(format!("Gets these variables: {}", p.env.join(", ")));
        }
        out
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn files(name: &str, runtime: Runtime, code: &str) -> Files {
        let m = json!({"name": name, "description": "d", "runtime": runtime, "entry": runtime.file(),
            "input_schema": {"type": "object", "properties": {"x": {"type": "string"}}, "additionalProperties": false}});
        let t = json!([{"input": {"x": "hi"}, "expect": "hi"}]);
        [
            (MANIFEST.to_string(), m.to_string().into_bytes()),
            (runtime.file().to_string(), code.as_bytes().to_vec()),
            (TESTS.to_string(), t.to_string().into_bytes()),
        ]
        .into()
    }

    fn patched(patch: Value) -> Result<Definition, String> {
        let mut f = files("my_tool", Runtime::Python, "print(1)");
        let mut m: Value = serde_json::from_slice(&f[MANIFEST]).unwrap();
        for (k, v) in patch.as_object().unwrap() {
            m[k] = v.clone();
        }
        f.insert(MANIFEST.into(), m.to_string().into_bytes());
        Definition::parse("my_tool", f)
    }

    #[test]
    fn a_built_in_name_is_rejected() {
        for n in [
            "shell",
            "read_file",
            "skill",
            "ask_user",
            "create_tool",
            "mcp__x__y",
            "web_fetch",
            "nul",
            "Bad",
            "../x",
            "a",
        ] {
            assert!(check_name(n).is_err(), "{n}");
        }
        check_name("deploy_to_pi").unwrap();
    }

    #[test]
    fn manifests_are_checked() {
        patched(json!({})).unwrap();
        for (bad, why) in [
            (json!({"name": "other_tool"}), "The folder is called"),
            (json!({"input_schema": {"type": "string"}}), "object"),
            (
                json!({"input_schema": {"type": "object", "properties": {"x": {"type": "nope"}}}}),
                "valid JSON Schema",
            ),
            (
                json!({"input_schema": {"type": "object", "$ref": "https://evil.example/s.json"}}),
                "valid JSON Schema",
            ),
            (json!({"entry": "../main.py"}), "entry"),
            (json!({"entry": "missing.py"}), "missing"),
            (json!({"entry": "steps.json"}), "macro"),
            (json!({"timeout_secs": 0}), "timeout"),
            (json!({"permissions": {"network": ["https://x.example/"]}}), "host name"),
            (json!({"permissions": {"env": ["LD_PRELOAD"]}}), "permissions.env"),
            (json!({"permissions": {"root": true}}), "unknown field"),
        ] {
            let e = patched(bad.clone()).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn arguments_are_checked_against_the_schema() {
        let d = patched(json!({})).unwrap();
        d.manifest.check_args(&json!({"x": "a"})).unwrap();
        assert!(d.manifest.check_args(&json!({"x": 1})).unwrap_err().contains("/x"));
        assert!(d.manifest.check_args(&json!({"y": 1})).is_err());
    }

    #[test]
    fn access_is_honest_about_the_sandbox() {
        let d = patched(json!({"permissions": {"fs": "project-write", "network": ["api.example.com"]}})).unwrap();
        assert!(d.access(true).iter().any(|l| l.starts_with("Can use the network")));
        let open = d.access(false);
        assert!(open[0].contains("without a sandbox") && !open.iter().any(|l| l.starts_with("Can")));
    }
}
