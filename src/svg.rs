//! Safe, offline SVG parsing, crisp viewport-clipped rasterization, lazy shared
//! system font loading, XML/SVG formatting, outline extraction, and color inspection.
use crate::image_view::{CanvasState, MAX_TEXTURE_PIXELS, MAX_TEXTURE_SIDE};
use anyhow::{Context as _, Result, bail, ensure};
use gpui_kit::{App, RenderImage};
use image::{ImageFormat, ImageReader, RgbaImage};
use quick_xml::{
    Reader, Writer,
    events::{BytesText, Event},
};
use resvg::{tiny_skia, usvg};
use std::{
    collections::HashSet,
    io::Cursor,
    ops::Range,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

pub const MAX_AUTO_PREVIEW: usize = 2 * 1024 * 1024;
pub const MAX_MANUAL_PREVIEW: usize = 4 * 1024 * 1024;
const MAX_INLINE_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_INLINE_IMAGE_SIDE: u32 = 4_096;
const MAX_INLINE_IMAGE_PIXELS: u64 = 8_388_608;
const MAX_FULL_RASTER_SIDE: f32 = 2_048.0;
const MAX_FULL_RASTER_PIXELS: f32 = 4_194_304.0;
const MAX_EXPORT_SIDE: u32 = 8_192;
const MAX_EXPORT_PIXELS: u64 = 33_554_432;
const MAX_COLORS: usize = 16;

/// Single lazy font database shared by Markdown Mermaid rendering and SVG `<text>`.
pub fn system_fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut database = usvg::fontdb::Database::new();
            database.load_system_fonts();
            database.set_sans_serif_family("Microsoft YaHei");
            Arc::new(database)
        })
        .clone()
}

/// Pure icon/path SVGs skip scanning system fonts completely.
pub fn has_text_element(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1].eq_ignore_ascii_case(&b't')
            && bytes[i + 2].eq_ignore_ascii_case(&b'e')
            && bytes[i + 3].eq_ignore_ascii_case(&b'x')
            && bytes[i + 4].eq_ignore_ascii_case(&b't')
        {
            match bytes.get(i + 5).copied() {
                None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') => return true,
                _ => {}
            }
        }
        i += 1;
    }
    false
}

fn safe_inline_image(mime: &str, data: Arc<Vec<u8>>) -> Option<usvg::ImageKind> {
    if data.is_empty() || data.len() > MAX_INLINE_IMAGE_BYTES {
        return None;
    }
    let expected = match mime.to_ascii_lowercase().as_str() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    };
    let reader = ImageReader::new(Cursor::new(data.as_slice()))
        .with_guessed_format()
        .ok()?;
    if reader.format()? != expected {
        return None;
    }
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0
        || h == 0
        || w > MAX_INLINE_IMAGE_SIDE
        || h > MAX_INLINE_IMAGE_SIDE
        || u64::from(w) * u64::from(h) > MAX_INLINE_IMAGE_PIXELS
    {
        return None;
    }
    Some(match expected {
        ImageFormat::Png => usvg::ImageKind::PNG(data),
        ImageFormat::Jpeg => usvg::ImageKind::JPEG(data),
        ImageFormat::WebP => usvg::ImageKind::WEBP(data),
        ImageFormat::Gif => usvg::ImageKind::GIF(data),
        _ => return None,
    })
}

fn safe_options(load_fonts: bool) -> usvg::Options<'static> {
    let mut options = usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|mime, data, _| safe_inline_image(mime, data)),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    if load_fonts {
        options.fontdb = system_fonts();
    }
    options
}

