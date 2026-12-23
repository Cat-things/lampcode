//! Local SQLite storage in the app data dir.

pub mod chats;
pub mod db;
pub mod recap;
pub mod sessions;
pub mod settings;
pub mod spend;
pub mod tools;
pub mod vault;

pub use db::{Db, StorageError};
pub use settings::{ModelRef, Settings, SettingsEdit, SpendCap, Theme, UpdateCheck};
