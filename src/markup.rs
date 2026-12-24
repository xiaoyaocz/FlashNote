//! Safe local Markdown for GPUI TextView, printing and export.
//! Never resolve a URL as a file path, and never hand raw document HTML to a renderer.
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use markdown::{ParseOptions, mdast::Node};
use percent_encoding::percent_decode_str;
use pulldown_cmark::{Event, Options, Parser, Tag, html};
use resvg::{tiny_skia, usvg};
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{Cursor, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempDir};
use url::Url;
use uuid::Uuid;

const MAX_ASSET: usize = 12 * 1024 * 1024;
const MAX_PREVIEW: usize = 24 * 1024 * 1024;
const MAX_PIXELS: u64 = 16_777_216;
const PNG_PREFIX: &str = "data:image/png;base64,";

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes directory junctions and placeholders backed by other providers.
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn check_component(s: &str) -> Result<()> {
    let stem = s.split('.').next().unwrap_or("").trim().to_uppercase();
    ensure!(
        !s.ends_with([' ', '.'])
            && !s.contains([':', '\0', '/', '\\'])
            && !s.chars().any(char::is_control)
            && !matches!(
                stem.as_str(),
                "AUX" | "CON" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
            )
            && !((stem.starts_with("LPT") || stem.starts_with("COM"))
                && stem.chars().count() == 4
                && stem.ends_with(char::is_numeric)),
        "不支持的附件路径"
    );
    Ok(())
}

/// Keep traversal lexical before touching the filesystem. A remote UNC path or
/// a junction at any level must never trigger an implicit network request.
fn note_dir<'a>(path: Option<&'a Path>, root: &Path) -> Result<&'a Path> {
    #[cfg(windows)]
    ensure!(
        matches!(
            root.components().next(),
            Some(Component::Prefix(prefix)) if matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            )
        ),
        "仅支持本机笔记目录"
    );
    ensure!(
        root.is_absolute() && !is_link(&root.symlink_metadata()?),
        "笔记目录不安全"
    );
    let parent = path.and_then(Path::parent).context("请先保存笔记")?;
    let dir = parent
        .strip_prefix(root)
        .context("图片仅限笔记库内的笔记")?;
    let mut absolute = root.to_owned();
    for component in dir.components() {
        let Component::Normal(part) = component else {
            bail!("无效笔记目录")
        };
        check_component(part.to_str().context("无效路径")?)?;
        absolute.push(part);
        let metadata = absolute.symlink_metadata()?;
        ensure!(metadata.is_dir() && !is_link(&metadata), "目录包含链接");
    }
    Ok(dir)
}

fn attachment_path(path: Option<&Path>, root: &Path, url: &str) -> Result<PathBuf> {
    let raw = url.split(['?', '#']).next().unwrap_or_default();
    let decoded = percent_decode_str(raw).decode_utf8()?.replace('\\', "/");
    ensure!(
        !decoded.starts_with('/') && !decoded.contains(':') && !decoded.is_empty(),
        "仅支持笔记库中的相对路径"
    );
    let mut relative = note_dir(path, root)?.to_owned();
    for component in Path::new(&decoded).components() {
        match component {
            Component::Normal(name) => {
                check_component(name.to_str().context("无效文件名")?)?;
                relative.push(name);
            }
            Component::CurDir => (),
            Component::ParentDir if relative.pop() => (),
            _ => bail!("图片超出了笔记库"),
        }
    }
    let mut file = root.to_owned();
    for part in relative.iter() {
        file.push(part);
        ensure!(!is_link(&file.symlink_metadata()?), "不读取链接目标");
    }
    ensure!(
        file.is_file() && file.canonicalize()?.starts_with(root.canonicalize()?),
        "不支持的图片位置"
    );
    ensure!(
        file.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| matches!(
                ext.to_lowercase().as_str(),
                "png" | "gif" | "jpg" | "jpeg" | "webp" | "bmp"
            )),
        "不支持的图片格式"
    );
    Ok(file)
}

