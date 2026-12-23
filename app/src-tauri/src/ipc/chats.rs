//! Commands for managing chats: pinning, temporary chats, branching, clearing out old ones, the
//! file list behind `@` in the composer, and the usage report.

use super::{AgentState, Drafts, Turns, ui_err};
use crate::media::MediaStore;
use crate::providers::Role;
use crate::storage::Db;
use crate::storage::chats::Cut;
use crate::storage::sessions::{Attachment, SessionSummary};
use crate::storage::spend::UsageReport;
use crate::tools::checkpoint::{Checkpoints, path_key};
use serde::Serialize;
use specta::Type;
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State, UserAttentionType};

/// Paths offered for `@`. Enough for large projects, and still quick to list.
const MAX_PATHS: usize = 20_000;

#[tauri::command]
#[specta::specta]
pub async fn session_pin(db: State<'_, Db>, session_id: String, pinned: bool) -> Result<(), String> {
    db.set_pinned(&session_id, pinned).await.map_err(ui_err)
}

/// Turn a temporary chat into an ordinary one.
#[tauri::command]
#[specta::specta]
pub async fn session_keep(db: State<'_, Db>, session_id: String) -> Result<(), String> {
    db.keep_session(&session_id).await.map_err(ui_err)
}

/// A new chat made from the start of another one.
#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    /// `None` when nothing came before the message: a new chat is the same thing.
    pub session: Option<SessionSummary>,
    /// The message the branch stops in front of, to edit or send again.
    pub text: String,
    pub attachments: Vec<super::context::DraftInfo>,
}

/// Branch a chat after a message, or `before` it. The original is not changed.
#[tauri::command]
#[specta::specta]
pub async fn session_branch(
    db: State<'_, Db>,
    turns: State<'_, Turns>,
    media: State<'_, Arc<MediaStore>>,
    drafts: State<'_, Drafts>,
    session_id: String,
    message_id: String,
    before: bool,
) -> Result<Branch, String> {
    super::workspace::ensure_idle(&turns, &session_id)?;
    let source = db
        .session(&session_id)
        .await
        .map_err(ui_err)?
        .ok_or("The chat is gone.")?;
    if source.temporary {
        return Err("Keep this temporary chat first, then branch it.".into());
    }
    let cut = if before { Cut::Before } else { Cut::After };
    let session = db.branch_session(&source, &message_id, cut).await.map_err(ui_err)?;
    if let Some(b) = &session {
        for m in db.messages(&b.id).await.map_err(ui_err)? {
            let attached = m.attachments.iter().filter_map(|a| match a {
                Attachment::Image { file, .. } => Some(file),
                Attachment::Text { .. } => None,
            });
            let made = m.tool.iter().flat_map(|t| t.media.iter().map(|i| &i.file));
            for file in attached.chain(made) {
                media.copy(&session_id, &b.id, file)?;
            }
        }
    }
    let mut out = Branch {
        session,
        text: String::new(),
        attachments: vec![],
    };
    if before {
        let messages = db.messages(&session_id).await.map_err(ui_err)?;
        if let Some(m) = messages.iter().find(|m| m.id == message_id && m.role == Role::User) {
            out.text = m.content.clone();
            out.attachments = drafts.again(&m.attachments, &session_id, &media)?;
        }
    }
    Ok(out)
}

/// Remove chats and everything kept for them. Chats with a running turn are skipped.
async fn purge(app: &AppHandle, ids: Vec<String>) -> Result<u32, String> {
    let db = app.state::<Db>();
    let mut n = 0;
    for id in ids {
        if app.state::<Turns>().0.lock().unwrap().contains_key(&id) {
            continue;
        }
        app.state::<AgentState>().kill_session(&id);
        db.delete_session(&id).await.map_err(ui_err)?;
        let _ = app.state::<Arc<MediaStore>>().delete_session(&id);
        n += 1;
    }
    if n > 0 {
        let _ = app.state::<Arc<Checkpoints>>().collect_garbage().await;
    }
    Ok(n)
}

/// How many chats "delete after `days` days" would remove right now.
#[tauri::command]
#[specta::specta]
pub async fn sessions_expired(db: State<'_, Db>, days: u32) -> Result<u32, String> {
    Ok(db.expired_sessions(days).await.map_err(ui_err)?.len() as u32)
}

