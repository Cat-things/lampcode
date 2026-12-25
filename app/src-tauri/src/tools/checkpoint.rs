//! Checkpoints and `/undo` (spec 3.4).
//!
//! Before the agent changes a file, its current contents go into a content-addressed store in
//! the app's data folder (never the project's own `.git`), so this works for any folder, with or
//! without git installed. Each agent turn that changes files gets one checkpoint, created at its
//! first change; the first snapshot of a file in a turn wins, so a checkpoint always holds the
//! state from before the turn. Undo walks checkpoints newest first and writes each file back
//! (or deletes it, when the turn created it).
//!
//! Only changes made through the file tools are covered. Files a shell command changes are not
//! tracked: knowing them would mean snapshotting the whole project before every command.

use crate::storage::sessions::now_ms;
use crate::storage::{Db, StorageError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use sqlx::Row;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One checkpoint, for the timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointInfo {
    pub id: String,
    pub turn_id: String,
    /// The first line of the message that started the turn.
    pub label: String,
    #[specta(type = f64)]
    pub created_at: i64,
    pub undone: bool,
    pub files: Vec<String>,
}

/// What a restore did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreReport {
    /// Files written back or removed.
    pub restored: Vec<String>,
    /// Files that had been changed after the agent wrote them (by hand or by a command), since its
    /// last turn or between two of the turns being reverted.
    /// They were restored too; the list is there so the user knows what was overwritten.
    pub changed_since: Vec<String>,
    /// Checkpoints that are now undone.
    pub checkpoints: u32,
}

/// One file the session's agent changed, with its contents before the session's first change
/// and now. Text is None for a missing or binary file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub existed_before: bool,
    pub exists_now: bool,
    pub binary: bool,
}

struct FileRow {
    path: String,
    before: Option<String>,
    after: Option<String>,
}

struct CpRow {
    id: String,
    turn_id: String,
    label: String,
    created_at: i64,
    undone: bool,
    files: Vec<FileRow>,
}

/// The checkpoint store: blobs on disk, the index in SQLite.
pub struct Checkpoints {
    db: Db,
    objects: PathBuf,
}

fn store_err(e: StorageError) -> String {
    crate::security::redact(&e.to_string()).into_owned()
}

fn sql_err(e: sqlx::Error) -> String {
    store_err(crate::storage::db::db_err(e))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The key a file is stored under: relative to the project with `/` separators, or the full
/// path for a file outside it.
pub fn path_key(root: &Path, path: &Path) -> String {
    // Case-insensitive on Windows, like the guard that produced `path`.
    if crate::security::guard::starts_with(path, root) {
        path.components()
            .skip(root.components().count())
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    } else {
        path.display().to_string()
    }
}

/// The file a key names.
pub fn key_path(root: &Path, key: &str) -> PathBuf {
    let p = Path::new(key);
    if p.is_absolute() { p.to_path_buf() } else { root.join(p) }
}

/// Bytes of a file, or None when it does not exist.
fn read_opt(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

fn hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn text_of(bytes: &[u8]) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes.to_vec()).ok()
}

impl Checkpoints {
    pub fn new(db: Db, objects: PathBuf) -> Self {
        Self { db, objects }
    }

    fn blob_path(&self, id: &str) -> PathBuf {
        self.objects.join(&id[..2]).join(&id[2..])
    }