fn image_info(bytes: &[u8]) -> Result<ImageFormat> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_ASSET,
        "单张图片最大 12 MiB"
    );
    let kind = image::guess_format(bytes)?;
    ensure!(
        matches!(
            kind,
            ImageFormat::Png
                | ImageFormat::Jpeg
                | ImageFormat::Gif
                | ImageFormat::WebP
                | ImageFormat::Bmp
        ),
        "仅支持 PNG、JPEG、GIF、WebP 和 BMP"
    );
    let (w, h) = ImageReader::with_format(Cursor::new(bytes), kind).into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && w <= 16384 && h <= 16384 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "图片像素数超出限制"
    );
    Ok(kind)
}

pub fn paste_image(data: &[u8], extension: &str, path: &Path, root: &Path) -> Result<String> {
    let dir = note_dir(Some(path), root)?;
    let format = image_info(data)?;
    let ext = extension.trim_start_matches('.').to_ascii_lowercase();
    ensure!(
        matches!(
            ext.as_str(),
            "png" | "gif" | "jpg" | "jpeg" | "webp" | "bmp"
        ) && ImageFormat::from_extension(&ext) == Some(format),
        "图片内容和扩展名不符"
    );
    let assets = root.join("assets");
    match fs::create_dir(&assets) {
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let meta = assets.symlink_metadata()?;
    ensure!(
        meta.is_dir()
            && !is_link(&meta)
            && assets.canonicalize()?.starts_with(root.canonicalize()?),
        "笔记库的 assets 目录包含链接或无法写入"
    );
    let name = format!("{}.{}", Uuid::new_v4().simple(), ext);
    let mut temp = NamedTempFile::new_in(&assets)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(assets.join(&name))?;
    let prefix = "../".repeat(dir.components().count());
    Ok(format!("![图片]({prefix}assets/{name})"))
}

fn encode_png(bytes: &[u8]) -> Result<String> {
    ensure!(bytes.len() <= MAX_ASSET, "图片过大");
    Ok(format!("{PNG_PREFIX}{}", STANDARD.encode(bytes)))
}

// Verify the file actually opened rather than trusting earlier path checks.
// This also keeps a hard-linked outside image out of an HTML/PDF export.
#[cfg(windows)]
fn verify_attachment(file: &File, root: &Path) -> Result<()> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_NAME_NORMALIZED, GetFileInformationByHandle,
        GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let handle = file.as_raw_handle();
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    ensure!(info.nNumberOfLinks == 1, "不读取硬链接附件");
    let mut path = vec![0; 32768];
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            path.as_mut_ptr(),
            path.len() as u32,
            VOLUME_NAME_DOS | FILE_NAME_NORMALIZED,
        )
    } as usize;
    ensure!(len > 0 && len < path.len(), "无法确认附件位置");
    let path = PathBuf::from(std::ffi::OsString::from_wide(&path[..len]));
    ensure!(path.starts_with(root.canonicalize()?), "图片超出了笔记库");
    Ok(())
}

fn embed_local(path: Option<&Path>, root: &Path, url: &str) -> Result<String> {
    let file = File::open(attachment_path(path, root, url)?)?;
    #[cfg(windows)]
    verify_attachment(&file, root)?;
    let mut bytes = Vec::new();
    file.take((MAX_ASSET + 1) as u64).read_to_end(&mut bytes)?;
    let kind = image_info(&bytes)?;
    // Decode a single, bounded frame and strip metadata before HTML or preview display.
    let image = ImageReader::with_format(Cursor::new(bytes), kind).decode()?;
    let small = if image.width() > 1600 || image.height() > 2000 {
        image.thumbnail(1600, 2000)
    } else {
        image
    };
    let mut png = Cursor::new(Vec::new());
    small.write_to(&mut png, ImageFormat::Png)?;
    encode_png(&png.into_inner())
}

