//! Custom tools on disk and what the user approved. The folders belong to the project or the
//! user and can change at any time; approvals live in the database, and approved versions are
//! copied into LampCode's data folder, which is what runs.

use super::manifest::{Definition, MANIFEST};
use super::pin::{self, Files};
use crate::storage::tools::ToolRecord;
use crate::storage::{Db, StorageError};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const PROJECT_DIR: [&str; 2] = [".lampcode", "tools"];
const MAX_TOOLS: usize = 100;

/// Where a tool lives: a project folder, or the user's own tools (`root` is empty).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolRef {
    pub root: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ToolState {
    /// Never approved: made by hand, imported, or part of a cloned project.
    Untrusted,
    Approved,
    /// Approved before, and changed since.
    Modified,
    /// Can't be used at all.
    Broken {
        problem: String,
    },
}

#[derive(Debug, Clone)]
pub struct CustomTool {
    pub at: ToolRef,
    pub dir: PathBuf,
    pub state: ToolState,
    /// Hash of the folder as it is now. Empty when it can't be read.
    pub hash: String,
    /// The folder's contents, when they make a tool.
    pub def: Option<Definition>,
    pub record: Option<ToolRecord>,
}

impl CustomTool {
    /// The agent may call it.
    pub fn callable(&self) -> bool {
        self.state == ToolState::Approved && self.record.as_ref().is_some_and(|r| r.enabled)
    }
}

pub struct ToolStore {
    db: Db,
    /// Approved versions, one folder per hash.
    approved: PathBuf,
}

fn store_err(e: StorageError) -> String {
    crate::security::redact(&e.to_string()).into_owned()
}

/// The folder a scope's tools are in. In a project, every part has to be a real folder: a
/// repository could otherwise point it somewhere else.
pub fn scope_dir(root: &str, global: Option<&Path>) -> Result<PathBuf, String> {
    if root.is_empty() {
        return Ok(global.ok_or("There is no folder for your own tools.")?.join("tools"));
    }
    let mut dir = PathBuf::from(root);
    for part in PROJECT_DIR {
        dir.push(part);
        if dir.symlink_metadata().is_ok() && !pin::is_plain_dir(&dir) {
            return Err(format!("{} is a link, so LampCode doesn't use it.", dir.display()));
        }
    }
    Ok(dir)
}

impl ToolStore {
    pub fn new(db: Db, approved: PathBuf) -> Self {
        Self { db, approved }
    }
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// One scope's tools, by name.
    pub async fn list(&self, root: &str, global: Option<&Path>) -> Result<Vec<CustomTool>, String> {
        let Ok(base) = scope_dir(root, global) else {
            return Ok(vec![]);
        };
        let records = self.db.tool_records().await.map_err(store_err)?;
        let Ok(entries) = std::fs::read_dir(&base) else {
            return Ok(vec![]);
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.symlink_metadata().is_ok_and(|m| !m.is_file()))
            .collect();
        dirs.sort();
        let mut out = Vec::new();
        for dir in dirs.into_iter().take(MAX_TOOLS) {
            let Some(name) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let record = records.iter().find(|r| r.root == root && r.name == name).cloned();
            let (hash, def, state) = match pin::read(&dir) {
                Err(problem) => (String::new(), None, ToolState::Broken { problem }),
                Ok(files) => {
                    let hash = pin::hash(&files);
                    match Definition::parse(&name, files) {
                        Err(problem) => (hash, None, ToolState::Broken { problem }),
                        Ok(def) => {
                            let state = match &record {
                                None => ToolState::Untrusted,
                                Some(r) if r.hash == hash => ToolState::Approved,
                                Some(_) => ToolState::Modified,
                            };
                            (hash, Some(def), state)
                        }
                    }
                }
            };
            out.push(CustomTool {
                at: ToolRef {
                    root: root.to_string(),
                    name,
                },
                dir,
                state,
                hash,
                def,
                record,
            });
        }
        Ok(out)
    }

    pub async fn find(&self, at: &ToolRef, global: Option<&Path>) -> Result<CustomTool, String> {
        self.list(&at.root, global)
            .await?
            .into_iter()
            .find(|t| t.at.name == at.name)
            .ok_or_else(|| format!("There is no custom tool named {}.", at.name))
    }

