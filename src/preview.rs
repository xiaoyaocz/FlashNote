//! Read-only previews share the file reader's byte source. Rendering uses a
//! separate lazy queue, so a slow decoder cannot hold up saving or opening text.
use crate::app::Desk;
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{App, Context, RenderImage, Window};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub enum Block {
    Heading(String),
    Text(String),
    Row(Vec<String>),
    Image(Vec<u8>),
}
pub struct Page {
    pub title: String,
    pub blocks: Vec<Block>,
}

pub enum Content {
    Heading(String),
    Text(String),
    Row(Vec<String>),
    Picture(Arc<RenderImage>, f32),
}

// GPUI's encoded-image asset cache is application-wide and keeps every page
// until explicitly evicted. Give the active sheet sole ownership instead.
fn picture(bytes: &[u8], remaining: &mut u64) -> Option<Content> {
    let image = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let format = match image.format()? {
        f @ (image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP) => f,
        _ => return None,
    };
    let (width, height) = image.into_dimensions().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    *remaining = remaining.checked_sub(u64::from(width) * u64::from(height))?;
    let decoded = image::load_from_memory_with_format(bytes, format).ok()?;
    let mut pixels = if width.max(height) > 4096 {
        decoded.thumbnail(4096, 4096).into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    for bgra in pixels.as_chunks_mut::<4>().0 {
        bgra.swap(0, 2);
    }
    Some(Content::Picture(
        Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        height as f32 / width as f32,
    ))
}

pub struct Sheet {
    pub title: String,
    pub blocks: Vec<Content>,
    pub index: usize,
    pub total: usize,
    source: Option<Arc<Vec<Page>>>,
}

impl Sheet {
    fn release(self, c: &mut App) {
        for item in &self.blocks {
            if let Content::Picture(image, _) = item {
                c.drop_image(image.clone(), None);
            }
        }
        schedule(move || drop(self));
    }
}

fn render(
    path: &Path,
    pdf: bool,
    page: usize,
    source: Option<Arc<Vec<Page>>>,
    cancel: &AtomicBool,
) -> Result<Sheet> {
    let mut pixels = 8_000_000;
    if pdf {
        let (total, bytes) = crate::pdf::render(path, page, 1640, cancel)?;
        let picture = picture(&bytes, &mut pixels).context("无法显示 PDF 页面")?;
        return Ok(Sheet {
            title: String::new(),
            blocks: vec![picture],
            index: page,
            total,
            source: None,
        });
    }
    let pages = match source {
        Some(pages) => pages,
        None => Arc::new(crate::office::read(path, cancel)?),
    };
    ensure!(
        !pages.is_empty(),
        "无法读取此 Office 文档，请检查文件是否已加密或损坏"
    );
    let index = page.min(pages.len() - 1);
    let page = &pages[index];
    let mut blocks = Vec::new();
    for block in &page.blocks {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("已取消");
        }
        blocks.push(match block {
            Block::Heading(s) => Content::Heading(s.clone()),
            Block::Text(s) => Content::Text(s.clone()),
            Block::Row(cells) => Content::Row(cells.clone()),
            Block::Image(bytes) => picture(bytes, &mut pixels)
                .unwrap_or_else(|| Content::Text(crate::i18n::tr("图片超出预览限制"))),
        });
    }
    Ok(Sheet {
        title: page.title.clone(),
        blocks,
        index,
        total: pages.len(),
        source: Some(pages),
    })
}