fn drawing(text: &str, mermaid: bool, display: bool) -> Result<String> {
    ensure!(
        text.len() <= if mermaid { 8192 } else { 2048 },
        "图表或公式过长"
    );
    ensure!(text.lines().count() <= 128, "图表或公式行数过多");
    let svg = if mermaid {
        mermaid_rs_renderer::render(text)?
    } else {
        let font = latex_rust::MathFont::stix_two_math()?;
        let settings = latex_rust::SvgOptions {
            display,
            ..Default::default()
        };
        latex_rust::latex_to_svg(text, &font, &settings)?
    };
    // Do not let links, scripts, or image dependencies in a diagram reach a viewer.
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    if mermaid {
        options.fontdb = crate::svg::system_fonts();
    }
    let tree = usvg::Tree::from_str(&svg, &options)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let scale = (1600.0 / w)
        .min(1800.0 / h)
        .min(if mermaid { 1.4 } else { 1.25 });
    ensure!(scale > 0.0 && scale.is_finite(), "图表尺寸无效");
    let mut target =
        tiny_skia::Pixmap::new((w * scale).ceil() as u32 + 8, (h * scale).ceil() as u32 + 8)
            .context("无法分配图表缓冲区")?;
    target.fill(tiny_skia::Color::WHITE);
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(4.0, 4.0);
    resvg::render(&tree, transform, &mut target.as_mut());
    encode_png(&target.encode_png()?)
}

fn markdown_tree(source: &str) -> Result<Node> {
    // Use the same parser and options as GPUI, including reference definitions and math.
    let parsed = std::panic::catch_unwind(|| {
        let mut options = ParseOptions::gfm();
        options.constructs.math_text = true;
        options.constructs.math_flow = true;
        markdown::to_mdast(source, &options)
    })
    .map_err(|_| anyhow!("Markdown 结构过于复杂"))?;
    parsed.map_err(|e| anyhow!(e.to_string()))
}

fn safe_link(s: &str) -> bool {
    !s.contains(['\\', '\0'])
        && !s.chars().any(char::is_control)
        && (s.starts_with('#')
            || Url::parse(s).is_ok_and(|u| {
                matches!(u.scheme(), "https" | "http" | "mailto")
                    && u.username().is_empty()
                    && u.password().is_none()
            }))
}

fn flatten(node: &Node) -> Vec<&Node> {
    let mut todo = vec![node];
    let mut out = Vec::new();
    while let Some(node) = todo.pop() {
        out.push(node);
        if let Some(children) = node.children() {
            todo.extend(children.iter().rev());
        }
    }
    out
}

// Use character references instead of backslashes to keep a replacement from creating
// new inline markup when adjacent to the next token, including reference-style links.
fn literal(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    for c in value.chars() {
        if c.is_ascii_punctuation() {
            result.push_str(&format!("&#{};", c as u32));
        } else {
            result.push(c);
        }
    }
    result
}

struct Render<'a> {
    mapping: crate::presentation::SourceMap,
    path: Option<&'a Path>,
    root: &'a Path,
    assets: HashMap<String, String>,
    generated: std::collections::HashSet<[u8; 32]>,
    diagrams: usize,
}

fn digest(content: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(content.as_bytes()).into()
}

