//! The Tool Maker (spec 3.8, Milestone 7.5): the agent writes its own tools, the user approves
//! them, and later chats can call them. The agent loop runs the approval flow
//! (`agent/maker.rs`); this module defines, stores and runs the tools.

pub mod export;
pub mod macro_rt;
pub mod manifest;
pub mod pin;
pub mod sandbox;
pub mod store;

use super::{Effect, FileDiff, Tool, ToolCtx, ToolOutput, diff, parse, truncate_middle};
use crate::providers::ToolSpec;
use crate::security::redact;
use age::secrecy::SecretString;
use async_trait::async_trait;
use macro_rt::MacroStep;
use manifest::{Definition, MANIFEST, Manifest, Permissions, README, Runtime, STEPS, TESTS, ToolTest};
use pin::Files;
use sandbox::{Finished, Sandbox, SandboxStatus, Script};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use specta::Type;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use store::{CustomTool, ToolRef, ToolStore};
use tokio::sync::OnceCell;

pub const CREATE: &str = "create_tool";
pub const EDIT: &str = "edit_tool";
pub const TEST: &str = "test_tool";
pub const DELETE: &str = "delete_tool";
pub const LIST: &str = "list_tools";
pub const NAMES: &[&str] = &[CREATE, EDIT, TEST, DELETE, LIST];
const MAX_CHARS: usize = 30_000;
const MAX_CODE: usize = 200 * 1024;

/// The store and the sandbox, shared by chats and the Tools page.
pub struct Maker {
    pub store: ToolStore,
    sandbox: OnceCell<Sandbox>,
}

impl Maker {
    pub fn new(store: ToolStore) -> Self {
        Self {
            store,
            sandbox: OnceCell::new(),
        }
    }
    pub async fn sandbox(&self) -> &Sandbox {
        self.sandbox.get_or_init(Sandbox::detect).await
    }
}

/// Where the value of a declared variable comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnvSource {
    pub name: String,
    /// The vault entry the user chose for it.
    pub vault: Option<String>,
    /// There is a value: from the vault, or from LampCode's own environment.
    pub found: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolFile {
    pub path: String,
    pub text: String,
}

/// Everything about a tool the user needs to judge it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolSheet {
    pub name: String,
    pub description: String,
    pub version: u32,
    /// Kept in the project's folder, not with the user's own tools.
    pub project: bool,
    pub runtime: Runtime,
    pub danger: bool,
    /// `tool.json` first, then the code.
    pub files: Vec<ToolFile>,
    /// What changed since the approved version.
    pub changes: Vec<FileDiff>,
    /// What it may do, in plain words.
    pub access: Vec<String>,
    pub sandbox: SandboxStatus,
    pub env: Vec<EnvSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub input: String,
    pub expect: String,
    pub ok: bool,
    pub output: String,
}

fn text(data: &[u8]) -> String {
    match std::str::from_utf8(data) {
        Ok(t) => t.to_string(),
        Err(_) => format!("(not text, {} bytes)", data.len()),
    }
}

/// Changes between two versions, file by file.
pub fn changes(old: &Files, new: &Files) -> Vec<FileDiff> {
    let names: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    names
        .into_iter()
        .filter(|n| old.get(*n) != new.get(*n))
        .map(|n| {
            let get = |f: &Files| f.get(n).map(|d| text(d)).unwrap_or_default();
            diff(n, &get(old), &get(new), !old.contains_key(n))
        })
        .collect()
}

pub fn env_sources(def: &Definition, mapped: &BTreeMap<String, String>, env: &[(String, String)]) -> Vec<EnvSource> {
    let names = def.manifest.permissions.env.iter();
    names
        .map(|n| {
            let vault = mapped.get(n).cloned();
            EnvSource {
                name: n.clone(),
                found: vault.is_some() || env.iter().any(|(k, _)| k == n),
                vault,
            }
        })
        .collect()
}

