//! Where Bedrock gets its AWS credentials from. A deliberately small chain:
//!
//! 1. Environment: `AWS_ACCESS_KEY_ID` + `AWS_SECRET_ACCESS_KEY` (+ optional
//!    `AWS_SESSION_TOKEN`). Env vars override saved keys, as for every provider.
//! 2. The key saved in LampCode (one JSON secret, see `creds::AwsCreds`).
//!    A key the user deliberately saved here beats an ambient file.
//! 3. The shared credentials file: `AWS_SHARED_CREDENTIALS_FILE`, else
//!    `~/.aws/credentials`, profile `AWS_PROFILE` (default `default`).
//!
//! Not supported, on purpose: SSO, IMDS / container credentials, credential
//! process, assume-role. Those need extra HTTP calls or external programs.

use super::creds::AwsCreds;
use std::path::PathBuf;

pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Env,
    Saved,
    Profile(String),
}

pub struct Resolved {
    pub creds: AwsCreds,
    pub source: Source,
}

impl Resolved {
    /// Human readable origin for the UI. Never contains a secret: at most the
    /// last four characters of the (non-secret) access key id.
    pub fn describe(&self) -> String {
        let id = self.creds.access_key_id();
        let tail: String = id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        match &self.source {
            Source::Env => format!("env AWS_ACCESS_KEY_ID ...{tail}"),
            Source::Saved => format!("saved key ...{tail}"),
            Source::Profile(name) => format!("AWS profile {name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChainError {
    /// The saved key lives in the encrypted file, which is still locked.
    #[error("the encrypted key file is locked")]
    Locked,
    #[error("{0}")]
    Invalid(String),
}

fn non_empty(env: Env, name: &str) -> Option<String> {
    env(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Resolve credentials. `saved` is only called when the environment has none.
pub fn resolve(
    env: Env,
    saved: &mut dyn FnMut() -> Result<Option<String>, ChainError>,
) -> Result<Option<Resolved>, ChainError> {
    // Half a pair in the environment is ignored rather than guessed at.
    if let (Some(id), Some(secret)) = (
        non_empty(env, "AWS_ACCESS_KEY_ID"),
        non_empty(env, "AWS_SECRET_ACCESS_KEY"),
    ) {
        return Ok(Some(Resolved {
            creds: AwsCreds::new(id, secret, non_empty(env, "AWS_SESSION_TOKEN")),
            source: Source::Env,
        }));
    }
    if let Some(text) = saved()? {
        let creds = AwsCreds::parse(&text).map_err(|e| ChainError::Invalid(format!("saved AWS credentials: {e}")))?;
        return Ok(Some(Resolved {
            creds,
            source: Source::Saved,
        }));
    }
    profile(env)
}

pub fn credentials_file(env: Env) -> Option<PathBuf> {
    if let Some(p) = non_empty(env, "AWS_SHARED_CREDENTIALS_FILE") {
        return Some(PathBuf::from(p));
    }
    let home = non_empty(env, "HOME").or_else(|| non_empty(env, "USERPROFILE"))?;
    Some(PathBuf::from(home).join(".aws").join("credentials"))
}

fn profile(env: Env) -> Result<Option<Resolved>, ChainError> {
    let name = non_empty(env, "AWS_PROFILE").unwrap_or_else(|| "default".into());
    let Some(path) = credentials_file(env) else {
        return Ok(None);
    };
    // A missing or unreadable file just means this source has nothing.
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let Some(section) = section(&text, &name) else {
        return Ok(None);
    };
    let get = |k: &str| section.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    let (Some(id), Some(secret)) = (get("aws_access_key_id"), get("aws_secret_access_key")) else {
        return Err(ChainError::Invalid(format!(
            "AWS profile \"{name}\" has no access key id and secret"
        )));
    };
    Ok(Some(Resolved {
        creds: AwsCreds::new(id, secret, get("aws_session_token")),
        source: Source::Profile(name),
    }))
}

/// Key/value pairs of one `[section]` of an INI file (`#` and `;` comments).
fn section(text: &str, wanted: &str) -> Option<Vec<(String, String)>> {
    let mut found = false;
    let mut current = false;
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(head) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = head.trim();
            // The config file spells it `[profile name]`; accept both.
            let name = name.strip_prefix("profile ").map(str::trim).unwrap_or(name);
            current = name == wanted;
            found |= current;
        } else if current && let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            if !v.is_empty() {
                out.push((k.trim().to_ascii_lowercase(), v.to_string()));
            }
        }
    }
    found.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    // Fake keys are assembled at runtime so no realistic literal sits in the source.
    fn fake_id(tag: &str) -> String {
        ["AKIA", "FAKE", tag, "0000"].concat()
    }
    fn fake_secret(tag: &str) -> String {
        ["sec", "ret", tag, "/placeholder"].concat()
    }
    fn saved_json(tag: &str) -> String {
        serde_json::json!({"access_key_id": fake_id(tag), "secret_access_key": fake_secret(tag)}).to_string()
    }

    fn env_of(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> + use<> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        move |k| m.get(k).cloned()
    }

    fn file_with(content: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("credentials");
        std::fs::write(&p, content).unwrap();
        let s = p.to_string_lossy().into_owned();
        (dir, s)
    }

    fn no_saved() -> impl FnMut() -> Result<Option<String>, ChainError> {
        || Ok(None)
    }

    #[test]
    fn env_beats_saved_and_profile_file() {
        let (_d, path) = file_with(&format!(
            "[default]\naws_access_key_id = {}\naws_secret_access_key = {}\n",
            fake_id("FILE"),
            fake_secret("FILE")
        ));
        let env = env_of(&[
            ("AWS_ACCESS_KEY_ID", fake_id("ENVX")),
            ("AWS_SECRET_ACCESS_KEY", fake_secret("ENVX")),
            ("AWS_SESSION_TOKEN", "session-tok".into()),
            ("AWS_SHARED_CREDENTIALS_FILE", path),
        ]);
        // The saved-key lookup must not even run.
        let mut saved = || -> Result<Option<String>, ChainError> { panic!("saved key consulted") };
        let r = resolve(&env, &mut saved).unwrap().unwrap();
        assert_eq!(r.source, Source::Env);
        assert_eq!(r.creds.access_key_id(), fake_id("ENVX"));
        assert_eq!(r.creds.session_token(), Some("session-tok"));
        assert_eq!(r.describe(), "env AWS_ACCESS_KEY_ID ...0000");
    }

    #[test]
    fn half_set_env_is_ignored() {
        let env = env_of(&[("AWS_ACCESS_KEY_ID", fake_id("ENVX"))]);
        let mut saved = || Ok(Some(saved_json("SAVD")));
        let r = resolve(&env, &mut saved).unwrap().unwrap();
        assert_eq!(r.source, Source::Saved);
    }

    #[test]
    fn saved_key_beats_the_profile_file() {
        let (_d, path) = file_with(&format!(
            "[default]\naws_access_key_id = {}\naws_secret_access_key = {}\n",
            fake_id("FILE"),
            fake_secret("FILE")
        ));
        let env = env_of(&[("AWS_SHARED_CREDENTIALS_FILE", path)]);
        let mut saved = || Ok(Some(saved_json("SAVD")));
        let r = resolve(&env, &mut saved).unwrap().unwrap();
        assert_eq!(r.source, Source::Saved);
        assert_eq!(r.creds.access_key_id(), fake_id("SAVD"));
        assert!(!r.describe().contains(&fake_secret("SAVD")));
    }

    #[test]
    fn profile_file_is_the_last_resort_and_honours_aws_profile() {
        let (_d, path) = file_with(&format!(
            "# comment\n[default]\naws_access_key_id = {}\naws_secret_access_key = {}\n\n\
             [work]\naws_access_key_id={}\naws_secret_access_key={}\naws_session_token = tok-work\n",
            fake_id("DFLT"),
            fake_secret("DFLT"),
            fake_id("WORK"),
            fake_secret("WORK"),
        ));
        let plain = env_of(&[("AWS_SHARED_CREDENTIALS_FILE", path.clone())]);
        let r = resolve(&plain, &mut no_saved()).unwrap().unwrap();
        assert_eq!(r.source, Source::Profile("default".into()));
        assert_eq!(r.creds.access_key_id(), fake_id("DFLT"));
        assert_eq!(r.describe(), "AWS profile default");

        let work = env_of(&[("AWS_SHARED_CREDENTIALS_FILE", path), ("AWS_PROFILE", "work".into())]);
        let r = resolve(&work, &mut no_saved()).unwrap().unwrap();
        assert_eq!(r.creds.access_key_id(), fake_id("WORK"));
        assert_eq!(r.creds.session_token(), Some("tok-work"));
        assert_eq!(r.describe(), "AWS profile work");
    }

    #[test]
    fn default_location_is_under_the_home_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".aws")).unwrap();
        std::fs::write(
            dir.path().join(".aws").join("credentials"),
            format!(
                "[default]\naws_access_key_id = {}\naws_secret_access_key = {}\n",
                fake_id("HOME"),
                fake_secret("HOME")
            ),
        )
        .unwrap();
        let home = dir.path().to_string_lossy().into_owned();
        let env = env_of(&[("HOME", home)]);
        assert!(credentials_file(&env).unwrap().ends_with(".aws/credentials") || cfg!(windows));
        let r = resolve(&env, &mut no_saved()).unwrap().unwrap();
        assert_eq!(r.creds.access_key_id(), fake_id("HOME"));
    }

    #[test]
    fn nothing_configured_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_of(&[("HOME", dir.path().to_string_lossy().into_owned())]);
        assert!(resolve(&env, &mut no_saved()).unwrap().is_none());
        // A missing profile name is "not found", not an error.
        let (_d, path) = file_with("[other]\naws_access_key_id = a\naws_secret_access_key = b\n");
        let env = env_of(&[("AWS_SHARED_CREDENTIALS_FILE", path)]);
        assert!(resolve(&env, &mut no_saved()).unwrap().is_none());
    }

    #[test]
    fn broken_sources_report_without_echoing_secrets() {
        let env = env_of(&[]);
        let mut bad = || Ok(Some(format!("not json {}", fake_secret("LEAK"))));
        let err = resolve(&env, &mut bad).err().unwrap();
        assert!(!err.to_string().contains(&fake_secret("LEAK")), "{err}");

        let (_d, path) = file_with(&format!("[default]\naws_access_key_id = {}\n", fake_id("HALF")));
        let env = env_of(&[("AWS_SHARED_CREDENTIALS_FILE", path)]);
        let err = resolve(&env, &mut no_saved()).err().unwrap();
        assert!(err.to_string().contains("default"), "{err}");

        let mut locked = || Err(ChainError::Locked);
        assert_eq!(resolve(&env_of(&[]), &mut locked).err(), Some(ChainError::Locked));
    }
}
