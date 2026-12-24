//! Search, replacement and navigation. CPU-heavy work runs on a snapshot.
//! A completion is valid only for the same active document, revision and job.

use anyhow::{Context as _, Result, bail, ensure};
use flash_store::{Encoding, Format};
use gpui_kit::{
    App, Context, Global, Window,
    component::input::{
        EditorState, Position, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
        RopeExt,
    },
};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs::{self, File},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    app::Desk,
    commands::{Cmd, Panel},
    reader::{self, HITS_PER_PAGE, Hit, Page},
    text::{Options, Pattern},
};

const DISPLAY_LIMIT: usize = 10_000;
const HIGHLIGHT_LIMIT: usize = 20_000;

mod hex;

#[derive(Default)]
struct SearchMarks(HashMap<String, RangeDecorationCollection>);
#[derive(Default)]
struct HitBook {
    job: Option<Job>,
    memory: Vec<Hit>,
    disk: Option<Arc<reader::Matches>>,
    page: usize,
    pending: bool,
}
impl HitBook {
    fn pages(&self) -> usize {
        self.disk
            .as_ref()
            .map_or(self.memory.len(), |m| m.count)
            .div_ceil(HITS_PER_PAGE)
            .max(1)
    }
}
impl Global for HitBook {}
impl Global for SearchMarks {}

#[derive(Debug, PartialEq)]
enum Target {
    Line(u64, u32),
    Offset(u64),
    Percent(f64),
}

fn parse_target(text: &str) -> Result<Target> {
    let text = text.trim();
    if let Some(bytes) = text.strip_prefix('@') {
        let bytes = bytes.trim();
        let value = if let Some(hex) = bytes.strip_prefix("0x") {
            u64::from_str_radix(hex, 16)
        } else {
            bytes.parse()
        };
        return Ok(Target::Offset(value.context("请输入字节位置，例如 @4096")?));
    }
    if let Some(ratio) = text.strip_suffix('%') {
        let value: f64 = ratio.trim().parse().context("请输入百分比，例如 25%")?;
        ensure!((0.0..=100.0).contains(&value), "百分比范围为 0 到 100");
        return Ok(Target::Percent(value));
    }
    let (line, col) = text
        .split_once([':', '：', ',', '，'])
        .unwrap_or((text, "1"));
    let line: u64 = line.trim().parse().context("请输入行号，例如 12:3")?;
    let col: u32 = col.trim().parse().context("请输入列号")?;
    ensure!(line > 0 && col > 0, "行号和列号从 1 开始");
    Ok(Target::Line(line, col))
}

fn file_offset(target: Target, size: u64) -> Result<u64> {
    match target {
        Target::Offset(offset) if offset <= size => Ok(offset),
        Target::Percent(p) => Ok(((size as f64 * p / 100.0) as u64).min(size)),
        _ => bail!("位置超出文件范围"),
    }
}

/// The editor uses UTF-8 bytes and LF. Interpret @offset in file bytes, including
/// BOM and CRLF, rounding down when the destination is inside a character.
fn editor_offset(
    text: &str,
    format: Format,
    source: Option<&Path>,
    target: Target,
) -> Result<usize> {
    let bytes = if let Some(path) = source {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(reader::EDIT_LIMIT + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= reader::EDIT_LIMIT,
            "文件已改变，请重新载入"
        );
        bytes
    } else {
        flash_store::encode(text, format)?
    };
    let offset = file_offset(target, bytes.len() as u64)? as usize;
    let marker = format.encoding.marker();
    let skip = if bytes.starts_with(marker) {
        marker.len()
    } else {
        0
    };
    if offset <= skip {
        return Ok(0);
    }
    let charset = format.encoding.codec();
    let mut prefix = offset;
    while prefix >= skip && offset - prefix <= 4 {
        if let Some(value) =
            charset.decode_without_bom_handling_and_without_replacement(&bytes[skip..prefix])
        {
            let normalized = flash_store::normalize(&value);
            ensure!(
                text.starts_with(normalized.as_ref()),
                "磁盘内容与编辑器不同，请重新载入"
            );
            return Ok(normalized.len());
        }
        if prefix == 0 {
            break;
        }
        prefix -= 1;
    }
    bail!("无法换算该位置，请检查文件编码")
}

fn cancelled(stop: &AtomicBool) -> Result<()> {
    ensure!(!stop.load(Ordering::Relaxed), "已取消搜索");
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Next(bool),
    Replace(bool),
    Lines,
}

#[derive(Default)]
struct Outcome {
    count: usize,
    ordinal: usize,
    marks: Vec<Range<usize>>,
    chosen: Option<Range<usize>>,
    replacement: Option<String>,
    lines: usize,
    hits: Vec<Hit>,
}

struct Selection {
    scope: Range<usize>,
    cursor: Range<usize>,
}

fn append(out: &mut String, value: &str) -> Result<()> {
    ensure!(
        out.len().saturating_add(value.len()) <= reader::EDIT_LIMIT as usize,
        "替换结果超出可编辑大小"
    );
    out.push_str(value);
    Ok(())
}

/// Expand replacement groups while retaining lookaround context and bounding
/// potentially large expansions. Literal replacement never interprets '$'.
fn expand<'a>(
    out: &mut String,
    replacement: &str,
    groups: Option<&regex::Regex>,
    mut get: impl FnMut(&str) -> Option<&'a str>,
) -> Result<()> {
    let Some(groups) = groups else {
        return append(out, replacement);
    };
    let mut start = 0;
    for m in groups.captures_iter(replacement) {
        let full = m.get(0).unwrap();
        append(out, &replacement[start..full.start()])?;
        if full.as_str() == "$$" {
            append(out, "$")?;
        } else {
            let key = m.get(1).or(m.get(2)).unwrap().as_str();
            if let Some(value) = get(key) {
                append(out, value)?;
            }
        }
        start = full.end();
    }
    append(out, &replacement[start..])
}

/// Advance in one pass even when every line is a match. The visible list
/// stays bounded, while exports contain every matching line exactly once.
struct Rows {
    start: usize,
    number: u64,
    through: Option<usize>,
    output: Option<BufWriter<tempfile::NamedTempFile>>,
}
impl Rows {
    fn new(dest: Option<&Path>) -> Result<Self> {
        let output = if let Some(path) = dest {
            ensure!(!path.try_exists()?, "导出目标已存在，请使用新文件名");
            Some(BufWriter::new(tempfile::NamedTempFile::new_in(
                path.parent().context("请选择导出位置")?,
            )?))
        } else {
            None
        };
        Ok(Self {
            start: 0,
            number: 1,
            through: None,
            output,
        })
    }
    fn add(
        &mut self,
        text: &str,
        range: &Range<usize>,
        out: &mut Outcome,
        stop: &AtomicBool,
    ) -> Result<()> {
        let mut pos = range.start;
        if let Some(end) = self.through
            && pos <= end
        {
            if range.end <= end + 1 {
                return Ok(());
            }
            pos = end + 1;
        }
        while pos < range.end || pos == range.start {
            if pos >= self.start {
                let segment = &text[self.start..pos];
                self.number += memchr::memchr_iter(b'\n', segment.as_bytes()).count() as u64;
                if let Some(j) = segment.rfind('\n') {
                    self.start += j + 1;
                }
            }
            cancelled(stop)?;
            let end = text[pos..].find('\n').map_or(text.len(), |j| pos + j);
            self.through = Some(end);
            out.lines += 1;
            if let Some(writer) = &mut self.output {
                writeln!(writer, "{}", &text[self.start..end])?;
            } else if out.hits.len() < DISPLAY_LIMIT {
                let left = text.ceil_char_boundary(pos.saturating_sub(64).max(self.start));
                let right = text.floor_char_boundary((pos + 192).min(end));
                out.hits.push(Hit {
                    offset: pos as u64,
                    line: self.number,
                    width: range.end.min(end).saturating_sub(pos),
                    excerpt: text[left..right].to_string(),
                });
            }
            if end >= range.end || end == text.len() {
                break;
            }
            self.start = end + 1;
            self.number += 1;
            pos = self.start;
        }
        Ok(())
    }
    fn finish(self, dest: Option<&Path>) -> Result<()> {
        if let (Some(writer), Some(path)) = (self.output, dest) {
            let tmp = writer.into_inner().map_err(|e| e.into_error())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(path)?;
        }
        Ok(())
    }
}

