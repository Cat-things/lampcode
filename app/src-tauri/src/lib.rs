pub mod agent;
pub mod ipc;
pub mod mcp;
pub mod media;
pub mod providers;
pub mod pty;
pub mod security;
pub mod storage;
pub mod tools;
pub mod update;
pub mod web;

use providers::catalog::Catalog;
use providers::hub::Hub;
use providers::preset::PresetRegistry;
use security::keys::{AgeFile, KeyStore, OsKeychain};
use security::net::Allowlist;
use tauri::Manager;

/// Settings to start with. An undecodable row already comes back as defaults (with a backup kept),
/// but a read error leaves nothing to go on: defaults would allowlist providers the user disabled,
/// so every provider counts as disabled until settings can be read again.
fn startup_settings(read: Result<storage::Settings, storage::StorageError>, hub: &Hub) -> storage::Settings {
    match read {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(
                "settings could not be read at startup, all providers stay off: {}",
                security::redact(&e.to_string())
            );
            let mut disabled: Vec<String> = hub.base_urls().into_keys().collect();
            disabled.sort();
            storage::Settings {
                disabled_providers: disabled,
                ..Default::default()
            }
        }
    }
}

/// Warnings go to stderr, through `redact()`. `RUST_LOG` changes the level. Nothing is written to
/// a file.
fn log_to_stderr() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(security::redact::RedactingMakeWriter(std::io::stderr))
        .try_init();
}

fn wipe_temporary(app: &tauri::AppHandle) {
    let db = app.state::<storage::Db>();
    let media = app.state::<std::sync::Arc<media::MediaStore>>();
    let cps = app.state::<std::sync::Arc<tools::checkpoint::Checkpoints>>();
    if let Err(e) = tauri::async_runtime::block_on(ipc::wipe_temporary(&db, &media, &cps)) {
        tracing::warn!("temporary chats could not be deleted: {e}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    log_to_stderr();
    let builder = ipc::builder();
    // Read LAMPCODE_HOP once at startup: a LampCode started by an agent backend knows its depth.
    agent::hop::process();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            builder.mount_events(app);
            let data_dir = app.path().app_data_dir()?;
            let resources = app.path().resource_dir()?.join("resources");
            let db = tauri::async_runtime::block_on(storage::Db::open(&data_dir.join("lampcode.db")))?;
            let keys = KeyStore::new(
                Box::new(OsKeychain::new(ipc::KEYCHAIN_SERVICE)),
                AgeFile::new(data_dir.join("keys.age")),
            );
            let registry = PresetRegistry::load(&resources.join("providers"), Some(&data_dir.join("providers")))?;
            for w in &registry.warnings {
                tracing::warn!("{w}");
            }
            let catalog = Catalog::load(&resources.join(providers::catalog::SNAPSHOT_FILE), &data_dir);
            let hub = Hub::new(registry, catalog, Allowlist::new());
            hub.register_env_vars(&keys);
            let settings = startup_settings(tauri::async_runtime::block_on(db.settings()), &hub);
            ipc::allow_extensions(&hub, &settings);
            hub.set_params(settings.provider_params);
            hub.set_enabled_keyless(settings.remote_optin);
            hub.set_variants(settings.provider_variant);
            hub.refresh_allowlist(&keys, &settings.disabled_providers);
            app.manage(std::sync::Arc::new(tools::checkpoint::Checkpoints::new(
                db.clone(),
                data_dir.join("checkpoints"),
            )));
            app.manage(std::sync::Arc::new(media::MediaStore::new(data_dir.join("media"))));
            app.manage(db.clone());
            // Left behind when the app was killed.
            wipe_temporary(app.handle());
            app.manage(std::sync::Arc::new(tools::maker::Maker::new(
                tools::maker::store::ToolStore::new(db.clone(), data_dir.join("tools")),
            )));
            app.manage(keys);
            app.manage(mcp::Manager::new(hub.client().clone()));
            app.manage(hub);
            app.manage(std::sync::Arc::new(security::vault::UsedSecrets::default()));
            app.manage(ipc::Turns::default());
            app.manage(ipc::AgentState::default());
            app.manage(ipc::PendingImport::default());
            app.manage(ipc::Drafts::default());
            // Old chats go at startup and every few hours, when the user asked for that.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    if let Err(e) = ipc::sessions_purge(handle.clone()).await {
                        tracing::warn!("old chats could not be deleted: {e}");
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(6 * 60 * 60)).await;
                }
            });
            // One scan at startup (loopback only); after that only the Rescan button probes.
            if app.state::<Hub>().start_scan() {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move { handle.state::<Hub>().scan_now().await });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Remember what the user dropped; the frontend asks for it without naming paths.
            if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = event {
                window.state::<ipc::Drafts>().on_dropped(paths);
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Commands the agent started must not outlive the app.
            if let tauri::RunEvent::Exit = event {
                app.state::<ipc::AgentState>().kill_all();
                wipe_temporary(app);
                app.state::<std::sync::Arc<mcp::Manager>>().shutdown();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use providers::catalog::Snapshot;
    use security::keys::tests_support::memory_store;

    fn hub() -> Hub {
        let p = |id: &str| {
            providers::preset::parse_preset(
                "p.json",
                &format!(
                    r#"{{"id":"{id}","name":"P","icon":"x","protocol":"openai_chat","base_url":"https://{id}.example.com/v1",
                    "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"US"}}"#
                ),
            )
            .unwrap()
        };
        Hub::new(
            PresetRegistry::from_presets(vec![p("a"), p("b")]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        )
    }

    #[test]
    fn a_settings_read_error_at_startup_disables_every_provider() {
        let hub = hub();
        let s = startup_settings(Err(storage::StorageError::Db("disk I/O error".into())), &hub);
        assert_eq!(s.disabled_providers, ["a", "b"]);
        // Consent stored for a host must not be applied either: there is none to apply.
        assert!(s.remote_optin.is_empty());
        hub.set_enabled_keyless([("a".to_string(), "a.example.com".to_string())].into());
        hub.refresh_allowlist(&memory_store(), &s.disabled_providers);
        assert!(!hub.client().allowlist().is_allowed("a.example.com"));
    }

    #[test]
    fn readable_settings_are_used_as_they_are() {
        let stored = storage::Settings {
            disabled_providers: vec!["b".into()],
            ..Default::default()
        };
        assert_eq!(startup_settings(Ok(stored.clone()), &hub()), stored);
    }
}
