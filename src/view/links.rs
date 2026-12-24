//! Lightweight links for the editable surface. Byte ranges belong to the
//! document; a decoration never changes the saved text or undo history.
//! Supports both web URLs and local image links (Markdown images, HTML
//! `<img src>` / `<source srcset>`, and image reference definitions) with
//! underline decorations, Ctrl+click open, and debounced hover preview cards.
use super::{Cx, Desk, col, colors, row};
use crate::fluent_icons::icon as ico;
use crate::i18n::tr;
use gpui_kit::{
    component::{
        input::{EditorState, InputHitArea, TextDecoration, TextDecorationCollection},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};
use image::{ImageDecoder, ImageFormat, ImageReader, Limits, metadata::Orientation};
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Cursor, Read},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock},
    time::Duration,
};
use url::Url;

const BLOCK: usize = 16 * 1024;
const MAX_LINK: usize = 8192;
const HOVER_OPEN_DELAY: Duration = Duration::from_millis(200);
const HOVER_CLOSE_DELAY: Duration = Duration::from_millis(160);
const MAX_HOVER_CACHE: usize = 6;
const MAX_HOVER_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_HOVER_PIXELS: u64 = 64_000_000;
const PREVIEW_MAX_W: f32 = 360.;
const PREVIEW_MAX_H: f32 = 240.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinkKind {
    Web,
    Image,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkSpan {
    range: Range<usize>,
    kind: LinkKind,
}

pub(super) fn web_target(raw: &str) -> Option<Url> {
    if raw.contains('\\') || raw.chars().any(|c| {
        c.is_control() || c.is_whitespace() ||
        matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return None;
    }
    let bare = raw.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("www."));
    let url = if bare {
        Url::parse(&format!("https://{raw}")).ok()?
    } else {
        let (scheme, rest) = raw.split_once("://")?;
        if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            || rest.starts_with('/')
        {
            return None;
        }
        Url::parse(raw).ok()?
    };
    let host = url.host_str()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || host.trim_matches('.').is_empty()
        || (bare && host.trim_end_matches('.').split('.').count() < 3)
    {
        return None;
    }
    Some(url)
}

fn is_image_ext(path: &str) -> bool {
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    let Some((_, ext)) = clean.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg"
    )
}

fn is_remote_or_scheme(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with(r"\\") {
        return true;
    }
    if let Some((prefix, _)) = trimmed.split_once(':') {
        // Allow Windows drive letters like C:\foo.png or C:/foo.png.
        let is_drive = prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic();
        if !is_drive {
            return true;
        }
    }
    false
}

fn is_local_image_target(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LINK || is_remote_or_scheme(trimmed) {
        return false;
    }
    if trimmed.chars().any(char::is_control) {
        return false;
    }
    is_image_ext(trimmed)
}

fn valid_windows_segment(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    !seg.is_empty()
        && !seg.ends_with([' ', '.'])
        && !seg.contains([':', '\0', '/', '\\', '*', '?', '"', '<', '>', '|'])
        && !seg.chars().any(char::is_control)
        && !matches!(
            stem.as_str(),
            "AUX" | "CON" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
        )
        && !((stem.starts_with("LPT") || stem.starts_with("COM"))
            && stem.chars().count() == 4
            && stem.ends_with(char::is_numeric))
}

/// Resolve a local image link lexically relative to the current note directory
/// (or the store root for unsaved notes). Never probes UNC paths or symlinks.
pub(super) fn resolve_local_image(
    raw: &str,
    tab_path: Option<&Path>,
    store_root: &Path,
) -> Option<PathBuf> {
    let stripped = raw.trim().split(['?', '#']).next()?.trim();
    if stripped.is_empty() || is_remote_or_scheme(stripped) {
        return None;
    }
    let decoded = percent_decode_str(stripped).decode_utf8().ok()?.into_owned();
    let unified = decoded.replace('\\', "/");
    if unified.is_empty()
        || unified.starts_with("//")
        || unified.chars().any(char::is_control)
        || !is_image_ext(&unified)
    {
        return None;
    }
    let is_abs_drive = unified.len() >= 3
        && unified.as_bytes()[0].is_ascii_alphabetic()
        && unified.as_bytes()[1] == b':'
        && unified.as_bytes()[2] == b'/';
    if !is_abs_drive && unified.starts_with('/') {
        return None;
    }
    let mut out = if is_abs_drive {
        PathBuf::new()
    } else {
        tab_path.and_then(Path::parent).unwrap_or(store_root).to_path_buf()
    };
    let mut saw_drive = !is_abs_drive;
    for comp in Path::new(&unified).components() {
        match comp {
            Component::Prefix(p) => {
                if !matches!(
                    p.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ) {
                    return None;
                }
                out.push(p.as_os_str());
                saw_drive = true;
            }
            Component::RootDir => {
                if !saw_drive {
                    return None;
                }
                out.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if !valid_windows_segment(s) {
                    return None;
                }
                out.push(seg);
            }
        }
    }
    #[cfg(windows)]
    if !matches!(
        out.components().next(),
        Some(Component::Prefix(prefix)) if matches!(
            prefix.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        )
    ) {
        return None;
    }
    Some(crate::platform::normalize_path(&out))
}

fn check_local_image_file(path: &Path) -> Result<(u64, u64), &'static str> {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        cur.push(comp.as_os_str());
        if matches!(comp, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        let meta = match cur.symlink_metadata() {
            Ok(m) => m,
            Err(_) => return Err("missing"),
        };
        if meta.is_symlink() {
            return Err("unsafe");
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("unsafe");
            }
        }
    }
    let meta = path.symlink_metadata().map_err(|_| "missing")?;
    if !meta.is_file() {
        return Err("missing");
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Ok((meta.len(), mtime))
}

