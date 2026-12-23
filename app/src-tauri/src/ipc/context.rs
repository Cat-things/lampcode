//! Commands around a message (spec 3.5, 3.7): attachments, steering, compaction, the context
//! meter, memory notes, custom slash commands and exporting a chat.

use super::{AgentState, Turns, begin_turn, build_route, ui_err};
use crate::agent::commands::{self, CustomCommand};
use crate::agent::compact::{self, View};
use crate::agent::{ContextInfo, SessionEvent, instructions};
use crate::media::{MediaOutput, MediaStore, kind_of, sniff};
use crate::providers::Role;
use crate::providers::adapters::agent_cli;
use crate::providers::hub::Hub;
use crate::security::guard::{Guard, simplify};
use crate::security::keys::KeyStore;
use crate::security::redact;
use crate::storage::sessions::{Attachment, StoredMessage};
use crate::storage::{Db, ModelRef};
use serde::Serialize;
use specta::Type;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::ipc::Channel;
use tauri::{AppHandle, Runtime, State};

/// Providers refuse bigger ones (the limits are on the base64 text, a third larger).
const MAX_IMAGE_BYTES: usize = 3_750_000;
const MAX_TEXT_BYTES: usize = 200_000;
const MAX_DRAFTS: usize = 20;

enum Draft {
    Image {
        name: String,
        bytes: Vec<u8>,
        mime: &'static str,
    },
    Text {
        name: String,
        text: String,
        truncated: bool,
    },
}

/// Files the user added to a message that isn't sent yet. The backend reads them, so the
/// frontend sends ids and can't name a file the user never picked.
#[derive(Default)]
pub struct Drafts {
    items: Mutex<HashMap<String, Draft>>,
    /// Paths the window system reported as dropped on the app.
    dropped: Mutex<Vec<PathBuf>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DraftInfo {
    pub id: String,
    pub name: String,
    pub image: bool,
    /// Only the start of the file will be sent.
    pub truncated: bool,
}

/// What was added, and why the rest was not.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AttachResult {
    pub added: Vec<DraftInfo>,
    pub problems: Vec<String>,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into())
}

fn image_draft(name: String, bytes: Vec<u8>) -> Result<Draft, String> {
    let mime = sniff(&bytes)
        .filter(|m| kind_of(m) == crate::media::MediaKind::Image)
        .ok_or_else(|| format!("{name} is not a PNG, JPEG, WebP or GIF image."))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{name} is over {:.1} MB. Make it smaller and add it again.",
            MAX_IMAGE_BYTES as f64 / 1e6
        ));
    }
    Ok(Draft::Image { name, bytes, mime })
}

/// Read a file the user picked or dropped. Files that look like they hold secrets are refused:
/// those go through the agent's per-file approval instead.
fn file_draft(guard: &Guard, path: &Path) -> Result<Draft, String> {
    let check = guard.check_path(path)?;
    let name = file_name(path);
    if let Some(p) = check.secret {
        return Err(format!(
            "{name} looks like it holds secrets (it matches `{p}`), so it can't be attached. \
In a project chat the agent can ask you to approve reading it."
        ));
    }
    let meta = std::fs::metadata(&check.path).map_err(|e| format!("{name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file. Open folders as a project instead."));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&check.path)
        .and_then(|f| f.take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{name}: {e}"))?;
    if sniff(&bytes).is_some() {
        return image_draft(name, bytes);
    }
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err(format!("{name} is not text or an image, so models can't read it."));
    }
    let truncated = bytes.len() > MAX_TEXT_BYTES;
    bytes.truncate(MAX_TEXT_BYTES);
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_end_matches('\u{fffd}');
    if text.trim().is_empty() {
        return Err(format!("{name} is empty."));
    }
    Ok(Draft::Text {
        name,
        text: redact(text).into_owned(),
        truncated,
    })
}

impl Drafts {
    pub fn on_dropped(&self, paths: &[PathBuf]) {
        *self.dropped.lock().unwrap() = paths.to_vec();
    }

