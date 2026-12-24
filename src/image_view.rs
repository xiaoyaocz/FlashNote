//! Lightweight raster image decoding, view-only BGRA transforms, sibling
//! enumeration, and the shared pan/zoom canvas state used by image and SVG views.
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{Pixels, Point, RenderImage};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage, metadata::Orientation,
};
use std::{
    cell::Cell,
    cmp::Ordering,
    fs::{self, File},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
    time::Instant,
};

pub const MAX_IMAGE_FILE: u64 = 64 * 1024 * 1024;
pub const MAX_IMAGE_SIDE: u32 = 16_384;
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;
pub const MAX_TEXTURE_SIDE: u32 = 4_096;
pub const MAX_TEXTURE_PIXELS: u64 = 8_388_608;
pub const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;
const MAX_SIBLING_SCAN: usize = 2_000;
pub const MIN_SCALE: f32 = 0.10;
pub const MAX_SCALE: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CanvasBg {
    #[default]
    Checker,
    Light,
    Dark,
}

impl CanvasBg {
    pub fn next(self) -> Self {
        match self {
            Self::Checker => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::Checker,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Checker => "棋盘格",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum ZoomMode {
    #[default]
    Fit,
    Manual(f32),
}

pub struct CanvasState {
    pub zoom: ZoomMode,
    pub pan: (f32, f32),
    pub bg: CanvasBg,
    pub drag: Option<(Point<Pixels>, (f32, f32))>,
    pub viewport: Rc<Cell<(f32, f32)>>,
    pub dpr: Rc<Cell<f32>>,
    pub last_interaction: Instant,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            zoom: ZoomMode::Fit,
            pan: (0., 0.),
            bg: CanvasBg::Checker,
            drag: None,
            viewport: Rc::new(Cell::new((0., 0.))),
            dpr: Rc::new(Cell::new(1.)),
            last_interaction: Instant::now(),
        }
    }
}

impl CanvasState {
    pub fn fit_scale(&self, content_w: f32, content_h: f32, max_fit: f32) -> f32 {
        let (vw, vh) = self.viewport.get();
        if content_w <= 0. || content_h <= 0. || vw <= 32. || vh <= 32. {
            return 1.0;
        }
        let avail_w = (vw - 32.).max(16.);
        let avail_h = (vh - 32.).max(16.);
        (avail_w / content_w)
            .min(avail_h / content_h)
            .min(max_fit)
            .clamp(MIN_SCALE, MAX_SCALE)
    }

    pub fn effective_scale(&self, content_w: f32, content_h: f32, max_fit: f32) -> f32 {
        match self.zoom {
            ZoomMode::Fit => self.fit_scale(content_w, content_h, max_fit),
            ZoomMode::Manual(s) => s.clamp(MIN_SCALE, MAX_SCALE),
        }
    }

    pub fn zoom_step(
        &mut self,
        delta: f32,
        content_w: f32,
        content_h: f32,
        max_fit: f32,
        anchor: Option<(f32, f32)>,
    ) {
        if delta == 0. {
            return;
        }
        let old = self.effective_scale(content_w, content_h, max_fit);
        let factor = 1.15f32.powf(delta.signum());
        let next = (old * factor).clamp(MIN_SCALE, MAX_SCALE);
        if (next - old).abs() < 1e-4 {
            return;
        }
        if let Some((ax, ay)) = anchor {
            let ratio = next / old;
            self.pan.0 = ax - (ax - self.pan.0) * ratio;
            self.pan.1 = ay - (ay - self.pan.1) * ratio;
        } else {
            let ratio = next / old;
            self.pan.0 *= ratio;
            self.pan.1 *= ratio;
        }
        self.zoom = ZoomMode::Manual(next);
        self.clamp_pan(content_w, content_h, max_fit);
        self.last_interaction = Instant::now();
    }

    pub fn fit(&mut self) {
        self.zoom = ZoomMode::Fit;
        self.pan = (0., 0.);
        self.drag = None;
        self.last_interaction = Instant::now();
    }

    pub fn actual(&mut self) {
        self.zoom = ZoomMode::Manual(1.0);
        self.pan = (0., 0.);
        self.drag = None;
        self.last_interaction = Instant::now();
    }