// Do not retain parsed Office files for every tab. Release large string tables
// on the decoder thread, including when the tab is closed mid-request.
pub struct Viewer {
    pub kind: &'static str,
    pub page: usize,
    pub zoom: u16,
    pub sheet: Option<Sheet>,
    pub image: Option<Box<crate::image_view::ImageView>>,
    pub error: Option<String>,
    pending: Option<Arc<AtomicBool>>,
}
impl Viewer {
    pub fn new_detected(path: &Path, page: usize, detected_image: bool) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase);
        let kind = match ext.as_deref() {
            Some("pdf") => "PDF",
            Some("doc" | "docx" | "docm" | "dotx" | "dotm") => "Word",
            Some("xls" | "xlsx" | "xlsm" | "xltx" | "xltm") => "Excel",
            Some("ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "ppsm" | "potx" | "potm") => {
                "PowerPoint"
            }
            _ if detected_image || crate::image_view::is_image_extension(path) => {
                return Some(Self {
                    kind: "图片",
                    page: 0,
                    zoom: 100,
                    sheet: None,
                    image: Some(Box::default()),
                    error: None,
                    pending: None,
                });
            }
            _ => return None,
        };
        Some(Self {
            kind,
            page,
            zoom: 100,
            sheet: None,
            image: None,
            error: None,
            pending: None,
        })
    }
    pub fn is_image(&self) -> bool {
        self.image.is_some()
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    fn stop(&mut self) {
        if let Some(cancel) = self.pending.take() {
            cancel.store(true, Ordering::Release);
        }
    }
    pub fn release(&mut self, c: &mut App) {
        self.stop();
        if let Some(sheet) = self.sheet.take() {
            sheet.release(c);
        }
        if let Some(img_view) = self.image.as_mut() {
            img_view.busy = false;
            if let Some(frame) = img_view.frame.take() {
                c.drop_image(frame.image.clone(), None);
                schedule(move || drop(frame));
            }
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(not(test))]
pub(crate) fn schedule(job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: std::sync::OnceLock<async_channel::Sender<Job>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded::<Job>();
        for _ in 0..2 {
            let rx = rx.clone();
            std::thread::spawn(move || {
                while let Ok(job) = rx.recv_blocking() {
                    job()
                }
            });
        }
        tx
    });
    let _ = queue.try_send(Box::new(job));
}
#[cfg(test)]
pub(crate) fn schedule(job: impl FnOnce() + Send + 'static) {
    job()
}

impl Desk {
    pub fn focus_content(&self, w: &mut Window, c: &mut Context<Self>) {
        if self.tab().viewing() {
            self.tool_focus.focus(w, c);
        } else if !self.tab().csv.focus(w, c) {
            self.tab().editor.update(c, |e, c| e.focus(w, c));
        }
    }