impl Render<'_> {
    fn image(&mut self, alt: &str, uri: &str) -> String {
        let alt = literal(
            &alt.chars()
                .take(160)
                .collect::<String>()
                .replace(['\r', '\n'], " "),
        );
        if let Ok(url) = Url::parse(uri)
            && matches!(url.scheme(), "http" | "https")
            && safe_link(uri)
        {
            return format!("[远程图片未加载 · {alt} ↗](<{}>)", url.as_str());
        }
        if !self.assets.contains_key(uri) {
            if self.assets.len() >= 80 {
                return "〔图片过多，已暂停加载〕".into();
            }
            let Ok(encoded) = embed_local(self.path, self.root, uri) else {
                return format!("〔图片不可用 · {alt}〕");
            };
            self.generated.insert(digest(&encoded));
            self.assets.insert(uri.to_owned(), encoded);
        }
        format!("![{alt}]({})", self.assets[uri])
    }

    fn diagram(&mut self, text: &str, mermaid: bool, display: bool, line: usize) -> String {
        let kind = if mermaid { "Mermaid" } else { "公式" };
        self.diagrams += 1;
        if self.diagrams <= 80
            && let Ok(Ok(data)) = std::panic::catch_unwind(|| drawing(text, mermaid, display))
        {
            self.generated.insert(digest(&data));
            return format!("![{kind}]({data})");
        }
        format!("〔第 {line} 行{kind}未能渲染〕 {}", literal(text))
    }

    fn formatted(&mut self, source: &str) -> Result<String> {
        ensure!(source.len() <= MAX_PREVIEW, "文档超过预览限制，请分段导出");
        let tree = markdown_tree(source)?;
        let nodes = flatten(&tree);
        let mut refs = HashMap::new();
        for node in &nodes {
            if let Node::Definition(def) = node {
                refs.entry(def.identifier.as_str())
                    .or_insert(def.url.as_str());
            }
        }
        let mut cursor = 0;
        let mut result = String::with_capacity(source.len());
        for node in nodes {
            let Some(position) = node.position() else {
                continue;
            };
            let start = position.start.offset;
            let end = position.end.offset;
            if start < cursor {
                continue;
            }
            let replacement = match node {
                Node::Image(img) => self.image(&img.alt, &img.url),
                Node::ImageReference(img) => self.image(
                    &img.alt,
                    refs.get(img.identifier.as_str()).copied().unwrap_or(""),
                ),
                Node::Code(code)
                    if code.lang.as_deref().is_some_and(|s| {
                        s.eq_ignore_ascii_case("mermaid")
                            || s.eq_ignore_ascii_case("math")
                            || s.eq_ignore_ascii_case("latex")
                    }) =>
                {
                    self.diagram(
                        &code.value,
                        code.lang
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case("mermaid")),
                        true,
                        position.start.line,
                    )
                }
                Node::Math(math) => self.diagram(&math.value, false, true, position.start.line),
                Node::InlineMath(math) => {
                    self.diagram(&math.value, false, false, position.start.line)
                }
                Node::Html(html) => literal(&html.value),
                Node::Link(link) if !safe_link(&link.url) => literal(&node.to_string()),
                Node::Definition(def) if !safe_link(&def.url) => String::new(),
                _ => continue,
            };
            result.push_str(source.get(cursor..start).context("无效 Markdown 位置")?);
            self.mapping
                .push(start..end, result.len()..result.len() + replacement.len());
            result.push_str(&replacement);
            cursor = end;
            ensure!(
                result.len() <= MAX_PREVIEW,
                "内嵌图片超过 24 MiB，请分段导出"
            );
        }
        result.push_str(source.get(cursor..).context("无效 Markdown 位置")?);
        ensure!(result.len() <= MAX_PREVIEW, "文档超过预览限制，请分段导出");

        // A replacement could merge two previously separate constructs. Validate the
        // final syntax that GPUI actually receives, rather than relying on regexes.
        if cursor != 0 {
            let final_tree = markdown_tree(&result)?;
            ensure!(
                flatten(&final_tree).into_iter().all(|node| match node {
                    Node::Html(_)
                    | Node::ImageReference(_)
                    | Node::InlineMath(_)
                    | Node::Math(_) => false,
                    Node::Image(img) => self.generated.contains(&digest(&img.url)),
                    Node::Link(link) => safe_link(&link.url),
                    Node::Definition(def) => safe_link(&def.url),
                    _ => true,
                }),
                "为避免读取外部资源，已停用不安全的嵌套标记"
            );
        }
        Ok(result)
    }
}