    /// Store `bytes` and return their id. Writing is atomic: a crash leaves no partial blob.
    fn put(&self, bytes: &[u8]) -> Result<String, String> {
        let id = hash(bytes);
        let path = self.blob_path(&id);
        if path.exists() {
            return Ok(id);
        }
        let dir = path.parent().expect("blob path has a parent");
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create the checkpoint store: {e}"))?;
        let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, bytes).map_err(|e| format!("could not save a checkpoint: {e}"))?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            if !path.exists() {
                return Err(format!("could not save a checkpoint: {e}"));
            }
        }
        Ok(id)
    }

    fn get(&self, id: &str) -> Result<Vec<u8>, String> {
        std::fs::read(self.blob_path(id)).map_err(|e| format!("a checkpoint file is missing ({id}): {e}"))
    }

    /// Record the current state of `paths` before the turn `turn_id` changes them. Creates the
    /// turn's checkpoint on its first change. A file already recorded for this turn is skipped,
    /// so the checkpoint keeps the state from before the turn. Returns the checkpoint id.
    pub async fn snapshot(
        &self,
        session_id: &str,
        turn_id: &str,
        label: &str,
        root: &Path,
        paths: &[PathBuf],
    ) -> Result<String, String> {
        let pool = self.db.pool();
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM checkpoints WHERE session_id = ? AND turn_id = ? AND undone = 0")
                .bind(session_id)
                .bind(turn_id)
                .fetch_optional(pool)
                .await
                .map_err(sql_err)?;
        let id = match existing {
            Some(id) => id,
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                let label: String = label.lines().next().unwrap_or("").chars().take(80).collect();
                sqlx::query(
                    "INSERT INTO checkpoints (id, session_id, turn_id, label, created_at) VALUES (?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(session_id)
                .bind(turn_id)
                .bind(label)
                .bind(now_ms())
                .execute(pool)
                .await
                .map_err(sql_err)?;
                id
            }
        };
        for path in paths {
            let key = path_key(root, path);
            let known: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM checkpoint_files WHERE checkpoint_id = ? AND path = ?")
                    .bind(&id)
                    .bind(&key)
                    .fetch_optional(pool)
                    .await
                    .map_err(sql_err)?;
            if known.is_some() {
                continue;
            }
            let before = match read_opt(path)? {
                Some(bytes) => Some(self.put(&bytes)?),
                None => None,
            };
            sqlx::query(
                "INSERT INTO checkpoint_files (checkpoint_id, path, before_blob, after_blob) VALUES (?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&key)
            .bind(&before)
            .bind(&before)
            .execute(pool)
            .await
            .map_err(sql_err)?;
        }
        Ok(id)
    }

    /// Record what the agent left in `paths`, so a later restore can tell whether someone
    /// changed them since.
    pub async fn record_after(&self, checkpoint_id: &str, root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        for path in paths {
            let after = read_opt(path)?.map(|b| hash(&b));
            sqlx::query("UPDATE checkpoint_files SET after_blob = ? WHERE checkpoint_id = ? AND path = ?")
                .bind(after)
                .bind(checkpoint_id)
                .bind(path_key(root, path))
                .execute(self.db.pool())
                .await
                .map_err(sql_err)?;
        }
        // A path that did not exist before or after was not changed (a generate call snapshots
        // every name its output could get; a failed write leaves nothing): drop it, and the
        // checkpoint too when nothing is left in it.
        let pool = self.db.pool();
        sqlx::query(
            "DELETE FROM checkpoint_files WHERE checkpoint_id = ? AND before_blob IS NULL AND after_blob IS NULL",
        )
        .bind(checkpoint_id)
        .execute(pool)
        .await
        .map_err(sql_err)?;
        sqlx::query(
            "DELETE FROM checkpoints WHERE id = ? AND NOT EXISTS (SELECT 1 FROM checkpoint_files WHERE checkpoint_id = ?)",
        )
        .bind(checkpoint_id)
        .bind(checkpoint_id)
        .execute(pool)
        .await
        .map_err(sql_err)?;
        Ok(())
    }

    async fn rows(&self, session_id: &str) -> Result<Vec<CpRow>, String> {
        let pool = self.db.pool();
        let cps = sqlx::query(
            "SELECT id, turn_id, label, created_at, undone FROM checkpoints WHERE session_id = ? ORDER BY created_at, rowid",
        )
        .bind(session_id)
        .fetch_all(pool)
        .await
        .map_err(sql_err)?;
        let files = sqlx::query(
            "SELECT f.checkpoint_id, f.path, f.before_blob, f.after_blob FROM checkpoint_files f
             JOIN checkpoints c ON c.id = f.checkpoint_id WHERE c.session_id = ? ORDER BY f.rowid",
        )
        .bind(session_id)
        .fetch_all(pool)
        .await
        .map_err(sql_err)?;
        let mut by_cp: HashMap<String, Vec<FileRow>> = HashMap::new();
        for f in files {
            by_cp.entry(f.get("checkpoint_id")).or_default().push(FileRow {
                path: f.get("path"),
                before: f.get("before_blob"),
                after: f.get("after_blob"),
            });
        }
        Ok(cps
            .into_iter()
            .map(|r| {
                let id: String = r.get("id");
                CpRow {
                    files: by_cp.remove(&id).unwrap_or_default(),
                    id,
                    turn_id: r.get("turn_id"),
                    label: r.get("label"),
                    created_at: r.get("created_at"),
                    undone: r.get::<i64, _>("undone") != 0,
                }
            })
            .collect())
    }

    /// Every checkpoint of a session, oldest first.
    pub async fn list(&self, session_id: &str) -> Result<Vec<CheckpointInfo>, String> {
        Ok(self
            .rows(session_id)
            .await?
            .into_iter()
            .map(|r| CheckpointInfo {
                id: r.id,
                turn_id: r.turn_id,
                label: r.label,
                created_at: r.created_at,
                undone: r.undone,
                files: r.files.into_iter().map(|f| f.path).collect(),
            })
            .collect())
    }

    /// Revert the newest checkpoint that is not undone yet.
    pub async fn undo_last_turn(&self, session_id: &str, root: &Path) -> Result<RestoreReport, String> {
        let rows = self.rows(session_id).await?;
        let Some(last) = rows.iter().rev().find(|r| !r.undone) else {
            return Err("There are no agent changes to undo in this chat.".into());
        };
        let id = last.id.clone();
        self.revert_from(rows, &id, root).await
    }

    /// Put every file back the way it was before checkpoint `checkpoint_id`, reverting it and
    /// every later checkpoint.
    pub async fn restore(&self, session_id: &str, checkpoint_id: &str, root: &Path) -> Result<RestoreReport, String> {
        let rows = self.rows(session_id).await?;
        if !rows.iter().any(|r| r.id == checkpoint_id && !r.undone) {
            return Err("That checkpoint was already undone or does not exist.".into());
        }
        self.revert_from(rows, checkpoint_id, root).await
    }

    async fn revert_from(&self, rows: Vec<CpRow>, from_id: &str, root: &Path) -> Result<RestoreReport, String> {
        let start = rows
            .iter()
            .position(|r| r.id == from_id)
            .expect("checked by the caller");
        let targets: Vec<&CpRow> = rows[start..].iter().filter(|r| !r.undone).collect();
        let mut report = RestoreReport::default();
        // What each file held right after the checkpoint being looked at: what the next later
        // checkpoint found there or, for the newest one, what is on disk now.
        let mut next: HashMap<&str, Option<String>> = HashMap::new();
        let mut changed = BTreeSet::new();
        // Newest first: the oldest checkpoint is applied last, so its "before" is what ends up on
        // disk.
        for cp in targets.iter().rev() {
            for f in &cp.files {
                let path = key_path(root, &f.path);
                let found = match next.remove(f.path.as_str()) {
                    Some(id) => id,
                    None => read_opt(&path)?.map(|b| hash(&b)),
                };
                if found != f.after {
                    changed.insert(f.path.clone());
                }
                next.insert(&f.path, f.before.clone());
                self.write_back(&path, f.before.as_deref())?;
            }
        }
        report.restored = {
            let mut v: Vec<String> = next.into_keys().map(String::from).collect();
            v.sort();
            v
        };
        report.changed_since = changed.into_iter().collect();
        for cp in &targets {
            sqlx::query("UPDATE checkpoints SET undone = 1 WHERE id = ?")
                .bind(&cp.id)
                .execute(self.db.pool())
                .await
                .map_err(sql_err)?;
        }
        report.checkpoints = targets.len() as u32;
        Ok(report)
    }

    /// Make `path` hold blob `before`, or remove it when `before` is None.
    fn write_back(&self, path: &Path, before: Option<&str>) -> Result<(), String> {
        match before {
            Some(id) => {
                let bytes = self.get(id)?;
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("could not restore {}: {e}", path.display()))?;
                }
                std::fs::write(path, bytes).map_err(|e| format!("could not restore {}: {e}", path.display()))
            }
            None => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("could not remove {}: {e}", path.display())),
            },
        }
    }

    /// For each file the agent changed in this session (in checkpoints not undone), its first
    /// recorded state. Oldest checkpoint wins.
    fn originals(rows: &[CpRow]) -> Vec<(String, Option<String>)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for cp in rows.iter().filter(|r| !r.undone) {
            for f in &cp.files {
                if seen.insert(f.path.clone()) {
                    out.push((f.path.clone(), f.before.clone()));
                }
            }
        }
        out
    }

    /// Files whose contents now differ from before the agent first changed them.
    pub async fn changes(&self, session_id: &str, root: &Path) -> Result<Vec<FileChange>, String> {
        let rows = self.rows(session_id).await?;
        let mut out = Vec::new();
        for (key, before_id) in Self::originals(&rows) {
            let now = read_opt(&key_path(root, &key))?;
            let now_id = now.as_deref().map(hash);
            if now_id == before_id {
                continue;
            }
            let before = match &before_id {
                Some(id) => Some(self.get(id)?),
                None => None,
            };
            let binary = before.as_deref().is_some_and(|b| text_of(b).is_none())
                || now.as_deref().is_some_and(|b| text_of(b).is_none());
            out.push(FileChange {
                path: key,
                existed_before: before.is_some(),
                exists_now: now.is_some(),
                before: if binary {
                    None
                } else {
                    before.as_deref().and_then(text_of)
                },
                after: if binary { None } else { now.as_deref().and_then(text_of) },
                binary,
            });
        }
        Ok(out)
    }

    /// Put one file back the way it was before the agent first changed it in this session.
    pub async fn revert_file(&self, session_id: &str, root: &Path, key: &str) -> Result<(), String> {
        let rows = self.rows(session_id).await?;
        let Some((_, before)) = Self::originals(&rows).into_iter().find(|(k, _)| k == key) else {
            return Err(format!("The agent did not change {key} in this chat."));
        };
        self.write_back(&key_path(root, key), before.as_deref())
    }

    /// Delete blobs no checkpoint refers to (after sessions were deleted).
    pub async fn collect_garbage(&self) -> Result<usize, String> {
        let live: HashSet<String> = sqlx::query_scalar::<_, Option<String>>(
            "SELECT before_blob FROM checkpoint_files WHERE before_blob IS NOT NULL",
        )
        .fetch_all(self.db.pool())
        .await
        .map_err(sql_err)?
        .into_iter()
        .flatten()
        .collect();
        let mut removed = 0;
        let Ok(dirs) = std::fs::read_dir(&self.objects) else {
            return Ok(0);
        };
        for dir in dirs.flatten() {
            let prefix = dir.file_name().to_string_lossy().into_owned();
            let Ok(files) = std::fs::read_dir(dir.path()) else {
                continue;
            };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                if !live.contains(&format!("{prefix}{name}")) && std::fs::remove_file(f.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }

    /// Remove the whole store ("Delete everything").
    pub fn destroy(&self) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.objects) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not remove the checkpoint store: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct T {
        cps: Checkpoints,
        db: Db,
        session: String,
        root: tempfile::TempDir,
        _store: tempfile::TempDir,
    }

    async fn setup() -> T {
        let db = Db::open_in_memory().await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let p = db.upsert_project(&root.path().display().to_string()).await.unwrap();
        let session = db.create_session(Some(&p.id), None).await.unwrap().id;
        T {
            cps: Checkpoints::new(db.clone(), store.path().join("objects")),
            db,
            session,
            root,
            _store: store,
        }
    }

    impl T {
        fn p(&self, rel: &str) -> PathBuf {
            self.root.path().join(rel)
        }
        /// What a file tool does: snapshot, change, record.
        async fn agent_writes(&self, turn: &str, rel: &str, content: Option<&str>) {
            let path = self.p(rel);
            let cp = self
                .cps
                .snapshot(
                    &self.session,
                    turn,
                    "do things",
                    self.root.path(),
                    std::slice::from_ref(&path),
                )
                .await
                .unwrap();
            match content {
                Some(c) => {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, c).unwrap()
                }
                None => std::fs::remove_file(&path).unwrap(),
            }
            self.cps
                .record_after(&cp, self.root.path(), std::slice::from_ref(&path))
                .await
                .unwrap();
        }
        fn read(&self, rel: &str) -> Option<String> {
            std::fs::read_to_string(self.p(rel)).ok()
        }
    }

    #[tokio::test]
    async fn undo_restores_modified_and_deletes_created_files() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "one\n").unwrap();
        t.agent_writes("turn1", "a.txt", Some("two\n")).await;
        t.agent_writes("turn1", "a.txt", Some("three\n")).await;
        t.agent_writes("turn1", "src/new.rs", Some("fn main() {}\n")).await;

        let r = t.cps.undo_last_turn(&t.session, t.root.path()).await.unwrap();
        assert_eq!(
            t.read("a.txt").as_deref(),
            Some("one\n"),
            "the state before the turn, not after its first edit"
        );
        assert_eq!(t.read("src/new.rs"), None);
        assert_eq!(r.restored, vec!["a.txt", "src/new.rs"]);
        assert!(r.changed_since.is_empty());
        assert_eq!(r.checkpoints, 1);
        assert!(
            t.cps.undo_last_turn(&t.session, t.root.path()).await.is_err(),
            "nothing left to undo"
        );
    }

    #[tokio::test]
    async fn undo_goes_back_one_turn_at_a_time_and_restore_reverts_everything_after() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "v0").unwrap();
        t.agent_writes("t1", "a.txt", Some("v1")).await;
        t.agent_writes("t2", "a.txt", Some("v2")).await;
        t.agent_writes("t3", "a.txt", Some("v3")).await;

        t.cps.undo_last_turn(&t.session, t.root.path()).await.unwrap();
        assert_eq!(t.read("a.txt").as_deref(), Some("v2"));

        let list = t.cps.list(&t.session).await.unwrap();
        assert_eq!(list.len(), 3);
        assert!(list[2].undone && !list[1].undone);
        let r = t.cps.restore(&t.session, &list[0].id, t.root.path()).await.unwrap();
        assert_eq!(t.read("a.txt").as_deref(), Some("v0"));
        assert_eq!(r.checkpoints, 2);
        assert!(t.cps.list(&t.session).await.unwrap().iter().all(|c| c.undone));
    }

    #[tokio::test]
    async fn restore_reports_files_changed_since_the_agent_wrote_them() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "orig").unwrap();
        t.agent_writes("t1", "a.txt", Some("agent")).await;
        std::fs::write(t.p("a.txt"), "hand edit").unwrap();
        let r = t.cps.undo_last_turn(&t.session, t.root.path()).await.unwrap();
        assert_eq!(r.changed_since, vec!["a.txt"]);
        assert_eq!(t.read("a.txt").as_deref(), Some("orig"));
    }

    #[tokio::test]
    async fn works_in_a_git_repo_without_touching_its_git_folder() {
        let t = setup().await;
        std::fs::create_dir_all(t.p(".git")).unwrap();
        std::fs::write(t.p(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let before: Vec<_> = std::fs::read_dir(t.p(".git"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        std::fs::write(t.p("a.txt"), "x").unwrap();
        t.agent_writes("t1", "a.txt", Some("y")).await;
        t.cps.undo_last_turn(&t.session, t.root.path()).await.unwrap();
        let after: Vec<_> = std::fs::read_dir(t.p(".git"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(before, after);
        assert_eq!(t.read(".git/HEAD").as_deref(), Some("ref: refs/heads/main\n"));
    }

    #[tokio::test]
    async fn changes_lists_files_that_differ_and_revert_file_puts_one_back() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "a0\n").unwrap();
        std::fs::write(t.p("b.txt"), "b0\n").unwrap();
        t.agent_writes("t1", "a.txt", Some("a1\n")).await;
        t.agent_writes("t1", "b.txt", Some("b1\n")).await;
        t.agent_writes("t2", "c.txt", Some("c1\n")).await;
        // An edit put back by hand is no longer a change.
        std::fs::write(t.p("b.txt"), "b0\n").unwrap();

        let ch = t.cps.changes(&t.session, t.root.path()).await.unwrap();
        let paths: Vec<_> = ch.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, vec!["a.txt", "c.txt"]);
        assert_eq!(ch[0].before.as_deref(), Some("a0\n"));
        assert_eq!(ch[0].after.as_deref(), Some("a1\n"));
        assert!(!ch[1].existed_before && ch[1].exists_now);

        t.cps.revert_file(&t.session, t.root.path(), "c.txt").await.unwrap();
        assert_eq!(t.read("c.txt"), None);
        assert_eq!(t.cps.changes(&t.session, t.root.path()).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn garbage_collection_keeps_live_blobs_only() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "keep me").unwrap();
        t.agent_writes("t1", "a.txt", Some("x")).await;
        assert_eq!(t.cps.collect_garbage().await.unwrap(), 0);
        t.db.delete_session(&t.session).await.unwrap();
        assert!(
            t.cps.list(&t.session).await.unwrap().is_empty(),
            "checkpoints go with their session"
        );
        assert_eq!(t.cps.collect_garbage().await.unwrap(), 1);
    }

    #[test]
    fn keys_are_relative_with_forward_slashes() {
        let root = Path::new(if cfg!(windows) { r"C:\p" } else { "/p" });
        assert_eq!(path_key(root, &root.join("src").join("a.rs")), "src/a.rs");
        assert_eq!(key_path(root, "src/a.rs"), root.join("src/a.rs"));
    }

    #[tokio::test]
    async fn restore_reports_a_hand_edit_made_between_two_turns() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "orig").unwrap();
        std::fs::write(t.p("b.txt"), "orig").unwrap();
        t.agent_writes("t1", "a.txt", Some("agent 1")).await;
        t.agent_writes("t1", "b.txt", Some("agent 1")).await;
        std::fs::write(t.p("a.txt"), "hand edit").unwrap();
        t.agent_writes("t2", "a.txt", Some("agent 2")).await;
        t.agent_writes("t2", "b.txt", Some("agent 2")).await;

        let first = t.cps.list(&t.session).await.unwrap()[0].id.clone();
        let r = t.cps.restore(&t.session, &first, t.root.path()).await.unwrap();
        assert_eq!(t.read("a.txt").as_deref(), Some("orig"));
        assert_eq!(r.changed_since, vec!["a.txt"], "only the hand-edited file, once");
    }

    #[tokio::test]
    async fn undoing_only_the_last_turn_keeps_an_earlier_hand_edit_and_does_not_report_it() {
        let t = setup().await;
        std::fs::write(t.p("a.txt"), "orig").unwrap();
        t.agent_writes("t1", "a.txt", Some("agent 1")).await;
        std::fs::write(t.p("a.txt"), "hand edit").unwrap();
        t.agent_writes("t2", "a.txt", Some("agent 2")).await;
        let r = t.cps.undo_last_turn(&t.session, t.root.path()).await.unwrap();
        assert_eq!(t.read("a.txt").as_deref(), Some("hand edit"));
        assert!(r.changed_since.is_empty());
    }
}
