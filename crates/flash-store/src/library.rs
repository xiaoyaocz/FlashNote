use crate::{
    Document, Format, Stamp, Store, codec,
    disk::{self, absolute, child, key, path_str, valid_name},
    now,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const INDEX_LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const COLUMNS: &str = "id,path,title,modified,pinned,archived";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Note {
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    pub modified: i64,
    pub pinned: bool,
    pub archived: bool,
}

pub(crate) fn note(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get(0)?,
        path: PathBuf::from(row.get::<_, String>(1)?),
        title: row.get(2)?,
        modified: row.get(3)?,
        pinned: row.get(4)?,
        archived: row.get(5)?,
    })
}

pub(crate) fn identity(db: &Connection, path: &Path) -> Result<Option<String>> {
    Ok(identity_info(db, path)?.map(|(id, _)| id))
}

pub(crate) fn identity_info(db: &Connection, path: &Path) -> Result<Option<(String, bool)>> {
    Ok(db
        .query_row(
            "SELECT id,automatic FROM notes WHERE pkey=?1 AND deleted IS NULL",
            [key(path)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub(crate) fn ns(time: Option<SystemTime>) -> Option<i64> {
    time?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}

fn find(db: &Connection, id: &str, deleted: bool) -> Result<Note> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM notes WHERE id=?1 AND (deleted IS NOT NULL)=?2"),
        params![id, deleted],
        note,
    )
    .context("未找到该笔记")
}

fn brief(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("空白笔记")
        .chars()
        .take(80)
        .collect()
}

fn filename(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn reindex(
    db: &Connection,
    id: &str,
    path: &Path,
    text: &str,
    stamp: &Stamp,
) -> Result<()> {
    let (rowid, automatic): (i64, bool) = db.query_row(
        "SELECT rowid,automatic FROM notes WHERE id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let indexed = text.len() <= INDEX_LIMIT;
    let title = if automatic {
        brief(text)
    } else {
        filename(path)
    };
    db.execute(
        "UPDATE notes SET title=?1,modified=?2,mtime_ns=?3,size=?4,indexed=?5 WHERE rowid=?6",
        params![
            title,
            now(),
            ns(stamp.modified),
            i64::try_from(stamp.bytes)?,
            indexed,
            rowid
        ],
    )?;
    db.execute("DELETE FROM note_text WHERE rowid=?1", [rowid])?;
    if indexed {
        db.execute(
            "INSERT INTO note_text(rowid,body) VALUES(?1,?2)",
            params![rowid, text],
        )?;
    }
    Ok(())
}

fn rel_name(text: &str, id: &str, ext: &str, dir: &str, name: &str) -> Result<PathBuf> {
    let time = chrono::Local::now();
    let ext = ext.trim_start_matches('.');
    ensure!(valid_name(ext) && !ext.contains('.'), "扩展名无效");
    let title = brief(text)
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let title = title.trim_matches([' ', '.']);
    let title = if valid_name(title) { title } else { "笔记" };
    let interpolate = |pattern: &str| -> Result<String> {
        ensure!(
            !chrono::format::StrftimeItems::new(pattern)
                .any(|it| matches!(it, chrono::format::Item::Error)),
            "日期格式无效"
        );
        Ok(time
            .format(pattern)
            .to_string()
            .replace("{id}", &id[..4])
            .replace("{title}", title))
    };
    let stem = interpolate(name)?;
    ensure!(valid_name(&stem), "无效的文件命名规则");
    Ok(PathBuf::from(interpolate(dir)?).join(format!("{stem}.{ext}")))
}

fn unique(db: &Connection, first: PathBuf) -> Result<PathBuf> {
    let mut path = first.clone();
    for _ in 0..100 {
        if !path.try_exists()? && identity(db, &path)?.is_none() {
            return Ok(path);
        }
        let ext = first
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        path = first.with_file_name(format!(
            "{}-{}{}",
            filename(&first),
            &Uuid::new_v4().to_string()[..6],
            ext
        ));
    }
    bail!("无法生成唯一文件名")
}

/// The prepared record is durable before any directory entry is changed.
/// Recovery accepts a new pathname only if the bytes match the prepared digest.
pub(crate) struct Pending {
    id: String,
    kind: String,
    old: Option<PathBuf>,
    new: Option<PathBuf>,
    blob: Option<String>,
    hash: Vec<u8>,
}
impl Pending {
    pub(crate) fn start(
        db: &Connection,
        id: &str,
        kind: &str,
        old: Option<&Path>,
        new: Option<&Path>,
        blob: Option<String>,
        data: &[u8],
    ) -> Result<Self> {
        let hash = blake3::hash(data).as_bytes().to_vec();
        db.execute(
            "INSERT INTO pending(id,kind,old_path,new_path,blob,hash) VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id,
                kind,
                old.map(path_str).transpose()?,
                new.map(path_str).transpose()?,
                blob,
                hash
            ],
        )?;
        Ok(Self {
            id: id.to_string(),
            kind: kind.to_string(),
            old: old.map(PathBuf::from),
            new: new.map(PathBuf::from),
            blob,
            hash,
        })
    }
    pub(crate) fn forget(&self, db: &Connection) -> Result<()> {
        db.execute("DELETE FROM pending WHERE id=?1", [&self.id])?;
        Ok(())
    }
    pub(crate) fn finish(&self, db: &Connection, doc: Option<&Document>) -> Result<()> {
        let tx = db.unchecked_transaction()?;
        if let Some(doc) = doc {
            let auto = self.kind == "create";
            register(
                &tx,
                &self.id,
                doc,
                auto,
                matches!(self.kind.as_str(), "restore" | "save" | "move"),
            )?;
        } else {
            mark_deleted(&tx, &self.id, self.blob.as_deref())?;
        }
        self.forget(&tx)?;
        #[cfg(test)]
        crate::crash_tests::pause(&self.kind);
        tx.commit()?;
        Ok(())
    }
}

fn register(
    db: &Connection,
    id: &str,
    doc: &Document,
    automatic: bool,
    keep_auto: bool,
) -> Result<()> {
    let path = path_str(&doc.path)?;
    let pkey = key(&doc.path)?;
    db.execute("INSERT INTO notes(id,path,pkey,title,modified,automatic)
                VALUES(?1,?2,?3,'',?4,?5)
                ON CONFLICT(id) DO UPDATE SET path=excluded.path,pkey=excluded.pkey,deleted=NULL,trash_blob=NULL,
                automatic=CASE WHEN ?6 THEN notes.automatic ELSE excluded.automatic END",
        params![id,path,pkey,now(),automatic,keep_auto])?;
    reindex(db, id, &doc.path, &doc.text, &doc.stamp)
}

fn mark_deleted(db: &Connection, id: &str, blob: Option<&str>) -> Result<()> {
    db.execute(
        "DELETE FROM note_text WHERE rowid=(SELECT rowid FROM notes WHERE id=?1)",
        [id],
    )?;
    db.execute(
        "UPDATE notes SET deleted=?2,trash_blob=?3,indexed=0 WHERE id=?1 AND deleted IS NULL",
        params![id, now(), blob],
    )?;
    Ok(())
}

impl Store {
    // The coordinator file is shared between independently opened stores.
    pub(crate) fn coordinator(&self) -> Result<fs::File> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.data.join("operations.lock"))?;
        file.lock()?;
        Ok(file)
    }

    pub(crate) fn reconcile(&self) -> Result<()> {
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let pending = db
            .prepare("SELECT id,kind,old_path,new_path,blob,hash FROM pending")?
            .query_map([], |r| {
                Ok(Pending {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    old: r.get::<_, Option<String>>(2)?.map(PathBuf::from),
                    new: r.get::<_, Option<String>>(3)?.map(PathBuf::from),
                    blob: r.get(4)?,
                    hash: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for op in pending {
            if let Some(path) = &op.new {
                match disk::load(path.clone(), Some(op.id.clone()), None) {
                    Ok(doc) if doc.stamp.hash.as_slice() == op.hash => {
                        op.finish(&db, Some(&doc))?
                    }
                    Ok(_) => op.forget(&db)?, // never claim an unrelated replacement
                    Err(_) if path.try_exists().is_ok_and(|ok| !ok) => op.forget(&db)?,
                    Err(_) => continue, // offline or locked, retry at next open
                };
            } else if let Some(old) = &op.old {
                if old.try_exists().is_ok_and(|ok| ok) {
                    op.forget(&db)?;
                    continue;
                }
                if old.parent().is_some_and(Path::is_dir)
                    && old.try_exists().is_ok_and(|ok| !ok)
                    && let Some(blob) = &op.blob
                {
                    // An unavailable or damaged recovery blob is not evidence
                    // of an intentional deletion. Leave the intent in place
                    // without blocking unrelated tabs or issuing a tombstone.
                    let Ok(data) = self.get_blob("trash", blob) else {
                        continue;
                    };
                    if blake3::hash(&data).as_bytes().as_slice() == op.hash {
                        op.finish(&db, None)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn create(&self, text: &str, ext: &str) -> Result<Document> {
        self.create_named(text, ext, "%Y-%m", "%Y%m%d-%H%M%S-{id}")
    }
    pub fn create_named(
        &self,
        text: &str,
        ext: &str,
        subdir_pattern: &str,
        name_pattern: &str,
    ) -> Result<Document> {
        self.create_formatted(text, ext, subdir_pattern, name_pattern, Format::default())
    }
    pub fn create_formatted(
        &self,
        text: &str,
        ext: &str,
        subdir_pattern: &str,
        name_pattern: &str,
        format: Format,
    ) -> Result<Document> {
        ensure!(!text.trim().is_empty(), "空白页无需创建文件");
        let id = Uuid::new_v4().to_string();
        let rel = rel_name(text, &id, ext, subdir_pattern, name_pattern)?;
        let data = codec::encode(text, format)?;
        ensure!(
            data.len() as u64 <= disk::EDIT_LIMIT,
            "请以文件副本形式保存大范围内容"
        );
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        fs::create_dir_all(self.root())?;
        let path = unique(&db, child(self.root(), &rel)?)?;
        fs::create_dir_all(path.parent().context("无效目录")?)?;
        let op = Pending::start(&db, &id, "create", None, Some(&path), None, &data)?;
        let meta = match disk::create(&path, &data) {
            Ok(m) => m,
            Err(e) => {
                op.forget(&db)?;
                return Err(e);
            }
        };
        let doc = Document {
            path,
            id: Some(id),
            automatic: true,
            text: codec::normalize(text).into_owned(),
            format,
            read_only: false,
            stamp: disk::metadata_stamp(&meta, &data, format),
        };
        op.finish(&db, Some(&doc))?;
        Ok(doc)
    }
    fn list(&self, deleted: bool) -> Result<Vec<Note>> {
        let db = self.lock()?;
        let mut query=db.prepare(&format!("SELECT {COLUMNS} FROM notes WHERE (deleted IS NOT NULL)=?1
                                           ORDER BY deleted DESC,pinned DESC,modified DESC,rowid DESC"))?;
        Ok(query
            .query_map([deleted], note)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn notes(&self) -> Result<Vec<Note>> {
        self.list(false)
    }
    pub fn trash(&self) -> Result<Vec<Note>> {
        self.list(true)
    }
    /// UI entries only. Expired deletions still appear in trash() so a
    /// returning device cannot upload an old file as a newly created note.
    pub fn recoverable_trash(&self) -> Result<Vec<Note>> {
        let db = self.lock()?;
        let mut query = db.prepare(&format!(
            "SELECT {COLUMNS} FROM notes
            WHERE deleted IS NOT NULL AND trash_blob IS NOT NULL
            ORDER BY deleted DESC,pinned DESC,modified DESC,rowid DESC"
        ))?;
        Ok(query
            .query_map([], note)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn set_flags(&self, id: &str, pinned: bool, archived: bool) -> Result<()> {
        let n = self.lock()?.execute(
            "UPDATE notes SET pinned=?2,archived=?3 WHERE id=?1 AND deleted IS NULL",
            params![id, pinned, archived],
        )?;
        ensure!(n == 1, "未找到笔记");
        Ok(())
    }

    /// Register an explicitly selected existing note. Never implicitly register
    /// siblings of the file or paths outside the workspace.
    pub fn import(&self, path: impl AsRef<Path>) -> Result<Note> {
        let path = absolute(path.as_ref())?;
        let rel = path
            .strip_prefix(self.root())
            .context("请先将外部文件复制到笔记目录")?;
        let id = library_id(self, &path)?.unwrap_or_else(|| Uuid::new_v4().to_string());
        self.adopt(&id, rel)
    }

    /// File placement and any conflict resolution happen in the sync engine.
    pub fn adopt(&self, id: &str, relative: impl AsRef<Path>) -> Result<Note> {
        ensure!(!id.is_empty() && id.len() <= 256, "无效笔记 ID");
        let path = child(self.root(), relative.as_ref())?;
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;
        if let Some(existing) = identity(&tx, &path)? {
            ensure!(existing == id, "该位置已被其他笔记占用");
        }
        if let Ok(current) = find(&tx, id, false) {
            ensure!(
                current.path == path
                    || (current.path.starts_with(self.root()) && !current.path.try_exists()?),
                "已有同 ID 的本地笔记，请先解决冲突"
            );
        }
        let doc = disk::load(path, Some(id.to_string()), None)?;
        register(&tx, id, &doc, false, true)?;
        tx.commit()?;
        find(&db, id, false)
    }

    pub fn rename(&self, id: &str, new_path: impl AsRef<Path>) -> Result<Note> {
        self.relocate(id, new_path.as_ref(), None)
    }

    pub fn rename_external(&self, doc: &Document, target: impl AsRef<Path>) -> Result<PathBuf> {
        ensure!(
            doc.id.is_none() && !doc.read_only,
            "此操作只适用于可写的外部文件"
        );
        let to = absolute(target.as_ref())?;
        ensure!(
            to.parent() == doc.path.parent()
                && to
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(valid_name),
            "外部文件请在原目录重命名，跨目录移动请另存副本"
        );
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        ensure!(
            identity(&db, &doc.path)?.is_none()
                && identity(&db, &to)?.is_none()
                && !to.try_exists()?,
            "目标文件已存在或已由笔记库管理"
        );
        let (bytes, meta) = disk::read(&doc.path)?;
        ensure!(
            !meta.permissions().readonly() && blake3::hash(&bytes).as_bytes() == &doc.stamp.hash,
            "文件已发生变化，无法重命名"
        );
        move_unique(&doc.path, &to, &bytes)?;
        db.execute(
            "UPDATE history SET pkey=?1 WHERE note IS NULL AND pkey=?2",
            params![key(&to)?, key(&doc.path)?],
        )?;
        Ok(to)
    }

    pub(crate) fn relocate(
        &self,
        id: &str,
        input: &Path,
        expected: Option<(&Path, &[u8; 32])>,
    ) -> Result<Note> {
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let current = find(&db, id, false)?;
        let rel = if input.is_absolute() {
            input
                .strip_prefix(self.root())
                .context("移动目标必须位于笔记目录内")?
        } else {
            input
        };
        let path = child(self.root(), rel)?;
        if current.path == path {
            return Ok(current);
        }
        ensure!(
            !path.try_exists()? && identity(&db, &path)?.is_none(),
            "同名文件已存在"
        );
        let (bytes, meta) = disk::read(&current.path)?;
        if let Some((previous, hash)) = expected {
            ensure!(
                current.path == previous && blake3::hash(&bytes).as_bytes() == hash,
                "笔记在预览后发生变化，请重新确认"
            );
        }
        ensure!(!meta.permissions().readonly(), "文件为只读，无法重命名");
        let (text, format) = codec::decode(&bytes, None)?;
        fs::create_dir_all(path.parent().context("目标目录无效")?)?;
        let op = Pending::start(
            &db,
            id,
            if expected.is_some() { "move" } else { "rename" },
            Some(&current.path),
            Some(&path),
            None,
            &bytes,
        )?;
        if let Err(e) = move_unique(&current.path, &path, &bytes) {
            op.forget(&db)?;
            return Err(e);
        }
        let stamp = disk::metadata_stamp(&fs::metadata(&path)?, &bytes, format);
        let doc = Document {
            path,
            id: Some(id.to_string()),
            automatic: false,
            text,
            format,
            stamp,
            read_only: false,
        };
        op.finish(&db, Some(&doc))?;
        find(&db, id, false)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let current = find(&db, id, false)?;
        let (bytes, meta) = disk::read(&current.path)?;
        ensure!(!meta.permissions().readonly(), "不能删除只读文件");
        let blob = self.put_blob("trash", &bytes)?;
        let op = Pending::start(
            &db,
            id,
            "delete",
            Some(&current.path),
            None,
            Some(blob.clone()),
            &bytes,
        )?;
        let hash = blake3::hash(&bytes);
        if !disk::matches(&current.path, hash.as_bytes())? {
            op.forget(&db)?;
            bail!("删除前笔记内容已变化，操作取消");
        }
        if let Err(err) = fs::remove_file(&current.path) {
            op.forget(&db)?;
            self.remove_blob("trash", &blob);
            return Err(err.into());
        }
        op.finish(&db, None)
    }

    pub fn remote_deleted(&self, id: &str) -> Result<()> {
        self.remote_delete(id, None)
    }

    pub fn remote_deleted_with_copy(&self, id: &str, backup: impl AsRef<Path>) -> Result<()> {
        self.remote_delete(id, Some(backup.as_ref()))
    }

    fn remote_delete(&self, id: &str, backup: Option<&Path>) -> Result<()> {
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;
        let current = find(&tx, id, false)?;
        ensure!(!current.path.try_exists()?, "本地仍有文件，拒绝同步删除");
        let blob = backup
            .map(|p| self.put_blob("trash", &disk::read(p)?.0))
            .transpose()?;
        mark_deleted(&tx, id, blob.as_deref())?;
        tx.commit()?;
        Ok(())
    }

    pub fn restore(&self, id: &str) -> Result<Note> {
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let old = find(&db, id, true)?;
        let blob: String = db
            .query_row("SELECT trash_blob FROM notes WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .context("无可恢复的本地副本")?;
        let bytes = self.get_blob("trash", &blob)?;
        let path = unique(&db, old.path)?;
        let (text, format) = codec::decode(&bytes, None)?;
        fs::create_dir_all(path.parent().context("还原路径无效")?)?;
        let op = Pending::start(
            &db,
            id,
            "restore",
            None,
            Some(&path),
            Some(blob.clone()),
            &bytes,
        )?;
        let meta = match disk::create(&path, &bytes) {
            Ok(m) => m,
            Err(e) => {
                op.forget(&db)?;
                return Err(e);
            }
        };
        let doc = Document {
            path,
            id: Some(id.to_string()),
            automatic: false,
            text,
            format,
            read_only: false,
            stamp: disk::metadata_stamp(&meta, &bytes, format),
        };
        op.finish(&db, Some(&doc))?;
        self.remove_blob("trash", &blob);
        find(&db, id, false)
    }
}

fn library_id(store: &Store, path: &Path) -> Result<Option<String>> {
    let db = store.lock()?;
    identity(&db, path)
}

fn move_unique(old: &Path, new: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let from = wide(old);
        let to = wide(new);
        // SAFETY: pointers remain valid through this synchronous, no-overwrite move.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(17) {
            return Err(err.into());
        }
    }
    // Moving across volumes: publish the copy first, leave both files intact on
    // verification failure. Never remove an unrelated destination.
    disk::create(new, bytes)?;
    let hash = blake3::hash(bytes);
    ensure!(
        disk::matches(old, hash.as_bytes())? && disk::matches(new, hash.as_bytes())?,
        "移动时内容变化，已保留两个文件"
    );
    fs::remove_file(old)?;
    Ok(())
}
