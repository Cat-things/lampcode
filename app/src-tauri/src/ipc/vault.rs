//! Commands for the Vault page (Milestone 7.6).

use super::ui_err;
use crate::security::keys::KeyStore;
use crate::security::vault::{self, VaultAction, VaultEntry, VaultScope, VaultUse};
use crate::storage::Db;
use age::secrecy::{ExposeSecret, SecretString};
use tauri::State;

/// Names, scopes and hints. Never values.
#[tauri::command]
#[specta::specta]
pub async fn vault_list(db: State<'_, Db>) -> Result<Vec<VaultEntry>, String> {
    db.vault_entries().await.map_err(ui_err)
}

/// Add an entry (`value` needed) or change one (`None` keeps the value).
#[tauri::command]
#[specta::specta]
pub async fn vault_save(
    db: State<'_, Db>,
    keys: State<'_, KeyStore>,
    name: String,
    value: Option<String>,
    scope: VaultScope,
    adding: bool,
) -> Result<Vec<VaultEntry>, String> {
    save(&db, &keys, &name, value, scope, adding).await?;
    db.vault_entries().await.map_err(ui_err)
}

pub(crate) async fn save(
    db: &Db,
    keys: &KeyStore,
    name: &str,
    value: Option<String>,
    scope: VaultScope,
    adding: bool,
) -> Result<(), String> {
    let name = name.trim();
    vault::check_name(name)?;
    let scope = scope.cleaned()?;
    let old = db
        .vault_entries()
        .await
        .map_err(ui_err)?
        .into_iter()
        .find(|e| e.name == name);
    if adding && old.is_some() {
        return Err(format!("There already is an entry named {name}."));
    }
    let hint = match (&value, old) {
        (Some(v), _) => {
            vault::check_value(v)?;
            keys.set(&vault::key_id(name), SecretString::from(v.clone()))
                .map_err(ui_err)?;
            vault::hint(v)
        }
        (None, Some(o)) => o.hint,
        (None, None) => return Err("Enter the value.".into()),
    };
    let entry = VaultEntry {
        name: name.into(),
        scope,
        hint,
    };
    db.put_vault_entry(&entry).await.map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
pub async fn vault_delete(
    db: State<'_, Db>,
    keys: State<'_, KeyStore>,
    name: String,
) -> Result<Vec<VaultEntry>, String> {
    // The value first: an entry without a value is visible, a value without an entry is not.
    keys.delete(&vault::key_id(&name)).map_err(ui_err)?;
    db.delete_vault_entry(&name).await.map_err(ui_err)?;
    db.vault_entries().await.map_err(ui_err)
}

/// Hand a value to the Vault page, for the user to look at. Written to the log first.
#[tauri::command]
#[specta::specta]
pub async fn vault_reveal(db: State<'_, Db>, keys: State<'_, KeyStore>, name: String) -> Result<String, String> {
    reveal(&db, &keys, &name).await
}

async fn reveal(db: &Db, keys: &KeyStore, name: &str) -> Result<String, String> {
    if !db.vault_entries().await.map_err(ui_err)?.iter().any(|e| e.name == name) {
        return Err("There is no such entry.".into());
    }
    db.log_vault_use(
        &[name.to_string()],
        VaultAction::Reveal,
        "Shown on the Vault page",
        None,
        true,
    )
    .await
    .map_err(ui_err)?;
    let v = keys.get(&vault::key_id(name)).map_err(ui_err)?;
    Ok(v.ok_or("The key store has no value for this entry.")?
        .expose_secret()
        .to_string())
}

/// The latest uses, newest first.
#[tauri::command]
#[specta::specta]
pub async fn vault_log(db: State<'_, Db>) -> Result<Vec<VaultUse>, String> {
    db.vault_log(200).await.map_err(ui_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::keys::tests_support::memory_store;

    const CANARY: &str = "canary-9f8e7d6c5b4a-value";

    fn scope() -> VaultScope {
        VaultScope {
            commands: vec!["gh".into()],
            hosts: vec![],
        }
    }

    #[tokio::test]
    async fn values_never_reach_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let db = Db::open(&path).await.unwrap();
        let keys = memory_store();
        save(&db, &keys, "TOKEN", Some(CANARY.into()), scope(), true)
            .await
            .unwrap();
        // A new scope keeps the value.
        save(&db, &keys, "TOKEN", None, scope(), false).await.unwrap();
        assert_eq!(reveal(&db, &keys, "TOKEN").await.unwrap(), CANARY);
        let list = serde_json::to_string(&db.vault_entries().await.unwrap()).unwrap();
        assert!(
            list.contains("TOKEN") && list.contains("cana…ue") && !list.contains("9f8e7d6c5b4a"),
            "{list}"
        );
        db.close_for_test().await;
        for f in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let bytes = std::fs::read(f.path()).unwrap();
            assert!(!bytes.windows(12).any(|w| w == b"9f8e7d6c5b4a"), "{:?}", f.path());
        }
    }

    #[tokio::test]
    async fn reveal_is_logged() {
        let db = Db::open_in_memory().await.unwrap();
        let keys = memory_store();
        assert!(reveal(&db, &keys, "TOKEN").await.is_err());
        save(&db, &keys, "TOKEN", Some(CANARY.into()), scope(), true)
            .await
            .unwrap();
        reveal(&db, &keys, "TOKEN").await.unwrap();
        let log = db.vault_log(10).await.unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(
            (log[0].entry.as_str(), log[0].action, log[0].allowed),
            ("TOKEN", VaultAction::Reveal, true)
        );
        // Adding again must not overwrite, and bad input stores nothing.
        assert!(
            save(&db, &keys, "TOKEN", Some("other-value-1".into()), scope(), true)
                .await
                .is_err()
        );
        assert!(
            save(&db, &keys, "NEW", Some("short".into()), scope(), true)
                .await
                .is_err()
        );
        assert!(save(&db, &keys, "NEW", None, scope(), true).await.is_err());
        assert_eq!(reveal(&db, &keys, "TOKEN").await.unwrap(), CANARY);
    }
}