fn clean(source: &str, path: Option<&Path>, root: &Path) -> Result<String> {
    clean_with_map(source, path, root).map(|pair| pair.0)
}
fn clean_with_map(
    source: &str,
    path: Option<&Path>,
    root: &Path,
) -> Result<(String, crate::presentation::SourceMap)> {
    let mut renderer = Render {
        mapping: Default::default(),
        path,
        root,
        assets: HashMap::new(),
        generated: Default::default(),
        diagrams: 0,
    };
    Ok((renderer.formatted(source)?, renderer.mapping))
}

#[cfg(test)]
pub fn preview(source: &str, path: Option<&Path>, root: &Path) -> String {
    mapped_preview(source, path, root).0
}
pub fn mapped_preview(
    source: &str,
    path: Option<&Path>,
    root: &Path,
) -> (String, crate::presentation::SourceMap) {
    clean_with_map(source, path, root).unwrap_or_else(|e| {
        let sample = source.chars().take(8192).collect::<String>();
        let excerpt = sample
            .lines()
            .map(|s| format!("    {s}"))
            .collect::<Vec<_>>()
            .join("\n");
        (format!("预览暂停 · {e}\n\n{excerpt}"), Default::default())
    })
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn document(
    source: &str,
    path: Option<&Path>,
    root: &Path,
    md: bool,
    print: bool,
) -> Result<String> {
    let mut body = String::new();
    if md {
        let formatted = clean(source, path, root)?;
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_GFM;
        let events = Parser::new_ext(&formatted, options).map(|mut event| {
            // A second parser might disagree on a construct. Recheck at the actual HTML sink.
            match &mut event {
                Event::Start(Tag::Link { dest_url, .. }) if !safe_link(dest_url) => {
                    *dest_url = "#".into();
                }
                Event::Start(Tag::Image { dest_url, .. }) if !dest_url.starts_with(PNG_PREFIX) => {
                    *dest_url = "".into();
                }
                Event::Html(data) | Event::InlineHtml(data) => return Event::Text(data.clone()),
                _ => (),
            }
            event
        });
        html::push_html(&mut body, events);
    } else {
        body = format!("<pre class=\"text\">{}</pre>", escape(source));
    }
    let title = escape(
        path.and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .unwrap_or("FlashNote"),
    );
    let style = include_str!("../assets/markdown/print.css");
    let nonce = Uuid::new_v4().simple().to_string();
    let (policies, trigger) = if print {
        (
            format!("'nonce-{nonce}'"),
            format!(
                "<script nonce=\"{nonce}\">addEventListener('load',()=>window.print());</script>"
            ),
        )
    } else {
        ("'none'".into(), String::new())
    };
    Ok(format!(
        r#"<!doctype html>
<html lang="zh-CN"><head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; script-src {policies}; base-uri 'none'; form-action 'none'">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title><style>{style}</style></head>
<body><main>{body}</main>{trigger}</body></html>"#
    ))
}

fn browser() -> Result<PathBuf> {
    for app in [
        r"Microsoft\Edge\Application\msedge.exe",
        r"Google\Chrome\Application\chrome.exe",
    ] {
        for location in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(home) = std::env::var_os(location) {
                let executable = PathBuf::from(home).join(app);
                if executable.is_absolute() && executable.is_file() {
                    return Ok(executable);
                }
            }
        }
    }
    bail!("打印与 PDF 导出需要已安装的 Microsoft Edge 或 Google Chrome。仍可导出 HTML。")
}

