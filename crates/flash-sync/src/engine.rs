use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use anyhow::{Context, Result, bail, ensure};
use uuid::Uuid;

use crate::{
    Config, Item, Kind, Note, Phase, Progress, Report, Request, Resolution,
    dav::{Dav, INDEX_REL, RemoteTree, read_bounded},
    files,
    model::{
        BaseState, Blob, Entry, INDEX_LIMIT, INDEX_SCHEMA, IndexEntry, Ledger, RemoteIndex,
        RemoteMeta, Seen, blocked, digest, is_asset_image_path, now, relative, valid_id,
    },
};

const MAX_CONCURRENCY: usize = 3;
const CAP_REFRESH_SECS: u64 = 86_400;
const INDEX_COMMIT_RETRIES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Stay,
    Push,
    Pull,
    Conflict,
    Fork,
}

#[derive(Clone, Debug)]
struct RemoteView {
    id: String,
    path: String,
    revision: Uuid,
    device: String,
    modified: u64,
    deleted: bool,
    indexed_entry: Option<Entry>,
    body_meta: Option<RemoteMeta>,
    asset_meta: BTreeMap<String, RemoteMeta>,
    /// True when the remote file changed outside FlashNote's `.flashnote/index.json`
    /// (e.g., edited directly in Jianguoyun / Nextcloud / mobile app).
    external_changed: bool,
    /// True when this remote file was created outside FlashNote and has no index entry yet.
    external_new: bool,
}

impl RemoteView {
    fn logical_entry(&self) -> Entry {
        if let Some(e) = &self.indexed_entry {
            e.clone()
        } else {
            Entry {
                path: self.path.clone(),
                body: (!self.deleted).then(|| Blob {
                    sha: String::new(),
                    bytes: self.body_meta.as_ref().and_then(|m| m.size).unwrap_or(0),
                }),
                assets: BTreeMap::new(),
            }
        }
    }

    fn matches_base(&self, base: &BaseState) -> bool {
        if self.external_changed || self.external_new {
            return false;
        }
        if self.deleted != base.entry.deleted() {
            return false;
        }
        if self.deleted && base.entry.deleted() {
            return true;
        }
        if let Some(ie) = &self.indexed_entry {
            if ie == &base.entry {
                if let (Some(rm), Some(bm)) = (&self.body_meta, &base.remote_meta) {
                    if rm.etag.is_some() || bm.etag.is_some() || rm.last_modified.is_some() || bm.last_modified.is_some() {
                        return rm.unchanged_since(bm);
                    }
                }
                return true;
            }
        }
        false
    }
}

fn decide_action(
    local: Option<&Entry>,
    base: Option<&BaseState>,
    remote: Option<&RemoteView>,
) -> Result<Action> {
    use Action::*;
    match (local, remote) {
        (None, None) => Ok(Stay),
        (None, Some(r)) => Ok(if r.deleted { Stay } else { Pull }),
        (Some(l), None) => {
            if l.deleted() {
                return Ok(Stay);
            }
            if base.is_some() {
                // Base existed previously, remote file & index entry vanished.
                // Surface an error instead of silently resurrecting or deleting.
                bail!("远端文件缺失，已停止自动写入此笔记，请检查 WebDAV 目录");
            }
            Ok(Push)
        }
        (Some(l), Some(r)) => {
            if l.deleted() && r.deleted {
                return Ok(Stay);
            }
            let local_unchanged = base.is_some_and(|b| b.entry == *l);
            let remote_unchanged = base.is_some_and(|b| r.matches_base(b));
            if !r.external_changed && !r.external_new && Some(l) == r.indexed_entry.as_ref() {
                return Ok(Stay);
            }
            if local_unchanged && remote_unchanged {
                return Ok(Stay);
            }
            if remote_unchanged && !local_unchanged {
                if l.deleted() && base.is_some_and(|b| b.entry.deleted()) {
                    return Ok(Stay);
                }
                return Ok(Push);
            }
            if local_unchanged && !remote_unchanged {
                return Ok(Pull);
            }
            Ok(Conflict)
        }
    }
}

fn emit(req: &Request, phase: Phase, done: usize, total: usize, current: impl Into<String>) {
    if let Some(cb) = &req.on_progress {
        cb(Progress {
            phase,
            done,
            total,
            current: current.into(),
        });
    }
}

fn content_type_for(rel: &str) -> &'static str {
    let ext = Path::new(rel)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" | "log" | "csv" | "tsv" => "text/plain; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "xml" | "html" | "htm" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn suffixed(path: &str, seed: &str) -> Result<String> {
    let p = Path::new(path);
    let suffix = digest(seed);
    let stem: String = p
        .file_stem()
        .context("文件名无效")?
        .to_string_lossy()
        .chars()
        .take(95)
        .collect();
    let ext = p
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    relative(&p.with_file_name(format!("{stem}-{}{ext}", &suffix[..8])))
}

fn logical_path(note: &Note) -> String {
    note.path
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase()
}

fn available_local(
    root: &Path,
    owners: &BTreeMap<String, String>,
    path: &str,
    id: &str,
    old: Option<&Entry>,
) -> Result<String> {
    let mut candidate = path.to_string();
    for n in 0..1024 {
        let key = candidate.to_lowercase();
        let same = old.is_some_and(|l| {
            !l.deleted()
                && (l.path == candidate || (cfg!(windows) && l.path.to_lowercase() == key))
        });
        let target = files::safe_path(root, &candidate, false)?;
        if !owners.get(&key).is_some_and(|v| v != id) && (same || !target.try_exists()?) {
            return Ok(candidate);
        }
        candidate = suffixed(path, &format!("{id}/{n}"))?;
    }
    bail!("同名文件过多，无法为下载的笔记命名")
}

fn available_remote(
    remote_files: &BTreeSet<String>,
    desired: &str,
    id: &str,
    old_remote_path: Option<&str>,
) -> Result<String> {
    let mut candidate = desired.to_string();
    for n in 0..1024 {
        let key = candidate.to_lowercase();
        let same = old_remote_path.is_some_and(|o| o.to_lowercase() == key);
        if same || !remote_files.contains(&key) {
            return Ok(candidate);
        }
        candidate = suffixed(desired, &format!("{id}/r/{n}"))?;
    }
    bail!("远端同名文件过多，无法上传笔记")
}

