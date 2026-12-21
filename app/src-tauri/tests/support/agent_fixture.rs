//! Locates the mock agent CLI example and lays it out as a fake install directory.

use std::path::{Path, PathBuf};

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// Path of the built `mock_agent_cli` example, as reported by cargo.
///
/// Built at most once per test process: when several test threads ran `cargo build` at the
/// same time, cargo replaced the output file (delete, then link) while another thread was
/// copying it, and the copy failed with "not found". The path comes from cargo's own artifact
/// report rather than from the test binary's location, because newer cargo versions place test
/// binaries in a different directory layout than the final example outputs.
pub fn mock_binary() -> PathBuf {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| build_example("mock_agent_cli")).clone()
}

/// Path of the built `mock_mcp_server` example.
pub fn mock_mcp_server() -> PathBuf {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| build_example("mock_mcp_server")).clone()
}

fn build_example(name: &str) -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = std::process::Command::new(cargo)
        .args(["build", "--example", name, "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("run cargo build");
    assert!(out.status.success(), "building {name} failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|msg| msg["reason"] == "compiler-artifact" && msg["target"]["name"] == name)
        .find_map(|msg| msg["executable"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| panic!("cargo reported no {name} executable"))
}

/// A temp directory holding the mock named like the real CLI (`claude`, `codex`, ...).
///
/// A hard link is used when the temp directory is on the same filesystem as the build output.
/// A fresh copy can fail to execute on Linux with ETXTBSY ("text file busy") when another test
/// thread forks while the copy's write handle is still open; a link never opens the file for
/// writing. Tests that change the installed file must replace it (remove, then write) rather than
/// write through the link, which would change the shared mock binary.
pub fn install_as(dir: &Path, name: &str) -> PathBuf {
    let dest = dir.join(exe_name(name));
    if std::fs::hard_link(mock_binary(), &dest).is_err() {
        std::fs::copy(mock_binary(), &dest).expect("copy mock agent");
    }
    dest
}

/// Replace an installed file with `bytes` without touching the file it may be linked to.
pub fn replace_installed(path: &Path, bytes: &[u8]) {
    std::fs::remove_file(path).expect("remove the installed file");
    std::fs::write(path, bytes).expect("write the replacement");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    }
}

pub fn process_alive(pid: u32) -> bool {
    if cfg!(windows) {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
    } else {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}
