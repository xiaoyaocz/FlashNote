//! Local data and file compatibility for FlashNote.
//!
//! The store never scans a folder into the set of synchronized notes.
//! It only registers explicit creates, imports and validated remote changes.
//! All APIs are synchronous. Invoke disk-intensive operations on worker threads.

mod batch;
mod codec;
#[cfg(test)]
mod crash_tests;
mod disk;
mod library;
mod portable;
mod recovery;
mod search;

pub use batch::{Conversion, Migration, MigrationPlan, Replacement};
pub use codec::{DecodeError, Encoding, Eol, Format, decode, encode, normalize};
pub use disk::{
    Document, EDIT_LIMIT, ReadSource, Stamp, WrittenMeta, elevated_create, elevated_replace,
    is_permission_denied, is_sharing_violation,
};
pub use library::Note;
pub use recovery::{Checkpoint, Draft, DraftConflict, Version};
pub use search::Hit;

use anyhow::{Context, Result, ensure};
use disk::{absolute, key};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WriteOp {
    Replace {
        path: PathBuf,
        expected_hash: [u8; 32],
    },
    Create {
        path: PathBuf,
    },
}

pub struct PreparedSave {
    pub op: WriteOp,
    pub bytes: Vec<u8>,
    pub format: Format,
    normalized_text: String,
    path: PathBuf,
    id: Option<String>,
    automatic: bool,
    pending: Option<library::Pending>,
}

pub enum ElevatedPlan {
    NoChange(Document),
    Write(PreparedSave),
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Cloneable handle. Clones serialize all mutations under the same lock.
#[derive(Clone)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
    root: Arc<PathBuf>,
    data: Arc<PathBuf>,
}

impl Store {
    pub fn open(data_dir: impl AsRef<Path>, root: impl AsRef<Path>) -> Result<Self> {
        Self::open_relocated(data_dir, root, None)
    }

    /// Open a copied portable store. The caller supplies a previous default
    /// Notes root only when its portable metadata establishes that identity.
    /// Rebase SQLite paths before replaying potentially unfinished writes.
    pub fn open_relocated(
        data_dir: impl AsRef<Path>,
        root: impl AsRef<Path>,
        previous_root: Option<&Path>,
    ) -> Result<Self> {
        ensure!(
            !data_dir.as_ref().as_os_str().is_empty(),
            "本机数据目录不能为空"
        );
        fs::create_dir_all(&data_dir).context("无法创建本机数据目录")?;
        let data = absolute(data_dir.as_ref())?;
        let root = absolute(root.as_ref())?;
        ensure!(
            data != root && !data.starts_with(&root),
            "本机数据库与恢复区不能放入笔记目录"
        );
        for name in ["drafts", "history", "trash"] {
            fs::create_dir_all(data.join(name))?;
        }
        let db = Connection::open(data.join("flashnote.db"))?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let out = Self {
            db: Arc::new(Mutex::new(db)),
            data: Arc::new(data),
            root: Arc::new(root),
        };
        if let Some(old) = previous_root {
            out.rebase_paths(old)?;
        }
        out.reconcile()?;
        Ok(out)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| anyhow::anyhow!("本机数据库锁异常，请重新打开应用"))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    /// Change the default for new notes without implicitly moving existing files.
    pub fn with_root(&self, root: impl AsRef<Path>) -> Result<Self> {
        let root = absolute(root.as_ref())?;
        ensure!(
            !self.data.starts_with(&root),
            "本机数据库与恢复区不能放入笔记目录"
        );
        Ok(Self {
            root: Arc::new(root),
            ..self.clone()
        })
    }

    pub fn save_session(&self, json: &str) -> Result<()> {
        serde_json::from_str::<serde_json::Value>(json).context("会话数据不是有效 JSON")?;
        self.lock()?.execute(
            "INSERT OR REPLACE INTO session(singleton,json) VALUES(1,?1)",
            [json],
        )?;
        Ok(())
    }