fn link_len(s: &str) -> usize {
    let mut brackets = [0usize; 3];
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => brackets[0] += 1,
            '[' => brackets[1] += 1,
            '{' => brackets[2] += 1,
            ')' | ']' | '}' => {
                let count = &mut brackets[match ch {
                    ')' => 0,
                    ']' => 1,
                    _ => 2,
                }];
                if *count == 0 {
                    return i;
                }
                *count -= 1;
            }
            _ if ch.is_whitespace()
                || ch.is_control()
                || "<>\"'\u{60}，。、；！？：…“”‘’（）《》〈〉「」『』【】".contains(ch) =>
            {
                return i;
            }
            _ => (),
        }
    }
    s.len()
}

fn scan_web(
    text: &str,
    bytes: &Range<usize>,
    full_len: usize,
    page: Option<&crate::reader::Page>,
    out: &mut Vec<LinkSpan>,
) {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("(?i-u)https?://|www\\.").unwrap());
    let mut pos = 0;
    while let Some(m) = PREFIX.find_at(text, pos) {
        let start = m.start();
        pos = m.end();
        // Don't activate a path component, part of a username, or a partial
        // address cut off by the edge of this scan.
        if (start == 0 && bytes.start > 0)
            || text[..start].ends_with(|c: char| c.is_ascii_alphanumeric() || "_-@./\\".contains(c))
        {
            continue;
        }
        let length = link_len(&text[start..]);
        pos = pos.max(start + length);
        if length > MAX_LINK || (pos == text.len() && bytes.end < full_len) {
            continue;
        }
        // In a paged reader, layout-only newlines and page ends can split
        // a URL in the middle. Never launch just the visible prefix.
        if let Some(page) = page {
            let end = bytes.start + pos;
            if (end == full_len && page.end < page.len) || page.wraps.binary_search(&end).is_ok() {
                continue;
            }
        }
        let raw = text[start..pos].trim_end_matches(['.', ',', '!', '?', ';', ':', '*']);
        if web_target(raw).is_some() {
            let at = bytes.start + start;
            out.push(LinkSpan {
                range: at..at + raw.len(),
                kind: LinkKind::Web,
            });
        }
    }
}

fn push_image_span(
    text: &str,
    rel_start: usize,
    rel_end: usize,
    bytes: &Range<usize>,
    full_len: usize,
    page: Option<&crate::reader::Page>,
    out: &mut Vec<LinkSpan>,
) {
    if rel_start >= rel_end || rel_end > text.len() {
        return;
    }
    if rel_end == text.len() && bytes.end < full_len {
        return;
    }
    let raw = &text[rel_start..rel_end];
    if !is_local_image_target(raw) {
        return;
    }
    let abs_start = bytes.start + rel_start;
    let abs_end = bytes.start + rel_end;
    if let Some(page) = page {
        if (abs_end == full_len && page.end < page.len)
            || page
                .wraps
                .iter()
                .any(|&w| w > abs_start && w < abs_end)
        {
            return;
        }
    }
    out.push(LinkSpan {
        range: abs_start..abs_end,
        kind: LinkKind::Image,
    });
}

fn scan_markdown_images(
    text: &str,
    bytes: &Range<usize>,
    full_len: usize,
    page: Option<&crate::reader::Page>,
    out: &mut Vec<LinkSpan>,
) {
    let raw_bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 < raw_bytes.len() {
        let Some(rel) = text[i..].find("![") else {
            break;
        };
        let bang = i + rel;
        // Find matching ']' for alt text without crossing newlines.
        let alt_start = bang + 2;
        let mut j = alt_start;
        let mut depth = 1usize;
        let mut valid = false;
        while j < raw_bytes.len() {
            match raw_bytes[j] {
                b'\n' | b'\r' => break,
                b'\\' if j + 1 < raw_bytes.len() => j += 2,
                b'[' => {
                    depth += 1;
                    j += 1;
                }
                b']' => {
                    depth -= 1;
                    j += 1;
                    if depth == 0 {
                        valid = true;
                        break;
                    }
                }
                _ => j += 1,
            }
        }
        i = bang + 2;
        if !valid || raw_bytes.get(j) != Some(&b'(') {
            continue;
        }
        let mut d_start = j + 1;
        while d_start < raw_bytes.len() && matches!(raw_bytes[d_start], b' ' | b'\t') {
            d_start += 1;
        }
        if d_start >= raw_bytes.len() {
            break;
        }
        if raw_bytes[d_start] == b'<' {
            let inner = d_start + 1;
            let mut k = inner;
            while k < raw_bytes.len() && !matches!(raw_bytes[k], b'>' | b'\n' | b'\r') {
                k += 1;
            }
            if raw_bytes.get(k) == Some(&b'>') {
                push_image_span(text, inner, k, bytes, full_len, page, out);
                i = k + 1;
            }
        } else {
            let mut k = d_start;
            let mut parens = 0usize;
            while k < raw_bytes.len() {
                match raw_bytes[k] {
                    b' ' | b'\t' | b'\n' | b'\r' => break,
                    b'(' => {
                        parens += 1;
                        k += 1;
                    }
                    b')' => {
                        if parens == 0 {
                            break;
                        }
                        parens -= 1;
                        k += 1;
                    }
                    _ => k += 1,
                }
            }
            if k > d_start {
                push_image_span(text, d_start, k, bytes, full_len, page, out);
                i = k;
            }
        }
    }
}