    pub fn cycle_bg(&mut self) {
        self.bg = self.bg.next();
    }

    pub fn clamp_pan(&mut self, content_w: f32, content_h: f32, max_fit: f32) {
        let (vw, vh) = self.viewport.get();
        if vw <= 0. || vh <= 0. {
            return;
        }
        let scale = self.effective_scale(content_w, content_h, max_fit);
        let drawn_w = content_w * scale;
        let drawn_h = content_h * scale;
        let limit_x = ((drawn_w - vw) * 0.5 + vw * 0.25).max(0.);
        let limit_y = ((drawn_h - vh) * 0.5 + vh * 0.25).max(0.);
        if drawn_w <= vw {
            self.pan.0 = 0.;
        } else {
            self.pan.0 = self.pan.0.clamp(-limit_x, limit_x);
        }
        if drawn_h <= vh {
            self.pan.1 = 0.;
        } else {
            self.pan.1 = self.pan.1.clamp(-limit_y, limit_y);
        }
    }
}

pub struct ImageFrame {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub format: &'static str,
    pub color: &'static str,
    pub downsampled: bool,
    pub animated: bool,
}

#[derive(Default)]
pub struct ImageView {
    pub canvas: CanvasState,
    pub frame: Option<ImageFrame>,
    pub rotation: u8,
    pub flip_h: bool,
    pub busy: bool,
}

pub fn is_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"
            )
        })
}

fn format_label(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        _ => "图片",
    }
}

fn color_label(color: image::ColorType) -> &'static str {
    match color {
        image::ColorType::L8 => "L8",
        image::ColorType::La8 => "LA8",
        image::ColorType::Rgb8 => "RGB8",
        image::ColorType::Rgba8 => "RGBA8",
        image::ColorType::L16 => "L16",
        image::ColorType::La16 => "LA16",
        image::ColorType::Rgb16 => "RGB16",
        image::ColorType::Rgba16 => "RGBA16",
        image::ColorType::Rgb32F => "RGB32F",
        image::ColorType::Rgba32F => "RGBA32F",
        _ => "RGBA",
    }
}

fn is_animated_gif(bytes: &[u8]) -> bool {
    if bytes.len() < 14 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return false;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        let gct_size = 3usize * (1usize << ((packed & 0x07) + 1));
        pos = pos.saturating_add(gct_size);
    }
    let mut frames = 0u32;
    while pos < bytes.len() {
        match bytes[pos] {
            0x3B => break,
            0x21 => {
                pos = pos.saturating_add(2);
                while pos < bytes.len() {
                    let block_len = bytes[pos] as usize;
                    pos = pos.saturating_add(1);
                    if block_len == 0 {
                        break;
                    }
                    pos = pos.saturating_add(block_len);
                }
            }
            0x2C => {
                frames += 1;
                if frames >= 2 {
                    return true;
                }
                if pos + 10 > bytes.len() {
                    break;
                }
                let local_packed = bytes[pos + 9];
                pos += 10;
                if local_packed & 0x80 != 0 {
                    let lct_size = 3usize * (1usize << ((local_packed & 0x07) + 1));
                    pos = pos.saturating_add(lct_size);
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // LZW min code size
                while pos < bytes.len() {
                    let block_len = bytes[pos] as usize;
                    pos = pos.saturating_add(1);
                    if block_len == 0 {
                        break;
                    }
                    pos = pos.saturating_add(block_len);
                }
            }
            _ => break,
        }
    }
    false
}

fn is_animated_webp(bytes: &[u8]) -> bool {
    if bytes.len() < 21 || !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return false;
    }
    if bytes.get(12..16) == Some(b"VP8X") && bytes[20] & 0x02 != 0 {
        return true;
    }
    let head = &bytes[..bytes.len().min(64)];
    head.windows(4).any(|w| w == b"ANIM")
}

fn fit_bounds(w: u32, h: u32, max_side: u32, max_pixels: u64) -> (u32, u32) {
    let mut scale = 1.0f64;
    if w > max_side || h > max_side {
        scale = scale.min(f64::from(max_side) / f64::from(w.max(h)));
    }
    let pixels = f64::from(w) * f64::from(h);
    if pixels > max_pixels as f64 {
        scale = scale.min((max_pixels as f64 / pixels).sqrt());
    }
    (
        ((f64::from(w) * scale).round() as u32).max(1),
        ((f64::from(h) * scale).round() as u32).max(1),
    )
}