fn scan<'a>(
    text: &'a str,
    pattern: &Pattern,
    sel: Selection,
    op: Operation,
    replacement: &str,
    export: Option<&Path>,
    stop: &AtomicBool,
) -> Result<Outcome> {
    let area = text
        .get(sel.scope.clone())
        .context("选区已变化，请重新选择")?;
    let mut out = Outcome::default();
    let mut rows = Rows::new(export)?;
    let mut replace_all = String::new();
    let groups = if matches!(op, Operation::Replace(_)) && !pattern.literal {
        Some(regex::Regex::new(r"\$\$|\$\{(\w+)\}|\$(\w+)")?)
    } else {
        None
    };
    let mut last = 0;
    let mut selected = false;
    let reverse = matches!(op, Operation::Next(true));
    let mut hit = |r: Range<usize>, get: &dyn Fn(&str) -> Option<&'a str>| -> Result<()> {
        ensure!(area.get(r.clone()).is_some(), "搜索匹配切断了 UTF-8 字符");
        if out.count % 1024 == 0 {
            cancelled(stop)?;
        }
        let abs = (r.start + sel.scope.start)..(r.end + sel.scope.start);
        out.count += 1;
        if !abs.is_empty() && out.marks.len() < HIGHLIGHT_LIMIT {
            out.marks.push(abs.clone());
        }
        match op {
            Operation::Lines => rows.add(text, &abs, &mut out, stop)?,
            Operation::Replace(true) => {
                append(&mut replace_all, &area[last..r.start])?;
                expand(&mut replace_all, replacement, groups.as_ref(), get)?;
                last = r.end;
            }
            _ => {
                let take = if reverse {
                    let before = abs.end <= sel.cursor.start && abs != sel.cursor;
                    selected |= before;
                    before || !selected
                } else {
                    let current = matches!(op, Operation::Replace(false)) && abs == sel.cursor;
                    let after = current || (abs.start >= sel.cursor.end && abs != sel.cursor);
                    let take = !selected && (after || out.chosen.is_none());
                    selected |= after;
                    take
                };
                if take {
                    out.chosen = Some(abs);
                    out.ordinal = out.count;
                    if matches!(op, Operation::Replace(false)) {
                        let mut value = String::new();
                        expand(&mut value, replacement, groups.as_ref(), get)?;
                        out.replacement = Some(value);
                    }
                }
            }
        }
        Ok(())
    };
    let needs_groups = groups.is_some() && replacement.contains('$');
    if let Some(re) = &pattern.std {
        if needs_groups {
            for cap in re.captures_iter(area) {
                hit(cap.get(0).unwrap().range(), &|name| {
                    name.parse::<usize>()
                        .map_or_else(|_| cap.name(name), |n| cap.get(n))
                        .map(|m| m.as_str())
                })?;
            }
        } else {
            for m in re.find_iter(area) {
                hit(m.range(), &|_| None)?;
            }
        }
    } else if let Some(re) = &pattern.pcre {
        for cap in re.captures_iter(area.as_bytes()) {
            let cap = cap?;
            let m = cap.get(0).unwrap();
            hit(m.start()..m.end(), &|name| {
                let group = name
                    .parse::<usize>()
                    .map_or_else(|_| cap.name(name), |n| cap.get(n))?;
                area.get(group.start()..group.end())
            })?;
        }
    }
    cancelled(stop)?;
    if matches!(op, Operation::Replace(true)) && out.count > 0 {
        append(&mut replace_all, &area[last..])?;
        out.chosen = Some(sel.scope);
        out.replacement = Some(replace_all);
    }
    rows.finish(export)?;
    Ok(out)
}

#[derive(Clone)]
struct Job {
    key: String,
    generation: u64,
    revision: u64,
    stop: Arc<AtomicBool>,
}
impl Job {
    fn current(&self, d: &Desk) -> bool {
        !self.stop.load(Ordering::Acquire)
            && Arc::ptr_eq(&d.search_stop, &self.stop)
            && !d.tabs.is_empty()
            && d.tab().s.key == self.key
            && d.tab().load_id == self.generation
            && d.tab().revision == self.revision
    }
}

fn hits_status(count: usize, clipped: bool, export: bool, limited: bool) -> String {
    let mut text = if export {
        format!("已导出 {count} 行")
    } else {
        format!("已找到 {count} 个匹配行")
    };
    if limited && !export && count > DISPLAY_LIMIT {
        text.push_str("，仅显示前 10,000 行，可导出全部");
    }
    if clipped {
        text.push_str(" · 存在分片超长行，跨片正则可能不完整");
    }
    text
}

/// A soft break inserted for shaping does not exist in the original text.
/// Translate both ends separately so selecting a word never includes a
/// trailing virtual newline.
fn plain(page: &Page) -> Cow<'_, str> {
    if page.wraps.is_empty() {
        return Cow::Borrowed(&page.text);
    }
    Cow::Owned(page.extract(0..page.text.len()).unwrap())
}

/// Read before the actual byte position. A partial row at the top of a
/// paged log hides fields such as the timestamp, severity or thread id.
fn hit_page(file: &Path, enc: Encoding, hit: &Hit) -> Result<(Page, Range<usize>)> {
    let mut source = reader::PageSource::open(file)?;
    let prior = source.adjacent(enc, hit.offset, true)?;
    ensure!(prior.end == hit.offset, "定位时文件已变化，请重新查找");
    let value = plain(&prior);
    let row_start = value.rfind('\n').map_or(0, |p| p + 1);
    let context = value.rmatch_indices('\n').nth(8).map_or(0, |(p, _)| p + 1);
    // Deep inside a single physical row, keep a local prefix in view instead
    // of putting the hit many thousands of columns off the right edge.
    let budget = if value.len() - row_start > 8 * 1024 {
        64
    } else {
        16 * 1024
    };
    let min = value.ceil_char_boundary(value.len().saturating_sub(budget));
    // A preceding physical line may fill the page before a very long
    // matched line starts. Retry with only that line's bounded prefix.
    for start in [context.max(min), row_start.max(min), value.len()] {
        let caret = displayed(&prior, start..start).start;
        let offset = bookmark_offset(file, enc, &prior, caret)?;
        let mut page = source.adjacent(enc, offset, false)?;
        if page.end < hit.offset || page.end == hit.offset && hit.width > 0 {
            continue;
        }
        let prefix = &value[start..];
        let body = plain(&page);
        if !body.starts_with(prefix) {
            continue;
        }
        let end = body.floor_char_boundary((prefix.len() + hit.width).min(body.len()));
        let selection = displayed(&page, prefix.len()..end);
        page.first_line = Some(
            hit.line
                .saturating_sub(memchr::memchr_iter(b'\n', prefix.as_bytes()).count() as u64)
                .max(1),
        );
        return Ok((page, selection));
    }
    bail!("定位时文件已变化，请重新查找")
}

