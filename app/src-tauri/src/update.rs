//! Opt-in updates from GitHub Releases (Milestone 8.1).
//!
//! Tauri's updater plugin brings its own HTTP client, so this uses the guarded one instead. The
//! packages are signed with `tauri signer`, and a package is only used when its signature is valid
//! and names that exact file. Without that second check an old signed build could be served as new.

use crate::security::net::GuardedClient;
use base64::Engine;
use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature};
use reqwest::{Method, Response, header::LOCATION};
use serde::Serialize;
use specta::Type;
use std::path::{Path, PathBuf};

const RELEASES: &str = "https://github.com/Cat-things/lampcode/releases";
/// Set by the release workflow. A build without it only links to new releases.
const PUBLIC_KEY: Option<&str> = option_env!("LAMPCODE_UPDATE_PUBKEY");
const MAX_PACKAGE: usize = 400 << 20;
const MAX_SIGNATURE: usize = 16 << 10;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    /// The release page.
    pub url: String,
    /// This copy can replace itself. Packages from a package manager and the portable zip can't.
    pub can_install: bool,
}

/// How this copy was installed, when it can replace itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Install {
    /// The Windows installer runs again over the old version.
    Setup,
    AppImage(PathBuf),
}

impl Install {
    pub fn detect() -> Option<Self> {
        if !cfg!(target_arch = "x86_64") || PUBLIC_KEY.is_none_or(str::is_empty) {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        if cfg!(windows) {
            return exe.with_file_name("uninstall.exe").is_file().then_some(Self::Setup);
        }
        // Another program's AppImage may have started this one, so the mount has to be ours.
        let mount = PathBuf::from(std::env::var_os("APPDIR")?);
        let image = PathBuf::from(std::env::var_os("APPIMAGE")?);
        (exe.starts_with(mount.canonicalize().ok()?) && image.is_file()).then_some(Self::AppImage(image))
    }

    fn file(&self, version: &str) -> String {
        match self {
            Self::Setup => format!("LampCode_{version}_x64-setup.exe"),
            Self::AppImage(_) => format!("LampCode_{version}_amd64.AppImage"),
        }
    }
}

fn parse(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.');
    let mut next = || {
        let p = parts.next()?;
        p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok())?
    };
    let v = [next()?, next()?, next()?];
    parts.next().is_none().then_some(v)
}

pub struct Releases<'a> {
    client: &'a GuardedClient,
    base: String,
    key: String,
}

impl<'a> Releases<'a> {
    pub fn new(client: &'a GuardedClient) -> Self {
        Self {
            client,
            base: RELEASES.into(),
            key: PUBLIC_KEY.unwrap_or_default().into(),
        }
    }

    async fn get(&self, url: &str) -> Result<Response, String> {
        let host = reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .ok_or("GitHub sent an address that can't be read.")?;
        self.client
            .request_once_to_no_redirect(Method::GET, url, &host)
            .map_err(|e| e.to_string())?
            .send()
            .await
            .map_err(|_| "GitHub can't be reached right now.".to_string())
    }

    /// The newer release, if there is one. `/releases/latest` redirects to its page, so this is a
    /// single request that sends nothing but the address.
    pub async fn newer_than(&self, current: &str, install: Option<&Install>) -> Result<Option<UpdateInfo>, String> {
        let res = self.get(&format!("{}/latest", self.base)).await?;
        if !res.status().is_redirection() {
            return Err(format!(
                "GitHub answered {} to the update check.",
                res.status().as_u16()
            ));
        }
        let to = res
            .headers()
            .get(LOCATION)
            .and_then(|l| l.to_str().ok())
            .unwrap_or_default();
        // Without a release the redirect goes to the list.
        let Some(version) = to.rsplit_once("/releases/tag/v").map(|(_, v)| v) else {
            return Ok(None);
        };
        let (Some(new), Some(old)) = (parse(version), parse(current)) else {
            return Ok(None);
        };
        Ok((new > old).then(|| UpdateInfo {
            version: version.into(),
            url: format!("{}/tag/v{version}", self.base),
            can_install: install.is_some(),
        }))
    }

