//! The editor and grid share one quote-aware scanner. Keep raw byte positions
//! so the next page can seek directly to a record even in a UTF-16 document.
use crate::reader::{Change, Stamp};
use anyhow::{Result, ensure};
use flash_store::Encoding;
use gpui_kit::component::input::Rope;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};

const FIRST_READ: usize = 256 * 1024;
const MAX_RECORD: usize = 4 * 1024 * 1024;
const RECORDS: usize = 512;
const MAX_CELLS: usize = 16_384;
const MAX_COLUMNS: usize = 1024;

pub(super) enum Source {
    Memory(Rope),
    Disk(PathBuf, Encoding, Stamp),
}

#[derive(Clone)]
pub(super) struct Cursor {
    pub offset: u64,
    pub record: u64,
    header: Arc<Vec<String>>,
    separator: u8,
}

#[derive(Clone, Debug)]
pub(super) struct RowSpan {
    pub fields: Vec<Range<usize>>,
    pub record: Range<usize>,
    pub end_with_eol: usize,
}

pub(super) struct Grid {
    pub header: Arc<Vec<String>>,
    pub record: u64,
    pub rows: Vec<Vec<String>>,
    pub widths: Vec<usize>,
    pub next: Option<Cursor>,
    pub separator: u8,
    pub editable: bool,
    pub header_span: Option<RowSpan>,
    pub row_spans: Vec<RowSpan>,
}

pub(super) fn format_cell(value: &str, sep: u8) -> String {
    let needs_quote = value
        .bytes()
        .any(|b| b == sep || matches!(b, b'"' | b'\r' | b'\n'));
    if !needs_quote {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn edit_row_field_patch(
    span: &RowSpan,
    sep: u8,
    data_col: usize,
    new_val: &str,
) -> (Range<usize>, String) {
    let encoded = format_cell(new_val, sep);
    if let Some(range) = span.fields.get(data_col) {
        (range.clone(), encoded)
    } else {
        let missing = data_col + 1 - span.fields.len();
        let mut repl = String::with_capacity(missing + encoded.len());
        let sep_ch = sep as char;
        for _ in 0..missing {
            repl.push(sep_ch);
        }
        repl.push_str(&encoded);
        (span.record.end..span.record.end, repl)
    }
}

impl Grid {
    pub fn edit_cell_patch(
        &self,
        row: usize,
        data_col: usize,
        new_val: &str,
    ) -> Option<(Range<usize>, String)> {
        if !self.editable {
            return None;
        }
        let span = self.row_spans.get(row)?;
        Some(edit_row_field_patch(
            span,
            self.separator,
            data_col,
            new_val,
        ))
    }

    pub fn edit_header_patch(
        &self,
        data_col: usize,
        new_val: &str,
    ) -> Option<(Range<usize>, String)> {
        if !self.editable {
            return None;
        }
        let span = self.header_span.as_ref()?;
        Some(edit_row_field_patch(
            span,
            self.separator,
            data_col,
            new_val,
        ))
    }

    pub fn append_row_patch(&self, rope: &Rope, eol: &str) -> (Range<usize>, String) {
        let len = rope.len();
        let cols = self.widths.len().max(1);
        let sep_ch = self.separator as char;
        let mut row_text = String::new();
        if len > 0 {
            let tail_start = rope.floor_char_boundary(len.saturating_sub(2));
            let tail = rope.slice(tail_start..len).to_string();
            if !tail.ends_with('\n') && !tail.ends_with('\r') {
                row_text.push_str(eol);
            }
        }
        for _ in 1..cols {
            row_text.push(sep_ch);
        }
        (len..len, row_text)
    }

    pub fn delete_row_patch(&self, row: usize, rope: &Rope) -> Option<(Range<usize>, String)> {
        if !self.editable {
            return None;
        }
        let span = self.row_spans.get(row)?;
        let len = rope.len();
        let mut start = span.record.start;
        let end = span.end_with_eol.min(len);
        // If deleting the final row without trailing EOL, remove the preceding EOL too.
        if end == len && span.record.end == end && start > 0 {
            let prev_end = self
                .row_spans
                .get(row.wrapping_sub(1))
                .filter(|_| row > 0)
                .map(|s| s.record.end)
                .or_else(|| {
                    self.header_span
                        .as_ref()
                        .filter(|_| row == 0)
                        .map(|s| s.record.end)
                });
            if let Some(prev_record_end) = prev_end
                && prev_record_end <= start
            {
                start = prev_record_end;
            }
        }
        Some((start..end, String::new()))
    }
}

fn scan_records(input: &[u8], start: usize, sep: u8) -> Vec<RowSpan> {
    let mut records = Vec::new();
    let mut fields = Vec::new();
    scan(input, Encoding::Utf8, start, sep, true, |f| {
        fields.push(f.bytes);
        if let Some(next) = f.next {
            let rec_start = fields.first().map_or(next, |r| r.start);
            let rec_end = fields.last().map_or(next, |r| r.end);
            records.push(RowSpan {
                fields: std::mem::take(&mut fields),
                record: rec_start..rec_end,
                end_with_eol: next,
            });
        }
        true
    });
    records
}

pub(super) fn append_column_text(rope: &Rope, tsv: bool, header_name: &str) -> String {
    let raw = rope.to_string();
    let bytes = raw.as_bytes();
    let (sep, start) = dialect(bytes, Encoding::Utf8, tsv);
    let records = scan_records(bytes, start, sep);
    if records.is_empty() {
        return format_cell(header_name, sep);
    }
    let sep_ch = sep as char;
    let header_enc = format_cell(header_name, sep);
    let mut out = String::with_capacity(raw.len() + records.len() * (header_enc.len() + 1));
    out.push_str(&raw[..start]);
    let mut cursor = start;
    for (idx, rec) in records.iter().enumerate() {
        out.push_str(&raw[cursor..rec.record.end]);
        out.push(sep_ch);
        if idx == 0 {
            out.push_str(&header_enc);
        }
        out.push_str(&raw[rec.record.end..rec.end_with_eol]);
        cursor = rec.end_with_eol;
    }
    out.push_str(&raw[cursor..]);
    out
}

pub(super) fn delete_column_text(rope: &Rope, tsv: bool, data_col: usize) -> Option<String> {
    let raw = rope.to_string();
    let bytes = raw.as_bytes();
    let (sep, start) = dialect(bytes, Encoding::Utf8, tsv);
    let records = scan_records(bytes, start, sep);
    let max_cols = records.iter().map(|r| r.fields.len()).max().unwrap_or(0);
    if max_cols <= 1 || data_col >= max_cols {
        return None;
    }
    let sep_ch = sep as char;
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..start]);
    let mut cursor = start;
    for rec in &records {
        out.push_str(&raw[cursor..rec.record.start]);
        let mut first = true;
        for (col, range) in rec.fields.iter().enumerate() {
            if col == data_col {
                continue;
            }
            if !first {
                out.push(sep_ch);
            }
            out.push_str(&raw[range.clone()]);
            first = false;
        }
        out.push_str(&raw[rec.record.end..rec.end_with_eol]);
        cursor = rec.end_with_eol;
    }
    out.push_str(&raw[cursor..]);
    Some(out)
}

