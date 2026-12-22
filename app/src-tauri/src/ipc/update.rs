//! Commands for opt-in updates. The setting is checked here, so nothing contacts GitHub while it
//! is off, whatever the frontend asks.

use super::ui_err;
use crate::providers::hub::Hub;
use crate::storage::Db;
use crate::storage::settings::UpdateCheck;
use crate::update::{Install, Releases, UpdateInfo, apply};
use tauri::{AppHandle, State};

async fn enabled(db: &Db) -> Result<bool, String> {
    Ok(db.settings().await.map_err(ui_err)?.update_check == UpdateCheck::Enabled)
}

/// The newer version, or nothing when this is the latest or update checks are off.
#[tauri::command]
#[specta::specta]
pub async fn update_check(db: State<'_, Db>, hub: State<'_, Hub>) -> Result<Option<UpdateInfo>, String> {
    if !enabled(&db).await? {
        return Ok(None);
    }
    Releases::new(hub.client())
        .newer_than(env!("CARGO_PKG_VERSION"), Install::detect().as_ref())
        .await
}

/// Download, verify and install, then start the new version.
#[tauri::command]
#[specta::specta]
pub async fn update_install(app: AppHandle, db: State<'_, Db>, hub: State<'_, Hub>) -> Result<(), String> {
    if !enabled(&db).await? {
        return Err("Update checks are off.".into());
    }
    let install = Install::detect().ok_or("This copy can't update itself. Download the new version instead.")?;
    let releases = Releases::new(hub.client());
    let info = releases
        .newer_than(env!("CARGO_PKG_VERSION"), Some(&install))
        .await?
        .ok_or("This is already the latest version.")?;
    let data = releases.package(&info.version, &install).await?;
    apply(&install, &data).map_err(ui_err)?;
    match install {
        Install::Setup => app.exit(0),
        Install::AppImage(_) => app.restart(),
    }
    Ok(())
}
