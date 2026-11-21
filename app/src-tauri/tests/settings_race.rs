//! Settings writers are serialized: concurrent read-modify-write paths all survive, read
//! failures never overwrite stored settings, and a revoked agent CLI must be confirmed again.

mod support;

use lampcode_lib::agent::hop::HopGuard;
use lampcode_lib::providers::adapters::agent_cli::{self, Confirmation};
use lampcode_lib::storage::{Db, Theme};
use std::collections::HashSet;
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
async fn a_whole_object_save_keeps_stored_confirmations() {
    let db = Db::open_in_memory().await.unwrap();
    let stale = db.settings().await.unwrap(); // taken before the confirmation exists
    db.update_settings(|s| {
        s.agent_cli_confirmed.insert("/bin/a".into(), confirmation(1));
        Ok(())
    })
    .await
    .unwrap();
    let saved = db.save_frontend_settings(stale).await.unwrap();
    assert_eq!(saved.agent_cli_confirmed.len(), 1);
}

#[tokio::test]
async fn a_patch_cannot_set_backend_owned_fields() {
    let db = Db::open_in_memory().await.unwrap();
    db.update_settings(|s| {
        s.agent_cli_confirmed.insert("/bin/a".into(), confirmation(1));
        Ok(())
    })
    .await
    .unwrap();
    let after = db
        .patch_settings(r#"{"agentCliConfirmed":{},"theme":"light"}"#)
        .await
        .unwrap();
    assert_eq!(after.theme, Theme::Light);
    assert_eq!(after.agent_cli_confirmed.len(), 1);
    assert!(db.patch_settings("not json").await.is_err());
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