fn scan_html_and_ref_images(
    text: &str,
    bytes: &Range<usize>,
    full_len: usize,
    page: Option<&crate::reader::Page>,
    out: &mut Vec<LinkSpan>,
) {
    static HTML_IMG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)<(?:img|source)\b[^>]*?\b(?:src|srcset)\s*=\s*(?:"([^"\r\n]+)"|'([^'\r\n]+)')"#).unwrap()
    });
    for caps in HTML_IMG.captures_iter(text) {
        let Some(m) = caps.get(1).or_else(|| caps.get(2)) else {
            continue;
        };
        let val = m.as_str();
        // For srcset like "a.png 2x, b.png 3x", underline only the first URL token.
        let first_len = val
            .find(|c: char| c.is_whitespace() || c == ',')
            .unwrap_or(val.len());
        let leading = val[..first_len].len() - val[..first_len].trim_start().len();
        push_image_span(
            text,
            m.start() + leading,
            m.start() + first_len,
            bytes,
            full_len,
            page,
            out,
        );
    }

    static REF_DEF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m)^ {0,3}\[[^\]\r\n]+\]:[ \t]*(?:<([^>\r\n]+)>|([^\s\r\n"']+))"#).unwrap()
    });
    for caps in REF_DEF.captures_iter(text) {
        let Some(m) = caps.get(1).or_else(|| caps.get(2)) else {
            continue;
        };
        push_image_span(text, m.start(), m.end(), bytes, full_len, page, out);
    }
}

fn scan(
    text: &str,
    bytes: Range<usize>,
    full_len: usize,
    page: Option<&crate::reader::Page>,
) -> Vec<LinkSpan> {
    let mut out = Vec::new();
    scan_web(text, &bytes, full_len, page, &mut out);
    scan_markdown_images(text, &bytes, full_len, page, &mut out);
    scan_html_and_ref_images(text, &bytes, full_len, page, &mut out);
    // Keep non-overlapping spans; Web URLs take precedence on exact ties.
    out.sort_by_key(|s| (s.range.start, usize::from(s.kind == LinkKind::Image)));
    let mut merged: Vec<LinkSpan> = Vec::with_capacity(out.len());
    for span in out {
        if merged
            .last()
            .is_some_and(|prev| span.range.start < prev.range.end)
        {
            continue;
        }
        merged.push(span);
    }
    merged
}

// Use blocks with overlap so scrolling one line doesn't rescan the document.
// The hit-test also handles a huge single wrapped line or horizontal scrolling.
fn scan_window(e: &EditorState) -> Range<usize> {
    let text = e.text();
    if text.len() <= BLOCK * 3 {
        return 0..text.len();
    }
    let top = e
        .index_for_mouse_position(e.input_bounds().origin)
        .0
        .min(text.len());
    let block = top / BLOCK * BLOCK;
    let start = text.floor_char_boundary(block.saturating_sub(MAX_LINK));
    let end = text.ceil_char_boundary((block + BLOCK * 2 + MAX_LINK).min(text.len()));
    start..end
}

#[derive(Clone)]
pub(crate) struct HoverImage {
    pub image: Arc<RenderImage>,
    pub thumb_w: f32,
    pub thumb_h: f32,
    pub orig_w: u32,
    pub orig_h: u32,
    pub format: &'static str,
}

#[derive(Clone)]
enum PreviewState {
    Loading,
    Ready(HoverImage),
    Missing,
    Error(String),
}

struct HoverPreview {
    path: PathBuf,
    anchor: Bounds<Pixels>,
    state: PreviewState,
}

struct HoverTarget {
    editor: EntityId,
    revision: u64,
    range: Range<usize>,
    in_card: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    path: PathBuf,
    len: u64,
    mtime: u64,
}

fn decode_thumbnail(path: &Path, dpr: f32) -> Result<HoverImage, String> {
    let max_w = (PREVIEW_MAX_W * dpr.clamp(1.0, 2.5)).round() as u32;
    let max_h = (PREVIEW_MAX_H * dpr.clamp(1.0, 2.5)).round() as u32;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "svg" {
        let src = std::fs::read_to_string(path).map_err(|_| "无法读取图片".to_owned())?;
        let parsed = crate::svg::parse(&src).map_err(|e| e.message)?;
        let fit = (PREVIEW_MAX_W / parsed.width.max(1.))
            .min(PREVIEW_MAX_H / parsed.height.max(1.))
            .min(2.0)
            .clamp(0.05, 4.0);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let raster = crate::svg::rasterize(
            &parsed.tree,
            crate::svg::RasterRequest {
                scale: fit,
                dpr: dpr.clamp(1.0, 2.0),
                viewport: (PREVIEW_MAX_W, PREVIEW_MAX_H),
                pan: (0., 0.),
            },
            &cancel,
        )
        .map_err(|_| "无法预览此图片".to_owned())?;
        let (thumb_w, thumb_h) = (
            (parsed.width * fit).min(PREVIEW_MAX_W).max(16.),
            (parsed.height * fit).min(PREVIEW_MAX_H).max(16.),
        );
        return Ok(HoverImage {
            image: raster.image,
            thumb_w,
            thumb_h,
            orig_w: parsed.width.round().max(1.) as u32,
            orig_h: parsed.height.round().max(1.) as u32,
            format: "SVG",
        });
    }

    let file = File::open(path).map_err(|_| "无法读取图片".to_owned())?;
    let len = file.metadata().map_err(|_| "无法读取图片".to_owned())?.len();
    if len == 0 || len > MAX_HOVER_FILE_BYTES {
        return Err("图片过大，请按 Ctrl+单击打开".to_owned());
    }
    let mut bytes = Vec::with_capacity(len.min(512 * 1024) as usize);
    file.take(MAX_HOVER_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取图片".to_owned())?;
    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| "无法识别图片格式".to_owned())?;
    let fmt = reader.format().ok_or_else(|| "不支持的图片格式".to_owned())?;
    let label = match fmt {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        _ => return Err("不支持的图片格式".to_owned()),
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| "无法预览此图片".to_owned())?;
    let (rw, rh) = decoder.dimensions();
    if rw == 0 || rh == 0 || u64::from(rw) * u64::from(rh) > MAX_HOVER_PIXELS {
        return Err("图片尺寸超出预览限制".to_owned());
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| "无法预览此图片".to_owned())?;
    img.apply_orientation(orientation);
    let (orig_w, orig_h) = (img.width(), img.height());
    let thumb = if orig_w > max_w || orig_h > max_h {
        img.thumbnail(max_w, max_h)
    } else {
        img
    };
    let rgba = thumb.into_rgba8();
    let display_scale = (PREVIEW_MAX_W / orig_w.max(1) as f32)
        .min(PREVIEW_MAX_H / orig_h.max(1) as f32)
        .min(1.0);
    let thumb_w = (orig_w as f32 * display_scale).max(16.);
    let thumb_h = (orig_h as f32 * display_scale).max(16.);
    Ok(HoverImage {
        image: crate::image_view::rgba_to_render_image(rgba),
        thumb_w,
        thumb_h,
        orig_w,
        orig_h,
        format: label,
    })
}