fn external_id_for_path(rel: &str) -> String {
    let lower = rel.to_lowercase();
    format!("ext-{}", &digest(lower)[..24])
}

fn load_remote_index(
    dav: &Dav,
    tree: &RemoteTree,
    ledger: &Ledger,
) -> Result<(RemoteIndex, Option<RemoteMeta>)> {
    let Some(ref idx_meta) = tree.index_meta else {
        return Ok((RemoteIndex::default(), None));
    };
    if let (Some(cached_meta), Some(cached_idx)) = (&ledger.index_meta, &ledger.cached_index)
        && idx_meta.etag.is_some()
        && idx_meta.unchanged_since(cached_meta)
    {
        return Ok((cached_idx.clone(), Some(idx_meta.clone())));
    }
    let Some((raw, meta)) = dav.get_bytes(INDEX_REL, INDEX_LIMIT)? else {
        return Ok((RemoteIndex::default(), None));
    };
    let parsed: RemoteIndex =
        serde_json::from_slice(&raw).context("远端索引格式错误，已暂停同步")?;
    ensure!(parsed.schema == INDEX_SCHEMA, "远端索引版本不受支持");
    Ok((parsed, Some(meta)))
}

fn build_remote_views(
    cfg: &Config,
    tree: &RemoteTree,
    index: &RemoteIndex,
    report: &mut Report,
) -> BTreeMap<String, RemoteView> {
    // Map lowercase relative path -> actual relative path & metadata on server.
    let actual_files: BTreeMap<String, (&str, &RemoteMeta)> = tree
        .files
        .iter()
        .map(|(p, m)| (p.to_lowercase(), (p.as_str(), m)))
        .collect();
    let mut claimed_paths = BTreeSet::new();
    let mut views = BTreeMap::new();

    for (id, ie) in &index.entries {
        if let Err(e) = ie.verify(id, cfg) {
            report.items.push(Item::from_note(
                &Note {
                    id: id.clone(),
                    path: PathBuf::from(&ie.entry.path),
                    ..Default::default()
                },
                Kind::Error,
                format!("远端索引项无效 · {e:#}"),
            ));
            continue;
        }
        let path_key = ie.entry.path.to_lowercase();
        let live = actual_files.get(&path_key).copied();
        for asset_path in ie.entry.assets.keys() {
            claimed_paths.insert(asset_path.to_lowercase());
        }

        if ie.entry.deleted() {
            if let Some((actual_path, meta)) = live {
                // Third-party client recreated a file at a previously deleted path.
                claimed_paths.insert(path_key);
                views.insert(
                    id.clone(),
                    RemoteView {
                        id: id.clone(),
                        path: actual_path.to_owned(),
                        revision: Uuid::new_v5(&ie.revision, meta.etag.as_deref().unwrap_or("").as_bytes()),
                        device: "WebDAV".into(),
                        modified: now(),
                        deleted: false,
                        indexed_entry: None,
                        body_meta: Some(meta.clone()),
                        asset_meta: BTreeMap::new(),
                        external_changed: true,
                        external_new: false,
                    },
                );
            } else {
                views.insert(
                    id.clone(),
                    RemoteView {
                        id: id.clone(),
                        path: ie.entry.path.clone(),
                        revision: ie.revision,
                        device: ie.device.clone(),
                        modified: ie.modified,
                        deleted: true,
                        indexed_entry: Some(ie.entry.clone()),
                        body_meta: None,
                        asset_meta: BTreeMap::new(),
                        external_changed: false,
                        external_new: false,
                    },
                );
            }
            continue;
        }

    if let Some((actual_path, meta)) = live {
            claimed_paths.insert(path_key);
            let mut ext_changed = false;
            if let Some(expected_meta) = &ie.body_meta {
                let norm_eq = match (&meta.etag, &expected_meta.etag) {
                    (Some(a), Some(b)) => a == b,
                    (None, None) => match (
                        meta.size.or_else(|| ie.entry.body.as_ref().map(|b| b.bytes)),
                        expected_meta.size.or_else(|| ie.entry.body.as_ref().map(|b| b.bytes)),
                        meta.last_modified.as_deref(),
                        expected_meta.last_modified.as_deref(),
                    ) {
                        (Some(sa), Some(sb), Some(ma), Some(mb)) => sa == sb && ma == mb,
                        _ => false,
                    },
                    _ => false,
                };
                if !norm_eq {
                    ext_changed = true;
                }
            } else if let Some(body) = &ie.entry.body
                && meta.size.is_some_and(|s| s != body.bytes)
            {
                ext_changed = true;
            }
            let mut asset_meta = BTreeMap::new();
            for asset_path in ie.entry.assets.keys() {
                let ak = asset_path.to_lowercase();
                if let Some((_, am)) = actual_files.get(&ak) {
                    asset_meta.insert(asset_path.clone(), (*am).clone());
                    if let Some(exp_am) = ie.asset_meta.get(asset_path)
                        && !am.unchanged_since(exp_am)
                    {
                        ext_changed = true;
                    }
                }
            }
            // If index.json had an uncached rename/edit mismatch, compare hashes lazily during pull.
            views.insert(
                id.clone(),
                RemoteView {
                    id: id.clone(),
                    path: actual_path.to_owned(),
                    revision: ie.revision,
                    device: ie.device.clone(),
                    modified: ie.modified,
                    deleted: false,
                    indexed_entry: Some(ie.entry.clone()),
                    body_meta: Some(meta.clone()),
                    asset_meta,
                    external_changed: ext_changed,
                    external_new: false,
                },
            );
        } else {
            // File disappeared from WebDAV directly (deleted externally).
            views.insert(
                id.clone(),
                RemoteView {
                    id: id.clone(),
                    path: ie.entry.path.clone(),
                    revision: ie.revision,
                    device: "WebDAV".into(),
                    modified: ie.modified,
                    deleted: true,
                    indexed_entry: Some(Entry {
                        path: ie.entry.path.clone(),
                        body: None,
                        assets: BTreeMap::new(),
                    }),
                    body_meta: None,
                    asset_meta: BTreeMap::new(),
                    external_changed: true,
                    external_new: false,
                },
            );
        }
    }

    // Discover files created directly on WebDAV by external clients.
    for (rel, meta) in &tree.files {
        let key = rel.to_lowercase();
        if claimed_paths.contains(&key) {
            continue;
        }
        if blocked(rel, cfg) || is_asset_image_path(rel) {
            continue;
        }
        if relative(Path::new(rel)).is_err() {
            continue;
        }
        let id = external_id_for_path(rel);
        if views.contains_key(&id) {
            continue;
        }
        views.insert(
            id.clone(),
            RemoteView {
                id,
                path: rel.clone(),
                revision: Uuid::new_v5(
                    &Uuid::NAMESPACE_OID,
                    format!(
                        "{rel}|{}|{}|{}",
                        meta.etag.as_deref().unwrap_or(""),
                        meta.last_modified.as_deref().unwrap_or(""),
                        meta.size.unwrap_or(0)
                    )
                    .as_bytes(),
                ),
                device: "WebDAV".into(),
                modified: now(),
                deleted: false,
                indexed_entry: None,
                body_meta: Some(meta.clone()),
                asset_meta: BTreeMap::new(),
                external_changed: false,
                external_new: true,
            },
        );
    }

    views
}

