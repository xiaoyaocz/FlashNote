//! Network adapters run outside GPUI. Credentials are borrowed by the transports
//! only and never written to the note catalogue, sync ledger or error messages.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result, ensure};
use flash_store::Store;
use flash_sync::{Config, Item, Kind, Note, Report, Request, Resolution};
use percent_encoding::percent_decode_str;
use pulldown_cmark::{Event, Parser, Tag};
use serde::{Deserialize, Serialize};

pub mod agent;
pub mod piccc;

fn interrupted(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "操作已取消");
    Ok(())
}

fn key(path: &Path) -> String {
    let value = path.to_string_lossy();
    if cfg!(windows) {
        value
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    } else {
        value.into_owned()
    }
}

/// Only regular image files under a managed assets folder are eligible.
/// Resolve dot components relative to the Markdown file without following links
/// or accessing the network, even when the file came from another device.
fn image_path(note: &Path, src: &str) -> Option<PathBuf> {
    let raw = src.split(['?', '#']).next()?;
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .ok()?
        .replace('\\', "/");
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.contains(':')
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    let mut result = note.parent()?.to_path_buf();
    for part in Path::new(&decoded).components() {
        match part {
            Component::Normal(name) => result.push(name),
            Component::CurDir => (),
            Component::ParentDir if result.pop() => (),
            _ => return None,
        }
    }
    let ext = result.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif" | "ico" | "tif" | "tiff" | "svg"
    ) || !result
        .parent()?
        .iter()
        .any(|name| name.eq_ignore_ascii_case("assets"))
    {
        return None;
    }
    Some(result)
}

fn extract_html_image_srcs(html: &str) -> Vec<&str> {
    use std::sync::LazyLock;
    static IMG_SRC: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?is)<(?:img|source)\b[^>]*?\b(?:src|srcset)\s*=\s*(?:"([^"]+)"|'([^']+)')"#)
            .unwrap()
    });
    let mut out = Vec::new();
    for caps in IMG_SRC.captures_iter(html) {
        if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
            let val = m.as_str().trim();
            // For srcset, grab each candidate URL before optional width/density descriptor.
            for part in val.split(',') {
                if let Some(src) = part.split_whitespace().next()
                    && !src.is_empty()
                {
                    out.push(src);
                }
            }
        }
    }
    out
}

fn images(relative: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    for event in Parser::new(text) {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                if let Some(path) = image_path(relative, &dest_url) {
                    found.insert(path);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                for src in extract_html_image_srcs(&html) {
                    if let Some(path) = image_path(relative, src) {
                        found.insert(path);
                    }
                }
            }
            _ => {}
        }
    }
    found.into_iter().collect()
}

fn safe_source(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut full = root.to_path_buf();
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return false;
        };
        full.push(name);
        let Ok(meta) = full.symlink_metadata() else {
            return false;
        };
        if meta.is_symlink() {
            return false;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
    }
    true
}

fn collect_notes(
    store: &Store,
    cfg: &Config,
    dirty: &HashSet<PathBuf>,
    cancel: &AtomicBool,
) -> Result<(Vec<Note>, HashMap<String, String>)> {
    let mut items = Vec::new();
    let mut errors = HashMap::new();
    let dirty: HashSet<_> = dirty.iter().map(|path| key(path)).collect();
    let active = store.notes()?;
    let trash = store.trash()?;
    for (item, deleted) in active
        .into_iter()
        .map(|n| (n, false))
        .chain(trash.into_iter().map(|n| (n, true)))
    {
        interrupted(cancel)?;
        // Switching the default root does not authorize uploading previous libraries.
        let Ok(path) = item.path.strip_prefix(store.root()) else {
            continue;
        };
        let dirty = dirty.contains(&key(&item.path)) || dirty.contains(&key(path));
        let mut note = Note {
            id: item.id,
            path: path.to_path_buf(),
            dirty,
            deleted,
            attachments: vec![],
        };
        if !dirty
            && !deleted
            && path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("md")
                    || ext.eq_ignore_ascii_case("markdown")
                    || ext.eq_ignore_ascii_case("txt")
            })
            && safe_source(store.root(), &item.path)
            && fs::metadata(&item.path)
                .is_ok_and(|m| m.len() <= cfg.max_bytes.min(flash_store::EDIT_LIMIT))
        {
            match store.load(&item.path) {
                Ok(doc) => note.attachments = images(path, &doc.text),
                Err(e) => {
                    // A failed attachment scan must neither drop unseen assets
                    // from the manifest nor block unrelated notes in the batch.
                    note.dirty = true;
                    errors.insert(
                        note.id.clone(),
                        format!("读取笔记附件列表失败，已保留本机版本 · {e:#}"),
                    );
                }
            }
        }
        items.push(note);
    }
    Ok((items, errors))
}

