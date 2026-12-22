//! Running a tool's script (spec 3.8): JSON on stdin, a minimal environment, a time limit, an
//! output limit, and bubblewrap on Linux when it works there.

use super::manifest::{Definition, FsAccess, Runtime};
use crate::agent::instructions::home_dir;
use crate::providers::adapters::agent_cli::{ProcessTree, base_command, find_on_path, path_dirs};
use age::secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::Value;
use specta::Type;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const MAX_STDOUT: usize = 256 * 1024;
const MAX_STDERR: usize = 16 * 1024;
/// Where the tool's folder and its scratch space are inside the sandbox.
const INSIDE: &str = "/tool";
const SCRATCH: &str = "/tmp";

/// Whether scripts run in a sandbox on this computer, and what that means.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SandboxStatus {
    pub on: bool,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Sandbox {
    bwrap: Option<PathBuf>,
    status: SandboxStatus,
}

/// Folders programs need, none of them the user's.
const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/etc",
    "/opt",
    "/nix/store",
    "/run/current-system",
];

impl Sandbox {
    pub fn none(note: &str) -> Self {
        Self {
            bwrap: None,
            status: SandboxStatus {
                on: false,
                note: note.into(),
            },
        }
    }

    /// Look for bubblewrap and try it: some systems have it but don't let it start.
    pub async fn detect() -> Self {
        if cfg!(windows) {
            return Self::none(
                "There is no sandbox on Windows. A tool can do what your account can; LampCode limits its memory and stops everything it started.",
            );
        }
        let Some(path) = find_on_path("bwrap", &path_dirs()) else {
            return Self::none("Bubblewrap (bwrap) is not installed, so tools run without a sandbox.");
        };
        let mut cmd = base_command(&path, vec![]);
        cmd.args([
            "--ro-bind",
            "/",
            "/",
            "--unshare-all",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "true",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        let run = tokio::time::timeout(Duration::from_secs(5), cmd.status()).await;
        if !matches!(run, Ok(Ok(s)) if s.success()) {
            return Self::none(
                "Bubblewrap is installed but this system doesn't let it run, so tools run without a sandbox.",
            );
        }
        Self {
            bwrap: Some(path),
            status: SandboxStatus {
                on: true,
                note:
                    "Tools run in a bubblewrap sandbox. They see system programs, and only what their permissions name."
                        .into(),
            },
        }
    }

    pub fn status(&self) -> &SandboxStatus {
        &self.status
    }
}

/// The program for a runtime and its arguments, up to the script's path.
fn interpreter(runtime: Runtime, dirs: &[PathBuf]) -> Result<(PathBuf, Vec<&'static str>), String> {
    let (names, args): (&[&str], Vec<&'static str>) = match runtime {
        // -B: no compiled files next to the script. UTF-8, because on Windows Python reads and
        // writes pipes in the system's old code page.
        Runtime::Python => (
            if cfg!(windows) {
                &["python", "python3"]
            } else {
                &["python3", "python"]
            },
            vec!["-B", "-X", "utf8"],
        ),
        Runtime::Node => (&["node"], vec![]),
        Runtime::Bash => (&["bash"], vec!["--noprofile", "--norc"]),
        Runtime::Powershell => (
            &["pwsh", "powershell"],
            vec!["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"],
        ),
        Runtime::Macro => return Err("A macro has no program.".into()),
    };
    let path = names
        .iter()
        .find_map(|n| find_on_path(n, dirs))
        .ok_or_else(|| format!("{} is not installed, and this tool needs it.", names[0]))?;
    Ok((path, args))
}

/// PowerShell reads and writes pipes in the code page of its console, and has no option for that.
/// So `cmd` switches the hidden console to UTF-8 first. Both programs are named by their full
/// path, because `cmd` would look in the project first. `None` when a path can't be quoted.
#[cfg(windows)]
fn in_utf8_console(program: &Path, flags: &[&str], script: &Path) -> Option<(PathBuf, String)> {
    let system = PathBuf::from(std::env::var_os("SystemRoot")?).join("System32");
    let (chcp, program, script) = (system.join("chcp.com"), program.to_str()?, script.to_str()?);
    let chcp = chcp.to_str()?;
    // `cmd` replaces %NAME% even in quotes. A path can't hold a quote.
    if [chcp, program, script].iter().any(|p| p.contains('%')) {
        return None;
    }
    let flags = flags.join(" ");
    let line = format!("/d /s /c \"\"{chcp}\" 65001 >nul & \"{program}\" {flags} \"{script}\"\"");
    Some((system.join("cmd.exe"), line))
}

/// What of the interpreter to show inside the sandbox when it is installed in a home folder:
/// its own install folder (`~/.nvm/versions/node/v22`), or just the file when that would show
/// more than the program.
fn install_dir(program: &Path, home: Option<&Path>) -> PathBuf {
    let prefix = program.parent().filter(|d| d.ends_with("bin")).and_then(Path::parent);
    match prefix {
        Some(p) if p.components().count() > 2 && home.is_none_or(|h| !h.starts_with(p) && p != h.join(".local")) => {
            p.to_path_buf()
        }
        _ => program.to_path_buf(),
    }
}

/// Variables every script gets, from the environment commands get.
fn minimal(env: &[(String, String)]) -> Vec<(String, String)> {
    const KEEP: &[&str] = &["PATH", "HOME", "LANG", "TZ"];
    const WINDOWS: &[&str] = &["SYSTEMROOT", "WINDIR", "PATHEXT", "TEMP", "TMP", "USERPROFILE"];
    env.iter()
        .filter(|(k, _)| {
            let k = k.to_ascii_uppercase();
            KEEP.contains(&k.as_str()) || k.starts_with("LC_") || (cfg!(windows) && WINDOWS.contains(&k.as_str()))
        })
        .cloned()
        .collect()
}

pub struct Script<'a> {
    pub def: &'a Definition,
    /// The folder with exactly these files.
    pub dir: &'a Path,
    pub project: &'a Path,
    /// The environment commands get: provider keys are already out.
    pub env: &'a [(String, String)],
    /// Values for the variables the tool declares.
    pub declared: Vec<(String, SecretString)>,
    pub cancel: &'a CancellationToken,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finished {
    pub ok: bool,
    pub stdout: String,
    /// What went wrong, with the script's error output.
    pub error: String,
}

/// Read until the end or the limit. True when there was more.
async fn read_some(from: Option<impl AsyncRead + Unpin>, max: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    if let Some(r) = from {
        let _ = r.take(max as u64 + 1).read_to_end(&mut out).await;
    }
    let more = out.len() > max;
    out.truncate(max);
    (out, more)
}

fn bwrap_args(s: &Script, program: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut put = |parts: &[&std::ffi::OsStr]| a.extend(parts.iter().map(|p| p.to_os_string()));
    let p = &s.def.manifest.permissions;
    put(&[
        "--unshare-all".as_ref(),
        "--die-with-parent".as_ref(),
        "--new-session".as_ref(),
    ]);
    if !p.network.is_empty() {
        put(&["--share-net".as_ref()]);
        // /etc/resolv.conf is often a link to one of these.
        for d in ["/run/systemd/resolve", "/run/NetworkManager", "/run/resolvconf"] {
            put(&["--ro-bind-try".as_ref(), d.as_ref(), d.as_ref()]);
        }
    }
    put(&["--proc".as_ref(), "/proc".as_ref(), "--dev".as_ref(), "/dev".as_ref()]);
    put(&["--tmpfs".as_ref(), SCRATCH.as_ref()]);
    for d in SYSTEM {
        put(&["--ro-bind-try".as_ref(), d.as_ref(), d.as_ref()]);
    }
    if !SYSTEM.iter().any(|d| program.starts_with(d)) {
        let dir = install_dir(program, home_dir().as_deref());
        put(&["--ro-bind".as_ref(), dir.as_os_str(), dir.as_os_str()]);
    }
    put(&["--ro-bind".as_ref(), s.dir.as_os_str(), INSIDE.as_ref()]);
    let project = s.project.as_os_str();
    match p.fs {
        FsAccess::None => put(&["--chdir".as_ref(), SCRATCH.as_ref()]),
        FsAccess::ProjectRead => put(&["--ro-bind".as_ref(), project, project, "--chdir".as_ref(), project]),
        FsAccess::ProjectWrite => put(&["--bind".as_ref(), project, project, "--chdir".as_ref(), project]),
    }
    put(&["--".as_ref()]);
    a
}

/// Run the script with `args` on its stdin.
pub async fn run(sandbox: &Sandbox, s: Script<'_>, args: &Value) -> Result<Finished, String> {
    let m = &s.def.manifest;
    let mut env = minimal(s.env);
    let dirs: Vec<PathBuf> = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| std::env::split_paths(v).collect())
        .unwrap_or_default();
    let (program, flags) = interpreter(m.runtime, &dirs)?;
    for (k, v) in &s.declared {
        env.retain(|(have, _)| !have.eq_ignore_ascii_case(k));
        env.push((k.clone(), v.expose_secret().to_string()));
    }
    let mut cmd = match &sandbox.bwrap {
        Some(bwrap) => {
            env.retain(|(k, _)| k != "HOME");
            env.push(("HOME".into(), SCRATCH.into()));
            let mut cmd = base_command(bwrap, env);
            cmd.args(bwrap_args(&s, &program)).arg(&program).args(flags);
            cmd.arg(format!("{INSIDE}/{}", m.entry));
            cmd
        }
        None => {
            let script = s.dir.join(&m.entry);
            #[cfg(windows)]
            let utf8 = (m.runtime == Runtime::Powershell)
                .then(|| in_utf8_console(&program, &flags, &script))
                .flatten();
            #[cfg(not(windows))]
            let utf8: Option<(PathBuf, String)> = None;
            let mut cmd = match utf8 {
                #[cfg(windows)]
                Some((cmd_exe, line)) => {
                    let mut cmd = base_command(&cmd_exe, env);
                    cmd.raw_arg(line);
                    cmd
                }
                _ => {
                    let mut cmd = base_command(&program, env);
                    cmd.args(flags).arg(script);
                    cmd
                }
            };
            cmd.current_dir(s.project);
            cmd
        }
    };
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", program.display()))?;
    let tree = match ProcessTree::attach_limited(&child) {
        Ok(t) => t,
        Err(e) => {
            let _ = child.kill().await;
            return Err(format!("The tool was not run: {e}"));
        }
    };
    let input = args.to_string().into_bytes();
    let stdin = child.stdin.take();
    let feed = async move {
        if let Some(mut i) = stdin {
            // A script that doesn't read its input is fine.
            let _ = i.write_all(&input).await;
        }
    };
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let limit = Duration::from_secs(m.timeout_secs.into());
    let work = async {
        // The streams end when every process that holds them has ended, or at the size limit.
        // Whatever the script left running then is stopped below.
        let read = async {
            let ((o, cut), (e, _), _) = tokio::join!(read_some(out, MAX_STDOUT), read_some(err, MAX_STDERR), feed);
            (o, cut, e)
        };
        tokio::pin!(read);
        tokio::select! {
            r = &mut read => (r, None),
            status = child.wait() => {
                // Done, but a process it started may keep the streams open: don't wait for long.
                let r = tokio::time::timeout(Duration::from_secs(1), &mut read).await;
                match r {
                    Ok(r) => (r, Some(status)),
                    Err(_) => {
                        tree.kill().await;
                        (read.await, Some(status))
                    }
                }
            }
        }
    };
    let done = tokio::select! {
        r = tokio::time::timeout(limit, work) => r.map_err(|_| format!("The tool ran longer than its limit of {} seconds and was stopped.", m.timeout_secs)),
        _ = s.cancel.cancelled() => Err("Cancelled; the tool was stopped.".to_string()),
    };
    let ((out, cut, err), status) = match done {
        Ok(r) => r,
        Err(e) => {
            tree.kill().await;
            let _ = child.wait().await;
            return Err(e);
        }
    };
    let status = match status {
        Some(s) => s,
        // The output ended first. Give the script a moment to exit by itself, unless it was cut off.
        None if !cut => match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
            Ok(s) => s,
            Err(_) => {
                tree.kill().await;
                child.wait().await
            }
        },
        None => {
            tree.kill().await;
            child.wait().await
        }
    };
    tree.kill().await;
    let status = status.map_err(|e| format!("The tool's result could not be read: {e}"))?;
    let stdout = String::from_utf8_lossy(&out).trim_end().to_string();
    let stderr = String::from_utf8_lossy(&err).trim_end().to_string();
    let error = if cut {
        format!("The tool printed more than {} KB and was stopped.", MAX_STDOUT / 1024)
    } else if !status.success() {
        let code = status
            .code()
            .map_or("a signal".to_string(), |c| format!("exit code {c}"));
        format!("The tool failed ({code}).\n{stderr}").trim_end().to_string()
    } else {
        String::new()
    };
    Ok(Finished {
        ok: error.is_empty(),
        stdout,
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::super::manifest::{Permissions, tests::files};
    use super::super::pin;
    use super::*;
    use serde_json::json;

    fn def(runtime: Runtime, code: &str, p: Permissions) -> Definition {
        let mut d = Definition::parse("probe", files("probe", runtime, code)).unwrap();
        d.manifest.permissions = p;
        d
    }

    struct Dirs {
        _d: tempfile::TempDir,
        tool: PathBuf,
        project: PathBuf,
    }

    fn dirs(d: &Definition) -> Dirs {
        let t = tempfile::tempdir().unwrap();
        let (tool, project) = (t.path().join("t"), t.path().join("p"));
        pin::write(&tool, &d.files).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("in.txt"), "project file").unwrap();
        Dirs { _d: t, tool, project }
    }

    async fn go(
        sb: &Sandbox,
        d: &Definition,
        dirs: &Dirs,
        args: Value,
        declared: &[(&str, &str)],
    ) -> Result<Finished, String> {
        let mut env: Vec<(String, String)> = [
            ("PATH", std::env::var("PATH").unwrap().as_str()),
            ("HOME", "/root"),
            ("LANG", "C.UTF-8"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/0/bus"),
            ("AWS_SECRET", "not-for-tools"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        // Node.js doesn't start on Windows without SystemRoot.
        env.extend(
            ["SystemRoot", "TEMP"]
                .iter()
                .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?))),
        );
        let s = Script {
            def: d,
            dir: &dirs.tool,
            project: &dirs.project,
            env: &env,
            declared: declared
                .iter()
                .map(|(k, v)| (k.to_string(), SecretString::from(v.to_string())))
                .collect(),
            cancel: &CancellationToken::new(),
        };
        run(sb, s, &args).await
    }

    /// Without a sandbox, and with one when this computer has it.
    async fn both() -> Vec<Sandbox> {
        let found = Sandbox::detect().await;
        let mut v = vec![Sandbox::none("test")];
        if found.status().on {
            v.push(found);
        } else {
            eprintln!("no sandbox here: {}", found.status().note);
        }
        v
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tool_sees_only_declared_env() {
        let d = def(Runtime::Bash, "env | cut -d= -f1 | sort", Permissions::default());
        let ds = dirs(&d);
        for sb in both().await {
            let r = go(&sb, &d, &ds, json!({}), &[("DEPLOY_HOST", "pi")]).await.unwrap();
            let mut names: Vec<&str> = r.stdout.lines().collect();
            names.retain(|n| !["PWD", "SHLVL", "_", "OLDPWD"].contains(n));
            assert_eq!(names, ["DEPLOY_HOST", "HOME", "LANG", "PATH"], "{r:?}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_metachar_args_are_inert_json() {
        let d = def(Runtime::Bash, "cat", Permissions::default());
        let ds = dirs(&d);
        let args = json!({"x": "; rm -rf / $(whoami) `id` \"' \n |"});
        for sb in both().await {
            let r = go(&sb, &d, &ds, args.clone(), &[]).await.unwrap();
            assert_eq!(serde_json::from_str::<Value>(&r.stdout).unwrap(), args);
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_sandbox_holds_a_tool_to_its_permissions() {
        let sb = Sandbox::detect().await;
        if !sb.status().on {
            eprintln!("skipped: {}", sb.status().note);
            return;
        }
        let probe = "t() { if eval \"$2\" >/dev/null 2>&1; then echo \"$1 yes\"; else echo \"$1 no\"; fi; }
            t read 'cat \"$P/in.txt\"'; t write 'echo x > \"$P/out.txt\"'; t tool 'echo x > /tool/main.sh'
            t home 'ls /root /home'; t bus 'ls /run/user'; t net '[ $(ls /sys/class/net 2>/dev/null | wc -l) -gt 1 ] || grep -q : <(tail -n +4 /proc/net/dev)'
            t scratch 'echo x > /tmp/x'; t procs '[ $(ls -d /proc/[0-9]* | wc -l) -gt 8 ]'";
        let cases = [
            (FsAccess::None, false, ["read no", "write no"]),
            (FsAccess::ProjectRead, false, ["read yes", "write no"]),
            (FsAccess::ProjectWrite, false, ["read yes", "write yes"]),
            (FsAccess::None, true, ["read no", "write no"]),
        ];
        for (fs, net, want) in cases {
            let network = if net {
                vec!["api.example.com".to_string()]
            } else {
                vec![]
            };
            let d = def(
                Runtime::Bash,
                probe,
                Permissions {
                    fs,
                    network,
                    ..Default::default()
                },
            );
            let ds = dirs(&d);
            let p = ds.project.display().to_string();
            let r = go(&sb, &d, &ds, json!({}), &[("P", &p)]).await.unwrap();
            for w in want
                .iter()
                .chain(&["tool no", "home no", "bus no", "scratch yes", "procs no"])
            {
                assert!(r.stdout.lines().any(|l| l == *w), "{fs:?}: expected {w} in {r:?}");
            }
            if !net {
                assert!(r.stdout.lines().any(|l| l == "net no"), "{r:?}");
            }
            assert_eq!(ds.project.join("out.txt").exists(), fs == FsAccess::ProjectWrite);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn limits_stop_the_tool_and_what_it_started() {
        for sb in both().await {
            let d = def(Runtime::Bash, "echo no >&2; exit 3", Permissions::default());
            let r = go(&sb, &d, &dirs(&d), json!({}), &[]).await.unwrap();
            assert!(
                !r.ok && r.error.contains("exit code 3") && r.error.ends_with("no"),
                "{r:?}"
            );

            let d = def(Runtime::Bash, "yes", Permissions::default());
            let r = go(&sb, &d, &dirs(&d), json!({}), &[]).await.unwrap();
            assert!(!r.ok && r.error.contains("more than 256 KB"), "{}", r.error);

            // A process left in the background doesn't hold up the result, and doesn't survive.
            let d = def(
                Runtime::Bash,
                "(sleep 3; echo late > late.txt) & echo done",
                Permissions {
                    fs: FsAccess::ProjectWrite,
                    ..Default::default()
                },
            );
            let ds = dirs(&d);
            let t = std::time::Instant::now();
            let r = go(&sb, &d, &ds, json!({}), &[]).await.unwrap();
            assert!(r.ok && r.stdout == "done" && t.elapsed().as_secs_f32() < 2.5, "{r:?}");
            tokio::time::sleep(Duration::from_millis(3500)).await;
            assert!(!ds.project.join("late.txt").exists());

            let mut d = def(Runtime::Bash, "sleep 30", Permissions::default());
            d.manifest.timeout_secs = 1;
            assert!(
                go(&sb, &d, &dirs(&d), json!({}), &[])
                    .await
                    .unwrap_err()
                    .contains("longer than")
            );
        }
    }

    #[tokio::test]
    async fn python_and_node_read_json() {
        for (rt, code) in [
            (
                Runtime::Python,
                "import json,sys\nprint(json.load(sys.stdin)['x'].upper())",
            ),
            (
                Runtime::Node,
                "let s='';process.stdin.on('data',c=>s+=c).on('end',()=>console.log(JSON.parse(s).x.toUpperCase()))",
            ),
        ] {
            let d = def(rt, code, Permissions::default());
            let ds = dirs(&d);
            if interpreter(rt, &path_dirs()).is_err() {
                eprintln!("skipped: no {rt:?}");
                continue;
            }
            for sb in both().await {
                let r = go(&sb, &d, &ds, json!({"x": "héllo"}), &[]).await.unwrap();
                assert_eq!(r.stdout, "HÉLLO", "{r:?}");
            }
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_reads_and_writes_utf8() {
        for read in ["[Console]::In.ReadToEnd()", "$input"] {
            let code = format!("$a = {read} | ConvertFrom-Json\nWrite-Output $a.x.ToUpper()\nexit $a.code");
            let d = def(Runtime::Powershell, &code, Permissions::default());
            let ds = dirs(&d);
            // `cmd` would run this instead of the system's program.
            std::fs::write(ds.project.join("chcp.bat"), "@echo planted").unwrap();
            for code in [0, 3] {
                let args = json!({"x": "héllo & %PATH% \"", "code": code});
                let r = go(&Sandbox::none("test"), &d, &ds, args, &[]).await.unwrap();
                assert_eq!((r.stdout.as_str(), r.ok), ("HÉLLO & %PATH% \"", code == 0), "{r:?}");
                assert!(code == 0 || r.error.contains("exit code 3"), "{r:?}");
            }
        }
    }

    #[test]
    fn only_the_program_of_a_home_install_is_shown() {
        let home = Path::new("/home/u");
        let d = |p: &str| install_dir(Path::new(p), Some(home));
        assert_eq!(
            d("/home/u/.nvm/versions/node/v22/bin/node"),
            Path::new("/home/u/.nvm/versions/node/v22")
        );
        assert_eq!(d("/home/u/.local/bin/node"), Path::new("/home/u/.local/bin/node"));
        assert_eq!(d("/home/u/bin/node"), Path::new("/home/u/bin/node"));
        assert_eq!(d("/home/bin/node"), Path::new("/home/bin/node"));
    }
}