/// The declared variables with their values. `secrets` holds the vault entries by name.
fn declared(
    sources: &[EnvSource],
    env: &[(String, String)],
    secrets: &[(String, SecretString)],
) -> Vec<(String, SecretString)> {
    let find = |s: &EnvSource| match &s.vault {
        Some(entry) => secrets.iter().find(|(n, _)| n == entry).map(|(_, v)| v.clone()),
        None => env
            .iter()
            .find(|(k, _)| *k == s.name)
            .map(|(_, v)| SecretString::from(v.clone())),
    };
    sources
        .iter()
        .filter_map(|s| Some((s.name.clone(), find(s)?)))
        .collect()
}

pub fn sheet(
    def: &Definition,
    project: bool,
    version: u32,
    old: Option<&Files>,
    env: Vec<EnvSource>,
    sandbox: &Sandbox,
) -> ToolSheet {
    let m = &def.manifest;
    let rank = |n: &str| match n {
        MANIFEST => 0,
        n if n == m.entry => 1,
        README => 3,
        TESTS => 4,
        _ => 2,
    };
    let mut files: Vec<ToolFile> = def
        .files
        .iter()
        .map(|(path, data)| ToolFile {
            path: path.clone(),
            text: text(data),
        })
        .collect();
    files.sort_by_key(|f| rank(&f.path));
    ToolSheet {
        name: m.name.clone(),
        description: m.description.clone(),
        version,
        project,
        runtime: m.runtime,
        danger: m.danger,
        files,
        changes: old.map(|o| changes(o, &def.files)).unwrap_or_default(),
        access: def.access(sandbox.status().on),
        sandbox: sandbox.status().clone(),
        env,
    }
}

/// Run a script tool from `dir`, which holds exactly the files of `def`.
#[allow(clippy::too_many_arguments)]
pub async fn run_script(
    sandbox: &Sandbox,
    def: &Definition,
    dir: &Path,
    project: &Path,
    env: &[(String, String)],
    sources: &[EnvSource],
    secrets: &[(String, SecretString)],
    cancel: &tokio_util::sync::CancellationToken,
    args: &Value,
) -> Result<Finished, String> {
    let script = Script {
        def,
        dir,
        project,
        env,
        declared: declared(sources, env, secrets),
        cancel,
    };
    let mut r = sandbox::run(sandbox, script, args).await?;
    r.stdout = redact(&r.stdout).into_owned();
    r.error = redact(&r.error).into_owned();
    Ok(r)
}

/// Whether a finished run is what a test expects.
pub fn judge(test: &ToolTest, run: Result<Finished, String>) -> TestResult {
    let (done, output) = match run {
        Ok(f) if f.ok => (true, f.stdout),
        Ok(f) => (false, format!("{}\n{}", f.stdout, f.error).trim().to_string()),
        Err(e) => (false, e),
    };
    TestResult {
        input: test.input.to_string(),
        expect: test.expect.clone(),
        ok: done && regex::Regex::new(&test.expect).is_ok_and(|r| r.is_match(&output)),
        output: truncate_middle(&output, 4_000),
    }
}

/// A new version of a tool, checked but not approved.
pub struct Draft {
    pub at: ToolRef,
    pub def: Definition,
    pub version: u32,
    /// The files it replaces.
    pub old: Option<Files>,
    /// Vault entries the user chose earlier.
    pub env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    name: String,
    description: Option<String>,
    input_schema: Option<Value>,
    runtime: Option<Runtime>,
    code: Option<String>,
    steps: Option<Vec<MacroStep>>,
    permissions: Option<Permissions>,
    timeout_secs: Option<u32>,
    danger: Option<bool>,
    readme: Option<String>,
    tests: Option<Vec<ToolTest>>,
    #[serde(default)]
    global: bool,
}

