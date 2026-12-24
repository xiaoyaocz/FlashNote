//! Paged, read-only view. No file mappings: a log writer can truncate or rotate the file.
use crate::text::{Options, Pattern};
use anyhow::{Context as _, Result, bail, ensure};
use flash_store::Encoding;
use std::{
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::SystemTime,
};

mod hex;

// GPUI recomputes soft wraps synchronously for the entire editor buffer.
// Bound both shaping work and the number of display-map entries per page.
pub(crate) const PAGE: usize = 32 * 1024;
const SAMPLE: usize = 64 * 1024;
const SLICE: usize = 8192;
const MAX_ROWS: usize = 384;
const BLOCK: usize = 1024 * 1024;
pub const HITS_PER_PAGE: usize = 100;
pub const EDIT_LIMIT: u64 = 128 * 1024 * 1024;
pub const LIGHT_LIMIT: u64 = 4 * 1024 * 1024;

pub struct Probe {
    pub len: u64,
    pub encoding: Encoding,
    pub large: bool,
    pub binary: bool,
    pub image: bool,
}
#[cfg(windows)]
fn free_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut info = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: The struct has the requested ABI size and is writable for this call.
    (unsafe { GlobalMemoryStatusEx(&mut info) } != 0)
        .then_some(info.ullAvailPhys.min(info.ullAvailPageFile))
}
#[cfg(not(windows))]
fn free_memory() -> Option<u64> {
    None
}

fn over_budget(bytes: u64, sample: &[u8], enc: Encoding, available: Option<u64>) -> bool {
    if bytes >= EDIT_LIMIT {
        return true;
    }
    if bytes < LIGHT_LIMIT || sample.is_empty() {
        return false;
    }
    let decoded = enc.codec().decode_without_bom_handling(sample).0.len() as u64;
    let estimated = bytes.saturating_mul(decoded).div_ceil(sample.len() as u64);
    // A regular open needs the input, decoded text and editor's UTF-8 rope.
    // Reserve space for an undo operation and concurrent saves in other tabs.
    estimated >= EDIT_LIMIT || available.is_some_and(|v| bytes + estimated * 4 > v / 3)
}
// Some containers start with readable metadata or consist entirely of ASCII.
// Test their signatures, never the filename: a ".bin" can be ordinary text.
fn is_image_header(bytes: &[u8]) -> bool {
    let Ok(format) = image::guess_format(bytes) else {
        return false;
    };
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::Gif
            | image::ImageFormat::WebP
            | image::ImageFormat::Bmp
            | image::ImageFormat::Ico
    ) {
        return false;
    }
    image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_dimensions()
        .is_ok_and(|(w, h)| w > 0 && h > 0)
}

fn is_bmp_header(bytes: &[u8]) -> bool {
    bytes.len() >= 26
        && bytes.starts_with(b"BM")
        && bytes[6..10] == [0, 0, 0, 0]
        && u32::from_le_bytes(bytes[10..14].try_into().unwrap()) >= 26
        && matches!(
            u32::from_le_bytes(bytes[14..18].try_into().unwrap()),
            12 | 40 | 52 | 56 | 64 | 108 | 124
        )
}

fn is_ico_header(bytes: &[u8]) -> bool {
    bytes.len() >= 6
        && bytes.starts_with(b"\x00\x00\x01\x00")
        && u16::from_le_bytes([bytes[4], bytes[5]]) > 0
}

fn binary_header(bytes: &[u8]) -> bool {
    const MAGIC: &[&[u8]] = &[
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"GIF87a",
        b"GIF89a",
        b"PK\x03\x04",
        b"PK\x05\x06",
        b"PK\x07\x08",
        b"7z\xbc\xaf\x27\x1c",
        b"Rar!\x1a\x07",
        b"\x1f\x8b\x08",
        b"\x28\xb5\x2f\xfd",
        b"\xfd7zXZ\0",
        b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",
        b"\x7fELF",
        b"\xca\xfe\xba\xbe",
        b"SQLite format 3\0",
    ];
    MAGIC.iter().any(|magic| bytes.starts_with(magic))
        || is_bmp_header(bytes)
        || is_ico_header(bytes)
        || matches!(
            bytes.strip_prefix(b"%PDF-"),
            Some([b'0'..=b'9', b'.', b'0'..=b'9', ..])
        )
        || matches!(bytes.strip_prefix(b"ID3"), Some([2..=4, 0, ..]))
        || matches!(
            bytes,
            [
                0xff,
                0xfa | 0xfb | 0xf2 | 0xf3 | 0xe2 | 0xe3,
                0x10..=0xef,
                _,
                ..
            ]
        )
        || bytes.starts_with(b"OggS\0")
        || matches!(bytes.strip_prefix(b"fLaC"), Some([0 | 0x80, ..]))
        || (bytes.starts_with(b"RIFF")
            && matches!(bytes.get(8..12), Some(b"WEBP" | b"WAVE" | b"AVI ")))
}

/// Check decoded characters, so ordinary UTF-16 zero bytes are not a binary
/// signal. Keep common text controls, including terminal escape sequences.
pub fn unreadable(text: &str) -> bool {
    if memchr::memchr(0, text.as_bytes()).is_some() {
        return true;
    }
    let mut suspicious = 0;
    for c in text.chars() {
        if (c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\x0c' | '\x1b'))
            || matches!(c, '\u{fffe}' | '\u{ffff}')
        {
            suspicious += 1;
            if suspicious > text.len() / 50 {
                return true;
            }
        }
    }
    false
}

fn unreadable_sample(bytes: &[u8], enc: Encoding, complete: bool) -> bool {
    let (decoded, errors) = enc.codec().decode_without_bom_handling(bytes);
    // Both boundaries of a bounded sample can split a multibyte character.
    // A whole file, in contrast, must decode losslessly for editing.
    (errors && (complete || decoded.matches('\u{fffd}').nth(4).is_some())) || unreadable(&decoded)
}

fn sample_encoding(bytes: &[u8], clipped: bool) -> Encoding {
    if clipped && std::str::from_utf8(bytes).is_err_and(|e| e.error_len().is_none()) {
        return Encoding::Utf8;
    }
    let enc = Encoding::detect(bytes);
    if clipped && enc == Encoding::Windows1252 {
        // The legacy detector requires a fully decodable buffer. A long
        // CJK line can cut a two- or four-byte character at the sample edge.
        for n in 1..=3 {
            let (prefix, suffix) = bytes.split_at(bytes.len().saturating_sub(n));
            if matches!(
                suffix,
                [0x81..=0xfe]
                    | [0x81..=0xfe, b'0'..=b'9']
                    | [0x81..=0xfe, b'0'..=b'9', 0x81..=0xfe]
            ) {
                let guess = Encoding::detect(prefix);
                if guess == Encoding::Gb18030
                    || n == 1
                        && matches!(guess, Encoding::Gbk | Encoding::Big5 | Encoding::ShiftJis)
                {
                    return guess;
                }
            }
        }
    }
    enc
}

pub fn probe(path: &Path) -> Result<Probe> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "仅支持普通文件");
    probe_reader(&mut file, meta.len())
}

/// Keep the probe's three-sample I/O budget even for binary files. Within
/// that budget a single verified read also supplies the bytes for decoding.
pub fn probe_source(file: &mut flash_store::ReadSource, force_hex: bool) -> Result<Probe> {
    let len = file.size();
    if !force_hex && len <= 3 * SAMPLE as u64 {
        probe_reader(&mut std::io::Cursor::new(file.buffer()?), len)
    } else {
        probe_reader(file.stream()?, len)
    }
}