#[derive(PartialEq)]
struct Stamp {
    editor: EntityId,
    revision: u64,
    load_id: u64,
    bytes: Range<usize>,
    color: Hsla,
}

#[derive(Default)]
pub(crate) struct Links {
    stamp: Option<Stamp>,
    // TextDecorationCollection holds a weak editor reference. Its ranges
    // disappear along with that editor, unlike separate geometric markers.
    layers: HashMap<EntityId, TextDecorationCollection>,
    tab_count: usize,
    spans: Vec<LinkSpan>,
    hovered: bool,
    press: Option<(Point<Pixels>, LinkSpan)>,
    hover_target: Option<HoverTarget>,
    hover_delay: Option<Task<()>>,
    dismiss_delay: Option<Task<()>>,
    preview: Option<HoverPreview>,
    preview_seq: u64,
    cache: VecDeque<(CacheKey, HoverImage)>,
}

impl Links {
    fn reset(&mut self) {
        self.press = None;
        self.hovered = false;
        self.stamp = None;
        self.spans.clear();
        self.hover_delay = None;
        self.dismiss_delay = None;
        self.hover_target = None;
        self.preview = None;
        self.preview_seq = self.preview_seq.wrapping_add(1);
    }

    pub(crate) fn clear_hover(&mut self) {
        self.hover_delay = None;
        self.dismiss_delay = None;
        self.hover_target = None;
        self.preview = None;
        self.preview_seq = self.preview_seq.wrapping_add(1);
    }

    pub(crate) fn has_hover(&self) -> bool {
        self.preview.is_some()
    }

    pub(crate) fn release_media(&mut self, c: &mut App) {
        self.clear_hover();
        while let Some((_, img)) = self.cache.pop_front() {
            c.drop_image(img.image, None);
        }
    }

    fn cache_get(&mut self, key: &CacheKey) -> Option<HoverImage> {
        let pos = self.cache.iter().position(|(k, _)| k == key)?;
        let entry = self.cache.remove(pos)?;
        let img = entry.1.clone();
        self.cache.push_back(entry);
        Some(img)
    }

    fn cache_put(&mut self, key: CacheKey, img: HoverImage, c: &mut App) {
        if let Some(pos) = self.cache.iter().position(|(k, _)| k == &key) {
            if let Some((_, old)) = self.cache.remove(pos) {
                c.drop_image(old.image, None);
            }
        }
        while self.cache.len() >= MAX_HOVER_CACHE {
            if let Some((_, evicted)) = self.cache.pop_front() {
                c.drop_image(evicted.image, None);
            }
        }
        self.cache.push_back((key, img));
    }

    fn hit(&self, e: &EditorState, pos: Point<Pixels>) -> Option<LinkSpan> {
        if self.spans.is_empty() {
            return None;
        }
        let InputHitArea::Text { offset, .. } = e.hit_test(pos)?.area else {
            return None;
        };
        let index = self.spans.partition_point(|s| s.range.end < offset);
        let span = self.spans.get(index)?;
        if offset < span.range.start {
            return None;
        }
        // Input hit-testing snaps to the nearest caret, even in the blank area
        // after a short line. Only accept points on the glyph side of its edges.
        let caret = e.range_to_bounds(&(offset..offset))?;
        if pos.y < caret.top()
            || pos.y >= caret.bottom()
            || (offset == span.range.start && pos.x < caret.left())
            || (offset == span.range.end && pos.x >= caret.left())
        {
            return None;
        }
        Some(span.clone())
    }