    fn add(&self, d: Draft) -> Result<DraftInfo, String> {
        let mut items = self.items.lock().unwrap();
        if items.len() >= MAX_DRAFTS {
            return Err(format!("A message can have {MAX_DRAFTS} attachments at most."));
        }
        let info = match &d {
            Draft::Image { name, .. } => (name.clone(), true, false),
            Draft::Text { name, truncated, .. } => (name.clone(), false, *truncated),
        };
        let id = uuid::Uuid::new_v4().to_string();
        items.insert(id.clone(), d);
        Ok(DraftInfo {
            id,
            name: info.0,
            image: info.1,
            truncated: info.2,
        })
    }

    fn add_files(&self, guard: &Guard, paths: &[PathBuf]) -> AttachResult {
        let mut r = AttachResult::default();
        for p in paths {
            match file_draft(guard, p).and_then(|d| self.add(d)) {
                Ok(i) => r.added.push(i),
                Err(e) => r.problems.push(e),
            }
        }
        r
    }

    /// Any of these is an image. An unknown id is an error: the message must not go out without
    /// what the user attached.
    pub(super) fn check(&self, ids: &[String]) -> Result<bool, String> {
        let items = self.items.lock().unwrap();
        let mut image = false;
        for id in ids {
            match items.get(id) {
                Some(d) => image |= matches!(d, Draft::Image { .. }),
                None => return Err("An attachment is no longer available. Remove it and add it again.".into()),
            }
        }
        Ok(image)
    }

    /// Drafts of what an earlier message had attached, to send it again. An image that is gone is
    /// left out.
    pub(super) fn again(
        &self,
        old: &[Attachment],
        session_id: &str,
        media: &MediaStore,
    ) -> Result<Vec<DraftInfo>, String> {
        old.iter()
            .filter_map(|a| match a {
                Attachment::Text { name, text, truncated } => Some(Draft::Text {
                    name: name.clone(),
                    text: text.clone(),
                    truncated: *truncated,
                }),
                Attachment::Image { name, file } => {
                    media.read(session_id, file).ok().map(|(bytes, mime)| Draft::Image {
                        name: name.clone(),
                        bytes,
                        mime,
                    })
                }
            })
            .map(|d| self.add(d))
            .collect()
    }

    /// Turn drafts into stored attachments of `session_id`.
    pub(super) fn take(&self, ids: &[String], session_id: &str, media: &MediaStore) -> Result<Vec<Attachment>, String> {
        let mut items = self.items.lock().unwrap();
        let mut out = Vec::new();
        for id in ids {
            out.push(match items.remove(id) {
                Some(Draft::Text { name, text, truncated }) => Attachment::Text { name, text, truncated },
                Some(Draft::Image { name, bytes, mime }) => Attachment::Image {
                    file: media.save(session_id, &MediaOutput { bytes, mime })?,
                    name,
                },
                None => continue,
            });
        }
        Ok(out)
    }
}

/// The guard for attachments: the project's when there is one. The folder only matters for how
/// paths are shown; the deny list applies everywhere.
async fn attach_guard(db: &Db, near: &Path) -> Result<Guard, String> {
    let extra = db.settings().await.map_err(ui_err)?.deny_patterns;
    let dir = near.ancestors().skip(1).find(|d| d.is_dir()).unwrap_or(Path::new("/"));
    Guard::new(dir, &extra)
}

#[tauri::command]
#[specta::specta]
pub async fn attach_pick<R: Runtime>(
    app: AppHandle<R>,
    db: State<'_, Db>,
    drafts: State<'_, Drafts>,
) -> Result<AttachResult, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().set_title("Attach files").pick_files(move |f| {
        let _ = tx.send(f);
    });
    let files = rx.await.map_err(ui_err)?.unwrap_or_default();
    let paths: Vec<PathBuf> = files.into_iter().filter_map(|f| f.into_path().ok()).collect();
    let Some(first) = paths.first() else {
        return Ok(AttachResult::default());
    };
    let guard = attach_guard(&db, first).await?;
    Ok(drafts.add_files(&guard, &paths))
}

/// Attach the files that were just dropped on the window.
#[tauri::command]
#[specta::specta]
pub async fn attach_dropped(db: State<'_, Db>, drafts: State<'_, Drafts>) -> Result<AttachResult, String> {
    let paths = std::mem::take(&mut *drafts.dropped.lock().unwrap());
    let Some(first) = paths.first() else {
        return Ok(AttachResult::default());
    };
    let guard = attach_guard(&db, first).await?;
    Ok(drafts.add_files(&guard, &paths))
}

