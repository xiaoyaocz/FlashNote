use std::{
    fs::{self, File, Metadata},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::{
    Config,
    dav::Dav,
    model::{Blob, LEDGER_SCHEMA, Ledger, now, relative},
};

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and mount points are also reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

pub fn safe_path(root: &Path, rel: &str, create: bool) -> Result<PathBuf> {
    ensure!(relative(Path::new(rel))? == rel, "无效的相对路径");
    let mut path = root.to_owned();
    let mut parts = rel.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let folder = parts.peek().is_some();
        if create && folder && !path.try_exists()? {
            fs::create_dir(&path)?;
        }
        match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(!linked(&meta), "为避免误写，已跳过链接与重解析点");
                ensure!(
                    (folder && meta.is_dir()) || (!folder && meta.is_file()),
                    "目标不是常规文件"
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

fn transfer(
    mut input: impl Read,
    mut output: impl Write,
    limit: u64,
    dav: Option<&Dav>,
) -> Result<Blob> {
    let mut sum = Sha256::new();
    let mut bytes = 0;
    let mut buf = vec![0; 128 * 1024];
    loop {
        if let Some(dav) = dav {
            dav.check()?;
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        ensure!(bytes <= limit, "文件过大，暂停同步");
        sum.update(&buf[..n]);
        output.write_all(&buf[..n])?;
    }
    Ok(Blob {
        sha: hex::encode(sum.finalize()),
        bytes,
    })
}

fn open(path: &Path) -> Result<File> {
    let file = File::open(path).context("本机文件不可用。缺失的文件不会触发远端删除")?;
    ensure!(file.metadata()?.is_file(), "无效的文件类型");
    Ok(file)
}

pub fn hash(path: &Path, limit: u64) -> Result<Blob> {
    let file = open(path)?;
    ensure!(
        file.metadata()?.len() <= limit,
        "本机已保存，文件过大暂停同步"
    );
    transfer(file, std::io::sink(), limit, None)
}

/// Upload an immutable, verified snapshot. Never stream a still-editable file
/// directly to the remote server.
pub fn upload_copy(path: &Path, blob: &Blob, dav: &Dav) -> Result<File> {
    let mut snapshot = tempfile::tempfile()?;
    ensure!(
        transfer(open(path)?, &mut snapshot, blob.bytes, Some(dav))? == *blob,
        "本机文件在上传过程中发生变化，稍后重试"
    );
    snapshot.rewind()?;
    Ok(snapshot)
}

/// Stream a plain-file WebDAV resource to a temporary file next to `target`.
/// Verifies SHA-256 against `expected` when provided (FlashNote-indexed update),
/// or returns the measured `Blob` when accepting an external WebDAV edit.
pub fn stage_plain(
    dav: &Dav,
    remote_rel: &str,
    target: &Path,
    expected: Option<&Blob>,
    max_bytes: u64,
) -> Result<(NamedTempFile, Blob, crate::model::RemoteMeta)> {
    let resp = dav
        .get_file(remote_rel)?
        .context("远端文件已不存在，稍后重新比较")?;
    let meta = crate::dav::client::meta_from_response(&resp);
    let limit = expected.map(|b| b.bytes).unwrap_or(max_bytes);
    let mut staged = NamedTempFile::new_in(target.parent().context("缺少上级目录")?)?;
    let actual = transfer(resp, &mut staged, limit, Some(dav))?;
    if let Some(exp) = expected {
        ensure!(&actual == exp, "下载内容校验失败，未改动原件");
    }
    staged.as_file().sync_all()?;
    Ok((staged, actual, meta))
}

fn protect(state: &Path, path: &Path, expected: &Blob) -> Result<PathBuf> {
    let base = state.join("history");
    fs::create_dir_all(&base)?;
    let target = base.join(format!("{}-{}.bak", now(), Uuid::new_v4()));
    let mut copy = NamedTempFile::new_in(&base)?;
    ensure!(
        transfer(open(path)?, &mut copy, expected.bytes, None)? == *expected,
        "本机文件已修改，取消覆盖"
    );
    copy.as_file().sync_all()?;
    copy.persist_noclobber(&target)?;
    Ok(target)
}

/// Check the file identity again immediately before committing. On Windows,
/// block other writers during the final check.
fn guard(path: &Path, expected: &Blob) -> Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1 | 4); // FILE_SHARE_READ | FILE_SHARE_DELETE
    }
    let mut handle = options.open(path)?;
    ensure!(
        transfer(&mut handle, std::io::sink(), expected.bytes, None)? == *expected,
        "本机文件已修改，取消覆盖"
    );
    Ok(handle)
}

pub fn install(
    state: &Path,
    root: &Path,
    previous: Option<(&str, &Blob)>,
    target: Option<(&str, NamedTempFile)>,
) -> Result<Option<PathBuf>> {
    let destination = target
        .map(|(rel, tmp)| -> Result<_> { Ok((safe_path(root, rel, false)?, tmp)) })
        .transpose()?;
    if let Some((rel, expected)) = previous {
        let path = safe_path(root, rel, false)?;
        let backup = protect(state, &path, expected)?;
        let hold = guard(&path, expected)?;
        if let Some((dst, tmp)) = destination {
            let same = dst == path
                || (cfg!(windows)
                    && dst.to_string_lossy().to_lowercase()
                        == path.to_string_lossy().to_lowercase());
            if same {
                // MoveFileEx cannot replace an open destination even with FILE_SHARE_DELETE.
                drop(hold);
                tmp.persist(dst).context("替换文件失败，原件与备份已保留")?;
            } else {
                tmp.persist_noclobber(dst).context("目标已存在，未覆盖")?;
                fs::remove_file(path).context("本机原路径不可删除，已保留两份")?;
            }
        } else {
            fs::remove_file(path).context("移入回收站失败")?;
        }
        Ok(Some(backup))
    } else if let Some((dst, tmp)) = destination {
        tmp.persist_noclobber(dst).context("目标已存在，未覆盖")?;
        Ok(None)
    } else {
        bail!("没有可提交的文件");
    }
}

pub fn conflict_copy_bytes(state: &Path, id: &str, rev: Uuid, bytes: &[u8]) -> Result<PathBuf> {
    let folder = state.join("conflicts");
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{}-{rev}.txt", super::model::digest(id)));
    let mut tmp = NamedTempFile::new_in(&folder)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path)?;
    Ok(path)
}

