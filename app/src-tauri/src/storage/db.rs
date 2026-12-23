use super::settings::{NOT_PATCHABLE, Settings, SettingsEdit};
use crate::security::redact;
use serde::{Serialize, de::DeserializeOwned};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use std::path::Path;
use std::str::FromStr;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Db(String),
    #[error("could not encode data: {0}")]
    Encode(String),
}

#[derive(Clone)]
pub struct Db {
    pool: SqlitePool,
    /// Serializes every settings read-modify-write, so concurrent writers never lose an update.
    settings_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl Db {
    pub async fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| StorageError::Db(e.to_string()))?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            // Deleted chats are overwritten in the file, not just marked as free space.
            .pragma("secure_delete", "ON")
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await
            .map_err(db_err)?;
        Self::migrate(pool).await
    }

    pub async fn open_in_memory() -> Result<Self, StorageError> {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .map_err(db_err)?
            .foreign_keys(true);
        // One connection: every in-memory connection is its own database.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(db_err)?;
        Self::migrate(pool).await
    }

    async fn migrate(pool: SqlitePool) -> Result<Self, StorageError> {
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|e| StorageError::Db(e.to_string()))?;
        Ok(Self {
            pool,
            settings_lock: Default::default(),
        })
    }

    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, StorageError> {
        let raw: Option<String> = sqlx::query_scalar("SELECT json FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        raw.map(|r| serde_json::from_str(&r).map_err(|e| StorageError::Encode(e.to_string())))
            .transpose()
    }

    /// Store a JSON value. The serialized text is redacted first, so a key that
    /// ends up in a value by mistake is never written to disk.
    pub async fn put_json<T: Serialize>(&self, key: &str, value: &T) -> Result<(), StorageError> {
        let json = serde_json::to_string(value).map_err(|e| StorageError::Encode(e.to_string()))?;
        let json = redact(&json);
        sqlx::query(
            "INSERT INTO settings (key, json) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET json = excluded.json",
        )
        .bind(key)
        .bind(json.as_ref())
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Unreadable settings (corrupted, or written by an incompatible version)
    /// fall back to defaults so the app always opens. The first write over such a row keeps a
    /// copy of it, see [`update_settings`](Self::update_settings).
    /// Settings > Privacy > "Delete everything": every row of every table. The schema stays, so
    /// the app keeps working as on a first launch.
    pub async fn wipe_all(&self) -> Result<(), StorageError> {
        let mut tx = self.pool().begin().await.map_err(db_err)?;
        for q in [
            "DELETE FROM messages_fts",
            "DELETE FROM messages",
            "DELETE FROM sessions",
            "DELETE FROM projects",
            "DELETE FROM settings",
            "DELETE FROM spend",
            "DELETE FROM allowlist_log",
            "DELETE FROM vault_entries",
            "DELETE FROM vault_log",
            "DELETE FROM custom_tools",
            "DELETE FROM custom_tool_versions",
        ] {
            sqlx::query(q).execute(&mut *tx).await.map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    pub async fn settings(&self) -> Result<Settings, StorageError> {
        Ok(self.read_settings().await?.0)
    }

    /// Stored settings, plus the raw text when a row exists but cannot be decoded.
    async fn read_settings(&self) -> Result<(Settings, Option<String>), StorageError> {
        let raw: Option<String> = sqlx::query_scalar("SELECT json FROM settings WHERE key = ?")
            .bind(SETTINGS_KEY)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        let Some(raw) = raw else {
            return Ok((Settings::default(), None));
        };
        match serde_json::from_str::<Settings>(&raw) {
            Ok(s) => Ok((s, None)),
            Err(e) => {
                tracing::warn!("settings unreadable, using defaults: {}", redact(&e.to_string()));
                Ok((Settings::default(), Some(raw)))
            }
        }
    }

    /// Keep a verbatim copy of an undecodable settings row under [`BACKUP_KEY`] and flag a
    /// one-time notice. Skipped when that exact text is already kept, so checking again (or
    /// writing after a check) neither repeats the notice nor rewrites the copy.
    async fn back_up_unreadable(conn: &mut sqlx::SqliteConnection, raw: &str) -> Result<(), StorageError> {
        let kept: Option<String> = sqlx::query_scalar("SELECT json FROM settings WHERE key = ?")
            .bind(BACKUP_KEY)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_err)?;
        if kept.as_deref() == Some(raw) {
            return Ok(());
        }
        tracing::warn!("stored settings could not be read; keeping a copy under '{BACKUP_KEY}' before they are reset");
        for (key, value) in [(BACKUP_KEY, raw), (NOTICE_KEY, "true")] {
            sqlx::query(UPSERT)
                .bind(key)
                .bind(value)
                .execute(&mut *conn)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }

    pub async fn set_settings(&self, settings: &Settings) -> Result<(), StorageError> {
        self.put_json(SETTINGS_KEY, settings).await
    }

    /// Read, change and write settings as one step. Every writer goes through here, so two of
    /// them can never interleave and drop each other's change. A failed read is returned: stored
    /// settings are never replaced by defaults because the database hiccuped. A row that exists
    /// but cannot be decoded is copied aside (see [`BACKUP_KEY`]) in the same transaction that
    /// replaces it. A change that leaves settings as they were writes nothing. If `f` returns an
    /// error nothing is written.
    pub async fn update_settings<R>(&self, f: impl FnOnce(&mut Settings) -> Result<R, String>) -> Result<R, String> {
        self.update_settings_then(f, |_| {}).await
    }

    /// [`update_settings`](Self::update_settings), then `on_saved` with the settings now in force,
    /// still under the settings lock. Use it to push settings into in-memory state (the hub), so
    /// two writers apply their results in the order they saved them. Keep `on_saved` short and
    /// synchronous. It runs only when the write succeeded (or was skipped as a no-op).
    pub async fn update_settings_then<R>(
        &self,
        f: impl FnOnce(&mut Settings) -> Result<R, String>,
        on_saved: impl FnOnce(&Settings),
    ) -> Result<R, String> {
        let _guard = self.settings_lock.lock().await;
        let ui = |e: StorageError| redact(&e.to_string()).into_owned();
        let (before, unreadable) = self.read_settings().await.map_err(ui)?;
        let mut s = before.clone();
        let out = f(&mut s)?;
        if s != before {
            let json = serde_json::to_string(&s).map_err(|e| e.to_string())?;
            let json = redact(&json);
            let mut tx = self.pool.begin().await.map_err(|e| ui(db_err(e)))?;
            if let Some(raw) = &unreadable {
                Self::back_up_unreadable(&mut tx, raw).await.map_err(ui)?;
            }
            sqlx::query(UPSERT)
                .bind(SETTINGS_KEY)
                .bind(json.as_ref())
                .execute(&mut *tx)
                .await
                .map_err(|e| ui(db_err(e)))?;
            tx.commit().await.map_err(|e| ui(db_err(e)))?;
        }
        on_saved(&s);
        Ok(out)
    }

    /// Read settings under the settings lock and hand them to `f`. For code that pushes settings
    /// into in-memory state: it can not interleave with a writer's `on_saved` step.
    pub async fn with_settings<R>(&self, f: impl FnOnce(&Settings) -> R) -> Result<R, StorageError> {
        let _guard = self.settings_lock.lock().await;
        Ok(f(&self.settings().await?))
    }

    /// True once after stored settings were found unreadable: their original text was kept under
    /// [`BACKUP_KEY`] and defaults are in use. Checking also backs up an unreadable row that no
    /// write has replaced yet, so the user hears about it at launch rather than after a change.
    pub async fn take_settings_reset_notice(&self) -> Result<bool, StorageError> {
        let _guard = self.settings_lock.lock().await;
        let (_, unreadable) = self.read_settings().await?;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        if let Some(raw) = &unreadable {
            Self::back_up_unreadable(&mut tx, raw).await?;
        }
        let flagged = sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(NOTICE_KEY)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
            .rows_affected()
            > 0;
        tx.commit().await.map_err(db_err)?;
        Ok(flagged)
    }

    /// Apply a partial update from the webview (a JSON object of camelCase settings keys). Only
    /// the keys present change; keys in [`NOT_PATCHABLE`] are ignored (backend-owned, or changed
    /// per entry). Returns the settings now in force.
    pub async fn patch_settings(&self, patch_json: &str) -> Result<Settings, String> {
        self.patch_settings_then(patch_json, |_| {}).await
    }

    /// [`patch_settings`](Self::patch_settings) with an `on_saved` step, as in
    /// [`update_settings_then`](Self::update_settings_then).
    pub async fn patch_settings_then(
        &self,
        patch_json: &str,
        on_saved: impl FnOnce(&Settings),
    ) -> Result<Settings, String> {
        let invalid = || "The settings change is not valid.".to_string();
        let patch: serde_json::Value = serde_json::from_str(patch_json).map_err(|_| invalid())?;
        let serde_json::Value::Object(patch) = patch else {
            return Err(invalid());
        };
        self.update_settings_then(
            |s| {
                let mut value = serde_json::to_value(&*s).map_err(|e| e.to_string())?;
                let obj = value.as_object_mut().ok_or("settings are not an object")?;
                for (k, v) in patch {
                    if !NOT_PATCHABLE.contains(&k.as_str()) {
                        obj.insert(k, v);
                    }
                }
                let next: Settings = serde_json::from_value(value).map_err(|_| invalid())?;
                // Rules the agent compiles on every turn must compile now, not fail a chat later.
                crate::security::danger::DangerList::new(&next.danger_disabled, &next.danger_extra)?;
                crate::security::guard::validate_patterns(&next.deny_patterns)?;
                if let Some(engine) = &next.web_search {
                    engine.validate()?;
                }
                *s = next;
                Ok(s.clone())
            },
            on_saved,
        )
        .await
    }

    /// Change one entry of a per-entry setting. Returns the settings now in force.
    pub async fn edit_settings(&self, edit: SettingsEdit) -> Result<Settings, String> {
        self.update_settings(|s| {
            edit.apply(s);
            Ok(s.clone())
        })
        .await
    }

    /// Give (`Some(host)`) or withdraw (`None`) consent for one keyless remote provider, leaving
    /// every other provider's consent as stored. Returns the settings now in force.
    pub async fn set_remote_optin(&self, provider_id: &str, host: Option<String>) -> Result<Settings, String> {
        self.update_settings(|s| {
            set_remote_optin(s, provider_id, host);
            Ok(s.clone())
        })
        .await
    }

    /// Test hook: close the connection pool so every later query fails.
    #[doc(hidden)]
    pub async fn close_for_test(&self) {
        self.pool.close().await;
    }
}

const SETTINGS_KEY: &str = "app";
/// Verbatim copy of the last settings row that could not be decoded. Kept in the same table and
/// written in the same transaction as the reset, so the copy exists exactly when the original
/// is gone (a separate file could fail independently, or be written for a reset that then
/// failed). The column is plain text, so even invalid JSON is kept as it was.
pub const BACKUP_KEY: &str = "app.unreadable";
/// Present until the user has been told that settings were reset.
const NOTICE_KEY: &str = "app.unreadable.notice";
const UPSERT: &str =
    "INSERT INTO settings (key, json) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET json = excluded.json";

/// Set or clear one provider's consent entry.
pub fn set_remote_optin(s: &mut Settings, provider_id: &str, host: Option<String>) {
    match host {
        Some(h) => {
            s.remote_optin.insert(provider_id.to_string(), h);
        }
        None => {
            s.remote_optin.remove(provider_id);
        }
    }
}

pub(crate) fn db_err(e: sqlx::Error) -> StorageError {
    StorageError::Db(redact(&e.to_string()).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{Theme, UpdateCheck};

    async fn tables(db: &Db) -> Vec<String> {
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '_sqlx%' AND name NOT LIKE 'messages_fts_%' ORDER BY name")
            .fetch_all(&db.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn migrations_apply_on_empty_db() {
        let db = Db::open_in_memory().await.unwrap();
        assert_eq!(
            tables(&db).await,
            [
                "allowlist_log",
                "checkpoint_files",
                "checkpoints",
                "custom_tool_versions",
                "custom_tools",
                "messages",
                "messages_fts",
                "projects",
                "sessions",
                "settings",
                "spend",
                "vault_entries",
                "vault_log"
            ]
        );
    }

    #[tokio::test]
    async fn opening_a_file_twice_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("lampcode.db");
        let s = Settings {
            theme: Theme::Light,
            update_check: UpdateCheck::Disabled,
            ..Default::default()
        };
        Db::open(&path).await.unwrap().set_settings(&s).await.unwrap();
        assert_eq!(Db::open(&path).await.unwrap().settings().await.unwrap(), s);
    }

    #[tokio::test]
    async fn settings_default_when_empty() {
        let db = Db::open_in_memory().await.unwrap();
        let s = db.settings().await.unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.update_check, UpdateCheck::NotAsked);
    }

    #[tokio::test]
    async fn settings_round_trip() {
        let db = Db::open_in_memory().await.unwrap();
        let s = Settings {
            theme: Theme::System,
            update_check: UpdateCheck::Enabled,
            favorite_models: vec!["groq/llama".into()],
            provider_params: [(
                "cloudflare".to_string(),
                [("account_id".to_string(), "abc".to_string())].into(),
            )]
            .into(),
            ..Default::default()
        };
        db.set_settings(&s).await.unwrap();
        assert_eq!(db.settings().await.unwrap(), s);
    }

    #[tokio::test]
    async fn corrupt_settings_row_falls_back_to_defaults() {
        let db = Db::open_in_memory().await.unwrap();
        sqlx::query("INSERT INTO settings (key, json) VALUES ('app', '{not json')")
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(db.settings().await.unwrap(), Settings::default());
    }

    async fn raw(db: &Db, key: &str) -> Option<String> {
        sqlx::query_scalar("SELECT json FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&db.pool)
            .await
            .unwrap()
    }

    /// One bad field (here `disabledProviders` is not a list) makes the whole row undecodable.
    const BAD_ROW: &str = r#"{"theme":"light","disabledProviders":"groq","remoteOptin":{"x":"h"}}"#;

    #[tokio::test]
    async fn an_undecodable_row_is_backed_up_before_it_is_replaced() {
        let db = Db::open_in_memory().await.unwrap();
        sqlx::query("INSERT INTO settings (key, json) VALUES ('app', ?)")
            .bind(BAD_ROW)
            .execute(&db.pool)
            .await
            .unwrap();
        db.update_settings(|s| {
            s.theme = Theme::System;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            raw(&db, BACKUP_KEY).await.as_deref(),
            Some(BAD_ROW),
            "original kept verbatim"
        );
        assert_eq!(db.settings().await.unwrap().theme, Theme::System);
        // A later write of good settings leaves the backup alone.
        db.update_settings(|s| {
            s.theme = Theme::Dark;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(raw(&db, BACKUP_KEY).await.as_deref(), Some(BAD_ROW));
    }

    #[tokio::test]
    async fn the_reset_notice_is_given_once() {
        let db = Db::open_in_memory().await.unwrap();
        assert!(!db.take_settings_reset_notice().await.unwrap());
        sqlx::query("INSERT INTO settings (key, json) VALUES ('app', ?)")
            .bind(BAD_ROW)
            .execute(&db.pool)
            .await
            .unwrap();
        // Detected (and backed up) on the first check, before anything overwrote the row.
        assert!(db.take_settings_reset_notice().await.unwrap());
        assert_eq!(raw(&db, BACKUP_KEY).await.as_deref(), Some(BAD_ROW));
        assert!(!db.take_settings_reset_notice().await.unwrap(), "only once");
        db.update_settings(|s| {
            s.theme = Theme::System;
            Ok(())
        })
        .await
        .unwrap();
        assert!(
            !db.take_settings_reset_notice().await.unwrap(),
            "the overwrite is not a second notice"
        );
        assert_eq!(raw(&db, BACKUP_KEY).await.as_deref(), Some(BAD_ROW));
    }

    #[tokio::test]
    async fn a_write_that_changes_nothing_is_skipped() {
        let db = Db::open_in_memory().await.unwrap();
        let stored = r#"{"theme":"light","fromTheFuture":1}"#;
        sqlx::query("INSERT INTO settings (key, json) VALUES ('app', ?)")
            .bind(stored)
            .execute(&db.pool)
            .await
            .unwrap();
        db.update_settings(|s| {
            s.theme = Theme::Light;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            raw(&db, "app").await.as_deref(),
            Some(stored),
            "no rewrite for an unchanged value"
        );
    }

    #[tokio::test]
    async fn unknown_settings_fields_are_ignored() {
        let db = Db::open_in_memory().await.unwrap();
        sqlx::query(r#"INSERT INTO settings (key, json) VALUES ('app', '{"theme":"light","fromTheFuture":1}')"#)
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(db.settings().await.unwrap().theme, Theme::Light);
    }

    #[tokio::test]
    async fn put_json_redacts_secrets_before_writing() {
        let db = Db::open_in_memory().await.unwrap();
        let key = ["gsk", "_", "TESTONLYabcdefghijklmnopqrstuvwxyz0123456789"].concat();
        db.put_json("note", &serde_json::json!({ "text": format!("my key is {key}") }))
            .await
            .unwrap();
        let raw: String = sqlx::query_scalar("SELECT json FROM settings WHERE key = 'note'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert!(!raw.contains(&key), "secret written to db: {raw}");
        assert!(raw.contains("[REDACTED:groq]"));
    }

    #[test]
    fn settings_have_no_secret_shaped_fields() {
        let json = serde_json::to_value(Settings::default()).unwrap();
        for field in json.as_object().unwrap().keys() {
            let f = field.to_lowercase();
            assert!(
                !["key", "token", "secret", "password"].iter().any(|w| f.contains(w)),
                "Settings field `{field}` looks like it holds a secret; secrets belong in the key store"
            );
        }
    }
}