    pub fn session(&self) -> Result<Option<String>> {
        Ok(self
            .lock()?
            .query_row("SELECT json FROM session WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_dir_encoding(
        &self,
        dir: impl AsRef<Path>,
        encoding: Option<Encoding>,
    ) -> Result<()> {
        let pkey = key(&absolute(dir.as_ref())?)?;
        let db = self.lock()?;
        match encoding {
            Some(enc) => db.execute(
                "INSERT OR REPLACE INTO dir_encoding(pkey,encoding) VALUES(?1,?2)",
                params![pkey, serde_json::to_string(&enc)?],
            )?,
            None => db.execute("DELETE FROM dir_encoding WHERE pkey=?1", [pkey])?,
        };
        Ok(())
    }

    fn dir_encoding(db: &Connection, path: &Path) -> Result<Option<Encoding>> {
        let mut query = db.prepare_cached("SELECT encoding FROM dir_encoding WHERE pkey=?1")?;
        for dir in path.ancestors().skip(1) {
            let json: Option<String> = query.query_row([key(dir)?], |r| r.get(0)).optional()?;
            if let Some(s) = json {
                return Ok(Some(serde_json::from_str(&s)?));
            }
        }
        Ok(None)
    }

    /// Decode the same bytes used to choose the editor or paged reader.
    pub fn load_source(&self, source: ReadSource, encoding: Option<Encoding>) -> Result<Document> {
        let db = self.lock()?;
        let (id, automatic) = match library::identity_info(&db, &source.path)? {
            Some((id, automatic)) => (Some(id), automatic),
            None => (None, false),
        };
        let hint = match encoding {
            Some(e) => Some(e),
            None => Self::dir_encoding(&db, &source.path)?,
        };
        drop(db);
        source.decode(id, automatic, hint, encoding.is_some())
    }
    pub fn load(&self, path: impl AsRef<Path>) -> Result<Document> {
        self.load_source(ReadSource::open(path.as_ref())?, None)
    }
    pub fn load_as(&self, path: impl AsRef<Path>, encoding: Encoding) -> Result<Document> {
        self.load_source(ReadSource::open(path.as_ref())?, Some(encoding))
    }

    pub fn changed(&self, doc: &Document) -> Result<bool> {
        Ok(!disk::matches(&doc.path, &doc.stamp.hash)?)
    }

    /// Save As and exports cannot implicitly publish private text by replacing
    /// a managed note. Resolve path aliases before checking open tabs and IDs.
    pub fn copy_target(&self, path: impl AsRef<Path>, open: &[PathBuf]) -> Result<PathBuf> {
        let path = absolute(path.as_ref())?;
        let destination = key(&path)?;
        ensure!(
            !open.iter().any(|p| key(p).is_ok_and(|k| k == destination)),
            "此文件已在标签中打开，请选择不同文件名"
        );
        let db = self.lock()?;
        ensure!(
            library::identity(&db, &path)?.is_none(),
            "此路径已属于笔记库。为防止意外同步，请选择其他文件名"
        );
        Ok(path)
    }

    /// Preserve the line separators of the original when copying mixed-EOL text.
    /// An unavailable or concurrently changed source falls back to the editor's
    /// visible text, never to reading the new disk version as the user's copy.
    pub fn save_copy(
        &self,
        source: Option<&Document>,
        path: impl AsRef<Path>,
        text: &str,
        mut format: Format,
        overwrite: bool,
    ) -> Result<Document> {
        let path = self.copy_target(
            path,
            source.map_or(&[][..], |doc| std::slice::from_ref(&doc.path)),
        )?;
        if format.eol == Eol::Mixed {
            if let Some(doc) = source
                && let Ok((old, _)) = disk::read(&doc.path)
                && blake3::hash(&old).as_bytes() == &doc.stamp.hash
            {
                let bytes = codec::with_source(text, format, Some((&old, doc.stamp.format)))?;
                let raw = codec::raw_text(&bytes, format)?;
                return self.save_as(path, &raw, format, overwrite);
            }
            format.eol = Eol::Lf;
        }
        self.save_as(path, text, format, overwrite)
    }

    /// Explicit Save As writes a file without enrolling it in the note library.
    /// Managed files must be edited through their own identity and stamp.
    pub fn save_as(
        &self,
        path: impl AsRef<Path>,
        text: &str,
        format: Format,
        overwrite: bool,
    ) -> Result<Document> {
        let path = self.copy_target(path, &[])?;
        if path.try_exists()? {
            ensure!(overwrite, "目标文件已存在");
            let doc = self.load(&path)?;
            ensure!(
                doc.id.is_none(),
                "此路径已属于笔记库。为防止意外同步，请选择其他文件名"
            );
            return self.save(&Document { format, ..doc }, text);
        }
        let bytes = codec::encode(text, format)?;
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        ensure!(
            library::identity(&db, &path)?.is_none(),
            "该路径为丢失的笔记保留，请另选路径"
        );
        let meta = disk::create(&path, &bytes)?;
        Ok(Document {
            id: None,
            automatic: false,
            path,
            format,
            text: normalize(text).into_owned(),
            read_only: false,
            stamp: disk::metadata_stamp(&meta, &bytes, format),
        })
    }

    /// Optimistic write against the last successful load/save. Even if timestamps
    /// collide we never knowingly overwrite a different revision.
    pub fn save(&self, doc: &Document, text: &str) -> Result<Document> {
        self.save_with_backup(doc, text, None)
    }

    fn save_with_backup(
        &self,
        doc: &Document,
        text: &str,
        reason: Option<&str>,
    ) -> Result<Document> {
        ensure!(!doc.read_only, "文档为只读，请另存为副本");
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let path = &doc.path;
        ensure!(
            library::identity(&db, path)? == doc.id,
            "笔记路径或归属已变化，请重新打开"
        );
        let (old, mut meta) =
            disk::read(path).context("无法读取原文件，请检查位置，或另存为副本")?;
        ensure!(!meta.permissions().readonly(), "原文件为只读");
        ensure!(
            blake3::hash(&old).as_bytes() == &doc.stamp.hash,
            "文件已被其他程序修改，请先比较差异或另存副本"
        );
        let normalized = normalize(text);
        let original = doc.stamp.format;
        let format = doc.format;
        // The editor may have taken ownership of doc.text, so never use it as
        // the base revision. Legacy code pages can have multiple byte sequences
        // for the same Unicode character: leave those bytes alone on no-op saves.
        let unchanged_legacy = format == original
            && format.encoding.marker().is_empty()
            && codec::decode(&old, Some(original.encoding))?.0 == normalized;
        let mut pending = None;
        let stamp = if unchanged_legacy {
            disk::metadata_stamp(&meta, &old, format)
        } else {
            let bytes = codec::with_source(text, format, Some((&old, original)))?;
            if bytes != old {
                // Publish the recovery snapshot before the native file replace.
                self.archive_bytes(
                    &db,
                    path,
                    doc.id.as_deref(),
                    &old,
                    original,
                    reason.unwrap_or("自动保存"),
                    reason.is_none(),
                )?;
                if let Some(id) = &doc.id {
                    pending = Some(library::Pending::start(
                        &db,
                        id,
                        "save",
                        Some(path),
                        Some(path),
                        None,
                        &bytes,
                    )?);
                }
                meta = match disk::replace(path, &bytes, &doc.stamp.hash) {
                    Ok(meta) => meta,
                    Err(e) => {
                        if let Some(op) = pending {
                            op.forget(&db)?;
                        }
                        return Err(e);
                    }
                };
            }
            disk::metadata_stamp(&meta, &bytes, format)
        };
        let saved = Document {
            path: path.clone(),
            id: doc.id.clone(),
            automatic: doc.automatic,
            text: normalized.into_owned(),
            format,
            stamp,
            read_only: false,
        };
        if let Some(op) = pending {
            op.finish(&db, Some(&saved))?;
        }
        Ok(saved)
    }

    /// Stage a save for an elevated helper without holding SQLite or coordinator
    /// locks across the UAC prompt. The original bytes are archived locally
    /// before returning `ElevatedPlan::Write`.
    pub fn prepare_elevated_save(&self, doc: &Document, text: &str) -> Result<ElevatedPlan> {
        ensure!(!doc.read_only, "文档为只读，请另存为副本");
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let path = &doc.path;
        ensure!(
            library::identity(&db, path)? == doc.id,
            "笔记路径或归属已变化，请重新打开"
        );
        let (old, meta) = disk::read(path).context("无法读取原文件，请检查位置，或另存为副本")?;
        ensure!(!meta.permissions().readonly(), "原文件为只读");
        ensure!(
            blake3::hash(&old).as_bytes() == &doc.stamp.hash,
            "文件已被其他程序修改，请先比较差异或另存副本"
        );
        let normalized = normalize(text);
        let original = doc.stamp.format;
        let format = doc.format;
        let unchanged_legacy = format == original
            && format.encoding.marker().is_empty()
            && codec::decode(&old, Some(original.encoding))?.0 == normalized;
        if unchanged_legacy {
            return Ok(ElevatedPlan::NoChange(Document {
                path: path.clone(),
                id: doc.id.clone(),
                automatic: doc.automatic,
                text: normalized.into_owned(),
                format,
                stamp: disk::metadata_stamp(&meta, &old, format),
                read_only: false,
            }));
        }
        let bytes = codec::with_source(text, format, Some((&old, original)))?;
        if bytes == old {
            return Ok(ElevatedPlan::NoChange(Document {
                path: path.clone(),
                id: doc.id.clone(),
                automatic: doc.automatic,
                text: normalized.into_owned(),
                format,
                stamp: disk::metadata_stamp(&meta, &bytes, format),
                read_only: false,
            }));
        }
        self.archive_bytes(
            &db,
            path,
            doc.id.as_deref(),
            &old,
            original,
            "管理员保存前",
            false,
        )?;
        let pending = if let Some(id) = &doc.id {
            Some(library::Pending::start(
                &db,
                id,
                "save",
                Some(path),
                Some(path),
                None,
                &bytes,
            )?)
        } else {
            None
        };
        Ok(ElevatedPlan::Write(PreparedSave {
            op: WriteOp::Replace {
                path: path.clone(),
                expected_hash: doc.stamp.hash,
            },
            bytes,
            format,
            normalized_text: normalized.into_owned(),
            path: path.clone(),
            id: doc.id.clone(),
            automatic: doc.automatic,
            pending,
        }))
    }

    /// Stage a Save As copy (either creating a new file or replacing an existing
    /// unmanaged file) for an elevated helper.
    pub fn prepare_elevated_save_copy(
        &self,
        source: Option<&Document>,
        path: impl AsRef<Path>,
        open: &[PathBuf],
        text: &str,
        mut format: Format,
        overwrite: bool,
    ) -> Result<ElevatedPlan> {
        let dest = self.copy_target(path, open)?;
        let body = if format.eol == Eol::Mixed {
            if let Some(doc) = source
                && let Ok((old, _)) = disk::read(&doc.path)
                && blake3::hash(&old).as_bytes() == &doc.stamp.hash
            {
                let bytes = codec::with_source(text, format, Some((&old, doc.stamp.format)))?;
                codec::raw_text(&bytes, format)?.into_owned()
            } else {
                format.eol = Eol::Lf;
                text.to_owned()
            }
        } else {
            text.to_owned()
        };
        if dest.try_exists()? {
            ensure!(overwrite, "目标文件已存在");
            let doc = self.load(&dest)?;
            ensure!(
                doc.id.is_none(),
                "此路径已属于笔记库。为防止意外同步，请选择其他文件名"
            );
            return self.prepare_elevated_save(&Document { format, ..doc }, &body);
        }
        let bytes = codec::encode(&body, format)?;
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        ensure!(
            library::identity(&db, &dest)?.is_none(),
            "该路径为丢失的笔记保留，请另选路径"
        );
        Ok(ElevatedPlan::Write(PreparedSave {
            op: WriteOp::Create { path: dest.clone() },
            bytes,
            format,
            normalized_text: normalize(&body).into_owned(),
            path: dest,
            id: None,
            automatic: false,
            pending: None,
        }))
    }

    /// Stage creating a brand-new empty/initial file at a protected path.
    pub fn prepare_elevated_create(
        &self,
        path: impl AsRef<Path>,
        text: &str,
        format: Format,
    ) -> Result<ElevatedPlan> {
        self.prepare_elevated_save_copy(None, path, &[], text, format, false)
    }

    /// Finish a prepared elevated save after the helper reports success.
    pub fn commit_elevated_save(
        &self,
        prepared: PreparedSave,
        written: WrittenMeta,
    ) -> Result<Document> {
        let stamp = match fs::metadata(&prepared.path) {
            Ok(meta) => disk::metadata_stamp(&meta, &prepared.bytes, prepared.format),
            Err(_) => Stamp {
                hash: *blake3::hash(&prepared.bytes).as_bytes(),
                bytes: written.len,
                modified: written.modified_time(),
                format: prepared.format,
            },
        };
        let saved = Document {
            path: prepared.path,
            id: prepared.id,
            automatic: prepared.automatic,
            text: prepared.normalized_text,
            format: prepared.format,
            stamp,
            read_only: written.read_only,
        };
        if let Some(op) = prepared.pending {
            let db = self.lock()?;
            op.finish(&db, Some(&saved))?;
        }
        Ok(saved)
    }

    /// Roll back any pending database record when the elevated helper fails or
    /// the user cancels UAC.
    pub fn abort_elevated_save(&self, prepared: PreparedSave) -> Result<()> {
        if let Some(op) = prepared.pending {
            let db = self.lock()?;
            op.forget(&db)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod elevated_store_tests {
    use super::*;

    #[test]
    fn prepare_commit_and_abort_elevated_save_preserve_history_and_pending() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let data = tmp.path().join("Data");
        let root = tmp.path().join("Notes");
        let store = Store::open(&data, &root)?;

        // Managed note: abort cleans up pending record; commit archives & updates stamp.
        let note = store.create_named("hello", "txt", "", "elevated-{id}")?;
        let plan = store.prepare_elevated_save(&note, "world")?;
        let ElevatedPlan::Write(prepared) = plan else {
            panic!("expected write plan");
        };
        assert!(matches!(prepared.op, WriteOp::Replace { .. }));
        assert_eq!(store.history(&note.path)?.len(), 1);
        store.abort_elevated_save(prepared)?;

        let plan = store.prepare_elevated_save(&note, "world")?;
        let ElevatedPlan::Write(prepared) = plan else {
            panic!("expected write plan");
        };
        let written = match &prepared.op {
            WriteOp::Replace {
                path,
                expected_hash,
            } => elevated_replace(path, &prepared.bytes, expected_hash)?,
            WriteOp::Create { .. } => unreachable!(),
        };
        let saved = store.commit_elevated_save(prepared, written)?;
        assert_eq!(fs::read_to_string(&note.path)?, "world");
        assert!(!store.changed(&saved)?);

        // No-op elevated save returns NoChange.
        assert!(matches!(
            store.prepare_elevated_save(&saved, "world")?,
            ElevatedPlan::NoChange(_)
        ));

        // Elevated create path writes an unmanaged file.
        let ext = tmp.path().join("external.ini");
        let ElevatedPlan::Write(create_plan) =
            store.prepare_elevated_create(&ext, "k=v\n", Format::default())?
        else {
            panic!("expected create plan");
        };
        let written = match &create_plan.op {
            WriteOp::Create { path } => elevated_create(path, &create_plan.bytes)?,
            WriteOp::Replace { .. } => unreachable!(),
        };
        let created = store.commit_elevated_save(create_plan, written)?;
        assert!(created.id.is_none());
        assert_eq!(fs::read_to_string(&ext)?, "k=v\r\n");
        Ok(())
    }
}
