//! Stand-in for an external agent CLI (claude, codex, ...), used by the adapter tests.
//! Built as a cargo example so it is a real executable on Windows and Linux alike.
//!
//! The "prompt" (last argument, or stdin when the last argument is `-`) selects the behaviour:
//! `MODE:echo <text>`, `MODE:stream`, `MODE:env <NAME>`, `MODE:hop`, `MODE:args`, `MODE:fail`
//! and `MODE:spawn <pidfile>` (starts a grandchild, records its pid, then waits).

use std::io::{Read, Write};
use std::time::Duration;

fn say(text: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("mock-agent 1.2.3");
        return;
    }
    if args.first().map(String::as_str) == Some("--sleep") {
        std::thread::sleep(Duration::from_secs(120));
        return;
    }
    let prompt = if args.last().map(String::as_str) == Some("-") {
        let mut s = String::new();
        let _ = std::io::stdin().read_to_string(&mut s);
        s
    } else {
        args.last().cloned().unwrap_or_default()
    };
    let (mode, rest) = prompt.split_once(' ').unwrap_or((prompt.as_str(), ""));
    match mode {
        "MODE:echo" => say(rest),
        "MODE:stream" => {
            say("alpha ");
            std::thread::sleep(Duration::from_millis(150));
            say("beta");
        }
        "MODE:env" => say(&std::env::var(rest.trim()).unwrap_or_else(|_| "<unset>".into())),
        "MODE:hop" => say(&std::env::var("LAMPCODE_HOP").unwrap_or_else(|_| "<unset>".into())),
        "MODE:args" => say(&args.join("\u{1f}")),
        "MODE:fail" => {
            eprintln!("boom: something broke");
            std::process::exit(3);
        }
        "MODE:spawn" => {
            let exe = std::env::current_exe().expect("own path");
            #[allow(clippy::zombie_processes)] // the grandchild is meant to outlive nothing: the test kills it
            let child = std::process::Command::new(exe)
                .arg("--sleep")
                .spawn()
                .expect("spawn grandchild");
            std::fs::write(rest.trim(), child.id().to_string()).expect("write pid file");
            say("ready");
            std::thread::sleep(Duration::from_secs(120));
        }
        other => say(&format!("unknown mode {other}")),
    }
}