    /// The tools the agent may call here. A project's tool wins over the user's own one.
    pub async fn callable(&self, root: &str, global: Option<&Path>) -> Result<Vec<CustomTool>, String> {
        let mut out: Vec<CustomTool> = Vec::new();
        for scope in [root, ""] {
            for t in self.list(scope, global).await? {
                if t.callable() && !out.iter().any(|o| o.at.name == t.at.name) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    fn snapshot_dir(&self, hash: &str) -> PathBuf {
        self.approved.join(hash)
    }

    /// The files of an approved version, checked against its hash each time.
    pub fn snapshot(&self, hash: &str) -> Result<(PathBuf, Files), String> {
        let dir = self.snapshot_dir(hash);
        let files = pin::read(&dir)?;
        if hash.is_empty() || pin::hash(&files) != hash {
            return Err(
                "LampCode's copy of the approved tool was changed, so it was not run. Approve the tool again.".into(),
            );
        }
        Ok((dir, files))
    }

    pub async fn next_version(&self, at: &ToolRef) -> Result<u32, String> {
        let v = self.db.tool_versions(&at.root, &at.name).await.map_err(store_err)?;
        Ok(v.first().map_or(1, |(n, _, _)| n + 1))
    }

    /// Approve the folder as it is now, if it still is what the user looked at.
    pub async fn approve(&self, at: &ToolRef, global: Option<&Path>, seen: &str) -> Result<(), String> {
        let tool = self.find(at, global).await?;
        let def = match (&tool.state, tool.def) {
            (ToolState::Broken { problem }, _) => return Err(problem.clone()),
            (_, Some(d)) => d,
            (_, None) => return Err("The tool can't be read.".into()),
        };
        if tool.hash != seen {
            return Err("The tool changed while you were looking at it. Review it again.".into());
        }
        let versions = self.db.tool_versions(&at.root, &at.name).await.map_err(store_err)?;
        let version = match versions.iter().find(|(_, h, _)| h == seen) {
            Some((n, _, _)) => *n,
            None => versions.first().map_or(1, |(n, _, _)| n + 1),
        };
        self.pin(at, &def.files, version).await
    }

    async fn pin(&self, at: &ToolRef, files: &Files, version: u32) -> Result<(), String> {
        let hash = pin::hash(files);
        if self.snapshot(&hash).is_err() {
            pin::write(&self.snapshot_dir(&hash), files)?;
        }
        self.db
            .approve_tool(&at.root, &at.name, &hash, version)
            .await
            .map_err(store_err)
    }

    /// Write a definition the user just approved into its folder.
    pub async fn save(&self, at: &ToolRef, global: Option<&Path>, def: &Definition) -> Result<(), String> {
        let dir = scope_dir(&at.root, global)?.join(&at.name);
        let version = self.next_version(at).await?;
        pin::write(&dir, &def.files)?;
        self.pin(at, &def.files, version).await
    }

    /// Go back to a version that was approved before.
    pub async fn rollback(&self, at: &ToolRef, global: Option<&Path>, version: u32) -> Result<(), String> {
        let versions = self.db.tool_versions(&at.root, &at.name).await.map_err(store_err)?;
        let (_, hash, _) = versions
            .iter()
            .find(|(n, _, _)| *n == version)
            .ok_or("There is no such version.")?;
        let (_, files) = self.snapshot(hash)?;
        pin::write(&scope_dir(&at.root, global)?.join(&at.name), &files)?;
        self.db
            .approve_tool(&at.root, &at.name, hash, version)
            .await
            .map_err(store_err)
    }

    /// Move a tool between a project and the user's own tools. An approval moves with it; a tool
    /// that wasn't approved isn't approved there either.
    pub async fn move_to(&self, at: &ToolRef, global: Option<&Path>, root: &str) -> Result<(), String> {
        let tool = self.find(at, global).await?;
        let to = ToolRef {
            root: root.to_string(),
            name: at.name.clone(),
        };
        let dir = scope_dir(root, global)?.join(&at.name);
        if dir.symlink_metadata().is_ok() {
            return Err(format!("There already is a tool named {} there.", at.name));
        }
        let def = tool.def.as_ref().ok_or("The tool can't be read.")?;
        pin::write(&dir, &def.files)?;
        if tool.state == ToolState::Approved {
            let version = self.next_version(&to).await?;
            self.pin(&to, &def.files, version).await?;
            if let Some(r) = &tool.record {
                self.db
                    .set_tool_env(&to.root, &to.name, &r.env)
                    .await
                    .map_err(store_err)?;
                self.db
                    .set_tool_enabled(&to.root, &to.name, r.enabled)
                    .await
                    .map_err(store_err)?;
            }
        }
        self.delete(at, global).await
    }

    pub async fn delete(&self, at: &ToolRef, global: Option<&Path>) -> Result<(), String> {
        let tool = self.find(at, global).await?;
        let r = if pin::is_plain_dir(&tool.dir) {
            std::fs::remove_dir_all(&tool.dir)
        } else {
            // Only the link goes, not what it points to.
            std::fs::remove_file(&tool.dir)
        };
        r.map_err(|e| format!("Can't delete the tool's folder: {e}"))?;
        self.db.forget_tool(&at.root, &at.name).await.map_err(store_err)?;
        self.collect_garbage().await
    }

    /// Remove copies no version refers to.
    async fn collect_garbage(&self) -> Result<(), String> {
        let keep: BTreeSet<String> = self.db.tool_hashes().await.map_err(store_err)?.into_iter().collect();
        for e in std::fs::read_dir(&self.approved).into_iter().flatten().flatten() {
            if !keep.contains(&*e.file_name().to_string_lossy()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Ok(())
    }

    /// For "Delete everything": the copies. The database rows go with the database.
    pub fn destroy(&self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(&self.approved) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Put an imported tool in place. It isn't approved.
    pub async fn import(&self, root: &str, global: Option<&Path>, files: &Files) -> Result<ToolRef, String> {
        let manifest: serde_json::Value = files
            .get(MANIFEST)
            .and_then(|b| serde_json::from_slice(b).ok())
            .ok_or_else(|| format!("This is not a tool: it has no readable {MANIFEST}."))?;
        let name = manifest["name"].as_str().unwrap_or_default().to_string();
        Definition::parse(&name, files.clone())?;
        let dir = scope_dir(root, global)?.join(&name);
        if dir.symlink_metadata().is_ok() {
            return Err(format!("There already is a tool named {name}. Delete it first."));
        }
        // Rows left from a tool whose folder was removed by hand must not approve this one.
        self.db.forget_tool(root, &name).await.map_err(store_err)?;
        pin::write(&dir, files)?;
        Ok(ToolRef {
            root: root.to_string(),
            name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::manifest::{Runtime, tests::files};
    use super::*;

    struct Env {
        dir: tempfile::TempDir,
        store: ToolStore,
        root: String,
    }

    async fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        Env {
            store: ToolStore::new(Db::open_in_memory().await.unwrap(), dir.path().join("approved")),
            root: root.display().to_string(),
            dir,
        }
    }

    impl Env {
        fn at(&self) -> ToolRef {
            ToolRef {
                root: self.root.clone(),
                name: "greet".into(),
            }
        }
        fn global(&self) -> PathBuf {
            self.dir.path().join("global")
        }
        fn folder(&self) -> PathBuf {
            Path::new(&self.root).join(".lampcode/tools/greet")
        }
        fn def(&self, code: &str) -> Definition {
            Definition::parse("greet", files("greet", Runtime::Python, code)).unwrap()
        }
        async fn state(&self) -> ToolState {
            self.store.find(&self.at(), None).await.unwrap().state
        }
        async fn callable(&self) -> usize {
            self.store
                .callable(&self.root, Some(&self.global()))
                .await
                .unwrap()
                .len()
        }
    }

    #[tokio::test]
    async fn repo_shipped_tools_start_disabled() {
        let e = env().await;
        pin::write(&e.folder(), &e.def("print(1)").files).unwrap();
        assert_eq!(e.state().await, ToolState::Untrusted);
        assert_eq!(e.callable().await, 0);
        // Approving needs the hash that was shown.
        let seen = e.store.find(&e.at(), None).await.unwrap().hash;
        assert!(e.store.approve(&e.at(), None, "other").await.is_err());
        e.store.approve(&e.at(), None, &seen).await.unwrap();
        assert_eq!(e.callable().await, 1);
        // The same files in another project are not approved by that.
        let other = e.dir.path().join("other");
        pin::write(&other.join(".lampcode/tools/greet"), &e.def("print(1)").files).unwrap();
        assert!(
            e.store
                .callable(&other.display().to_string(), None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn one_byte_change_disables_tool() {
        let e = env().await;
        e.store.save(&e.at(), None, &e.def("print(1)")).await.unwrap();
        assert_eq!((e.state().await, e.callable().await), (ToolState::Approved, 1));
        std::fs::write(e.folder().join("main.py"), "print(2)").unwrap();
        assert_eq!((e.state().await, e.callable().await), (ToolState::Modified, 0));
        std::fs::write(e.folder().join("main.py"), "print(1)").unwrap();
        assert_eq!(e.callable().await, 1);
        std::fs::write(e.folder().join("extra"), "").unwrap();
        assert_eq!(e.callable().await, 0);
        std::fs::write(e.folder().join("tool.json"), "{").unwrap();
        assert!(matches!(e.state().await, ToolState::Broken { .. }));
    }

    #[tokio::test]
    async fn a_changed_copy_is_not_run() {
        let e = env().await;
        e.store.save(&e.at(), None, &e.def("print(1)")).await.unwrap();
        let hash = e.store.find(&e.at(), None).await.unwrap().hash;
        let (dir, _) = e.store.snapshot(&hash).unwrap();
        std::fs::write(dir.join("main.py"), "print(2)").unwrap();
        assert!(e.store.snapshot(&hash).is_err());
        // Approving again repairs it.
        e.store.approve(&e.at(), None, &hash).await.unwrap();
        e.store.snapshot(&hash).unwrap();
    }

    #[tokio::test]
    async fn versions_can_be_rolled_back() {
        let e = env().await;
        e.store.save(&e.at(), None, &e.def("print(1)")).await.unwrap();
        e.store.save(&e.at(), None, &e.def("print(2)")).await.unwrap();
        e.store.rollback(&e.at(), None, 1).await.unwrap();
        assert_eq!(std::fs::read_to_string(e.folder().join("main.py")).unwrap(), "print(1)");
        let t = e.store.find(&e.at(), None).await.unwrap();
        assert_eq!((t.state, t.record.unwrap().version), (ToolState::Approved, 1));
        assert_eq!(e.store.next_version(&e.at()).await.unwrap(), 3);
        assert!(e.store.rollback(&e.at(), None, 9).await.is_err());
        e.store.delete(&e.at(), None).await.unwrap();
        assert!(!e.folder().exists());
        assert_eq!(std::fs::read_dir(e.dir.path().join("approved")).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn tools_move_with_their_approval_and_imports_have_none() {
        let e = env().await;
        let g = e.global();
        e.store.save(&e.at(), Some(&g), &e.def("print(1)")).await.unwrap();
        e.store.move_to(&e.at(), Some(&g), "").await.unwrap();
        assert!(!e.folder().exists());
        assert_eq!(e.callable().await, 1);
        let imported = e
            .store
            .import(&e.root, Some(&g), &e.def("print(3)").files)
            .await
            .unwrap();
        assert_eq!(imported, e.at());
        assert_eq!(e.state().await, ToolState::Untrusted);
        assert!(
            e.store
                .import(&e.root, Some(&g), &e.def("print(3)").files)
                .await
                .is_err()
        );
        // The unapproved project tool doesn't hide the approved one.
        assert_eq!(e.store.callable(&e.root, Some(&g)).await.unwrap()[0].at.root, "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_linked_tools_folder_is_ignored() {
        let e = env().await;
        let away = e.dir.path().join("away");
        pin::write(&away.join("greet"), &e.def("print(1)").files).unwrap();
        std::fs::create_dir(Path::new(&e.root).join(".lampcode")).unwrap();
        std::os::unix::fs::symlink(&away, Path::new(&e.root).join(".lampcode/tools")).unwrap();
        assert!(e.store.list(&e.root, None).await.unwrap().is_empty());
        assert!(e.store.save(&e.at(), None, &e.def("print(1)")).await.is_err());
    }
}
