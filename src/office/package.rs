//! Open XML reader for Word documents, slides, and shared package parts.
use super::*;
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use std::{
    collections::HashMap,
    io::{Cursor, SeekFrom},
};
use zip::ZipArchive;

pub(super) struct Package {
    zip: ZipArchive<File>,
    remaining: usize,
    image_budget: usize,
}

impl Package {
    pub(super) fn part(&mut self, name: &str, output: &Output<'_>) -> Result<Vec<u8>> {
        output.check()?;
        let mut input = self.zip.by_name(name)?;
        let advertised = input.size();
        ensure!(advertised <= self.remaining.min(32 * MIB) as u64, LIMIT);
        let mut buf = Vec::with_capacity(advertised.min(64 * 1024) as usize);
        let mut chunk = [0u8; 16 * 1024];
        loop {
            output.check()?;
            let n = input.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            ensure!((buf.len() + n) as u64 <= advertised, LIMIT);
            self.remaining -= n;
            buf.extend_from_slice(&chunk[..n]);
        }
        Ok(buf)
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.zip.index_for_name(name).is_some()
    }

    // Resolve targets relative to the owning part, strictly inside this ZIP.
    pub(super) fn relationships(
        &mut self,
        owner: &str,
        out: &Output<'_>,
    ) -> Result<HashMap<String, String>> {
        let (dir, file) = owner.rsplit_once('/').context(INVALID)?;
        let path = format!("{dir}/_rels/{file}.rels");
        let mut map = HashMap::new();
        if !self.contains(&path) {
            return Ok(map);
        }
        xml(&self.part(&path, out)?, out.cancel, |event| {
            if let Node::Start(name, e) = event
                && name == b"Relationship"
                && attr(e, b"TargetMode")? != "External"
            {
                let target = attr(e, b"Target")?;
                if let Some(path) = resolve(dir, &target) {
                    ensure!(map.len() < 8192, LIMIT);
                    map.insert(attr(e, b"Id")?, path);
                }
            }
            Ok(())
        })?;
        Ok(map)
    }

    fn picture(&mut self, name: &str, out: &mut Output<'_>) -> Result<()> {
        if self.image_budget == 0 || !name.contains("/media/") {
            return Ok(());
        }
        let size = self.zip.by_name(name)?.size();
        if size > 4 * MIB as u64 {
            return Ok(());
        }
        self.image_budget -= 1;
        let bytes = self.part(name, out)?;
        let image = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
        if matches!(
            image.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP)
        ) {
            let (w, h) = image.into_dimensions()?;
            if w.min(h) != 0
                && h <= w.saturating_mul(32)
                && w.max(h) <= 8192
                && w.saturating_mul(h) <= 8_000_000
            {
                out.push(Block::Image(bytes))?;
            } else {
                out.push(Block::Text(crate::i18n::tr("图片超出预览限制")))?;
            }
        }
        Ok(())
    }
}

fn resolve(dir: &str, raw: &str) -> Option<String> {
    if raw.contains([':', '\\', '?', '#', '\0']) || raw.len() > 512 {
        return None;
    }
    let mut fields: Vec<&str> = if raw.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for item in raw.split('/') {
        match item {
            "." | "" => (),
            ".." => {
                fields.pop()?;
            }
            _ => fields.push(item),
        }
    }
    Some(fields.join("/"))
}

pub(super) enum Node<'a> {
    Start(&'a [u8], &'a BytesStart<'a>),
    Text(&'a str),
    End(&'a [u8]),
}

pub(super) fn attr(node: &BytesStart<'_>, key: &[u8]) -> Result<String> {
    for field in node.attributes().with_checks(false) {
        let field = field?;
        if field.key.as_ref() == key {
            return Ok(field
                .decode_and_unescape_value(node.decoder())?
                .into_owned());
        }
    }
    Ok(String::new())
}

pub(super) fn xml(
    bytes: &[u8],
    cancel: &AtomicBool,
    mut consume: impl FnMut(Node<'_>) -> Result<()>,
) -> Result<()> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "操作已取消");
        match reader.read_event()? {
            Event::Start(e) => {
                depth += 1;
                ensure!(depth <= 128 && e.len() <= 256 * 1024, LIMIT);
                consume(Node::Start(e.local_name().as_ref(), &e))?;
            }
            Event::End(e) => {
                depth = depth.checked_sub(1).context(INVALID)?;
                consume(Node::End(e.local_name().as_ref()))?;
            }
            Event::Text(t) => consume(Node::Text(&t.xml_content()?))?,
            Event::CData(t) => consume(Node::Text(&t.decode()?))?,
            Event::GeneralRef(r) => {
                if let Some(ch) = r.resolve_char_ref()? {
                    consume(Node::Text(ch.encode_utf8(&mut [0; 4])))?;
                } else {
                    consume(Node::Text(
                        quick_xml::escape::resolve_xml_entity(&r.decode()?).context(INVALID)?,
                    ))?;
                }
            }
            Event::DocType(_) => bail!(INVALID),
            Event::Eof => break,
            _ => (),
        }
    }
    ensure!(depth == 0, INVALID);
    Ok(())
}