// The sync library verifies and commits file bytes first. Journal pending DB
// updates so a transient SQLite error doesn't orphan a moved or deleted note.
#[derive(Deserialize, Serialize)]
struct Receipt {
    id: String,
    root: PathBuf,
    path: PathBuf,
    backup: Option<PathBuf>,
    removed: bool,
}

/// The sync namespace includes the spelling returned by canonicalize(). For
/// a disconnected *old* portable drive, derive the Windows spelling lexically.
fn portable_spelling(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy().replace('/', "\\");
        if s.starts_with(r"\\?\") {
            return PathBuf::from(s);
        }
        if let Some(unc) = s.strip_prefix(r"\\") {
            return PathBuf::from(format!(r"\\?\UNC\{unc}"));
        }
        PathBuf::from(format!(r"\\?\{s}"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Called only when portable metadata confirms that an entire installation was
/// moved. All filesystem operations stay under the new Data directory. No old
/// path is probed, even if a different disk has since acquired its drive letter.
pub fn rebase_portable(store: &Store, old: &Path, cfg: &Config) -> Result<()> {
    let state = store.data_dir().join("webdav");
    if !safe_source(store.data_dir(), &state) || key(old) == key(store.root()) {
        return Ok(());
    }
    ensure!(
        old.is_absolute()
            && !old
                .components()
                .any(|part| matches!(part, Component::ParentDir)),
        "便携版原目录无效"
    );
    let old_data = old
        .parent()
        .context("便携版原目录无效")?
        .join("Data/webdav");
    let old_root = portable_spelling(old);
    let new_root = portable_spelling(store.root());
    let mut moved = None;
    if let (Ok(first), Ok(next)) = (
        flash_sync::state_name(cfg, &old_root),
        flash_sync::state_name(cfg, &new_root),
    ) && first != next
    {
        let src = state.join(&first);
        let dst = state.join(&next);
        if safe_source(&state, &src) && src.is_dir() && !dst.try_exists()? {
            // The atomic rename carries the pending queue, conflict copies
            // and history together. Never merge or overwrite another ledger.
            fs::rename(&src, &dst).context("迁移便携版 WebDAV 同步记录失败")?;
        }
        // Resuming after a shutdown between rename and receipt rewrite.
        if !src.try_exists()? && safe_source(&state, &dst) && dst.is_dir() {
            moved = Some((first, next));
        }
    }
    let receipts = state.join("receipts");
    if !safe_source(&state, &receipts) {
        return Ok(());
    }
    for file in fs::read_dir(&receipts)? {
        let file = file?;
        let path = file.path();
        if !file.file_type()?.is_file()
            || !path.extension().is_some_and(|s| s == "json")
            || !safe_source(&receipts, &path)
        {
            continue;
        }
        ensure!(
            file.metadata()?.len() <= 1024 * 1024,
            "本机同步登记记录异常，已保留原件"
        );
        let mut receipt: Receipt = serde_json::from_slice(&fs::read(&path)?)?;
        if key(&receipt.root) != key(old) {
            continue;
        }
        if let Some(backup) = receipt.backup.as_mut() {
            let original = portable_spelling(backup);
            let old_state = portable_spelling(&old_data);
            let relative = original
                .strip_prefix(&old_state)
                .context("便携版同步备份不在原数据目录")?;
            ensure!(
                !relative.as_os_str().is_empty()
                    && relative
                        .components()
                        .all(|p| matches!(p, Component::Normal(_))),
                "便携版备份相对路径无效"
            );
            *backup = if let Some((prior, next)) = &moved
                && let Ok(tail) = relative.strip_prefix(prior)
            {
                state.join(next).join(tail)
            } else {
                state.join(relative)
            };
        }
        receipt.root = store.root().to_owned();
        let mut temp = tempfile::NamedTempFile::new_in(&receipts)?;
        serde_json::to_writer(&mut temp, &receipt)?;
        temp.as_file().sync_all()?;
        temp.persist(&path)?;
    }
    Ok(())
}

fn record(store: &Store, r: &Receipt) -> Result<()> {
    ensure!(
        r.root == store.root()
            && r.path
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "同步记录与当前笔记库不匹配"
    );
    if let Some(path) = &r.backup {
        let state = store.data_dir().join("webdav").canonicalize()?;
        ensure!(path.canonicalize()?.starts_with(&state), "同步快照路径无效");
    }
    if r.removed {
        if store.trash()?.iter().any(|n| n.id == r.id) {
            return Ok(());
        }
        if let Some(backup) = &r.backup {
            store.remote_deleted_with_copy(&r.id, backup)?;
        } else {
            store.remote_deleted(&r.id)?;
        }
    } else {
        let note = store.adopt(&r.id, &r.path)?;
        if let Some(backup) = &r.backup {
            store.import_history(&note.path, backup, "WebDAV 更新前")?;
        }
    }
    Ok(())
}

fn replay(store: &Store, dir: &Path) -> Result<Vec<(Receipt, String)>> {
    let mut pending = Vec::new();
    fs::create_dir_all(dir)?;
    for file in fs::read_dir(dir)? {
        let file = file?;
        if file.file_type()?.is_file() && file.path().extension().is_some_and(|s| s == "json") {
            ensure!(
                file.metadata()?.len() <= 1024 * 1024,
                "本机同步登记记录异常，已保留原件"
            );
            let r: Receipt = serde_json::from_slice(&fs::read(file.path())?)?;
            if r.root == store.root() {
                if let Err(e) = record(store, &r) {
                    pending.push((r, format!("恢复笔记目录登记失败 · {e:#}")));
                } else {
                    fs::remove_file(file.path())?;
                }
            }
        }
    }
    Ok(pending)
}

fn apply(store: &Store, dir: &Path, item: &Item) -> Result<()> {
    let r = Receipt {
        id: item.id.clone(),
        path: item.path.clone(),
        root: store.root().to_path_buf(),
        backup: item.backup_path.clone(),
        removed: item.kind == Kind::DeleteLocal,
    };
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, &r)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    let receipt = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
    temp.persist_noclobber(&receipt)?;
    record(store, &r)?;
    fs::remove_file(receipt)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn sync(
    store: Store,
    cfg: Config,
    password: String,
    dirty: HashSet<PathBuf>,
    preview: bool,
    cancel: Arc<AtomicBool>,
    resolve: Option<(String, Resolution)>,
    confirm_deletes: bool,
    on_progress: Option<Arc<dyn Fn(flash_sync::Progress) + Send + Sync>>,
) -> Result<Report> {
    interrupted(&cancel)?;
    let state = store.data_dir().join("webdav");
    let receipts = state.join("receipts");
    let pending = if !preview {
        replay(&store, &receipts)?
    } else {
        vec![]
    };
    let (mut notes, mut errors) = collect_notes(&store, &cfg, &dirty, &cancel)?;
    // Reserve the path and id of each unregistered transfer. Only its own
    // sync is held back while independent notes continue to make progress.
    for (receipt, error) in pending {
        errors.insert(receipt.id.clone(), error);
        if let Some(note) = notes.iter_mut().find(|n| n.id == receipt.id) {
            note.dirty = true;
        } else {
            notes.push(Note {
                id: receipt.id,
                path: receipt.path,
                dirty: true,
                ..Note::default()
            });
        }
    }
    if notes.is_empty() && !store.root().try_exists()? {
        fs::create_dir_all(store.root()).context("创建本机笔记目录失败")?;
    }
    let mut request = Request::new(cfg, store.root().to_path_buf(), state, notes);
    request.cancel = cancel;
    request.confirm_deletes = confirm_deletes;
    if let Some(cb) = on_progress {
        request = request.with_progress(cb);
    }
    if let Some((id, choice)) = resolve {
        request.resolve(&id, choice);
    }
    let mut report = if preview {
        request.preview(&password)?
    } else {
        request.sync(&password)?
    };
    // A cancellation can race with a completed file transfer. Always apply
    // those receipts; never discard results for bytes that already reached disk.
    for item in &mut report.items {
        if let Some(message) = errors.get(&item.id) {
            item.kind = Kind::Error;
            item.detail = message.clone();
            report.pending += 1;
        } else if !preview
            && matches!(item.kind, Kind::Download | Kind::DeleteLocal)
            && let Err(e) = apply(&store, &receipts, item)
        {
            item.kind = Kind::Error;
            item.detail = format!("同步文件已保存，登记笔记失败 · {e:#}");
            report.pending += 1;
        }
    }
    Ok(report)
}

#[cfg(test)]
#[path = "../crates/flash-sync/tests/common/mod.rs"]
mod dav_fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn two_stores_exchange_notes_history_and_recover_deletions() -> Result<()> {
        let dav = dav_fixture::Dav::start();
        let tmp = tempfile::tempdir()?;
        let a = Store::open(tmp.path().join("data-a"), tmp.path().join("root-a"))?;
        let b = Store::open(tmp.path().join("data-b"), tmp.path().join("root-b"))?;
        let run = |s: &Store, preview: bool| -> Result<Report> {
            let device = if s.data_dir() == a.data_dir() {
                "A"
            } else {
                "B"
            };
            let report = sync(
                s.clone(),
                dav.config(device),
                "p".into(),
                HashSet::new(),
                preview,
                Arc::default(),
                None,
                false,
                None,
            )?;
            assert!(
                !report.items.iter().any(|i| i.kind == Kind::Error),
                "{report:?}"
            );
            Ok(report)
        };
        let doc = a.create_named("![图片](../assets/a.png)", "md", "inbox", "source")?;
        fs::create_dir_all(a.root().join("assets"))?;
        fs::write(a.root().join("assets/a.png"), b"fixture image")?;
        fs::write(a.root().join("external.txt"), b"private")?;
        let preview = run(&a, true)?;
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.items[0].kind, Kind::Upload);
        dav.check(|s| assert!(s.data.is_empty()));
        assert_eq!(run(&a, false)?.items[0].kind, Kind::Upload);
        assert_eq!(run(&b, true)?.items[0].kind, Kind::Download);
        assert!(b.notes()?.is_empty());
        assert_eq!(run(&b, false)?.items[0].kind, Kind::Download);
        assert_eq!(&fs::read(b.root().join("assets/a.png"))?, b"fixture image");
        assert!(!b.root().join("external.txt").exists());
        let other = b.notes()?.pop().unwrap();
        assert_eq!(Some(other.id.clone()), doc.id);
        let current = b.load(&other.path)?;
        let current = b.save(&current, "![图片](../assets/a.png)\n改文")?;
        dav.check(|s| s.offline = true);
        assert!(run(&b, false).is_err());
        dav.check(|s| s.offline = false);
        assert_eq!(run(&b, false)?.items[0].kind, Kind::Upload);
        assert_eq!(run(&a, false)?.items[0].kind, Kind::Download);
        assert_eq!(a.load(&doc.path)?.text, current.text);
        assert!(!a.history(&doc.path)?.is_empty());
        b.rename(&other.id, "topic/新名字.md")?;
        assert_eq!(run(&b, false)?.items[0].kind, Kind::Upload);
        assert_eq!(run(&a, false)?.items[0].kind, Kind::Download);
        assert!(a.root().join("topic/新名字.md").is_file());
        a.delete(&other.id)?;
        assert_eq!(run(&a, false)?.items[0].kind, Kind::DeleteRemote);
        assert_eq!(run(&b, false)?.items[0].kind, Kind::DeleteLocal);
        assert_eq!(b.trash()?[0].id, other.id);
        b.restore(&other.id)?;
        assert_eq!(run(&b, false)?.items[0].kind, Kind::Upload);
        assert_eq!(run(&a, false)?.items[0].kind, Kind::Download);
        assert_eq!(a.notes()?[0].id, other.id);
        assert!(run(&a, false)?.items.is_empty() && run(&b, false)?.items.is_empty());
        Ok(())
    }

    #[test]
    fn images_only_reference_local_assets() {
        let note = Path::new("archive/a.md");
        let links = images(
            note,
            concat!(
                "![a](../assets/%E5%9B%BE%20A.png#anchor)\n",
                "![b](../assets/%E5%9B%BE%20A.png)\n",
                "![c](assets/x.jpg)\n",
                "![bmp](../assets/a.bmp)\n",
                "<img src=\"assets/shot.png\" alt=\"shot\">\n",
                "<source srcset='assets/hero.webp 1x, https://example.com/skip.webp 2x'>\n",
                "![d](http://localhost/assets/p.png)\n",
                "![e](%2F%2Fserver/assets/p.png)\n",
                "![f](../../assets/p.png)\n",
                "![g](assets/private.txt)\n",
                "![h](private/p.png)\n",
                "\u{60}![i](assets/in_code.png)\u{60}\n",
                "\u{60}<img src=\"assets/in_code_html.png\">\u{60}\n",
            ),
        );
        assert_eq!(
            links,
            [
                PathBuf::from("archive/assets/hero.webp"),
                PathBuf::from("archive/assets/shot.png"),
                PathBuf::from("archive/assets/x.jpg"),
                PathBuf::from("assets/a.bmp"),
                PathBuf::from("assets/图 A.png"),
            ]
        );
    }

    #[test]
    fn external_plain_file_from_jianguoyun_is_adopted_into_store() -> Result<()> {
        let dav = dav_fixture::Dav::start_with(dav_fixture::Dialect::Jianguoyun);
        dav.check(|s| {
            s.put_external("/记事本/FlashNote", "外部笔记.md", b"hello external");
        });
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path().join("db"), tmp.path().join("notes"))?;
        let report = sync(
            store.clone(),
            dav.config("A"),
            "p".into(),
            HashSet::new(),
            false,
            Arc::default(),
            None,
            false,
            None,
        )?;
        assert_eq!(report.items.len(), 1, "{report:?}");
        assert_eq!(report.items[0].kind, Kind::Download);
        let notes = store.notes()?;
        assert_eq!(notes.len(), 1);
        assert_eq!(store.load(&notes[0].path)?.text, "hello external");
        Ok(())
    }

    #[test]
    fn managed_files_only_and_recoverable_downloads() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path().join("db"), folder.path().join("notes")).unwrap();
        let doc = store
            .create_named("![图](assets/a.png)", "md", "", "initial")
            .unwrap();
        fs::write(store.root().join("external.txt"), "private").unwrap();
        let cancel = AtomicBool::new(false);
        let (notes, errors) =
            collect_notes(&store, &Config::default(), &HashSet::new(), &cancel).unwrap();
        assert!(errors.is_empty());
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].attachments, [PathBuf::from("assets/a.png")]);
        let dirty = HashSet::from([doc.path.clone()]);
        assert!(
            collect_notes(&store, &Config::default(), &dirty, &cancel)
                .unwrap()
                .0[0]
                .dirty
        );
        let id = doc.id.unwrap();
        let base = store.data_dir().join("webdav");
        let receipts = base.join("receipts");
        replay(&store, &receipts).unwrap();
        let old = base.join("saved.bak");
        fs::rename(&doc.path, &old).unwrap();
        fs::write(&doc.path, "新内容").unwrap();
        let mut item = Item {
            id: id.clone(),
            path: notes[0].path.clone(),
            kind: Kind::Download,
            backup_path: Some(old),
            detail: String::new(),
            attachments: vec![],
            conflict_path: None,
        };
        apply(&store, &receipts, &item).unwrap();
        assert_eq!(store.history(&doc.path).unwrap().len(), 1);
        let discarded = base.join("deleted.bak");
        fs::rename(&doc.path, &discarded).unwrap();
        item.kind = Kind::DeleteLocal;
        item.backup_path = Some(discarded);
        apply(&store, &receipts, &item).unwrap();
        assert!(store.notes().unwrap().is_empty());
        assert!(
            collect_notes(&store, &Config::default(), &HashSet::new(), &cancel)
                .unwrap()
                .0[0]
                .deleted
        );
        let restored = store.restore(&id).unwrap();
        assert_eq!(fs::read_to_string(restored.path).unwrap(), "新内容");
    }

    #[test]
    fn sync_journal_retries_and_rejects_paths_outside_its_library() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("state"), dir.path().join("notes")).unwrap();
        let receipts = store.data_dir().join("webdav").join("receipts");
        replay(&store, &receipts).unwrap();
        let mut receipt = Receipt {
            id: uuid::Uuid::new_v4().to_string(),
            root: store.root().to_owned(),
            path: "downloaded.md".into(),
            backup: None,
            removed: false,
        };
        let note = store.root().join(&receipt.path);
        fs::create_dir_all(store.root()).unwrap();
        fs::write(&note, b"imported").unwrap();
        let pending = receipts.join("pending.json");
        fs::write(&pending, serde_json::to_vec(&receipt).unwrap()).unwrap();
        replay(&store, &receipts).unwrap();
        assert!(!pending.exists());
        assert_eq!(store.notes().unwrap()[0].id, receipt.id);
        receipt.path = "../other.md".into();
        assert!(record(&store, &receipt).is_err());
        receipt.path = "downloaded.md".into();
        receipt.backup = Some(note);
        assert!(record(&store, &receipt).is_err());
        receipt.backup = None;
        receipt.root = dir.path().join("foreign");
        assert!(record(&store, &receipt).is_err());
        assert_eq!(store.notes().unwrap().len(), 1);
    }
    #[test]
    fn one_unregistered_download_does_not_block_other_uploads() -> Result<()> {
        let dav = dav_fixture::Dav::start();
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path().join("db"), dir.path().join("notes"))?;
        let doc = store.create_named("ok", "txt", "", "ready")?;
        let receipts = store.data_dir().join("webdav").join("receipts");
        fs::create_dir_all(&receipts)?;
        let orphan = Receipt {
            id: uuid::Uuid::new_v4().to_string(),
            root: store.root().to_owned(),
            path: "missing.md".into(),
            backup: None,
            removed: false,
        };
        let marker = receipts.join("waiting.json");
        fs::write(&marker, serde_json::to_vec(&orphan)?)?;
        let result = sync(
            store,
            dav.config("A"),
            "p".into(),
            HashSet::new(),
            false,
            Arc::default(),
            None,
            false,
            None,
        )?;
        assert!(marker.exists());
        assert_eq!(result.pending, 1);
        assert!(
            result
                .items
                .iter()
                .any(|item| item.kind == Kind::Error && item.id == orphan.id)
        );
        assert!(
            result
                .items
                .iter()
                .any(|item| item.kind == Kind::Upload && Some(&item.id) == doc.id.as_ref())
        );
        Ok(())
    }

    #[test]
    fn portable_move_rebinds_pending_sync_and_receipts_without_old_disk() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let before = tmp.path().join("first");
        let after = tmp.path().join("second");
        let old = before.join("Notes");
        let dav = dav_fixture::Dav::start();
        let cfg = dav.config("usb");
        let run = |store: &Store, preview: bool| {
            sync(
                store.clone(),
                cfg.clone(),
                "p".into(),
                HashSet::new(),
                preview,
                Arc::default(),
                None,
                false,
                None,
            )
        };
        let initial = Store::open(before.join("Data"), &old)?;
        // Settings persists the store's expanded Windows path. The process
        // TEMP spelling itself may contain a DOS 8.3 alias.
        let old = initial.root().to_owned();
        let doc = initial.create_named("baseline", "txt", "", "one")?;
        assert_eq!(run(&initial, false)?.items[0].kind, Kind::Upload);
        initial.save(&doc, "offline update")?;
        dav.check(|s| s.offline = true);
        assert!(run(&initial, false).is_err());
        assert_eq!(
            portable_spelling(initial.root()),
            initial.root().canonicalize()?
        );
        let first = flash_sync::state_name(&cfg, &initial.root().canonicalize()?)?;
        let state = initial.data_dir().join("webdav");
        let history = state.join(first).join("history");
        fs::create_dir_all(&history)?;
        let backup = history.join("previous.bak");
        fs::write(&backup, b"previous")?;
        let receipt = Receipt {
            id: doc.id.unwrap(),
            root: initial.root().to_owned(),
            path: doc.path.strip_prefix(initial.root())?.to_owned(),
            backup: Some(backup.canonicalize()?),
            removed: false,
        };
        fs::write(
            state.join("receipts").join("queued.json"),
            serde_json::to_vec(&receipt)?,
        )
        .context("write test receipt")?;
        drop(initial);
        // Both the source and destination are children of this test's tempdir.
        fs::rename(&before, &after).context("move test installation")?;
        let moved = Store::open_relocated(after.join("Data"), after.join("Notes"), Some(&old))?;
        assert_eq!(
            portable_spelling(moved.root()),
            moved.root().canonicalize()?
        );
        rebase_portable(&moved, &old, &cfg)?;
        rebase_portable(&moved, &old, &cfg)?;
        assert!(!before.exists());
        let next = flash_sync::state_name(&cfg, &moved.root().canonicalize()?)?;
        let state = moved.data_dir().join("webdav");
        let ledger: Value = serde_json::from_slice(
            &fs::read(state.join(next).join("ledger.json")).context("read moved ledger")?,
        )?;
        assert!(ledger["pending"].get(&receipt.id).is_some());
        let queued: Receipt = serde_json::from_slice(
            &fs::read(state.join("receipts").join("queued.json")).context("read moved receipt")?,
        )?;
        assert_eq!(queued.root, moved.root());
        let updated = queued.backup.unwrap();
        assert!(updated.starts_with(&state));
        assert_eq!(fs::read(updated).context("read moved backup")?, b"previous");
        dav.check(|s| s.offline = false);
        assert_eq!(run(&moved, true)?.items[0].kind, Kind::Upload);
        assert_eq!(run(&moved, false)?.items[0].kind, Kind::Upload);
        assert!(run(&moved, false)?.items.is_empty());
        assert!(!before.exists());
        Ok(())
    }
}