#[derive(Clone, Debug)]
pub struct SvgError {
    pub message: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

impl SvgError {
    fn plain(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            line: None,
            col: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SvgColor {
    pub raw: String,
    pub rgba: u32,
    pub offset: usize,
    pub len: usize,
}

#[derive(Clone)]
pub struct ParsedSvg {
    pub tree: Arc<usvg::Tree>,
    pub width: f32,
    pub height: f32,
    pub viewbox: Option<String>,
    pub colors: Vec<SvgColor>,
}

#[derive(Clone, Copy, Debug)]
pub struct RasterRequest {
    pub scale: f32,
    pub dpr: f32,
    pub viewport: (f32, f32),
    pub pan: (f32, f32),
}

pub struct Rasterized {
    pub image: Arc<RenderImage>,
    pub scale: f32,
    pub dpr: f32,
    pub pan: (f32, f32),
    pub viewport: (f32, f32),
    /// Region in SVG user units covered by `image`, or `None` when full image.
    pub crop: Option<(f32, f32, f32, f32)>,
}

#[derive(Default)]
pub struct SvgPreview {
    pub canvas: CanvasState,
    pub parsed: Option<ParsedSvg>,
    pub raster: Option<Rasterized>,
    pub error: Option<SvgError>,
    pub revision: Option<u64>,
    pub pending: Option<Arc<AtomicBool>>,
    pub paused: bool,
    pub last_manual_rev: Option<u64>,
}

impl SvgPreview {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn stop(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub fn release_texture(&mut self, c: &mut App) {
        if let Some(raster) = self.raster.take() {
            c.drop_image(raster.image.clone(), None);
            crate::preview::schedule(move || drop(raster));
        }
    }

    pub fn release(&mut self, c: &mut App) {
        self.stop();
        self.release_texture(c);
        if let Some(parsed) = self.parsed.take() {
            crate::preview::schedule(move || drop(parsed));
        }
    }

    pub fn needs_reraster(&self) -> bool {
        let Some(parsed) = self.parsed.as_ref() else {
            return false;
        };
        let Some(raster) = self.raster.as_ref() else {
            return true;
        };
        let scale = self
            .canvas
            .effective_scale(parsed.width, parsed.height, 4.0);
        let dpr = self.canvas.dpr.get().max(1.0);
        if (raster.scale - scale).abs() / raster.scale.max(0.01) > 0.03
            || (raster.dpr - dpr).abs() > 0.05
        {
            return true;
        }
        if raster.crop.is_some() {
            let vp = self.canvas.viewport.get();
            if (raster.pan.0 - self.canvas.pan.0).abs() > 24.0
                || (raster.pan.1 - self.canvas.pan.1).abs() > 24.0
                || (raster.viewport.0 - vp.0).abs() > 24.0
                || (raster.viewport.1 - vp.1).abs() > 24.0
            {
                return true;
            }
        }
        false
    }
}

impl Drop for SvgPreview {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn parse(source: &str) -> std::result::Result<ParsedSvg, SvgError> {
    if source.trim().is_empty() {
        return Err(SvgError::plain("SVG 内容为空"));
    }
    if source.len() > MAX_MANUAL_PREVIEW {
        return Err(SvgError::plain("SVG 超过 4 MiB 预览上限"));
    }
    let options = safe_options(has_text_element(source));
    let tree = usvg::Tree::from_str(source, &options).map_err(|err| match err {
        usvg::Error::ParsingFailed(e) => {
            let pos = e.pos();
            SvgError {
                message: format!("SVG 解析失败：{e}"),
                line: Some(pos.row),
                col: Some(pos.col),
            }
        }
        usvg::Error::InvalidSize => {
            SvgError::plain("SVG 尺寸无效，请检查 width / height / viewBox")
        }
        usvg::Error::ElementsLimitReached => SvgError::plain("SVG 元素数量超出安全上限"),
        _ => SvgError::plain(format!("无法解析 SVG：{err}")),
    })?;
    let size = tree.size();
    let (width, height) = (size.width(), size.height());
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(SvgError::plain("SVG 尺寸无效"));
    }
    let viewbox = root_viewbox(source);
    let colors = extract_colors(source, MAX_COLORS);
    Ok(ParsedSvg {
        tree: Arc::new(tree),
        width,
        height,
        viewbox,
        colors,
    })
}

/// Convert premultiplied RGBA `tiny_skia::Pixmap` to straight-alpha BGRA `RenderImage`.
pub fn pixmap_to_render_image(pixmap: tiny_skia::Pixmap) -> Arc<RenderImage> {
    let w = pixmap.width();
    let h = pixmap.height();
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a_u16 = u16::from(a);
            let r = ((u16::from(px[0]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            let g = ((u16::from(px[1]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            let b = ((u16::from(px[2]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            px[0] = b;
            px[1] = g;
            px[2] = r;
        } else {
            px.swap(0, 2);
        }
    }
    let rgba = RgbaImage::from_raw(w, h, data).expect("pixmap dimensions");
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
}

pub fn rasterize(tree: &usvg::Tree, req: RasterRequest, cancel: &AtomicBool) -> Result<Rasterized> {
    ensure!(!cancel.load(Ordering::Acquire), "已取消");
    let tw = tree.size().width();
    let th = tree.size().height();
    let scale = req.scale.clamp(0.05, 16.0);
    let dpr = req.dpr.clamp(1.0, 4.0);
    let px_scale = scale * dpr;
    let full_w = (tw * px_scale).round().max(1.0);
    let full_h = (th * px_scale).round().max(1.0);

    if full_w <= MAX_FULL_RASTER_SIDE
        && full_h <= MAX_FULL_RASTER_SIDE
        && full_w * full_h <= MAX_FULL_RASTER_PIXELS
    {
        let pw = full_w as u32;
        let ph = full_h as u32;
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph).context("无法分配 SVG 缓冲区")?;
        let transform = tiny_skia::Transform::from_scale(pw as f32 / tw, ph as f32 / th);
        resvg::render(tree, transform, &mut pixmap.as_mut());
        ensure!(!cancel.load(Ordering::Acquire), "已取消");
        return Ok(Rasterized {
            image: pixmap_to_render_image(pixmap),
            scale,
            dpr,
            pan: req.pan,
            viewport: req.viewport,
            crop: None,
        });
    }

    // Large zoom: rasterize only the visible viewport (+64px margin) capped at 4K/8MP.
    let (vp_w, vp_h) = (req.viewport.0.max(256.0), req.viewport.1.max(256.0));
    let drawn_w = tw * scale;
    let drawn_h = th * scale;
    let origin_x = (vp_w - drawn_w) * 0.5 + req.pan.0;
    let origin_y = (vp_h - drawn_h) * 0.5 + req.pan.1;
    let margin = 64.0;
    let x0 = ((-margin - origin_x) / scale).clamp(0.0, tw);
    let y0 = ((-margin - origin_y) / scale).clamp(0.0, th);
    let x1 = ((vp_w + margin - origin_x) / scale).clamp(0.0, tw);
    let y1 = ((vp_h + margin - origin_y) / scale).clamp(0.0, th);
    let (crop_x, crop_y, crop_w, crop_h) = if x1 > x0 + 1e-3 && y1 > y0 + 1e-3 {
        (x0, y0, x1 - x0, y1 - y0)
    } else {
        (0.0, 0.0, tw, th)
    };

    let mut eff = px_scale;
    if crop_w * eff > MAX_TEXTURE_SIDE as f32 || crop_h * eff > MAX_TEXTURE_SIDE as f32 {
        eff = eff.min(MAX_TEXTURE_SIDE as f32 / crop_w.max(crop_h));
    }
    let area = (crop_w * eff) * (crop_h * eff);
    if area > MAX_TEXTURE_PIXELS as f32 {
        eff *= (MAX_TEXTURE_PIXELS as f32 / area).sqrt();
    }
    let pw = ((crop_w * eff).round() as u32).clamp(1, MAX_TEXTURE_SIDE);
    let ph = ((crop_h * eff).round() as u32).clamp(1, MAX_TEXTURE_SIDE);
    let mut pixmap = tiny_skia::Pixmap::new(pw, ph).context("无法分配 SVG 缓冲区")?;
    let transform = tiny_skia::Transform::from_translate(-crop_x, -crop_y)
        .post_scale(pw as f32 / crop_w, ph as f32 / crop_h);
    resvg::render(tree, transform, &mut pixmap.as_mut());
    ensure!(!cancel.load(Ordering::Acquire), "已取消");
    Ok(Rasterized {
        image: pixmap_to_render_image(pixmap),
        scale,
        dpr,
        pan: req.pan,
        viewport: req.viewport,
        crop: Some((crop_x, crop_y, crop_w, crop_h)),
    })
}

pub fn export_png(source: &str, scale: f32) -> Result<Vec<u8>> {
    let parsed = parse(source).map_err(|e| anyhow::anyhow!("{}", e.message))?;
    let mut eff = scale.clamp(0.25, 16.0);
    if parsed.width * eff > MAX_EXPORT_SIDE as f32 || parsed.height * eff > MAX_EXPORT_SIDE as f32 {
        eff = eff.min(MAX_EXPORT_SIDE as f32 / parsed.width.max(parsed.height));
    }
    let area = (parsed.width * eff) * (parsed.height * eff);
    if area > MAX_EXPORT_PIXELS as f32 {
        eff *= (MAX_EXPORT_PIXELS as f32 / area).sqrt();
    }
    let pw = ((parsed.width * eff).round() as u32).clamp(1, MAX_EXPORT_SIDE);
    let ph = ((parsed.height * eff).round() as u32).clamp(1, MAX_EXPORT_SIDE);
    let mut pixmap = tiny_skia::Pixmap::new(pw, ph).context("无法分配导出缓冲区")?;
    let transform =
        tiny_skia::Transform::from_scale(pw as f32 / parsed.width, ph as f32 / parsed.height);
    resvg::render(&parsed.tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().context("PNG 编码失败")
}

pub fn to_data_uri(source: &str) -> Result<String> {
    let compact = format_xml(source, 0, true).unwrap_or_else(|_| source.trim().to_owned());
    ensure!(!compact.is_empty(), "SVG 内容为空");
    let mut out = String::with_capacity(compact.len() + 48);
    out.push_str("data:image/svg+xml;charset=utf-8,");
    for ch in compact.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '"' => out.push_str("%22"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            c => out.push(c),
        }
    }
    Ok(out)
}

fn is_preserve_tag(name: &[u8]) -> bool {
    let local = name.rsplit(|&b| b == b':').next().unwrap_or(name);
    matches!(
        local,
        b"text" | b"tspan" | b"textPath" | b"style" | b"title" | b"desc"
    )
}

fn has_xml_space_preserve(e: &quick_xml::events::BytesStart<'_>) -> bool {
    e.attributes().flatten().any(|a| {
        a.key.as_ref() == b"xml:space" && a.value.trim_ascii().eq_ignore_ascii_case(b"preserve")
    })
}

pub fn format_xml(source: &str, indent: usize, minify: bool) -> Result<String> {
    let mut reader = Reader::from_str(source);
    let mut out = Vec::with_capacity(source.len());
    let mut writer = if minify {
        Writer::new(&mut out)
    } else {
        Writer::new_with_indent(&mut out, b' ', indent.clamp(1, 8))
    };
    let mut preserve_stack: Vec<bool> = Vec::new();
    let mut preserve_depth = 0usize;
    let mut buf = Vec::new();
    let mut saw_root = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                saw_root = true;
                let preserve = is_preserve_tag(e.name().as_ref()) || has_xml_space_preserve(e);
                if preserve {
                    preserve_depth += 1;
                }
                preserve_stack.push(preserve);
                writer.write_event(Event::Start(e.to_owned()))?;
            }
            Ok(Event::End(ref e)) => {
                if preserve_stack.pop() == Some(true) {
                    preserve_depth = preserve_depth.saturating_sub(1);
                }
                writer.write_event(Event::End(e.to_owned()))?;
            }
            Ok(Event::Empty(ref e)) => {
                saw_root = true;
                writer.write_event(Event::Empty(e.to_owned()))?;
            }
            Ok(Event::Text(ref e)) => {
                if preserve_depth > 0 {
                    writer.write_event(Event::Text(e.to_owned()))?;
                } else {
                    let trimmed = e.trim_ascii();
                    if !trimmed.is_empty() {
                        writer.write_event(Event::Text(BytesText::from_escaped(
                            std::str::from_utf8(trimmed).context("XML 文本编码无效")?,
                        )))?;
                    }
                }
            }
            Ok(Event::Comment(ref e)) => {
                if !minify {
                    writer.write_event(Event::Comment(e.to_owned()))?;
                }
            }
            Ok(Event::Decl(ref e)) => {
                writer.write_event(Event::Decl(e.to_owned()))?;
            }
            Ok(Event::CData(ref e)) => {
                writer.write_event(Event::CData(e.to_owned()))?;
            }
            Ok(Event::PI(ref e)) => {
                writer.write_event(Event::PI(e.to_owned()))?;
            }
            Ok(Event::DocType(ref e)) => {
                writer.write_event(Event::DocType(e.to_owned()))?;
            }
            Ok(Event::GeneralRef(ref e)) => {
                writer.write_event(Event::GeneralRef(e.to_owned()))?;
            }
            Ok(Event::Eof) => break,
            Err(e) => bail!(
                "XML / SVG 格式无效（位置 {}）：{e}",
                reader.error_position()
            ),
        }
        buf.clear();
    }
    ensure!(saw_root, "XML / SVG 内容为空");
    let mut text = String::from_utf8(out)?;
    if !minify && !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

fn find_root_svg_tag(source: &str) -> Option<(usize, usize, bool)> {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if bytes[i..].starts_with(b"<!--") {
                i = source[i + 4..].find("-->").map(|p| i + 4 + p + 3)?;
                continue;
            }
            if bytes[i..].starts_with(b"<?") {
                i = source[i + 2..].find("?>").map(|p| i + 2 + p + 2)?;
                continue;
            }
            if bytes[i..].starts_with(b"<!") {
                i = source[i + 2..].find('>').map(|p| i + 2 + p + 1)?;
                continue;
            }
            let rest = &bytes[i + 1..];
            if rest.len() >= 3
                && rest[0..3].eq_ignore_ascii_case(b"svg")
                && matches!(
                    rest.get(3).copied(),
                    Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
                )
            {
                let mut quote: Option<u8> = None;
                let mut j = i + 4;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                    } else if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        let self_closing = j > i && bytes[j - 1] == b'/';
                        return Some((i, j + 1, self_closing));
                    }
                    j += 1;
                }
                return None;
            }
        }
        i += 1;
    }
    None
}

fn root_viewbox(source: &str) -> Option<String> {
    let (start, end, _) = find_root_svg_tag(source)?;
    let tag = &source[start..end];
    let mut reader = Reader::from_str(tag);
    let mut buf = Vec::new();
    match reader.read_event_into(&mut buf).ok()? {
        Event::Start(e) | Event::Empty(e) => e.attributes().flatten().find_map(|a| {
            if a.key.as_ref().eq_ignore_ascii_case(b"viewbox") {
                String::from_utf8(a.value.into_owned()).ok()
            } else {
                None
            }
        }),
        _ => None,
    }
}

pub fn normalize_viewbox(source: &str) -> Result<(Range<usize>, String)> {
    let (_start, end, self_closing) = find_root_svg_tag(source).context("未找到 <svg> 根标签")?;
    ensure!(root_viewbox(source).is_none(), "SVG 已包含 viewBox");
    let parsed = parse(source).map_err(|e| anyhow::anyhow!("{}", e.message))?;
    let fmt = |v: f32| {
        if (v - v.round()).abs() < 1e-3 {
            format!("{}", v.round() as i64)
        } else {
            let s = format!("{v:.2}");
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    };
    let insert_at = if self_closing { end - 2 } else { end - 1 };
    let attr = format!(
        r#" viewBox="0 0 {} {}""#,
        fmt(parsed.width),
        fmt(parsed.height)
    );
    Ok((insert_at..insert_at, attr))
}

#[derive(Clone, Debug)]
pub struct OutlineItem {
    pub depth: usize,
    pub label: String,
    pub line: u32,
}

fn line_at_offset(source: &str, offset: usize) -> u32 {
    memchr::memchr_iter(b'\n', &source.as_bytes()[..offset.min(source.len())]).count() as u32
}

pub fn outline(source: &str, limit: usize) -> Vec<OutlineItem> {
    let mut reader = Reader::from_str(source);
    let mut buf = Vec::new();
    let mut items = Vec::new();
    let mut depth = 0usize;
    loop {
        if items.len() >= limit {
            break;
        }
        let pos = reader.buffer_position() as usize;
        let event = match reader.read_event_into(&mut buf) {
            Ok(ev) => ev,
            Err(_) => break,
        };
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let is_start = matches!(event, Event::Start(_));
                let tag_bytes = e.name().as_ref().to_vec();
                let local = tag_bytes
                    .rsplit(|&b| b == b':')
                    .next()
                    .unwrap_or(&tag_bytes);
                let tag = String::from_utf8_lossy(local);
                let mut id = None;
                let mut class = None;
                for attr in e.attributes().flatten() {
                    if attr.key.as_ref() == b"id" {
                        id = attr.unescape_value().ok().map(|s| s.into_owned());
                    } else if attr.key.as_ref() == b"class" {
                        class = attr.unescape_value().ok().map(|s| s.into_owned());
                    }
                }
                let interesting = matches!(
                    tag.as_ref(),
                    "svg"
                        | "g"
                        | "defs"
                        | "symbol"
                        | "use"
                        | "path"
                        | "rect"
                        | "circle"
                        | "ellipse"
                        | "line"
                        | "polyline"
                        | "polygon"
                        | "text"
                        | "image"
                        | "linearGradient"
                        | "radialGradient"
                        | "clipPath"
                        | "mask"
                        | "filter"
                );
                if interesting || id.is_some() {
                    let mut label = format!("<{tag}>");
                    if let Some(id) = id {
                        label.push_str(&format!(" #{id}"));
                    } else if let Some(class) = class {
                        let first = class.split_whitespace().next().unwrap_or("");
                        if !first.is_empty() {
                            label.push_str(&format!(" .{first}"));
                        }
                    }
                    items.push(OutlineItem {
                        depth,
                        label,
                        line: line_at_offset(source, pos),
                    });
                }
                if is_start {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    items
}

fn parse_hex_color(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('#')?;
    match hex.len() {
        3 => {
            let r = u32::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u32::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u32::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some((r << 16) | (g << 8) | b)
        }
        6 => u32::from_str_radix(hex, 16).ok(),
        8 => u32::from_str_radix(&hex[0..6], 16).ok(),
        _ => None,
    }
}

fn parse_rgb_color(s: &str) -> Option<u32> {
    let inner = s
        .strip_prefix("rgb(")
        .or_else(|| s.strip_prefix("rgba("))?
        .strip_suffix(')')?;
    let mut nums = inner
        .split([',', ' ', '/'])
        .filter(|t| !t.is_empty())
        .take(3)
        .map(|t| t.trim().parse::<u32>().ok().map(|v| v.min(255)));
    let r = nums.next()??;
    let g = nums.next()??;
    let b = nums.next()??;
    Some((r << 16) | (g << 8) | b)
}

pub fn extract_colors(source: &str, limit: usize) -> Vec<SvgColor> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?:fill|stroke|stop-color|color)\s*(?:=|:)\s*(?:['\x22])?(#[0-9a-f]{3,8}|rgba?\(\s*\d{1,3}\s*[,\s]\s*\d{1,3}\s*[,\s]\s*\d{1,3}(?:\s*[,/]\s*[0-9.]+)?\s*\))",
        )
        .unwrap()
    });
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let scan = &source[..source.floor_char_boundary(source.len().min(256 * 1024))];
    for cap in re.captures_iter(scan) {
        if out.len() >= limit {
            break;
        }
        let Some(m) = cap.get(1) else { continue };
        let raw = m.as_str();
        let lower = raw.to_ascii_lowercase();
        let Some(rgba) = parse_hex_color(&lower).or_else(|| parse_rgb_color(&lower)) else {
            continue;
        };
        if seen.insert(rgba) {
            out.push(SvgColor {
                raw: raw.to_owned(),
                rgba,
                offset: m.start(),
                len: m.len(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="80" viewBox="0 0 100 80">
  <g id="layer1">
    <rect x="0" y="0" width="100" height="80" fill="#ff0000"/>
    <circle id="dot" cx="50" cy="40" r="20" fill="#00ff00" fill-opacity="0.5"/>
  </g>
</svg>"##;

    #[test]
    fn parses_and_rasterizes_straight_bgra_without_loading_fonts() -> Result<()> {
        assert!(!has_text_element(SAMPLE));
        assert!(has_text_element("<svg><text x='0' y='10'>hi</text></svg>"));
        assert!(!has_text_element("<svg><textarea/></svg>"));
        assert!(!has_text_element("<svg><texture/></svg>"));

        let parsed = parse(SAMPLE).map_err(|e| anyhow::anyhow!("{}", e.message))?;
        assert_eq!((parsed.width, parsed.height), (100.0, 80.0));
        assert_eq!(parsed.viewbox.as_deref(), Some("0 0 100 80"));
        assert_eq!(parsed.colors.len(), 2);
        assert_eq!(parsed.colors[0].rgba, 0xff0000);
        assert_eq!(
            &SAMPLE[parsed.colors[0].offset..parsed.colors[0].offset + parsed.colors[0].len],
            "#ff0000"
        );

        let r = rasterize(
            &parsed.tree,
            RasterRequest {
                scale: 1.0,
                dpr: 1.0,
                viewport: (400.0, 400.0),
                pan: (0.0, 0.0),
            },
            &AtomicBool::new(false),
        )?;
        assert!(r.crop.is_none());
        let bytes = r.image.as_bytes(0).unwrap();
        // Top-left pixel is pure red (#ff0000), stored as BGRA (0, 0, 255, 255).
        assert_eq!(&bytes[0..4], &[0, 0, 255, 255]);

        let png = export_png(SAMPLE, 2.0)?;
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(to_data_uri(SAMPLE)?.starts_with("data:image/svg+xml;charset=utf-8,"));
        Ok(())
    }

    #[test]
    fn high_zoom_clips_to_viewport_and_bounds_texture_size() -> Result<()> {
        let large = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300" viewBox="0 0 400 300"><rect width="400" height="300" fill="#ff0000"/></svg>"##;
        let parsed = parse(large).map_err(|e| anyhow::anyhow!("{}", e.message))?;
        let r = rasterize(
            &parsed.tree,
            RasterRequest {
                scale: 8.0,
                dpr: 1.0,
                viewport: (400.0, 300.0),
                pan: (0.0, 0.0),
            },
            &AtomicBool::new(false),
        )?;
        assert!(r.crop.is_some());
        let sz = r.image.size(0);
        assert!(sz.width.0 <= MAX_TEXTURE_SIDE as i32 && sz.height.0 <= MAX_TEXTURE_SIDE as i32);
        Ok(())
    }

    #[test]
    fn sandbox_blocks_external_references_and_reports_error_line() {
        let bad = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\n  <rect>\n</svg>";
        let err = parse(bad).err().unwrap();
        assert!(err.line.is_some());

        let ext = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
            <image href="https://example.invalid/secret.png" width="20" height="20"/>
            <image href="file:///C:/Windows/System32/cmd.exe" width="20" height="20"/>
            <rect width="20" height="20" fill="#0000ff"/>
        </svg>"##;
        let parsed = parse(ext).err().is_none();
        assert!(parsed);
        let parsed = parse(ext).ok().unwrap();
        let r = rasterize(
            &parsed.tree,
            RasterRequest {
                scale: 1.0,
                dpr: 1.0,
                viewport: (100.0, 100.0),
                pan: (0.0, 0.0),
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        // Blue rect rendered (BGRA: 255, 0, 0, 255) without loading any external images.
        assert_eq!(&r.image.as_bytes(0).unwrap()[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn formats_and_minifies_svg_preserving_text_whitespace() -> Result<()> {
        let src = r#"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="20"><!-- note --><g><text>  keep   space  </text></g></svg>"#;
        let pretty = format_xml(src, 2, false)?;
        assert!(pretty.contains("\n  <g>"));
        assert!(pretty.contains("  keep   space  "));
        assert!(pretty.contains("<!-- note -->"));

        let mini = format_xml(&pretty, 2, true)?;
        assert!(!mini.contains("<!--"));
        assert!(!mini.contains('\n'));
        assert!(mini.contains("  keep   space  "));
        Ok(())
    }

    #[test]
    fn normalizes_missing_viewbox_and_extracts_outline() -> Result<()> {
        let no_vb = r#"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32"><circle id="c1"/></svg>"#;
        let (range, attr) = normalize_viewbox(no_vb)?;
        let mut updated = no_vb.to_owned();
        updated.replace_range(range, &attr);
        assert!(updated.contains(r#"viewBox="0 0 48 32""#));
        assert!(normalize_viewbox(&updated).is_err());

        let items = outline(SAMPLE, 50);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].label, "<svg>");
        assert_eq!(items[1].label, "<g> #layer1");
        assert_eq!(items[3].label, "<circle> #dot");
        assert_eq!(items[3].line, 3);
        Ok(())
    }
}