pub(super) fn read(mut file: File, out: &mut Output<'_>) -> Result<()> {
    // Bound the archive directory before the ZIP parser builds its file index.
    let size = file.metadata()?.len().min(65557);
    file.seek(SeekFrom::End(-(size as i64)))?;
    let mut tail = Vec::with_capacity(size as usize);
    file.by_ref().take(size).read_to_end(&mut tail)?;
    let end = tail
        .windows(4)
        .rposition(|v| v == b"PK\x05\x06")
        .context(INVALID)?;
    let dir = tail.get(end..end + 22).context(INVALID)?;
    ensure!(
        u16::from_le_bytes(dir[10..12].try_into()?) <= 8192
            && u32::from_le_bytes(dir[12..16].try_into()?) <= 4 * MIB as u32,
        LIMIT
    );
    file.rewind()?;
    let mut pkg = Package {
        zip: ZipArchive::new(file)?,
        remaining: 64 * MIB,
        image_budget: 32,
    };
    ensure!(pkg.zip.len() <= 8192, LIMIT);
    if pkg.contains("word/document.xml") {
        out.page("Word")?;
        content(&mut pkg, "word/document.xml", true, out)
    } else if pkg.contains("xl/workbook.xml") {
        workbook::read(&mut pkg, out)
    } else {
        let slides = slides(&mut pkg, out)?;
        ensure!(!slides.is_empty(), INVALID);
        for (index, name) in slides.iter().enumerate() {
            out.page(&format!("PowerPoint · {}", index + 1))?;
            content(&mut pkg, name, false, out)?;
        }
        Ok(())
    }
}

fn slides(pkg: &mut Package, out: &Output<'_>) -> Result<Vec<String>> {
    let mut order = Vec::new();
    let name = "ppt/presentation.xml";
    if pkg.contains(name) {
        let rel = pkg.relationships(name, out)?;
        xml(&pkg.part(name, out)?, out.cancel, |event| {
            if let Node::Start(b"sldId", e) = event
                && let Some(path) = rel.get(&attr(e, b"r:id")?)
                && path.starts_with("ppt/slides/")
            {
                ensure!(order.len() < 4096, LIMIT);
                order.push(path.clone());
            }
            Ok(())
        })?;
    }
    if order.is_empty() {
        let mut names = pkg
            .zip
            .file_names()
            .filter_map(|s| {
                let n = s
                    .strip_prefix("ppt/slides/slide")?
                    .strip_suffix(".xml")?
                    .parse::<usize>()
                    .ok()?;
                Some((n, s.to_owned()))
            })
            .collect::<Vec<_>>();
        names.sort_unstable();
        order.extend(names.into_iter().map(|(_, name)| name));
    }
    Ok(order)
}

fn content(pkg: &mut Package, name: &str, word: bool, out: &mut Output<'_>) -> Result<()> {
    let rel = pkg.relationships(name, out)?;
    let mut text = String::new();
    let mut reading = false;
    let mut heading = false;
    let mut title_shape = false;
    let mut cell = None::<String>;
    let mut row = Vec::new();
    xml(&pkg.part(name, out)?, out.cancel, |event| {
        match event {
            Node::Start(b"t", _) => reading = true,
            Node::End(b"t") => reading = false,
            Node::Text(t) if reading => {
                ensure!(text.len() + t.len() <= MIB, LIMIT);
                text.push_str(t);
            }
            Node::Start(b"tab", _) if !text.is_empty() => text.push('\t'),
            Node::Start(b"cr" | b"br", e) => {
                if word && attr(e, b"w:type")? == "page" {
                    out.paragraph(text.trim_end(), heading)?;
                    text.clear();
                    if out.pages.last().is_some_and(|p| !p.blocks.is_empty()) {
                        out.page("Word")?;
                    }
                } else {
                    text.push('\n');
                }
            }
            Node::Start(b"pStyle", e) => {
                let id = attr(e, b"w:val")?.to_lowercase();
                heading = id.starts_with("heading") || id == "title" || id.starts_with("标题");
            }
            Node::Start(b"ph", e) => {
                title_shape = matches!(attr(e, b"type")?.as_str(), "title" | "ctrTitle")
            }
            Node::End(b"sp") => title_shape = false,
            Node::Start(b"tc", _) => cell = Some(String::new()),
            Node::End(b"tc") => {
                let value = cell.take().unwrap_or_default();
                row.push(clipped(value.trim_end(), 1024));
                ensure!(row.len() <= 1024, LIMIT);
            }
            Node::End(b"tr") => out.row(std::mem::take(&mut row))?,
            Node::End(b"p") => {
                if let Some(value) = cell.as_mut() {
                    if !value.is_empty() {
                        value.push('\n');
                    }
                    if value.len() < 1024 {
                        value.push_str(text.trim_end());
                    }
                } else if !text.trim().is_empty() {
                    out.paragraph(text.trim_end(), heading || title_shape)?;
                }
                text.clear();
                heading = false;
            }
            Node::Start(b"blip", e) => {
                if let Some(path) = rel.get(&attr(e, b"r:embed")?) {
                    // A damaged or unsupported image must not hide the body.
                    if let Err(error) = pkg.picture(path, out)
                        && error.to_string() == LIMIT
                    {
                        return Err(error);
                    }
                }
            }
            _ => (),
        }
        Ok(())
    })
}
