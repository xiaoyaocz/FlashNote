//! Sparse sheet preview. Never allocate a rectangle from the declared cell
//! dimensions, and never evaluate formulas or load linked workbooks.
use super::{
    package::{Node, Package, attr, xml},
    *,
};
use std::collections::{BTreeMap, HashSet};

const DATA_COLUMNS: usize = COLUMNS - 1;
const DATA_ROWS: usize = ROWS - 1;

fn letters(mut col: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    s
}

fn column(reference: &str) -> Option<usize> {
    let mut col = 0usize;
    for ch in reference.bytes().take_while(u8::is_ascii_alphabetic) {
        col = col
            .checked_mul(26)?
            .checked_add(usize::from(ch.to_ascii_uppercase() - b'A') + 1)?;
    }
    col.checked_sub(1)
}

pub(super) struct Grid {
    title: String,
    // group -> (row number -> cells), including only actual cells
    groups: BTreeMap<usize, BTreeMap<usize, Vec<String>>>,
    group_row: usize,
    pending: usize,
    started: bool,
}

impl Grid {
    pub(super) fn new(title: &str) -> Self {
        Self {
            title: clipped(title, 96),
            groups: BTreeMap::new(),
            group_row: 0,
            pending: 0,
            started: false,
        }
    }

    pub(super) fn add(
        &mut self,
        row: usize,
        col: usize,
        value: &str,
        out: &mut Output<'_>,
    ) -> Result<()> {
        if value.is_empty() {
            return Ok(());
        }
        ensure!(row < 1_048_576 && col < 16_384, INVALID);
        if self.group_row != row / DATA_ROWS {
            self.flush(out)?;
            self.group_row = row / DATA_ROWS;
        }
        let cells = self
            .groups
            .entry(col / DATA_COLUMNS)
            .or_default()
            .entry(row)
            .or_default();
        let index = col % DATA_COLUMNS;
        if cells.len() <= index {
            self.pending += (index + 1 - cells.len()) * 32;
            cells.resize(index + 1, String::new());
        }
        cells[index] = clipped(value, 768);
        self.pending += cells[index].len();
        if self.pending >= 512 * 1024 {
            self.flush(out)?;
        }
        Ok(())
    }

    fn flush(&mut self, out: &mut Output<'_>) -> Result<()> {
        for (group, rows) in std::mem::take(&mut self.groups) {
            let base = group * DATA_COLUMNS;
            let width = rows.values().map(Vec::len).max().unwrap_or(0);
            let mut header = vec!["#".to_owned()];
            header.extend((base..base + width).map(letters));
            let title = format!("{} · {}–{}", self.title, header[1], header[width]);
            out.page(&title)?;
            out.push(Block::Row(header.clone()))?;
            for (row, mut cells) in rows {
                cells.resize(width, String::new());
                cells.insert(0, (row + 1).to_string());
                if out.page_bytes + 64 + cells.iter().map(|s| 32 + s.len()).sum::<usize>()
                    > PAGE_BYTES
                {
                    out.page(&title)?;
                    out.push(Block::Row(header.clone()))?;
                }
                out.push(Block::Row(cells))?;
            }
            self.started = true;
        }
        self.pending = 0;
        Ok(())
    }

    pub(super) fn finish(mut self, out: &mut Output<'_>) -> Result<()> {
        self.flush(out)?;
        if !self.started {
            out.page(&self.title)?;
        }
        Ok(())
    }
}

fn strings(pkg: &mut Package, out: &Output<'_>) -> Result<Vec<String>> {
    let mut values = Vec::new();
    if !pkg.contains("xl/sharedStrings.xml") {
        return Ok(values);
    }
    let mut text = String::new();
    let mut phonetic = false;
    let mut reading = false;
    let mut size = 0;
    xml(
        &pkg.part("xl/sharedStrings.xml", out)?,
        out.cancel,
        |event| {
            match event {
                Node::Start(b"rPh", _) => phonetic = true,
                Node::End(b"rPh") => phonetic = false,
                Node::Start(b"t", _) => reading = !phonetic,
                Node::End(b"t") => reading = false,
                Node::Text(t) if reading && text.len() < 768 => text.push_str(&clipped(t, 768)),
                Node::End(b"si") => {
                    size += text.len() + 32;
                    ensure!(size <= 12 * MIB, LIMIT);
                    values.push(std::mem::take(&mut text));
                }
                _ => (),
            }
            Ok(())
        },
    )?;
    Ok(values)
}

