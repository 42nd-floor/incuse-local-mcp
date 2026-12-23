//! Backends own discovery, verification, staging and proposal publication.
//! A future feature google-drive-api could implement GoogleDriveHttpBackend
//! (PKCE with drive.file) here. Keep any network build separate from offline releases.
mod archive;
mod fs;
use anyhow::Result;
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
    pub spaces: Vec<Space>,
    // Drop SQLite connections before deleting the directory on Windows.
    _staging: TempDir,
}
pub type BookSource = Rc<Snapshot>;
pub trait SyncBackend {
    fn latest_source(&self) -> Result<BookSource>;
    fn write_proposal(&self, envelope_id: Uuid, json_bytes: &[u8]) -> Result<PathBuf>;
    fn pending_proposals_count(&self) -> Result<usize>;
    fn proposals_enabled(&self) -> bool;
}