/// Turn a `create_tool` or `edit_tool` call into a checked definition. Nothing is written.
pub async fn draft(
    store: &ToolStore,
    call: &str,
    args: &Value,
    root: &str,
    global: Option<&Path>,
) -> Result<Draft, String> {
    let a: Args = parse(args)?;
    manifest::check_name(&a.name)?;
    let mut found = Vec::new();
    for scope in [root, ""] {
        found.extend(
            store
                .list(scope, global)
                .await?
                .into_iter()
                .filter(|t| t.at.name == a.name),
        );
    }
    let base = found.into_iter().next();
    let need = |what: &str| format!("{what} is needed for a new tool.");
    let (at, mut m, mut files) = if call == EDIT {
        let t = base
            .as_ref()
            .ok_or_else(|| format!("There is no custom tool named {}.", a.name))?;
        let def = t
            .def
            .as_ref()
            .ok_or("This tool's files are broken. Delete it and make a new one.")?;
        if a.runtime.is_some_and(|r| r != def.manifest.runtime) {
            return Err("The runtime of a tool can't change. Make a new tool.".into());
        }
        (t.at.clone(), def.manifest.clone(), def.files.clone())
    } else {
        if base.is_some() {
            return Err(format!(
                "There already is a tool named {}. Use edit_tool to change it.",
                a.name
            ));
        }
        let runtime = a.runtime.ok_or_else(|| need("runtime"))?;
        let at = ToolRef {
            root: if a.global { String::new() } else { root.to_string() },
            name: a.name.clone(),
        };
        let m = Manifest {
            name: a.name.clone(),
            description: a.description.clone().ok_or_else(|| need("description"))?,
            version: 1,
            input_schema: a.input_schema.clone().ok_or_else(|| need("input_schema"))?,
            runtime,
            entry: runtime.file().into(),
            permissions: Permissions::default(),
            timeout_secs: 60,
            danger: false,
        };
        (at, m, Files::new())
    };
    m.version = store.next_version(&at).await?;
    m.description = a.description.unwrap_or(m.description);
    m.input_schema = a.input_schema.unwrap_or(m.input_schema);
    m.permissions = a.permissions.unwrap_or(m.permissions);
    m.timeout_secs = a.timeout_secs.unwrap_or(m.timeout_secs);
    m.danger = a.danger.unwrap_or(m.danger);
    let pretty = |v: Value| serde_json::to_string_pretty(&v).unwrap_or_default().into_bytes();
    match (m.runtime, a.code, a.steps) {
        (Runtime::Macro, None, Some(steps)) => {
            files.insert(STEPS.into(), pretty(json!(steps)));
        }
        (Runtime::Macro, Some(_), _) => return Err("A macro has steps, not code.".into()),
        (_, _, Some(_)) => return Err("Only a macro has steps. Put the script into code.".into()),
        (_, Some(code), None) if code.len() > MAX_CODE => return Err("The code is too long.".into()),
        (_, Some(code), None) => {
            files.insert(m.entry.clone(), code.into_bytes());
        }
        (_, None, None) if call == CREATE => return Err(need("code (or steps, for a macro)")),
        _ => {}
    }
    if let Some(t) = &a.tests {
        files.insert(TESTS.into(), pretty(json!(t)));
    }
    if let Some(r) = a.readme {
        files.insert(README.into(), r.into_bytes());
    } else if !files.contains_key(README) {
        files.insert(
            README.into(),
            format!("# {}\n\n{}\n", m.name, m.description).into_bytes(),
        );
    }
    files.insert(MANIFEST.into(), pretty(json!(m)));
    // Secrets belong in the vault: tool files are committed and shared.
    for (name, data) in &files {
        let t = text(data);
        if redact(&t) != t {
            return Err(format!(
                "{name} contains something that looks like a key or token. List a variable in permissions.env instead; the user \
                 connects it to their vault on the Tools page."
            ));
        }
    }
    let def = Definition::parse(&at.name, files)?;
    if def.tests.is_empty() {
        return Err("A tool needs at least one test: {\"input\": {...}, \"expect\": \"regular expression\"}.".into());
    }
    Ok(Draft {
        version: def.manifest.version,
        old: (call == EDIT)
            .then(|| base.as_ref().and_then(|t| t.def.as_ref()).map(|d| d.files.clone()))
            .flatten(),
        env: base.and_then(|t| t.record).map(|r| r.env).unwrap_or_default(),
        at,
        def,
    })
}

/// What a call to a custom tool would do, for the permission decision.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomEffect {
    pub name: String,
    /// The approved version, so "always allow" doesn't carry over to another one.
    pub hash: String,
    pub arguments: String,
    pub danger: bool,
    /// A macro's steps are checked one by one.
    pub is_macro: bool,
    pub env: Vec<EnvSource>,
    pub access: Vec<String>,
}

