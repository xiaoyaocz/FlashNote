use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Config, Item, Kind, Note, ServerCapabilities, files};

pub const INDEX_LIMIT: u64 = 16 * 1024 * 1024;
pub const LEDGER_SCHEMA: u8 = 2;
pub const INDEX_SCHEMA: u8 = 2;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn digest(input: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(input.as_ref()))
}

pub fn valid_digest(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Canonical portable representation used on the wire. Reject NTFS streams, device
/// names, normalization ambiguities and anything that might escape the collection.
pub fn relative(path: &Path) -> Result<String> {
    let rel = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("路径不是 Unicode"))?
        .replace('\\', "/");
    ensure!(
        rel.len() <= 4096 && rel.split('/').count() <= 64,
        "同步路径过长"
    );
    for part in rel.split('/') {
        let name = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_lowercase();
        ensure!(
            !part.is_empty()
                && part.encode_utf16().count() <= 255
                && !part.ends_with(['.', ' '])
                && !part.contains([':', '*', '?', '"', '<', '>', '|'])
                && !part.chars().any(char::is_control)
                && !matches!(
                    name.as_str(),
                    "aux" | "prn" | "con" | "nul" | "conin$" | "conout$"
                )
                && !((name.starts_with("com") || name.starts_with("lpt"))
                    && name.chars().count() == 4
                    && name.ends_with([
                        '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³'
                    ])),
            "无效的相对路径"
        );
    }
    Ok(rel)
}

pub fn blocked(path: &str, config: &Config) -> bool {
    let path = path.to_lowercase();
    let lower = Path::new(&path);
    let ext = lower
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    path.split('/').any(|p| {
        p.starts_with(".env")
            || p.starts_with(".flashnote")
            || matches!(
                p,
                ".git"
                    | ".ssh"
                    | ".gnupg"
                    | "desktop.ini"
                    | "id_rsa"
                    | "id_ed25519"
                    | ".aws"
                    | ".azure"
                    | "thumbs.db"
                    | "autorun.inf"
                    | ".credentials"
            )
    }) || matches!(
        ext,
        "pem"
            | "pfx"
            | "key"
            | "p12"
            | "kdbx"
            | "db"
            | "sqlite"
            | "sqlite3"
            | "exe"
            | "dll"
            | "msi"
            | "com"
            | "lnk"
            | "url"
            | "scf"
            | "scr"
            | "cpl"
            | "sys"
            | "tmp"
            | "hta"
            | "vbs"
            | "ps1"
            | "cmd"
            | "bat"
    ) || config.exclude.iter().any(|p| {
        let p = p.trim().replace('\\', "/").trim_matches('/').to_lowercase();
        !p.is_empty() && (path == p || path.strip_prefix(&p).is_some_and(|s| s.starts_with('/')))
    })
}

pub fn is_asset_image_path(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    let in_assets = lower
        .split('/')
        .rev()
        .skip(1)
        .any(|seg| seg == "assets");
    if !in_assets {
        return false;
    }
    let ext = Path::new(&lower)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "avif" | "tif" | "tiff" | "svg"
    )
}

pub fn valid_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "笔记标识无效"
    );
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteMeta {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub size: Option<u64>,
}