fn local_notes(req: &Request, ledger: &Ledger) -> Result<BTreeMap<String, Note>> {
    let mut notes = BTreeMap::new();
    for note in &req.notes {
        valid_id(&note.id)?;
        ensure!(
            notes.insert(note.id.clone(), note.clone()).is_none(),
            "本机笔记 ID 重复，已停止同步"
        );
    }
    for (id, note) in &ledger.pending {
        if note.deleted {
            notes.entry(id.clone()).or_insert_with(|| note.clone());
        }
    }
    Ok(notes)
}

fn commit_remote_index(
    dav: &Dav,
    updates: &BTreeMap<String, IndexEntry>,
    initial_index: &RemoteIndex,
    initial_meta: Option<&RemoteMeta>,
) -> Result<(RemoteIndex, RemoteMeta)> {
    let mut current_index = initial_index.clone();
    let mut current_meta = initial_meta.cloned();
    for attempt in 0..INDEX_COMMIT_RETRIES {
        current_index.schema = INDEX_SCHEMA;
        for (id, entry) in updates {
            current_index.entries.insert(id.clone(), entry.clone());
        }
        let payload = serde_json::to_vec(&current_index)?;
        ensure!(payload.len() as u64 <= INDEX_LIMIT, "远端索引过大");
        let expected_etag = current_meta.as_ref().and_then(|m| m.etag.as_deref());
        let create_only = current_meta.is_none();
        match dav.put_bytes(
            INDEX_REL,
            payload,
            "application/json; charset=utf-8",
            expected_etag,
            create_only,
        ) {
            Ok(meta) => return Ok((current_index, meta)),
            Err(e) if attempt + 1 < INDEX_COMMIT_RETRIES && e.to_string().contains("412") => {
                // Re-read and merge on concurrent index update.
                if let Some((raw, meta)) = dav.get_bytes(INDEX_REL, INDEX_LIMIT)? {
                    current_index = serde_json::from_slice(&raw)?;
                    current_meta = Some(meta);
                } else {
                    current_index = RemoteIndex::default();
                    current_meta = None;
                }
            }
            Err(e) => return Err(e),
        }
    }
    bail!("远端索引更新冲突，请稍后重试")
}

struct TaskOutcome {
    items: Vec<Item>,
    accepted_base: Option<(String, BaseState)>,
    index_updates: Vec<(String, IndexEntry)>,
    pending_update: Option<(String, Note)>,
    conflict_seen: Option<(String, Seen)>,
    unchanged: bool,
    err: Option<(Note, String)>,
}

impl TaskOutcome {
    fn empty() -> Self {
        Self {
            items: Vec::new(),
            accepted_base: None,
            index_updates: Vec::new(),
            pending_update: None,
            conflict_seen: None,
            unchanged: false,
            err: None,
        }
    }
}