pub fn rgba_to_render_image(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
}

pub fn decode(path: &Path, cancel: &AtomicBool) -> Result<ImageFrame> {
    ensure!(!cancel.load(AtomicOrdering::Acquire), "已取消");
    let file = File::open(path).context("无法打开图片文件")?;
    let len = file.metadata()?.len();
    ensure!(len > 0, "图片文件为空");
    ensure!(
        len <= MAX_IMAGE_FILE,
        "图片超过 64 MiB 预览上限，请查看 HEX"
    );
    let mut bytes = Vec::with_capacity(len.min(1024 * 1024) as usize);
    file.take(MAX_IMAGE_FILE + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_IMAGE_FILE,
        "图片超过 64 MiB 预览上限，请查看 HEX"
    );
    ensure!(!cancel.load(AtomicOrdering::Acquire), "已取消");

    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .context("无法识别图片格式")?;
    let format = reader.format().context("不支持的图片格式")?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::Gif
                | ImageFormat::WebP
                | ImageFormat::Bmp
                | ImageFormat::Ico
        ),
        "暂不支持预览此图片格式"
    );
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);

    let mut decoder = reader.into_decoder().context("图片头部损坏或超出限制")?;
    let (raw_w, raw_h) = decoder.dimensions();
    ensure!(
        raw_w > 0
            && raw_h > 0
            && raw_w <= MAX_IMAGE_SIDE
            && raw_h <= MAX_IMAGE_SIDE
            && u64::from(raw_w) * u64::from(raw_h) <= MAX_IMAGE_PIXELS,
        "图片像素数超出预览限制"
    );
    let color = color_label(decoder.color_type());
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let animated = match format {
        ImageFormat::Gif => is_animated_gif(&bytes),
        ImageFormat::WebP => is_animated_webp(&bytes),
        _ => false,
    };
    ensure!(!cancel.load(AtomicOrdering::Acquire), "已取消");

    let mut img = DynamicImage::from_decoder(decoder).context("图片解码失败，文件可能已损坏")?;
    img.apply_orientation(orientation);
    let (orig_width, orig_height) = (img.width(), img.height());
    ensure!(!cancel.load(AtomicOrdering::Acquire), "已取消");

    let downsampled = orig_width > MAX_TEXTURE_SIDE
        || orig_height > MAX_TEXTURE_SIDE
        || u64::from(orig_width) * u64::from(orig_height) > MAX_TEXTURE_PIXELS;
    let display = if downsampled {
        let (tw, th) = fit_bounds(
            orig_width,
            orig_height,
            MAX_TEXTURE_SIDE,
            MAX_TEXTURE_PIXELS,
        );
        img.resize(tw, th, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = display.into_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    ensure!(!cancel.load(AtomicOrdering::Acquire), "已取消");

    Ok(ImageFrame {
        image: rgba_to_render_image(rgba),
        width,
        height,
        orig_width,
        orig_height,
        format: format_label(format),
        color,
        downsampled,
        animated,
    })
}

/// Operate directly on BGRA pixels in `RenderImage` so we never keep a second
/// full-resolution copy in memory.
pub fn transform_bgra(
    src: &RenderImage,
    rotate_cw: Option<bool>,
    flip_h: bool,
) -> Option<(Arc<RenderImage>, u32, u32)> {
    let bytes = src.as_bytes(0)?;
    let size = src.size(0);
    let w = size.width.0.max(0) as usize;
    let h = size.height.0.max(0) as usize;
    if w == 0 || h == 0 || bytes.len() != w * h * 4 {
        return None;
    }
    let (nw, nh) = if rotate_cw.is_some() { (h, w) } else { (w, h) };
    let mut out = vec![0u8; nw * nh * 4];
    match rotate_cw {
        Some(true) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * 4;
                    let nx = h - 1 - y;
                    let ny = x;
                    let d = (ny * nw + nx) * 4;
                    out[d..d + 4].copy_from_slice(&bytes[s..s + 4]);
                }
            }
        }
        Some(false) => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * 4;
                    let nx = y;
                    let ny = w - 1 - x;
                    let d = (ny * nw + nx) * 4;
                    out[d..d + 4].copy_from_slice(&bytes[s..s + 4]);
                }
            }
        }
        None if flip_h => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * 4;
                    let d = (y * w + (w - 1 - x)) * 4;
                    out[d..d + 4].copy_from_slice(&bytes[s..s + 4]);
                }
            }
        }
        None => return None,
    }
    let buf = RgbaImage::from_raw(nw as u32, nh as u32, out)?;
    Some((
        Arc::new(RenderImage::new([image::Frame::new(buf)])),
        nw as u32,
        nh as u32,
    ))
}

