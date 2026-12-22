//! One command running in its own pseudo-terminal.

use crate::security::mask::{Mask, MaskStream};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Output kept per command; older output is dropped first.
const MAX_KEPT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Exited(i32),
    Killed,
}

type Listener = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Default)]
struct Output {
    text: String,
    /// Bytes dropped from the front to stay under the cap.
    dropped: usize,
    /// Absolute offset (dropped + index) up to which `take_new` has returned output.
    read_to: usize,
}

pub struct Session {
    pub id: String,
    pub command: String,
    pub started: Instant,
    pub pid: Option<u32>,
    out: Arc<Mutex<Output>>,
    status: Arc<Mutex<Status>>,
    done: watch::Receiver<bool>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    listener: Arc<Mutex<Option<Listener>>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("command", &self.command)
            .finish()
    }
}

/// Decodes UTF-8 across read boundaries.
#[derive(Default)]
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(s) => {
                    out.push_str(s);
                    self.pending.clear();
                    return out;
                }
                Err(e) => {
                    let good = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&self.pending[..good]).unwrap_or_default());
                    match e.error_len() {
                        Some(bad) => {
                            out.push('\u{FFFD}');
                            self.pending.drain(..good + bad);
                        }
                        None => {
                            // An incomplete character at the end: wait for the rest.
                            self.pending.drain(..good);
                            return out;
                        }
                    }
                }
            }
        }
    }
}

impl Session {
    pub fn spawn(
        id: String,
        command: &str,
        cwd: &Path,
        env: &[(String, String)],
        mask: Arc<Mask>,
    ) -> Result<Self, String> {
        let (program, args) = super::shell_invocation(command, env);
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: 40,
                cols: 250,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("could not open a terminal: {e}"))?;
        let mut cmd = CommandBuilder::new(&program);
        cmd.args(&args);
        cmd.cwd(cwd);
        cmd.env_clear();
        for (k, v) in env {
            cmd.env(k, v);
        }
        // Keep commands from waiting on a pager or a credential prompt nobody can answer.
        for (k, v) in [
            ("NO_COLOR", "1"),
            ("PAGER", "cat"),
            ("GIT_PAGER", "cat"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("TERM", if cfg!(windows) { "xterm-256color" } else { "dumb" }),
        ] {
            cmd.env(k, v);
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("could not start {}: {e}", program.display()))?;
        drop(pair.slave);
        let pid = child.process_id();
        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        // Windows' ConPTY starts by asking for the cursor position (`ESC[6n`) and waits for the
        // answer before the program runs; nobody else is attached, so the reader answers.
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let master: Box<dyn MasterPty + Send> = pair.master;

        let shared = Arc::new(Mutex::new(Output::default()));
        let listener: Arc<Mutex<Option<Listener>>> = Arc::new(Mutex::new(None));
        let (eof_tx, eof_rx) = std::sync::mpsc::channel::<()>();
        {
            let shared = Arc::clone(&shared);
            let listener = Arc::clone(&listener);
            std::thread::spawn(move || {
                let mut utf8 = Utf8Stream::default();
                let mut masked = MaskStream::new(mask);
                let emit = |text: String| {
                    if text.is_empty() {
                        return;
                    }
                    {
                        let mut o = shared.lock().unwrap();
                        o.text.push_str(&text);
                        if o.text.len() > MAX_KEPT_BYTES {
                            let mut cut = o.text.len() - MAX_KEPT_BYTES / 2;
                            while !o.text.is_char_boundary(cut) {
                                cut += 1;
                            }
                            o.text.drain(..cut);
                            o.dropped += cut;
                        }
                    }
                    let l = listener.lock().unwrap().clone();
                    if let Some(l) = l {
                        l(text);
                    }
                };
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                                use std::io::Write;
                                let _ = writer.write_all(b"\x1b[1;1R");
                                let _ = writer.flush();
                            }
                            emit(masked.push(&utf8.push(&buf[..n])));
                        }
                    }
                }
                emit(masked.finish());
                let _ = eof_tx.send(());
            });
        }

        let status = Arc::new(Mutex::new(Status::Running));
        let (done_tx, done_rx) = watch::channel(false);
        {
            let status = Arc::clone(&status);
            std::thread::spawn(move || {
                let code = child.wait().map(|s| s.exit_code() as i32).unwrap_or(-1);
                // ConPTY only ends the output stream once the terminal is closed.
                drop(master);
                // Let the reader drain; a background grandchild holding the terminal open must
                // not keep this command "running".
                let _ = eof_rx.recv_timeout(Duration::from_millis(1500));
                {
                    let mut s = status.lock().unwrap();
                    if *s == Status::Running {
                        *s = Status::Exited(code);
                    }
                }
                let _ = done_tx.send(true);
            });
        }

        Ok(Session {
            id,
            command: command.to_string(),
            started: Instant::now(),
            pid,
            out: shared,
            status,
            done: done_rx,
            killer: Mutex::new(killer),
            listener,
        })
    }

    pub fn status(&self) -> Status {
        *self.status.lock().unwrap()
    }

    /// Stream new output to `f` (or stop streaming with None).
    pub fn set_listener(&self, f: Option<Listener>) {
        *self.listener.lock().unwrap() = f;
    }

    /// Everything still kept, cleaned for the model.
    pub fn output(&self) -> String {
        super::clean(&self.out.lock().unwrap().text)
    }

    /// Raw output, terminal escapes included, from absolute offset `from` (for the Terminal
    /// tab, which renders escapes itself). Returns the text, the offset to ask for next, and
    /// whether output between `from` and the returned text was dropped to stay under the cap.
    pub fn raw_since(&self, from: usize) -> (String, usize, bool) {
        let o = self.out.lock().unwrap();
        let gap = from < o.dropped;
        let mut start = from.saturating_sub(o.dropped).min(o.text.len());
        while !o.text.is_char_boundary(start) {
            start += 1;
        }
        (o.text[start..].to_string(), o.dropped + o.text.len(), gap)
    }

    /// Output since the last call, cleaned.
    pub fn take_new(&self) -> String {
        let mut o = self.out.lock().unwrap();
        let mut start = o.read_to.saturating_sub(o.dropped).min(o.text.len());
        while !o.text.is_char_boundary(start) {
            start += 1;
        }
        let new = super::clean(&o.text[start..]);
        o.read_to = o.dropped + o.text.len();
        new
    }

    /// Wait until the command ends, up to `timeout`. True when it ended.
    pub async fn wait(&self, timeout: Duration) -> bool {
        let mut rx = self.done.clone();
        matches!(tokio::time::timeout(timeout, rx.wait_for(|d| *d)).await, Ok(Ok(_)))
    }

    pub fn is_done(&self) -> bool {
        *self.done.borrow()
    }

    /// Kill the command and everything it started.
    pub fn kill(&self) {
        {
            let mut s = self.status.lock().unwrap();
            if *s != Status::Running {
                return;
            }
            *s = Status::Killed;
        }
        if let Some(pid) = self.pid {
            kill_tree(pid);
        }
        let _ = self.killer.lock().unwrap().kill();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.is_done() {
            self.kill();
        }
    }
}

/// Kill a process and all of its descendants.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    unsafe {
        // The PTY child is a session leader (setsid), so its process group is its own pid.
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
}