impl RemoteMeta {
    /// Conservative equality: strong/weak ETag if present on both; otherwise
    /// require both `size` and `last_modified` to be present and equal.
    pub fn unchanged_since(&self, old: &Self) -> bool {
        if let (Some(a), Some(b)) = (self.etag.as_deref(), old.etag.as_deref()) {
            return a == b;
        }
        if self.etag.is_some() != old.etag.is_some() {
            return false;
        }
        match (self.size, old.size, self.last_modified.as_deref(), old.last_modified.as_deref()) {
            (Some(sa), Some(sb), Some(ma), Some(mb)) => sa == sb && ma == mb,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Blob {
    pub sha: String,
    pub bytes: u64,
}

impl Blob {
    pub fn verify(&self, cfg: &Config) -> Result<()> {
        ensure!(valid_digest(&self.sha), "远端内容摘要无效");
        ensure!(self.bytes <= cfg.max_bytes, "文件过大，暂停同步");
        Ok(())
    }
}

/// A missing body is a durable tombstone, never inferred from filesystem absence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub body: Option<Blob>,
    pub assets: BTreeMap<String, Blob>,
}

impl Entry {
    pub fn read(root: &Path, note: &Note, cfg: &Config) -> Result<Self> {
        valid_id(&note.id)?;
        let path = relative(&note.path)?;
        let mut entry = Self {
            path,
            body: None,
            assets: BTreeMap::new(),
        };
        if !note.deleted {
            entry.body = Some(files::hash(
                &files::safe_path(root, &entry.path, false)?,
                cfg.max_bytes,
            )?);
            for attachment in &note.attachments {
                let key = relative(attachment)?;
                ensure!(!blocked(&key, cfg), "附件已排除，暂停同步");
                let blob = files::hash(&files::safe_path(root, &key, false)?, cfg.max_bytes)?;
                entry.assets.insert(key, blob);
            }
        }
        entry.verify(cfg)?;
        Ok(entry)
    }

    pub fn deleted(&self) -> bool {
        self.body.is_none()
    }

    pub fn blobs(&self) -> impl Iterator<Item = (&str, &Blob)> {
        self.assets
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .chain(self.body.iter().map(|blob| (self.path.as_str(), blob)))
    }

    pub fn excluded(&self, cfg: &Config) -> bool {
        blocked(&self.path, cfg) || self.assets.keys().any(|p| blocked(p, cfg))
    }

    pub fn note(&self, id: &str) -> Note {
        Note {
            id: id.to_owned(),
            path: PathBuf::from(&self.path),
            dirty: false,
            deleted: self.deleted(),
            attachments: self.assets.keys().map(PathBuf::from).collect(),
        }
    }

    pub fn verify(&self, cfg: &Config) -> Result<()> {
        ensure!(
            self.path == relative(Path::new(&self.path))?,
            "正文路径无效"
        );
        ensure!(
            self.assets.len() <= 1024 && (!self.deleted() || self.assets.is_empty()),
            "附件数量无效"
        );
        let mut names = BTreeSet::new();
        let mut bytes: u64 = 0;
        for (path, blob) in self.blobs() {
            ensure!(
                path == relative(Path::new(path))? && names.insert(path.to_lowercase()),
                "正文与附件路径冲突"
            );
            blob.verify(cfg)?;
            bytes = bytes.saturating_add(blob.bytes);
        }
        ensure!(
            bytes <= cfg.max_bytes.saturating_mul(8),
            "附件总大小超限，暂停同步"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexEntry {
    pub revision: Uuid,
    pub device: String,
    pub modified: u64,
    pub entry: Entry,
    #[serde(default)]
    pub body_meta: Option<RemoteMeta>,
    #[serde(default)]
    pub asset_meta: BTreeMap<String, RemoteMeta>,
}

impl IndexEntry {
    pub fn new(cfg: &Config, entry: Entry, body_meta: Option<RemoteMeta>, asset_meta: BTreeMap<String, RemoteMeta>) -> Self {
        Self {
            revision: Uuid::new_v4(),
            device: cfg.device.clone(),
            modified: now(),
            entry,
            body_meta,
            asset_meta,
        }
    }

    pub fn verify(&self, id: &str, cfg: &Config) -> Result<()> {
        valid_id(id)?;
        ensure!(
            self.device.len() <= 512 && !self.device.chars().any(char::is_control),
            "远端设备名称无效"
        );
        self.entry.verify(cfg)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteIndex {
    pub schema: u8,
    #[serde(default)]
    pub entries: BTreeMap<String, IndexEntry>,
}

impl Default for RemoteIndex {
    fn default() -> Self {
        Self {
            schema: INDEX_SCHEMA,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BaseState {
    pub revision: Uuid,
    pub device: String,
    pub modified: u64,
    pub entry: Entry,
    #[serde(default)]
    pub remote_meta: Option<RemoteMeta>,
    #[serde(default)]
    pub asset_meta: BTreeMap<String, RemoteMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Seen {
    pub revision: Uuid,
    pub local: Entry,
    #[serde(default)]
    pub remote_hash: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Ledger {
    pub schema: u8,
    pub bases: BTreeMap<String, BaseState>,
    pub pending: BTreeMap<String, Note>,
    pub conflicts: BTreeMap<String, Seen>,
    pub index_meta: Option<RemoteMeta>,
    pub cached_index: Option<RemoteIndex>,
    pub capabilities: Option<ServerCapabilities>,
    pub last_gc: u64,
}

impl Default for Ledger {
    fn default() -> Self {
        Self {
            schema: LEDGER_SCHEMA,
            bases: BTreeMap::new(),
            pending: BTreeMap::new(),
            conflicts: BTreeMap::new(),
            index_meta: None,
            cached_index: None,
            capabilities: None,
            last_gc: 0,
        }
    }
}

impl Ledger {
    pub fn accept(&mut self, id: &str, base: BaseState) {
        self.pending.remove(id);
        self.conflicts.remove(id);
        self.bases.insert(id.to_owned(), base);
    }
}

impl Item {
    pub fn from_note(note: &Note, kind: Kind, msg: impl Into<String>) -> Self {
        Self {
            id: note.id.clone(),
            path: note.path.clone(),
            kind,
            detail: msg.into(),
            attachments: note.attachments.clone(),
            conflict_path: None,
            backup_path: None,
        }
    }
}
