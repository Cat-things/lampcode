//! Sensitive file guard (SECURITY.md, rule 6).
//!
//! Every path a tool touches goes through [`Guard::check_path`] first. It resolves the path the
//! way the filesystem will (relative to the project, `..` folded, symlinks followed, Windows
//! verbatim prefixes removed) and reports whether the result is inside the project and whether it
//! looks like it holds secrets. Tools then act on the resolved path, never on the raw argument,
//! so what was checked is what gets read or written.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::{Component, Path, PathBuf};

/// Built-in deny list, in the same format as the user's additions:
/// `name*` matches a file or folder name anywhere, `dir/` matches a folder and everything in
/// it, and a pattern with a `/` inside matches that run of path segments anywhere.
pub const DEFAULT_DENY: &[&str] = &[
    ".env*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.keystore",
    "id_rsa*",
    "id_dsa*",
    "id_ecdsa*",
    "id_ed25519*",
    ".ssh/",
    ".aws/",
    ".gnupg/",
    ".kube/",
    ".docker/config.json",
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    "credentials*.json",
    "*.kdbx",
    // Browser profiles (cookies, saved passwords, session tokens).
    ".mozilla/",
    "Mozilla/Firefox/",
    ".config/google-chrome/",
    ".config/chromium/",
    ".config/BraveSoftware/",
    ".config/microsoft-edge/",
    "Google/Chrome/User Data/",
    "Microsoft/Edge/User Data/",
    "BraveSoftware/Brave-Browser/User Data/",
    "Chromium/User Data/",
];

/// Template files that match `.env*` but are meant to be committed and hold no secrets.
const EXEMPT: &[&str] = &[".env.example", ".env.sample", ".env.template", ".env.dist"];

/// What the guard found out about one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCheck {
    /// The resolved absolute path. Tools act on this, not on what the model sent.
    pub path: PathBuf,
    /// Relative to the project when inside it, absolute otherwise. For approval cards and output.
    pub display: String,
    pub inside: bool,
    /// The deny pattern that matched, when the path looks like it holds secrets.
    pub secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathVerdict {
    Allowed,
    NeedsSecretApproval(String),
    OutsideProject,
}