fn prepare_browser(markup: &str) -> Result<(TempDir, Command, Url)> {
    let temp = tempfile::Builder::new()
        .prefix("flashnote-print-")
        .tempdir()?;
    let file = temp.path().join("document.html");
    fs::write(&file, markup)?;
    let url = Url::from_file_path(&file).map_err(|_| anyhow!("无法生成本机打印预览地址"))?;
    let mut command = Command::new(browser()?);
    command
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-component-update",
        ])
        .arg(format!(
            "--user-data-dir={}",
            temp.path().join("profile").display()
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok((temp, command, url))
}

fn pdf(markup: &str, output: &mut File) -> Result<()> {
    let (temp, mut command, url) = prepare_browser(markup)?;
    let dest = temp.path().join("document.pdf");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .args(["--headless", "--no-pdf-header-footer", "--disable-gpu"])
        .arg(format!("--print-to-pdf={}", dest.display()))
        .arg(url.as_str())
        .spawn()
        .context("无法启动 PDF 导出")?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "PDF 导出失败（{status}）");
            break;
        }
        if start.elapsed() > Duration::from_secs(45) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("PDF 导出超时，已停止本次导出。");
        }
        thread::sleep(Duration::from_millis(60));
    }
    let mut generated = File::open(&dest).context("浏览器未生成 PDF 文件")?;
    let mut header = [0; 5];
    generated.read_exact(&mut header)?;
    ensure!(&header == b"%PDF-", "导出的文件不是有效 PDF");
    output.write_all(&header)?;
    std::io::copy(&mut generated, output)?;
    Ok(())
}

pub fn export(source: &str, path: Option<&Path>, root: &Path, dest: &Path) -> Result<()> {
    ensure!(
        !path.is_some_and(|p| p == dest
            || (p.exists() && dest.exists() && p.canonicalize().ok() == dest.canonicalize().ok())),
        "请勿覆盖正在编辑的原文件"
    );
    let html = document(source, path, root, true, false)?;
    let folder = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = NamedTempFile::new_in(folder)?;
    let ext = dest
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => temp.write_all(html.as_bytes())?,
        "pdf" => pdf(&html, temp.as_file_mut())?,
        _ => bail!("请选择 .html 或 .pdf 格式"),
    }
    temp.as_file().sync_all()?;
    temp.persist(dest).context("保存导出文件失败")?;
    Ok(())
}

