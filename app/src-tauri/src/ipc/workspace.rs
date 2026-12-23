//! Commands behind the workspace panel (spec 4, milestone 4): checkpoints and `/undo`, the
//! Changes tab, the Terminal tab (the agent's own PTY sessions, watched live), the Files tree
//! and Editor, and the Todo list.

use super::{AgentState, Turns, session_dir, ui_err};
use crate::security::guard::Guard;
use crate::storage::Db;
use crate::storage::sessions::now_ms;
use crate::tools::checkpoint::{CheckpointInfo, Checkpoints, FileChange, RestoreReport};
use crate::tools::todo::Todo;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Manager, Runtime, State};

/// Largest file the Editor opens.
const MAX_EDITOR_BYTES: u64 = 2 * 1024 * 1024;
/// Entries listed per folder in the Files tree.
const MAX_DIR_ENTRIES: usize = 2000;

/// The project folder of a session, resolved the way the agent's guard resolves it.
async fn project_root(db: &Db, session_id: &str) -> Result<Guard, String> {
    let dir = session_dir(db, session_id)
        .await
        .ok_or("This chat has no project folder.")?;
    Guard::new(&dir, &[])
}

/// Undo and restore rewrite files the agent may be about to touch: not while it's working.
pub(super) fn ensure_idle(turns: &Turns, session_id: &str) -> Result<(), String> {
    if turns.0.lock().unwrap().contains_key(session_id) {
        return Err("Wait for the agent to finish (or stop it) first.".into());
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn checkpoints_list(
    cps: State<'_, Arc<Checkpoints>>,
    session_id: String,
) -> Result<Vec<CheckpointInfo>, String> {
    cps.list(&session_id).await
}

/// `/undo`: put back the files the agent's last turn changed.
#[tauri::command]
#[specta::specta]
pub async fn checkpoint_undo(
    db: State<'_, Db>,
    turns: State<'_, Turns>,
    cps: State<'_, Arc<Checkpoints>>,
    session_id: String,
) -> Result<RestoreReport, String> {
    ensure_idle(&turns, &session_id)?;
    let guard = project_root(&db, &session_id).await?;
    cps.undo_last_turn(&session_id, guard.root()).await
}

/// Timeline: put every file back the way it was before checkpoint `checkpoint_id`.
#[tauri::command]
#[specta::specta]
pub async fn checkpoint_restore(
    db: State<'_, Db>,
    turns: State<'_, Turns>,
    cps: State<'_, Arc<Checkpoints>>,
    session_id: String,
    checkpoint_id: String,
) -> Result<RestoreReport, String> {
    ensure_idle(&turns, &session_id)?;
    let guard = project_root(&db, &session_id).await?;
    cps.restore(&session_id, &checkpoint_id, guard.root()).await
}

#[tauri::command]
#[specta::specta]
pub async fn changes_list(
    db: State<'_, Db>,
    cps: State<'_, Arc<Checkpoints>>,
    session_id: String,
) -> Result<Vec<FileChange>, String> {
    let guard = project_root(&db, &session_id).await?;
    cps.changes(&session_id, guard.root()).await
}

/// Changes tab: put one file back the way it was before the agent first changed it.
#[tauri::command]
#[specta::specta]
pub async fn change_revert(
    db: State<'_, Db>,
    turns: State<'_, Turns>,
    cps: State<'_, Arc<Checkpoints>>,
    session_id: String,
    path: String,
) -> Result<(), String> {
    ensure_idle(&turns, &session_id)?;
    let guard = project_root(&db, &session_id).await?;
    cps.revert_file(&session_id, guard.root(), &path).await
}

#[tauri::command]
#[specta::specta]
pub async fn session_todos(db: State<'_, Db>, session_id: String) -> Result<Vec<Todo>, String> {
    db.todos(&session_id).await.map_err(ui_err)
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ShellInfo {
    pub id: String,
    pub command: String,
    /// Unix milliseconds.
    #[specta(type = f64)]
    pub started_at: i64,
    pub running: bool,
    /// None while running or when killed.
    pub exit_code: Option<i32>,
    pub killed: bool,
}

/// The agent's commands in this chat, oldest first. Finished foreground commands are not kept.
#[tauri::command]
#[specta::specta]
pub fn shells_list(agent: State<'_, AgentState>, session_id: String) -> Vec<ShellInfo> {
    use crate::pty::Status;
    let now = now_ms();
    agent
        .shells(&session_id)
        .list()
        .into_iter()
        .map(|s| {
            let status = s.status();
            ShellInfo {
                id: s.id.clone(),
                command: crate::security::redact(&s.command).into_owned(),
                started_at: now - s.started.elapsed().as_millis() as i64,
                running: status == Status::Running,
                exit_code: match status {
                    Status::Exited(c) => Some(c),
                    _ => None,
                },
                killed: status == Status::Killed,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ShellChunk {
    /// Raw terminal output (escapes included), redacted.
    pub text: String,
    /// Offset to pass next time.
    pub next: u32,
    /// Older output was dropped to stay under the size cap.
    pub gap: bool,
}

/// Terminal tab: output of one of the agent's commands from offset `from`.
#[tauri::command]
#[specta::specta]
pub fn shell_read(
    agent: State<'_, AgentState>,
    session_id: String,
    shell_id: String,
    from: u32,
) -> Result<ShellChunk, String> {
    let s = agent
        .shells(&session_id)
        .get(&shell_id)
        .ok_or("That command is no longer available.")?;
    let (text, next, gap) = s.raw_since(from as usize);
    Ok(ShellChunk {
        text: crate::security::redact(&text).into_owned(),
        next: u32::try_from(next).unwrap_or(u32::MAX),
        gap,
    })
}

/// Terminal tab: stop one of the agent's commands (and everything it started).
#[tauri::command]
#[specta::specta]
pub fn shell_stop(agent: State<'_, AgentState>, session_id: String, shell_id: String) -> Result<(), String> {
    let s = agent
        .shells(&session_id)
        .get(&shell_id)
        .ok_or("That command is no longer available.")?;
    s.kill();
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    /// Relative to the project, `/` separators.
    pub path: String,
    pub dir: bool,
}

/// Resolve a project-relative path and refuse anything outside the project.
fn inside(guard: &Guard, rel: &str) -> Result<PathBuf, String> {
    let check = guard.check_path(std::path::Path::new(if rel.is_empty() { "." } else { rel }))?;
    if !check.inside {
        return Err(format!("{rel} is outside the project folder."));
    }
    Ok(check.path)
}

/// Files tab: one folder's entries (folders first), skipping what `.gitignore` excludes.
#[tauri::command]
#[specta::specta]
pub async fn project_files(db: State<'_, Db>, session_id: String, dir: String) -> Result<Vec<FileEntry>, String> {
    let guard = project_root(&db, &session_id).await?;
    let base = inside(&guard, &dir)?;
    let mut out = Vec::new();
    for e in crate::tools::search::walker_depth(&base, 1).flatten() {
        if e.depth() == 0 {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let path = crate::tools::checkpoint::path_key(guard.root(), e.path());
        out.push(FileEntry {
            name,
            path,
            dir: e.file_type().is_some_and(|t| t.is_dir()),
        });
        if out.len() >= MAX_DIR_ENTRIES {
            break;
        }
    }
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileText {
    pub path: String,
    /// None for binary, non-UTF-8 or oversized files.
    pub text: Option<String>,
    pub size: u32,
    /// Why there is no text, when there is none.
    pub note: Option<String>,
}

/// Editor: open a project file.
#[tauri::command]
#[specta::specta]
pub async fn project_file_read(db: State<'_, Db>, session_id: String, path: String) -> Result<FileText, String> {
    let guard = project_root(&db, &session_id).await?;
    let full = inside(&guard, &path)?;
    let meta = std::fs::metadata(&full).map_err(|e| format!("Could not open {path}: {e}"))?;
    let size = u32::try_from(meta.len()).unwrap_or(u32::MAX);
    let note = |n: &str| FileText {
        path: path.clone(),
        text: None,
        size,
        note: Some(n.to_string()),
    };
    if meta.is_dir() {
        return Ok(note("This is a folder."));
    }
    if meta.len() > MAX_EDITOR_BYTES {
        return Ok(note("This file is too large for the editor (over 2 MB)."));
    }
    let bytes = std::fs::read(&full).map_err(|e| format!("Could not open {path}: {e}"))?;
    if bytes.contains(&0) {
        return Ok(note("This is a binary file."));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(FileText {
            path,
            text: Some(text),
            size,
            note: None,
        }),
        Err(_) => Ok(note("This file is not UTF-8 text.")),
    }
}

/// Editor: save a project file (the user's own edit; not checkpointed).
#[tauri::command]
#[specta::specta]
pub async fn project_file_write(
    db: State<'_, Db>,
    session_id: String,
    path: String,
    text: String,
) -> Result<(), String> {
    let guard = project_root(&db, &session_id).await?;
    let full = inside(&guard, &path)?;
    if full.is_dir() {
        return Err(format!("{path} is a folder."));
    }
    std::fs::write(&full, text).map_err(|e| format!("Could not save {path}: {e}"))
}

/// Open the workspace panel of a chat in its own window.
#[tauri::command]
#[specta::specta]
pub fn panel_pop_out<R: Runtime>(app: AppHandle<R>, session_id: String) -> Result<(), String> {
    let short: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    let label = format!("panel-{short}");
    if let Some(w) = app.get_webview_window(&label) {
        return w.set_focus().map_err(ui_err);
    }
    let url = format!("index.html?panel={}", urlencode(&session_id));
    tauri::WebviewWindowBuilder::new(&app, label, tauri::WebviewUrl::App(url.into()))
        .title("LampCode workspace")
        .inner_size(720.0, 760.0)
        .min_inner_size(420.0, 360.0)
        .build()
        .map(|_| ())
        .map_err(ui_err)
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencode_keeps_ids_and_escapes_the_rest() {
        assert_eq!(urlencode("a1-b_c.d~"), "a1-b_c.d~");
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
    }
}