struct Field {
    bytes: Range<usize>,
    col: usize,
    // Byte after the record ending (None for all but the final field).
    next: Option<usize>,
}

fn unit(enc: Encoding) -> usize {
    if matches!(enc, Encoding::Utf16Be | Encoding::Utf16Le) {
        2
    } else {
        1
    }
}

// None of the supported ASCII-compatible legacy encodings use a CSV
// delimiter, quote or line ending as part of a multibyte character.
fn byte(input: &[u8], i: usize, enc: Encoding) -> u8 {
    match enc {
        Encoding::Utf16Le => {
            if input[i + 1] == 0 {
                input[i]
            } else {
                0xff
            }
        }
        Encoding::Utf16Be => {
            if input[i] == 0 {
                input[i + 1]
            } else {
                0xff
            }
        }
        _ => input[i],
    }
}

fn dialect(bytes: &[u8], enc: Encoding, tsv: bool) -> (u8, usize) {
    let step = unit(enc);
    let data = bytes.strip_prefix(enc.marker()).unwrap_or(bytes);
    let start = bytes.len() - data.len();
    if tsv {
        return (b'\t', start);
    }
    let mut counts = [0usize; 3];
    let mut quoted = false;
    let mut prefix = [0u8; 7];
    let seps = *b",;\t";
    for i in 0..(data.len() / step).min(8192) {
        let b = byte(data, i * step, enc);
        if let Some(slot) = prefix.get_mut(i) {
            *slot = b;
        }
        if b == b'"' {
            quoted = !quoted;
        }
        if !quoted {
            if matches!(b, b'\r' | b'\n') && i > 0 {
                break;
            }
            if let Some(ix) = seps.iter().position(|s| *s == b) {
                counts[ix] += 1;
            }
        }
    }
    // Excel can put a separator declaration before the first record.
    if prefix[..4].eq_ignore_ascii_case(b"sep=")
        && seps.contains(&prefix[4])
        && matches!(prefix[5], b'\r' | b'\n')
    {
        let crlf =
            prefix[5] == b'\r' && data.len() >= 7 * step && byte(data, 6 * step, enc) == b'\n';
        return (prefix[4], start + (6 + usize::from(crlf)) * step);
    }
    let best = if counts[2] > counts[0].max(counts[1]) {
        2
    } else if counts[1] > counts[0] {
        1
    } else {
        0
    };
    (seps[best], start)
}

