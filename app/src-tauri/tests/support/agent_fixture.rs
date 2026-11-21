//! Locates the mock agent CLI example and lays it out as a fake install directory.

use std::path::{Path, PathBuf};

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// Path of the built `mock_agent_cli` example, building it if `cargo test` did not.
pub fn mock_binary() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    let examples = me.parent().unwrap().parent().unwrap().join("examples");
    let bin = examples.join(exe_name("mock_agent_cli"));
    if !bin.exists() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "--example", "mock_agent_cli"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("run cargo build");
        assert!(status.success(), "building the mock agent CLI failed");
    }
    bin
}

/// A temp directory holding a copy of the mock named like the real CLI (`claude`, `codex`, ...).
pub fn install_as(dir: &Path, name: &str) -> PathBuf {
    let dest = dir.join(exe_name(name));
    std::fs::copy(mock_binary(), &dest).expect("copy mock agent");
    dest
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
