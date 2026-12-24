//! Read-only content preview. Parse only the document streams on the background
//! worker. No COM activation, temporary extraction, external resources or macros.
use crate::preview::{Block, Page};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

mod legacy;
mod package;
#[cfg(test)]
mod tests;
mod workbook;

const MIB: usize = 1024 * 1024;
const LIMIT: &str = "Office 文件超出预览限制，请使用 HEX 模式";
const INVALID: &str = "无法读取此 Office 文档，请检查文件是否已加密或损坏";
const COLUMNS: usize = 32;
const ROWS: usize = 40;
const PAGE_BYTES: usize = 64 * 1024;

pub fn read(path: &Path, cancel: &AtomicBool) -> Result<Vec<Page>> {
    let mut output = Output {
        pages: Vec::new(),
        remaining: 8 * MIB,
        page_bytes: 0,
        cancel,
    };
    output.check()?;
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).context(INVALID)?;
    file.rewind()?;
    let result = if magic.starts_with(b"PK\x03\x04") {
        ensure!(len <= 256 * MIB as u64, LIMIT);
        package::read(file, &mut output)
    } else if magic == *b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" {
        ensure!(len <= 32 * MIB as u64, LIMIT);
        legacy::read(file, &mut output)
    } else {
        bail!(INVALID)
    };
    output.check()?;
    if let Err(error) = result {
        if error.to_string() == LIMIT {
            let page = output.pages.last_mut().context(LIMIT)?;
            if page.blocks.is_empty() && output.remaining == 8 * MIB {
                bail!(LIMIT);
            }
            page.blocks.truncate(ROWS - 1);
            page.blocks
                .push(Block::Heading(crate::i18n::tr("仅显示部分内容")));
        } else {
            return Err(error.context(INVALID));
        }
    }
    ensure!(!output.pages.is_empty(), INVALID);
    for page in &mut output.pages {
        if page.blocks.is_empty() {
            page.blocks.push(Block::Text(crate::i18n::tr("空白页")));
        }
    }
    Ok(output.pages)
}

fn clipped(s: &str, len: usize) -> String {
    if s.len() <= len {
        s.to_owned()
    } else {
        format!("{}…", &s[..s.floor_char_boundary(len)])
    }
}

// Bound not just bytes on disk but also expanded strings, null cells, page
// titles, and the number of elements the UI needs to lay out in one frame.
struct Output<'a> {
    pages: Vec<Page>,
    remaining: usize,
    page_bytes: usize,
    cancel: &'a AtomicBool,
}

impl Output<'_> {
    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::Relaxed), "操作已取消");
        Ok(())
    }

    fn page(&mut self, title: &str) -> Result<()> {
        self.check()?;
        ensure!(self.pages.len() < 512, LIMIT);
        self.pages.push(Page {
            title: clipped(title, 160),
            blocks: Vec::new(),
        });
        self.page_bytes = 0;
        Ok(())
    }

    fn push(&mut self, block: Block) -> Result<()> {
        self.check()?;
        let cost = match &block {
            Block::Heading(s) | Block::Text(s) => s.len(),
            Block::Row(v) => v.iter().map(|s| 32 + s.len()).sum(),
            Block::Image(_) => PAGE_BYTES / 2 - 64,
        } + 64;
        let bytes = match &block {
            Block::Image(bytes) => bytes.len().max(256 * 1024),
            _ => cost,
        };
        self.remaining = self.remaining.checked_sub(bytes).context(LIMIT)?;
        let page = self.pages.last().context(INVALID)?;
        if page.blocks.len() >= ROWS || self.page_bytes + cost > PAGE_BYTES {
            self.page(&page.title.clone())?;
        }
        self.page_bytes += cost;
        self.pages.last_mut().context(INVALID)?.blocks.push(block);
        Ok(())
    }

    fn paragraph(&mut self, mut text: &str, heading: bool) -> Result<()> {
        while !text.is_empty() {
            let cut = text.floor_char_boundary(text.len().min(2048));
            let part = &text[..cut];
            self.push(if heading {
                Block::Heading(part.into())
            } else {
                Block::Text(part.into())
            })?;
            text = &text[cut..];
        }
        Ok(())
    }

    fn row(&mut self, cells: Vec<String>) -> Result<()> {
        let mut iter = cells.into_iter();
        while iter.len() > 0 {
            self.push(Block::Row(iter.by_ref().take(COLUMNS).collect()))?;
        }
        Ok(())
    }
}