    /// Download one release file. GitHub sends downloads on to its storage host.
    async fn download(&self, version: &str, file: &str, max: usize) -> Result<Vec<u8>, String> {
        let mut url = format!("{}/download/v{version}/{file}", self.base);
        for _ in 0..4 {
            let res = self.get(&url).await?;
            if res.status().is_redirection() {
                let to = res
                    .headers()
                    .get(LOCATION)
                    .and_then(|l| l.to_str().ok())
                    .unwrap_or_default();
                let next = res
                    .url()
                    .join(to)
                    .map_err(|_| "GitHub sent an address that can't be read.")?;
                let host = next.host_str().unwrap_or_default();
                let github =
                    next.scheme() == "https" && (host == "github.com" || host.ends_with(".githubusercontent.com"));
                if !github && next.origin() != res.url().origin() {
                    return Err(format!("The download was sent to {host}, which isn't GitHub."));
                }
                url = next.into();
                continue;
            }
            if !res.status().is_success() {
                return Err(format!("GitHub answered {} for {file}.", res.status().as_u16()));
            }
            let mut data = Vec::new();
            let mut body = res.bytes_stream();
            while let Some(part) = body.next().await {
                data.extend_from_slice(&part.map_err(|_| "The download was interrupted.")?);
                if data.len() > max {
                    return Err(format!("{file} is larger than expected."));
                }
            }
            return Ok(data);
        }
        Err("The download was redirected too often.".into())
    }

    /// Download the package for `version` and check its signature.
    pub async fn package(&self, version: &str, install: &Install) -> Result<Vec<u8>, String> {
        if parse(version).is_none() {
            return Err("That isn't a version.".into());
        }
        let file = install.file(version);
        let signature = self.download(version, &format!("{file}.sig"), MAX_SIGNATURE).await?;
        let data = self.download(version, &file, MAX_PACKAGE).await?;
        verify(&self.key, &signature, &file, &data)?;
        Ok(data)
    }
}

/// Both the key and the signature are minisign files that `tauri signer` wrapped in base64.
fn verify(key: &str, signature: &[u8], file: &str, data: &[u8]) -> Result<(), String> {
    let bad = || format!("The signature of {file} is not valid, so nothing was installed.");
    let unwrap = |text: &[u8]| {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(text.trim_ascii())
            .ok()?;
        String::from_utf8(raw).ok()
    };
    let key = unwrap(key.as_bytes())
        .and_then(|k| PublicKey::decode(&k).ok())
        .ok_or("This build has no update key.")?;
    let signature = unwrap(signature)
        .and_then(|s| Signature::decode(&s).ok())
        .ok_or_else(bad)?;
    key.verify(data, &signature, false).map_err(|_| bad())?;
    // The comment is covered by the signature.
    let named = signature
        .trusted_comment()
        .split('\t')
        .find_map(|p| p.strip_prefix("file:"));
    if named == Some(file) { Ok(()) } else { Err(bad()) }
}

/// Put a verified package in place. LampCode has to exit (setup) or restart (AppImage) afterwards.
pub fn apply(install: &Install, data: &[u8]) -> std::io::Result<()> {
    match install {
        Install::AppImage(image) => replace(image, data),
        Install::Setup => {
            let dir = tempfile::Builder::new().prefix("lampcode-update").tempdir()?.keep();
            let setup = dir.join("LampCode-setup.exe");
            std::fs::write(&setup, data)?;
            // Show only progress, start LampCode again, keep the user's data.
            std::process::Command::new(setup)
                .args(["/P", "/R", "/UPDATE"])
                .spawn()?;
            Ok(())
        }
    }
}