fn displayed(page: &Page, range: Range<usize>) -> Range<usize> {
    let mut start = range.start;
    let mut end = range.end;
    for &pos in &page.wraps {
        if start >= pos {
            start += 1;
        }
        if end > pos {
            end += 1;
        }
    }
    start..end.max(start)
}

/// Seek using logical columns rather than the artificial rows used by the
/// renderer. Very long columns advance one bounded page at a time.
fn line_column(
    file: &Path,
    enc: Encoding,
    offset: u64,
    column: u32,
    stop: &AtomicBool,
) -> Result<(Page, Range<usize>)> {
    let mut source = reader::PageSource::open(file)?;
    let mut offset = offset;
    let mut remaining = column as usize;
    loop {
        ensure!(!stop.load(Ordering::Relaxed), "索引已失效，请重新载入");
        let page = source.adjacent(enc, offset, false)?;
        let value = plain(&page);
        let first = value.split('\n').next().unwrap_or_default();
        let wanted = first.char_indices().nth(remaining).map(|(i, _)| i);
        if wanted.is_some()
            || first.len() < value.len()
            || page.end == page.len
            || page.end <= offset
        {
            let pos = wanted.unwrap_or(first.len());
            let caret = displayed(&page, pos..pos);
            return Ok((page, caret));
        }
        remaining = remaining.saturating_sub(first.chars().count());
        offset = page.end;
    }
}
fn scan_page(
    page: &Page,
    cursor: Range<usize>,
    reverse: bool,
    pattern: &Pattern,
    stop: &AtomicBool,
) -> Result<Outcome> {
    let text = plain(page);
    let at = |i: usize| i - page.wraps.partition_point(|&p| p < i);
    let mut result = scan(
        &text,
        pattern,
        Selection {
            scope: 0..text.len(),
            cursor: at(cursor.start)..at(cursor.end),
        },
        Operation::Next(reverse),
        "",
        None,
        stop,
    )?;
    if !page.wraps.is_empty() {
        result.chosen = result.chosen.map(|r| displayed(page, r));
        for mark in &mut result.marks {
            *mark = displayed(page, mark.clone());
        }
    }
    Ok(result)
}

/// Search the two halves of a line straddling adjacent pages. On a hit,
/// recenter so that a single page contains the full selection.
fn seam_hit(
    file: &Path,
    enc: Encoding,
    left: &Page,
    right: &Page,
    reverse: bool,
    pattern: &Pattern,
    stop: &AtomicBool,
) -> Result<Option<(Page, Outcome)>> {
    if left.end != right.start || left.text.ends_with('\n') {
        return Ok(None);
    }
    let before = plain(left);
    let after = plain(right);
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    let prefix = &before[start..];
    let suffix = after.split('\n').next().unwrap_or_default();
    let joined = format!("{prefix}{suffix}");
    let mut chosen = None;
    if let Some(re) = &pattern.std {
        for hit in re.find_iter(&joined) {
            if hit.start() >= prefix.len() {
                break;
            }
            if hit.end() > prefix.len() {
                chosen = Some(hit.range());
                break;
            }
        }
    }
    let Some(range) = chosen else { return Ok(None) };
    cancelled(stop)?;
    let pos = displayed(left, start + range.start..start + range.start).start;
    let offset = bookmark_offset(file, enc, left, pos)?;
    let page = Page::read(file, enc, offset, false)?;
    let text = plain(&page);
    ensure!(
        text.starts_with(&joined[range.clone()]),
        "跨页匹配超出单页处理范围，请用匹配行筛选"
    );
    let mut result = scan_page(&page, 0..0, reverse, pattern, stop)?;
    let wanted = displayed(&page, 0..range.len());
    result.chosen = Some(wanted.clone());
    result.ordinal = 1;
    if result.marks.first() != Some(&wanted) {
        result.marks.insert(0, wanted);
        result.count += 1;
    }
    Ok(Some((page, result)))
}

/// Find the next occurrence in the visible page before scanning adjacent pages.
/// The loading budget is one displayed page plus the page being searched.
fn next_page_hit(
    file: &Path,
    enc: Encoding,
    start: Page,
    selection: Range<usize>,
    reverse: bool,
    pattern: &Pattern,
    stop: &AtomicBool,
) -> Result<(Page, Outcome)> {
    let mut source = reader::PageSource::open(file)?;
    source.check(&start)?;
    let initial = scan_page(&start, selection.clone(), reverse, pattern, stop)?;
    if let Some(r) = &initial.chosen
        && *r != selection
        && if reverse {
            r.end <= selection.start
        } else {
            r.start >= selection.end
        }
    {
        return Ok((start, initial));
    }
    let mut offset = if reverse { start.start } else { start.end };
    let mut clipped = !start.wraps.is_empty();
    for wrap in [false, true] {
        let mut previous = None;
        let limit = match (reverse, wrap) {
            (true, false) => 0,
            (false, false) => start.len,
            (true, true) => start.end,
            (false, true) => start.start,
        };
        while if reverse {
            offset > limit
        } else {
            offset < limit
        } {
            cancelled(stop)?;
            let next = source.adjacent(enc, offset, reverse)?;
            let after = if reverse { next.start } else { next.end };
            if after == offset || next.text.is_empty() {
                break;
            }
            if let Some(adjacent) = previous.as_ref().or_else(|| (!wrap).then_some(&start)) {
                let (left, right) = if reverse {
                    (&next, adjacent)
                } else {
                    (adjacent, &next)
                };
                if let Some(found) = seam_hit(file, enc, left, right, reverse, pattern, stop)? {
                    return Ok(found);
                }
            }
            clipped |= !next.wraps.is_empty();
            let cursor = if reverse { next.text.len() } else { 0 };
            let result = scan_page(&next, cursor..cursor, reverse, pattern, stop)?;
            if result.count > 0 {
                return Ok((next, result));
            }
            offset = after;
            previous = Some(next);
        }
        offset = if reverse { start.len } else { 0 };
    }
    if initial.count == 0 && clipped && !pattern.literal {
        bail!("当前分片内未命中正则，超长行可能跨片，请用匹配行筛选");
    }
    ensure!(initial.count > 0, "未找到匹配项");
    Ok((start, initial))
}

