//! Stand-in for an external agent CLI (claude, codex, ...), used by the adapter tests.
//! Built as a cargo example so it is a real executable on Windows and Linux alike.
//!
//! The prompt selects the behaviour. It comes from the file after `--message-file` if given,
//! else from stdin if anything was piped, else from the last argument. Modes:
//! `MODE:echo <text>`, `MODE:stream`, `MODE:env <NAME>`, `MODE:hop`, `MODE:args`, `MODE:fail`,
//! `MODE:lines` (line count), `MODE:len <text>` (length of the text), `MODE:file` (path given to
//! `--message-file`), `MODE:noisy` (floods stderr then exits 4), `MODE:hang`, and
//! `MODE:spawn <pidfile>` / `MODE:orphan <pidfile>` (start a grandchild that holds stdout and record its
//! pid; `spawn` then waits, `orphan` exits at once).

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
        // Lets tests prove whether the binary was executed at all.
        if let Ok(me) = std::env::current_exe() {
            let _ = std::fs::write(format!("{}.ran", me.display()), "x");
        }
        println!("mock-agent 1.2.3");
        return;
    }
    if args.first().map(String::as_str) == Some("--sleep") {
        std::thread::sleep(Duration::from_secs(120));
        return;
    }
    let file_arg = args
        .iter()
        .position(|a| a == "--message-file")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let mut piped = String::new();
    if file_arg.is_none() {
        let _ = std::io::stdin().read_to_string(&mut piped);
    }
    let prompt = if let Some(f) = &file_arg {
        std::fs::read_to_string(f).unwrap_or_default()
    } else if !piped.is_empty() {
        piped
    } else {
        args.last().cloned().unwrap_or_default()
    };
    if let Some(at) = prompt.find("MODE:lines") {
        let _ = at;
        say(&prompt.lines().count().to_string());
        return;
    }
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
        "MODE:len" => say(&rest.len().to_string()),
        "MODE:file" => say(file_arg.as_deref().unwrap_or("<none>")),
        "MODE:hang" => std::thread::sleep(Duration::from_secs(120)),
        "MODE:noisy" => {
            let mut err = std::io::stderr();
            for _ in 0..400 {
                err.write_all(&[b'x'; 1024]).expect("stderr stays open");
            }
            err.write_all(
                b"
END-OF-STDERR",
            )
            .expect("stderr stays open");
            std::process::exit(4);
        }
        "MODE:orphan" => {
            let exe = std::env::current_exe().expect("own path");
            #[allow(clippy::zombie_processes)] // outlives this process on purpose
            let child = std::process::Command::new(exe)
                .arg("--sleep")
                .spawn()
                .expect("spawn grandchild");
            std::fs::write(rest.trim(), child.id().to_string()).expect("write pid file");
            say("done");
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
