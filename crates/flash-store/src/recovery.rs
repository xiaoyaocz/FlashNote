use crate::{
    Document, Format, Store, codec,
    disk::{self, absolute, key, path_str},
    library, now,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug)]
pub struct DraftConflict;

impl std::fmt::Display for DraftConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("本机草稿与其他窗口冲突，未覆盖。请另存为副本")
    }
}
impl std::error::Error for DraftConflict {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Draft {
    pub key: String,
    pub path: Option<PathBuf>,
    pub text: String,
    pub format: Format,
    pub revision: u64,
    pub modified: i64,
}

/// Lightweight startup metadata. A cleared checkpoint retains a high-water
/// mark to prevent older, delayed autosaves from resurrecting its contents.
#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub key: String,
    pub path: Option<PathBuf>,
    pub revision: u64,
    pub has_text: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub id: i64,
    pub modified: i64,
    pub reason: String,
    pub bytes: u64,
}

const INTERVAL_MS: i64 = 5 * 60 * 1000;
const DAY: i64 = 86_400_000;

impl Store {
    /// Does not read any document or draft payloads.
    pub fn checkpoints(&self) -> Result<Vec<Checkpoint>> {
        let db = self.lock()?;
        let mut query = db.prepare(
            "SELECT key,path,revision,file IS NOT NULL FROM drafts ORDER BY modified DESC,rowid DESC"
        )?;
        Ok(query
            .query_map([], |row| {
                Ok(Checkpoint {
                    key: row.get(0)?,
                    path: row.get::<_, Option<String>>(1)?.map(PathBuf::from),
                    revision: row.get::<_, i64>(2)?.max(0) as u64,
                    has_text: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// A damaged payload must not prevent the remaining tabs from opening.
    pub fn draft(&self, key: &str) -> Result<Option<Draft>> {
        let db = self.lock()?;
        let mut query = db.prepare("SELECT key,path,revision,modified,format,file FROM drafts WHERE key=?1 AND file IS NOT NULL")?;
        let mut rows = query.query([key])?;
        rows.next()?.map(|row| self.read_draft(row)).transpose()
    }

    fn read_draft(&self, row: &rusqlite::Row<'_>) -> Result<Draft> {
        let file: String = row.get(5)?;
        Ok(Draft {
            key: row.get(0)?,
            path: row.get::<_, Option<String>>(1)?.map(PathBuf::from),
            revision: row.get::<_, i64>(2)?.try_into()?,
            modified: row.get(3)?,
            format: serde_json::from_str(&row.get::<_, String>(4)?)?,
            text: String::from_utf8(self.get_blob("drafts", &file)?)?,
        })
    }
    pub(crate) fn put_blob(&self, category: &str, data: &[u8]) -> Result<String> {
        let filename = Uuid::new_v4().to_string();
        disk::create(&self.data.join(category).join(&filename), data)?;
        Ok(filename)
    }
    pub(crate) fn get_blob(&self, category: &str, filename: &str) -> Result<Vec<u8>> {
        let token = Uuid::parse_str(filename)?;
        Ok(fs::read(self.data.join(category).join(token.to_string()))?)
    }
    pub(crate) fn remove_blob(&self, category: &str, filename: &str) {
        if let Ok(token) = Uuid::parse_str(filename) {
            let _ = fs::remove_file(self.data.join(category).join(token.to_string()));
        }
    }

    /// A tab restored from its session key resumes *after* this watermark.
    pub fn last_revision(&self, key: &str) -> Result<u64> {
        let revision: Option<i64> = self
            .lock()?
            .query_row("SELECT revision FROM drafts WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(revision.unwrap_or_default().try_into()?)
    }

    pub fn save_draft(
        &self,
        key: &str,
        path: Option<&Path>,
        text: &str,
        format: Format,
        revision: u64,
    ) -> Result<()> {
        self.write_checkpoint(key, path, text, format, revision, false)
    }

    /// The UI must not acknowledge a stale checkpoint as a successful save.
    pub fn checkpoint(
        &self,
        key: &str,
        path: Option<&Path>,
        text: &str,
        format: Format,
        revision: u64,
    ) -> Result<()> {
        self.write_checkpoint(key, path, text, format, revision, true)
    }

    fn write_checkpoint(
        &self,
        key: &str,
        path: Option<&Path>,
        text: &str,
        format: Format,
        revision: u64,
        require_current: bool,
    ) -> Result<()> {
        ensure!(!key.is_empty(), "恢复草稿需要稳定标识");
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;
        let revision = i64::try_from(revision)?;
        let prior: Option<(Option<String>, i64)> = tx
            .query_row(
                "SELECT file,revision FROM drafts WHERE key=?1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((file, prior_revision)) = &prior
            && *prior_revision >= revision
        {
            if *prior_revision == revision
                && let Some(file) = file
            {
                let (saved_path, saved_format): (Option<String>, String) = tx.query_row(
                    "SELECT path,format FROM drafts WHERE key=?1",
                    [key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                ensure!(
                    saved_path.as_deref() == path.map(path_str).transpose()?
                        && serde_json::from_str::<Format>(&saved_format)? == format
                        && self.get_blob("drafts", file)? == text.as_bytes(),
                    DraftConflict
                );
            } else {
                ensure!(!require_current, DraftConflict);
            }
            return Ok(());
        }
        // Keep recovery UTF-8 independent of whether the current text can be
        // represented in the intended on-disk code page.
        let file = self.put_blob("drafts", text.as_bytes())?;
        tx.execute("INSERT OR REPLACE INTO drafts(key,path,revision,modified,format,file) VALUES(?1,?2,?3,?4,?5,?6)",
            params![key,path.map(path_str).transpose()?,revision,now(),serde_json::to_string(&format)?,file])?;
        tx.commit()?;
        if let Some((Some(old), _)) = prior {
            self.remove_blob("drafts", &old);
        }
        Ok(())
    }
    pub fn clear_draft(&self, key: &str, through_revision: u64) -> Result<()> {
        self.clear_checkpoint(key, through_revision, None)
    }

    /// Never remove a different writer's draft at the same revision.
    pub fn clear_own_draft(&self, key: &str, through_revision: u64, text: &str) -> Result<()> {
        self.clear_checkpoint(key, through_revision, Some(text))
    }

    fn clear_checkpoint(
        &self,
        key: &str,
        through_revision: u64,
        expected: Option<&str>,
    ) -> Result<()> {
        let through_revision = i64::try_from(through_revision).unwrap_or(i64::MAX);
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;
        if let Some(text) = expected {
            let own: Option<String> = tx
                .query_row(
                    "SELECT file FROM drafts WHERE key=?1 AND revision=?2 AND file IS NOT NULL",
                    params![key, through_revision],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(file) = own {
                ensure!(
                    self.get_blob("drafts", &file)? == text.as_bytes(),
                    "同版本草稿已包含其他内容，已保留该草稿"
                );
            }
        }
        let file: Option<String> = tx
            .query_row(
                "SELECT file FROM drafts WHERE key=?1 AND revision<=?2",
                params![key, through_revision],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        // Persist a revision watermark even when the first checkpoint has not
        // arrived yet. A late autosave cannot resurrect explicitly discarded text.
        tx.execute(
            "INSERT INTO drafts(key,revision,modified,format) VALUES(?1,?2,?3,'')
            ON CONFLICT(key) DO UPDATE SET revision=excluded.revision,modified=excluded.modified,
            path=NULL,file=NULL,format='' WHERE drafts.revision<=excluded.revision",
            params![key, through_revision, now()],
        )?;
        tx.commit()?;
        if let Some(old) = file {
            self.remove_blob("drafts", &old);
        }
        Ok(())
    }

    pub fn drafts(&self) -> Result<Vec<Draft>> {
        let db = self.lock()?;
        let mut list=db.prepare("SELECT key,path,revision,modified,format,file FROM drafts WHERE file IS NOT NULL ORDER BY modified DESC")?;
        let mut rows = list.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(self.read_draft(row)?);
        }
        Ok(items)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn archive_bytes(
        &self,
        db: &Connection,
        path: &Path,
        id: Option<&str>,
        bytes: &[u8],
        format: Format,
        reason: &str,
        automatic: bool,
    ) -> Result<i64> {
        let pkey = key(path)?;
        let tx = db.unchecked_transaction()?;
        // Preserve the beginning of the editing interval and the immediately
        // preceding on-disk version. Explicit bookmarks are never coalesced.
        let mut retired = None;
        if automatic {
            let recent = tx
                .prepare(
                    "SELECT id,file FROM history
                WHERE ((?1 IS NOT NULL AND note=?1) OR (?1 IS NULL AND note IS NULL AND pkey=?2))
                AND automatic=1 AND modified>?3 ORDER BY id DESC LIMIT 2",
                )?
                .query_map(params![id, pkey, now() - INTERVAL_MS], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if recent.len() == 2 {
                tx.execute("DELETE FROM history WHERE id=?1", [recent[0].0])?;
                retired = Some(recent[0].1.clone());
            }
        }
        let file = self.put_blob("history", bytes)?;
        tx.execute(
            "INSERT INTO history(note,pkey,modified,reason,file,format,bytes,automatic)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
                pkey,
                now(),
                reason,
                file,
                serde_json::to_string(&format)?,
                bytes.len() as i64,
                automatic
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        if let Some(file) = retired {
            self.remove_blob("history", &file);
        }
        Ok(id)
    }

    pub fn snapshot(&self, doc: &Document, text: &str, reason: &str) -> Result<i64> {
        let db = self.lock()?;
        let format = Format {
            eol: crate::Eol::Lf,
            ..Default::default()
        };
        self.archive_bytes(
            &db,
            &doc.path,
            doc.id.as_deref(),
            text.as_bytes(),
            format,
            reason,
            false,
        )
    }
    pub fn import_history(
        &self,
        path: impl AsRef<Path>,
        backup: impl AsRef<Path>,
        reason: &str,
    ) -> Result<i64> {
        let dest = absolute(path.as_ref())?;
        let data = disk::read(backup.as_ref())?.0;
        let format = codec::decode(&data, None)?.1;
        let db = self.lock()?;
        self.archive_bytes(
            &db,
            &dest,
            library::identity(&db, &dest)?.as_deref(),
            &data,
            format,
            reason,
            false,
        )
    }
    pub fn history(&self, path: impl AsRef<Path>) -> Result<Vec<Version>> {
        let path = absolute(path.as_ref())?;
        let db = self.lock()?;
        let id = library::identity(&db, &path)?;
        let mut query=db.prepare("SELECT id,modified,reason,bytes FROM history
            WHERE ((?1 IS NOT NULL AND note=?1) OR (?1 IS NULL AND note IS NULL AND pkey=?2)) ORDER BY id DESC")?;
        Ok(query
            .query_map(params![id, key(&path)?], |r| {
                Ok(Version {
                    id: r.get(0)?,
                    modified: r.get(1)?,
                    reason: r.get(2)?,
                    bytes: r.get::<_, i64>(3)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn version(&self, id: i64) -> Result<String> {
        let (bytes, format) = self.version_bytes(id)?;
        Ok(codec::decode(&bytes, Some(format.encoding))?.0)
    }
    pub fn version_bytes(&self, id: i64) -> Result<(Vec<u8>, Format)> {
        let db = self.lock()?;
        let (file, format): (String, String) = db
            .query_row("SELECT file,format FROM history WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .context("未找到历史版本")?;
        Ok((
            self.get_blob("history", &file)?,
            serde_json::from_str(&format)?,
        ))
    }
    pub fn clear_history(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = absolute(path.as_ref())?;
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;
        let id = library::identity(&tx, &path)?;
        let files=tx.prepare("DELETE FROM history WHERE
            ((?1 IS NOT NULL AND note=?1) OR (?1 IS NULL AND note IS NULL AND pkey=?2)) RETURNING file")?
            .query_map(params![id,key(&path)?],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;
        for f in files {
            self.remove_blob("history", &f);
        }
        Ok(())
    }

    /// Retain tombstone identities after expiring the private trash payloads.
    /// A disconnected sync client must never mistake expiry for a new upload.
    pub fn prune(&self, days: u32, history_budget: u64) -> Result<usize> {
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;
        let cutoff = now() - i64::from(days) * DAY;
        let mut total = 0u64;
        let mut expired = Vec::new();
        {
            let mut q =
                tx.prepare("SELECT id,file,modified,bytes FROM history ORDER BY id DESC")?;
            let mut rows = q.query([])?;
            while let Some(row) = rows.next()? {
                let len = u64::try_from(row.get::<_, i64>(3)?)?;
                if row.get::<_, i64>(2)? < cutoff || total.saturating_add(len) > history_budget {
                    expired.push((row.get::<_, i64>(0)?, row.get::<_, String>(1)?));
                } else {
                    total += len;
                }
            }
        }
        for (id, _) in &expired {
            tx.execute("DELETE FROM history WHERE id=?1", [id])?;
        }
        let trash = tx
            .prepare("SELECT trash_blob FROM notes WHERE deleted<?1 AND trash_blob IS NOT NULL")?
            .query_map([cutoff], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.execute(
            "UPDATE notes SET trash_blob=NULL WHERE deleted<?1 AND trash_blob IS NOT NULL",
            [cutoff],
        )?;
        tx.execute(
            "DELETE FROM drafts WHERE file IS NULL AND modified<?1",
            [now() - 30 * DAY],
        )?;
        tx.commit()?;
        // Blob names are unique UUIDs and the committed rows no longer
        // reference these files. Slow filesystem deletes need no DB lock.
        drop(db);
        for name in &trash {
            self.remove_blob("trash", name);
        }
        for (_, name) in &expired {
            self.remove_blob("history", name);
        }
        Ok(expired.len() + trash.len())
    }
}