/// Delete the chats the user's setting says are too old. Does nothing when it is off.
#[tauri::command]
#[specta::specta]
pub async fn sessions_purge(app: AppHandle) -> Result<u32, String> {
    let db = app.state::<Db>();
    let Some(days) = db.settings().await.map_err(ui_err)?.delete_chats_after_days else {
        return Ok(0);
    };
    let ids = db.expired_sessions(days).await.map_err(ui_err)?;
    purge(&app, ids).await
}

/// Wipe temporary chats, with their generated files and undo copies.
pub async fn wipe_temporary(db: &Db, media: &MediaStore, cps: &Checkpoints) -> Result<(), String> {
    if db.delete_temporary_sessions().await.map_err(ui_err)? > 0 {
        let live = db.sessions().await.map_err(ui_err)?.into_iter().map(|s| s.id).collect();
        media.retain(&live)?;
        cps.collect_garbage().await?;
    }
    Ok(())
}

/// Files and folders of a project for `@` in the composer, `/` separators, folders with a
/// trailing one. What `.gitignore` excludes is left out.
fn list_paths(root: &Path) -> Vec<String> {
    crate::tools::search::walker(root, false)
        .flatten()
        .filter(|e| e.depth() > 0)
        .take(MAX_PATHS)
        .map(|e| {
            let dir = e.file_type().is_some_and(|t| t.is_dir());
            format!("{}{}", path_key(root, e.path()), if dir { "/" } else { "" })
        })
        .collect()
}

#[tauri::command]
#[specta::specta]
pub async fn project_paths(db: State<'_, Db>, project_id: String) -> Result<Vec<String>, String> {
    let project = db
        .projects()
        .await
        .map_err(ui_err)?
        .into_iter()
        .find(|p| p.id == project_id)
        .ok_or("The project is gone.")?;
    tauri::async_runtime::spawn_blocking(move || list_paths(Path::new(&project.path)))
        .await
        .map_err(ui_err)
}

/// Tokens and cost per day and model, counted on this computer.
#[tauri::command]
#[specta::specta]
pub async fn usage_report(db: State<'_, Db>, days: u32) -> Result<UsageReport, String> {
    db.usage(days).await.map_err(ui_err)
}

/// Flash the taskbar entry, unless the user is already looking at one of the app's windows.
pub(super) fn call_for_attention(app: &AppHandle) {
    let windows = app.webview_windows();
    if windows.values().any(|w| w.is_focused().unwrap_or(false)) {
        return;
    }
    if let Some(w) = windows.get("main") {
        let _ = w.request_user_attention(Some(UserAttentionType::Informational));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_gitignore_and_mark_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/ui")).unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules")).unwrap();
        for f in ["src/ui/app.tsx", "node_modules/x.js", "readme.md"] {
            std::fs::write(dir.path().join(f), "x").unwrap();
        }
        std::fs::write(dir.path().join(".gitignore"), "node_modules\n").unwrap();
        assert_eq!(
            list_paths(dir.path()),
            [".gitignore", "readme.md", "src/", "src/ui/", "src/ui/app.tsx"]
        );
    }

    #[tokio::test]
    async fn wiping_temporary_chats_removes_their_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open_in_memory().await.unwrap();
        let media = MediaStore::new(dir.path().join("media"));
        let cps = Checkpoints::new(db.clone(), dir.path().join("cps"));
        let kept = db.create_session(None, None).await.unwrap().id;
        let gone = db.create_session(None, None).await.unwrap().id;
        db.make_temporary(&gone).await.unwrap();
        let png = crate::media::MediaOutput {
            bytes: b"\x89PNG\r\n\x1a\nxx".to_vec(),
            mime: "image/png",
        };
        let a = media.save(&kept, &png).unwrap();
        media.copy(&kept, &gone, &a).unwrap();
        // A file that is already gone doesn't stop a branch.
        media
            .copy(&kept, &gone, "5f0c6d2e-1111-4222-8333-944455556666.png")
            .unwrap();
        assert!(media.read(&gone, &a).is_ok());
        wipe_temporary(&db, &media, &cps).await.unwrap();
        assert!(media.read(&gone, &a).is_err() && media.read(&kept, &a).is_ok());
    }
}