impl CustomEffect {
    /// Vault entries the call uses.
    pub fn vault(&self) -> Vec<String> {
        let mut v: Vec<String> = self.env.iter().filter_map(|e| e.vault.clone()).collect();
        v.sort();
        v.dedup();
        v
    }
}

/// A custom tool the user approved, as the agent gets it.
pub struct Custom {
    pub tool: CustomTool,
    pub def: Definition,
    maker: Arc<Maker>,
    sandboxed: bool,
}

/// The approved tools of this project and the user, and the Tool Maker's own tools.
pub async fn tools(maker: &Arc<Maker>, root: &str, global: Option<&Path>) -> Result<Vec<Arc<dyn Tool>>, String> {
    let mut out: Vec<Arc<dyn Tool>> = NAMES.iter().map(|n| Arc::new(MakerTool(n)) as Arc<dyn Tool>).collect();
    let sandboxed = maker.sandbox().await.status().on;
    for tool in maker.store.callable(root, global).await? {
        if let Some(def) = tool.def.clone() {
            out.push(Arc::new(Custom {
                tool,
                def,
                maker: Arc::clone(maker),
                sandboxed,
            }));
        }
    }
    Ok(out)
}

impl Custom {
    fn sources(&self, ctx: &ToolCtx) -> Vec<EnvSource> {
        let none = BTreeMap::new();
        let mapped = self.tool.record.as_ref().map_or(&none, |r| &r.env);
        env_sources(&self.def, mapped, &ctx.env)
    }
}

#[async_trait]
impl Tool for Custom {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.def.manifest.name.clone(),
            description: self.def.manifest.description.clone(),
            parameters: self.def.manifest.input_schema.clone(),
        }
    }
    fn read_only(&self) -> bool {
        false
    }
    fn steps(&self) -> Option<&[MacroStep]> {
        (self.def.manifest.runtime == Runtime::Macro).then_some(&self.def.steps)
    }
    fn effect(&self, args: &Value, ctx: &ToolCtx) -> Result<Effect, String> {
        self.def.manifest.check_args(args)?;
        let env = self.sources(ctx);
        if let Some(e) = env.iter().find(|e| !e.found) {
            return Err(format!(
                "This tool needs {}, which isn't set. The user can connect it to a vault entry on the Tools page.",
                e.name
            ));
        }
        Ok(Effect::Custom(Box::new(CustomEffect {
            name: self.def.manifest.name.clone(),
            hash: self.tool.hash.clone(),
            arguments: serde_json::to_string_pretty(args).unwrap_or_default(),
            danger: self.def.manifest.danger,
            is_macro: self.steps().is_some(),
            env,
            access: self.def.access(self.sandboxed),
        })))
    }
    async fn run(&self, args: Value, ctx: &ToolCtx) -> ToolOutput {
        let r = async {
            let (dir, files) = self.maker.store.snapshot(&self.tool.hash)?;
            let def = Definition::parse(&self.tool.at.name, files)?;
            let sandbox = self.maker.sandbox().await;
            let sources = self.sources(ctx);
            let root = ctx.guard.root();
            run_script(
                sandbox,
                &def,
                &dir,
                root,
                &ctx.env,
                &sources,
                &ctx.secrets,
                &ctx.cancel,
                &args,
            )
            .await
        }
        .await;
        let out = match r {
            Ok(f) if f.ok => ToolOutput::ok(if f.stdout.is_empty() {
                "(no output)".into()
            } else {
                f.stdout
            }),
            Ok(f) => ToolOutput::err(format!("{}\n{}", f.stdout, f.error).trim().to_string()),
            Err(e) => ToolOutput::err(e),
        };
        let at = &self.tool.at;
        let error = out.is_error.then(|| ctx.mask.apply(&out.content));
        // A counter that can't be written doesn't undo the call.
        let _ = self
            .maker
            .store
            .db()
            .count_tool_call(&at.root, &at.name, error.as_deref())
            .await;
        ToolOutput {
            content: truncate_middle(&out.content, MAX_CHARS),
            ..out
        }
    }
}