/// Swap a file in one step, so an interrupted update leaves the old version.
fn replace(target: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let target = target.canonicalize()?;
    let mut new = tempfile::Builder::new()
        .prefix(".lampcode-update")
        .tempfile_in(target.parent().unwrap_or(Path::new("/")))?;
    new.write_all(data)?;
    new.as_file().set_permissions(target.metadata()?.permissions())?;
    new.as_file().sync_all()?;
    new.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::net::Allowlist;
    use axum::Router;
    use axum::http::{StatusCode, Uri};
    use axum::response::{IntoResponse, Redirect};

    // Made with `tauri signer` for this test: the text "new version", signed as
    // LampCode_0.2.0_amd64.AppImage. The private key was thrown away.
    const KEY: &str = include_str!("../tests/fixtures/update/key.pub");
    const SIG: &str = include_str!("../tests/fixtures/update/package.sig");
    const DATA: &[u8] = b"new version";

    async fn serve(latest: &'static str, body: &'static [u8]) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let app = Router::new().fallback(move |uri: Uri| async move {
            match uri.path() {
                "/latest" => Redirect::temporary(latest).into_response(),
                "/away" => body.into_response(),
                p if p.starts_with("/download/v6.6.6/") => {
                    Redirect::temporary("https://evil.example/x").into_response()
                }
                p if p.ends_with(".sig") => SIG.into_response(),
                p if p.starts_with("/download/") => Redirect::temporary("/away").into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        });
        tokio::spawn(async move { axum::serve(l, app).await });
        base
    }

    fn releases(client: &GuardedClient, base: String) -> Releases<'_> {
        Releases {
            client,
            base,
            key: KEY.into(),
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parse("0.10.0") > parse("0.9.9"));
        for bad in ["1.0", "1.0.0-beta", "1.0.0.0", "", "a.b.c", "+1.0.0", "../..", "1..0"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn only_a_newer_release_counts() {
        let client = GuardedClient::new(Allowlist::new());
        let image = Install::AppImage("x".into());
        for (to, current, found) in [
            ("https://github.com/x/releases/tag/v0.2.0", "0.1.9", Some("0.2.0")),
            ("https://github.com/x/releases/tag/v0.2.0", "0.2.0", None),
            ("https://github.com/x/releases/tag/v0.2.0", "0.3.0", None),
            ("https://github.com/x/releases/tag/nightly", "0.1.0", None),
            ("https://github.com/x/releases", "0.1.0", None),
        ] {
            let r = releases(&client, serve(to, DATA).await);
            let info = r.newer_than(current, Some(&image)).await.unwrap();
            assert_eq!(info.as_ref().map(|i| i.version.as_str()), found, "{to} {current}");
            assert!(info.is_none_or(|i| i.can_install));
        }
        // Nothing joins the allowlist.
        assert!(client.allowlist().entries().is_empty());
    }

    #[tokio::test]
    async fn an_update_replaces_the_app_only_with_a_valid_signature() {
        let client = GuardedClient::new(Allowlist::new());
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("LampCode.AppImage");
        std::fs::write(&app, "old").unwrap();
        let install = Install::AppImage(app.clone());

        let r = releases(&client, serve("/", b"tampered").await);
        assert!(r.package("0.2.0", &install).await.unwrap_err().contains("not valid"));
        let r = releases(&client, serve("/", DATA).await);
        // The same signed file offered as a newer version.
        assert!(r.package("0.3.0", &install).await.unwrap_err().contains("not valid"));
        assert!(r.package("6.6.6", &install).await.unwrap_err().contains("evil.example"));
        assert!(r.package("../x", &install).await.is_err());

        let data = r.package("0.2.0", &install).await.unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&app, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        apply(&install, &data).unwrap();
        assert_eq!(std::fs::read(&app).unwrap(), DATA);
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&app.metadata().unwrap().permissions()) & 0o777,
            0o755
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_build_without_a_key_installs_nothing() {
        let e = verify("", SIG.as_bytes(), "LampCode_0.2.0_amd64.AppImage", DATA).unwrap_err();
        assert!(e.contains("no update key"));
    }
}