fn probe_reader(file: &mut (impl Read + Seek), len: u64) -> Result<Probe> {
    let mut buf = vec![0; len.min(SAMPLE as u64) as usize];
    file.read_exact(&mut buf)?;
    if binary_header(&buf) {
        return Ok(Probe {
            len,
            encoding: Encoding::Utf8,
            large: len >= EDIT_LIMIT,
            binary: true,
            image: is_image_header(&buf),
        });
    }
    let sample = if len > SAMPLE as u64 && !buf.contains(&0) {
        // A separator cannot be part of a CJK multibyte character. Avoid
        // classifying GB18030/Big5 samples ending halfway through a character.
        let end = memchr::memrchr2(b'\n', b'\r', &buf)
            .filter(|&i| i > SAMPLE / 2)
            .map_or(buf.len(), |i| i + 1);
        &buf[..end]
    } else {
        &buf[..]
    };
    let enc = sample_encoding(sample, len > buf.len() as u64 && sample.len() == buf.len());
    let mut binary = unreadable_sample(&buf, enc, len == buf.len() as u64);
    let mut large = len >= LIGHT_LIMIT && over_budget(len, sample, enc, free_memory());
    if !binary && len >= SAMPLE as u64 {
        // Inspect at most three windows even for multi-gigabyte files. A text
        // header alone doesn't imply that the following payload is readable.
        let tail = len - SAMPLE as u64;
        let mut prior = None;
        for pos in [0, (len / 2).min(tail), tail] {
            if prior == Some(pos) {
                continue;
            }
            prior = Some(pos);
            let align = if wide(enc) { (pos & 1) as usize } else { 0 };
            if pos > 0 {
                file.seek(SeekFrom::Start(pos))?;
                file.read_exact(&mut buf)?;
                if unreadable_sample(&buf[align..], enc, false) {
                    binary = true;
                    break;
                }
            }
            if large {
                continue;
            }
            let mut has_break = false;
            breaks(&buf[align..], enc, |_| {
                has_break = true;
                false
            });
            if !has_break {
                large = true;
            }
        }
    }
    Ok(Probe {
        len,
        encoding: enc,
        large,
        binary,
        image: false,
    })
}

fn wide(enc: Encoding) -> bool {
    matches!(enc, Encoding::Utf16Le | Encoding::Utf16Be)
}
fn unit(enc: Encoding) -> usize {
    if wide(enc) { 2 } else { 1 }
}
fn boundary(bytes: &[u8], mut p: usize, enc: Encoding) -> usize {
    if p >= bytes.len() {
        return bytes.len();
    }
    if wide(enc) {
        p &= !1;
        if p >= 2
            && p + 1 < bytes.len()
            && (0xdc..=0xdf).contains(&bytes[p + usize::from(enc == Encoding::Utf16Le)])
        {
            p -= 2;
        }
    } else if enc == Encoding::Utf8 {
        while p > 0 && bytes[p] & 0xc0 == 0x80 {
            p -= 1;
        }
    } else if enc != Encoding::Windows1252 {
        let start = bytes[..p]
            .iter()
            .rposition(|b| *b < 0x40 && (enc != Encoding::Gb18030 || !b.is_ascii_digit()))
            .map_or(0, |i| i + 1);
        let mut i = start;
        while i < p {
            let b = bytes[i];
            let n = if b <= 128 || enc == Encoding::ShiftJis && (0xa1..=0xdf).contains(&b) {
                1
            } else if enc == Encoding::Gb18030 && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                4
            } else {
                2
            };
            if i + n > p {
                return i;
            }
            i += n;
        }
    }
    p
}

/// Hold a final CR over until its potential LF is available. Never count the
/// low byte of another UTF-16 code unit as a newline.
fn complete(buf: &[u8], enc: Encoding, eof: bool) -> usize {
    if eof {
        return buf.len();
    }
    let n = buf.len() / unit(enc) * unit(enc);
    if n >= unit(enc) && ascii_at(buf, n - unit(enc), enc, b'\r') {
        n - unit(enc)
    } else {
        n
    }
}
fn ascii_at(buf: &[u8], p: usize, enc: Encoding, byte: u8) -> bool {
    match enc {
        Encoding::Utf16Le => buf.get(p..p + 2) == Some(&[byte, 0]),
        Encoding::Utf16Be => buf.get(p..p + 2) == Some(&[0, byte]),
        _ => buf.get(p) == Some(&byte),
    }
}
fn without_bom(buf: &[u8], pos: u64, enc: Encoding) -> &[u8] {
    if pos == 0 {
        buf.strip_prefix(enc.marker()).unwrap_or(buf)
    } else {
        buf
    }
}