fn date_styles(pkg: &mut Package, out: &Output<'_>) -> Result<Vec<bool>> {
    let mut styles = Vec::new();
    if !pkg.contains("xl/styles.xml") {
        return Ok(styles);
    }
    let mut dates = HashSet::new();
    let mut cell_styles = false;
    xml(&pkg.part("xl/styles.xml", out)?, out.cancel, |event| {
        match event {
            Node::Start(b"cellXfs", _) => cell_styles = true,
            Node::End(b"cellXfs") => cell_styles = false,
            Node::Start(b"numFmt", e) => {
                let code = attr(e, b"formatCode")?.to_ascii_lowercase();
                if code.contains("yy") || code.contains("dd") {
                    ensure!(dates.len() < 65536, LIMIT);
                    dates.insert(attr(e, b"numFmtId")?.parse::<u32>().unwrap_or(0));
                }
            }
            Node::Start(b"xf", e) if cell_styles => {
                let id = attr(e, b"numFmtId")?.parse::<u32>().unwrap_or(0);
                ensure!(styles.len() < 65536, LIMIT);
                styles.push(
                    matches!(id, 14..=17 | 22 | 27..=31 | 34..=36 | 50..=58) || dates.contains(&id),
                );
            }
            _ => (),
        }
        Ok(())
    })?;
    Ok(styles)
}

pub(super) fn date(value: f64, epoch_1904: bool) -> Option<String> {
    if !(0.0..2_958_466.0).contains(&value) || (!epoch_1904 && value.floor() == 60.) {
        return None;
    }
    let epoch = if epoch_1904 {
        (1904, 1, 1)
    } else if value < 60.0 {
        (1899, 12, 31)
    } else {
        (1899, 12, 30)
    };
    let start = chrono::NaiveDate::from_ymd_opt(epoch.0, epoch.1, epoch.2)?.and_hms_opt(0, 0, 0)?;
    let stamp =
        start.checked_add_signed(chrono::Duration::seconds((value * 86400.).round() as i64))?;
    Some(if value.fract() == 0. {
        stamp.date().to_string()
    } else {
        stamp.to_string()
    })
}

pub(super) fn read(pkg: &mut Package, out: &mut Output<'_>) -> Result<()> {
    let rel = pkg.relationships("xl/workbook.xml", out)?;
    let mut sheets = Vec::new();
    let mut epoch_1904 = false;
    xml(&pkg.part("xl/workbook.xml", out)?, out.cancel, |event| {
        match event {
            Node::Start(b"workbookPr", e) => {
                epoch_1904 = matches!(attr(e, b"date1904")?.as_str(), "1" | "true")
            }
            Node::Start(b"sheet", e) => {
                ensure!(sheets.len() < 1024, LIMIT);
                let fallback = format!("xl/worksheets/sheet{}.xml", sheets.len() + 1);
                let path = rel.get(&attr(e, b"r:id")?).cloned().unwrap_or(fallback);
                if path.starts_with("xl/worksheets/") {
                    sheets.push((clipped(&attr(e, b"name")?, 96), path));
                }
            }
            _ => (),
        }
        Ok(())
    })?;
    let shared = strings(pkg, out)?;
    let styles = date_styles(pkg, out)?;
    for (title, path) in sheets {
        let mut grid = Grid::new(&title);
        let mut row = 0;
        let mut col = 0;
        let mut kind = String::new();
        let mut is_date = false;
        let mut read_tag = false;
        let mut formula_tag = false;
        let mut value = String::new();
        let mut formula = String::new();
        xml(&pkg.part(&path, out)?, out.cancel, |event| {
            match event {
                Node::Start(b"row", e) => {
                    row = attr(e, b"r")?
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .unwrap_or(row);
                    ensure!(row < 1_048_576, INVALID);
                    col = 0;
                }
                Node::End(b"row") => row += 1,
                Node::Start(b"c", e) => {
                    col = column(&attr(e, b"r")?).unwrap_or(col);
                    ensure!(col < 16_384, INVALID);
                    kind = attr(e, b"t")?;
                    is_date = attr(e, b"s")?
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| styles.get(i))
                        .copied()
                        .unwrap_or(false);
                    value.clear();
                    formula.clear();
                }
                Node::Start(b"v" | b"t", _) => read_tag = true,
                Node::Start(b"f", _) => formula_tag = true,
                Node::End(b"v" | b"t") => read_tag = false,
                Node::End(b"f") => formula_tag = false,
                Node::Text(t) if read_tag && value.len() <= 768 => value.push_str(&clipped(t, 768)),
                Node::Text(t) if formula_tag && formula.len() <= 768 => {
                    formula.push_str(&clipped(t, 768))
                }
                Node::End(b"c") => {
                    let display = match kind.as_str() {
                        _ if value.is_empty() && !formula.is_empty() => format!("={formula}"),
                        "s" => value
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| shared.get(n))
                            .cloned()
                            .unwrap_or_default(),
                        "b" if value == "1" => "TRUE".to_owned(),
                        "b" if value == "0" => "FALSE".to_owned(),
                        "" | "n" if is_date => value
                            .parse()
                            .ok()
                            .and_then(|v| date(v, epoch_1904))
                            .unwrap_or_else(|| std::mem::take(&mut value)),
                        _ => std::mem::take(&mut value),
                    };
                    grid.add(row, col, &display, out)?;
                    col += 1;
                }
                _ => (),
            }
            Ok(())
        })?;
        grid.finish(out)?;
    }
    Ok(())
}