pub fn print(source: &str, path: Option<&Path>, root: &Path, markdown: bool) -> Result<()> {
    let html = document(source, path, root, markdown, true)?;
    let (temp, mut command, url) = prepare_browser(&html)?;
    let mut child = command
        .arg(format!("--app={url}"))
        .spawn()
        .context("无法打开打印预览")?;
    // Keep assets alive while print preview is open. The editor remains usable.
    thread::spawn(move || {
        let _ = child.wait();
        drop(temp);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Result<Vec<u8>> {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(8, 6).write_to(&mut bytes, ImageFormat::Png)?;
        Ok(bytes.into_inner())
    }

    #[test]
    fn images_stay_in_the_notebook_and_export_offline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let note = root.join("个人笔记").join("12 月").join("清单.md");
        fs::create_dir_all(note.parent().unwrap())?;
        let raw = png()?;
        let image = paste_image(&raw, "PNG", &note, root)?;
        assert!(image.starts_with("![图片](../../assets/"));
        let entry = fs::read_dir(root.join("assets"))?.next().unwrap()?;
        assert_eq!(fs::read(entry.path())?, raw);
        assert!(paste_image(&raw, "jpeg", &note, root).is_err());
        assert!(paste_image(&raw, "png", Path::new("outside.md"), root).is_err());
        let md =
            format!("# 图集\n\n{image}\n\n- [x] 已存\n\n| 项目 | 数量 |\n|---|---|\n| 图 | 1 |");
        let display = preview(&md, Some(&note), root);
        assert!(display.contains(PNG_PREFIX), "{display}");
        let dest = root.join("输出.html");
        export(&md, Some(&note), root, &dest)?;
        let output = fs::read_to_string(dest)?;
        assert!(output.contains("<h1>图集</h1>"));
        assert!(output.contains("<table>"));
        assert!(output.contains("type=\"checkbox\""));
        assert!(output.contains(PNG_PREFIX));
        assert!(!output.contains("assets/"));
        assert!(!output.contains("<script"));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn image_resolver_checks_handle_and_extended_paths() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("notes");
        fs::create_dir(&root)?;
        let root = root.canonicalize()?;
        let note = root.join("测试.md");
        let raw = png()?;
        let image = paste_image(&raw, "png", &note, &root)?;
        assert!(preview(&image, Some(&note), &root).contains(PNG_PREFIX));
        let outside = dir.path().join("private.png");
        fs::write(&outside, raw)?;
        fs::hard_link(&outside, root.join("linked.png"))?;
        assert!(!preview("![](linked.png)", Some(&note), &root).contains(PNG_PREFIX));
        Ok(())
    }

    #[test]
    fn remote_raw_html_and_external_paths_remain_inert() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("notes");
        fs::create_dir_all(&root)?;
        let note = root.join("note.md");
        fs::write(dir.path().join("private.png"), png()?)?;
        let inputs = [
            "![outside](../private.png)",
            "![outside](%2e%2e%2Fprivate.png)",
            "![file](file:///private.png)",
            "<img src='https://example.org/img.png'>",
            "![x][e]\n\n[e]: https://example.org/test.png",
            "![x](https://example.org/x.png)",
            "[click](javascript:alert(1))",
            "<script>console.log(0)</script>",
            "![link](//server/shared/file.png)",
            "![icon](file.png:secret)",
            "![embedded](data:image/svg+xml,%3Csvg%3E)",
        ];
        for input in inputs {
            let output = document(input, Some(&note), &root, true, false)?;
            assert!(!output.contains("<img"), "{input} => {output}");
            assert!(!output.contains("<script"), "{input} => {output}");
            assert!(
                !output.contains("href=\"javascript:"),
                "{input} => {output}"
            );
            assert!(!output.contains(PNG_PREFIX), "{input} => {output}");
            assert!(output.contains("default-src 'none'"));
            let md = preview(input, Some(&note), &root);
            let parsed = markdown_tree(&md)?;
            assert!(
                !flatten(&parsed).iter().any(|node| matches!(
                    node,
                    Node::Image(_) | Node::ImageReference(_) | Node::Html(_)
                )),
                "{md}"
            );
        }
        let plain = document("<img src=x>", None, &root, false, true)?;
        assert!(plain.contains("&lt;img src=x&gt;"));
        assert!(plain.contains("window.print()"));
        Ok(())
    }

    #[test]
    fn local_math_and_mermaid_render_real_pixels_and_preserve_code_examples() -> Result<()> {
        let input = "# 算式\n\n$E=mc^2$\n\n$$\n\\frac{1}{2}\n$$\n\n~~~mermaid\nflowchart LR\n  A[开始] --> B[保存]\n~~~\n\n~~~rust\nlet x = \"$y$\";\n~~~";
        let output = clean(input, None, Path::new("."))?;
        assert_eq!(
            output.matches(PNG_PREFIX).count(),
            3,
            "{}",
            output.chars().take(180).collect::<String>()
        );
        assert!(output.contains("let x = \"$y$\";"));
        for part in output.split(PNG_PREFIX).skip(1) {
            let bytes = STANDARD.decode(part.split(')').next().unwrap())?;
            let image = image::load_from_memory(&bytes)?.to_rgb8();
            assert!(image.pixels().any(|px| px.0[0] < 170));
        }
        Ok(())
    }

    #[test]
    fn save_failure_does_not_replace_destination_or_source() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("original.txt");
        fs::write(&file, "original")?;
        assert!(export("new", Some(&file), dir.path(), &file).is_err());
        assert!(export("new", None, dir.path(), &file).is_err());
        assert_eq!(fs::read_to_string(file)?, "original");
        Ok(())
    }

    #[test]
    #[ignore = "integration test using installed Edge/Chrome with a temporary profile"]
    fn headless_pdf_export() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dest = dir.path().join("离线 预览.pdf");
        export(
            "# FlashNote\n\n中文文本 · $E=mc^2$",
            None,
            dir.path(),
            &dest,
        )?;
        let bytes = fs::read(&dest)?;
        assert!(bytes.starts_with(b"%PDF-") && bytes.len() > 1000);
        assert!(bytes.windows(5).any(|s| s == b"%%EOF"));
        Ok(())
    }
}