fn push_note(
    req: &Request,
    dav: &Dav,
    root: &Path,
    id: &str,
    local: &Entry,
    old_base: Option<&BaseState>,
    remote: Option<&RemoteView>,
    remote_paths: &BTreeSet<String>,
) -> Result<(BaseState, IndexEntry, Kind, String)> {
    let caps = dav.capabilities();
    let old_remote_path = remote
        .filter(|r| !r.deleted)
        .map(|r| r.path.as_str())
        .or_else(|| old_base.filter(|b| !b.entry.deleted()).map(|b| b.entry.path.as_str()));

    if local.deleted() {
        // Delete body from remote server if it still exists.
        if let Some(old_path) = old_remote_path {
            let expected_etag = remote.and_then(|r| r.body_meta.as_ref()?.etag.as_deref());
            dav.delete_file(old_path, expected_etag)?;
        }
        let ie = IndexEntry::new(&req.config, local.clone(), None, BTreeMap::new());
        let base = BaseState {
            revision: ie.revision,
            device: ie.device.clone(),
            modified: ie.modified,
            entry: local.clone(),
            remote_meta: None,
            asset_meta: BTreeMap::new(),
        };
        return Ok((base, ie, Kind::DeleteRemote, "同步删除标记".into()));
    }

    // For non-conditional servers, recheck remote metadata before overwriting.
    if !caps.conditional_writes()
        && let (Some(r), Some(old_p)) = (remote.filter(|r| !r.deleted), old_remote_path)
        && let Some(live_meta) = dav.head_meta(old_p)?
        && let Some(prev_meta) = &r.body_meta
        && !live_meta.unchanged_since(prev_meta)
    {
        bail!("其他设备已更新远端文件，保留本地修改并等待重新比较");
    }

    let mut target_entry = local.clone();
    // Avoid colliding with another unrelated remote file.
    let target_path = available_remote(remote_paths, &local.path, id, old_remote_path)?;
    target_entry.path = target_path.clone();

    let renamed = old_remote_path.is_some_and(|old_p| old_p.to_lowercase() != target_path.to_lowercase());
    let body_unchanged = old_base
        .is_some_and(|b| !b.entry.deleted() && b.entry.body == local.body)
        && remote.is_some_and(|r| !r.deleted && !r.external_changed);

    // Upload only changed or new assets.
    let mut asset_meta = BTreeMap::new();
    for (asset_rel, blob) in &local.assets {
        let already = old_base.is_some_and(|b| b.entry.assets.get(asset_rel) == Some(blob))
            && remote.is_some_and(|r| r.asset_meta.contains_key(asset_rel));
        if already {
            if let Some(m) = remote.and_then(|r| r.asset_meta.get(asset_rel)) {
                asset_meta.insert(asset_rel.clone(), m.clone());
            }
            continue;
        }
        let snapshot = files::upload_copy(&files::safe_path(root, asset_rel, false)?, blob, dav)?;
        let expected_etag = remote
            .and_then(|r| r.asset_meta.get(asset_rel))
            .and_then(|m| m.etag.as_deref());
        // A restored note whose tombstone dropped `asset_meta` may reference
        // an attachment that is still present on the server; avoid sending
        // `If-None-Match: *` when the path already exists remotely.
        let create_only =
            expected_etag.is_none() && !remote_paths.contains(&asset_rel.to_lowercase());
        let meta = dav.put_file(
            asset_rel,
            snapshot,
            content_type_for(asset_rel),
            expected_etag,
            create_only,
        )?;
        let meta = RemoteMeta {
            size: meta.size.or(Some(blob.bytes)),
            ..meta
        };
        asset_meta.insert(asset_rel.clone(), meta);
    }

    let body_meta = if renamed && body_unchanged {
        let old_p = old_remote_path.unwrap();
        if dav.move_file(old_p, &target_path)? {
            dav.head_meta(&target_path)?
                .unwrap_or_else(|| remote.and_then(|r| r.body_meta.clone()).unwrap_or_default())
        } else {
            let body = local.body.as_ref().context("缺少正文")?;
            let snapshot = files::upload_copy(&files::safe_path(root, &local.path, false)?, body, dav)?;
            let meta = dav.put_file(
                &target_path,
                snapshot,
                content_type_for(&target_path),
                None,
                true,
            )?;
            let _ = dav.delete_file(old_p, None);
            meta
        }
    } else {
        let body = local.body.as_ref().context("缺少正文")?;
        let snapshot = files::upload_copy(&files::safe_path(root, &local.path, false)?, body, dav)?;
        let expected_etag = if !renamed {
            remote.and_then(|r| r.body_meta.as_ref()?.etag.as_deref())
        } else {
            None
        };
        let create_only = renamed || remote.is_none() || remote.is_some_and(|r| r.deleted);
        let meta = dav.put_file(
            &target_path,
            snapshot,
            content_type_for(&target_path),
            expected_etag,
            create_only,
        )?;
        if renamed && let Some(old_p) = old_remote_path {
            let _ = dav.delete_file(old_p, None);
        }
        meta
    };
    let body_meta = RemoteMeta {
        size: body_meta.size.or_else(|| target_entry.body.as_ref().map(|b| b.bytes)),
        ..body_meta
    };

    let ie = IndexEntry::new(&req.config, target_entry.clone(), Some(body_meta.clone()), asset_meta.clone());
    let base = BaseState {
        revision: ie.revision,
        device: ie.device.clone(),
        modified: ie.modified,
        entry: target_entry,
        remote_meta: Some(body_meta),
        asset_meta,
    };
    Ok((base, ie, Kind::Upload, "上传本机版本".into()))
}

fn pull_note(
    req: &Request,
    dav: &Dav,
    root: &Path,
    state: &Path,
    owners: &BTreeMap<String, String>,
    remote: &RemoteView,
    local: Option<&Entry>,
    replay: bool,
) -> Result<(Item, Option<BaseState>, bool)> {
    let id = &remote.id;
    let previous = local.and_then(|e| e.body.as_ref().map(|b| (e.path.as_str(), b)));

    if remote.deleted {
        let mut note = Note {
            id: id.clone(),
            path: PathBuf::from(&remote.path),
            deleted: true,
            ..Default::default()
        };
        if let Some((rel, _)) = previous {
            note.path = PathBuf::from(rel);
        }
        let mut item = Item::from_note(&note, Kind::DeleteLocal, "远端已删除，移入本机回收站");
        if previous.is_some() {
            dav.check()?;
            item.backup_path = files::install(state, root, previous, None)?;
        }
        let entry = Entry {
            path: note.path.to_string_lossy().replace('\\', "/"),
            body: None,
            assets: BTreeMap::new(),
        };
        let base = BaseState {
            revision: remote.revision,
            device: remote.device.clone(),
            modified: remote.modified,
            entry,
            remote_meta: None,
            asset_meta: BTreeMap::new(),
        };
        return Ok((item, Some(base), false));
    }

    let expected_entry = remote.indexed_entry.as_ref().filter(|_| !remote.external_changed && !remote.external_new);
    if replay
        && local.is_none()
        && let Some(exp) = expected_entry
        && Entry::read(root, &exp.note(id), &req.config).ok().as_ref() == Some(exp)
    {
        let item = Item::from_note(&exp.note(id), Kind::Download, "恢复已下载笔记的本机登记");
        let base = BaseState {
            revision: remote.revision,
            device: remote.device.clone(),
            modified: remote.modified,
            entry: exp.clone(),
            remote_meta: remote.body_meta.clone(),
            asset_meta: remote.asset_meta.clone(),
        };
        return Ok((item, Some(base), false));
    }

    let dest_path = available_local(root, owners, &remote.path, id, local)?;
    let target = files::safe_path(root, &dest_path, true)?;
    let (staged_body, actual_body, body_meta) = files::stage_plain(
        dav,
        &remote.path,
        &target,
        expected_entry.and_then(|e| e.body.as_ref()),
        req.config.max_bytes,
    )?;

    // If an external WebDAV edit actually has identical bytes to local, skip overwriting local file.
    if (remote.external_changed || remote.external_new)
        && let Some(l) = local
        && !l.deleted()
        && l.body.as_ref() == Some(&actual_body)
        && l.path.to_lowercase() == remote.path.to_lowercase()
    {
        let base = BaseState {
            revision: remote.revision,
            device: remote.device.clone(),
            modified: remote.modified,
            entry: l.clone(),
            remote_meta: Some(body_meta),
            asset_meta: remote.asset_meta.clone(),
        };
        return Ok((
            Item::from_note(&l.note(id), Kind::Ignored, "远端内容与本机一致"),
            Some(base),
            true,
        ));
    }

    let mut installed_assets = BTreeMap::new();
    let mut staged_assets = Vec::new();
    if let Some(ie) = &remote.indexed_entry {
        for (asset_rel, expected_blob) in &ie.assets {
            let asset_target = files::safe_path(root, asset_rel, true)?;
            let prior = if asset_target.try_exists()? {
                let current = files::hash(&asset_target, req.config.max_bytes)?;
                if current == *expected_blob {
                    installed_assets.insert(asset_rel.clone(), current);
                    continue;
                }
                let old = local.and_then(|e| e.assets.get(asset_rel));
                ensure!(old == Some(&current), "附件和本机已有文件重名，已保留原件");
                ensure!(
                    !req.notes.iter().any(|n| n.id != *id
                        && !n.deleted
                        && n.attachments.iter().any(|p| relative(p)
                            .is_ok_and(|key| key.to_lowercase() == asset_rel.to_lowercase()))),
                    "附件由其他笔记共同引用，已保留原件"
                );
                Some((asset_rel.as_str(), old.unwrap()))
            } else {
                None
            };
            let exp_opt = (!remote.external_changed).then_some(expected_blob);
            let (tmp, actual_asset, _) =
                files::stage_plain(dav, asset_rel, &asset_target, exp_opt, req.config.max_bytes)?;
            installed_assets.insert(asset_rel.clone(), actual_asset);
            staged_assets.push((asset_rel.clone(), prior, tmp));
        }
    }

    dav.check()?;
    if let Some((name, expected)) = previous {
        ensure!(
            &files::hash(&files::safe_path(root, name, false)?, expected.bytes)? == expected,
            "下载期间本机正文已修改，稍后重新比较"
        );
    }
    for (asset_rel, prior, tmp) in staged_assets {
        files::install(state, root, prior, Some((&asset_rel, tmp)))?;
    }
    let backup = files::install(state, root, previous, Some((&dest_path, staged_body)))?;

    let mut note = Note {
        id: id.clone(),
        path: PathBuf::from(&dest_path),
        dirty: false,
        deleted: false,
        attachments: installed_assets.keys().map(PathBuf::from).collect(),
    };
    note.attachments.sort();
    let detail = if dest_path != remote.path {
        format!("与 {} 同名，保留两份并同步新名称", remote.path)
    } else if remote.external_changed || remote.external_new {
        "来自 WebDAV（外部更新）".into()
    } else {
        format!("来自 {}", remote.device)
    };
    let mut item = Item::from_note(&note, Kind::Download, detail);
    item.backup_path = backup;

    let entry = Entry {
        path: dest_path,
        body: Some(actual_body),
        assets: installed_assets,
    };
    let base = BaseState {
        revision: remote.revision,
        device: remote.device.clone(),
        modified: remote.modified,
        entry,
        remote_meta: Some(body_meta),
        asset_meta: remote.asset_meta.clone(),
    };
    Ok((item, Some(base), false))
}