impl Desk {
    fn reveal_match(e: &mut EditorState, range: Range<usize>, c: &mut Context<EditorState>) {
        let position = e.text().offset_to_position(range.start);
        e.unfold_at(position, c);
        e.set_selected_range(range.clone(), c);
        if let Some(height) = e.line_height() {
            let line = f64::from(f32::from(height)).max(1.);
            let view = f64::from(f32::from(e.input_bounds().size.height));
            let margin = (view / (3. * line)).floor().clamp(0., 8.) as usize;
            let row = e.display_map().offset_to_display_row(range.start, false);
            e.set_scroll_y_f64(-(row.saturating_sub(margin) as f64 * line), c);
        }
    }
    pub fn hits_page(&self, c: &App) -> usize {
        c.try_global::<HitBook>().map_or(1, |book| book.page + 1)
    }
    pub fn hits_pages(&self, c: &App) -> usize {
        c.try_global::<HitBook>().map_or(1, HitBook::pages)
    }
    pub fn turn_hits(&mut self, step: i8, c: &mut Context<Self>) {
        let book = c.default_global::<HitBook>();
        let Some(job) = book.job.clone() else { return };
        if !job.current(self) {
            self.warn("搜索结果已变化，请重新查找");
            return;
        }
        if book.pending {
            return;
        }
        let max = book.pages() - 1;
        let page = match step {
            -2 => 0,
            2 => max,
            step => book.page.saturating_add_signed(step as isize).min(max),
        };
        if page == book.page {
            return;
        }
        if let Some(matches) = book.disk.clone() {
            book.pending = true;
            self.work(
                move || Ok(matches.page(page)),
                move |d, result, _, c| {
                    if !job.current(d) || d.panel != Panel::Results {
                        return;
                    }
                    let book = c.default_global::<HitBook>();
                    book.pending = false;
                    match result {
                        Ok(hits) => {
                            book.page = page;
                            d.results = hits;
                        }
                        Err(e) => d.warn(format!("读取匹配行失败 · {e:#}")),
                    }
                },
            );
        } else {
            let start = page * HITS_PER_PAGE;
            self.results =
                book.memory[start..(start + HITS_PER_PAGE).min(book.memory.len())].to_vec();
            book.page = page;
        }
        c.notify();
    }
    pub fn clear_find(&mut self, c: &mut Context<Self>) {
        self.search_stop.store(true, Ordering::Release);
        *c.default_global::<HitBook>() = HitBook::default();
        let marks = std::mem::take(&mut c.default_global::<SearchMarks>().0);
        for layer in marks.into_values() {
            layer.dispose(c);
        }
    }

    fn new_job(&mut self, c: &mut Context<Self>) -> Job {
        self.clear_find(c);
        self.search_stop = Arc::default();
        Job {
            key: self.tab().s.key.clone(),
            generation: self.tab().load_id,
            revision: self.tab().revision,
            stop: self.search_stop.clone(),
        }
    }

    fn highlight(&self, marks: Vec<Range<usize>>, c: &mut Context<Self>) {
        if marks.is_empty() {
            return;
        }
        let ranges = marks
            .into_iter()
            .map(|r| {
                RangeDecoration::new(r)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(gpui_kit::rgba(0xdca12255).into())
            })
            .collect();
        let group = self
            .tab()
            .editor
            .update(c, |e, c| e.create_range_decorations_collection(ranges, c));
        let key = self.tab().s.key.clone();
        if let Some(old) = c.default_global::<SearchMarks>().0.insert(key, group) {
            old.dispose(c);
        }
    }

    fn search_source(
        &mut self,
        op: Operation,
        dest: Option<PathBuf>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let mut query = self.field("find", c);
        let cursor = self.tab().editor.read(c).selected_range();
        if query.is_empty() && !cursor.is_empty() && cursor.len() <= 4096 {
            query = if let Some(r) = &self.tab().big {
                r.page.extract(cursor.clone()).context("选区已变化")?
            } else {
                self.tab().editor.read(c).selected_value().to_string()
            };
            self.put("find", query.clone(), w, c);
        }
        if query.is_empty() {
            self.panel = Panel::Find;
            self.focus_field("find", w, c);
            bail!("请输入查找内容");
        }
        if self.tab().hex() {
            let Operation::Next(reverse) = op else {
                bail!("HEX 模式仅支持按字节查找");
            };
            return self.search_hex(&query, reverse, c);
        }
        let mut opts = self.search;
        let replacing = matches!(op, Operation::Replace(_));
        ensure!(
            !replacing || self.tab().writable(),
            "当前文档只读，可导出匹配行"
        );
        let filter = matches!(op, Operation::Lines);
        let export = dest.is_some();
        let big = self.tab().big.is_some();
        // The large-file find bar has no selection-only toggle. Never
        // inherit a hidden selection constraint from an ordinary tab.
        if big {
            opts.selection = false;
        }
        ensure!(
            !big || !opts.pcre || !opts.regex,
            "大文件不支持 PCRE2，请改用普通正则"
        );
        ensure!(
            !big || opts.regex || !query.contains(['\n', '\r']),
            "大文件请逐行搜索"
        );
        ensure!(
            !big || opts.regex || query.len() <= 16 * 1024,
            "大文件查找文本上限为 16 KiB"
        );
        ensure!(
            !big || !self.tab().external_change,
            "文件已变化，请先重新载入"
        );
        let text = self.tab().editor.read(c).text().clone();
        let scope = if opts.selection {
            let range = self
                .scope
                .clone()
                .or_else(|| (!cursor.is_empty()).then(|| cursor.clone()))
                .context("请先选中搜索范围")?;
            ensure!(
                !range.is_empty() && range.end <= text.len(),
                "选区已变化，请重新选择"
            );
            self.scope = Some(range.clone());
            range
        } else {
            0..text.len()
        };
        let job = self.new_job(c);
        let stop = job.stop.clone();
        if filter && !export {
            self.results.clear();
            self.panel = Panel::Results;
        }
        self.info(if export {
            "正在导出匹配行…"
        } else {
            "正在搜索…"
        });
        if big && !opts.selection {
            let reader = self.tab().big.as_ref().unwrap();
            let file = self.tab().s.path.clone().context("文件路径不可用")?;
            let enc = self.tab().format.encoding;
            match op {
                Operation::Lines => {
                    let prior = reader.page.stamp.clone();
                    let task = reader::Search {
                        file,
                        enc,
                        opts: Options {
                            pcre: false,
                            ..opts
                        },
                        query,
                        stop,
                        export: dest,
                    };
                    let tx = self.sender.clone();
                    let source = job.clone();
                    self.work(
                        move || {
                            let unchanged = prior.check(&task.file).and_then(|change| {
                                ensure!(
                                    matches!(
                                        change,
                                        reader::Change::Stable | reader::Change::Appended(_)
                                    ),
                                    "文件已改写，请重新载入"
                                );
                                Ok(())
                            });
                            Ok(unchanged.and_then(|_| {
                                task.indexed(move |batch| {
                                    let stamp = source.clone();
                                    tx.post(move |d, _, _| {
                                        if stamp.current(d) && d.panel == Panel::Results {
                                            d.results.extend(batch);
                                            d.info(format!(
                                                "已找到 {} 个匹配行 · 继续搜索…",
                                                d.results.len()
                                            ));
                                        }
                                    });
                                })
                            }))
                        },
                        move |d, result, _, c| {
                            if !job.current(d) {
                                return;
                            }
                            match result {
                                Ok(found) => {
                                    d.info(hits_status(
                                        found.count,
                                        found.clipped && opts.regex,
                                        export,
                                        false,
                                    ));
                                    if !export {
                                        *c.default_global::<HitBook>() = HitBook {
                                            job: Some(job),
                                            disk: Some(Arc::new(found)),
                                            ..Default::default()
                                        };
                                    }
                                }
                                Err(e) => d.warn(format!("{e:#}")),
                            }
                        },
                    );
                }
                Operation::Next(reverse) => {
                    let page = reader.page.clone();
                    let index = reader.index.clone();
                    self.work(
                        move || {
                            Ok(Pattern::new(&query, opts).and_then(|pat| {
                                let (mut page, out) =
                                    next_page_hit(&file, enc, page, cursor, reverse, &pat, &stop)?;
                                if page.first_line.is_none() {
                                    page.first_line = index.row_at(&file, enc, page.start)?;
                                }
                                Ok((page, out))
                            }))
                        },
                        move |d, result, w, c| {
                            if !job.current(d) {
                                return;
                            }
                            match result {
                                Ok((page, out)) => {
                                    if let Some(r) = d.tab_mut().big.as_mut() {
                                        r.tail = false;
                                    }
                                    d.display_page(page, out.chosen.unwrap_or(0..0), w, c);
                                    d.highlight(out.marks, c);
                                    d.info(format!("本页第 {} / {} 处", out.ordinal, out.count));
                                }
                                Err(e) => d.warn(format!("{e:#}")),
                            }
                        },
                    );
                }
                Operation::Replace(_) => unreachable!(),
            }
            return Ok(());
        }
        let replacement = self.field("replace", c);
        let selected = opts.selection;
        let edited = self.tab().doc.clone();
        let store = self.store.clone();
        self.work(
            move || {
                Ok((|| -> Result<Outcome> {
                    let pat = Pattern::new(&query, opts)?;
                    let value = text.to_string();
                    let found = scan(
                        &value,
                        &pat,
                        Selection { scope, cursor },
                        op,
                        &replacement,
                        dest.as_deref(),
                        &stop,
                    )?;
                    if matches!(op, Operation::Replace(true))
                        && found.count > 0
                        && let Some(doc) = edited
                    {
                        store.snapshot(&doc, &value, "全部替换前")?;
                    }
                    Ok(found)
                })())
            },
            move |d, result, w, c| {
                if !job.current(d) {
                    return;
                }
                let out = match result {
                    Ok(v) => v,
                    Err(e) => {
                        d.warn(format!("{e:#}"));
                        return;
                    }
                };
                if !replacing && !export {
                    d.highlight(out.marks, c);
                }
                if filter {
                    if !export {
                        d.results = out.hits.iter().take(HITS_PER_PAGE).cloned().collect();
                        *c.default_global::<HitBook>() = HitBook {
                            job: Some(job),
                            memory: out.hits,
                            ..Default::default()
                        };
                    }
                    d.info(hits_status(out.lines, false, export, true));
                    return;
                }
                let Some(r) = out.chosen else {
                    d.info("未找到匹配项");
                    return;
                };
                if let Some(value) = out.replacement {
                    let delta = value.len() as isize - r.len() as isize;
                    match d.commit(r, value, w, c) {
                        Ok(()) => {
                            if selected && let Some(area) = &mut d.scope {
                                area.end = area.end.saturating_add_signed(delta);
                            }
                            let n = if matches!(op, Operation::Replace(true)) {
                                out.count
                            } else {
                                1
                            };
                            d.info(format!("已替换 {n} 处，可按 Ctrl+Z 撤销"));
                        }
                        Err(e) => d.warn(e),
                    }
                } else {
                    d.tab().editor.update(c, |e, c| Self::reveal_match(e, r, c));
                    let clipped = if out.count > HIGHLIGHT_LIMIT {
                        " · 高亮前 20,000 处"
                    } else {
                        ""
                    };
                    d.info(format!("第 {} / {} 处{clipped}", out.ordinal, out.count));
                }
            },
        );
        Ok(())
    }