// Only commit complete records. A short read may end between CR and LF,
// between escaped quotes, in a quoted newline, or inside a code point.
fn scan(
    input: &[u8],
    enc: Encoding,
    start: usize,
    sep: u8,
    eof: bool,
    mut field: impl FnMut(Field) -> bool,
) {
    let step = unit(enc);
    let limit = input.len() / step * step;
    let mut at = start;
    let mut begin = start;
    let mut col = 0;
    let mut quoted = false;
    while at < limit {
        let b = byte(input, at, enc);
        if b == b'"' && (quoted || begin == at) {
            if quoted && at + step < limit && byte(input, at + step, enc) == b'"' {
                at += step;
            } else {
                quoted = !quoted;
            }
        } else if !quoted && (b == sep || matches!(b, b'\r' | b'\n')) {
            let end = at;
            if b == b'\r' {
                if at + step == limit && !eof {
                    return;
                }
                if at + step < limit && byte(input, at + step, enc) == b'\n' {
                    at += step;
                }
            }
            let next = at + step;
            if !field(Field {
                bytes: begin..end,
                col,
                next: (b != sep).then_some(next),
            }) {
                return;
            }
            begin = next;
            col = if b == sep { col + 1 } else { 0 };
        }
        at += step;
    }
    if eof && (begin < limit || col > 0) {
        field(Field {
            bytes: begin..limit,
            col,
            next: Some(limit),
        });
    }
}

/// Sparse record boundaries, not physical line starts: a quoted field can
/// extend through many lines. Invalidated with the editor revision.
#[derive(Clone, Default)]
pub(super) struct Checkpoints {
    separator: Option<u8>,
    starts: Vec<usize>,
}

impl Checkpoints {
    pub fn spans(
        &mut self,
        text: &Rope,
        tsv: bool,
        visible: Range<usize>,
    ) -> Vec<(Range<usize>, usize)> {
        let index = self.starts.partition_point(|&n| n <= visible.start);
        let offset = index.checked_sub(1).map_or(0, |i| self.starts[i]);
        let slice = text.slice(offset..visible.end).to_string();
        let (sep, start) = if let Some(sep) = self.separator
            && offset != 0
        {
            (sep, 0)
        } else {
            let dialect = dialect(slice.as_bytes(), Encoding::Utf8, tsv);
            self.separator = Some(dialect.0);
            dialect
        };
        let mut out = Vec::new();
        scan(slice.as_bytes(), Encoding::Utf8, start, sep, true, |f| {
            if let Some(next) = f.next {
                let position = offset + next;
                // The last row in this slice may be only a fragment.
                if position < visible.end
                    && position >= self.starts.last().copied().unwrap_or(0) + 8192
                {
                    self.starts.push(position);
                }
            }
            let range = (offset + f.bytes.start).max(visible.start)
                ..(offset + f.bytes.end).min(visible.end);
            if !range.is_empty() {
                out.push((range, f.col));
            }
            out.len() < 4096
        });
        out
    }
}

fn value(raw: &[u8], enc: Encoding) -> String {
    let text = enc.codec().decode_without_bom_handling(raw).0;
    if let Some(rest) = text.strip_prefix('"') {
        rest.strip_suffix('"').unwrap_or(rest).replace("\"\"", "\"")
    } else {
        text.into_owned()
    }
}