#[cfg(windows)]
fn identity(file: &File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file remains open and info points to a live, writable struct.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    Some((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}
#[cfg(unix)]
fn identity(file: &File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    file.metadata().ok().map(|m| (m.dev(), m.ino()))
}
#[cfg(not(any(unix, windows)))]
fn identity(_: &File) -> Option<(u64, u64)> {
    None
}

#[derive(Clone, Debug)]
pub(crate) struct Stamp {
    pub len: u64,
    modified: Option<SystemTime>,
    id: Option<(u64, u64)>,
    end: Vec<u8>,
}
#[derive(Debug)]
pub(crate) enum Change {
    Stable,
    Appended(Stamp),
    Truncated,
    Replaced,
}
impl Stamp {
    // A writer may truncate and regrow a log beyond its previous size between
    // polls. Verify a small sample immediately preceding the old EOF.
    fn end(file: &mut File, len: u64) -> Result<Vec<u8>> {
        let mut end = vec![0; len.min(128) as usize];
        file.seek(SeekFrom::Start(len - end.len() as u64))?;
        file.read_exact(&mut end)?;
        Ok(end)
    }
    fn read(file: &mut File) -> Result<Self> {
        let meta = file.metadata()?;
        let len = meta.len();
        Ok(Self {
            len,
            id: identity(file),
            modified: meta.modified().ok(),
            end: Self::end(file, len)?,
        })
    }
    pub fn compatible(&self, new: &Self) -> bool {
        self.id == new.id
            && (new.len > self.len
                || new.len == self.len && self.modified == new.modified && self.end == new.end)
    }
    pub fn check(&self, path: &Path) -> Result<Change> {
        let mut file = File::open(path)?;
        let new = Self::read(&mut file)?;
        if self.id != new.id {
            return Ok(Change::Replaced);
        }
        if new.len < self.len {
            return Ok(Change::Truncated);
        }
        if new.len == self.len {
            return Ok(if self.modified == new.modified && self.end == new.end {
                Change::Stable
            } else {
                Change::Replaced
            });
        }
        if Self::end(&mut file, self.len)? != self.end {
            return Ok(Change::Replaced);
        }
        Ok(Change::Appended(new))
    }
}
fn breaks(buf: &[u8], enc: Encoding, mut f: impl FnMut(usize) -> bool) {
    let stride = unit(enc);
    let le = enc == Encoding::Utf16Le;
    let valid = |i: usize| {
        stride == 1
            || if le {
                i.is_multiple_of(2) && buf.get(i + 1) == Some(&0)
            } else {
                i % 2 == 1 && buf[i - 1] == 0
            }
    };
    for i in memchr::memchr2_iter(b'\n', b'\r', buf) {
        if !valid(i) {
            continue;
        }
        if buf[i] == 13 && buf.get(i + stride) == Some(&10) && valid(i + stride) {
            continue;
        }
        if !f(i + if le { 2 } else { 1 }) {
            break;
        }
    }
}

#[derive(Debug, Clone)]
pub struct Page {
    pub hex: bool,
    pub start: u64,
    pub end: u64,
    pub len: u64,
    pub text: String,
    pub(crate) stamp: Stamp,
    pub(crate) wraps: Vec<usize>,
    pub(crate) first_line: Option<u64>,
    wrapped_rows: Vec<u32>,
}

/// Reuse one open file and one length snapshot throughout an adjacent-page
/// search. A log append must not move the search end indefinitely.
pub(crate) struct PageSource {
    file: File,
    stamp: Stamp,
    buf: Vec<u8>,
}
impl PageSource {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let stamp = Stamp::read(&mut file)?;
        Ok(Self {
            file,
            stamp,
            buf: Vec::new(),
        })
    }
    pub fn adjacent(&mut self, enc: Encoding, offset: u64, backwards: bool) -> Result<Page> {
        Page::load(self, enc, offset, backwards, PageAnchor::Adjacent)
    }
    pub fn check(&self, prior: &Page) -> Result<()> {
        ensure!(
            prior.stamp.compatible(&self.stamp),
            "文件已截断、改写或轮转，请重新载入"
        );
        if self.stamp.len > prior.len {
            let mut file = self.file.try_clone()?;
            ensure!(
                Stamp::end(&mut file, prior.len)? == prior.stamp.end,
                "日志已被改写，请重新载入"
            );
        }
        Ok(())
    }
}
#[derive(PartialEq)]
enum PageAnchor {
    Adjacent,
    ExactByte,
    RowStart,
}
impl Page {
    /// Physical file row, one-based. The editor counts artificial rows used
    /// to shape long lines, while the file and its sparse index do not.
    pub fn line_at(&self, display_row: u32) -> Option<u64> {
        let virtual_rows = self.wrapped_rows.partition_point(|&v| v <= display_row);
        Some(self.first_line? + u64::from(display_row) - virtual_rows as u64)
    }

    /// Get exactly the selected source content, omitting layout-only breaks.
    pub fn extract(&self, range: std::ops::Range<usize>) -> Option<String> {
        let value = self.text.get(range.clone())?;
        let mut out = String::with_capacity(value.len());
        let mut start = range.start;
        for &p in &self.wraps {
            if p >= range.end {
                break;
            }
            if p >= start {
                out.push_str(&self.text[start..p]);
                start = p + 1;
            }
        }
        out.push_str(&self.text[start..range.end]);
        Some(out)
    }
    pub fn read(path: &Path, enc: Encoding, offset: u64, backwards: bool) -> Result<Self> {
        Self::load(
            &mut PageSource::open(path)?,
            enc,
            offset,
            backwards,
            PageAnchor::ExactByte,
        )
    }
    /// The progress bar supplies arbitrary bytes, including the middle of a code point.
    /// Keep the actual row header when one fits in the bounded look-behind.
    pub fn seek(path: &Path, enc: Encoding, offset: u64) -> Result<Self> {
        Self::load(
            &mut PageSource::open(path)?,
            enc,
            offset,
            false,
            PageAnchor::RowStart,
        )
    }
    fn load(
        source: &mut PageSource,
        enc: Encoding,
        offset: u64,
        backwards: bool,
        mode: PageAnchor,
    ) -> Result<Self> {
        let aligned = mode == PageAnchor::Adjacent;
        let stamp = source.stamp.clone();
        let len = stamp.len;
        let offset = offset.min(len);
        let anchor = if backwards {
            offset.saturating_sub(PAGE as u64)
        } else {
            offset
        };
        let mut base = anchor.saturating_sub(SLICE as u64);
        if wide(enc) {
            base &= !1;
        }
        source.file.seek(SeekFrom::Start(base))?;
        source
            .buf
            .resize((len - base).min((PAGE + SLICE + 16) as u64) as usize, 0);
        source.file.read_exact(&mut source.buf)?;
        let bytes = source.buf.as_slice();
        let p = if aligned && !backwards {
            (anchor - base) as usize
        } else {
            boundary(bytes, (anchor - base) as usize, enc)
        };
        let mut begin = if mode == PageAnchor::RowStart {
            let mut start = if base == 0 { 0 } else { p };
            breaks(bytes, enc, |end| {
                if end > p {
                    return false;
                }
                start = end;
                true
            });
            start
        } else if backwards && anchor > 0 {
            let mut b = p;
            breaks(&bytes[p..], enc, |j| {
                if j < SLICE {
                    b += j;
                }
                false
            });
            b
        } else {
            p
        };
        let mut end = if backwards {
            if aligned {
                (offset - base) as usize
            } else {
                boundary(bytes, (offset - base) as usize, enc)
            }
        } else {
            let size = PAGE.min(bytes.len() - begin);
            let mut last = 0;
            let mut lines = 0;
            breaks(&bytes[begin..], enc, |i| {
                if i > size {
                    return false;
                }
                last = i;
                lines += 1;
                lines < MAX_ROWS
            });
            if lines >= MAX_ROWS || size < bytes.len() - begin && last > 0 {
                begin + last
            } else {
                begin + boundary(&bytes[begin..], size, enc)
            }
        };
        if end < bytes.len()
            && end >= unit(enc)
            && ascii_at(bytes, end - unit(enc), enc, b'\r')
            && ascii_at(bytes, end, enc, b'\n')
        {
            end += unit(enc);
        }
        end = end.min(bytes.len());
        begin = begin.min(end);
        if backwards {
            // A small file full of short lines could otherwise put ~100,000
            // rows into the editor at once when following the end.
            let mut last = [0usize; MAX_ROWS + 1];
            let mut n = 0;
            breaks(&bytes[begin..end], enc, |i| {
                if begin + i < end {
                    n += 1;
                    last[n % last.len()] = i;
                }
                true
            });
            if n >= MAX_ROWS {
                begin += last[(n + 1 - MAX_ROWS) % last.len()];
            }
        }
        let start = base + begin as u64;
        let raw = enc
            .codec()
            .decode_without_bom_handling(without_bom(&bytes[begin..end], start, enc))
            .0;
        let normalized = flash_store::normalize(&raw);
        let mut text = String::with_capacity(normalized.len());
        let mut wraps = Vec::new();
        let mut wrapped_rows = Vec::new();
        for (row, line) in normalized.split_inclusive('\n').enumerate() {
            let mut rest = line;
            while rest.len() > SLICE + usize::from(rest.ends_with('\n')) {
                let p = rest.floor_char_boundary(SLICE);
                text.push_str(&rest[..p]);
                wraps.push(text.len());
                wrapped_rows.push((row + wraps.len()) as u32);
                text.push('\n');
                rest = &rest[p..];
            }
            text.push_str(rest);
        }
        Ok(Self {
            hex: false,
            start,
            end: base + end as u64,
            len,
            text,
            stamp,
            wraps,
            wrapped_rows,
            first_line: (start == 0).then_some(1),
        })
    }
}

#[derive(Default, Debug)]
pub struct Index {
    hex: bool,
    pub binary: AtomicBool,
    pub stop: AtomicBool,
    pub progress: AtomicU64,
    pub lines: AtomicU64,
    pub done: AtomicBool,
    resume: Mutex<(u64, u64)>,
    points: Mutex<Vec<(u64, u64)>>,
    blocks: Mutex<Vec<(u64, u64)>>,
}
impl Index {
    pub fn spawn(path: PathBuf, enc: Encoding) -> Arc<Self> {
        let index = Arc::new(Self::default());
        index.submit(path, enc);
        index
    }
    fn submit(self: &Arc<Self>, path: PathBuf, enc: Encoding) {
        // One sequential background scanner across all tabs. Opening a folder
        // must not create a thread and a read buffer for every large file.
        type Task = (Arc<Index>, PathBuf, Encoding);
        static QUEUE: OnceLock<mpsc::Sender<Task>> = OnceLock::new();
        let tx = QUEUE.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Task>();
            std::thread::spawn(move || {
                for (worker, path, enc) in rx {
                    if !worker.stop.load(Ordering::Acquire) && worker.scan(&path, enc).is_err() {
                        worker.cancel();
                    }
                }
            });
            tx
        });
        if tx.send((self.clone(), path, enc)).is_err() {
            self.cancel();
        }
    }
    pub fn refresh(self: &Arc<Self>, path: &Path, enc: Encoding, len: u64) {
        if self.hex {
            if !self.stop.load(Ordering::Acquire) {
                self.refresh_hex(len);
            }
            return;
        }
        if !self.stop.load(Ordering::Acquire)
            && self.progress.load(Ordering::Acquire) < len
            && self
                .done
                .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            self.submit(path.to_owned(), enc);
        }
    }
    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
    pub fn invalidate(&self) {
        self.cancel();
        *self.points.lock().unwrap() = Vec::new();
        *self.blocks.lock().unwrap() = Vec::new();
        self.progress.store(0, Ordering::Release);
        self.lines.store(0, Ordering::Release);
        self.done.store(false, Ordering::Release);
    }
    fn scan(&self, path: &Path, enc: Encoding) -> Result<()> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let (mut pos, line) = *self.resume.lock().unwrap();
        let mut line = line.max(1);
        ensure!(pos <= len, "文件已截断");
        file.seek(SeekFrom::Start(pos))?;
        let mut file = file.take(len - pos);
        // A final CR may later become CRLF. Roll just that final position
        // back before scanning an appended suffix.
        let mut stride = 8192u64;
        let mut block_step = BLOCK as u64;
        {
            let mut blocks = self.blocks.lock().unwrap();
            let keep = blocks.partition_point(|&(_, offset)| offset <= pos);
            blocks.truncate(keep);
            if let Some((_, offset)) = blocks.first() {
                block_step = (*offset).max(block_step);
            }
        }
        {
            let mut points = self.points.lock().unwrap();
            let keep = points.partition_point(|&(row, _)| row <= line);
            points.truncate(keep);
            if let Some((row, _)) = points.first() {
                stride = row - 1;
            }
        }
        let mut buf = vec![0; BLOCK + 4];
        let mut carry = 0;
        let mut utf8_bom = false;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let n = file.read(&mut buf[carry..])?;
            if n == 0 {
                *self.resume.lock().unwrap() = (pos, line);
            }
            let mut end = complete(&buf[..carry + n], enc, n == 0);
            // Reuse the bytes already read by the sparse indexer. Binary
            // payloads can start between probe windows in long-line files.
            if pos == 0 {
                utf8_bom = enc == Encoding::Utf8 && buf[..end].starts_with(Encoding::Utf8.marker());
            }
            if !wide(enc) && memchr::memchr(0, &buf[..end]).is_some() {
                self.binary.store(true, Ordering::Release);
                return Ok(());
            }
            if utf8_bom && let Err(err) = std::str::from_utf8(&buf[..end]) {
                if err.error_len().is_some() || n == 0 {
                    self.binary.store(true, Ordering::Release);
                    return Ok(());
                }
                // A valid multi-byte sequence may straddle a block boundary.
                end = err.valid_up_to();
            }
            let mut points = vec![];
            breaks(&buf[..end], enc, |i| {
                line += 1;
                if line % stride == 1 {
                    points.push((line, pos + i as u64));
                }
                true
            });
            if !points.is_empty() {
                let mut index = self.points.lock().unwrap();
                index.extend(points);
                if index.len() > 131_072 {
                    stride *= 2;
                    index.retain(|(row, _)| row % stride == 1);
                }
            }
            self.lines.store(line, Ordering::Relaxed);
            pos += end as u64;
            {
                let mut blocks = self.blocks.lock().unwrap();
                if pos.saturating_sub(blocks.last().map_or(0, |p| p.1)) >= block_step {
                    blocks.push((line, pos));
                    if blocks.len() > 65_536 {
                        block_step *= 2;
                        for i in 0..blocks.len() / 2 {
                            blocks[i] = blocks[i * 2 + 1];
                        }
                        let keep = blocks.len() / 2;
                        blocks.truncate(keep);
                    }
                }
            }
            self.progress.store(pos, Ordering::Release);
            if n == 0 {
                break;
            }
            buf.copy_within(end..carry + n, 0);
            carry = carry + n - end;
            std::thread::yield_now();
        }
        ensure!(pos == len, "索引期间文件已截断");
        self.done.store(true, Ordering::Release);
        Ok(())
    }
    /// Return the row containing an arbitrary byte position with bounded I/O,
    /// even when the file contains no newline for several gigabytes.
    pub fn row_at(&self, path: &Path, enc: Encoding, target: u64) -> Result<Option<u64>> {
        if self.stop.load(Ordering::Acquire) {
            return Ok(None);
        }
        if self.hex {
            let last = self.progress.load(Ordering::Acquire).saturating_sub(1);
            return Ok(Some(target.min(last) / hex::STRIDE + 1));
        }
        let mut best = (1, 0);
        for points in [&self.blocks, &self.points] {
            let points = points.lock().unwrap();
            let n = points.partition_point(|&(_, pos)| pos <= target);
            if n > 0 && points[n - 1].1 > best.1 {
                best = points[n - 1];
            }
        }
        let (mut row, pos) = best;
        if pos == target {
            return Ok(Some(row));
        }
        if target - pos > 2 * BLOCK as u64 && target > self.progress.load(Ordering::Acquire) {
            return Ok(None);
        }
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(pos))?;
        let mut remaining = target - pos;
        let mut buf = vec![0; (BLOCK as u64).min(remaining) as usize + 2];
        let mut carry = 0;
        while remaining > 0 {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let n = remaining.min((buf.len() - carry) as u64) as usize;
            file.read_exact(&mut buf[carry..carry + n])?;
            remaining -= n as u64;
            let end = complete(&buf[..carry + n], enc, remaining == 0);
            breaks(&buf[..end], enc, |_| {
                row += 1;
                true
            });
            buf.copy_within(end..carry + n, 0);
            carry = carry + n - end;
        }
        Ok(Some(row))
    }
    pub fn locate(&self, path: &Path, enc: Encoding, target: u64) -> Result<u64> {
        ensure!(!self.stop.load(Ordering::Acquire), "索引已失效，请重新载入");
        ensure!(
            target > 0 && target <= self.lines.load(Ordering::Relaxed),
            "行号尚未建立或超出文件范围"
        );
        if self.hex {
            return Ok((target - 1) * hex::STRIDE);
        }
        let (mut row, mut pos) = {
            let points = self.points.lock().unwrap();
            let i = points.partition_point(|&(row, _)| row <= target);
            points[..i].last().copied().unwrap_or((1, 0))
        };
        {
            let blocks = self.blocks.lock().unwrap();
            // A block point can be in the middle of a line. Only use those
            // strictly earlier than the destination physical row.
            let n = blocks.partition_point(|&(line, _)| line < target);
            if n > 0 && blocks[n - 1].1 > pos {
                (row, pos) = blocks[n - 1];
            }
        }
        if target <= row {
            return Ok(pos);
        }
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(pos))?;
        let mut buf = vec![0; BLOCK];
        let mut carry = 0;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                bail!("已取消");
            }
            let n = file.read(&mut buf[carry..])?;
            let end = complete(&buf[..carry + n], enc, n == 0);
            let mut found = None;
            breaks(&buf[..end], enc, |i| {
                row += 1;
                if row == target {
                    found = Some(pos + i as u64);
                    false
                } else {
                    true
                }
            });
            if let Some(offset) = found {
                return Ok(offset);
            }
            if n == 0 {
                bail!("文件已改变");
            }
            pos += end as u64;
            buf.copy_within(end..carry + n, 0);
            carry += n;
            carry -= end;
        }
    }
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub line: u64,
    pub offset: u64,
    /// UTF-8 byte length of the first matching span on this physical row.
    pub width: usize,
    pub excerpt: String,
}
pub struct Search {
    pub query: String,
    pub opts: Options,
    pub file: PathBuf,
    pub enc: Encoding,
    pub stop: Arc<AtomicBool>,
    pub export: Option<PathBuf>,
}
#[derive(Clone, Copy)]
struct Checkpoint {
    offset: u64,
    line: u64,
    count: usize,
}
/// The result list stores only sparse file offsets. Reopen the same file
/// snapshot and resume at a checkpoint to display a requested page.
pub struct Matches {
    pub count: usize,
    pub clipped: bool,
    points: Vec<Checkpoint>,
    source: Stamp,
    search: Search,
}
impl Matches {
    pub fn page(&self, page: usize) -> Result<Vec<Hit>> {
        let skip = page.saturating_mul(HITS_PER_PAGE);
        ensure!(skip < self.count, "页码超出匹配范围");
        ensure!(
            matches!(
                self.source.check(&self.search.file)?,
                Change::Stable | Change::Appended(_)
            ),
            "搜索后文件已更改，请重新查找"
        );
        let n = self.points.partition_point(|p| p.count <= skip);
        let checkpoint = self.points[n.checked_sub(1).context("缺少匹配行索引")?];
        let mut hits = Vec::with_capacity(HITS_PER_PAGE);
        let end = (skip + HITS_PER_PAGE).min(self.count);
        self.search
            .collect(Some((checkpoint, &self.source)), skip..end, |mut batch| {
                hits.append(&mut batch)
            })?;
        ensure!(hits.len() == end - skip, "匹配结果已改变，请重新查找");
        Ok(hits)
    }
}

