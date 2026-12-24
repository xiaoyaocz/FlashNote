//! Preview plans bind the source bytes, destination, and replacement result
//! together. Confirming stale previews cannot silently edit a different file.
use crate::{Document, Encoding, Format, Store, codec, disk};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    ops::Deref,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug)]
pub struct Conversion {
    pub path: PathBuf,
    pub original: Format,
    pub target: Format,
    pub bytes_before: u64,
    pub bytes_after: u64,
    fingerprint: [u8; 32],
    converted: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct Replacement {
    pub path: PathBuf,
    pub before: String,
    pub after: String,
    pub snippet: String,
    pub changed: bool,
    format: Format,
    source: [u8; 32],
    preview: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct Migration {
    pub id: String,
    pub from: PathBuf,
    pub to: PathBuf,
    pub issue: Option<String>,
    pub is_attachment: bool,
    fingerprint: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct MigrationPlan {
    source: PathBuf,
    target: PathBuf,
    entries: Vec<Migration>,
}

impl Deref for MigrationPlan {
    type Target = [Migration];
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}
impl<'a> IntoIterator for &'a MigrationPlan {
    type Item = &'a Migration;
    type IntoIter = std::slice::Iter<'a, Migration>;
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl MigrationPlan {
    pub fn target(&self) -> &Path {
        &self.target
    }

    fn entry(&self, id: &str, relative: &Path, is_attachment: bool) -> Migration {
        let from = self.source.join(relative);
        let to = self.target.join(relative);
        let inspect = || -> Result<[u8; 32]> {
            disk::child(&self.source, relative)?;
            disk::child(&self.target, relative)?;
            ensure!(!to.try_exists()?, "目标已存在同名文件");
            let (data, meta) = disk::read(&from)?;
            ensure!(
                is_attachment || !meta.permissions().readonly(),
                "文件为只读"
            );
            Ok(*blake3::hash(&data).as_bytes())
        };
        let (fingerprint, issue) = match inspect() {
            Ok(hash) => (hash, None),
            Err(e) => ([0; 32], Some(e.to_string())),
        };
        Migration {
            id: id.to_owned(),
            from,
            to,
            issue,
            is_attachment,
            fingerprint,
        }
    }

    fn add_images(&mut self, id: &str, relative: &Path, text: &str) {
        use pulldown_cmark::{Event, Parser, Tag};
        for event in Parser::new(text) {
            let Event::Start(Tag::Image { dest_url, .. }) = event else {
                continue;
            };
            let raw = dest_url.split(['?', '#']).next().unwrap_or_default();
            if raw.contains(':') || raw.is_empty() {
                continue;
            }
            let Ok(local) = percent_encoding::percent_decode_str(raw).decode_utf8() else {
                continue;
            };
            let mut rel = relative.parent().unwrap_or(Path::new("")).to_owned();
            let mut in_root = true;
            for item in Path::new(local.as_ref()).components() {
                match item {
                    Component::Normal(n) => rel.push(n),
                    Component::CurDir => {}
                    Component::ParentDir if rel.pop() => {}
                    _ => {
                        in_root = false;
                        break;
                    }
                }
            }
            if !in_root
                || !rel.extension().is_some_and(|s| {
                    matches!(
                        s.to_string_lossy().to_ascii_lowercase().as_str(),
                        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "avif" | "bmp" | "ico"
                    )
                })
            {
                continue;
            }
            let from = self.source.join(&rel);
            if self.entries.iter().any(|e| e.from == from) {
                continue;
            }
            self.entries.push(self.entry(id, &rel, true));
        }
    }
}

fn excerpt(text: &str, at: usize) -> String {
    let mut result = String::new();
    if at > 20 {
        result.push('…');
    }
    result.extend(
        text.chars()
            .skip(at.saturating_sub(20))
            .take(92)
            .map(|c| match c {
                '\r' | '\n' => '↵',
                '\t' => ' ',
                _ => c,
            }),
    );
    result
}

fn binary(bytes: &[u8], encoding: Encoding) -> bool {
    if matches!(encoding, Encoding::Utf16Le | Encoding::Utf16Be) {
        return false;
    }
    let sample = &bytes[..bytes.len().min(8192)];
    sample.contains(&0)
        || sample.starts_with(b"%PDF-")
        || sample.starts_with(b"PK\x03\x04")
        || sample
            .iter()
            .filter(|&&b| matches!(b,1..=8|14..=31))
            .count()
            * 24
            > sample.len()
}

fn skip(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    matches!(
        name.as_ref(),
        ".git" | ".hg" | ".svn" | "node_modules" | "target"
    ) || name.starts_with(".flashnote-")
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

impl Store {
    pub fn plan_migration(&self, target: impl AsRef<Path>) -> Result<MigrationPlan> {
        let to = self.with_root(target)?;
        let root = self.root();
        ensure!(
            !root.starts_with(to.root()) && !to.root().starts_with(root),
            "原目录与目标目录不能重叠"
        );
        let mut plan = MigrationPlan {
            source: root.to_owned(),
            target: to.root().to_owned(),
            entries: vec![],
        };
        for note in self.notes()? {
            let Ok(rel) = note.path.strip_prefix(root) else {
                continue;
            };
            let mut entry = plan.entry(&note.id, rel, false);
            if entry.issue.is_none()
                && note.path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
                })
            {
                match self.load(&note.path) {
                    Ok(doc) => plan.add_images(&note.id, rel, &doc.text),
                    Err(e) => entry.issue = Some(e.to_string()),
                }
            }
            plan.entries.push(entry);
        }
        Ok(plan)
    }

    /// Recheck every item before moving the first note. Shared image files are
    /// copied, not removed from the original folder because other documents can
    /// reference them too. No unmatched sibling files are migrated.
    pub fn migrate(&self, plan: &MigrationPlan) -> Result<Store> {
        ensure!(self.root() == plan.source, "笔记目录已变更，请重新预览");
        let destination = self.with_root(&plan.target)?;
        ensure!(destination.root() == plan.target, "迁移目标位置已变化");
        let current = self
            .notes()?
            .into_iter()
            .filter(|note| note.path.starts_with(self.root()))
            .count();
        ensure!(
            current == plan.iter().filter(|e| !e.is_attachment).count(),
            "笔记列表已变化，请重新预览"
        );
        for entry in plan {
            if let Some(issue) = &entry.issue {
                bail!("{} · {issue}", entry.from.display());
            }
            let rel = entry.from.strip_prefix(self.root())?;
            let from = disk::child(self.root(), rel)?;
            let to = disk::child(destination.root(), rel)?;
            ensure!(
                !to.try_exists()? && disk::matches(&from, &entry.fingerprint)?,
                "预览后文件或目录已变化：{}",
                from.display()
            );
        }
        fs::create_dir_all(destination.root())?;
        for image in plan.iter().filter(|e| e.is_attachment) {
            let bytes = disk::read(&image.from)?.0;
            ensure!(
                blake3::hash(&bytes).as_bytes() == &image.fingerprint,
                "图片内容已变化"
            );
            fs::create_dir_all(image.to.parent().context("目标路径无效")?)?;
            disk::create(&image.to, &bytes)?;
        }
        let mut moved: Vec<&Migration> = vec![];
        for item in plan.iter().filter(|e| !e.is_attachment) {
            if let Err(err) =
                destination.relocate(&item.id, &item.to, Some((&item.from, &item.fingerprint)))
            {
                let mut failed = Vec::new();
                for done in moved.into_iter().rev() {
                    if self
                        .relocate(&done.id, &done.from, Some((&done.to, &done.fingerprint)))
                        .is_err()
                    {
                        failed.push(done.to.display().to_string());
                    }
                }
                if failed.is_empty() {
                    return Err(err).context("迁移中止，先前已移动的笔记已还原，已复制的附件保留");
                }
                bail!(
                    "迁移中止：{err}。以下笔记仍保留在目标目录：{}",
                    failed.join("，")
                );
            }
            moved.push(item);
        }
        Ok(destination)
    }

    pub fn preview_conversion(
        &self,
        path: impl AsRef<Path>,
        encoding: Encoding,
        bom: bool,
    ) -> Result<Conversion> {
        let doc = self.load(path)?;
        ensure!(!doc.read_only, "文件为只读");
        let old = disk::read(&doc.path)?.0;
        ensure!(
            blake3::hash(&old).as_bytes() == &doc.stamp.hash,
            "文件正在更新，请重试"
        );
        ensure!(
            !binary(&old, doc.format.encoding),
            "检测到二进制文件，跳过转码"
        );
        let target = Format {
            encoding,
            bom,
            eol: doc.format.eol,
        };
        let new = if target == doc.format {
            old
        } else {
            codec::with_source(&doc.text, target, Some((&old, doc.format)))?
        };
        Ok(Conversion {
            path: doc.path,
            original: doc.format,
            target,
            bytes_before: doc.stamp.bytes,
            bytes_after: new.len() as u64,
            fingerprint: doc.stamp.hash,
            converted: *blake3::hash(&new).as_bytes(),
        })
    }

    pub fn apply_conversion(&self, c: &Conversion) -> Result<Document> {
        let mut doc = self.load_as(&c.path, c.original.encoding)?;
        ensure!(
            doc.stamp.hash == c.fingerprint && doc.stamp.format == c.original,
            "文件在转码预览后已变化"
        );
        let check = self.preview_conversion(&c.path, c.target.encoding, c.target.bom)?;
        ensure!(
            check.converted == c.converted
                && check.target == c.target
                && check.fingerprint == c.fingerprint,
            "目标格式在预览后已变化"
        );
        doc.format = c.target;
        self.save_with_backup(&doc, &doc.text, Some("批量转码前"))
    }

    /// Returning None skips the file, returning the original text represents a
    /// search-only match and does not cause a write.
    pub fn find_files(
        &self,
        root: &Path,
        cancel: &AtomicBool,
        mut replace: impl FnMut(&str) -> Result<Option<String>>,
    ) -> Result<Vec<Replacement>> {
        let mut hits = Vec::new();
        if cancel.load(Ordering::Relaxed) {
            return Ok(hits);
        }
        let meta = root.symlink_metadata()?;
        ensure!(
            meta.is_dir() && !linked(&meta),
            "请选择普通目录，不能跟随链接"
        );
        let root = disk::absolute(root)?;
        ensure!(
            !root.starts_with(self.data_dir()) || root.starts_with(self.root()),
            "不能搜索应用私有目录"
        );
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if dir == root => return Err(e.into()),
                Err(_) => continue,
            };
            for item in entries.flatten() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let path = item.path();
                if skip(&path) || path == self.data_dir() {
                    continue;
                }
                let Ok(meta) = path.symlink_metadata() else {
                    continue;
                };
                if linked(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !meta.is_file() || meta.len() > disk::EDIT_LIMIT {
                    continue;
                }
                let Ok(path) = disk::absolute(&path) else {
                    continue;
                };
                if !path.starts_with(&root) {
                    continue;
                }
                let Ok((bytes, _)) = disk::read(&path) else {
                    continue;
                };
                let hint = {
                    let db = self.lock()?;
                    Self::dir_encoding(&db, &path)?
                };
                let Ok((text, format)) = codec::decode(&bytes, hint) else {
                    continue;
                };
                if binary(&bytes, format.encoding) || text.contains('\0') {
                    continue;
                }
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let Some(result) = replace(&text)? else {
                    continue;
                };
                let changed = text != result;
                let at = if changed {
                    text.chars()
                        .zip(result.chars())
                        .take_while(|(a, b)| a == b)
                        .count()
                } else {
                    0
                };
                let before = excerpt(&text, at);
                let after = excerpt(&result, at);
                let snippet = if changed {
                    format!("− {before}\n+ {after}")
                } else {
                    before.clone()
                };
                hits.push(Replacement {
                    path,
                    before,
                    after,
                    snippet,
                    changed,
                    format,
                    source: *blake3::hash(&bytes).as_bytes(),
                    preview: *blake3::hash(result.as_bytes()).as_bytes(),
                });
            }
        }
        hits.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(hits)
    }

    pub fn apply_replacement(
        &self,
        rep: &Replacement,
        replace: impl FnOnce(&str) -> Result<String>,
    ) -> Result<()> {
        ensure!(
            !linked(&rep.path.symlink_metadata()?) && disk::absolute(&rep.path)? == rep.path,
            "目标路径已发生变化"
        );
        let doc = self.load_as(&rep.path, rep.format.encoding)?;
        ensure!(doc.stamp.hash == rep.source, "文件在替换预览后已被修改");
        let result = replace(&doc.text)?;
        ensure!(
            blake3::hash(result.as_bytes()).as_bytes() == &rep.preview,
            "替换结果与预览不一致，请重新预览"
        );
        if rep.changed {
            self.save_with_backup(&doc, &result, Some("跨文件替换前"))?;
        }
        Ok(())
    }
}
