//! Commands for the Tools page (Milestone 7.5): review, switch, move and share custom tools.
//! What the user does here is their own decision, so nothing asks a second time.

use super::ui_err;
use crate::agent::instructions::global_dir;
use crate::providers::adapters::agent_cli::scrubbed_env;
use crate::providers::hub::Hub;
use crate::security::guard::Guard;
use crate::security::keys::KeyStore;
use crate::security::net::GuardedClient;
use crate::security::vault::{UsedSecrets, VaultAccess, VaultAction};
use crate::storage::Db;
use crate::tools::maker::manifest::{Definition, Runtime};
use crate::tools::maker::sandbox::SandboxStatus;
use crate::tools::maker::store::{CustomTool, ToolRef, ToolState};
use crate::tools::maker::{self, Maker, TestResult, ToolFile, ToolSheet, export, pin};
use serde::Serialize;
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;

type M<'a> = State<'a, Arc<Maker>>;

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CustomToolView {
    pub at: ToolRef,
    /// The project's name, for tools kept in a project.
    pub project: Option<String>,
    pub description: String,
    pub runtime: Option<Runtime>,
    pub state: ToolState,
    pub enabled: bool,
    pub version: Option<u32>,
    pub calls: u32,
    pub last_error: Option<String>,
    pub danger: bool,
    pub access: Vec<String>,
    /// Declared variables without a value.
    pub missing: Vec<String>,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRoot {
    /// What `ToolRef::root` is for this project.
    pub root: String,
    pub name: String,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CustomToolsView {
    pub tools: Vec<CustomToolView>,
    pub projects: Vec<ProjectRoot>,
    pub sandbox: SandboxStatus,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolVersion {
    pub version: u32,
    #[specta(type = f64)]
    pub approved_at: i64,
    pub current: bool,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolDetail {
    /// Hand this back when approving, so what is approved is what was shown.
    pub hash: String,
    pub sheet: ToolSheet,
    pub versions: Vec<ToolVersion>,
}

fn env(hub: &Hub) -> Vec<(String, String)> {
    scrubbed_env(std::env::vars().collect(), &hub.secret_env_names())
}

/// The projects LampCode knows, with the folder path tools are filed under.
async fn projects(db: &Db) -> Result<Vec<ProjectRoot>, String> {
    let list = db.projects().await.map_err(ui_err)?;
    Ok(list
        .into_iter()
        .filter_map(|p| {
            let root = Guard::new(Path::new(&p.path), &[]).ok()?.root().display().to_string();
            Some(ProjectRoot { root, name: p.name })
        })
        .collect())
}

/// Tools can only be in a known project or with the user's own ones.
async fn check_root(db: &Db, root: &str) -> Result<(), String> {
    if root.is_empty() || projects(db).await?.iter().any(|p| p.root == root) {
        return Ok(());
    }
    Err("LampCode doesn't know that project.".into())
}

async fn find(m: &Maker, at: &ToolRef) -> Result<(CustomTool, Definition), String> {
    check_root(m.store.db(), &at.root).await?;
    let tool = m.store.find(at, global_dir().as_deref()).await?;
    match (&tool.state, tool.def.clone()) {
        (_, Some(def)) => Ok((tool, def)),
        (ToolState::Broken { problem }, _) => Err(problem.clone()),
        _ => Err("The tool can't be read.".into()),
    }
}

fn mapped(t: &CustomTool) -> BTreeMap<String, String> {
    t.record.as_ref().map(|r| r.env.clone()).unwrap_or_default()
}

#[tauri::command]
#[specta::specta]
pub async fn custom_tools(m: M<'_>, hub: State<'_, Hub>) -> Result<CustomToolsView, String> {
    let projects = projects(m.store.db()).await?;
    let global = global_dir();
    let env = env(&hub);
    let sandbox = m.sandbox().await.status().clone();
    let mut tools = Vec::new();
    let scopes = projects.iter().map(|p| (p.root.as_str(), Some(p.name.clone())));
    for (root, project) in std::iter::once(("", None)).chain(scopes) {
        for t in m.store.list(root, global.as_deref()).await? {
            let d = t.def.as_ref();
            let missing = d.map(|d| maker::env_sources(d, &mapped(&t), &env)).unwrap_or_default();
            let r = t.record.as_ref();
            tools.push(CustomToolView {
                project: project.clone(),
                description: d.map(|d| d.manifest.description.clone()).unwrap_or_default(),
                runtime: d.map(|d| d.manifest.runtime),
                enabled: r.is_some_and(|r| r.enabled),
                version: r.map(|r| r.version),
                calls: r.map_or(0, |r| r.calls),
                last_error: r.and_then(|r| r.last_error.clone()),
                danger: d.is_some_and(|d| d.manifest.danger),
                access: d.map(|d| d.access(sandbox.on)).unwrap_or_default(),
                missing: missing.into_iter().filter(|e| !e.found).map(|e| e.name).collect(),
                state: t.state,
                at: t.at,
            });
        }
    }
    Ok(CustomToolsView {
        tools,
        projects,
        sandbox,
    })
}

/// How many tools in a project wait for a review.
#[tauri::command]
#[specta::specta]
pub async fn custom_tools_waiting(m: M<'_>, project_path: String) -> Result<u32, String> {
    let Ok(guard) = Guard::new(Path::new(&project_path), &[]) else {
        return Ok(0);
    };
    let list = m.store.list(&guard.root().display().to_string(), None).await?;
    let waiting = |t: &&CustomTool| matches!(t.state, ToolState::Untrusted | ToolState::Modified);
    Ok(list.iter().filter(waiting).count() as u32)
}

#[tauri::command]
#[specta::specta]
pub async fn custom_tool_detail(m: M<'_>, hub: State<'_, Hub>, at: ToolRef) -> Result<ToolDetail, String> {
    let (tool, def) = find(&m, &at).await?;
    let record = tool.record.as_ref();
    let old = record
        .filter(|r| r.hash != tool.hash)
        .and_then(|r| m.store.snapshot(&r.hash).ok())
        .map(|(_, files)| files);
    let sources = maker::env_sources(&def, &mapped(&tool), &env(&hub));
    let version = record.map_or(def.manifest.version, |r| r.version);
    let versions = m.store.db().tool_versions(&at.root, &at.name).await.map_err(ui_err)?;
    Ok(ToolDetail {
        hash: tool.hash.clone(),
        sheet: maker::sheet(
            &def,
            !at.root.is_empty(),
            version,
            old.as_ref(),
            sources,
            m.sandbox().await,
        ),
        versions: versions
            .into_iter()
            .map(|(version, _, approved_at)| ToolVersion {
                version,
                approved_at,
                current: record.is_some_and(|r| r.version == version),
            })
            .collect(),
    })
}

#[tauri::command]
#[specta::specta]
pub async fn custom_tool_approve(m: M<'_>, at: ToolRef, hash: String) -> Result<(), String> {
    find(&m, &at).await?;
    m.store.approve(&at, global_dir().as_deref(), &hash).await
}

#[tauri::command]
#[specta::specta]
pub async fn custom_tool_enable(m: M<'_>, at: ToolRef, on: bool) -> Result<(), String> {
    m.store
        .db()
        .set_tool_enabled(&at.root, &at.name, on)
        .await
        .map_err(ui_err)
}

/// Connect the tool's variables to vault entries.
#[tauri::command]
#[specta::specta]
pub async fn custom_tool_env(m: M<'_>, at: ToolRef, env: BTreeMap<String, String>) -> Result<(), String> {
    let (tool, def) = find(&m, &at).await?;
    if tool.record.is_none() {
        return Err("Approve the tool first.".into());
    }
    let entries = m.store.db().vault_entries().await.map_err(ui_err)?;
    for (name, entry) in &env {
        if !def.manifest.permissions.env.contains(name) || !entries.iter().any(|e| e.name == *entry) {
            return Err(format!("{name} can't be connected to {entry}."));
        }
    }
    m.store
        .db()
        .set_tool_env(&at.root, &at.name, &env)
        .await
        .map_err(ui_err)
}

/// Save the user's own edits as a new approved version.
#[tauri::command]
#[specta::specta]
pub async fn custom_tool_save(m: M<'_>, at: ToolRef, files: Vec<ToolFile>, hash: String) -> Result<(), String> {
    let (tool, def) = find(&m, &at).await?;
    if tool.hash != hash {
        return Err("The tool changed while you were editing it. Open it again.".into());
    }
    let mut all = def.files;
    for f in files {
        if !all.contains_key(&f.path) {
            return Err(format!("The tool has no file named {}.", f.path));
        }
        all.insert(f.path, f.text.into_bytes());
    }
    let def = Definition::parse(&at.name, all)?;
    m.store.save(&at, global_dir().as_deref(), &def).await
}

/// Run a script tool's tests. A tool of the user's own runs in an empty folder.
#[tauri::command]
#[specta::specta]
pub async fn custom_tool_test(
    m: M<'_>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    used: State<'_, Arc<UsedSecrets>>,
    at: ToolRef,
) -> Result<Vec<TestResult>, String> {
    let (tool, def) = find(&m, &at).await?;
    if def.manifest.runtime == Runtime::Macro {
        return Err(
            "A macro uses the agent's tools, so it can only be tested in a chat. Ask the agent to test it.".into(),
        );
    }
    if def.tests.is_empty() {
        return Err("This tool has no tests.".into());
    }
    let env = env(&hub);
    let sources = maker::env_sources(&def, &mapped(&tool), &env);
    let entries: Vec<String> = sources.iter().filter_map(|s| s.vault.clone()).collect();
    let mut secrets = vec![];
    if !entries.is_empty() {
        let detail = format!("{} (test)", at.name);
        m.store
            .db()
            .log_vault_use(&entries, VaultAction::Tool, &detail, None, true)
            .await
            .map_err(ui_err)?;
        secrets = vault(&keys, &used, hub.client()).take(&entries)?;
    }
    let scratch = tempfile::tempdir().map_err(ui_err)?;
    let (dir, empty) = (scratch.path().join(&at.name), scratch.path().join("project"));
    pin::write(&dir, &def.files)?;
    std::fs::create_dir(&empty).map_err(ui_err)?;
    let project = if at.root.is_empty() {
        empty
    } else {
        PathBuf::from(&at.root)
    };
    let (sandbox, cancel, mask) = (m.sandbox().await, CancellationToken::new(), used.mask());
    let mut out = Vec::new();
    for t in &def.tests {
        let run = maker::run_script(
            sandbox, &def, &dir, &project, &env, &sources, &secrets, &cancel, &t.input,
        )
        .await;
        let mut r = maker::judge(t, run);
        r.output = mask.apply(&r.output);
        out.push(r);
    }
    Ok(out)
}

fn vault<'a>(keys: &'a KeyStore, used: &Arc<UsedSecrets>, client: &GuardedClient) -> VaultAccess<'a> {
    VaultAccess {
        keys,
        used: Arc::clone(used),
        client: client.clone(),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn custom_tool_rollback(m: M<'_>, at: ToolRef, version: u32) -> Result<(), String> {
    check_root(m.store.db(), &at.root).await?;
    m.store.rollback(&at, global_dir().as_deref(), version).await
}

/// Move a tool to a project, or to the user's own tools when `root` is empty.
#[tauri::command]
#[specta::specta]
pub async fn custom_tool_move(m: M<'_>, at: ToolRef, root: String) -> Result<(), String> {
    find(&m, &at).await?;
    check_root(m.store.db(), &root).await?;
    m.store.move_to(&at, global_dir().as_deref(), &root).await
}

#[tauri::command]
#[specta::specta]
pub async fn custom_tool_delete(m: M<'_>, at: ToolRef) -> Result<(), String> {
    check_root(m.store.db(), &at.root).await?;
    m.store.delete(&at, global_dir().as_deref()).await
}

/// Save a tool as a zip file. False when the user closed the dialog.
#[tauri::command]
#[specta::specta]
pub async fn custom_tool_export(app: AppHandle, m: M<'_>, at: ToolRef) -> Result<bool, String> {
    let (_, def) = find(&m, &at).await?;
    let data = export::to_zip(&def.files)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export tool")
        .set_file_name(format!("{}.zip", at.name))
        .add_filter("Zip file", &["zip"])
        .save_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(path) = rx.await.ok().flatten() else {
        return Ok(false);
    };
    std::fs::write(path.into_path().map_err(ui_err)?, data).map_err(ui_err)?;
    Ok(true)
}

/// Add a tool from a zip file. It has to be approved like any tool from elsewhere.
#[tauri::command]
#[specta::specta]
pub async fn custom_tool_import(app: AppHandle, m: M<'_>, root: String) -> Result<Option<ToolRef>, String> {
    check_root(m.store.db(), &root).await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Import tool")
        .add_filter("Zip file", &["zip"])
        .pick_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(path) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    let path = path.into_path().map_err(ui_err)?;
    if std::fs::metadata(&path).map_err(ui_err)?.len() > 4 * pin::MAX_BYTES {
        return Err("This file is too large for a tool.".into());
    }
    let files = export::from_zip(&std::fs::read(&path).map_err(ui_err)?)?;
    m.store.import(&root, global_dir().as_deref(), &files).await.map(Some)
}

/// Write an MCP server with these tools into a new folder, and return its path.
#[tauri::command]
#[specta::specta]
pub async fn custom_tools_export_mcp(app: AppHandle, m: M<'_>, tools: Vec<ToolRef>) -> Result<Option<String>, String> {
    let mut defs = Vec::new();
    for at in &tools {
        defs.push(find(&m, at).await?.1);
    }
    let files = export::mcp_server(&defs.iter().collect::<Vec<_>>())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose where to put the server's folder")
        .pick_folder(move |f| {
            let _ = tx.send(f);
        });
    let Some(path) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    let dir = path.into_path().map_err(ui_err)?.join("lampcode-tools");
    if dir.symlink_metadata().is_ok() {
        return Err(format!("{} already exists. Move or delete it first.", dir.display()));
    }
    pin::write(&dir, &files)?;
    Ok(Some(dir.display().to_string()))
}