impl Search {
    pub fn indexed(self, emit: impl FnMut(Vec<Hit>)) -> Result<Matches> {
        let (count, clipped, points, source) = self.collect(None, 0..HITS_PER_PAGE, emit)?;
        Ok(Matches {
            count,
            clipped,
            points,
            source,
            search: self,
        })
    }
    #[cfg(test)]
    fn run(self, emit: impl FnMut(Vec<Hit>)) -> Result<(usize, bool)> {
        let found = self.indexed(emit)?;
        Ok((found.count, found.clipped))
    }
    /// Emit a bounded range of hits. An export streams all matching rows to
    /// a temporary file, then commits it only after a complete successful scan.
    fn collect(
        &self,
        resume: Option<(Checkpoint, &Stamp)>,
        wanted: std::ops::Range<usize>,
        mut emit: impl FnMut(Vec<Hit>),
    ) -> Result<(usize, bool, Vec<Checkpoint>, Stamp)> {
        ensure!(!self.opts.pcre, "大文件仅支持逐行 Rust 正则");
        ensure!(
            self.opts.regex || !self.query.contains(['\r', '\n']),
            "大文件请逐行搜索"
        );
        ensure!(
            self.opts.regex || self.query.len() <= 16 * 1024,
            "大文件查找文本上限为 16 KiB"
        );
        let pattern = Pattern::new(&self.query, self.opts)?;
        let re = pattern.std.as_ref().expect("compiled Rust regex");
        let mut output = if let Some(dest) = self.export.as_ref() {
            ensure!(!dest.try_exists()?, "导出文件已存在，请换一个名称");
            Some(BufWriter::new(tempfile::NamedTempFile::new_in(
                dest.parent().unwrap_or(Path::new(".")),
            )?))
        } else {
            None
        };
        let mut file = File::open(&self.file)?;
        let mut initial = Stamp::read(&mut file)?;
        let mut pos = 0;
        let mut line = 1;
        let mut count = 0;
        if let Some((point, source)) = resume {
            ensure!(source.compatible(&initial), "文件已改变，请重新查找");
            initial = source.clone();
            pos = point.offset;
            line = point.line;
            count = point.count;
        }
        file.seek(SeekFrom::Start(pos))?;
        let mut buf = vec![0; BLOCK + SAMPLE];
        let mut stride = HITS_PER_PAGE;
        let mut points = Vec::new();
        let mut batch = Vec::new();
        let mut carry = 0;
        let mut clipped = false;
        let mut matched_long = false;
        let mut line_start = pos;
        let mut stops = Vec::new();
        'blocks: loop {
            if self.stop.load(Ordering::Relaxed) {
                bail!("搜索已取消");
            }
            let want = (initial.len - pos).min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[carry..want])?;
            let end = carry + n;
            if end == 0 {
                break;
            }
            let mut prev = 0;
            stops.clear();
            let eof = pos + end as u64 == initial.len;
            ensure!(n > 0 || eof, "搜索时文件被截断，请重新载入");
            breaks(
                &buf[..complete(&buf[..end], self.enc, eof)],
                self.enc,
                |i| {
                    stops.push(i);
                    true
                },
            );
            if eof && stops.last() != Some(&end) {
                stops.push(end);
            }
            let fragmented = stops.is_empty() && end == buf.len();
            if fragmented {
                stops.push(boundary(&buf, end - 8, self.enc));
            }
            for (j, &i) in stops.iter().enumerate() {
                if j % 4096 == 0 && self.stop.load(Ordering::Relaxed) {
                    bail!("搜索已取消");
                }
                let raw = &buf[prev..i];
                let offset = pos + prev as u64;
                let payload = without_bom(raw, offset, self.enc);
                let text = self.enc.codec().decode_without_bom_handling(payload).0;
                let value = text.trim_end_matches(['\n', '\r']);
                let continuation = line_start != offset;
                // Retain one scalar of context on either side of a split so
                // ^, $, and word boundaries cannot match virtual line breaks.
                let from = if continuation {
                    value.chars().next().map_or(0, char::len_utf8)
                } else {
                    0
                };
                if fragmented {
                    clipped = true;
                }
                if !matched_long
                    && let Some(hit) = re.find_at(value, from)
                    && (!fragmented || hit.end() < value.len())
                {
                    if output.is_none() && resume.is_none() && count % stride == 0 {
                        points.push(Checkpoint {
                            offset: line_start,
                            line,
                            count,
                        });
                        if points.len() > 65_536 {
                            stride *= 2;
                            points.retain(|p| p.count % stride == 0);
                        }
                    }
                    count += 1;
                    matched_long = true;
                    if output.is_none() && wanted.contains(&(count - 1)) {
                        let left = value.ceil_char_boundary(hit.start().saturating_sub(40));
                        let end = value.floor_char_boundary((hit.start() + 200).min(value.len()));
                        let skip = raw.len() - payload.len()
                            + encoded_len(&value[..hit.start()], self.enc);
                        batch.push(Hit {
                            line,
                            offset: offset + skip as u64,
                            width: hit.len(),
                            excerpt: value[left..end].to_string(),
                        });
                        if count == 1 || batch.len() >= 32 || count == wanted.end {
                            emit(std::mem::take(&mut batch));
                        }
                    }
                    if resume.is_some() && count >= wanted.end {
                        break 'blocks;
                    }
                }
                prev = i;
                if !fragmented {
                    if matched_long && let Some(out) = output.as_mut() {
                        if continuation {
                            let eol = (text.len() - value.len()) * unit(self.enc);
                            self.export_long(
                                &mut file,
                                line_start,
                                pos + i as u64 - eol as u64,
                                out,
                            )?;
                        } else {
                            writeln!(out, "{value}")?;
                        }
                    }
                    line += 1;
                    matched_long = false;
                    line_start = pos + i as u64;
                }
            }
            if fragmented {
                let overlap = if self.opts.regex {
                    SAMPLE
                } else {
                    self.query.len() * 4 + 32
                };
                prev = boundary(&buf, prev - overlap, self.enc);
            }
            if eof {
                break;
            }
            buf.copy_within(prev..end, 0);
            carry = end - prev;
            pos += prev as u64;
        }
        ensure!(!self.stop.load(Ordering::Acquire), "搜索已取消");
        ensure!(
            matches!(
                initial.check(&self.file)?,
                Change::Stable | Change::Appended(_)
            ),
            "搜索时文件已改变，请重新载入"
        );
        if let (Some(out), Some(dest)) = (output, self.export.as_ref()) {
            let tmp = out.into_inner().map_err(|e| e.into_error())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(dest)?;
        }
        if !batch.is_empty() {
            emit(batch);
        }
        Ok((count, clipped, points, initial))
    }

    /// Only reread matched oversized lines. The output always contains the
    /// full physical line, even when the hit was found in the last fragment.
    fn export_long(
        &self,
        file: &mut File,
        start: u64,
        end: u64,
        out: &mut impl Write,
    ) -> Result<()> {
        let resume = file.stream_position()?;
        let mut pos = start;
        let mut buf = vec![0; SAMPLE];
        while pos < end {
            ensure!(!self.stop.load(Ordering::Relaxed), "搜索已取消");
            let size = (end - pos).min(buf.len() as u64) as usize;
            file.seek(SeekFrom::Start(pos))?;
            file.read_exact(&mut buf[..size])?;
            let n = if pos + size as u64 == end {
                size
            } else {
                boundary(&buf, size - 8, self.enc)
            };
            let value = self
                .enc
                .codec()
                .decode_without_bom_handling(without_bom(&buf[..n], pos, self.enc))
                .0;
            out.write_all(value.as_bytes())?;
            pos += n as u64;
        }
        out.write_all(b"\n")?;
        file.seek(SeekFrom::Start(resume))?;
        Ok(())
    }
}
fn encoded_len(s: &str, enc: Encoding) -> usize {
    if wide(enc) {
        s.encode_utf16().count() * 2
    } else if enc == Encoding::Utf8 || s.is_ascii() {
        s.len()
    } else {
        enc.codec().encode(s).0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bytes(s: &str, enc: Encoding) -> Vec<u8> {
        match enc {
            Encoding::Utf16Le => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Encoding::Utf16Be => s.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => enc.codec().encode(s).0.into_owned(),
        }
    }
    fn search(path: &Path, enc: Encoding, query: &str) -> Search {
        Search {
            query: query.into(),
            opts: Options::default(),
            file: path.into(),
            enc,
            stop: Arc::default(),
            export: None,
        }
    }

    #[test]
    fn probe_prefers_readable_content_even_for_unknown_extensions() -> Result<()> {
        let home = tempfile::tempdir()?;
        for name in ["没有扩展名", "unknown.data", "notes.bin"] {
            let path = home.path().join(name);
            for enc in Encoding::ALL {
                let text = match enc {
                    Encoding::Windows1252 => "Café – déjà vu\r\nPreis: 15 €",
                    Encoding::Big5 => "ABC 繁體中文\r\n測試",
                    Encoding::ShiftJis => "ABC 日本語\r\nテスト",
                    Encoding::Gbk => "ABC 简体中文\r\n测试",
                    _ => "ABC 中文\r\n🚀\t123",
                };
                let raw = bytes(text, enc);
                for marker in [enc.marker(), &[]] {
                    std::fs::write(&path, [marker, &raw].concat())?;
                    assert!(!probe(&path)?.binary, "{name} {enc:?} {marker:?}");
                }
            }
            for text in ["", "PK index", "MZ text", "\x1b[32mOK\x1b[0m\r\n"] {
                std::fs::write(&path, text)?;
                assert!(!probe(&path)?.binary);
            }
            for short in [
                &b"\xff\xfe\x2d\x4e"[..],
                b"\xfe\xff\x4e\x2d",
                b"a\0b\0",
                b"\0a\0b",
            ] {
                std::fs::write(&path, short)?;
                assert!(!probe(&path)?.binary, "{short:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn buffered_and_seek_probes_classify_the_same_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("example.bin");
        let mut middle = b"test\n".repeat(SAMPLE / 2);
        middle[SAMPLE * 5 / 4] = 0;
        for data in [
            Vec::new(),
            b"%PDF-1.7".to_vec(),
            middle,
            vec![b'x'; SAMPLE + 1],
            bytes(&"文件\r\n".repeat(SAMPLE / 4), Encoding::Utf16Le),
            bytes(&"正文\r\n".repeat(SAMPLE / 4), Encoding::Gbk),
            bytes(
                &"word\n".repeat(LIGHT_LIMIT as usize / 5 + 1),
                Encoding::Utf8,
            ),
        ] {
            std::fs::write(&file, &data)?;
            let a = probe(&file)?;
            for hex in [false, true] {
                let mut input = flash_store::ReadSource::open(&file)?;
                let b = probe_source(&mut input, hex)?;
                assert_eq!(
                    (a.binary, a.encoding, a.large, a.len),
                    (b.binary, b.encoding, b.large, b.len)
                );
                assert_eq!(input.buffer()?, data);
            }
        }
        Ok(())
    }

    #[test]
    fn probe_detects_containers_and_invalid_text_in_disguised_files() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("renamed.txt");
        for sample in [
            &b"%PDF-1.7\n1 0 obj\nendobj"[..],
            b"PK\x03\x04",
            b"\x89PNG\r\n\x1a\n",
            b"\xff\xd8\xff\xe0",
            b"ID3\x04\0\0\0\0\0\x0a",
            b"\xff\xfb\x90\x64",
            b"\x01\x02\x03\x04",
            b"\x01\x00\x02\x00",
            b"a\x00\x00\x00",
            b"\xff\xfeA\0B",
            b"\xfe\xff\xd8\0\x00A",
            b"\xef\xbb\xbf\xff",
            b"\x00\x01\x00\x02\x00\x03",
        ] {
            std::fs::write(&path, sample)?;
            assert!(probe(&path)?.binary, "{sample:?}");
        }
        let mut data = vec![b' '; SAMPLE * 5];
        data[SAMPLE * 5 / 2] = 0;
        std::fs::write(&path, &data)?;
        assert!(probe(&path)?.binary);
        data[SAMPLE * 5 / 2] = b' ';
        data.push(0);
        std::fs::write(&path, data)?;
        assert!(probe(&path)?.binary);
        Ok(())
    }

    #[test]
    fn probe_keeps_split_multibyte_samples_readable() -> Result<()> {
        let f = tempfile::NamedTempFile::new()?;
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gb18030,
        ] {
            let raw = bytes(&("a".to_owned() + &"🚀测试".repeat(30_001)), enc);
            std::fs::write(f.path(), [enc.marker(), &raw].concat())?;
            let p = probe(f.path())?;
            assert!(p.large && !p.binary, "{enc:?}");
            assert_eq!(p.encoding, enc);
        }
        Ok(())
    }
    #[test]
    fn progress_bar_seeks_to_the_row_start_even_inside_multibyte_characters() -> Result<()> {
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gbk,
            Encoding::Gb18030,
        ] {
            let f = tempfile::NamedTempFile::new()?;
            let prefix = bytes(&"可能的前文\r\n".repeat(4000), enc);
            let sample = bytes("ERROR 中文记录\r\n", enc);
            let all = [prefix.as_slice(), sample.as_slice(), prefix.as_slice()].concat();
            std::fs::write(f.path(), &all)?;
            for off in 0..sample.len() - unit(enc) * 2 {
                let row = Page::seek(f.path(), enc, (prefix.len() + off) as u64)?;
                assert_eq!(row.start, prefix.len() as u64, "{enc:?} {off}");
                assert!(row.text.starts_with("ERROR 中文记录\n"));
            }
        }
        Ok(())
    }
    #[test]
    fn utf16_and_utf8_page_boundaries() -> Result<()> {
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gb18030,
            Encoding::Gbk,
        ] {
            let mut f = tempfile::NamedTempFile::new()?;
            let marker = enc.marker();
            let text = "x".repeat((PAGE - marker.len()) / unit(enc) - 1)
                + if enc == Encoding::Gbk {
                    "你好"
                } else {
                    "😃你好"
                };
            f.write_all(marker)?;
            f.write_all(&bytes(&text, enc))?;
            let p = Page::read(f.path(), enc, 0, false)?;
            let q = Page::read(f.path(), enc, p.end, false)?;
            let mut combined = p.text.replace('\n', "");
            combined.push_str(&q.text);
            assert_eq!(combined, text, "{enc}");
            assert_eq!(q.end, f.as_file().metadata()?.len());
            assert_eq!(Page::read(f.path(), enc, q.start, true)?.text, p.text);
        }
        Ok(())
    }
    #[test]
    fn join_crlf_across_block_and_append() -> Result<()> {
        for enc in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be] {
            let mut f = tempfile::NamedTempFile::new()?;
            let width = unit(enc);
            let text = "x".repeat(BLOCK / width - 1) + "\r\n\r\nv\r";
            let raw = bytes(&text, enc);
            f.write_all(&raw)?;
            let index = Index::default();
            index.scan(f.path(), enc)?;
            assert_eq!(index.lines.load(Ordering::Acquire), 4);
            assert_eq!(index.locate(f.path(), enc, 2)?, (BLOCK + width) as u64);
            assert_eq!(index.locate(f.path(), enc, 4)?, raw.len() as u64);
            f.write_all(&bytes("\n末尾", enc))?;
            index.scan(f.path(), enc)?;
            assert_eq!(index.lines.load(Ordering::Acquire), 4);
            assert_eq!(index.locate(f.path(), enc, 4)?, (raw.len() + width) as u64);
            assert_eq!(
                index.progress.load(Ordering::Acquire),
                f.as_file().metadata()?.len()
            );
        }
        Ok(())
    }
    #[test]
    fn detect_append_truncate_replace_and_rotate() -> Result<()> {
        let mut f = tempfile::NamedTempFile::new()?;
        f.write_all(b"log start\r\n")?;
        let stamp = Page::read(f.path(), Encoding::Utf8, 0, false)?.stamp;
        assert!(matches!(stamp.check(f.path())?, Change::Stable));
        f.write_all(b"message\r\n")?;
        assert!(matches!(stamp.check(f.path())?, Change::Appended(_)));
        f.as_file().set_len(1)?;
        assert!(matches!(stamp.check(f.path())?, Change::Truncated));
        f.as_file_mut().rewind()?;
        f.write_all(b"very different log longer than first\n")?;
        assert!(matches!(stamp.check(f.path())?, Change::Replaced));
        let mut rotated = tempfile::NamedTempFile::new()?;
        rotated.write_all(b"log start\r\nmessage\r\n")?;
        assert!(matches!(stamp.check(rotated.path())?, Change::Replaced));
        Ok(())
    }
    #[test]
    fn oversized_line_export_and_cancellation() -> Result<()> {
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gbk,
            Encoding::Gb18030,
        ] {
            let mut f = tempfile::NamedTempFile::new()?;
            let line = "很长".repeat(BLOCK / 2) + "匹配甲匹配乙";
            let header = "跳过\r\n";
            f.write_all(enc.marker())?;
            f.write_all(&bytes(header, enc))?;
            f.write_all(&bytes(&line, enc))?;
            f.write_all(&bytes("\r\n匹配丙\r\n跳过", enc))?;
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("hits.txt");
            let mut s = search(f.path(), enc, "匹配");
            s.export = Some(path.clone());
            assert_eq!(s.run(|_| panic!())?, (2, true));
            assert_eq!(std::fs::read_to_string(&path)?, format!("{line}\n匹配丙\n"));
            let mut s = search(f.path(), enc, "匹配");
            s.export = Some(path.clone());
            assert!(s.run(|_| {}).is_err());
            let mut s = search(f.path(), enc, "匹配");
            let cancelled = dir.path().join("cancel.txt");
            s.export = Some(cancelled.clone());
            s.stop.store(true, Ordering::Release);
            assert!(s.run(|_| {}).is_err());
            assert!(!cancelled.exists());
            let mut hits = Vec::new();
            search(f.path(), enc, "匹配").run(|mut v| hits.append(&mut v))?;
            assert_eq!(hits.len(), 2);
            let prefix = &line[..line.find("匹配").unwrap()];
            assert_eq!(
                hits[0].offset,
                (enc.marker().len() + encoded_len(header, enc) + encoded_len(prefix, enc)) as u64
            );
            assert_eq!(hits[1].line, 3);
        }
        Ok(())
    }
    #[test]
    fn dense_matches_and_short_line_pages() -> Result<()> {
        let mut f = tempfile::NamedTempFile::new()?;
        f.write_all("a\n".repeat(200_000).as_bytes())?;
        let tail = Page::read(f.path(), Encoding::Utf8, u64::MAX, true)?;
        assert_eq!(tail.text.lines().count(), MAX_ROWS);
        let back = Page::read(f.path(), Encoding::Utf8, tail.start, true)?;
        assert_eq!(back.end, tail.start);
        assert_eq!(
            Page::read(f.path(), Encoding::Utf8, back.end, false)?.text,
            tail.text
        );
        let mut seen = 0;
        let matches = search(f.path(), Encoding::Utf8, "a").indexed(|v| {
            assert!(v.len() <= 100);
            seen += v.len();
        })?;
        assert_eq!(matches.count, 200_000);
        assert_eq!(seen, HITS_PER_PAGE);
        assert!(!matches.clipped);
        let last = matches.page(1999)?;
        assert_eq!(last[0].line, 199_901);
        assert_eq!(last.last().unwrap().offset, 399_998);
        assert!(matches.page(2000).is_err());
        f.as_file().set_len(512)?;
        assert!(matches.page(0).is_err());
        Ok(())
    }

    #[test]
    fn index_distinguishes_utf8_split_across_blocks_from_embedded_binary() -> Result<()> {
        let mut f = tempfile::NamedTempFile::new()?;
        let mut prefix = vec![b'a'; BLOCK + 3];
        prefix[..3].copy_from_slice(Encoding::Utf8.marker());
        f.write_all(&prefix)?;
        f.write_all("文档\r\n".as_bytes())?;
        let index = Index::default();
        index.scan(f.path(), Encoding::Utf8)?;
        assert!(!index.binary.load(Ordering::Acquire));
        assert_eq!(index.lines.load(Ordering::Acquire), 2);
        f.write_all(b"\x00\x01\x02")?;
        let changed = Index::default();
        changed.scan(f.path(), Encoding::Utf8)?;
        assert!(changed.binary.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn sparse_index_reports_real_rows_and_extracts_without_layout_breaks() -> Result<()> {
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gbk,
        ] {
            let mut f = tempfile::NamedTempFile::new()?;
            let prefix = "记录甲\r\n".repeat(200_000);
            let prefix_len = encoded_len(&prefix, enc) as u64;
            let tail = "连续内容".repeat(2300) + "\r\n第二行";
            f.write_all(&bytes(&prefix, enc))?;
            f.write_all(&bytes(&tail, enc))?;
            let ix = Index::default();
            ix.scan(f.path(), enc)?;
            let mut p = Page::read(f.path(), enc, prefix_len, false)?;
            p.first_line = ix.row_at(f.path(), enc, p.start)?;
            assert_eq!(ix.locate(f.path(), enc, 200_001)?, prefix_len);
            assert_eq!(p.line_at(0), Some(200_001));
            assert_eq!(p.line_at(1), Some(200_001));
            assert_eq!(p.line_at(p.wraps.len() as u32 + 1), Some(200_002));
            assert_eq!(
                p.extract(0..p.text.len()).unwrap(),
                tail.replace("\r\n", "\n")
            );
            assert_eq!(p.extract(p.wraps[0]..p.wraps[0] + 1).as_deref(), Some(""));
            assert!(p.extract(0..1).is_none());
            ix.invalidate();
            assert!(ix.points.lock().unwrap().is_empty() && ix.blocks.lock().unwrap().is_empty());
            assert_eq!(ix.row_at(f.path(), enc, p.start)?, None);
            assert!(ix.locate(f.path(), enc, 2).is_err());
        }
        Ok(())
    }
    #[test]
    fn sequential_legacy_encoding_preserves_odd_alignment() -> Result<()> {
        for enc in [Encoding::Gbk, Encoding::Big5, Encoding::Gb18030] {
            let mut f = tempfile::NamedTempFile::new()?;
            let text = format!("!{}", "中文".repeat(125_000));
            let raw = bytes(&text, enc);
            f.write_all(&raw)?;
            let mut pages = PageSource::open(f.path())?;
            let mut pos = 0;
            let mut decoded = String::new();
            while pos < raw.len() as u64 {
                let page = pages.adjacent(enc, pos, false)?;
                assert_eq!(page.start, pos);
                assert!(page.end > pos);
                decoded.push_str(&page.extract(0..page.text.len()).unwrap());
                pos = page.end;
            }
            assert!(decoded == text, "{enc} lost a page boundary");
        }
        Ok(())
    }

    /// Backend-only timing. The sparse fixture exercises 64-bit seek paths
    /// and bounded reads. It cannot measure UI frame time or cold disk speed.
    #[test]
    #[ignore = "manual release-mode performance smoke test"]
    fn large_file_measurements() -> Result<()> {
        use std::time::Instant;
        for gib in [1, 10] {
            let mut f = tempfile::NamedTempFile::new()?;
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let result = std::process::Command::new("fsutil.exe")
                    .args(["sparse", "setflag"])
                    .arg(f.path())
                    .creation_flags(0x08000000)
                    .output()?;
                ensure!(
                    result.status.success(),
                    "cannot create a sparse fixture, aborted before growing it"
                );
            }
            let size = (gib as u64) << 30;
            f.as_file().set_len(size)?;
            let log = "2026-12-17 08:21:12 INFO 数据读写正常 ok\r\n".repeat(6500);
            for pos in [0, size / 2, size - log.len() as u64] {
                f.as_file_mut().seek(SeekFrom::Start(pos))?;
                f.write_all(log.as_bytes())?;
            }
            let mut times = Vec::new();
            let hex = Page::hex(f.path(), u64::MAX, true)?;
            assert_eq!(hex.end, size);
            assert_eq!(hex.text.lines().count(), 1024);
            let width = if gib > 4 { 16 } else { 8 };
            assert!(hex.text.starts_with(&format!("{:0width$X}  ", hex.start)));
            let last = hex.hex_selection(size - 1);
            assert_eq!(&hex.text[last], "0A");
            assert_eq!(hex.hex_offset(1023, width as u32 + 48), size - 1);
            for _ in 0..50 {
                let now = Instant::now();
                let p = probe(f.path())?;
                assert!(p.large && !p.binary && p.encoding == Encoding::Utf8);
                let first = Page::read(f.path(), p.encoding, 0, false)?;
                times.push(now.elapsed().as_micros());
                assert!(first.text.starts_with("2026"));
            }
            times.sort_unstable();
            eprintln!(
                "{gib} GiB sparse probe+first page warm p50={}us p95={}us",
                times[24], times[47]
            );
            times.clear();
            for pos in [size / 2, size].into_iter().cycle().take(50) {
                let now = Instant::now();
                let page = Page::read(f.path(), Encoding::Utf8, pos, pos == size)?;
                times.push(now.elapsed().as_micros());
                assert!(page.text.starts_with("2026"));
                if pos == size {
                    assert_eq!(page.end, size);
                }
            }
            times.sort_unstable();
            eprintln!(
                "{gib} GiB sparse mid/tail page warm p50={}us p95={}us",
                times[24], times[47]
            );
        }
        let mut f = tempfile::NamedTempFile::new()?;
        let chunk = vec![b'x'; BLOCK];
        f.write_all(b"{\"test\":\"")?;
        for _ in 0..50 {
            f.write_all(&chunk)?;
        }
        f.write_all(b"needle\"}")?;
        let now = Instant::now();
        let (count, _) = search(f.path(), Encoding::Utf8, "needle").run(|_| {})?;
        assert_eq!(count, 1);
        eprintln!("50 MiB JSON single line last match {:?}", now.elapsed());
        let mut f = tempfile::NamedTempFile::new()?;
        let chunk = "ok\r\n".repeat(100_000);
        for _ in 0..100 {
            f.write_all(chunk.as_bytes())?;
        }
        let now = Instant::now();
        let index = Index::default();
        index.scan(f.path(), Encoding::Utf8)?;
        assert_eq!(index.lines.load(Ordering::Acquire), 10_000_001);
        eprintln!("10 million short rows index {:?}", now.elapsed());
        let now = Instant::now();
        let mut seen = 0;
        let found = search(f.path(), Encoding::Utf8, "ok").indexed(|v| {
            if seen == 0 {
                eprintln!("10 million short rows first hit {:?}", now.elapsed());
            }
            seen += v.len();
        })?;
        assert_eq!(found.count, 10_000_000);
        assert_eq!(seen, HITS_PER_PAGE);
        eprintln!("10 million short rows full search {:?}", now.elapsed());
        let now = Instant::now();
        let last = found.page(99_999)?;
        assert_eq!(last.last().unwrap().line, 10_000_000);
        assert!(found.points.len() <= 65_536);
        eprintln!(
            "10 million short rows final result page {:?}",
            now.elapsed()
        );
        Ok(())
    }
    #[test]
    fn probe_accounts_for_decoding_and_memory_pressure() {
        assert!(over_budget(
            LIGHT_LIMIT,
            b"abc",
            Encoding::Utf8,
            Some(48 * 1024 * 1024)
        ));
        assert!(!over_budget(
            LIGHT_LIMIT,
            b"abc",
            Encoding::Utf8,
            Some(8 * 1024 * 1024 * 1024)
        ));
        assert!(over_budget(
            120 * 1024 * 1024,
            &bytes("中文", Encoding::Gbk),
            Encoding::Gbk,
            None
        ));
    }
    #[test]
    fn boundary_and_jump() -> Result<()> {
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gbk,
        ] {
            let mut f = tempfile::NamedTempFile::new()?;
            let line = "测试记录 0123456789\r\n";
            let text = line.repeat(65000);
            let bytes = match enc {
                Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                _ => enc.codec().encode(&text).0.into_owned(),
            };
            f.write_all(&bytes)?;
            let ix = Index::default();
            ix.scan(f.path(), enc)?;
            assert_eq!(ix.lines.load(Ordering::Acquire), 65001);
            assert_eq!(
                ix.locate(f.path(), enc, 61444)?,
                (61443 * encoded_len(line, enc)) as u64
            );
            let first = Page::read(f.path(), enc, 0, false)?;
            let second = Page::read(f.path(), enc, first.end, false)?;
            assert!(second.text.starts_with("测试记录") && !second.text.contains('\u{fffd}'));
        }
        Ok(())
    }
    #[test]
    fn search_long_line() -> Result<()> {
        let mut f = tempfile::NamedTempFile::new()?;
        f.write_all("a".repeat(1024 * 1024 + 65536 - 10).as_bytes())?;
        f.write_all("搜索跨界标记\n尾声\n".as_bytes())?;
        let s = Search {
            query: "搜索跨界标记".into(),
            opts: Default::default(),
            file: f.path().into(),
            enc: Encoding::Utf8,
            stop: Default::default(),
            export: None,
        };
        assert_eq!(s.run(|_| {})?, (1, true));
        Ok(())
    }

    #[test]
    fn detects_image_headers_without_false_positive_on_text() -> Result<()> {
        let check = |bytes: &[u8]| {
            probe_reader(&mut std::io::Cursor::new(bytes), bytes.len() as u64).unwrap()
        };
        for fmt in [
            image::ImageFormat::Png,
            image::ImageFormat::Jpeg,
            image::ImageFormat::Gif,
            image::ImageFormat::WebP,
            image::ImageFormat::Bmp,
            image::ImageFormat::Ico,
        ] {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(2, 2).write_to(&mut out, fmt)?;
            let p = check(&out.into_inner());
            assert!(p.binary && p.image, "{fmt:?}");
        }
        let text = b"BM hello world this is ordinary plain text note with enough bytes";
        let p = check(text);
        assert!(!p.binary && !p.image);
        let pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n";
        let p = check(pdf);
        assert!(p.binary && !p.image);
        Ok(())
    }
}