    fn display_page(
        &mut self,
        page: Page,
        range: Range<usize>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let t = self.tab_mut();
        let Some(r) = t.big.as_mut() else {
            return;
        };
        t.s.byte = page.start;
        t.s.selection = range.clone();
        t.s.scroll = 0.;
        t.revision += 1;
        r.page = page;
        t.editor.update(c, |e, c| {
            e.set_value(r.page.text.clone(), w, c);
            if !range.is_empty() {
                Self::reveal_match(e, range, c);
                return;
            }
            e.set_selected_range(range.clone(), c);
            if range.start == 0 {
                e.set_scroll_y_f64(0., c);
            } else if range.end == r.page.text.len() {
                e.set_scroll_y_f64(-1.0e9, c);
            }
        });
    }

    /// Background page reads are guarded independently of the global search
    /// cancellation flag so dismissing a panel cannot leave the reader busy.
    fn load_page(
        &mut self,
        backwards: bool,
        focus: bool,
        read: impl FnOnce(&Path, Encoding) -> Result<(Page, Range<usize>)> + Send + 'static,
        c: &mut Context<Self>,
    ) {
        let t = self.tab_mut();
        if t.loading || t.external_change {
            return;
        }
        let Some(file) = t.s.path.clone() else {
            return;
        };
        let Some(r) = t.big.as_mut() else {
            return;
        };
        if r.moving {
            return;
        }
        r.moving = true;
        let tail = r.tail;
        let stamp = r.page.stamp.clone();
        let index = r.index.clone();
        let key = t.s.key.clone();
        let generation = t.load_id;
        let revision = t.revision;
        let enc = t.format.encoding;
        self.work(
            move || {
                Ok((|| -> Result<_> {
                    let (mut page, range) = read(&file, enc)?;
                    ensure!(
                        stamp.compatible(&page.stamp),
                        "文件已截断、改写或轮转，请重新载入"
                    );
                    if page.len > stamp.len {
                        ensure!(
                            matches!(stamp.check(&file)?, reader::Change::Appended(_)),
                            "日志已被改写，请重新载入"
                        );
                    }
                    if page.first_line.is_none() {
                        page.first_line = index.row_at(&file, enc, page.start)?;
                    }
                    Ok((page, range))
                })())
            },
            move |d, result, w, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                if d.tabs[i].load_id != generation {
                    return;
                }
                if let Some(r) = &mut d.tabs[i].big {
                    r.moving = false;
                    if tail && !r.tail {
                        return;
                    }
                }
                if i != d.active || d.tabs[i].revision != revision {
                    return;
                }
                match result {
                    Ok((page, range)) => {
                        let msg = format!("{} – {} / {} 字节", page.start, page.end, page.len);
                        let end = page.text.len();
                        d.display_page(page, if backwards { end..end } else { range }, w, c);
                        if focus && !d.in_settings() {
                            d.tab().editor.update(c, |e, c| e.focus(w, c));
                        }
                        d.info(msg);
                    }
                    Err(e) => d.warn(format!("页面读取失败 · {e:#}")),
                }
            },
        );
        c.notify();
    }

    pub fn seek_row(&mut self, offset: u64, c: &mut Context<Self>) {
        if self.tab().hex() {
            self.load_page(false, false, move |path, _| hex::at(path, offset), c);
            return;
        }
        self.load_page(
            false,
            false,
            move |path, enc| Ok((Page::seek(path, enc, offset)?, 0..0)),
            c,
        );
    }
    pub fn page(&mut self, offset: u64, backwards: bool, _w: &mut Window, c: &mut Context<Self>) {
        if self.tab().hex() {
            self.load_page(
                backwards,
                false,
                move |path, _| Ok((Page::hex(path, offset, backwards)?, 0..0)),
                c,
            );
            return;
        }
        self.load_page(
            backwards,
            false,
            move |file, enc| {
                Ok((
                    reader::PageSource::open(file)?.adjacent(enc, offset, backwards)?,
                    0..0,
                ))
            },
            c,
        );
    }

    /// Called by the enclosing scroll region. Let the editor handle scrolling
    /// within a page. Only advance when the old page is already at an edge.
    pub fn scroll_large(&mut self, up: bool, w: &mut Window, c: &mut Context<Self>) {
        let t = self.tab_mut();
        let Some(r) = &mut t.big else { return };
        if up && r.tail {
            r.tail = false;
            c.notify();
        }
        if r.moving || t.loading || t.external_change {
            return;
        }
        let editor = t.editor.read(c);
        let viewport = f64::from(f32::from(editor.input_bounds().size.height));
        let height = editor.content_height_f64();
        if viewport <= 0. || height <= 0. {
            return;
        }
        let y = -editor.scroll_y_f64();
        let offset = if up && y <= 1. && r.page.start > 0 {
            r.page.start
        } else if !up && y + viewport >= height - 1. && r.page.end < r.page.len {
            r.page.end
        } else {
            return;
        };
        self.clear_find(c);
        self.page(offset, up, w, c);
    }

    /// Observe growth without rescanning the old file. A path may have been
    /// reused by a log writer, so size and modification time alone are unsafe.
    pub fn watch_large(&mut self, c: &mut Context<Self>) {
        use reader::Change;
        let t = self.tab();
        let (Some(r), Some(file)) = (&t.big, t.s.path.clone()) else {
            return;
        };
        if r.moving {
            return;
        }
        if !r.index.done.load(Ordering::Acquire) {
            c.notify();
        }
        let stamp = r.page.stamp.clone();
        let index = r.index.clone();
        let enc = t.format.encoding;
        let start = r.page.start;
        let first_line = r.page.first_line;
        let key = t.s.key.clone();
        let generation = t.load_id;
        let revision = t.revision;
        self.watching = true;
        self.work(
            move || {
                let change = stamp.check(&file);
                let first_line =
                    first_line.or_else(|| index.row_at(&file, enc, start).ok().flatten());
                Ok((change, first_line))
            },
            move |d, (change, first_line), w, c| {
                d.watching = false;
                if d.tabs.is_empty() {
                    return;
                }
                let t = d.tab_mut();
                if t.s.key != key || t.load_id != generation || t.revision != revision || t.loading
                {
                    return;
                }
                let Some(r) = &mut t.big else { return };
                if r.moving {
                    return;
                }
                r.page.first_line = first_line;
                let mut changed = false;
                match change {
                    Ok(Change::Stable) => (),
                    Ok(Change::Appended(stamp)) => {
                        // A short final HEX row would overlap the next page.
                        // Re-render that row on reload instead of presenting stale bytes.
                        if r.page.hex {
                            t.external_change = true;
                            t.error = Some("文件已变化，请先重新载入".into());
                            d.clear_find(c);
                            d.warn("文件已变化，请先重新载入");
                            return;
                        }
                        r.page.len = stamp.len;
                        r.page.stamp = stamp;
                        changed = true;
                    }
                    Ok(kind) => {
                        r.tail = false;
                        r.index.invalidate();
                        t.external_change = true;
                        let warning = match kind {
                            _ if r.page.hex => "文件已变化，请先重新载入",
                            Change::Truncated => "日志已截断，已停止跟随。请重新载入文件",
                            _ => "日志已轮转或内容已改写，已停止跟随。请重新载入文件",
                        };
                        t.error = Some(warning.into());
                        d.clear_find(c);
                        d.warn(warning);
                        return;
                    }
                    Err(e) => {
                        d.warn(format!("日志暂时不可用，保留当前页面 · {e}"));
                        return;
                    }
                }
                if let Some(path) = &t.s.path {
                    r.index.refresh(path, t.format.encoding, r.page.len);
                }
                if r.tail && r.page.end < r.page.len {
                    d.page(u64::MAX, true, w, c);
                } else if changed {
                    d.info("文件有新增内容，可跳到末尾查看");
                }
            },
        );
    }

    fn jump_to(&mut self, target: Target, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.dismiss(w, c);
        if let Some(r) = self.tab_mut().big.as_mut() {
            r.tail = false;
            if r.page.hex {
                let offset = file_offset(target, r.page.len)?;
                self.clear_find(c);
                self.load_page(false, true, move |path, _| hex::at(path, offset), c);
                return Ok(());
            }
            let index = r.index.clone();
            self.load_page(
                false,
                true,
                move |file, enc| {
                    let len = fs::metadata(file)?.len();
                    let offset = match target {
                        Target::Line(row, col) => {
                            let offset = index.locate(file, enc, row)?;
                            if offset < len {
                                return line_column(file, enc, offset, col - 1, &index.stop);
                            }
                            offset
                        }
                        t => file_offset(t, len)?,
                    };
                    let page = Page::read(file, enc, offset, offset == len)?;
                    let start = if offset == len { page.text.len() } else { 0 };
                    Ok((page, start..start))
                },
                c,
            );
        } else {
            let t = self.tab();
            let text = t.editor.read(c).text().clone();
            if let Target::Line(row, column) = target {
                ensure!(
                    row <= text.lines_len() as u64 && row <= u32::MAX as u64,
                    "行号超出文档范围"
                );
                t.editor.update(c, |e, c| {
                    e.set_cursor_position(Position::new(row as u32 - 1, column - 1), w, c)
                });
            } else {
                let source = if t.dirty { None } else { t.s.path.clone() };
                let format = t.format;
                let job = self.new_job(c);
                self.work(
                    move || {
                        Ok(editor_offset(
                            &text.to_string(),
                            format,
                            source.as_deref(),
                            target,
                        ))
                    },
                    move |d, result, _, c| {
                        if !job.current(d) {
                            return;
                        }
                        match result {
                            Ok(pos) => d
                                .tab()
                                .editor
                                .update(c, |e, c| e.set_selected_range(pos..pos, c)),
                            Err(e) => d.warn(e),
                        }
                    },
                );
            }
        }
        Ok(())
    }

    fn goto_mark(&mut self, value: usize, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let target = if self.tab().big.is_some() {
            Target::Offset(value as u64)
        } else {
            Target::Line(value as u64 + 1, 1)
        };
        self.jump_to(target, w, c)
    }

    fn at_mark(
        &mut self,
        key: usize,
        reverse: Option<bool>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let tab = self.tab_mut();
        let marks = if tab.hex() {
            &mut tab.s.hex_bookmarks
        } else {
            &mut tab.s.bookmarks
        };
        marks.sort_unstable();
        marks.dedup();
        if let Some(reverse) = reverse {
            ensure!(!marks.is_empty(), "尚未添加书签");
            let value = if reverse {
                marks
                    .iter()
                    .rev()
                    .find(|v| **v < key)
                    .copied()
                    .unwrap_or(*marks.last().unwrap())
            } else {
                marks
                    .iter()
                    .find(|v| **v > key)
                    .copied()
                    .unwrap_or(marks[0])
            };
            self.goto_mark(value, w, c)?;
        } else {
            let status = match marks.binary_search(&key) {
                Ok(i) => {
                    marks.remove(i);
                    "已移除书签"
                }
                Err(i) => {
                    marks.insert(i, key);
                    "已添加书签"
                }
            };
            self.info(status);
        }
        Ok(())
    }

    fn mark(&mut self, reverse: Option<bool>, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let tab = self.tab();
        let editor = tab.editor.read(c);
        if let Some(r) = &tab.big {
            if r.page.hex {
                let pos = editor
                    .text()
                    .offset_to_position(editor.selected_range().start);
                let offset = r.page.hex_offset(pos.line, pos.character);
                return self.at_mark(offset as usize, reverse, w, c);
            }
            let page = r.page.clone();
            let pos = editor.selected_range().start;
            let enc = tab.format.encoding;
            let file = tab.s.path.clone().context("文件路径不可用")?;
            let stamp = self.new_job(c);
            self.work(
                move || Ok(bookmark_offset(&file, enc, &page, pos)),
                move |d, key, w, c| {
                    if !stamp.current(d) {
                        return;
                    }
                    if let Err(e) = key.and_then(|k| d.at_mark(k as usize, reverse, w, c)) {
                        d.warn(e);
                    }
                },
            );
        } else {
            let key = editor.cursor_position().line as usize;
            self.at_mark(key, reverse, w, c)?;
        }
        Ok(())
    }

    pub fn find_cmd(&mut self, cmd: Cmd, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.tabs.is_empty(), "请先打开文档");
        if self.tab().hex() {
            ensure!(
                !matches!(
                    cmd,
                    Cmd::ExportHits | Cmd::Hit(_) | Cmd::Filter | Cmd::Tail | Cmd::Replace(_)
                ),
                "HEX 模式仅支持按字节查找"
            );
        }
        ensure!(
            !self.tab().external_change
                || self.tab().big.is_none()
                || matches!(cmd, Cmd::CancelSearch),
            "日志已截断、改写或轮转，请重新载入"
        );
        match cmd {
            Cmd::CancelSearch => {
                self.clear_find(c);
                self.info("搜索已停止");
            }
            Cmd::Next(reverse) => self.search_source(Operation::Next(reverse), None, w, c)?,
            Cmd::Replace(all) => self.search_source(Operation::Replace(all), None, w, c)?,
            Cmd::Filter => self.search_source(Operation::Lines, None, w, c)?,
            Cmd::ExportHits => {
                let key = self.tab().s.key.clone();
                let revision = self.tab().revision;
                let picker = rfd::AsyncFileDialog::new()
                    .set_parent(w)
                    .set_title(crate::i18n::tr("导出所有匹配行"))
                    .set_file_name(crate::i18n::tr("匹配行.txt"));
                self.pick(w, c, picker.save_file(), move |d, dest, w, c| {
                    ensure!(
                        d.tab().s.key == key && d.tab().revision == revision,
                        "搜索结果已变化，请重新查找"
                    );
                    d.search_source(Operation::Lines, Some(dest.into()), w, c)
                });
            }
            Cmd::Hit(i) => {
                let hit = self.results.get(i).context("搜索结果已过期")?.clone();
                if let Some(job) = c.try_global::<HitBook>().and_then(|b| b.job.as_ref()) {
                    ensure!(job.current(self), "搜索结果已变化，请重新查找");
                }
                if let Some(r) = self.tab_mut().big.as_mut() {
                    r.tail = false;
                    self.dismiss(w, c);
                    self.load_page(false, true, move |file, enc| hit_page(file, enc, &hit), c);
                } else {
                    let start = hit.offset as usize;
                    let text = self.tab().editor.read(c).text();
                    let end = start.saturating_add(hit.width);
                    ensure!(end <= text.len(), "搜索结果已过期，请重新查找");
                    self.dismiss(w, c);
                    self.tab().editor.update(c, |e, c| {
                        e.focus(w, c);
                        Self::reveal_match(e, start..end, c);
                    });
                }
            }
            Cmd::Jump => {
                let input = self.field("jump", c);
                let target = if self.tab().hex() {
                    hex::parse_offset(&input)?
                } else {
                    parse_target(&input)?
                };
                self.jump_to(target, w, c)?;
            }
            Cmd::Page(turn) => {
                let r = self.tab_mut().big.as_mut().context("当前文档未分页")?;
                r.tail = false;
                let (offset, backwards) = match turn {
                    -2 => (0, false),
                    -1 if r.page.start > 0 => (r.page.start, true),
                    1 if r.page.end < r.page.len => (r.page.end, false),
                    2 => (u64::MAX, true),
                    _ => {
                        self.info(if turn < 0 {
                            "已到文件开头"
                        } else {
                            "已到文件末尾"
                        });
                        return Ok(());
                    }
                };
                self.clear_find(c);
                self.page(offset, backwards, w, c);
            }
            Cmd::Tail => {
                let r = self
                    .tab_mut()
                    .big
                    .as_mut()
                    .context("仅大文件支持跟随末尾")?;
                r.tail = !r.tail;
                if r.tail {
                    self.clear_find(c);
                    self.page(u64::MAX, true, w, c);
                } else {
                    self.info("已暂停跟随末尾");
                }
            }
            Cmd::Bookmark => self.mark(None, w, c)?,
            Cmd::NextMark(reverse) => self.mark(Some(reverse), w, c)?,
            Cmd::GotoMark(value) => self.goto_mark(value, w, c)?,
            _ => (),
        }
        Ok(())
    }
}