impl PathCheck {
    /// Secrets come first: a secret-looking file outside the project still needs the per-file
    /// approval, which says more than "outside the project".
    pub fn verdict(&self) -> PathVerdict {
        match (&self.secret, self.inside) {
            (Some(p), _) => PathVerdict::NeedsSecretApproval(format!("matches the sensitive file pattern `{p}`")),
            (None, false) => PathVerdict::OutsideProject,
            (None, true) => PathVerdict::Allowed,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Guard {
    root: PathBuf,
    patterns: Vec<String>,
    set: GlobSet,
    exempt: GlobSet,
}

fn glob(pattern: &str) -> Result<globset::Glob, String> {
    GlobBuilder::new(pattern)
        .case_insensitive(true)
        .literal_separator(true)
        .backslash_escape(false)
        .build()
        .map_err(|e| format!("bad pattern `{pattern}`: {e}"))
}

/// Check user deny-list entries before they are saved.
pub fn validate_patterns(patterns: &[String]) -> Result<(), String> {
    for p in patterns.iter().filter(|p| !p.trim().is_empty()) {
        for g in expand(p) {
            glob(&g)?;
        }
    }
    Ok(())
}

/// The globs one deny-list entry compiles to.
fn expand(pattern: &str) -> Vec<String> {
    let p = pattern.trim().replace('\\', "/");
    let p = p.trim_start_matches("./").trim_start_matches('/');
    if let Some(dir) = p.strip_suffix('/') {
        vec![format!("**/{dir}"), format!("**/{dir}/**")]
    } else {
        // A file pattern also covers a folder of that name and everything in it.
        vec![format!("**/{p}"), format!("**/{p}/**")]
    }
}

impl Guard {
    /// A guard for `root` (the project folder) with the default deny list plus `extra` patterns.
    pub fn new(root: &Path, extra: &[String]) -> Result<Self, String> {
        let root = canonical_dir(root)?;
        let mut patterns: Vec<String> = DEFAULT_DENY.iter().map(|s| s.to_string()).collect();
        patterns.extend(extra.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
        let mut b = GlobSetBuilder::new();
        let mut owners = Vec::new();
        for p in &patterns {
            for g in expand(p) {
                b.add(glob(&g)?);
                owners.push(p.clone());
            }
        }
        let mut e = GlobSetBuilder::new();
        for x in EXEMPT {
            e.add(glob(&format!("**/{x}"))?);
        }
        Ok(Self {
            root,
            patterns: owners,
            set: b.build().map_err(|e| e.to_string())?,
            exempt: e.build().map_err(|e| e.to_string())?,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The deny pattern `path` matches, if any. Works on any absolute or relative path string.
    pub fn secret_pattern(&self, path: &Path) -> Option<String> {
        let s = path.to_string_lossy().replace('\\', "/");
        let s = s.trim_start_matches("//?/");
        if self.exempt.is_match(s) {
            return None;
        }
        self.set.matches(s).first().map(|&i| self.patterns[i].clone())
    }

    /// The first word of a shell command that names a secret file, with the pattern it matches.
    ///
    /// Words are read a few ways (quotes as separators, quotes and escapes removed, quoted parts
    /// whole) and looked up from `cwd`, so links to secrets count too. A command can still reach a
    /// secret without naming it (`cat *`, a script): this is a check on the text, not a sandbox.
    pub fn secret_in_command(&self, command: &str, cwd: &Path) -> Option<(String, String)> {
        const ESCAPED_SPACE: char = '\0';
        let quote = |c: char| matches!(c, '"' | '\'' | '`');
        let separator = |c: char| c.is_whitespace() || ";|&<>(){}=,:$@".contains(c);
        let marked = command.replace("\\ ", "\0");
        let bare: String = marked.chars().filter(|&c| !quote(c) && c != '\\').collect();
        marked
            .split(|c| separator(c) || quote(c))
            .chain(bare.split(separator))
            .chain(marked.split(quote))
            .map(|w| w.trim().replace(ESCAPED_SPACE, " "))
            .filter(|w| !w.is_empty())
            .find_map(|w| {
                let linked = || {
                    let path = cwd.join(&w);
                    path.exists().then(|| self.check_path(&path).ok()?.secret).flatten()
                };
                let pattern = self.secret_pattern(Path::new(&w)).or_else(linked)?;
                Some((w, pattern))
            })
    }

    /// Resolve `raw` (absolute, or relative to the project) and classify it.
    pub fn check_path(&self, raw: &Path) -> Result<PathCheck, String> {
        let joined = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            self.root.join(raw)
        };
        let lexical = simplify(&lexical_normalize(&joined));
        let resolved = resolve_existing(&lexical)?;
        let secret = self
            .secret_pattern(&resolved)
            .or_else(|| self.secret_pattern(&lexical))
            .or_else(|| self.secret_pattern(raw));
        let inside = starts_with(&resolved, &self.root);
        let display = if inside {
            let rel = strip_prefix(&resolved, &self.root);
            let s = rel.to_string_lossy().replace('\\', "/");
            if s.is_empty() { ".".into() } else { s }
        } else {
            resolved.to_string_lossy().into_owned()
        };
        Ok(PathCheck {
            path: resolved,
            display,
            inside,
            secret,
        })
    }
}

fn canonical_dir(root: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(root)
        .map(|p| simplify(&p))
        .map_err(|e| format!("the project folder {} is not readable: {e}", root.display()))
}

/// Fold `.` and `..` without touching the filesystem. `..` above the root stays at the root.
pub fn lexical_normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                let at_root = matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_))
                );
                if !at_root {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Remove Windows verbatim prefixes (`\\?\C:\x` to `C:\x`, `\\?\UNC\h\s` to `\\h\s`).
pub fn simplify(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

/// Canonicalize the longest existing ancestor (following symlinks, expanding Windows short
/// names) and append the parts that don't exist yet.
fn resolve_existing(p: &Path) -> Result<PathBuf, String> {
    let mut base = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&base) {
            Ok(real) => {
                let mut out = simplify(&real);
                for part in tail.iter().rev() {
                    out.push(part);
                }
                return Ok(out);
            }
            Err(_) => {
                let Some(name) = base.file_name().map(|n| n.to_os_string()) else {
                    return Err(format!("{} can not be resolved", p.display()));
                };
                tail.push(name);
                if !base.pop() {
                    return Err(format!("{} can not be resolved", p.display()));
                }
            }
        }
    }
}

fn eq_component(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Component-wise prefix test, case-insensitive on Windows.
pub fn starts_with(path: &Path, root: &Path) -> bool {
    let mut p = path.components();
    for r in root.components() {
        match p.next() {
            Some(c) if eq_component(c.as_os_str(), r.as_os_str()) => {}
            _ => return false,
        }
    }
    true
}

fn strip_prefix(path: &Path, root: &Path) -> PathBuf {
    path.components().skip(root.components().count()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, Guard) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();
        let g = Guard::new(dir.path(), &[]).unwrap();
        (dir, g)
    }

    fn secret(g: &Guard, p: &str) -> bool {
        g.check_path(Path::new(p)).unwrap().secret.is_some()
    }

    #[test]
    fn every_default_pattern_is_caught() {
        let (_d, g) = project();
        for p in [
            ".env",
            ".env.local",
            "config/.env.production",
            "certs/server.pem",
            "tls/private.key",
            "store.p12",
            "id_rsa",
            "id_rsa.pub",
            "keys/id_ed25519",
            "home/.ssh/config",
            ".ssh/known_hosts",
            ".aws/credentials",
            ".gnupg/pubring.kbx",
            "credentials.json",
            "gcp/credentials-prod.json",
            "vault.kdbx",
            ".mozilla/firefox/abc.default/cookies.sqlite",
            "AppData/Local/Google/Chrome/User Data/Default/Cookies",
            ".config/google-chrome/Default/Login Data",
            ".git-credentials",
            ".npmrc",
        ] {
            assert!(secret(&g, p), "{p} should be secret");
        }
        for p in [
            "src/main.rs",
            "README.md",
            "environment.ts",
            "keyboard.rs",
            "src/key.rs",
            ".env.example",
        ] {
            assert!(!secret(&g, p), "{p} should not be secret");
        }
    }

    #[test]
    fn guard_blocks_case_and_symlink_variants() {
        let (d, g) = project();
        for p in [
            ".ENV",
            ".Env.Local",
            "ID_RSA",
            "Server.PEM",
            ".SSH/id",
            "CREDENTIALS.JSON",
        ] {
            assert!(secret(&g, p), "{p} should be secret");
        }
        // `..` tricks that come back into the project still resolve to the secret.
        assert!(secret(&g, "src/../.env"));
        assert!(secret(&g, "./src/./../id_rsa"));
        // Escaping the project with `..` is outside, not allowed.
        let up = g.check_path(Path::new("../../../etc/passwd")).unwrap();
        assert!(!up.inside);
        assert_eq!(up.verdict(), PathVerdict::OutsideProject);

        // A harmless-looking symlink that points at a secret is still a secret.
        std::fs::write(d.path().join(".env"), "TOKEN=x").unwrap();
        let link = d.path().join("notes.txt");
        let linked = make_symlink(&d.path().join(".env"), &link);
        if linked {
            let c = g.check_path(Path::new("notes.txt")).unwrap();
            assert!(c.secret.is_some(), "symlink to .env must be secret: {c:?}");
        }
        // A symlink inside the project that points outside it is outside.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("data.txt"), "x").unwrap();
        if make_symlink(outside.path(), &d.path().join("escape")) {
            let c = g.check_path(Path::new("escape/data.txt")).unwrap();
            assert!(!c.inside, "symlinked escape must be outside: {c:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_verbatim_and_case_paths_resolve_into_the_project() {
        let (d, g) = project();
        let verbatim = format!(r"\\?\{}\src\main.rs", g.root().display());
        let c = g.check_path(Path::new(&verbatim)).unwrap();
        assert!(c.inside, "{c:?}");
        assert_eq!(c.display, "src/main.rs");
        let upper = d.path().join("SRC").join("MAIN.RS");
        assert!(g.check_path(&upper).unwrap().inside);
        let secret = format!(r"\\?\{}\.ENV", g.root().display());
        assert!(g.check_path(Path::new(&secret)).unwrap().secret.is_some());
    }

    #[test]
    fn user_deny_list_additions_apply() {
        let d = tempfile::tempdir().unwrap();
        let g = Guard::new(d.path(), &["secrets/".into(), "*.tfstate".into()]).unwrap();
        assert!(secret(&g, "secrets/db.txt"));
        assert!(secret(&g, "infra/prod.TFSTATE"));
        assert!(!secret(&g, "src/app.ts"));
    }

    #[test]
    fn display_is_project_relative_with_forward_slashes() {
        let (_d, g) = project();
        let c = g.check_path(Path::new("src/main.rs")).unwrap();
        assert_eq!(c.display, "src/main.rs");
        assert!(c.inside);
        assert_eq!(c.verdict(), PathVerdict::Allowed);
        let new = g.check_path(Path::new("src/new/deep/file.rs")).unwrap();
        assert!(new.inside, "paths that don't exist yet resolve too");
        assert_eq!(new.display, "src/new/deep/file.rs");
    }

    fn make_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            // Needs developer mode or admin; skip the check when the OS refuses.
            if target.is_dir() {
                std::os::windows::fs::symlink_dir(target, link).is_ok()
            } else {
                std::os::windows::fs::symlink_file(target, link).is_ok()
            }
        }
    }
}