impl Source {
    pub fn read(self, tsv: bool, cursor: Option<Cursor>) -> Result<Grid> {
        let offset = cursor.as_ref().map_or(0, |p| p.offset);
        let editable = matches!(self, Source::Memory(_));
        let (enc, len, mut disk) = match &self {
            Source::Memory(text) => (Encoding::Utf8, text.len() as u64, None),
            Source::Disk(path, encoding, stamp) => {
                ensure!(matches!(stamp.check(path)?, Change::Stable), "文件已修改");
                let mut file = File::open(path)?;
                file.seek(SeekFrom::Start(offset))?;
                (*encoding, stamp.len, Some(file))
            }
        };
        ensure!(offset <= len, "文件已修改");
        let mut raw = Vec::new();
        let mut budget = FIRST_READ;
        loop {
            let n = (len - offset).min(budget as u64) as usize;
            if let Some(file) = &mut disk {
                let old = raw.len();
                raw.resize(n, 0);
                file.read_exact(&mut raw[old..])?;
            } else if let Source::Memory(text) = &self {
                let start = offset as usize;
                let end = text.floor_char_boundary(start + n);
                raw = text.slice(start..end).to_string().into_bytes();
            }
            let eof = raw.len() as u64 + offset == len;
            let (sep, start) = cursor
                .as_ref()
                .map_or_else(|| dialect(&raw, enc, tsv), |p| (p.separator, 0));
            let record = cursor.as_ref().map_or(1, |p| p.record);
            let mut header = cursor.as_ref().map(|p| p.header.clone());
            let base = offset as usize;
            let mut header_span = None;
            let mut row_spans = Vec::new();
            let mut cur_fields = Vec::new();
            let mut rows = Vec::new();
            let mut row = Vec::new();
            let mut end = 0;
            let mut cells = 0;
            let mut too_wide = false;
            scan(&raw, enc, start, sep, eof, |f| {
                if f.col >= MAX_COLUMNS {
                    too_wide = true;
                    return false;
                }
                if editable {
                    cur_fields.push((base + f.bytes.start)..(base + f.bytes.end));
                }
                row.push(value(&raw[f.bytes], enc));
                cells += 1;
                if let Some(next) = f.next {
                    let span = editable.then(|| {
                        let fields = std::mem::take(&mut cur_fields);
                        let rec_start = fields.first().map_or(base + next, |r| r.start);
                        let rec_end = fields.last().map_or(base + next, |r| r.end);
                        RowSpan {
                            fields,
                            record: rec_start..rec_end,
                            end_with_eol: base + next,
                        }
                    });
                    if header.is_none() {
                        header = Some(Arc::new(std::mem::take(&mut row)));
                        header_span = span;
                    } else {
                        rows.push(std::mem::take(&mut row));
                        if let Some(s) = span {
                            row_spans.push(s);
                        }
                    }
                    end = next;
                    if rows.len() >= RECORDS || cells >= MAX_CELLS {
                        return false;
                    }
                }
                true
            });
            ensure!(!too_wide, "表格最多显示 1024 列，请切回文本查看");
            if !eof && rows.is_empty() {
                ensure!(budget < MAX_RECORD, "单条记录过长，请切回文本查看");
                budget *= 2;
                continue;
            }
            let header = header.unwrap_or_default();
            let mut widths = vec![];
            for row in std::iter::once(header.as_ref()).chain(rows.iter()) {
                if row.len() > widths.len() {
                    widths.resize(row.len(), 0usize);
                }
                for (i, cell) in row.iter().enumerate() {
                    if widths[i] < 40 {
                        widths[i] = widths[i]
                            .max(unicode_width::UnicodeWidthStr::width(cell.as_str()).min(40));
                    }
                }
            }
            let next = (offset + (end as u64) < len && end != 0).then(|| Cursor {
                offset: offset + end as u64,
                record: record + rows.len() as u64,
                header: header.clone(),
                separator: sep,
            });
            return Ok(Grid {
                header,
                record,
                rows,
                widths,
                next,
                separator: sep,
                editable,
                header_span,
                row_spans,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quoted_values_and_extra_columns_match_source_colors() {
        let text = "订单,产品,说明\r\n01,\"面包,牛奶\",\"a\"\"b\r\nc\"\r\n02,,元,";
        let value = Source::Memory(text.into()).read(false, None).unwrap();
        assert_eq!(
            value.rows,
            vec![
                vec!["01", "面包,牛奶", "a\"b\r\nc"],
                vec!["02", "", "元", ""]
            ]
        );
        assert_eq!(value.header.as_ref(), &["订单", "产品", "说明"]);
        assert!(value.next.is_none());
        let spans = Checkpoints::default().spans(&text.into(), false, 0..text.len());
        assert_eq!(&text[spans[4].0.clone()], "\"面包,牛奶\"");
        assert_eq!(spans[5].1, 2);
        assert_eq!(spans[6].1, 0);
        assert_eq!(spans[7].1, 2);
    }

    #[test]
    fn color_checkpoints_only_resume_on_real_record_boundaries() {
        let text = format!(
            "a;b;c\r\n{}01;\"line 1\nline; 2\";03",
            "a;b;c\r\n".repeat(6000)
        );
        let source = Rope::from(text.as_str());
        let mut index = Checkpoints::default();
        let last = text.find("line;").unwrap();
        index.spans(&source, false, last - 250..last);
        assert!(!index.starts.is_empty());
        let fields = index.spans(&source, false, last..text.len());
        assert_eq!(fields[0].1, 1);
        assert_eq!(fields[1].1, 2);
        assert_eq!(&text[fields[1].0.clone()], "03");
    }

    #[test]
    fn quoted_utf16_tsv_excel_separator_and_page_boundaries() {
        let text = "\u{feff}列表\t描述\r\n名字\t\"内容\t列表\"\r\n";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let enc = Encoding::Utf16Le;
        let (sep, start) = dialect(&bytes, enc, true);
        let mut cells = Vec::new();
        scan(&bytes, enc, start, sep, true, |f| {
            cells.push(value(&bytes[f.bytes], enc));
            true
        });
        assert_eq!(cells, ["列表", "描述", "名字", "内容\t列表"]);
        let mut text = format!(
            "sep=;\r\nID;记录\r\n{}",
            "01;\"a\r\nb\"\r\n".repeat(RECORDS)
        );
        text.push_str("02;\"last;row\"\r\n");
        let source = Rope::from(text);
        let page = Source::Memory(source.clone()).read(false, None).unwrap();
        assert_eq!(page.rows.len(), RECORDS);
        let tail = Source::Memory(source).read(false, page.next).unwrap();
        assert_eq!(tail.rows, vec![vec!["02", "last;row"]]);
        assert_eq!(tail.record, RECORDS as u64 + 1);
        assert!(tail.next.is_none());
    }

    #[test]
    fn editable_grid_patches_cells_headers_rows_and_columns() {
        let initial = "name,item,qty\r\n01,\"a,b\",007\r\n02,tea";
        let rope = Rope::from(initial);
        let grid = Source::Memory(rope.clone()).read(false, None).unwrap();
        assert!(grid.editable);
        assert_eq!(format_cell("007", b','), "007");
        assert_eq!(format_cell("x,y", b','), "\"x,y\"");
        assert_eq!(format_cell("a\"b\nc", b','), "\"a\"\"b\nc\"");

        // Edit quoted cell with escaped quote and newline
        let (r, repl) = grid.edit_cell_patch(0, 1, "x,\"y\"").unwrap();
        let mut s = initial.to_owned();
        s.replace_range(r, &repl);
        assert_eq!(s, "name,item,qty\r\n01,\"x,\"\"y\"\"\",007\r\n02,tea");

        // Edit missing column on ragged row
        let (r, repl) = grid.edit_cell_patch(1, 2, "99").unwrap();
        let mut s = initial.to_owned();
        s.replace_range(r, &repl);
        assert_eq!(s, "name,item,qty\r\n01,\"a,b\",007\r\n02,tea,99");

        // Edit header cell
        let (r, repl) = grid.edit_header_patch(0, "id,num").unwrap();
        let mut s = initial.to_owned();
        s.replace_range(r, &repl);
        assert_eq!(s, "\"id,num\",item,qty\r\n01,\"a,b\",007\r\n02,tea");

        // Append row
        let (r, repl) = grid.append_row_patch(&rope, "\r\n");
        let mut s = initial.to_owned();
        s.replace_range(r, &repl);
        assert_eq!(s, "name,item,qty\r\n01,\"a,b\",007\r\n02,tea\r\n,,");

        // Delete middle row
        let (r, repl) = grid.delete_row_patch(0, &rope).unwrap();
        let mut s = initial.to_owned();
        s.replace_range(r, &repl);
        assert_eq!(s, "name,item,qty\r\n02,tea");

        // Delete last row trims preceding CRLF
        let (r, repl) = grid.delete_row_patch(1, &rope).unwrap();
        let mut s = initial.to_owned();
        s.replace_range(r, &repl);
        assert_eq!(s, "name,item,qty\r\n01,\"a,b\",007");

        // Append and delete column (preserving sep=;)
        let with_sep = Rope::from("sep=;\r\na;b\r\n1;2\r\n");
        let added = append_column_text(&with_sep, false, "c");
        assert_eq!(added, "sep=;\r\na;b;c\r\n1;2;\r\n");
        let removed = delete_column_text(&Rope::from(added), false, 1).unwrap();
        assert_eq!(removed, "sep=;\r\na;c\r\n1;\r\n");
    }
}
