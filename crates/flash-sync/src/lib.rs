//! FlashNote WebDAV synchronization (plain-file remote layout with capability adaptation).
//!
//! Remote notes and assets live directly under `<server>/<directory>/` in
//! readable form so other WebDAV clients can inspect or edit them. Lightweight
//! metadata in `.flashnote/index.json` tracks note IDs, renames and tombstones.

mod dav;
mod engine;
mod files;
mod model;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub use dav::{EtagSupport, ServerCapabilities};

fn default_sync_interval() -> u64 {
    60
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// HTTPS WebDAV collection, for example https://dav.example.org/user/.
    pub server: String,
    pub directory: String,
    pub username: String,
    pub device: String,
    /// Relative paths, compared case-insensitively. A directory excludes its descendants.
    pub exclude: Vec<String>,
    /// Per document or attachment. No partial uploads or implicit deletions above this size.
    pub max_bytes: u64,
    pub retention_days: u32,
    /// Soft quota for local history. The retention period takes precedence.
    pub history_quota: u64,
    /// Automatic background sync interval in seconds (0 = manual only).
    #[serde(default = "default_sync_interval")]
    pub sync_interval_secs: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: String::new(),
            directory: "FlashNote".into(),
            username: String::new(),
            device: "FlashNote".into(),
            exclude: Vec::new(),
            max_bytes: 128 * 1024 * 1024,
            retention_days: 30,
            history_quota: 1024 * 1024 * 1024,
            sync_interval_secs: default_sync_interval(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub id: String,
    pub path: PathBuf,
    /// Set for *unsaved* changes, composing text, or an in-progress local save.
    pub dirty: bool,
    /// Set only on deliberate deletion. A deleted note does not need to exist on disk.
    pub deleted: bool,
    /// Paths relative to the root, not the document. Use unique names for pasted images.
    pub attachments: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Upload,
    Download,
    DeleteLocal,
    DeleteRemote,
    Conflict,
    Ignored,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    Scanning,
    Transferring,
    Committing,
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
    pub current: String,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub detail: String,
    pub attachments: Vec<PathBuf>,
    /// Local absolute path of the verified remote text for diffing. Absent for tombstones.
    pub conflict_path: Option<PathBuf>,
    /// A durable, private copy of a replaced or deleted document.
    pub backup_path: Option<PathBuf>,
}

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub items: Vec<Item>,
    pub pending: usize,
    /// Number of local or remote deletions held for explicit batch confirmation.
    pub deletes_pending: usize,
    pub unchanged: usize,
    pub capabilities: Option<ServerCapabilities>,
    pub has_legacy_v1: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Local,
    Remote,
    Both,
}

pub struct Request {
    pub config: Config,
    pub root: PathBuf,
    pub state_dir: PathBuf,
    pub notes: Vec<Note>,
    pub cancel: Arc<AtomicBool>,
    pub confirm_deletes: bool,
    pub on_progress: Option<Arc<dyn Fn(Progress) + Send + Sync>>,
    resolutions: HashMap<String, Resolution>,
}

impl Request {
    pub fn new(config: Config, root: PathBuf, state_dir: PathBuf, notes: Vec<Note>) -> Self {
        Self {
            config,
            root,
            state_dir,
            notes,
            cancel: Arc::default(),
            confirm_deletes: false,
            on_progress: None,
            resolutions: HashMap::new(),
        }
    }

    pub fn with_progress(mut self, callback: Arc<dyn Fn(Progress) + Send + Sync>) -> Self {
        self.on_progress = Some(callback);
        self
    }

    /// Applies only to the last conflict displayed for this exact remote revision.
    pub fn resolve(&mut self, id: &str, choice: Resolution) {
        self.resolutions.insert(id.to_owned(), choice);
    }

    /// Lists planned changes without publishing documents or changing the local library.
    pub fn preview(&self, password: &str) -> Result<Report> {
        engine::run(self, password, true)
    }

    /// Commits changes. Individual failures are reported in items and retained for retry.
    pub fn sync(&self, password: &str) -> Result<Report> {
        engine::run(self, password, false)
    }
}

/// Uses a disposable, uniquely named object under `.flashnote/`. Never uploads a note.
pub fn test_connection(config: &Config, password: &str) -> Result<ServerCapabilities> {
    let dav = dav::Dav::new(config, password, Arc::default(), None)?;
    dav.probe()
}

/// Predict the private state folder name from a canonical root *string*.
pub fn state_name(config: &Config, canonical_root: &std::path::Path) -> Result<String> {
    Ok(model::digest(format!(
        "{}\n{}",
        dav::identity(config)?,
        canonical_root.display()
    )))
}

/// Suggested delay between failed background attempts. A successful run resets the counter.
pub fn retry_delay(failures: u32) -> std::time::Duration {
    std::time::Duration::from_secs((5u64 << failures.saturating_sub(1).min(7)).min(600))
}
