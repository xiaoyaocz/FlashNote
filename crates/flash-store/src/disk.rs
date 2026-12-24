use crate::{Encoding, Format, codec};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrittenMeta {
    pub len: u64,
    pub modified: Option<(u64, u32)>,
    pub read_only: bool,
}

impl WrittenMeta {
    pub fn from_metadata(m: &fs::Metadata) -> Self {
        let modified = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()));
        Self {
            len: m.len(),
            modified,
            read_only: m.permissions().readonly(),
        }
    }

    pub fn modified_time(&self) -> Option<SystemTime> {
        let (secs, nanos) = self.modified?;
        UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
    }
}

pub fn is_sharing_violation(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| matches!(e.raw_os_error(), Some(32 | 33)))
    })
}

pub fn is_permission_denied(err: &anyhow::Error) -> bool {
    if is_sharing_violation(err) {
        return false;
    }
    err.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|e| {
            e.kind() == std::io::ErrorKind::PermissionDenied
                || matches!(e.raw_os_error(), Some(5 | 1314))
        })
    })
}

pub const EDIT_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub hash: [u8; 32],
    pub bytes: u64,
    pub modified: Option<SystemTime>,
    pub format: Format,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub id: Option<String>,
    pub automatic: bool,
    pub path: PathBuf,
    pub text: String,
    pub format: Format,
    pub stamp: Stamp,
    pub read_only: bool,
}

impl Document {
    /// Cheap metadata check suitable for timer callbacks. Saving always
    /// compares the complete content hash, even when this returns false.
    pub fn may_have_changed(&self) -> bool {
        match fs::metadata(&self.path) {
            Err(_) => true,
            Ok(m) => {
                m.len() != self.stamp.bytes
                    || m.modified().ok() != self.stamp.modified
                    || m.permissions().readonly() != self.read_only
            }
        }
    }

    pub fn is_note(&self) -> bool {
        self.id.is_some()
    }
}

