//! Reading a tool folder and pinning it by hash. A tool runs only as the exact files the user
//! approved: one changed byte, one extra file or a link, and it is off until approved again.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// File path inside the folder (with `/`) to contents.
pub type Files = BTreeMap<String, Vec<u8>>;

const MAX_FILES: usize = 50;
pub const MAX_BYTES: u64 = 1024 * 1024;
const MAX_DEPTH: usize = 4;

/// Whether `path` is a real folder, not a link to one.
pub fn is_plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Every file in a tool folder. Links and oversized folders are errors: what can't be read in
/// full can't be pinned.
pub fn read(dir: &Path) -> Result<Files, String> {
    fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Files, size: &mut u64) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("The tool's folder is nested too deep.".into());
        }
        let io = |e: std::io::Error| format!("Can't read the tool's folder: {e}");
        for entry in std::fs::read_dir(dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "The tool's folder has a file with an unreadable name.".to_string())?;
            let rel = format!("{prefix}{name}");
            let meta = entry.path().symlink_metadata().map_err(io)?;
            if meta.is_dir() {
                walk(&entry.path(), &format!("{rel}/"), depth + 1, out, size)?;
            } else if meta.is_file() {
                *size += meta.len();
                if *size > MAX_BYTES || out.len() >= MAX_FILES {
                    return Err("The tool's folder is too large.".into());
                }
                let data = std::fs::read(entry.path()).map_err(io)?;
                out.insert(rel, data);
            } else {
                return Err(format!("{rel} is a link, which a tool's folder can't have."));
            }
        }
        Ok(())
    }
    if !is_plain_dir(dir) {
        return Err("The tool's folder is missing or is a link.".into());
    }
    let mut out = Files::new();
    walk(dir, "", 1, &mut out, &mut 0)?;
    Ok(out)
}

pub fn hash(files: &Files) -> String {
    let mut h = Sha256::new();
    for (name, data) in files {
        // Lengths first, so no two different folders give the same bytes.
        h.update((name.len() as u64).to_le_bytes());
        h.update(name.as_bytes());
        h.update((data.len() as u64).to_le_bytes());
        h.update(data);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Write `files` as the whole contents of `dir`. The old folder stays until the new one is
/// complete.
pub fn write(dir: &Path, files: &Files) -> Result<(), String> {
    let io = |e: std::io::Error| format!("Can't write the tool: {e}");
    let parent = dir.parent().ok_or("The tool has no folder.")?;
    std::fs::create_dir_all(parent).map_err(io)?;
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let (fresh, old) = (parent.join(format!(".new-{tag}")), parent.join(format!(".old-{tag}")));
    let fill = || -> std::io::Result<()> {
        std::fs::create_dir(&fresh)?;
        for (name, data) in files {
            let p = fresh.join(name);
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(p, data)?;
        }
        let had = dir.symlink_metadata().is_ok();
        if had {
            std::fs::rename(dir, &old)?;
        }
        if let Err(e) = std::fs::rename(&fresh, dir) {
            if had {
                std::fs::rename(&old, dir)?;
            }
            return Err(e);
        }
        if had && is_plain_dir(&old) {
            std::fs::remove_dir_all(&old)?;
        }
        Ok(())
    };
    fill().map_err(|e| {
        let _ = std::fs::remove_dir_all(&fresh);
        io(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_change_gives_another_hash() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("t");
        let files: Files = [("a".to_string(), b"xy".to_vec()), ("sub/b".to_string(), b"z".to_vec())].into();
        write(&d, &files).unwrap();
        assert_eq!(read(&d).unwrap(), files);
        let base = hash(&files);
        let with = |f: &dyn Fn(&mut Files)| {
            let mut c = files.clone();
            f(&mut c);
            hash(&c)
        };
        assert_ne!(base, with(&|f| f.get_mut("a").unwrap()[0] = b'X'));
        assert_ne!(base, with(&|f| drop(f.insert("c".into(), vec![]))));
        assert_ne!(base, with(&|f| drop(f.remove("a"))));
        // Moving a byte from the contents into the name is another folder too.
        assert_ne!(
            hash(&[("ax".into(), b"y".to_vec())].into()),
            hash(&[("a".into(), b"xy".to_vec())].into())
        );
        // Writing replaces everything and leaves nothing behind.
        write(&d, &[("only".to_string(), vec![])].into()).unwrap();
        assert_eq!(read(&d).unwrap().len(), 1);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn links_and_oversized_folders_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("t");
        std::fs::create_dir(&d).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d.join("x")).unwrap();
        assert!(read(&d).unwrap_err().contains("link"));
        std::os::unix::fs::symlink(&d, dir.path().join("l")).unwrap();
        assert!(read(&dir.path().join("l")).is_err());
        std::fs::remove_file(d.join("x")).unwrap();
        std::fs::write(d.join("big"), vec![0; MAX_BYTES as usize + 1]).unwrap();
        assert!(read(&d).unwrap_err().contains("too large"));
    }
}