    #[cfg(test)]
    pub(crate) fn painted(&self, c: &App) -> Vec<Range<usize>> {
        self.layers
            .values()
            .flat_map(|layer| layer.get_ranges(c))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn active_painted(&self, editor: EntityId, c: &App) -> Vec<Range<usize>> {
        self.layers
            .get(&editor)
            .map(|layer| layer.get_ranges(c))
            .unwrap_or_default()
    }
}

impl Desk {
    pub(crate) fn refresh_links(&mut self, c: &mut Cx) {
        let hidden = self.in_settings();
        let links = &mut self.presentation.links;
        if links.tab_count != self.tabs.len() && !links.layers.is_empty() {
            let live: std::collections::HashSet<_> =
                self.tabs.iter().map(|tab| tab.editor.entity_id()).collect();
            links.layers.retain(|id, _| live.contains(id));
        }
        links.tab_count = self.tabs.len();
        let Some(tab) = self.tabs.get(self.active).filter(|tab| {
            !hidden
                && !tab.loading
                && !tab.asleep
                && !tab.hex()
                && !tab.csv.active()
                && tab.s.view != 2
        }) else {
            if let Some(tab) = self.tabs.get(self.active)
                && tab.hex()
                && let Some(layer) = links.layers.remove(&tab.editor.entity_id())
            {
                layer.clear(c);
            }
            links.reset();
            return;
        };
        let ed = tab.editor.read(c);
        let stamp = Stamp {
            editor: tab.editor.entity_id(),
            revision: tab.revision,
            load_id: tab.load_id,
            bytes: scan_window(ed),
            color: colors(c).accent,
        };
        if links.stamp.as_ref() == Some(&stamp) {
            return;
        }
        links.reset();
        let text = ed.text().slice(stamp.bytes.clone()).to_string();
        links.spans = scan(
            &text,
            stamp.bytes.clone(),
            ed.text().len(),
            tab.big.as_ref().map(|r| &r.page),
        );
        let style = HighlightStyle {
            color: Some(stamp.color),
            underline: Some(UnderlineStyle {
                color: Some(stamp.color),
                thickness: px(1.),
                wavy: false,
            }),
            ..Default::default()
        };
        let items: Vec<_> = links
            .spans
            .iter()
            .map(|s| TextDecoration::new(s.range.clone(), style))
            .collect();
        if let Some(layer) = links.layers.get(&stamp.editor) {
            layer.set(items, c);
        } else if !items.is_empty() {
            let layer = tab
                .editor
                .update(c, |e, c| e.create_decorations_collection(items, c));
            links.layers.insert(stamp.editor, layer);
        }
        links.stamp = Some(stamp);
    }

