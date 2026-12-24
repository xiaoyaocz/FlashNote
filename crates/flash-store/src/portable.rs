//! Portable installations can be copied while the old volume is detached or
//! assigned to unrelated files. Never resolve or open the previous root.
use crate::{
    Store,
    disk::{self, key, path_str},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use std::path::{Component, Path, PathBuf};

fn strip_root(path: &Path, root: &Path) -> Result<Option<PathBuf>> {
    if let Ok(relative) = path.strip_prefix(root) {
        return Ok(Some(relative.to_path_buf()));
    }
    if cfg!(windows) {
        // pkey is folded while stored filenames retain the original case.
        let count = root.components().count();
        let prefix: PathBuf = path.components().take(count).collect();
        if key(&prefix)? == key(root)? {
            return Ok(Some(path.components().skip(count).collect()));
        }
    }
    Ok(None)
}

fn rebase(value: &str, old: &Path, new: &Path) -> Result<Option<PathBuf>> {
    let Some(relative) = strip_root(dunce::simplified(Path::new(value)), old)? else {
        return Ok(None);
    };
    if relative.as_os_str().is_empty() {
        return Ok(Some(new.to_path_buf()));
    }
    // Reject path traversal and destination symlink escapes. Missing files
    // remain registered and their payloads and recovery records are retained.
    Ok(Some(disk::child(new, &relative)?))
}

impl Store {
    pub(crate) fn rebase_paths(&self, old: &Path) -> Result<()> {
        let old = dunce::simplified(old);
        let new = self.root();
        ensure!(
            old.is_absolute()
                && old.parent().is_some()
                && new.parent().is_some()
                && !old.components().any(|c| matches!(c, Component::ParentDir)),
            "便携版原笔记目录无效"
        );
        if old == new {
            return Ok(());
        }
        ensure!(
            !strip_root(old, new)?.is_some_and(|p| !p.as_os_str().is_empty())
                && !strip_root(new, old)?.is_some_and(|p| !p.as_os_str().is_empty()),
            "原目录与目标目录不能重叠"
        );
        let _guard = self.coordinator()?;
        let db = self.lock()?;
        let tx = db.unchecked_transaction()?;

        // Both live and retired rows move so deletion markers still refer to
        // the same relative names. UNIQUE indexes reject conflicting owners.
        for (table, column) in [
            ("notes", "path"),
            ("drafts", "path"),
            ("history", "pkey"),
            ("dir_encoding", "pkey"),
            ("pending", "old_path"),
            ("pending", "new_path"),
        ] {
            // The identifiers above are fixed constants. Values are bound.
            let rows = tx
                .prepare(&format!(
                    "SELECT rowid,{column} FROM {table} WHERE {column} IS NOT NULL"
                ))?
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut change =
                tx.prepare(&format!("UPDATE {table} SET {column}=?1 WHERE rowid=?2"))?;
            for (row, value) in rows {
                let Some(dest) = rebase(&value, old, new)? else {
                    continue;
                };
                if table == "notes" {
                    tx.execute(
                        "UPDATE notes SET path=?1,pkey=?2 WHERE rowid=?3",
                        params![path_str(&dest)?, key(&dest)?, row],
                    )
                    .context("搬迁目标已登记其他笔记，已撤销路径更新")?;
                } else if column == "pkey" {
                    change
                        .execute(params![key(&dest)?, row])
                        .context("搬迁目标已有目录设置，已撤销路径更新")?;
                } else {
                    change.execute(params![path_str(&dest)?, row])?;
                }
            }
        }
        let pending = tx
            .prepare("SELECT id,new_path FROM pending WHERE new_path IS NOT NULL")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, value) in pending {
            let path = Path::new(&value);
            if strip_root(path, new)?.is_some() {
                ensure!(
                    crate::library::identity(&tx, path)?.is_none_or(|owner| owner == id),
                    "搬迁目标已登记其他笔记，已撤销路径更新"
                );
            }
        }
        let session: Option<String> = tx
            .query_row("SELECT json FROM session WHERE singleton=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(session) = session {
            let mut model: serde_json::Value = serde_json::from_str(&session)?;
            let mut changed = false;
            if let Some(tabs) = model.get_mut("tabs").and_then(|t| t.as_array_mut()) {
                for tab in tabs {
                    if let Some(value) = tab.get_mut("path")
                        && let Some(current) = value.as_str()
                        && let Some(dest) = rebase(current, old, new)?
                    {
                        *value = path_str(&dest)?.into();
                        changed = true;
                    }
                }
            }
            if changed {
                tx.execute(
                    "UPDATE session SET json=?1 WHERE singleton=1",
                    [serde_json::to_string(&model)?],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