pub(crate) fn path_str(path: &Path) -> Result<&str> {
    path.to_str().context("不支持无法表示为 Unicode 的路径")
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "路径为空");
    let path = std::path::absolute(path)?;
    match dunce::canonicalize(&path) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut full = PathBuf::new();
            for c in path.components() {
                match c {
                    Component::ParentDir => {
                        full.pop();
                    }
                    Component::CurDir => {}
                    _ => full.push(c.as_os_str()),
                }
            }
            // Windows may pass a DOS 8.3 path (especially TEMP). Canonicalize
            // the nearest existing parent so the key stays stable after creation.
            for ancestor in full.ancestors().skip(1) {
                match dunce::canonicalize(ancestor) {
                    Ok(parent) => return Ok(parent.join(full.strip_prefix(ancestor)?)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(full)
        }
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn key(path: &Path) -> Result<String> {
    let name = path_str(path)?;
    if cfg!(windows) {
        Ok(name.replace('/', "\\").to_lowercase())
    } else {
        Ok(name.to_owned())
    }
}

pub(crate) fn valid_name(s: &str) -> bool {
    if s.trim().is_empty()
        || s.ends_with([' ', '.'])
        || s.chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
    {
        return false;
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !(matches!(
        stem.as_str(),
        "NUL" | "CON" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
    ) || (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem[3..].chars().count() == 1
        && "0123456789¹²³".contains(&stem[3..]))
}

/// Prevent traversal, device paths, NTFS alternate streams and link escapes.
/// Check each existing ancestor before creating any subdirectories.
pub(crate) fn child(root: &Path, rel: &Path) -> Result<PathBuf> {
    ensure!(
        !rel.as_os_str().is_empty() && !rel.is_absolute(),
        "需要相对路径"
    );
    let mut dest = root.to_owned();
    for part in rel.components() {
        let Component::Normal(name) = part else {
            bail!("不允许跳出笔记目录")
        };
        ensure!(name.to_str().is_some_and(valid_name), "文件名无效");
        dest.push(name);
        match dest.symlink_metadata() {
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(meta.file_attributes() & 0x400 == 0, "路径中含重解析点");
                }
                ensure!(!meta.file_type().is_symlink(), "路径中含符号链接");
                ensure!(
                    dunce::canonicalize(&dest)?.starts_with(root),
                    "不允许跳出笔记目录"
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(dest)
}

pub(crate) fn metadata_stamp(m: &fs::Metadata, bytes: &[u8], format: Format) -> Stamp {
    Stamp {
        hash: *blake3::hash(bytes).as_bytes(),
        bytes: bytes.len() as u64,
        modified: m.modified().ok(),
        format,
    }
}

pub(crate) fn read(path: &Path) -> Result<(Vec<u8>, fs::Metadata)> {
    let mut file = File::open(path).with_context(|| format!("无法打开 {}", path.display()))?;
    let start = file.metadata()?;
    read_file(&mut file, &start)
}

fn read_file(file: &mut File, start: &fs::Metadata) -> Result<(Vec<u8>, fs::Metadata)> {
    ensure!(start.is_file(), "仅支持普通文件");
    ensure!(start.len() <= EDIT_LIMIT, "文件过大，请使用大文件阅读模式");
    let mut bytes = Vec::with_capacity(start.len() as usize);
    Read::by_ref(file)
        .take(EDIT_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    let end = file.metadata()?;
    ensure!(
        start.len() == end.len()
            && end.len() == bytes.len() as u64
            && start.modified().ok() == end.modified().ok(),
        "读取期间文件发生变化，请重试"
    );
    Ok((bytes, end))
}

/// A file opened once for classification and editing. An editable file can
/// share its verified bytes with the sniffer. Large files stay seekable.
pub struct ReadSource {
    pub(crate) path: PathBuf,
    file: File,
    start: fs::Metadata,
    buffered: Option<(Vec<u8>, fs::Metadata)>,
}

impl ReadSource {
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(!path.as_os_str().is_empty(), "路径为空");
        let path = dunce::canonicalize(path)?;
        let file = File::open(&path).with_context(|| format!("无法打开 {}", path.display()))?;
        let start = file.metadata()?;
        ensure!(start.is_file(), "仅支持普通文件");
        Ok(Self {
            path,
            file,
            start,
            buffered: None,
        })
    }

    pub fn size(&self) -> u64 {
        self.start.len()
    }

    pub fn stream(&mut self) -> Result<&mut File> {
        self.file.rewind()?;
        Ok(&mut self.file)
    }

    pub fn buffer(&mut self) -> Result<&[u8]> {
        if self.buffered.is_none() {
            self.file.rewind()?;
            self.buffered = Some(read_file(&mut self.file, &self.start)?);
        }
        Ok(&self.buffered.as_ref().unwrap().0)
    }

    pub(crate) fn decode(
        mut self,
        id: Option<String>,
        automatic: bool,
        hint: Option<Encoding>,
        explicit: bool,
    ) -> Result<Document> {
        self.buffer()?;
        let (bytes, meta) = self.buffered.unwrap();
        decode(self.path, id, automatic, hint, explicit, bytes, meta)
    }
}

pub(crate) fn load(path: PathBuf, id: Option<String>, hint: Option<Encoding>) -> Result<Document> {
    let (bytes, meta) = read(&path)?;
    decode(path, id, false, hint, true, bytes, meta)
}

fn decode(
    path: PathBuf,
    id: Option<String>,
    automatic: bool,
    hint: Option<Encoding>,
    explicit: bool,
    bytes: Vec<u8>,
    meta: fs::Metadata,
) -> Result<Document> {
    let hint = if explicit {
        hint
    } else {
        codec::bom(&bytes).or(hint)
    };
    let (text, format) = codec::decode(&bytes, hint)?;
    Ok(Document {
        path,
        id,
        automatic,
        text,
        format,
        read_only: meta.permissions().readonly(),
        stamp: metadata_stamp(&meta, &bytes, format),
    })
}

pub(crate) fn matches(path: &Path, hash: &[u8; 32]) -> Result<bool> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if file.metadata()?.len() > EDIT_LIMIT {
        return Ok(false);
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(file.take(EDIT_LIMIT + 1))?;
    Ok(hasher.finalize().as_bytes() == hash)
}

fn stage(path: &Path, data: &[u8]) -> Result<tempfile::NamedTempFile> {
    let dir = path.parent().context("路径缺少父目录")?;
    let mut file = tempfile::Builder::new()
        .prefix(".flashnote-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// A new file must never replace a path that appeared between preview and commit.
pub(crate) fn create(path: &Path, data: &[u8]) -> Result<fs::Metadata> {
    let staged = stage(path, data)?;
    let handle = staged.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(handle.metadata()?)
}

/// Write and flush a sibling first, then perform the final fingerprint check
/// immediately before the native replace. The caller retains the previous bytes
/// in the private history store.
pub(crate) fn replace(path: &Path, data: &[u8], hash: &[u8; 32]) -> Result<fs::Metadata> {
    let mut file = stage(path, data)?;
    #[cfg(test)]
    crate::crash_tests::pause("staged");
    let meta = fs::metadata(path)?;
    ensure!(!meta.permissions().readonly(), "目标文件为只读");
    #[cfg(unix)]
    file.as_file_mut().set_permissions(meta.permissions())?;
    file.flush()?;
    let stage = file.into_temp_path();
    #[cfg(windows)]
    let _write_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)
            .context("文件正被其他程序占用，原件未修改")?
    };
    ensure!(matches(path, hash)?, "磁盘内容已变化，请先比较差异");
    swap(&stage, path, hash)?;
    Ok(fs::metadata(path)?)
}

#[cfg(not(windows))]
fn swap(from: &Path, to: &Path, _hash: &[u8; 32]) -> Result<()> {
    Ok(fs::rename(from, to)?)
}

#[cfg(windows)]
fn swap(from: &Path, to: &Path, hash: &[u8; 32]) -> Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let target = fs::canonicalize(to)?;
    let backup = target.with_file_name(format!(".flashnote-{}.bak", uuid::Uuid::new_v4()));
    let dest = wide(&target);
    let source = wide(&fs::canonicalize(from)?);
    let old = wide(&backup);
    // SAFETY: absolute, NUL-terminated paths live through this synchronous call.
    // The default flags preserve ACLs and do not suppress merge errors.
    if unsafe {
        ReplaceFileW(
            dest.as_ptr(),
            source.as_ptr(),
            old.as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        // ReplaceFileW can return ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 after
        // moving the previous file. Always request a backup and restore it
        // without replacing any path that has appeared in the meantime.
        let err = std::io::Error::last_os_error();
        if backup.try_exists()?
            && (target.try_exists()?
                || unsafe {
                    windows_sys::Win32::Storage::FileSystem::MoveFileW(old.as_ptr(), dest.as_ptr())
                } == 0)
        {
            return Err(err)
                .with_context(|| format!("无法替换原文件，已保留副本 {}", backup.display()));
        }
        return Err(err).context("无法替换原文件，请检查权限与文件占用");
    }
    // A racing rename can replace the directory entry despite the writer
    // guard. Never discard the displaced bytes if they belonged to another app.
    ensure!(
        matches(&backup, hash).unwrap_or(false),
        "替换时检测到外部修改，已保留另一版本 {}",
        backup.display()
    );
    fs::remove_file(&backup)
        .with_context(|| format!("正文已写入，无法清理临时备份 {}", backup.display()))?;
    Ok(())
}

fn read_handle_checked(file: &mut File) -> Result<Vec<u8>> {
    let start = file.metadata()?;
    ensure!(start.is_file(), "仅支持普通文件");
    ensure!(start.len() <= EDIT_LIMIT, "文件过大，请使用大文件阅读模式");
    let mut bytes = Vec::with_capacity(start.len() as usize);
    Read::by_ref(file)
        .take(EDIT_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    let end = file.metadata()?;
    ensure!(
        start.len() == end.len()
            && end.len() == bytes.len() as u64
            && start.modified().ok() == end.modified().ok(),
        "读取期间文件发生变化，请重试"
    );
    Ok(bytes)
}

/// Replace an existing file from an elevated helper. Prefers the normal atomic
/// staged replace; falls back to a TOCTOU-checked in-place write when the
/// target directory disallows staging/renaming (for example, protected system
/// files monitored by OS services or security software).
pub fn elevated_replace(path: &Path, data: &[u8], expected_hash: &[u8; 32]) -> Result<WrittenMeta> {
    ensure!(path.is_absolute(), "需要绝对路径");
    let link_meta = fs::symlink_metadata(path)?;
    ensure!(!link_meta.file_type().is_symlink(), "路径中含符号链接");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(link_meta.file_attributes() & 0x400 == 0, "路径中含重解析点");
    }
    ensure!(link_meta.is_file(), "仅支持普通文件");
    ensure!(!link_meta.permissions().readonly(), "目标文件为只读");

    let replace_err = match replace(path, data, expected_hash) {
        Ok(meta) => return Ok(WrittenMeta::from_metadata(&meta)),
        Err(err) => err,
    };

    let meta = fs::metadata(path)?;
    ensure!(!meta.permissions().readonly(), "目标文件为只读");
    if !matches(path, expected_hash)? {
        bail!("磁盘内容已变化，请先比较差异");
    }
    let mut file = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(open_err) => {
            if is_sharing_violation(&replace_err)
                || matches!(open_err.raw_os_error(), Some(32 | 33))
            {
                return Err(open_err).context("文件正被其他程序占用，原件未修改");
            }
            return Err(replace_err).context(open_err.to_string());
        }
    };
    let current = read_handle_checked(&mut file)?;
    ensure!(
        blake3::hash(&current).as_bytes() == expected_hash,
        "磁盘内容已变化，请先比较差异"
    );
    file.rewind()?;
    file.set_len(0)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(WrittenMeta::from_metadata(&file.metadata()?))
}

/// Create a new file from an elevated helper without clobbering any file that
/// appeared in the meantime.
pub fn elevated_create(path: &Path, data: &[u8]) -> Result<WrittenMeta> {
    ensure!(path.is_absolute(), "需要绝对路径");
    let dir = path.parent().context("路径缺少父目录")?;
    ensure!(dir.try_exists()?, "目标目录不存在");
    ensure!(!path.try_exists()?, "目标文件已存在");

    let create_err = match create(path, data) {
        Ok(meta) => return Ok(WrittenMeta::from_metadata(&meta)),
        Err(err) => err,
    };

    if path.try_exists()? {
        bail!("目标文件已存在");
    }
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(open_err) => {
            if open_err.kind() == std::io::ErrorKind::AlreadyExists {
                bail!("目标文件已存在");
            }
            return Err(create_err).context(open_err.to_string());
        }
    };
    file.write_all(data)?;
    file.sync_all()?;
    Ok(WrittenMeta::from_metadata(&file.metadata()?))
}

#[cfg(test)]
mod elevated_disk_tests {
    use super::*;

    #[test]
    fn error_classification_distinguishes_permissions_and_sharing() {
        let denied = anyhow::Error::new(std::io::Error::from_raw_os_error(5));
        let priv_missing = anyhow::Error::new(std::io::Error::from_raw_os_error(1314));
        let sharing = anyhow::Error::new(std::io::Error::from_raw_os_error(32));
        let lock = anyhow::Error::new(std::io::Error::from_raw_os_error(33));
        let other = anyhow::Error::new(std::io::Error::from_raw_os_error(112));

        assert!(is_permission_denied(&denied));
        assert!(!is_sharing_violation(&denied));
        assert!(is_permission_denied(&priv_missing));
        assert!(!is_permission_denied(&sharing));
        assert!(is_sharing_violation(&sharing));
        assert!(!is_permission_denied(&lock));
        assert!(is_sharing_violation(&lock));
        assert!(!is_permission_denied(&other));
        assert!(!is_sharing_violation(&other));

        let wrapped = denied.context("无法替换原文件");
        assert!(is_permission_denied(&wrapped));
        let wrapped_sharing = sharing.context("无法打开原文件");
        assert!(!is_permission_denied(&wrapped_sharing));
        assert!(is_sharing_violation(&wrapped_sharing));
    }

    #[test]
    fn elevated_replace_checks_hash_and_readonly() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cfg.ini");
        fs::write(&path, b"alpha=1\n")?;
        let old_hash = *blake3::hash(b"alpha=1\n").as_bytes();
        let wrong_hash = *blake3::hash(b"alpha=2\n").as_bytes();

        let err = elevated_replace(&path, b"alpha=9\n", &wrong_hash).unwrap_err();
        assert!(err.to_string().contains("变化"), "{err:#}");
        assert_eq!(fs::read(&path)?, b"alpha=1\n");

        let meta = elevated_replace(&path, b"alpha=3\n", &old_hash)?;
        assert_eq!(meta.len, 8);
        assert!(!meta.read_only);
        assert_eq!(fs::read(&path)?, b"alpha=3\n");

        let mut perms = fs::metadata(&path)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms)?;
        let ro_hash = *blake3::hash(b"alpha=3\n").as_bytes();
        let ro_err = elevated_replace(&path, b"alpha=4\n", &ro_hash).unwrap_err();
        assert!(ro_err.to_string().contains("只读"), "{ro_err:#}");
        let mut perms = fs::metadata(&path)?.permissions();
        // Restore writability on the temp test file so TempDir cleanup succeeds on Windows.
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&path, perms)?;
        Ok(())
    }

    #[test]
    fn elevated_create_refuses_existing_target() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("new.conf");
        let meta = elevated_create(&path, b"hello")?;
        assert_eq!(meta.len, 5);
        assert_eq!(fs::read(&path)?, b"hello");

        let err = elevated_create(&path, b"overwrite").unwrap_err();
        assert!(err.to_string().contains("已存在"), "{err:#}");
        assert_eq!(fs::read(&path)?, b"hello");
        Ok(())
    }
}
