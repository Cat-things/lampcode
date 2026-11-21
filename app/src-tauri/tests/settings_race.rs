//! Settings writers are serialized: concurrent read-modify-write paths all survive, read
//! failures never overwrite stored settings, and a revoked agent CLI must be confirmed again.

mod support;

use lampcode_lib::agent::hop::HopGuard;
use lampcode_lib::providers::adapters::agent_cli::{self, Confirmation};
use lampcode_lib::storage::{Db, SettingsEdit, Theme};
use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use support::agent_fixture::install_as;

fn confirmation(n: usize) -> Confirmation {
    Confirmation {
        version: format!("v{n}"),
        sha256: "aa".into(),
        size: 1,
        env_allow: vec![],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_writers_all_survive() {
    let db = Db::open_in_memory().await.unwrap();
    let mut tasks = Vec::new();
    for i in 0..25usize {
        let d = db.clone();
        tasks.push(tokio::spawn(async move {
            d.update_settings(|s| {
                s.remote_optin.insert(format!("p{i}"), "host".into());
                Ok(())
            })
            .await
            .unwrap();
        }));
        let d = db.clone();
        tasks.push(tokio::spawn(async move {
            d.update_settings(|s| {
                s.agent_cli_confirmed.insert(format!("/bin/c{i}"), confirmation(i));
                Ok(())
            })
            .await
            .unwrap();
        }));
        let d = db.clone();
        tasks.push(tokio::spawn(async move {
            // A frontend save racing the backend writers.
            d.patch_settings(r#"{"theme":"light"}"#).await.unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let s = db.settings().await.unwrap();
    assert_eq!(s.remote_optin.len(), 25, "no consent entry was lost");
    assert_eq!(s.agent_cli_confirmed.len(), 25, "no confirmation was lost");
    assert_eq!(s.theme, Theme::Light);
}

#[tokio::test]
async fn a_patch_cannot_set_backend_owned_or_per_entry_fields() {
    let db = Db::open_in_memory().await.unwrap();
    db.update_settings(|s| {
        s.agent_cli_confirmed.insert("/bin/a".into(), confirmation(1));
        s.remote_optin.insert("srv".into(), "10.0.0.5".into());
        s.provider_variant.insert("p".into(), "eu".into());
        s.provider_params
            .insert("p".into(), [("a".to_string(), "1".to_string())].into());
        s.disabled_providers.push("d".into());
        s.favorite_models.push("p/m".into());
        Ok(())
    })
    .await
    .unwrap();
    let before = db.settings().await.unwrap();
    let after = db
        .patch_settings(
            r#"{"agentCliConfirmed":{},"remoteOptin":{},"providerVariant":{},"providerParams":{},
                "disabledProviders":[],"favoriteModels":[],"theme":"light"}"#,
        )
        .await
        .unwrap();
    assert_eq!(after.theme, Theme::Light);
    assert_eq!(after.agent_cli_confirmed, before.agent_cli_confirmed);
    assert_eq!(after.remote_optin, before.remote_optin);
    assert_eq!(after.provider_variant, before.provider_variant);
    assert_eq!(after.provider_params, before.provider_params);
    assert_eq!(after.disabled_providers, before.disabled_providers);
    assert_eq!(after.favorite_models, before.favorite_models);
    assert!(db.patch_settings("not json").await.is_err());
}

/// The consent toggle changes exactly one entry under the lock, so consent another writer
/// (add server, wizard save) stored a moment earlier survives.
#[tokio::test]
async fn a_consent_toggle_keeps_consent_the_backend_just_wrote() {
    let db = Db::open_in_memory().await.unwrap();
    db.set_remote_optin("freehost", Some("api.freehost.example".into()))
        .await
        .unwrap();
    // The window still shows only freehost when server_add stores consent for its new server.
    db.update_settings(|s| {
        s.remote_optin.insert("new-server".into(), "10.0.0.5".into());
        Ok(())
    })
    .await
    .unwrap();
    // The user now blocks freehost.
    let after = db.set_remote_optin("freehost", None).await.unwrap();
    assert_eq!(
        after.remote_optin.get("new-server").map(String::as_str),
        Some("10.0.0.5")
    );
    assert!(!after.remote_optin.contains_key("freehost"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_per_entry_edits_all_survive() {
    let db = Db::open_in_memory().await.unwrap();
    let mut tasks = Vec::new();
    for i in 0..20usize {
        let edits = [
            SettingsEdit::Variant {
                provider_id: format!("p{i}"),
                variant: Some("eu".into()),
            },
            SettingsEdit::Param {
                provider_id: format!("p{i}"),
                param_id: "account".into(),
                value: Some(format!("a{i}")),
            },
            SettingsEdit::Disabled {
                provider_id: format!("p{i}"),
                disabled: true,
            },
            SettingsEdit::Favorite {
                model: format!("p{i}/m"),
                favorite: true,
            },
        ];
        for e in edits {
            let d = db.clone();
            tasks.push(tokio::spawn(async move { d.edit_settings(e).await.unwrap() }));
        }
        let d = db.clone();
        tasks.push(tokio::spawn(async move {
            d.set_remote_optin(&format!("p{i}"), Some("h".into())).await.unwrap()
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let s = db.settings().await.unwrap();
    assert_eq!(s.provider_variant.len(), 20);
    assert_eq!(s.provider_params.len(), 20);
    assert_eq!(s.disabled_providers.len(), 20);
    assert_eq!(s.favorite_models.len(), 20);
    assert_eq!(s.remote_optin.len(), 20);

    // Clearing works per entry and repeats are idempotent.
    db.edit_settings(SettingsEdit::Disabled {
        provider_id: "p0".into(),
        disabled: false,
    })
    .await
    .unwrap();
    db.edit_settings(SettingsEdit::Favorite {
        model: "p1/m".into(),
        favorite: true,
    })
    .await
    .unwrap();
    db.edit_settings(SettingsEdit::Param {
        provider_id: "p2".into(),
        param_id: "account".into(),
        value: None,
    })
    .await
    .unwrap();
    let s = db.settings().await.unwrap();
    assert_eq!(s.disabled_providers.len(), 19);
    assert_eq!(s.favorite_models.len(), 20);
    assert!(!s.provider_params.contains_key("p2"), "an empty param map is removed");
}

/// The step that pushes saved settings into the hub runs while the settings lock is held, so two
/// writers can not apply their snapshots in the reverse of the order they saved them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saved_settings_are_applied_in_write_order() {
    // A file database: its pool has spare connections, so the second writer is held back by the
    // settings lock alone (the in-memory pool has one connection, which would serialize it anyway).
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("lampcode.db")).await.unwrap();
    let applied = Arc::new(StdMutex::new(Vec::<String>::new()));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();

    let (d, log) = (db.clone(), applied.clone());
    let first = tokio::spawn(async move {
        d.update_settings_then(
            |s| {
                s.theme = Theme::Light;
                Ok(())
            },
            move |s| {
                let _ = started_tx.send(());
                // A slow apply: the second writer must wait for it.
                std::thread::sleep(Duration::from_millis(300));
                log.lock().unwrap().push(format!("{:?}", s.theme));
            },
        )
        .await
        .unwrap();
    });
    started_rx.await.unwrap();
    let (d, log) = (db.clone(), applied.clone());
    let second = tokio::spawn(async move {
        d.update_settings_then(
            |s| {
                s.theme = Theme::Dark;
                Ok(())
            },
            move |s| log.lock().unwrap().push(format!("{:?}", s.theme)),
        )
        .await
        .unwrap();
    });
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(
        *applied.lock().unwrap(),
        ["Light", "Dark"],
        "the newest save is applied last"
    );

    // Reads that feed the hub take the same lock.
    let seen = db.with_settings(|s| s.theme).await.unwrap();
    assert_eq!(seen, Theme::Dark);
}

#[tokio::test]
async fn a_failed_read_never_overwrites_stored_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lampcode.db");
    let db = Db::open(&path).await.unwrap();
    db.update_settings(|s| {
        s.theme = Theme::Light;
        Ok(())
    })
    .await
    .unwrap();
    // Break the connection: every read and write now fails.
    db.close_for_test().await;
    let err = db
        .update_settings(|s| {
            s.theme = Theme::Dark;
            Ok(())
        })
        .await;
    assert!(err.is_err(), "the read error is returned, not swallowed");
    assert!(db.patch_settings(r#"{"theme":"dark"}"#).await.is_err());
    // What was stored before is untouched.
    let reopened = Db::open(&path).await.unwrap();
    assert_eq!(reopened.settings().await.unwrap().theme, Theme::Light);
}

#[tokio::test]
async fn a_revoked_cli_must_be_confirmed_again() {
    let dir = tempfile::tempdir().unwrap();
    let installed = agent_cli::canonical(&install_as(dir.path(), "claude"));
    let id = agent_cli::file_id(&installed).unwrap();
    let key = installed.display().to_string();
    let db = Db::open_in_memory().await.unwrap();
    db.update_settings(|s| {
        s.agent_cli_confirmed.insert(
            key.clone(),
            Confirmation {
                version: "mock-agent 1.2.3".into(),
                sha256: id.sha256.clone(),
                size: id.size,
                env_allow: vec![],
            },
        );
        Ok(())
    })
    .await
    .unwrap();
    let guard = HopGuard::new(None);
    let dirs = [dir.path().to_path_buf()];
    let scrub = HashSet::new();
    let run = |s: lampcode_lib::storage::Settings| {
        let (dirs, guard, scrub) = (dirs.clone(), &guard, scrub.clone());
        async move {
            agent_cli::prepare_in(
                "agent:claude",
                &dirs,
                &s.agent_cli_confirmed,
                None,
                &scrub,
                guard,
                vec![],
            )
            .await
            .map(|_| ())
        }
    };
    run(db.settings().await.unwrap()).await.expect("confirmed CLI runs");

    let removed = db
        .update_settings(|s| Ok(agent_cli::revoke(&mut s.agent_cli_confirmed, &key)))
        .await
        .unwrap();
    assert!(removed);
    let err = run(db.settings().await.unwrap()).await.unwrap_err();
    assert!(err.display_redacted().contains("not been confirmed"), "{err}");
}