fn fetch_conflict(
    dav: &Dav,
    state: &Path,
    preview: bool,
    local: &Entry,
    remote: &RemoteView,
    max_bytes: u64,
) -> Result<(Item, Option<String>)> {
    let why = if local.deleted() {
        "本机已删除，远端已修改"
    } else if remote.deleted {
        "远端已删除，本机已修改"
    } else {
        "两端均已修改，保留双方版本"
    };
    let mut item = Item::from_note(
        &local.note(&remote.id),
        Kind::Conflict,
        format!(
            "{why} · 远端 {} · {} · {}",
            remote.device, remote.path, remote.modified
        ),
    );
    let mut remote_hash = None;
    if !preview && !remote.deleted {
        if let Some(resp) = dav.get_file(&remote.path)? {
            let bytes = read_bounded(resp, max_bytes)?;
            remote_hash = Some(digest(&bytes));
            item.conflict_path = Some(files::conflict_copy_bytes(
                state,
                &remote.id,
                remote.revision,
                &bytes,
            )?);
        }
    }
    Ok((item, remote_hash))
}

fn fork_local_copy(
    req: &Request,
    dav: &Dav,
    root: &Path,
    state: &Path,
    owners: &BTreeMap<String, String>,
    remote_paths: &BTreeSet<String>,
    local: &Entry,
    remote: &RemoteView,
) -> Result<(Vec<Item>, Option<(String, BaseState)>, Option<(String, IndexEntry)>)> {
    if local.deleted() {
        return Ok((Vec::new(), None, None));
    }
    let seed = format!("{}/{}", remote.id, digest(serde_json::to_vec(local)?));
    let fork_id = Uuid::new_v5(&remote.revision, seed.as_bytes()).to_string();
    let mut clone = local.clone();
    if clone.assets.is_empty() {
        clone.path = suffixed(&clone.path, &fork_id)?;
    } else {
        let base_dir = format!("冲突副本-{}", &fork_id[..8]);
        clone.path = format!("{base_dir}/{}", clone.path);
        clone.assets = clone
            .assets
            .into_iter()
            .map(|(p, b)| (format!("{base_dir}/{p}"), b))
            .collect();
    }
    ensure!(
        !clone.excluded(&req.config),
        "副本路径在排除列表中，请先调整同步设置"
    );

    // Upload the forked copy's assets & body to the server.
    let target_remote = available_remote(remote_paths, &clone.path, &fork_id, None)?;
    clone.path = target_remote.clone();
    let mut asset_meta = BTreeMap::new();
    for ((src_rel, blob), dst_rel) in local.assets.iter().zip(clone.assets.keys()) {
        let snapshot = files::upload_copy(&files::safe_path(root, src_rel, false)?, blob, dav)?;
        let meta = dav.put_file(dst_rel, snapshot, content_type_for(dst_rel), None, true)?;
        asset_meta.insert(dst_rel.clone(), meta);
    }
    let body = local.body.as_ref().context("缺少副本正文")?;
    let snapshot = files::upload_copy(&files::safe_path(root, &local.path, false)?, body, dav)?;
    let body_meta = dav.put_file(
        &target_remote,
        snapshot,
        content_type_for(&target_remote),
        None,
        true,
    )?;

    // Materialize the forked copy locally too.
    let mut items = Vec::new();
    if !req.notes.iter().any(|n| n.id == fork_id) {
        let dest_local = available_local(root, owners, &clone.path, &fork_id, None)?;
        for ((src_rel, _), dst_rel) in local.assets.iter().zip(clone.assets.keys()) {
            let src = files::safe_path(root, src_rel, false)?;
            let dst = files::safe_path(root, dst_rel, true)?;
            if !dst.try_exists()? {
                fs::copy(src, dst)?;
            }
        }
        let dst = files::safe_path(root, &dest_local, true)?;
        if !dst.try_exists()? {
            fs::copy(files::safe_path(root, &local.path, false)?, dst)?;
        }
        clone.path = dest_local.clone();
        items.push(Item::from_note(
            &clone.note(&fork_id),
            Kind::Download,
            "冲突副本已保留",
        ));
    }

    let ie = IndexEntry::new(&req.config, clone.clone(), Some(body_meta.clone()), asset_meta.clone());
    let base = BaseState {
        revision: ie.revision,
        device: ie.device.clone(),
        modified: ie.modified,
        entry: clone,
        remote_meta: Some(body_meta),
        asset_meta,
    };
    let _ = state;
    Ok((items, Some((fork_id.clone(), base)), Some((fork_id, ie))))
}

