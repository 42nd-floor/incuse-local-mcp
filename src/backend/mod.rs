//! Backends own discovery, verification, staging and proposal publication.
//! A future feature google-drive-api could implement GoogleDriveHttpBackend
//! (PKCE with drive.file) here. Keep any network build separate from offline releases.
mod archive;
pub mod config;
mod discover;
mod fs;
use anyhow::Result;
use chrono::{DateTime, Utc};
pub use fs::FilesystemBackend;
use rusqlite::Connection;
use std::{path::PathBuf, rc::Rc, time::SystemTime};
use tempfile::TempDir;
use uuid::Uuid;

pub struct Space {
    pub id: String,
    pub name: String,
    pub(crate) db: Connection,
    pub(crate) references: std::cell::RefCell<std::collections::HashMap<i64, Uuid>>,
}
pub struct Snapshot {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub created: DateTime<Utc>,
    pub spaces: Vec<Space>,
    // Drop SQLite connections before deleting the directory on Windows.
    _staging: TempDir,
}
pub type BookSource = Rc<Snapshot>;
/// What discovery sees, for people and assistants. It carries no amounts.
pub struct SyncReport {
    /// Where the choice of folder comes from.
    pub setting: String,
    pub sources: Vec<SyncSource>,
    pub problem: Option<String>,
}
pub struct SyncSource {
    pub provider: &'static str,
    pub folder: PathBuf,
    /// The folder without the user name and account address, safe to show a remote model.
    pub label: String,
    /// Reads use this folder and proposals return to it.
    pub active: bool,
    pub latest: Option<Backup>,
    /// ZIP files newer than `latest` that could not be read, for example mid-sync.
    pub skipped: usize,
    pub proposals: Option<PathBuf>,
    pub pending: usize,
}
pub struct Backup {
    pub file: String,
    pub created: DateTime<Utc>,
    pub spaces: Vec<String>,
}
pub trait SyncBackend {
    fn sources(&self) -> SyncReport;
    fn latest_source(&self) -> Result<BookSource>;
    fn write_proposal(&self, envelope_id: Uuid, json_bytes: &[u8]) -> Result<PathBuf>;
    fn pending_proposals_count(&self) -> Result<usize>;
    fn proposals_enabled(&self) -> bool;
}