/// `create_tool` and the others. The agent loop answers them, because they need approvals.
struct MakerTool(&'static str);

fn definition_schema(create: bool) -> Value {
    let mut p = json!({
        "name": {"type": "string", "description": "snake_case, like deploy_to_pi"},
        "description": {"type": "string", "description": "When and how to use it: this is all you will see later"},
        "input_schema": {"type": "object", "description": "JSON Schema of the arguments, with \"type\": \"object\""},
        "code": {"type": "string", "description": "The script. It gets the arguments as one JSON object on stdin and prints its result; a non-zero exit code means failure"},
        "steps": {"type": "array", "items": {"type": "object"},
            "description": "For a macro: [{\"tool\": \"grep\", \"args\": {\"pattern\": \"{{args.word}}\"}}, ...]. {{steps.1.output}} is the first step's result. The last step's result is the macro's"},
        "permissions": {"type": "object", "description": "As narrow as possible. Default: nothing", "properties": {
            "fs": {"type": "string", "enum": ["none", "project-read", "project-write"]},
            "exec": {"type": "boolean", "description": "It starts other programs"},
            "network": {"type": "array", "items": {"type": "string"}, "description": "Hosts it contacts"},
            "env": {"type": "array", "items": {"type": "string"}, "description": "Variables it needs, for secrets too"}}},
        "timeout_secs": {"type": "integer", "minimum": 1, "maximum": manifest::MAX_TIMEOUT},
        "danger": {"type": "boolean", "description": "Ask before every call, also in Auto mode. Set it for anything that is hard to undo"},
        "readme": {"type": "string", "description": "Usage, with an example call"},
        "tests": {"type": "array", "items": {"type": "object"},
            "description": "[{\"input\": {...}, \"expect\": \"regular expression the output matches\"}]. At least one, without side effects"}
    });
    if create {
        p["runtime"] = json!({"type": "string", "enum": ["macro", "python", "node", "bash", "powershell"]});
        p["global"] = json!({"type": "boolean", "description": "Keep it for all projects instead of only this one"});
    }
    let required = if create {
        json!(["name", "description", "input_schema", "runtime", "tests"])
    } else {
        json!(["name"])
    };
    json!({"type": "object", "properties": p, "required": required})
}

#[async_trait]
impl Tool for MakerTool {
    fn spec(&self) -> ToolSpec {
        let name_only = |extra: Value| {
            let mut p = json!({"name": {"type": "string"}});
            for (k, v) in extra.as_object().into_iter().flatten() {
                p[k] = v.clone();
            }
            json!({"type": "object", "properties": p, "required": ["name"]})
        };
        let (description, parameters) = match self.0 {
            CREATE => (
                "Make a new tool that stays available in later chats. The user sees the full source and approves twice: \
                 before the tests run, and before the tool is added. You can call it from your next step on.",
                definition_schema(true),
            ),
            EDIT => (
                "Change a custom tool. Give only what changes. Approved like a new tool.",
                definition_schema(false),
            ),
            TEST => (
                "Run a custom tool's tests, or one sample call when input is given.",
                name_only(json!({"input": {"type": "object"}})),
            ),
            DELETE => ("Delete a custom tool. The user is asked first.", name_only(json!({}))),
            _ => (
                "List the custom tools of this project and the user, also the ones that aren't approved.",
                json!({"type": "object", "properties": {}}),
            ),
        };
        ToolSpec {
            name: self.0.into(),
            description: description.into(),
            parameters,
        }
    }
    fn read_only(&self) -> bool {
        self.0 == LIST
    }
    fn effect(&self, _: &Value, _: &ToolCtx) -> Result<Effect, String> {
        Ok(if self.0 == LIST { Effect::None } else { Effect::Maker })
    }
    async fn run(&self, _: Value, _: &ToolCtx) -> ToolOutput {
        ToolOutput::err("This tool only works in a chat with a project.")
    }
}

/// The part of the system prompt about making tools.
pub const GUIDANCE: &str = "\n\nYou can make your own tools with create_tool, and they stay for later chats. Make one only \
when a task is likely to come back, or is fiddly enough to get wrong by hand. Prefer a macro over code when existing tools \
in a row are enough. Ask for the narrowest permissions, always include tests, and never put a secret in a tool: list a \
variable in permissions.env and tell the user to connect it to their vault on the Tools page.";