    pub(super) fn link_interaction(&self, view: Div, c: &Cx) -> Div {
        let view = if self.presentation.links.hovered {
            view.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .cursor_pointer(),
            )
        } else {
            view
        };
        view.capture_any_mouse_down(c.listener(|d, event: &MouseDownEvent, _, c| {
            let e = d.tabs[d.active].editor.read(c);
            let links = &mut d.presentation.links;
            links.press = None;
            links.clear_hover();
            if event.button == MouseButton::Left
                && event.click_count == 1
                && !event.first_mouse
                && event.modifiers == Modifiers::control()
                && !e.is_composing()
                && e.selections().len() == 1
                && let Some(span) = links.hit(e, event.position)
            {
                links.press = Some((event.position, span));
            }
        }))
        .on_modifiers_changed(c.listener(|d, event: &ModifiersChangedEvent, w, c| {
            // Ctrl can change while the mouse is stationary over the link.
            let ctrl = event.modifiers == Modifiers::control();
            if !ctrl {
                d.presentation.links.press = None;
            }
            d.update_link_hover(w.mouse_position(), ctrl, w, c);
        }))
        .on_mouse_move(c.listener(|d, event: &MouseMoveEvent, w, c| {
            let links = &mut d.presentation.links;
            let ctrl = event.modifiers == Modifiers::control();
            if links
                .press
                .as_ref()
                .is_some_and(|(at, _)| !ctrl || (*at - event.position).magnitude() > 3.)
            {
                links.press = None;
            }
            if event.pressed_button.is_some() {
                links.clear_hover();
                d.update_link_hover(event.position, false, w, c);
                return;
            }
            d.update_link_hover(event.position, ctrl, w, c);
        }))
        .on_scroll(c.listener(|d, _, _, c| {
            if d.presentation.links.has_hover() || d.presentation.links.hover_target.is_some() {
                d.presentation.links.clear_hover();
                c.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            c.listener(|d, event: &MouseUpEvent, w, c| {
                let Some((at, span)) = d.presentation.links.press.take() else {
                    return;
                };
                let tab = d.tab();
                let e = tab.editor.read(c);
                if event.modifiers != Modifiers::control()
                    || (at - event.position).magnitude() > 3.
                    || e.is_composing()
                    || !e.selected_range().is_empty()
                    || d.presentation.links.hit(e, event.position).as_ref() != Some(&span)
                {
                    return;
                }
                let Ok(raw) = e.text().try_slice(span.range).map(|s| s.to_string()) else {
                    return;
                };
                match span.kind {
                    LinkKind::Web => {
                        if let Some(target) = web_target(&raw) {
                            c.open_url(target.as_str());
                        }
                    }
                    LinkKind::Image => {
                        let tab_path = tab.path().map(Path::to_path_buf);
                        let root = d.store.root().to_path_buf();
                        if let Some(path) = resolve_local_image(&raw, tab_path.as_deref(), &root) {
                            if check_local_image_file(&path).is_ok() {
                                d.presentation.links.clear_hover();
                                d.open(path, w, c);
                                c.notify();
                            } else {
                                d.warn("找不到图片文件");
                            }
                        } else {
                            d.warn("找不到图片文件");
                        }
                    }
                }
            }),
        )
    }

    fn update_link_hover(
        &mut self,
        pos: Point<Pixels>,
        ctrl_enabled: bool,
        w: &mut Window,
        c: &mut Cx,
    ) {
        if self.panel != crate::commands::Panel::None || self.in_settings() || self.combo_box.is_some()
        {
            self.presentation.links.clear_hover();
            if self.presentation.links.hovered {
                self.presentation.links.hovered = false;
                c.notify();
            }
            return;
        }
        let tab = &self.tabs[self.active];
        let editor_id = tab.editor.entity_id();
        let rev = tab.revision;
        let (hit, hover_data) = {
            let editor = tab.editor.read(c);
            let hit = self.presentation.links.hit(editor, pos);
            let data = hit
                .as_ref()
                .filter(|s| s.kind == LinkKind::Image)
                .and_then(|span| {
                    let raw = editor.text().try_slice(span.range.clone()).ok()?.to_string();
                    let anchor = editor.range_to_bounds(&span.range)?;
                    Some((span.range.clone(), raw, anchor))
                });
            (hit, data)
        };
        let hovered = ctrl_enabled && hit.is_some();
        let links = &mut self.presentation.links;
        let mut changed = false;
        if hovered != links.hovered {
            links.hovered = hovered;
            changed = true;
        }
        match hover_data {
            Some((range, raw, anchor)) => {
                let same = links
                    .hover_target
                    .as_ref()
                    .is_some_and(|t| t.editor == editor_id && t.revision == rev && t.range == range);
                if same {
                    links.dismiss_delay = None;
                } else {
                    let dpr = w.scale_factor();
                    links.dismiss_delay = None;
                    links.hover_target = Some(HoverTarget {
                        editor: editor_id,
                        revision: rev,
                        range: range.clone(),
                        in_card: false,
                    });
                    links.hover_delay = Some(c.spawn(async move |this, cx| {
                        cx.background_executor().timer(HOVER_OPEN_DELAY).await;
                        let _ = this.update(cx, |d, c| {
                            d.show_image_hover(editor_id, rev, range, raw, anchor, dpr, c);
                        });
                    }));
                }
            }
            None => {
                links.hover_delay = None;
                if !links.hover_target.as_ref().is_some_and(|t| t.in_card) {
                    if links.preview.is_some() && links.dismiss_delay.is_none() {
                        links.dismiss_delay = Some(c.spawn(async move |this, cx| {
                            cx.background_executor().timer(HOVER_CLOSE_DELAY).await;
                            let _ = this.update(cx, |d, c| {
                                if !d
                                    .presentation
                                    .links
                                    .hover_target
                                    .as_ref()
                                    .is_some_and(|t| t.in_card)
                                {
                                    d.presentation.links.clear_hover();
                                    c.notify();
                                }
                            });
                        }));
                    } else if links.preview.is_none() {
                        links.hover_target = None;
                    }
                }
            }
        }
        if changed {
            c.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_image_hover(
        &mut self,
        editor_id: EntityId,
        rev: u64,
        range: Range<usize>,
        raw: String,
        anchor: Bounds<Pixels>,
        dpr: f32,
        c: &mut Cx,
    ) {
        let still_valid = self.tabs.get(self.active).is_some_and(|t| {
            t.editor.entity_id() == editor_id && t.revision == rev && !self.in_settings()
        }) && self.panel == crate::commands::Panel::None
            && self
                .presentation
                .links
                .hover_target
                .as_ref()
                .is_some_and(|t| t.editor == editor_id && t.revision == rev && t.range == range);
        if !still_valid {
            return;
        }
        let tab_path = self.tab().path().map(Path::to_path_buf);
        let root = self.store.root().to_path_buf();
        let Some(path) = resolve_local_image(&raw, tab_path.as_deref(), &root) else {
            self.presentation.links.preview = Some(HoverPreview {
                path: PathBuf::from(&raw),
                anchor,
                state: PreviewState::Missing,
            });
            c.notify();
            return;
        };
        // Fast-path cache hit before spawning background decode.
        if let Ok((len, mtime)) = check_local_image_file(&path) {
            let key = CacheKey {
                path: path.clone(),
                len,
                mtime,
            };
            if let Some(cached) = self.presentation.links.cache_get(&key) {
                self.presentation.links.preview_seq =
                    self.presentation.links.preview_seq.wrapping_add(1);
                self.presentation.links.preview = Some(HoverPreview {
                    path,
                    anchor,
                    state: PreviewState::Ready(cached),
                });
                c.notify();
                return;
            }
        }
        let links = &mut self.presentation.links;
        links.preview_seq = links.preview_seq.wrapping_add(1);
        let seq = links.preview_seq;
        links.preview = Some(HoverPreview {
            path: path.clone(),
            anchor,
            state: PreviewState::Loading,
        });
        c.notify();

        let tx = self.sender.clone();
        crate::preview::schedule(move || {
            let outcome = match check_local_image_file(&path) {
                Err("unsafe") => Err("unsafe"),
                Err(_) => Err("missing"),
                Ok((len, mtime)) => Ok((len, mtime)),
            };
            let cache_info = match outcome {
                Ok(meta) => meta,
                Err(kind) => {
                    tx.post(move |d, _, c| {
                        if d.presentation.links.preview_seq != seq {
                            return;
                        }
                        if let Some(p) = d.presentation.links.preview.as_mut() {
                            p.state = if kind == "unsafe" {
                                PreviewState::Error("无法预览此图片".to_owned())
                            } else {
                                PreviewState::Missing
                            };
                            c.notify();
                        }
                    });
                    return;
                }
            };
            let key = CacheKey {
                path: path.clone(),
                len: cache_info.0,
                mtime: cache_info.1,
            };
            // Check cache on UI thread before decoding only if needed; here we decode directly on miss.
            let decoded = decode_thumbnail(&path, dpr);
            tx.post(move |d, _, c| {
                if d.presentation.links.preview_seq != seq {
                    if let Ok(img) = decoded {
                        c.drop_image(img.image, None);
                    }
                    return;
                }
                match decoded {
                    Ok(img) => {
                        d.presentation.links.cache_put(key, img.clone(), c);
                        if let Some(p) = d.presentation.links.preview.as_mut() {
                            p.state = PreviewState::Ready(img);
                        }
                    }
                    Err(msg) => {
                        if let Some(p) = d.presentation.links.preview.as_mut() {
                            p.state = PreviewState::Error(msg);
                        }
                    }
                }
                c.notify();
            });
        });
    }

    pub(super) fn image_hover_layer(&self, window: Size<Pixels>, c: &Cx) -> Option<Stateful<Div>> {
        let preview = self.presentation.links.preview.as_ref()?;
        let p = colors(c);
        let (card_w, img_h, meta_text) = match &preview.state {
            PreviewState::Ready(img) => (
                (img.thumb_w + 16.).clamp(240., PREVIEW_MAX_W + 16.),
                img.thumb_h,
                Some(format!("{} × {} · {}", img.orig_w, img.orig_h, img.format)),
            ),
            PreviewState::Loading => (240., 80., None),
            PreviewState::Missing | PreviewState::Error(_) => (260., 68., None),
        };
        let footer_h = 34.;
        let card_h = img_h + 16. + footer_h;
        let win_w = f32::from(window.width);
        let win_h = f32::from(window.height);
        let x = f32::from(preview.anchor.left()).clamp(8., (win_w - card_w - 8.).max(8.));
        let above = f32::from(preview.anchor.top()) - card_h - 8.;
        let below = f32::from(preview.anchor.bottom()) + 8.;
        let y = if above >= 8. {
            above
        } else {
            below.clamp(8., (win_h - card_h - 8.).max(8.))
        };
        let target_path = preview.path.clone();
        let ext_path = preview.path.clone();
        let can_open = !matches!(preview.state, PreviewState::Missing);
        let body = match &preview.state {
            PreviewState::Ready(img) => div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(img.thumb_w))
                .h(px(img.thumb_h))
                .rounded(px(4.))
                .overflow_hidden()
                .bg(p.track)
                .child(
                    gpui_kit::img(img.image.clone())
                        .w(px(img.thumb_w))
                        .h(px(img.thumb_h))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            PreviewState::Loading => row()
                .justify_center()
                .w_full()
                .h(px(img_h))
                .gap(px(8.))
                .child(ico("image", 16.).text_color(p.muted))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(tr("正在加载预览…")),
                )
                .into_any_element(),
            PreviewState::Missing => row()
                .justify_center()
                .w_full()
                .h(px(img_h))
                .gap(px(8.))
                .child(ico("circle-alert", 16.).text_color(p.warn))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.muted)
                        .child(tr("未找到图片文件")),
                )
                .into_any_element(),
            PreviewState::Error(err) => row()
                .justify_center()
                .w_full()
                .h(px(img_h))
                .gap(px(8.))
                .px(px(8.))
                .child(ico("circle-alert", 16.).text_color(p.warn))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .text_color(p.muted)
                        .child(tr(err)),
                )
                .into_any_element(),
        };

        Some(
            col()
                .id("image-hover-card")
                .debug_selector(|| "image-hover-card".to_owned())
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(card_w))
                .rounded(px(8.))
                .border_1()
                .border_color(p.control_edge())
                .bg(p.surface)
                .shadow_lg()
                .overflow_hidden()
                .occlude()
                .on_hover(c.listener(|d, inside: &bool, _, c| {
                    let links = &mut d.presentation.links;
                    if let Some(target) = links.hover_target.as_mut() {
                        target.in_card = *inside;
                    }
                    if *inside {
                        links.dismiss_delay = None;
                    } else if links.preview.is_some() {
                        links.dismiss_delay = Some(c.spawn(async move |this, cx| {
                            cx.background_executor().timer(HOVER_CLOSE_DELAY).await;
                            let _ = this.update(cx, |d, c| {
                                if !d
                                    .presentation
                                    .links
                                    .hover_target
                                    .as_ref()
                                    .is_some_and(|t| t.in_card)
                                {
                                    d.presentation.links.clear_hover();
                                    c.notify();
                                }
                            });
                        }));
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(8.))
                        .child(body),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .h(px(footer_h))
                        .px(px(10.))
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(p.line)
                        .child(
                            div()
                                .id("hover-open-link")
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if can_open { p.accent } else { p.muted })
                                .when(can_open, |b| {
                                    b.cursor_pointer()
                                        .hover(|b| b.underline())
                                        .on_click(c.listener(move |d, _, w, c| {
                                            c.stop_propagation();
                                            d.presentation.links.clear_hover();
                                            d.open(target_path.clone(), w, c);
                                            c.notify();
                                        }))
                                })
                                .child(tr("Ctrl + 单击打开图片")),
                        )
                        .when_some(meta_text, |b, info| {
                            b.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(p.muted)
                                    .child(info),
                            )
                        })
                        .when(can_open, |b| {
                            b.child(
                                div()
                                    .id("hover-open-external")
                                    .flex_shrink_0()
                                    .size(px(22.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.))
                                    .text_color(p.muted)
                                    .cursor_pointer()
                                    .hover(move |b| b.bg(p.hover).text_color(p.ink))
                                    .tooltip(|w, c| {
                                        Tooltip::new(tr("用系统默认应用打开")).build(w, c)
                                    })
                                    .child(ico("external-link", 13.))
                                    .on_click(c.listener(move |d, _, w, c| {
                                        c.stop_propagation();
                                        d.presentation.links.clear_hover();
                                        d.run(
                                            crate::commands::Cmd::OpenExternal(ext_path.clone()),
                                            w,
                                            c,
                                        );
                                    })),
                            )
                        }),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{LinkKind, MAX_LINK, resolve_local_image, scan, web_target};
    use std::path::Path;

    fn detected(s: &str) -> Vec<&str> {
        scan(s, 0..s.len(), s.len(), None)
            .into_iter()
            .map(|r| &s[r.range])
            .collect()
    }

    #[test]
    fn links_keep_queries_unicode_and_balanced_parentheses() {
        let input = "参考（https://example.org/路径?q=one&n=2#part），点此：www.example.net。\
            \n[手册](HTTPS://example.com/Fn_(test)) 和 <http://[::1]:8000/>!";
        assert_eq!(
            detected(input),
            [
                "https://example.org/路径?q=one&n=2#part",
                "www.example.net",
                "HTTPS://example.com/Fn_(test)",
                "http://[::1]:8000/"
            ]
        );
        assert_eq!(
            web_target("www.example.net").unwrap().as_str(),
            "https://www.example.net/"
        );
    }

    #[test]
    fn links_detect_markdown_html_and_reference_local_images() {
        let input = concat!(
            "![图片](../assets/32e70ef843c148a2a9987075f983b80a.bmp)\n",
            "![带空格](<docs/my pic.png> \"title\")\n",
            "<img src=\"docs/images/screenshot-light.png\" alt=\"shot\">\n",
            "<source srcset='assets/hero.webp 2x, assets/hero-1x.webp 1x'>\n",
            "[logo]: assets/logo.svg \"Logo\"\n",
            "![远程](https://example.com/pic.png)\n",
        );
        let spans = scan(input, 0..input.len(), input.len(), None);
        let images: Vec<_> = spans
            .iter()
            .filter(|s| s.kind == LinkKind::Image)
            .map(|s| &input[s.range.clone()])
            .collect();
        assert_eq!(
            images,
            [
                "../assets/32e70ef843c148a2a9987075f983b80a.bmp",
                "docs/my pic.png",
                "docs/images/screenshot-light.png",
                "assets/hero.webp",
                "assets/logo.svg",
            ]
        );
        let webs: Vec<_> = spans
            .iter()
            .filter(|s| s.kind == LinkKind::Web)
            .map(|s| &input[s.range.clone()])
            .collect();
        assert_eq!(webs, ["https://example.com/pic.png"]);
    }

    #[test]
    fn local_image_resolution_decodes_and_blocks_unsafe_paths() {
        let root = Path::new(r"C:\Notes");
        let note = Path::new(r"C:\Notes\2026-12\demo.md");
        assert_eq!(
            resolve_local_image("../assets/a%20b.bmp?v=1", Some(note), root),
            Some(Path::new(r"C:\Notes\assets\a b.bmp").to_path_buf())
        );
        assert_eq!(
            resolve_local_image("docs/images/pic.png", None, root),
            Some(Path::new(r"C:\Notes\docs\images\pic.png").to_path_buf())
        );
        for bad in [
            "https://example.com/a.png",
            "file:///c:/a.png",
            "//server/share/a.png",
            r"\\server\share\a.png",
            "assets/a.png:ads",
            "assets/NUL.png",
            "assets/not-an-image.txt",
        ] {
            assert!(
                resolve_local_image(bad, Some(note), root).is_none(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn links_reject_credentials_non_web_targets_and_truncated_ranges() {
        let input = "file:///c:/run.js javascript:run() mailto:a@www.example.net \
            https://foo:bar@example.net https://example.net/a\\b https:///site \
            https://foo\u{202e}.example.net examplewww.domain.net www. http://";
        assert!(detected(input).is_empty());
        assert!(web_target("file:///c:/run").is_none());
        assert!(web_target("javascript:alert(1)").is_none());
        let cut = "https://example.net";
        assert!(scan(cut, 3..(cut.len() + 3), cut.len() + 3, None).is_empty());
        assert!(scan(cut, 0..cut.len(), cut.len() + 1, None).is_empty());
        assert!(detected(&format!("{cut}/{}", "a".repeat(MAX_LINK))).is_empty());
    }

    #[test]
    fn links_skip_addresses_cut_by_artificial_wrap_or_physical_page() {
        use crate::reader::Page;
        use flash_store::Encoding;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("long.log");
        let mut text = " ".repeat(160 * 1024);
        std::fs::write(&path, &text).unwrap();
        let page = Page::read(&path, Encoding::Utf8, 0, false).unwrap();
        let host = "https://example.net";
        let link = format!("{host}/path");
        for start in [
            0,
            page.wraps[0] - host.len(),
            page.end as usize - host.len(),
        ] {
            text.replace_range(start..start + link.len(), &link);
        }
        std::fs::write(&path, text).unwrap();
        let page = Page::read(&path, Encoding::Utf8, 0, false).unwrap();
        let len = page.text.len();
        assert_eq!(
            scan(&page.text, 0..len, len, Some(&page))
                .into_iter()
                .map(|s| s.range)
                .collect::<Vec<_>>(),
            vec![0..link.len()]
        );
    }
}