pub fn render_image_to_png(src: &RenderImage) -> Result<Vec<u8>> {
    let bytes = src.as_bytes(0).context("没有可复制的图片内容")?;
    let size = src.size(0);
    let w = size.width.0.max(0) as u32;
    let h = size.height.0.max(0) as u32;
    ensure!(w > 0 && h > 0, "图片尺寸无效");
    let mut rgba = bytes.to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let img = RgbaImage::from_raw(w, h, rgba).context("图片缓冲区无效")?;
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

fn natural_cmp_ascii_ci(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while !a.is_empty() && !b.is_empty() {
        if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
            let x = a.iter().take_while(|c| c.is_ascii_digit()).count();
            let y = b.iter().take_while(|c| c.is_ascii_digit()).count();
            let mut p = &a[..x];
            let mut q = &b[..y];
            while p.first() == Some(&b'0') {
                p = &p[1..];
            }
            while q.first() == Some(&b'0') {
                q = &q[1..];
            }
            let ord = p.len().cmp(&q.len()).then_with(|| p.cmp(q));
            if !ord.is_eq() {
                return ord;
            }
            a = &a[x..];
            b = &b[y..];
        } else {
            let ord = a[0].to_ascii_lowercase().cmp(&b[0].to_ascii_lowercase());
            if !ord.is_eq() {
                return ord;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

pub fn sibling_image(current: &Path, dir: i8) -> Result<Option<PathBuf>> {
    let Some(parent) = current.parent() else {
        return Ok(None);
    };
    let mut list = Vec::new();
    for entry in fs::read_dir(parent)?.take(MAX_SIBLING_SCAN) {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if !is_image_extension(&path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.is_symlink() {
            continue;
        }
        list.push(path);
    }
    if list.len() <= 1 {
        return Ok(None);
    }
    list.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default().to_string_lossy();
        let bn = b.file_name().unwrap_or_default().to_string_lossy();
        natural_cmp_ascii_ci(&an, &bn).then_with(|| an.cmp(&bn))
    });
    let current_lower = current.to_string_lossy().replace('/', "\\").to_lowercase();
    let idx = list
        .iter()
        .position(|p| p.to_string_lossy().replace('/', "\\").to_lowercase() == current_lower)
        .unwrap_or(0);
    let len = list.len();
    let next = if dir < 0 {
        (idx + len - 1) % len
    } else {
        (idx + 1) % len
    };
    Ok(Some(list.swap_remove(next)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_sample(path: &Path, w: u32, h: u32, fmt: ImageFormat) -> Result<()> {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.put_pixel(x, y, image::Rgba([(x * 50) as u8, 120, 200, 255]));
            }
        }
        DynamicImage::ImageRgba8(img).save_with_format(path, fmt)?;
        Ok(())
    }

    #[test]
    fn decodes_supported_formats_and_transforms_bgra() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        for (ext, fmt, label) in [
            ("png", ImageFormat::Png, "PNG"),
            ("jpg", ImageFormat::Jpeg, "JPEG"),
            ("bmp", ImageFormat::Bmp, "BMP"),
            ("ico", ImageFormat::Ico, "ICO"),
        ] {
            let p = dir.path().join(format!("sample.{ext}"));
            save_sample(&p, 4, 2, fmt)?;
            let frame = decode(&p, &cancel)?;
            assert_eq!(frame.format, label);
            assert_eq!((frame.orig_width, frame.orig_height), (4, 2));
            assert!(!frame.downsampled);
        }
        // Check pixel orientation & transform on crisp PNG.
        let p = dir.path().join("rot.png");
        let mut img = RgbaImage::new(2, 1);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255])); // red
        img.put_pixel(1, 0, image::Rgba([0, 0, 255, 255])); // blue
        DynamicImage::ImageRgba8(img).save_with_format(&p, ImageFormat::Png)?;
        let frame = decode(&p, &cancel)?;
        let b = frame.image.as_bytes(0).unwrap();
        // Stored as BGRA: red is (0, 0, 255, 255)
        assert_eq!(&b[0..4], &[0, 0, 255, 255]);
        assert_eq!(&b[4..8], &[255, 0, 0, 255]);

        let (cw, nw, nh) = transform_bgra(&frame.image, Some(true), false).unwrap();
        assert_eq!((nw, nh), (1, 2));
        let cb = cw.as_bytes(0).unwrap();
        assert_eq!(&cb[0..4], &[0, 0, 255, 255]);
        assert_eq!(&cb[4..8], &[255, 0, 0, 255]);

        let (flipped, fw, fh) = transform_bgra(&frame.image, None, true).unwrap();
        assert_eq!((fw, fh), (2, 1));
        let fb = flipped.as_bytes(0).unwrap();
        assert_eq!(&fb[0..4], &[255, 0, 0, 255]);
        assert_eq!(&fb[4..8], &[0, 0, 255, 255]);

        let png = render_image_to_png(&frame.image)?;
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        Ok(())
    }

    #[test]
    fn rejects_corrupt_and_oversized_headers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        let bad = dir.path().join("bad.png");
        fs::write(&bad, b"\x89PNG\r\n\x1a\nnot-a-real-png")?;
        assert!(decode(&bad, &cancel).is_err());

        // Valid PNG signature + IHDR claiming 20000x20000 must fail before decode.
        let mut fake = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        fake.extend_from_slice(&20_000u32.to_be_bytes());
        fake.extend_from_slice(&20_000u32.to_be_bytes());
        fake.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        let huge = dir.path().join("huge.png");
        fs::write(&huge, &fake)?;
        assert!(decode(&huge, &cancel).is_err());
        Ok(())
    }

    #[test]
    fn applies_exif_orientation_when_decoding_jpeg() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = dir.path().join("orient.jpg");
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(4, 2).write_to(&mut buf, ImageFormat::Jpeg)?;
        let mut jpeg = buf.into_inner();
        // Minimal Exif APP1 segment with Orientation = 6 (90° CW).
        let exif: &[u8] = &[
            0xFF, 0xE1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0x00, 0x00, b'I', b'I', 0x2A, 0x00,
            0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00,
            0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        jpeg.splice(2..2, exif.iter().copied());
        fs::write(&p, jpeg)?;
        let frame = decode(&p, &AtomicBool::new(false))?;
        assert_eq!((frame.orig_width, frame.orig_height), (2, 4));
        Ok(())
    }

    #[test]
    fn sibling_navigation_skips_non_images_and_uses_natural_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f1 = dir.path().join("img2.png");
        let f2 = dir.path().join("img10.png");
        let f3 = dir.path().join("img1.png");
        let txt = dir.path().join("note.txt");
        fs::write(&f1, b"")?;
        fs::write(&f2, b"")?;
        fs::write(&f3, b"")?;
        fs::write(&txt, b"hello")?;
        assert_eq!(sibling_image(&f3, 1)?.as_deref(), Some(f1.as_path()));
        assert_eq!(sibling_image(&f1, 1)?.as_deref(), Some(f2.as_path()));
        assert_eq!(sibling_image(&f2, 1)?.as_deref(), Some(f3.as_path()));
        assert_eq!(sibling_image(&f3, -1)?.as_deref(), Some(f2.as_path()));
        Ok(())
    }

    #[test]
    fn animated_header_detection() {
        assert!(!is_animated_gif(b"not gif"));
        let mut gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        // Two 1x1 image descriptors
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 1, 0, 0]);
        assert!(!is_animated_gif(&gif));
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 1, 0, 0, 0x3B]);
        assert!(is_animated_gif(&gif));

        let mut webp = b"RIFF\x20\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x02\x00\x00\x00".to_vec();
        assert!(is_animated_webp(&webp));
        webp[20] = 0;
        assert!(!is_animated_webp(&webp));
    }
}
