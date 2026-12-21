//! Shell commands in a real PTY (spec 3.2): bash on Linux, PowerShell on Windows. Every command
//! gets its own pseudo-terminal, so programs behave as they do in a terminal (colors off, no
//! pagers), and its whole process tree is killed on timeout, cancel or kill.

pub mod session;

pub use session::{Session, Status};

use crate::security::mask::Mask;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// The shells started by one chat session.
#[derive(Default)]
pub struct Shells {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    next: AtomicU32,
}

impl Shells {
    /// `mask` hides secrets in the output before anything can read it.
    pub fn spawn(
        &self,
        command: &str,
        cwd: &Path,
        env: &[(String, String)],
        mask: Arc<Mask>,
    ) -> Result<Arc<Session>, String> {
        let id = format!("sh{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let s = Arc::new(Session::spawn(id.clone(), command, cwd, env, mask)?);
        self.sessions.lock().unwrap().insert(id, Arc::clone(&s));
        Ok(s)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn list(&self) -> Vec<Arc<Session>> {
        let mut v: Vec<_> = self.sessions.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|s| s.started);
        v
    }

    /// Forget finished sessions whose output was read.
    pub fn forget(&self, id: &str) {
        self.sessions.lock().unwrap().remove(id);
    }

    /// Kill everything still running (session deleted, app closing).
    pub fn kill_all(&self) {
        for s in self.list() {
            s.kill();
        }
    }
}

impl Drop for Shells {
    fn drop(&mut self) {
        self.kill_all();
    }
}

/// The shell program and the arguments that run `command` in it.
pub fn shell_invocation(command: &str, env: &[(String, String)]) -> (PathBuf, Vec<String>) {
    if cfg!(windows) {
        let exe = find_on_path("pwsh.exe", env).unwrap_or_else(|| PathBuf::from("powershell.exe"));
        // The script records failure before PowerShell exits, so a failing cmdlet or a native
        // program's exit code both reach us. Passed base64-encoded (UTF-16LE), so no quoting
        // rule of the Windows command line can change it.
        let script = format!(
            "$ProgressPreference = 'SilentlyContinue'\n{command}\n$__ok = $?\nif (-not $__ok -and -not $LASTEXITCODE) {{ exit 1 }}\nexit [int]$LASTEXITCODE\n"
        );
        let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let args = ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand"]
            .iter()
            .map(|s| s.to_string())
            .chain([base64(&utf16)])
            .collect();
        (exe, args)
    } else {
        let exe = find_on_path("bash", env).unwrap_or_else(|| PathBuf::from("/bin/sh"));
        (exe, vec!["-c".into(), command.into()])
    }
}

fn find_on_path(name: &str, env: &[(String, String)]) -> Option<PathBuf> {
    let path = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone())?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Terminal output made readable for the model: escape sequences removed, CRLF folded, and a
/// carriage-return overwrite (progress bars) keeps only the final text of the line.
pub fn clean(raw: &str) -> String {
    use regex::Regex;
    use std::sync::OnceLock;
    static ANSI: OnceLock<Regex> = OnceLock::new();
    let re = ANSI.get_or_init(|| {
        Regex::new(
            r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[PX^_][^\x1b]*\x1b\\|\x1b[@-Z\\-_]|\x1b.",
        )
        .expect("ansi regex")
    });
    let text = re.replace_all(raw, "");
    let mut out = String::with_capacity(text.len());
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let last = line.rsplit('\r').find(|s| !s.is_empty()).unwrap_or("");
        out.push_str(last);
        out.push('\n');
    }
    out.pop();
    out.chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        for (input, expect) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), expect);
        }
    }

    #[test]
    fn clean_strips_escapes_and_progress_overwrites() {
        let raw = "\x1b[?25l\x1b[2J\x1b[m\x1b[H\x1b[32mok\x1b[0m\r\n10%\r50%\r100%\r\n\x1b]0;title\x07done";
        assert_eq!(clean(raw), "ok\n100%\ndone");
    }
}