    pub fn ensure_document(&mut self) {
        if self.in_settings() || !self.tab().viewing() || self.tab().loading {
            return;
        }
        let i = self.active;
        let tab = &self.tabs[i];
        let Some(viewer) = tab.viewer.as_ref() else {
            return;
        };
        if viewer.is_image() {
            if viewer.error.is_some()
                || viewer.busy()
                || viewer.image.as_ref().is_some_and(|img| img.frame.is_some())
            {
                return;
            }
            let Some(path) = tab.s.path.clone() else {
                return;
            };
            let key = tab.s.key.clone();
            let tx = self.sender.clone();
            let viewer = self.tabs[i].viewer.as_mut().unwrap();
            let token = Arc::new(AtomicBool::new(false));
            viewer.pending = Some(token.clone());
            if let Some(img) = viewer.image.as_mut() {
                img.busy = true;
            }
            schedule(move || {
                if token.load(Ordering::Acquire) {
                    return;
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::image_view::decode(&path, &token)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("无法解码此图片")));
                if token.load(Ordering::Acquire) {
                    return;
                }
                tx.post(move |d, _, c| {
                    let Some(i) = d.index(&key) else {
                        return;
                    };
                    let t = &mut d.tabs[i];
                    let Some(v) = t
                        .viewer
                        .as_mut()
                        .filter(|v| v.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &token)))
                    else {
                        return;
                    };
                    v.pending = None;
                    let Some(img_view) = v.image.as_mut() else {
                        return;
                    };
                    img_view.busy = false;
                    if let Some(old) = img_view.frame.take() {
                        c.drop_image(old.image.clone(), None);
                        schedule(move || drop(old));
                    }
                    match result {
                        Ok(frame) => {
                            img_view.frame = Some(frame);
                            img_view.rotation = 0;
                            img_view.flip_h = false;
                            v.error = None;
                        }
                        Err(e) => {
                            v.error = Some(e.to_string());
                        }
                    }
                    if i == d.active {
                        c.notify();
                    }
                });
            });
            return;
        }
        if viewer.error.is_some()
            || viewer.busy()
            || viewer
                .sheet
                .as_ref()
                .is_some_and(|sheet| sheet.index == viewer.page)
        {
            return;
        }
        let Some(path) = tab.s.path.clone() else {
            return;
        };
        let key = tab.s.key.clone();
        let tx = self.sender.clone();
        let viewer = self.tabs[i].viewer.as_mut().unwrap();
        let pdf = viewer.kind == "PDF";
        let page = viewer.page;
        let source = viewer.sheet.as_ref().and_then(|s| s.source.clone());
        let token = Arc::new(AtomicBool::new(false));
        viewer.pending = Some(token.clone());
        schedule(move || {
            if token.load(Ordering::Acquire) {
                return;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render(&path, pdf, page, source, &token)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("无法预览此文档")));
            if token.load(Ordering::Acquire) {
                return;
            }
            tx.post(move |d, _, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let t = &mut d.tabs[i];
                let Some(v) = t
                    .viewer
                    .as_mut()
                    .filter(|v| v.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &token)))
                else {
                    return;
                };
                v.pending = None;
                if let Some(old) = v.sheet.take() {
                    old.release(c);
                }
                match result {
                    Ok(sheet) => {
                        v.page = sheet.index;
                        t.s.document_page = sheet.index;
                        v.sheet = Some(sheet);
                    }
                    Err(e) => {
                        v.error = Some(e.to_string());
                    }
                }
                if i == d.active {
                    c.notify();
                }
            });
        });
    }
    pub fn document_mode(
        &mut self,
        show: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.tab().viewer.is_some() && !self.tab().loading,
            "当前文件不支持文档预览"
        );
        self.dismiss(w, c);
        let t = self.tab_mut();
        t.s.force_hex = !show;
        if !show && let Some(v) = t.viewer.as_mut() {
            v.release(c);
        }
        self.ensure_document();
        self.focus_content(w, c);
        Ok(())
    }
    pub fn document_nav(&mut self, by: i8) {
        let Some(v) = self.tab_mut().viewer.as_mut() else {
            return;
        };
        let total = v.sheet.as_ref().map_or(1, |s| s.total);
        let page = match by {
            -2 => 0,
            -1 => v.page.saturating_sub(1),
            1 => (v.page + 1).min(total - 1),
            _ => total - 1,
        };
        if page != v.page || v.error.is_some() {
            v.stop();
            v.page = page;
            v.error = None;
            self.ensure_document();
        }
    }

    pub fn image_transform(
        &mut self,
        rotate_cw: Option<bool>,
        flip_h: bool,
        c: &mut Context<Self>,
    ) {
        let key = self.tab().s.key.clone();
        let Some(v) = self.tab_mut().viewer.as_mut() else {
            return;
        };
        if v.busy() {
            return;
        }
        let Some(img_view) = v.image.as_mut() else {
            return;
        };
        let Some(frame) = img_view.frame.as_ref() else {
            return;
        };
        let src = frame.image.clone();
        let token = Arc::new(AtomicBool::new(false));
        v.pending = Some(token.clone());
        img_view.busy = true;
        let tx = self.sender.clone();
        schedule(move || {
            let result = crate::image_view::transform_bgra(&src, rotate_cw, flip_h);
            if token.load(Ordering::Acquire) {
                return;
            }
            tx.post(move |d, _, c| {
                let Some(i) = d.index(&key) else { return };
                let Some(v) = d.tabs[i]
                    .viewer
                    .as_mut()
                    .filter(|v| v.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &token)))
                else {
                    return;
                };
                v.pending = None;
                let Some(img_view) = v.image.as_mut() else {
                    return;
                };
                img_view.busy = false;
                if let Some((image, w, h)) = result
                    && let Some(frame) = img_view.frame.as_mut()
                {
                    let old = std::mem::replace(&mut frame.image, image);
                    c.drop_image(old.clone(), None);
                    schedule(move || drop(old));
                    frame.width = w;
                    frame.height = h;
                    if let Some(cw) = rotate_cw {
                        std::mem::swap(&mut frame.orig_width, &mut frame.orig_height);
                        img_view.rotation = (img_view.rotation + if cw { 1 } else { 3 }) % 4;
                    }
                    if flip_h {
                        img_view.flip_h = !img_view.flip_h;
                    }
                    img_view.canvas.clamp_pan(w as f32, h as f32, 8.0);
                }
                if i == d.active {
                    c.notify();
                }
            });
        });
        c.notify();
    }

    pub fn image_sibling(&mut self, dir: i8) {
        let Some(current) = self.tab().s.path.clone() else {
            return;
        };
        if !self.tab().viewer.as_ref().is_some_and(|v| v.is_image()) {
            return;
        }
        let key = self.tab().s.key.clone();
        let tx = self.sender.clone();
        schedule(move || {
            let next = crate::image_view::sibling_image(&current, dir);
            tx.post(move |d, w, c| {
                let Some(i) = d.index(&key) else { return };
                match next {
                    Ok(Some(path)) => {
                        let lower = path.to_string_lossy().to_lowercase();
                        if let Some(existing) = d.tabs.iter().position(|t| {
                            t.path()
                                .is_some_and(|p| p.to_string_lossy().to_lowercase() == lower)
                        }) {
                            d.focus(existing, w, c);
                            return;
                        }
                        if d.active != i {
                            return;
                        }
                        let t = &mut d.tabs[i];
                        t.release_media(c);
                        t.s.path = Some(path.clone());
                        t.s.document_page = 0;
                        t.s.force_hex = false;
                        t.s.lang = crate::text::language(&path).into();
                        t.title = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        if d.cfg.recent {
                            d.cfg.recent_files.retain(|p| p != &path);
                            d.cfg.recent_files.insert(0, path.clone());
                            d.cfg.recent_files.truncate(50);
                        }
                        d.reload(i, None, false, w, c);
                    }
                    Ok(None) => {
                        d.info("当前目录没有其他图片");
                    }
                    Err(e) => {
                        d.warn(format!("无法读取目录 · {e:#}"));
                    }
                }
                c.notify();
            });
        });
    }

    pub fn copy_active_image(&mut self, c: &mut Context<Self>) {
        let tx = self.sender.clone();
        if let Some(img) = self
            .tab()
            .viewer
            .as_ref()
            .filter(|_| self.tab().viewing())
            .and_then(|v| v.image.as_ref())
            .and_then(|iv| iv.frame.as_ref())
            .map(|f| f.image.clone())
        {
            schedule(move || {
                let result = crate::image_view::render_image_to_png(&img);
                tx.post(move |d, _, c| match result {
                    Ok(png) => {
                        let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png);
                        c.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&image));
                        d.info("已复制图片到剪贴板");
                    }
                    Err(e) => d.warn(format!("复制图片失败 · {e:#}")),
                });
            });
            return;
        }
        if self.tab().s.lang == "svg" {
            let source = self.tab().text(c);
            schedule(move || {
                let result = crate::svg::export_png(&source, 2.0);
                tx.post(move |d, _, c| match result {
                    Ok(png) => {
                        let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png);
                        c.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&image));
                        d.info("已复制图片到剪贴板");
                    }
                    Err(e) => d.warn(format!("复制图片失败 · {e:#}")),
                });
            });
            return;
        }
        self.warn("当前文档没有可复制的图片");
    }
}
