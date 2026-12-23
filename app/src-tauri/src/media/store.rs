//! Generated files, kept on this machine under `<app data>/media/<session id>/<uuid>.<ext>`.
//!
//! The transcript stores only the file name. Deleting a session deletes its folder; "Delete all
//! sessions" and "Delete everything" remove the whole store.

use super::{MediaKind, MediaOutput, extension, kind_of, sniff};
use std::path::{Path, PathBuf};

pub struct MediaStore {
    dir: PathBuf,
}

/// Session ids are uuids; anything else could escape the store.
fn valid_session(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// `<uuid>.<ext>` with an extension the viewer can show.
pub fn valid_file(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    stem.len() == 36
        && stem.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && MediaKind::Image
            .extensions()
            .iter()
            .chain(MediaKind::Video.extensions())
            .any(|e| *e == ext)
}

impl MediaStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn session_dir(&self, session_id: &str) -> Result<PathBuf, String> {
        if !valid_session(session_id) {
            return Err("invalid session id".into());
        }
        Ok(self.dir.join(session_id))
    }

    pub fn path(&self, session_id: &str, file: &str) -> Result<PathBuf, String> {
        if !valid_file(file) {
            return Err("invalid media file name".into());
        }
        Ok(self.session_dir(session_id)?.join(file))
    }

    /// Write one output; returns its file name.
    pub fn save(&self, session_id: &str, out: &MediaOutput) -> Result<String, String> {
        let dir = self.session_dir(session_id)?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("could not create the media folder: {e}"))?;
        let name = format!("{}.{}", uuid::Uuid::new_v4(), extension(out.mime));
        std::fs::write(dir.join(&name), &out.bytes).map_err(|e| format!("could not save the file: {e}"))?;
        Ok(name)
    }

    /// The file's bytes and format.
    pub fn read(&self, session_id: &str, file: &str) -> Result<(Vec<u8>, &'static str), String> {
        let bytes = std::fs::read(self.path(session_id, file)?).map_err(|_| "the file is gone".to_string())?;
        let mime = sniff(&bytes).ok_or("the file is not a supported format")?;
        if kind_of(mime)
            .extensions()
            .iter()
            .all(|e| !file.ends_with(&format!(".{e}")))
        {
            return Err("the file does not match its name".into());
        }
        Ok((bytes, mime))
    }

    /// Give another session its own copy of a file. A missing file is skipped: the transcript
    /// already says so where it is shown.
    pub fn copy(&self, from: &str, to: &str, file: &str) -> Result<(), String> {
        let (from, to) = (self.path(from, file)?, self.path(to, file)?);
        if !from.is_file() {
            return Ok(());
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not create the media folder: {e}"))?;
        }
        std::fs::copy(from, to)
            .map(|_| ())
            .map_err(|e| format!("could not copy an attached file: {e}"))
    }

    pub fn delete_session(&self, session_id: &str) -> Result<(), String> {
        let dir = self.session_dir(session_id)?;
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not delete generated files: {e}")),
        }
    }

    /// Remove the folders of sessions that no longer exist (after a project was removed).
    pub fn retain(&self, sessions: &std::collections::HashSet<String>) -> Result<(), String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Ok(());
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if valid_session(&name) && !sessions.contains(&name) {
                std::fs::remove_dir_all(e.path()).map_err(|e| format!("could not delete generated files: {e}"))?;
            }
        }
        Ok(())
    }

    /// Remove every generated file.
    pub fn destroy(&self) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not delete generated files: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "5f0c6d2e-1111-4222-8333-944455556666";

    fn png() -> MediaOutput {
        MediaOutput {
            bytes: b"\x89PNG\r\n\x1a\nxx".to_vec(),
            mime: "image/png",
        }
    }

    #[test]
    fn save_read_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::new(dir.path().join("media"));
        let name = store.save(SESSION, &png()).unwrap();
        assert!(name.ends_with(".png"));
        assert_eq!(store.read(SESSION, &name).unwrap().1, "image/png");
        store.delete_session(SESSION).unwrap();
        assert!(store.read(SESSION, &name).is_err());
        store.save(SESSION, &png()).unwrap();
        store.destroy().unwrap();
        assert!(!dir.path().join("media").exists());
    }

    #[test]
    fn retain_drops_folders_of_deleted_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::new(dir.path().to_path_buf());
        let other = "0a0b0c0d-1111-4222-8333-944455556666";
        store.save(SESSION, &png()).unwrap();
        store.save(other, &png()).unwrap();
        store.retain(&[SESSION.to_string()].into()).unwrap();
        assert!(dir.path().join(SESSION).exists());
        assert!(!dir.path().join(other).exists());
    }

    #[test]
    fn names_that_could_escape_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::new(dir.path().to_path_buf());
        assert!(store.path("../x", "a.png").is_err());
        assert!(store.path(SESSION, "../../keys.age").is_err());
        assert!(
            store
                .path(SESSION, "5f0c6d2e-1111-4222-8333-944455556666.html")
                .is_err()
        );
        assert!(store.path(SESSION, "5f0c6d2e-1111-4222-8333-944455556666.png").is_ok());
        assert!(store.delete_session("..").is_err());
    }

    #[test]
    fn a_renamed_file_of_another_kind_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::new(dir.path().to_path_buf());
        let name = store.save(SESSION, &png()).unwrap();
        let fake = name.replace(".png", ".mp4");
        std::fs::rename(store.path(SESSION, &name).unwrap(), store.path(SESSION, &fake).unwrap()).unwrap();
        assert!(store.read(SESSION, &fake).is_err());
    }
}