pub fn read_ledger(state: &Path) -> Result<Ledger> {
    let path = state.join("ledger.json");
    if !path.try_exists()? {
        return Ok(Ledger::default());
    }
    let raw = fs::read(&path)?;
    let value: serde_json::Value =
        serde_json::from_slice(&raw).context("本机同步记录损坏，停止同步以保护现有文件")?;
    let schema = value.get("schema").and_then(|v| v.as_u64()).unwrap_or(1);
    if schema < u64::from(LEDGER_SCHEMA) {
        // Legacy v1 ledger detected: keep a safe backup and start clean for v2 plain-file sync.
        let backup = state.join("ledger.v1.bak");
        let _ = fs::write(&backup, &raw);
        return Ok(Ledger::default());
    }
    serde_json::from_value(value).context("本机同步记录损坏，停止同步以保护现有文件")
}

pub fn save_ledger(state: &Path, ledger: &Ledger) -> Result<()> {
    let mut temp = NamedTempFile::new_in(state)?;
    {
        let mut writer = std::io::BufWriter::new(&mut temp);
        serde_json::to_writer(&mut writer, ledger)?;
        writer.flush()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(state.join("ledger.json"))
        .context("本机同步状态保存失败")?;
    Ok(())
}

/// Only touch this package's private history records. Conflicts and live files
/// are outside this sweep. A zero-day policy still retains the current day's backups.
pub fn clean_history(state: &Path, cfg: &Config) -> Result<()> {
    let dir = state.join("history");
    if !dir.try_exists()? {
        return Ok(());
    }
    let mut entries = Vec::new();
    let mut total = 0;
    for item in fs::read_dir(dir)? {
        let item = item?;
        if !item.file_type()?.is_file() {
            continue;
        }
        let name = item.file_name();
        let Some((s, id)) = name
            .to_str()
            .and_then(|v| v.strip_suffix(".bak"))
            .and_then(|v| v.split_once('-'))
        else {
            continue;
        };
        let (Ok(time), Ok(_)) = (s.parse::<u64>(), Uuid::parse_str(id)) else {
            continue;
        };
        let size = item.metadata()?.len();
        total += size;
        entries.push((time, item.path(), size));
    }
    entries.sort_unstable();
    let keep = cfg.retention_days.max(1) as u64 * 86400;
    for (time, path, size) in entries {
        let age = now().saturating_sub(time);
        if age < keep {
            break;
        }
        if total > cfg.history_quota || age > keep * 2 {
            fs::remove_file(path)?;
            total -= size;
        }
    }
    Ok(())
}
