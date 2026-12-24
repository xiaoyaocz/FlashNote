//! Search the original bytes, never the address and ASCII decorations.
use super::*;
use memchr::memmem::{Finder, FinderRev};

const BLOCK: u64 = 256 * 1024;

pub(super) fn parse_offset(input: &str) -> Result<Target> {
    let input = input.trim();
    if input.ends_with('%') {
        return parse_target(input);
    }
    let value = input.trim_start_matches('@').trim();
    let pos = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
    } else {
        value.parse()
    };
    Ok(Target::Offset(
        pos.context("输入字节偏移量，例如 0x20、32 或 50%")?,
    ))
}

pub(super) fn at(path: &Path, offset: u64) -> Result<(Page, Range<usize>)> {
    let page = Page::hex(path, offset, false)?;
    let range = page.hex_selection(offset);
    Ok((page, range))
}

fn pattern(input: &str) -> Result<Vec<u8>> {
    let input = input.trim();
    ensure!(input.len() <= 16 * 1024, "大文件查找文本上限为 16 KiB");
    if let Some(text) = input.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        ensure!(!text.is_empty(), "请输入查找内容");
        return Ok(text.as_bytes().to_owned());
    }
    let mut bytes = Vec::new();
    for token in input.split_whitespace() {
        let hex = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        ensure!(
            !hex.is_empty()
                && hex.len().is_multiple_of(2)
                && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "请输入完整的十六进制字节"
        );
        for i in (0..hex.len()).step_by(2) {
            bytes.push(u8::from_str_radix(&hex[i..i + 2], 16)?);
        }
    }
    ensure!(!bytes.is_empty(), "请输入查找内容");
    Ok(bytes)
}

// Partition legal match *starts*, not the input bytes. The extra bytes at the
// right edge keep cross-block matches intact in either direction.
fn scan(
    file: &mut File,
    len: u64,
    needle: &[u8],
    from: u64,
    reverse: bool,
    stop: &AtomicBool,
) -> Result<Option<u64>> {
    let width = needle.len() as u64;
    if width > len || width == 0 {
        return Ok(None);
    }
    let limit = len - width + 1;
    let pivot = from.min(limit);
    let spans = if reverse {
        [0..pivot, pivot..limit]
    } else {
        [pivot..limit, 0..pivot]
    };
    let fwd = Finder::new(needle);
    let rev = FinderRev::new(needle);
    let mut buf = Vec::new();
    for mut span in spans {
        while !span.is_empty() {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let size = (span.end - span.start).min(BLOCK);
            let start = if reverse {
                span.end -= size;
                span.end
            } else {
                span.start += size;
                span.start - size
            };
            file.seek(SeekFrom::Start(start))?;
            buf.resize((size + width - 1) as usize, 0);
            file.read_exact(&mut buf)?;
            let found = if reverse {
                rev.rfind(&buf)
            } else {
                fwd.find(&buf)
            };
            if let Some(pos) = found {
                return Ok(Some(start + pos as u64));
            }
        }
    }
    Ok(None)
}

impl Desk {
    pub(super) fn search_hex(
        &mut self,
        query: &str,
        reverse: bool,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let needle = pattern(query)?;
        let t = self.tab();
        let file = t.s.path.clone().context("文件路径不可用")?;
        let page = &t.big.as_ref().context("当前文档未分页")?.page;
        let stamp = page.stamp.clone();
        let e = t.editor.read(c);
        let range = e.selected_range();
        let cursor = e.text().offset_to_position(range.start);
        let offset = page.hex_offset(cursor.line, cursor.character);
        let from = offset + u64::from(!reverse && !range.is_empty());
        let job = self.new_job(c);
        let stop = job.stop.clone();
        self.info("正在搜索…");
        self.work(
            move || {
                Ok((|| -> Result<_> {
                    let mut input = File::open(&file)?;
                    let found = scan(&mut input, stamp.len, &needle, from, reverse, &stop)?;
                    let Some(found) = found else { return Ok(None) };
                    let (page, selection) = at(&file, found)?;
                    ensure!(
                        stamp.compatible(&page.stamp) && page.len == stamp.len,
                        "文件已变化，请先重新载入"
                    );
                    Ok(Some((page, selection, found, needle.len())))
                })())
            },
            move |d, result, w, c| {
                if !job.current(d) || d.tab().external_change {
                    return;
                }
                match result {
                    Ok(Some((page, selection, offset, width))) => {
                        let end = (offset + width as u64).min(page.end);
                        let marks = (offset..end).map(|i| page.hex_selection(i)).collect();
                        d.display_page(page, selection, w, c);
                        d.highlight(marks, c);
                        d.info(format!("{} 0x{offset:08X}", crate::i18n::tr("偏移量")));
                    }
                    Ok(None) => d.info("未找到匹配项"),
                    Err(err) => d.warn(err),
                }
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_queries_and_offsets_are_unambiguous() -> Result<()> {
        assert_eq!(pattern("4d 5A 0x00 ff10")?, b"MZ\0\xff\x10");
        assert_eq!(pattern("\"中文\"")?, "中文".as_bytes());
        for invalid in ["F", "zz", "0x", "\"\"", "4D 5", "  "] {
            assert!(pattern(invalid).is_err());
        }
        for input in ["32", "0x20", "@32", "@0X20"] {
            assert_eq!(parse_offset(input)?, Target::Offset(32));
        }
        assert_eq!(parse_offset("50%")?, Target::Percent(50.));
        Ok(())
    }

    #[test]
    fn search_crosses_blocks_and_wraps_both_ways() -> Result<()> {
        let mut f = tempfile::tempfile()?;
        let needle = b"\x00\xAB\x11\x7f";
        let len = 2 * BLOCK + 3;
        f.set_len(len)?;
        for start in [3, BLOCK - 2, len - 4] {
            f.seek(SeekFrom::Start(start))?;
            f.write_all(needle)?;
        }
        let stop = AtomicBool::new(false);
        assert_eq!(scan(&mut f, len, needle, 0, true, &stop)?, Some(len - 4));
        assert_eq!(scan(&mut f, len, needle, len, false, &stop)?, Some(3));
        assert_eq!(scan(&mut f, len, needle, 4, false, &stop)?, Some(BLOCK - 2));
        assert_eq!(
            scan(&mut f, len, needle, len - 4, true, &stop)?,
            Some(BLOCK - 2)
        );
        assert_eq!(scan(&mut f, len, b"missing", 0, false, &stop)?, None);
        stop.store(true, Ordering::Relaxed);
        assert_eq!(scan(&mut f, len, needle, 0, false, &stop)?, None);
        Ok(())
    }
}
