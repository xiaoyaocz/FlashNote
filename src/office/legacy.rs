//! Read native text streams from Office 97–2003 compound documents. Ignore
//! object storage, scripts and unreferenced Word text left by incremental saves.
use super::*;
use cfb::CompoundFile;

mod biff;

fn word(data: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        data.get(offset..offset + 2).context(INVALID)?.try_into()?,
    ))
}
fn dword(data: &[u8], offset: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(data.get(offset..offset + 4).context(INVALID)?.try_into()?) as usize)
}
fn wide(data: &[u8]) -> String {
    char::decode_utf16(
        data.as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes),
    )
    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect()
}
fn stream(ole: &mut CompoundFile<File>, name: &str, out: &Output<'_>) -> Result<Vec<u8>> {
    let mut s = ole.open_stream(name)?;
    ensure!(s.len() <= 24 * MIB as u64, LIMIT);
    let mut data = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        out.check()?;
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&chunk[..n]);
    }
}

pub(super) fn read(file: File, out: &mut Output<'_>) -> Result<()> {
    let mut ole = CompoundFile::open(file)?;
    ensure!(!ole.exists("EncryptedPackage"), INVALID);
    if ole.is_stream("WordDocument") {
        let main = stream(&mut ole, "WordDocument", out)?;
        ensure!(word(&main, 0)? == 0xa5ec, INVALID);
        let flags = word(&main, 10)?;
        ensure!(flags & 0x8100 == 0, INVALID);
        let table = if flags & 0x200 == 0 {
            "0Table"
        } else {
            "1Table"
        };
        let data = stream(&mut ole, table, out)?;
        doc(&main, &data, out)
    } else if ole.is_stream("PowerPoint Document") {
        presentation(&stream(&mut ole, "PowerPoint Document", out)?, out)
    } else if ole.is_stream("Workbook") || ole.is_stream("Book") {
        let name = if ole.is_stream("Workbook") {
            "Workbook"
        } else {
            "Book"
        };
        biff::read(&stream(&mut ole, name, out)?, out)
    } else {
        bail!(INVALID)
    }
}

// FibRgFcLcb97.fcClx points at the mixed compressed / UTF-16 piece table.
fn doc(main: &[u8], table: &[u8], out: &mut Output<'_>) -> Result<()> {
    let count = dword(main, 0x4c)?;
    ensure!(count <= 8 * MIB, LIMIT);
    let offset = dword(main, 0x1a2)?;
    let len = dword(main, 0x1a6)?;
    let mut clx = table.get(offset..offset + len).context(INVALID)?;
    while clx.first() == Some(&1) {
        clx = clx.get(3 + word(clx, 1)? as usize..).context(INVALID)?;
    }
    ensure!(clx.first() == Some(&2), INVALID);
    let body = clx.get(5..5 + dword(clx, 1)?).context(INVALID)?;
    let n = body.len().checked_sub(4).context(INVALID)? / 12;
    ensure!(n <= 100_000, LIMIT);
    let mut para = String::new();
    let mut field = false;
    out.page("Word")?;
    for i in 0..n {
        out.check()?;
        let start = dword(body, i * 4)?;
        if start >= count {
            break;
        }
        let end = dword(body, (i + 1) * 4)?.min(count);
        let length = end.checked_sub(start).context(INVALID)?;
        let fc = dword(body, (n + 1) * 4 + i * 8 + 2)?;
        let compressed = fc & 0x4000_0000 != 0;
        let (at, bytes) = if compressed {
            ((fc & 0x3fff_ffff) / 2, length)
        } else {
            (fc, length * 2)
        };
        let slice = main.get(at..at + bytes).context(INVALID)?;
        for chunk in slice.chunks(64 * 1024) {
            out.check()?;
            let text = if compressed {
                encoding_rs::WINDOWS_1252
                    .decode_without_bom_handling(chunk)
                    .0
                    .into_owned()
            } else {
                wide(chunk)
            };
            for ch in text.chars() {
                match ch {
                    '\u{13}' => field = true,
                    '\u{14}' | '\u{15}' => field = false,
                    _ if field => (),
                    '\r' | '\n' | '\u{0b}' | '\u{0c}' | '\u{07}' => {
                        out.paragraph(&para, false)?;
                        para.clear();
                        if ch == '\u{0c}' {
                            out.page("Word")?;
                        }
                    }
                    _ if !ch.is_control() || ch == '\t' => para.push(ch),
                    _ => (),
                }
                if para.len() > 2048 {
                    out.paragraph(&para, false)?;
                    para.clear();
                }
            }
        }
    }
    out.paragraph(&para, false)
}

#[derive(Clone, Copy)]
struct Record<'a> {
    kind: u16,
    flags: u16,
    bytes: &'a [u8],
}
fn record<'a>(input: &mut &'a [u8]) -> Result<Record<'a>> {
    let flags = word(input, 0)?;
    let kind = word(input, 2)?;
    let end = 8 + dword(input, 4)?;
    let bytes = input.get(8..end).context(INVALID)?;
    *input = &input[end..];
    Ok(Record { flags, kind, bytes })
}

fn presentation(mut data: &[u8], out: &mut Output<'_>) -> Result<()> {
    let mut slides = Vec::new();
    let mut outline = None;
    while data.len() >= 8 {
        out.check()?;
        let entry = record(&mut data)?;
        match entry.kind {
            1000 => {
                let mut document = entry.bytes;
                while document.len() >= 8 {
                    let part = record(&mut document)?;
                    if part.kind == 4080 && part.flags >> 4 == 0 {
                        outline = Some(part.bytes);
                    }
                }
            }
            1006 => {
                ensure!(slides.len() < 4096, LIMIT);
                slides.push(entry.bytes);
            }
            _ => (),
        }
    }
    if let Some(mut structure) = outline {
        let mut slide = 0;
        let mut label = false;
        while structure.len() >= 8 {
            out.check()?;
            let part = record(&mut structure)?;
            match part.kind {
                1011 => {
                    slide += 1;
                    out.page(&format!("PowerPoint · {slide}"))?;
                }
                3999 => label = matches!(dword(part.bytes, 0)?, 0 | 6),
                4000 | 4008 if slide > 0 => display(part, label, out)?,
                _ => (),
            }
        }
        if out.pages.iter().any(|p| !p.blocks.is_empty()) {
            return Ok(());
        }
        out.pages.clear();
    }
    for (i, slide) in slides.into_iter().enumerate() {
        out.page(&format!("PowerPoint · {}", i + 1))?;
        drawing(slide, 0, out)?;
    }
    Ok(())
}

fn drawing(mut data: &[u8], depth: u8, out: &mut Output<'_>) -> Result<()> {
    ensure!(depth <= 32, LIMIT);
    while data.len() >= 8 {
        out.check()?;
        let item = record(&mut data)?;
        if item.flags & 15 == 15 || item.kind == 0xf00d {
            drawing(item.bytes, depth + 1, out)?;
        } else if matches!(item.kind, 4000 | 4008) {
            display(item, false, out)?;
        }
    }
    Ok(())
}
fn display(item: Record<'_>, title: bool, out: &mut Output<'_>) -> Result<()> {
    ensure!(item.bytes.len() <= MIB, LIMIT);
    let text = if item.kind == 4000 {
        wide(item.bytes)
    } else {
        item.bytes.iter().copied().map(char::from).collect()
    };
    for line in text.split(['\r', '\u{0b}']) {
        out.paragraph(line.trim(), title)?;
    }
    Ok(())
}
