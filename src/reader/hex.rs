//! A read-only rendering of raw bytes. Page boundaries, navigation and the
//! index stay in file coordinates regardless of how many characters we paint.
use super::{Index, Page, PageSource};
use anyhow::Result;
use std::{
    fmt::Write as _,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
    sync::{Arc, atomic::Ordering},
};

pub(super) const STRIDE: u64 = 16;
const PAGE_BYTES: u64 = 1024 * STRIDE;
const HEX: &[u8; 16] = b"0123456789ABCDEF";

// 00000000  00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F  |................|
// Every displayed character takes one byte. Only the last row can be shorter.
struct Layout {
    digits: usize,
}

impl Layout {
    fn byte_column(&self, index: usize) -> usize {
        self.digits + 2 + 3 * index + usize::from(index >= 8)
    }

    fn ascii_column(&self) -> usize {
        self.byte_column(16) + 2
    }

    fn row_size(&self) -> usize {
        self.ascii_column() + 16 + 2 // Closing bar and LF
    }

    fn render(&self, start: u64, data: &[u8]) -> Result<String> {
        let mut text = String::with_capacity(data.len().div_ceil(16) * self.row_size());
        for (row, bytes) in data.chunks(16).enumerate() {
            if row > 0 {
                text.push('\n');
            }
            let address = start + row as u64 * STRIDE;
            write!(text, "{address:0width$X}  ", width = self.digits)?;
            for i in 0..16 {
                if i == 8 {
                    text.push(' ');
                }
                if let Some(&b) = bytes.get(i) {
                    text.push(HEX[usize::from(b >> 4)] as char);
                    text.push(HEX[usize::from(b & 15)] as char);
                    text.push(' ');
                } else {
                    text.push_str("   ");
                }
            }
            text.push_str(" |");
            for &b in bytes {
                text.push(if (b' '..=b'~').contains(&b) {
                    b as char
                } else {
                    '.'
                });
            }
            text.push('|');
        }
        Ok(text)
    }
}

impl PageSource {
    pub fn hex(&mut self, offset: u64, backwards: bool) -> Result<Page> {
        let len = self.stamp.len;
        let offset = offset.min(len);
        let (start, end) = if backwards && offset > 0 {
            // An adjacent backward request uses the current page's first
            // byte as an exclusive end. EOF may fall inside the final row.
            let last = (offset - 1) / STRIDE * STRIDE;
            (
                last.saturating_sub(PAGE_BYTES - STRIDE),
                last.saturating_add(STRIDE).min(len),
            )
        } else {
            let first = offset.min(len.saturating_sub(1)) / STRIDE * STRIDE;
            (first, first.saturating_add(PAGE_BYTES).min(len))
        };
        self.file.seek(SeekFrom::Start(start))?;
        self.buf.resize((end - start) as usize, 0);
        self.file.read_exact(&mut self.buf)?;
        let layout = Layout {
            digits: if len > (1u64 << 32) { 16 } else { 8 },
        };
        Ok(Page {
            hex: true,
            start,
            end,
            len,
            text: layout.render(start, &self.buf)?,
            stamp: self.stamp.clone(),
            wraps: Vec::new(),
            wrapped_rows: Vec::new(),
            first_line: Some(start / STRIDE + 1),
        })
    }
}

impl Page {
    pub fn hex(path: &Path, offset: u64, backwards: bool) -> Result<Self> {
        PageSource::open(path)?.hex(offset, backwards)
    }

    fn hex_layout(&self) -> Layout {
        // The append watcher may have updated len since this page was drawn.
        Layout {
            digits: if self.text.as_bytes().get(8) == Some(&b' ') {
                8
            } else {
                16
            },
        }
    }

    /// Highlight both digits of a source byte after jumping to its offset.
    pub fn hex_selection(&self, offset: u64) -> Range<usize> {
        if !self.hex || self.start >= self.end {
            return 0..0;
        }
        let layout = self.hex_layout();
        let local = (offset.clamp(self.start, self.end - 1) - self.start) as usize;
        let pos = local / 16 * layout.row_size() + layout.byte_column(local % 16);
        pos..pos + 2
    }

    /// Map the cursor in either the hex pairs or ASCII column back to the
    /// original byte. The offset column denotes the first byte of its row.
    pub fn hex_offset(&self, line: u32, column: u32) -> u64 {
        if !self.hex || self.start >= self.end {
            return self.start;
        }
        let layout = self.hex_layout();
        let column = column as usize;
        let index = if column >= layout.ascii_column() {
            column - layout.ascii_column()
        } else {
            let col = column.saturating_sub(layout.byte_column(0));
            (col - usize::from(col >= 24)) / 3
        };
        let local = u64::from(line) * STRIDE + index.min(15) as u64;
        self.start + local.min(self.end - self.start - 1)
    }
}