/// Attach an image pasted from the clipboard.
#[tauri::command]
#[specta::specta]
pub fn attach_image(drafts: State<'_, Drafts>, bytes: Vec<u8>) -> Result<DraftInfo, String> {
    drafts.add(image_draft("Pasted image".into(), bytes)?)
}

#[tauri::command]
#[specta::specta]
pub fn attach_remove(drafts: State<'_, Drafts>, id: String) {
    drafts.items.lock().unwrap().remove(&id);
}

/// Hand the agent a message while it works. False when no agent turn is running, so the caller
/// keeps the message.
#[tauri::command]
#[specta::specta]
pub fn chat_steer(agent: State<'_, AgentState>, session_id: String, text: String) -> bool {
    !text.trim().is_empty() && agent.steer(&session_id, text)
}

/// `/compact`. False when there is nothing worth summarising.
#[tauri::command]
#[specta::specta]
pub async fn chat_compact(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    turns: State<'_, Turns>,
    session_id: String,
    model: ModelRef,
    on_event: Channel<SessionEvent>,
) -> Result<bool, String> {
    if model.provider_id.starts_with(agent_cli::PROVIDER_PREFIX) {
        return Err("Agent CLIs manage their own context. Pick a model from a provider to use /compact.".into());
    }
    let route = build_route(&hub, &keys, &db.settings().await.map_err(ui_err)?, &model)?;
    let (_turn, cancel) = begin_turn(&turns, &db, &session_id, &model).await?;
    let emit = |ev: SessionEvent| {
        let _ = on_event.send(ev);
    };
    let done = compact::compact(&db, &session_id, &route, &cancel, &emit).await?;
    emit(SessionEvent::Context {
        info: View::load(&db, &session_id).await?.info(0, route.limit()),
    });
    Ok(done)
}

/// The context meter for a chat that isn't running.
#[tauri::command]
#[specta::specta]
pub async fn context_info(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    session_id: String,
    model: ModelRef,
) -> Result<ContextInfo, String> {
    let settings = db.settings().await.map_err(ui_err)?;
    // An unusable model has no window to show; the use is still worth showing.
    let limit = build_route(&hub, &keys, &settings, &model).ok().and_then(|r| r.limit());
    Ok(View::load(&db, &session_id).await?.info(0, limit))
}

async fn project_guard(db: &Db, project_id: &str) -> Result<Guard, String> {
    let project = db
        .projects()
        .await
        .map_err(ui_err)?
        .into_iter()
        .find(|p| p.id == project_id)
        .ok_or("The project is gone.")?;
    Guard::new(Path::new(&project.path), &[])
}

/// `/remember`: add a note to the project's memory, or the global one without a project. Returns
/// the file it went to.
#[tauri::command]
#[specta::specta]
pub async fn memory_add(db: State<'_, Db>, project_id: Option<String>, note: String) -> Result<String, String> {
    let path = match project_id {
        Some(id) => instructions::remember_project(&project_guard(&db, &id).await?, &note)?,
        None => {
            let dir = instructions::global_dir().ok_or("Your home folder could not be found.")?;
            instructions::remember_global(&dir, &note)?
        }
    };
    Ok(simplify(&path).display().to_string())
}

#[tauri::command]
#[specta::specta]
pub async fn custom_commands(db: State<'_, Db>, project_id: Option<String>) -> Result<Vec<CustomCommand>, String> {
    let guard = match project_id {
        Some(id) => project_guard(&db, &id).await.ok(),
        None => None,
    };
    Ok(commands::load(guard.as_ref(), instructions::global_dir().as_deref()))
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub read_only: bool,
}

/// `/tools`: what the agent can use in a project chat.
#[tauri::command]
#[specta::specta]
pub fn tools_list() -> Vec<ToolInfo> {
    crate::tools::builtin()
        .iter()
        .map(|t| {
            let s = t.spec();
            ToolInfo {
                name: s.name,
                description: s.description,
                read_only: t.read_only(),
            }
        })
        .collect()
}

/// A fence longer than any run of backticks in the text.
fn fenced(lang: &str, text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let f = "`".repeat(longest.max(2) + 1);
    format!("{f}{lang}\n{}\n{f}\n\n", text.trim_end())
}

