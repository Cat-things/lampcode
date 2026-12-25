//! The vault (Milestone 7.6): secrets the agent can use but never read. Values live in the key
//! store; names, scopes and the usage log are in the database. The agent sees names, scopes and
//! hints. A value goes into one approved command or request, and is masked in what comes back.

use super::keys::{KeyError, KeyStore};
use super::mask::Mask;
use super::net::{GuardedClient, normalize_host};
use age::secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::{Arc, Mutex};

/// Shorter values can't be masked without wrecking ordinary output.
const MIN_VALUE: usize = 8;
const MAX_VALUE: usize = 16 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VaultScope {
    /// Command prefixes that may get it (`gh`, `npm publish`). `*` means any command.
    pub commands: Vec<String>,
    /// Hosts it may be sent to in a request header.
    pub hosts: Vec<String>,
}

/// What everyone but the vault itself knows about an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VaultEntry {
    pub name: String,
    pub scope: VaultScope,
    /// A few characters to recognise the value by.
    pub hint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum VaultAction {
    Command,
    Request,
    Tool,
    Reveal,
}

/// One line of the usage log. Never holds a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct VaultUse {
    pub entry: String,
    pub action: VaultAction,
    /// The command or request.
    pub detail: String,
    pub chat: Option<String>,
    pub allowed: bool,
    /// Unix milliseconds.
    #[specta(type = f64)]
    pub at: i64,
}

pub fn key_id(name: &str) -> String {
    format!("vault:{name}")
}

/// Variables that change how programs start or run: a secret under such a name would do more
/// than be read.
fn reserved(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "PATH",
        "PATHEXT",
        "HOME",
        "USERPROFILE",
        "SHELL",
        "COMSPEC",
        "ENV",
        "BASH_ENV",
        "IFS",
        "PS4",
        "PROMPT_COMMAND",
        "SHELLOPTS",
        "BASHOPTS",
        "TERM",
        "PAGER",
        "GIT_PAGER",
        "EDITOR",
        "VISUAL",
        "NODE_OPTIONS",
        "PYTHONPATH",
        "PYTHONSTARTUP",
        "PERL5LIB",
        "PERL5OPT",
        "RUBYOPT",
        "RUBYLIB",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
    ];
    NAMES.contains(&name)
        || ["LD_", "DYLD_", "LAMPCODE_", "GIT_CONFIG", "GIT_SSH"]
            .iter()
            .any(|p| name.starts_with(p))
}

pub fn check_name(name: &str) -> Result<(), String> {
    let shaped = name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !shaped {
        return Err("Use a name like GITHUB_TOKEN: capital letters, digits and underscores.".into());
    }
    if reserved(name) {
        return Err(format!(
            "{name} already means something to programs. Pick another name."
        ));
    }
    Ok(())
}

pub fn check_value(value: &str) -> Result<(), String> {
    match value.len() {
        n if n < MIN_VALUE => Err(format!(
            "The value needs at least {MIN_VALUE} characters, so it can be found and hidden in output."
        )),
        n if n > MAX_VALUE => Err("The value is too long.".into()),
        _ if value.contains('\0') => Err("The value holds a character that can't be passed to a program.".into()),
        _ => Ok(()),
    }
}

impl VaultScope {
    pub fn cleaned(self) -> Result<Self, String> {
        let tidy = |v: Vec<String>| {
            let mut out: Vec<String> = Vec::new();
            for s in v {
                let s = s.trim().to_string();
                if !s.is_empty() && !out.contains(&s) {
                    out.push(s);
                }
            }
            out
        };
        let hosts: Vec<String> = tidy(self.hosts).iter().map(|h| normalize_host(h)).collect();
        for h in &hosts {
            let parsed = url::Url::parse(&format!("https://{h}/")).ok();
            if parsed.and_then(|u| u.host_str().map(|x| x == h)) != Some(true) {
                return Err(format!("{h} is not a host name. Write it like api.github.com."));
            }
        }
        let commands = tidy(self.commands);
        if commands.is_empty() && hosts.is_empty() {
            return Err("Name at least one command or host that may use it.".into());
        }
        Ok(Self { commands, hosts })
    }
}

impl VaultEntry {
    pub fn allows_command(&self, command: &str) -> bool {
        use crate::agent::permissions::{AllowRule, command_allowed};
        self.scope
            .commands
            .iter()
            .any(|p| p == "*" || command_allowed(command, &[AllowRule::Command { prefix: p.clone() }]))
    }
    pub fn allows_host(&self, host: &str) -> bool {
        self.scope.hosts.contains(&normalize_host(host))
    }
}

/// The first four and last two characters, for values long enough that this gives little away.
pub fn hint(value: &str) -> String {
    let chars: Vec<char> = value.trim().chars().collect();
    if chars.len() < 16 || value.contains('\n') {
        return "••••".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}…{tail}")
}

/// The values themselves, and the mask built from them.
type Used = (Vec<(String, SecretString)>, Arc<Mask>);

/// Values used since the app started. Every later tool result is masked with them, in any chat:
/// a command can write a value to a file that is read much later.
#[derive(Default)]
pub struct UsedSecrets(Mutex<Used>);