pub(crate) fn run(req: &Request, password: &str, preview: bool) -> Result<Report> {
    let root = req
        .root
        .canonicalize()
        .context("本机笔记目录不可用，已暂停同步")?;
    ensure!(root.is_dir(), "本机笔记目录不可用");
    let state = req.state_dir.join(crate::state_name(&req.config, &root)?);
    fs::create_dir_all(&state).context("无法创建同步状态目录")?;
    let state = state.canonicalize()?;
    ensure!(!state.starts_with(&root), "同步状态目录必须位于笔记目录外");
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("sync.lock"))?;
    lock.try_lock().context("当前目录已有同步任务")?;

    let mut ledger = files::read_ledger(&state)?;
    let notes = local_notes(req, &ledger)?;
    let owners: BTreeMap<String, String> = notes
        .values()
        .filter(|n| !n.deleted)
        .map(|n| (logical_path(n), n.id.clone()))
        .collect();

    let cached_caps = ledger.capabilities.clone().filter(|c| {
        !preview && now().saturating_sub(c.probed_at) < CAP_REFRESH_SECS && c.probed_at > 0
    });
    let dav = Dav::new(&req.config, password, req.cancel.clone(), cached_caps.clone())?;
    dav.check()?;

    let mut report = Report::default();
    let mut current = BTreeMap::new();
    let mut skipped = BTreeSet::new();
    ledger.pending.clear();
    for (id, note) in &notes {
        dav.check()?;
        if note.dirty || blocked(&logical_path(note), &req.config) {
            skipped.insert(id.clone());
            report.items.push(Item::from_note(
                note,
                Kind::Ignored,
                if note.dirty {
                    "待本机保存后再同步"
                } else {
                    "已排除"
                },
            ));
            continue;
        }
        match Entry::read(&root, note, &req.config) {
            Ok(entry) => {
                if ledger.bases.get(id).map(|b| &b.entry) != Some(&entry) {
                    ledger.pending.insert(id.clone(), note.clone());
                }
                current.insert(id.clone(), entry);
            }
            Err(e) => {
                skipped.insert(id.clone());
                ledger.pending.insert(id.clone(), note.clone());
                report
                    .items
                    .push(Item::from_note(note, Kind::Error, format!("{e:#}")));
            }
        }
    }
    if !preview {
        files::save_ledger(&state, &ledger)?;
    }

    emit(req, Phase::Connecting, 0, 0, "连接 WebDAV");
    let caps = if let Some(c) = cached_caps {
        dav.prepare()?;
        c
    } else {
        let probed = dav.probe()?;
        ledger.capabilities = Some(probed.clone());
        probed
    };
    report.capabilities = Some(caps);

    emit(req, Phase::Scanning, 0, 0, "扫描远端目录");
    let tree = dav.list_tree()?;
    report.has_legacy_v1 = tree.has_legacy_v1;
    let (remote_index, remote_index_meta) = load_remote_index(&dav, &tree, &ledger)?;
    let remote_views = build_remote_views(&req.config, &tree, &remote_index, &mut report);
    let remote_paths: BTreeSet<String> = tree.files.keys().map(|p| p.to_lowercase()).collect();

    let keys: BTreeSet<String> = current
        .keys()
        .chain(remote_views.keys())
        .cloned()
        .collect();
    let mut tasks = Vec::new();
    let mut deletes = 0usize;

    for id in keys {
        if skipped.contains(&id) {
            continue;
        }
        let l = current.get(&id);
        let base = ledger.bases.get(&id);
        let r = remote_views.get(&id);
        let display_entry = l
            .cloned()
            .or_else(|| r.map(RemoteView::logical_entry))
            .context("内部缺少待同步笔记")?;
        if display_entry.excluded(&req.config)
            || r.is_some_and(|rv| blocked(&rv.path, &req.config))
        {
            ledger.pending.remove(&id);
            report.items.push(Item::from_note(
                &display_entry.note(&id),
                Kind::Ignored,
                "已排除",
            ));
            continue;
        }

        let mut action = match decide_action(l, base, r) {
            Ok(a) => a,
            Err(e) => {
                report.items.push(Item::from_note(
                    &display_entry.note(&id),
                    Kind::Error,
                    e.to_string(),
                ));
                continue;
            }
        };

        if action == Action::Conflict
            && !preview
            && let Some(choice) = req.resolutions.get(&id)
            && let Some(seen) = ledger.conflicts.get(&id)
            && Some(seen.revision) == r.map(|rv| rv.revision)
            && (*choice != Resolution::Remote || Some(&seen.local) == l)
        {
            action = match choice {
                Resolution::Local => Action::Push,
                Resolution::Remote => Action::Pull,
                Resolution::Both => Action::Fork,
            };
        }

        let deleting = (action == Action::Push && l.is_some_and(Entry::deleted))
            || (matches!(action, Action::Pull | Action::Fork) && r.is_some_and(|rv| rv.deleted));
        if deleting {
            deletes += 1;
        }
        let note_item = display_entry.note(&id);
        tasks.push((id, action, deleting, note_item));
    }

    let bulk = !req.confirm_deletes
        && (deletes >= 5
            || (deletes > 1
                && deletes
                    >= ledger
                        .bases
                        .values()
                        .filter(|b| !b.entry.deleted())
                        .count()));

    let mut active_tasks = Vec::new();
    for (id, action, deleting, note) in tasks {
        if deleting && bulk {
            report.deletes_pending += 1;
            report.items.push(Item::from_note(
                &note,
                Kind::Ignored,
                "批量删除已暂停，需确认后继续",
            ));
            continue;
        }
        if action == Action::Stay {
            if let Some(r) = remote_views.get(&id) {
                let entry = current.get(&id).cloned().unwrap_or_else(|| r.logical_entry());
                ledger.accept(
                    &id,
                    BaseState {
                        revision: r.revision,
                        device: r.device.clone(),
                        modified: r.modified,
                        entry,
                        remote_meta: r.body_meta.clone(),
                        asset_meta: r.asset_meta.clone(),
                    },
                );
            } else {
                ledger.pending.remove(&id);
            }
            report.unchanged += 1;
            continue;
        }
        if preview {
            match action {
                Action::Push => {
                    let entry = current.get(&id).unwrap();
                    let kind = if entry.deleted() {
                        Kind::DeleteRemote
                    } else {
                        Kind::Upload
                    };
                    report.items.push(Item::from_note(
                        &note,
                        kind,
                        if entry.deleted() {
                            "同步删除标记"
                        } else {
                            "上传本机版本"
                        },
                    ));
                }
                Action::Pull | Action::Fork => {
                    let r = remote_views.get(&id).unwrap();
                    let kind = if r.deleted {
                        Kind::DeleteLocal
                    } else {
                        Kind::Download
                    };
                    report.items.push(Item::from_note(
                        &note,
                        kind,
                        if r.deleted {
                            "远端已删除，移入本机回收站"
                        } else {
                            "来自 WebDAV"
                        },
                    ));
                }
                Action::Conflict => {
                    let l = current.get(&id).unwrap();
                    let r = remote_views.get(&id).unwrap();
                    let (item, _) =
                        fetch_conflict(&dav, &state, true, l, r, req.config.max_bytes)?;
                    report.items.push(item);
                }
                Action::Stay => unreachable!(),
            }
            continue;
        }
        active_tasks.push((id, action, note));
    }

    let total = active_tasks.len();
    let done_counter = AtomicUsize::new(0);
    let mut index_updates = BTreeMap::new();

    if !preview && total > 0 {
        emit(req, Phase::Transferring, 0, total, "");
        // Run Fork tasks sequentially so both original and fork bases are recorded cleanly;
        // run independent Push/Pull/Conflict tasks with bounded concurrency (drops to 1 if throttled).
        let (forks, parallel): (Vec<_>, Vec<_>) = active_tasks
            .into_iter()
            .partition(|(_, a, _)| *a == Action::Fork);

        let mut outcomes = Vec::new();
        for task in &forks {
            if dav.check().is_err() {
                break;
            }
            let (id, _, note) = task;
            let current_name = note.path.display().to_string();
            let res: Result<()> = (|| {
                let l = current.get(id).context("缺少待保留的副本")?;
                let r = remote_views.get(id).context("缺少远端笔记")?;
                let (fork_items, fork_base, fork_ie) = fork_local_copy(
                    req,
                    &dav,
                    &root,
                    &state,
                    &owners,
                    &remote_paths,
                    l,
                    r,
                )?;
                report.items.extend(fork_items);
                if let Some((fid, fb)) = fork_base {
                    ledger.accept(&fid, fb);
                }
                if let Some((fid, fie)) = fork_ie {
                    index_updates.insert(fid, fie);
                }
                let replay = ledger.bases.contains_key(id);
                let (item, new_base, _) =
                    pull_note(req, &dav, &root, &state, &owners, r, Some(l), replay)?;
                if let Some(nb) = new_base {
                    ledger.accept(id, nb);
                }
                report.items.push(item);
                Ok(())
            })();
            if let Err(e) = res {
                report
                    .items
                    .push(Item::from_note(note, Kind::Error, format!("{e:#}")));
            }
            let done = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
            emit(req, Phase::Transferring, done, total, current_name);
        }

        let run_one = |(id, action, note): &(String, Action, Note)| -> TaskOutcome {
            let mut out = TaskOutcome::empty();
            if dav.check().is_err() {
                return out;
            }
            let current_name = note.path.display().to_string();
            let res: Result<()> = (|| {
                let local = current.get(id);
                let base = ledger.bases.get(id);
                let remote = remote_views.get(id);
                match action {
                    Action::Push => {
                        let entry = local.context("本机笔记不可用")?;
                        let (new_base, ie, kind, detail) =
                            push_note(req, &dav, &root, id, entry, base, remote, &remote_paths)?;
                        out.items.push(Item::from_note(note, kind, detail));
                        out.accepted_base = Some((id.clone(), new_base));
                        out.index_updates.push((id.clone(), ie));
                    }
                    Action::Pull => {
                        let r = remote.context("缺少远端笔记")?;
                        let replay = ledger.bases.contains_key(id);
                        let (item, new_base, skipped_same) =
                            pull_note(req, &dav, &root, &state, &owners, r, local, replay)?;
                        if skipped_same {
                            out.unchanged = true;
                        } else {
                            out.items.push(item);
                        }
                        if let Some(nb) = new_base {
                            out.accepted_base = Some((id.clone(), nb));
                        }
                    }
                    Action::Conflict => {
                        let l = local.context("冲突笔记不可用")?;
                        let r = remote.context("冲突版本不可用")?;
                        let (item, remote_hash) =
                            fetch_conflict(&dav, &state, false, l, r, req.config.max_bytes)?;
                        out.conflict_seen = Some((
                            id.clone(),
                            Seen {
                                revision: r.revision,
                                local: l.clone(),
                                remote_hash,
                            },
                        ));
                        out.items.push(item);
                    }
                    Action::Stay | Action::Fork => {}
                }
                Ok(())
            })();
            if let Err(e) = res {
                out.err = Some((note.clone(), format!("{e:#}")));
            }
            let done = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
            emit(req, Phase::Transferring, done, total, current_name);
            out
        };

        let workers = if dav.is_throttled() || parallel.len() <= 1 {
            1
        } else {
            MAX_CONCURRENCY.min(parallel.len())
        };
        if workers == 1 {
            for t in &parallel {
                outcomes.push(run_one(t));
            }
        } else {
            let chunk_size = parallel.len().div_ceil(workers);
            std::thread::scope(|s| {
                let handles: Vec<_> = parallel
                    .chunks(chunk_size)
                    .map(|chunk| {
                        s.spawn(|| chunk.iter().map(run_one).collect::<Vec<_>>())
                    })
                    .collect();
                for h in handles {
                    if let Ok(part) = h.join() {
                        outcomes.extend(part);
                    }
                }
            });
        }

        for out in outcomes {
            if let Some((note, detail)) = out.err {
                report.items.push(Item::from_note(&note, Kind::Error, detail));
                continue;
            }
            if out.unchanged {
                report.unchanged += 1;
            }
            report.items.extend(out.items);
            if let Some((id, base)) = out.accepted_base {
                ledger.accept(&id, base);
            }
            for (id, ie) in out.index_updates {
                index_updates.insert(id, ie);
            }
            if let Some((id, note)) = out.pending_update {
                ledger.pending.insert(id, note);
            }
            if let Some((id, seen)) = out.conflict_seen {
                ledger.conflicts.insert(id, seen);
            }
        }

        // Batch-commit `.flashnote/index.json` once for all remote mutations.
        if !index_updates.is_empty() && dav.check().is_ok() {
            emit(req, Phase::Committing, total, total, "更新远端索引");
            match commit_remote_index(&dav, &index_updates, &remote_index, remote_index_meta.as_ref()) {
                Ok((new_idx, new_meta)) => {
                    ledger.cached_index = Some(new_idx);
                    ledger.index_meta = Some(new_meta);
                }
                Err(e) => {
                    report.items.push(Item::from_note(
                        &Note::default(),
                        Kind::Error,
                        format!("远端索引更新失败 · {e:#}"),
                    ));
                }
            }
        } else if let Some(meta) = remote_index_meta {
            ledger.index_meta = Some(meta);
            ledger.cached_index = Some(remote_index);
        }
    }

    report.pending = ledger.pending.len();
    if !preview {
        if let Err(e) = files::save_ledger(&state, &ledger) {
            report.items.push(Item::from_note(
                &Note::default(),
                Kind::Error,
                format!("同步记录写入失败 · {e:#}"),
            ));
        } else if now().saturating_sub(ledger.last_gc) > 86_400 {
            if let Err(e) = files::clean_history(&state, &req.config) {
                report.items.push(Item::from_note(
                    &Note::default(),
                    Kind::Error,
                    format!("历史清理暂停 · {e:#}"),
                ));
            } else {
                ledger.last_gc = now();
                let _ = files::save_ledger(&state, &ledger);
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(path: &str, sha: &str, deleted: bool) -> Entry {
        Entry {
            path: path.into(),
            body: (!deleted).then(|| Blob {
                sha: sha.into(),
                bytes: 5,
            }),
            assets: BTreeMap::new(),
        }
    }

    fn mk_base(entry: Entry) -> BaseState {
        BaseState {
            revision: Uuid::new_v4(),
            device: "A".into(),
            modified: 1,
            entry,
            remote_meta: Some(RemoteMeta {
                etag: Some("\"e1\"".into()),
                last_modified: None,
                size: Some(5),
            }),
            asset_meta: BTreeMap::new(),
        }
    }

    fn mk_remote(entry: Entry, ext_changed: bool, ext_new: bool) -> RemoteView {
        RemoteView {
            id: "1".into(),
            path: entry.path.clone(),
            revision: Uuid::new_v4(),
            device: "B".into(),
            modified: 2,
            deleted: entry.deleted(),
            indexed_entry: (!ext_new).then(|| entry.clone()),
            body_meta: (!entry.deleted()).then(|| RemoteMeta {
                etag: Some(if ext_changed { "\"e2\"" } else { "\"e1\"" }.into()),
                last_modified: None,
                size: Some(5),
            }),
            asset_meta: BTreeMap::new(),
            external_changed: ext_changed,
            external_new: ext_new,
        }
    }

    #[test]
    fn three_way_decision_table() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let e_a = mk_entry("n.md", &a, false);
        let e_b = mk_entry("n.md", &b, false);
        let e_del = mk_entry("n.md", "", true);
        let base_a = mk_base(e_a.clone());

        assert_eq!(decide_action(None, None, None).unwrap(), Action::Stay);
        assert_eq!(
            decide_action(Some(&e_a), None, None).unwrap(),
            Action::Push
        );
        assert_eq!(
            decide_action(None, None, Some(&mk_remote(e_a.clone(), false, false))).unwrap(),
            Action::Pull
        );
        assert_eq!(
            decide_action(
                Some(&e_a),
                Some(&base_a),
                Some(&mk_remote(e_a.clone(), false, false))
            )
            .unwrap(),
            Action::Stay
        );
        assert_eq!(
            decide_action(
                Some(&e_b),
                Some(&base_a),
                Some(&mk_remote(e_a.clone(), false, false))
            )
            .unwrap(),
            Action::Push
        );
        assert_eq!(
            decide_action(
                Some(&e_a),
                Some(&base_a),
                Some(&mk_remote(e_b.clone(), false, false))
            )
            .unwrap(),
            Action::Pull
        );
        assert_eq!(
            decide_action(
                Some(&e_a),
                Some(&base_a),
                Some(&mk_remote(e_a.clone(), true, false))
            )
            .unwrap(),
            Action::Pull
        );
        assert_eq!(
            decide_action(
                Some(&e_b),
                Some(&base_a),
                Some(&mk_remote(e_a.clone(), true, false))
            )
            .unwrap(),
            Action::Conflict
        );
        assert_eq!(
            decide_action(
                Some(&e_del),
                Some(&base_a),
                Some(&mk_remote(e_del.clone(), false, false))
            )
            .unwrap(),
            Action::Stay
        );
        assert_eq!(
            decide_action(
                Some(&e_b),
                Some(&base_a),
                Some(&mk_remote(e_b.clone(), false, false))
            )
            .unwrap(),
            Action::Stay
        );
        assert!(decide_action(Some(&e_a), Some(&base_a), None).is_err());
    }
}