fn markdown(title: &str, messages: &[StoredMessage]) -> String {
    let title = if title.is_empty() { "Untitled chat" } else { title };
    let mut s = format!("# {title}\n\n");
    for m in messages {
        match m.role {
            Role::User => {
                s.push_str(&format!("## You\n\n{}\n\n", m.content));
                for a in &m.attachments {
                    s.push_str(&format!("*Attached: {}*\n\n", a.name()));
                }
            }
            Role::Assistant => {
                let model = m.model.as_ref().map_or("Assistant", |r| r.model_id.as_str());
                if !m.content.is_empty() {
                    s.push_str(&format!("## {model}\n\n{}\n\n", m.content));
                }
                for c in &m.tool_calls {
                    s.push_str(&format!("**{}**\n\n{}", c.name, fenced("json", &c.arguments)));
                }
                if let Some(e) = &m.error {
                    s.push_str(&format!("*{e}*\n\n"));
                }
            }
            Role::Tool => s.push_str(&fenced("", &m.content)),
        }
    }
    redact(&s).into_owned()
}

/// `/export`: save the chat as Markdown where the user chooses. `None` when they cancel.
#[tauri::command]
#[specta::specta]
pub async fn session_export<R: Runtime>(
    app: AppHandle<R>,
    db: State<'_, Db>,
    session_id: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let session = db
        .session(&session_id)
        .await
        .map_err(ui_err)?
        .ok_or("The chat is gone.")?;
    let text = markdown(&session.title, &db.messages(&session_id).await.map_err(ui_err)?);
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export this chat")
        .set_file_name("chat.md")
        .add_filter("Markdown", &["md"])
        .save_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(file) = rx.await.map_err(ui_err)? else {
        return Ok(None);
    };
    let path = file.into_path().map_err(ui_err)?;
    std::fs::write(&path, text).map_err(|e| ui_err(format!("Could not write the file: {e}")))?;
    Ok(Some(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nxx";

    #[test]
    fn picked_files_are_read_by_kind_and_secrets_refused() {
        let dir = tempfile::tempdir().unwrap();
        let p = |n: &str| dir.path().join(n);
        std::fs::write(p("a.png"), PNG).unwrap();
        std::fs::write(p("notes.txt"), "hello").unwrap();
        std::fs::write(p(".env"), "A=1").unwrap();
        std::fs::write(p("blob.bin"), b"\0\x01\x02").unwrap();
        std::fs::write(p("big.log"), "x".repeat(MAX_TEXT_BYTES + 5)).unwrap();
        let guard = Guard::new(dir.path(), &[]).unwrap();
        let drafts = Drafts::default();
        let all = ["a.png", "notes.txt", ".env", "blob.bin", "big.log", "gone"].map(p);
        let r = drafts.add_files(&guard, &all);
        let got: Vec<_> = r
            .added
            .iter()
            .map(|d| (d.name.as_str(), d.image, d.truncated))
            .collect();
        assert_eq!(
            got,
            [
                ("a.png", true, false),
                ("notes.txt", false, false),
                ("big.log", false, true)
            ]
        );
        assert_eq!(r.problems.len(), 3);
        assert!(r.problems[0].contains("secrets"), "{:?}", r.problems);

        let ids: Vec<String> = r.added.iter().map(|d| d.id.clone()).collect();
        assert_eq!(drafts.check(&ids[1..2]), Ok(false));
        assert_eq!(drafts.check(&ids), Ok(true));
        let media = MediaStore::new(dir.path().join("media"));
        let session = "5f0c6d2e-1111-4222-8333-944455556666";
        let sent = drafts.take(&ids, session, &media).unwrap();
        let Attachment::Image { file, .. } = &sent[0] else {
            panic!()
        };
        assert_eq!(media.read(session, file).unwrap().0, PNG);
        assert!(drafts.check(&ids).is_err(), "drafts are used once");
    }

    #[test]
    fn pasted_bytes_must_be_an_image() {
        assert!(image_draft("x".into(), b"<svg/>".to_vec()).is_err());
        let mut big = PNG.to_vec();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(image_draft("x".into(), big).is_err());
    }

    #[test]
    fn exported_code_fences_hold_code_with_fences() {
        let m = [StoredMessage::new(Role::Tool, "```js\n1\n```")];
        assert!(markdown("", &m).contains("````\n```js\n1\n```\n````"));
    }
}