impl Index {
    /// Hex rows are a fixed width. No indexing task or full-file scan.
    pub fn hex(len: u64) -> Arc<Self> {
        let index = Arc::new(Self {
            hex: true,
            ..Self::default()
        });
        index.refresh_hex(len);
        index
    }

    pub(super) fn refresh_hex(&self, len: u64) {
        self.lines
            .store(len.div_ceil(STRIDE).max(1), Ordering::Relaxed);
        self.progress.store(len, Ordering::Release);
        self.done.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flash_store::Encoding;
    use std::fs;

    #[test]
    fn hex_rows_retain_every_raw_byte_and_offset() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let mut bytes = (0u8..=255).collect::<Vec<_>>();
        bytes.extend_from_slice(b"\x00A\r\n\xFF");
        fs::write(file.path(), &bytes)?;
        let page = Page::hex(file.path(), 0, false)?;
        assert!(page.hex);
        assert_eq!((page.start, page.end, page.len), (0, 261, 261));
        assert_eq!(
            page.text.lines().next(),
            Some("00000000  00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F  |................|")
        );
        assert!(
            page.text
                .lines()
                .nth(2)
                .unwrap()
                .ends_with("| !\"#$%&'()*+,-./|")
        );
        let last = page.text.lines().last().unwrap();
        assert!(last.starts_with("00000100  00 41 0D 0A FF    "));
        assert!(last.ends_with("|.A...|"));
        for (i, &byte) in bytes.iter().enumerate() {
            let range = page.hex_selection(i as u64);
            assert_eq!(&page.text[range.clone()], format!("{byte:02X}"));
            let row = (i / 16) as u32;
            for offset in range {
                assert_eq!(page.hex_offset(row, (offset % 79) as u32), i as u64);
            }
            assert_eq!(page.hex_offset(row, 61 + (i % 16) as u32), i as u64);
        }
        assert_eq!(page.hex_offset(16, 0), 256);
        assert_eq!(page.hex_offset(u32::MAX, u32::MAX), 260);
        assert_eq!(page.hex_selection(u64::MAX), page.hex_selection(260));
        assert_eq!(fs::read(file.path())?, bytes);
        Ok(())
    }

    #[test]
    fn hex_paging_is_bounded_reversible_and_aligned() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let empty = Page::hex(file.path(), u64::MAX, true)?;
        assert!(empty.text.is_empty());
        assert_eq!(empty.hex_selection(0), 0..0);
        assert_eq!(empty.hex_offset(0, 0), 0);
        let n = PAGE_BYTES * 2 + 1;
        file.as_file().set_len(n)?;
        let mut src = PageSource::open(file.path())?;
        let a = src.hex(0, false)?;
        let b = src.hex(a.end, false)?;
        let c = src.hex(b.end, false)?;
        assert_eq!(a.end - a.start, PAGE_BYTES);
        assert_eq!(b.start, a.end);
        assert_eq!(b.line_at(0), Some(1025));
        assert_eq!((c.start, c.end), (n - 1, n));
        assert_eq!(c.text.lines().count(), 1);
        assert_eq!(src.hex(c.start, true)?.text, b.text);
        assert_eq!(src.hex(b.start, true)?.text, a.text);
        let tail = src.hex(u64::MAX, true)?;
        assert_eq!(tail.end, n);
        assert!(tail.end - tail.start <= PAGE_BYTES);
        assert_eq!(src.hex(tail.start, false)?.text, tail.text);
        let pos = 12345;
        let mid = src.hex(pos, false)?;
        assert_eq!(mid.start, pos / 16 * 16);
        assert_eq!(mid.hex_offset(0, mid.hex_selection(pos).start as u32), pos);
        assert_eq!(src.hex(n, false)?.start, n - 1);
        Ok(())
    }

    #[test]
    fn hex_index_handles_64bit_positions_without_file_access() -> Result<()> {
        let path = Path::new("unused");
        let enc = Encoding::Utf8;
        let n = (1u64 << 35) + 4;
        let index = Index::hex(n);
        assert!(index.done.load(Ordering::Acquire));
        let row = index.row_at(path, enc, n - 1)?.unwrap();
        assert_eq!(row, (1u64 << 31) + 1);
        assert_eq!(index.locate(path, enc, row)?, n - 4);
        assert!(index.locate(path, enc, row + 1).is_err());
        index.refresh(path, enc, n + 16);
        assert_eq!(index.locate(path, enc, row + 1)?, n + 12);
        assert_eq!(index.progress.load(Ordering::Acquire), n + 16);
        index.invalidate();
        assert_eq!(index.row_at(path, enc, 0)?, None);
        Ok(())
    }
}
