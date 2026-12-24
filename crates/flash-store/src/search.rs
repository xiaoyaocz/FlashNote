use crate::{
    Store, disk,
    library::{self, Note},
};
use anyhow::Result;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug)]
pub struct Hit {
    pub note: Note,
    pub snippet: String,
}

fn snippet(body: &str, query: &str) -> Option<String> {
    let folded = body.to_lowercase();
    let start = folded.find(query)?;
    let at = folded[..start].chars().count();
    let skip = at.saturating_sub(24);
    let mut result = body
        .chars()
        .skip(skip)
        .take(100)
        .collect::<String>()
        .replace(['\r', '\n'], " ");
    if skip > 0 {
        result.insert(0, '…');
    }
    Some(result)
}

impl Store {
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Note>> {
        Ok(self
            .search_hits(query, limit, &AtomicBool::new(false))?
            .into_iter()
            .map(|r| r.note)
            .collect())
    }

    /// Trigrams cannot match one- and two-character queries. Scan those in
    /// recency order and check cancellation between documents. Avoid holding
    /// the DB lock while touching unindexed files or waiting for slower disks.
    pub fn search_hits(&self, query: &str, limit: usize, cancel: &AtomicBool) -> Result<Vec<Hit>> {
        let query = query.trim().to_lowercase();
        if limit == 0 || cancel.load(Ordering::Relaxed) {
            return Ok(vec![]);
        }
        let (rows, candidates) = {
            let db = self.lock()?;
            let mut stmt = db.prepare(&format!(
                "SELECT {},rowid,indexed,size,mtime_ns FROM notes WHERE deleted IS NULL
                ORDER BY pinned DESC,modified DESC,rowid DESC",
                library::COLUMNS
            ))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        library::note(r)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, bool>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, Option<i64>>(9)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let candidates = if query.chars().count() >= 3 && !query.contains('\0') {
                let pattern = format!("\"{}\"", query.replace('"', "\"\""));
                Some(
                    db.prepare("SELECT rowid FROM note_text WHERE note_text MATCH ?1")?
                        .query_map([pattern], |r| r.get::<_, i64>(0))?
                        .collect::<rusqlite::Result<HashSet<_>>>()?,
                )
            } else {
                None
            };
            (rows, candidates)
        };
        let mut out = Vec::new();
        for (note, rowid, indexed, size, mtime) in rows {
            if cancel.load(Ordering::Relaxed) || out.len() >= limit {
                break;
            }
            if query.is_empty()
                || note.title.to_lowercase().contains(&query)
                || note
                    .path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().to_lowercase().contains(&query))
            {
                out.push(Hit {
                    snippet: note.title.clone(),
                    note,
                });
                continue;
            }
            let stale = !indexed
                || std::fs::metadata(&note.path).is_ok_and(|m| {
                    i64::try_from(m.len()).ok() != size || library::ns(m.modified().ok()) != mtime
                });
            let body = if stale {
                let Ok(doc) = disk::load(note.path.clone(), Some(note.id.clone()), None) else {
                    continue;
                };
                doc.text
            } else {
                if candidates
                    .as_ref()
                    .is_some_and(|hits| !hits.contains(&rowid))
                {
                    continue;
                }
                let db = self.lock()?;
                use rusqlite::OptionalExtension;
                let Some(body) = db
                    .query_row("SELECT body FROM note_text WHERE rowid=?1", [rowid], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?
                else {
                    continue;
                };
                body
            };
            if let Some(snippet) = snippet(&body, &query) {
                out.push(Hit { note, snippet });
            }
        }
        Ok(out)
    }
}