impl UsedSecrets {
    pub fn add(&self, values: &[(String, SecretString)]) {
        let mut g = self.0.lock().unwrap();
        let before = g.0.len();
        for (n, v) in values {
            let known = |(a, b): &(String, SecretString)| a == n && b.expose_secret() == v.expose_secret();
            if !g.0.iter().any(known) {
                g.0.push((n.clone(), v.clone()));
            }
        }
        if g.0.len() != before {
            g.1 = Arc::new(Mask::new(&g.0));
        }
    }
    pub fn mask(&self) -> Arc<Mask> {
        Arc::clone(&self.0.lock().unwrap().1)
    }
    pub fn clear(&self) {
        *self.0.lock().unwrap() = Default::default();
    }
}

/// What an agent turn needs to use the vault.
#[derive(Clone)]
pub struct VaultAccess<'a> {
    pub keys: &'a KeyStore,
    pub used: Arc<UsedSecrets>,
    pub client: GuardedClient,
}

impl VaultAccess<'_> {
    /// Read values for one approved use, and mask them from here on.
    pub fn take(&self, names: &[String]) -> Result<Vec<(String, SecretString)>, String> {
        let mut out = Vec::new();
        for n in names {
            let v = self.keys.get(&key_id(n)).map_err(|e: KeyError| e.to_string())?;
            out.push((n.clone(), v.ok_or_else(|| format!("The vault has no value for {n}."))?));
        }
        self.used.add(&out);
        Ok(out)
    }
}

/// The system prompt section; empty when the vault is.
pub fn section(entries: &[VaultEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let list = |v: &[String]| if v.is_empty() { "none".to_string() } else { v.join(", ") };
    let mut s = String::from(
        "\n\nThe user's vault holds secrets you can use but never see. For a command, name the entries in the shell \
tool's vault argument and refer to them as environment variables ($NAME in bash, $env:NAME in PowerShell). For a web \
API, use http_request. Values are removed from the output. Never try to print, encode, save or send a value anywhere \
else, and never ask the user to paste a secret into the chat: they add it on the Vault page.\n",
    );
    for e in entries {
        s.push_str(&format!(
            "- {} ({}): commands: {}; hosts: {}\n",
            e.name,
            e.hint,
            list(&e.scope.commands),
            list(&e.scope.hosts)
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_values_and_scopes_are_checked() {
        for ok in ["GITHUB_TOKEN", "A1"] {
            check_name(ok).unwrap();
        }
        for bad in [
            "",
            "token",
            "1A",
            "A-B",
            "PATH",
            "LD_PRELOAD",
            "BASH_ENV",
            "GIT_SSH_COMMAND",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert!(check_value("short").is_err() && check_value("long enough").is_ok());
        let scope = |c: &[&str], h: &[&str]| {
            VaultScope {
                commands: c.iter().map(|s| s.to_string()).collect(),
                hosts: h.iter().map(|s| s.to_string()).collect(),
            }
            .cleaned()
        };
        assert_eq!(
            scope(&[" gh ", "gh", ""], &["API.GitHub.com."]).unwrap(),
            VaultScope {
                commands: vec!["gh".into()],
                hosts: vec!["api.github.com".into()]
            }
        );
        assert!(scope(&[], &[]).is_err());
        for bad in ["https://x.example", "x.example/path", "u@x.example", "x.example:443"] {
            assert!(scope(&[], &[bad]).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_command_scope_can_not_be_stretched_with_shell_syntax() {
        let e = |c: &str| VaultEntry {
            name: "T".into(),
            scope: VaultScope {
                commands: vec![c.into()],
                hosts: vec![],
            },
            hint: String::new(),
        };
        assert!(e("gh").allows_command("gh pr list"));
        for bad in [
            "ghost",
            "gh pr list; echo $T",
            "gh pr list | tee x",
            "echo gh",
            "gh $(env)",
        ] {
            assert!(!e("gh").allows_command(bad), "{bad}");
        }
        assert!(e("curl -H \"A: $T\" x | jq .").allows_command("curl -H \"A: $T\" x | jq ."));
        assert!(e("*").allows_command("a | b"));
    }

    #[test]
    fn a_hint_gives_little_away() {
        assert_eq!(hint("ghp_abcdefghijklmnop"), "ghp_…op");
        assert_eq!(hint("12345678"), "••••");
    }

    #[test]
    fn secret_debug_is_redacted() {
        let used = UsedSecrets::default();
        let v = SecretString::from("canary-value-123");
        used.add(&[("T".into(), v.clone())]);
        assert!(!format!("{:?} {:?}", used.mask(), v).contains("canary"));
        assert_eq!(used.mask().apply("x canary-value-123"), "x [vault:T]");
    }

    #[test]
    fn a_scope_the_user_typed_may_still_be_a_bare_program() {
        let e = VaultEntry {
            name: "T".into(),
            scope: VaultScope {
                commands: vec!["curl".into(), "python".into()],
                hosts: vec![],
            },
            hint: String::new(),
        };
        assert!(e.allows_command("curl https://api.example"));
        assert!(e.allows_command("python deploy.py"));
    }
}