/// Map a display caret to the on-disk byte, accounting for BOM, CRLF,
/// multibyte encodings, and the extra line breaks in very long lines.
fn bookmark_offset(file: &Path, enc: Encoding, page: &Page, pos: usize) -> Result<u64> {
    if pos == 0 {
        return Ok(page.start);
    }
    let mut file = File::open(file)?;
    ensure!(file.metadata()?.len() >= page.end, "文件已改变，请重新载入");
    file.seek(SeekFrom::Start(page.start))?;
    let mut bytes = vec![0; (page.end - page.start) as usize];
    file.read_exact(&mut bytes)?;
    let marker = enc.marker();
    let skip = if page.start == 0 && bytes.starts_with(marker) {
        marker.len()
    } else {
        0
    };
    let decoded = enc.codec().decode_without_bom_handling(&bytes[skip..]).0;
    let mut chars = decoded.char_indices().peekable();
    let mut end = 0;
    for wanted in page.text.get(..pos).context("书签位置已变化")?.chars() {
        let Some(&(_, ch)) = chars.peek() else {
            break;
        };
        if wanted == '\n' && ch != '\r' && ch != '\n' {
            continue;
        }
        let (i, ch) = chars.next().unwrap();
        end = i + ch.len_utf8();
        if ch == '\r' && chars.next_if(|(_, next)| *next == '\n').is_some() {
            end += 1;
        }
    }
    let original = &decoded[..end];
    let len = match enc {
        Encoding::Utf8 => original.len(),
        Encoding::Utf16Le | Encoding::Utf16Be => original.encode_utf16().count() * 2,
        _ => enc.codec().encode(original).0.len(),
    };
    Ok((page.start + (skip + len) as u64).min(page.end))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jump_targets_and_on_disk_positions() -> Result<()> {
        assert_eq!(parse_target(" 5：4 ")?, Target::Line(5, 4));
        assert_eq!(parse_target("@0x1a")?, Target::Offset(26));
        assert_eq!(file_offset(parse_target("25.5%")?, 1000)?, 255);
        for invalid in ["0", "-1", "@no", "101%", "NaN%", "2:0"] {
            assert!(parse_target(invalid).is_err());
        }
        let format = Format {
            encoding: Encoding::Utf16Le,
            bom: true,
            ..Default::default()
        };
        let s = "中\n🙂x";
        for (byte, display) in [(0, 0), (2, 0), (4, 3), (8, 4), (10, 4), (12, 8), (14, 9)] {
            assert_eq!(
                editor_offset(s, format, None, Target::Offset(byte))?,
                display
            );
        }
        Ok(())
    }
    #[test]
    fn regex_capture_and_lookbehind_replace_within_scope() -> Result<()> {
        let text = "a1 b2 a3 a4";
        let stop = AtomicBool::new(false);
        for pcre in [false, true] {
            let pattern = if pcre {
                r"(?<=a)(?P<n>\d+)"
            } else {
                r"a(?P<n>\d+)"
            };
            let replacement = if pcre { "$${n}_${n}" } else { "a$${n}_${n}" };
            let re = Pattern::new(
                pattern,
                Options {
                    pcre,
                    regex: true,
                    ..Default::default()
                },
            )?;
            let outcome = scan(
                text,
                &re,
                Selection {
                    scope: 3..text.len(),
                    cursor: 0..0,
                },
                Operation::Replace(true),
                replacement,
                None,
                &stop,
            )?;
            assert_eq!(outcome.count, 2);
            assert_eq!(outcome.chosen, Some(3..text.len()));
            assert_eq!(outcome.replacement.as_deref(), Some("b2 a${n}_3 a${n}_4"));
        }
        Ok(())
    }
    #[test]
    fn row_dedup_export_and_wrap() -> Result<()> {
        let text = "a a\nb\nca\na";
        let re = Pattern::new("a", Options::default())?;
        let stop = AtomicBool::new(false);
        let sel = |cursor| Selection {
            scope: 0..text.len(),
            cursor,
        };
        let found = scan(text, &re, sel(0..1), Operation::Lines, "", None, &stop)?;
        assert_eq!(found.count, 4);
        assert_eq!(
            found.hits.iter().map(|h| h.line).collect::<Vec<_>>(),
            [1, 3, 4]
        );
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("rows.txt");
        scan(
            text,
            &re,
            sel(0..1),
            Operation::Lines,
            "",
            Some(&path),
            &stop,
        )?;
        assert_eq!(fs::read_to_string(path)?, "a a\nca\na\n");
        assert_eq!(
            scan(text, &re, sel(0..1), Operation::Next(true), "", None, &stop)?.chosen,
            Some(9..10)
        );
        assert_eq!(
            scan(
                text,
                &re,
                sel(9..10),
                Operation::Next(false),
                "",
                None,
                &stop
            )?
            .chosen,
            Some(0..1)
        );
        let zero = Pattern::new(
            "^",
            Options {
                regex: true,
                ..Default::default()
            },
        )?;
        assert_eq!(
            scan(
                text,
                &zero,
                sel(0..0),
                Operation::Next(false),
                "",
                None,
                &stop
            )?
            .chosen,
            Some(4..4)
        );
        Ok(())
    }
    #[test]
    fn search_through_shaped_breaks_and_page_seams() -> Result<()> {
        let stop = AtomicBool::new(false);
        let enc = Encoding::Utf8;
        for pos in [8190, 96 * 1024 - 2] {
            let mut file = tempfile::NamedTempFile::new()?;
            let text = "a".repeat(pos) + "AB中文CD" + &"x".repeat(120_000);
            file.write_all(text.as_bytes())?;
            let first = Page::read(file.path(), enc, 0, false)?;
            let pattern = Pattern::new("AB中文CD", Options::default())?;
            let (page, found) =
                next_page_hit(file.path(), enc, first, 0..0, false, &pattern, &stop)?;
            let range = found.chosen.unwrap();
            assert_eq!(page.text[range.clone()].replace('\n', ""), "AB中文CD");
            assert_eq!(
                bookmark_offset(file.path(), enc, &page, range.start)?,
                pos as u64
            );
            if pos > 8192 {
                let after = Page::read(file.path(), enc, 96 * 1024, false)?;
                let (page, found) =
                    next_page_hit(file.path(), enc, after, 10..10, true, &pattern, &stop)?;
                assert_eq!(
                    page.text[found.chosen.unwrap()].replace('\n', ""),
                    "AB中文CD"
                );
            }
        }
        Ok(())
    }
    #[test]
    fn long_line_column_uses_physical_text() -> Result<()> {
        let mut file = tempfile::NamedTempFile::new()?;
        let text = "🙂".repeat(75_000) + "目标\n结束";
        file.write_all(text.as_bytes())?;
        let stop = AtomicBool::new(false);
        let (page, caret) = line_column(file.path(), Encoding::Utf8, 0, 75_000, &stop)?;
        assert!(page.text[caret.start..].starts_with("目标"));
        let (page, end) = line_column(file.path(), Encoding::Utf8, 0, 100_000, &stop)?;
        assert_eq!(&page.text[end.start..], "\n结束");
        Ok(())
    }
    #[test]
    fn last_log_hit_keeps_context_selects_code_and_rejects_truncate() -> Result<()> {
        for enc in [
            Encoding::Utf8,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
            Encoding::Gbk,
        ] {
            let mut file = tempfile::NamedTempFile::new()?;
            let mut log = String::new();
            for n in 1..=10000 {
                log.push_str(&format!("[{n}] INFO 正常\n"));
            }
            log.push_str("[10001] ERROR CODE=500 服务停止");
            let bytes = flash_store::encode(
                &log,
                Format {
                    encoding: enc,
                    bom: matches!(enc, Encoding::Utf16Le | Encoding::Utf16Be),
                    ..Default::default()
                },
            )?;
            file.write_all(&bytes)?;
            let task = reader::Search {
                file: file.path().to_owned(),
                enc,
                query: "CODE".into(),
                opts: Options::default(),
                stop: Arc::default(),
                export: None,
            };
            let mut hits = vec![];
            let matches = task.indexed(|mut batch| hits.append(&mut batch))?;
            assert_eq!(matches.count, 1);
            let (page, range) = hit_page(file.path(), enc, &hits[0])?;
            assert_eq!(&page.text[range.clone()], "CODE");
            assert_eq!(page.line_at(0), Some(9993));
            assert!(page.text.starts_with("[9993] INFO"));
            assert!(page.text.ends_with("[10001] ERROR CODE=500 服务停止"));
            assert_eq!(
                bookmark_offset(file.path(), enc, &page, range.start)?,
                hits[0].offset
            );
            let before = Page::read(file.path(), enc, page.start, true)?;
            assert!(before.text.ends_with("[9992] INFO 正常\n"));
            file.as_file().set_len(256)?;
            assert!(hit_page(file.path(), enc, &hits[0]).is_err());
            assert!(matches!(
                page.stamp.check(file.path())?,
                reader::Change::Truncated
            ));
        }
        Ok(())
    }
    #[test]
    fn oversized_row_hit_preserves_local_context() -> Result<()> {
        let mut file = tempfile::NamedTempFile::new()?;
        let log = format!(
            "header\n{}ERROR CODE=500{}",
            "x".repeat(280_000),
            "z".repeat(280_000)
        );
        file.write_all(log.as_bytes())?;
        let hit = Hit {
            line: 2,
            offset: log.find("CODE").unwrap() as u64,
            width: 4,
            excerpt: "CODE".into(),
        };
        let (page, range) = hit_page(file.path(), Encoding::Utf8, &hit)?;
        assert_eq!(page.extract(range.clone()).as_deref(), Some("CODE"));
        assert!(page.extract(0..range.start).unwrap().ends_with("ERROR "));
        assert!(page.text.contains("ERROR CODE=500"));
        assert!(
            page.extract(range.end..page.text.len())
                .unwrap()
                .starts_with("=500")
        );
        assert_eq!(page.line_at(0), Some(2));
        assert!(page.text.len() < 100 * 1024);
        Ok(())
    }
}
