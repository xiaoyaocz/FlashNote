//! Per-tab, transient CSV presentation. No parser or table is created for a
//! regular document. Writable in-memory tables patch the editor source directly.
mod records;
mod table;

use crate::{
    app::{Desk, Tab},
    fluent::{Colors, color, colors},
};
use anyhow::{Result, ensure};
use flash_store::Eol;
use gpui_kit::{
    component::{
        input::{TextDecoration, TextDecorationCollection, TextareaState},
        table::{TableEvent, TableState},
    },
    *,
};
use records::{Cursor, Grid, Source};
use std::{ops::Range, sync::Arc};

pub fn is_csv(lang: &str) -> bool {
    matches!(lang, "csv" | "tsv")
}

#[derive(Default)]
pub struct Csv {
    paint: Option<Box<Paint>>,
    table: Option<Box<Table>>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Version {
    editor: EntityId,
    load: u64,
    revision: u64,
    tsv: bool,
}

impl Version {
    fn of(t: &Tab) -> Self {
        Self {
            editor: t.editor.entity_id(),
            load: t.load_id,
            revision: t.revision,
            tsv: t.s.lang == "tsv",
        }
    }
}

struct Paint {
    version: Version,
    dark: bool,
    visible: Range<usize>,
    layer: Option<TextDecorationCollection>,
    ticket: Arc<()>,
    checkpoints: records::Checkpoints,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditTarget {
    Cell(usize, usize),
    Header(usize),
}

pub(super) struct CellEdit {
    pub target: EditTarget,
    pub input: Entity<TextareaState>,
    pub original: String,
    pub multiline: bool,
}

#[derive(Clone)]
struct CsvEditOp {
    start: usize,
    old_text: String,
    new_text: String,
    cell: Option<(usize, usize)>,
}

struct Table {
    version: Version,
    page: Option<Entity<TableState<Grid>>>,
    // Raw byte bookmarks, not previously decoded pages.
    history: Vec<Option<Cursor>>,
    ticket: Option<Arc<()>>,
    loading_focus: FocusHandle,
    edit: Option<CellEdit>,
    undo: Vec<CsvEditOp>,
    redo: Vec<CsvEditOp>,
    _table_sub: Option<Subscription>,
}

impl Csv {
    pub fn active(&self) -> bool {
        self.table.is_some()
    }

    pub fn reset(&mut self, c: &mut App) {
        self.table = None;
        self.clear_colors(c);
    }

    pub fn focus(&self, w: &mut Window, c: &mut App) -> bool {
        let Some(table) = &self.table else {
            return false;
        };
        if let Some(body) = &table.page {
            body.focus_handle(c).focus(w, c);
        } else {
            table.loading_focus.focus(w, c);
        }
        true
    }

    fn clear_colors(&mut self, c: &mut App) {
        if let Some(paint) = self.paint.take()
            && let Some(layer) = paint.layer
        {
            layer.clear(c);
        }
    }

    #[cfg(test)]
    pub(crate) fn painted(&self, c: &App) -> Vec<Range<usize>> {
        self.paint
            .as_ref()
            .and_then(|p| p.layer.as_ref())
            .map(|layer| layer.get_ranges(c))
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn test_cell(&self, row: usize, col: usize, c: &App) -> Option<String> {
        let grid = self.table.as_ref()?.page.as_ref()?.read(c).delegate();
        grid.rows.get(row)?.get(col).cloned()
    }

    #[cfg(test)]
    pub(crate) fn test_edit_input(&self) -> Option<Entity<TextareaState>> {
        self.table.as_ref()?.edit.as_ref().map(|e| e.input.clone())
    }
}

fn tint(p: Colors, col: usize) -> Hsla {
    const LIGHT: [u32; 10] = [
        0x982099, 0x3d41b3, 0x0066a6, 0x007774, 0x247619, 0x706803, 0xa14c00, 0xba2843, 0xbe1764,
        0x6030a3,
    ];
    const DARK: [u32; 10] = [
        0xef9bfa, 0xa4b3ff, 0x77c9ff, 0x69ded6, 0x9ae386, 0xeadc81, 0xffb76d, 0xff9798, 0xff9ace,
        0xc6a6ff,
    ];
    let palette = if p.paper.l < 0.5 { DARK } else { LIGHT };
    if p.contrast {
        p.ink
    } else {
        color(palette[col % palette.len()])
    }
}

impl Desk {
    pub fn refresh_csv(&mut self, c: &mut Context<Self>) {
        if self.in_settings() || self.tabs.is_empty() {
            return;
        }
        let t = self.tab_mut();
        if !is_csv(&t.s.lang) || t.hex() || t.viewing() || t.loading || t.asleep {
            t.csv.reset(c);
            return;
        }
        let version = Version::of(t);
        if let Some(table) = &t.csv.table {
            if table.version == version {
                return;
            }
            if t.big.is_none() && table.page.is_some() {
                let text = t.editor.read(c).text().clone();
                let cursor = table.history.last().cloned().flatten();
                let tsv = version.tsv;
                if let Ok(grid) = Source::Memory(text).read(tsv, cursor) {
                    if let Some(page) = &table.page {
                        let prev_sel = page.read(c).selected_cell();
                        let rows = grid.rows.len();
                        let cols = 1 + grid.widths.len();
                        page.update(c, |st, c| {
                            *st.delegate_mut() = grid;
                            st.refresh(c);
                            if let Some((r, col)) = prev_sel
                                && rows > 0
                                && cols > 1
                            {
                                st.set_selected_cell(r.min(rows - 1), col.min(cols - 1), c);
                            }
                        });
                    }
                    if let Some(table) = &mut t.csv.table {
                        table.version = version;
                        table.edit = None;
                    }
                    return;
                }
            }
            // Reloading or replacing the source invalidates all byte bookmarks.
            t.csv.table = None;
        }
        let palette = colors(c);
        let editor = t.editor.read(c);
        let text = editor.text();
        if t.light(c) || palette.contrast || text.len() == 0 {
            t.csv.clear_colors(c);
            return;
        }

        // Worker resumes from a known record boundary. Only the current
        // viewport's field ranges are sent to the editor.
        let top = if text.len() > 32768 {
            editor
                .index_for_mouse_position(editor.input_bounds().origin)
                .0
                .min(text.len())
        } else {
            0
        };
        let block = top / 2048 * 2048;
        let visible = text.floor_char_boundary(block.saturating_sub(512))
            ..text.ceil_char_boundary((block + 32768).min(text.len()));
        let dark = palette.paper.l < 0.5;
        if t.csv
            .paint
            .as_ref()
            .is_some_and(|p| p.version == version && p.visible == visible && p.dark == dark)
        {
            return;
        }
        let mut checkpoints = records::Checkpoints::default();
        let layer = t.csv.paint.take().and_then(|p| {
            if p.version == version {
                checkpoints = p.checkpoints;
            }
            p.layer
        });
        let ticket = Arc::new(());
        let job = Arc::downgrade(&ticket);
        let check = job.clone();
        t.csv.paint = Some(Box::new(Paint {
            version,
            dark,
            visible: visible.clone(),
            layer,
            ticket,
            checkpoints: checkpoints.clone(),
        }));
        let text = text.clone();
        let key = t.s.key.clone();
        self.work(
            move || {
                if check.strong_count() == 0 {
                    return Ok((checkpoints, Vec::new()));
                }
                let spans = checkpoints.spans(&text, version.tsv, visible);
                Ok((checkpoints, spans))
            },
            move |d, (checkpoints, spans), _, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let t = &mut d.tabs[i];
                if Version::of(t) != version || !is_csv(&t.s.lang) || t.hex() {
                    return;
                }
                let Some(paint) = &mut t.csv.paint else {
                    return;
                };
                if job.as_ptr() != Arc::as_ptr(&paint.ticket) {
                    return;
                }
                paint.checkpoints = checkpoints;
                let decorations = spans
                    .into_iter()
                    .map(|(range, col)| {
                        TextDecoration::new(
                            range,
                            HighlightStyle {
                                color: Some(tint(palette, col)),
                                ..Default::default()
                            },
                        )
                    })
                    .collect();
                if let Some(layer) = &paint.layer {
                    layer.set(decorations, c);
                } else {
                    paint.layer = Some(
                        t.editor
                            .update(c, |e, c| e.create_decorations_collection(decorations, c)),
                    );
                }
            },
        );
    }

    pub fn toggle_csv(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        if self.tab().csv.table.is_some() {
            let _ = self.commit_csv_edit(None, w, c);
            self.tab_mut().csv.table = None;
            self.dismiss(w, c);
            return Ok(());
        }
        let tab = self.tab();
        ensure!(
            !tab.loading && !tab.asleep && !tab.editor.read(c).is_composing(),
            "请等待文件加载"
        );
        ensure!(
            is_csv(&tab.s.lang) && !tab.hex() && !tab.viewing(),
            "请先打开 CSV 或 TSV 文件"
        );
        self.dismiss(w, c);
        let t = self.tab_mut();
        if let Some(reader) = &mut t.big {
            reader.tail = false;
        }
        let version = Version::of(t);
        t.csv.table = Some(Box::new(Table {
            version,
            history: vec![None],
            loading_focus: c.focus_handle(),
            page: None,
            ticket: None,
            edit: None,
            undo: Vec::new(),
            redo: Vec::new(),
            _table_sub: None,
        }));
        t.csv.focus(w, c);
        self.csv_page(0, w, c);
        Ok(())
    }

    fn make_table_entity(
        &mut self,
        key: String,
        grid: Grid,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> (Entity<TableState<Grid>>, Subscription) {
        let entity = c.new(|c| {
            TableState::new(grid, w, c)
                .cell_selectable(true)
                .row_header(false)
                .row_selectable(false)
                .col_selectable(false)
                .col_movable(false)
                .sortable(false)
                .loop_selection(false)
        });
        let sub = c.subscribe_in(&entity, w, move |d, _, ev: &TableEvent, w, c| {
            if d.tab().s.key != key {
                return;
            }
            match *ev {
                TableEvent::DoubleClickedCell(row, col) if col >= 1 => {
                    if d.tab().writable() {
                        d.start_csv_edit(EditTarget::Cell(row, col - 1), w, c);
                    }
                }
                TableEvent::SelectCell(row, col) => {
                    let commit = d.tab().csv.table.as_ref().and_then(|tb| {
                        tb.edit.as_ref().and_then(|e| {
                            let same = matches!(e.target, EditTarget::Cell(r, dc) if r == row && dc + 1 == col);
                            (!same).then_some(())
                        })
                    });
                    if commit.is_some()
                        && let Err(err) = d.commit_csv_edit(None, w, c)
                    {
                        d.warn(err);
                    }
                    c.notify();
                }
                _ => {}
            }
        });
        (entity, sub)
    }

    pub fn csv_is_editing(&self, w: &Window, c: &App) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|t| t.csv.table.as_ref())
            .and_then(|tb| tb.edit.as_ref())
            .is_some_and(|e| e.input.read(c).focus_handle(c).is_focused(w))
    }

    pub fn csv_is_composing(&self, c: &App) -> bool {
        self.tabs
            .get(self.active)
            .and_then(|t| t.csv.table.as_ref())
            .and_then(|tb| tb.edit.as_ref())
            .is_some_and(|e| e.input.read(c).is_composing())
    }

    pub(super) fn start_csv_edit(
        &mut self,
        target: EditTarget,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        if !self.tab().writable() {
            return;
        }
        let Some((original, editable, on_first_page)) =
            self.tab().csv.table.as_ref().and_then(|tb| {
                let page = tb.page.as_ref()?;
                let grid = page.read(c).delegate();
                let val = match target {
                    EditTarget::Cell(row, data_col) => {
                        if row >= grid.rows.len() || data_col >= grid.widths.len() {
                            return None;
                        }
                        grid.rows[row].get(data_col).cloned().unwrap_or_default()
                    }
                    EditTarget::Header(data_col) => {
                        if grid.header_span.is_none() || data_col >= grid.widths.len() {
                            return None;
                        }
                        grid.header.get(data_col).cloned().unwrap_or_default()
                    }
                };
                Some((val, grid.editable, grid.header_span.is_some()))
            })
        else {
            return;
        };
        if !editable || (matches!(target, EditTarget::Header(_)) && !on_first_page) {
            return;
        }
        let multiline = original.contains(['\n', '\r']);
        let initial = original.clone();
        let input = c.new(|c| {
            let mut st = TextareaState::new(w, c).default_value(initial);
            if multiline {
                st = st.auto_grow(1, 3);
            } else {
                st = st.auto_grow(1, 1);
            }
            st
        });
        input.update(c, |st, c| {
            st.focus(w, c);
            st.select_all(w, c);
        });
        if let Some(tb) = self.tab_mut().csv.table.as_mut() {
            tb.edit = Some(CellEdit {
                target,
                input,
                original,
                multiline,
            });
        }
        c.notify();
    }

    pub(super) fn cancel_csv_edit(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if let Some(tb) = self.tab_mut().csv.table.as_mut() {
            tb.edit = None;
        }
        self.tab().csv.focus(w, c);
        c.notify();
    }

    pub(super) fn commit_csv_edit(
        &mut self,
        advance: Option<(isize, isize)>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let Some(edit) = self
            .tab_mut()
            .csv
            .table
            .as_mut()
            .and_then(|tb| tb.edit.take())
        else {
            return Ok(());
        };
        let new_val = edit.input.read(c).value().to_string();
        let next_sel = match (edit.target, advance) {
            (EditTarget::Cell(r, dc), Some((dr, dcol))) => {
                let (rows, cols) = self
                    .tab()
                    .csv
                    .table
                    .as_ref()
                    .and_then(|tb| tb.page.as_ref())
                    .map(|p| {
                        let g = p.read(c).delegate();
                        (g.rows.len(), g.widths.len())
                    })
                    .unwrap_or((0, 0));
                if rows == 0 || cols == 0 {
                    None
                } else {
                    let nr = (r as isize + dr).clamp(0, rows as isize - 1) as usize;
                    let nc = (dc as isize + dcol).clamp(0, cols as isize - 1) as usize;
                    Some((nr, nc + 1))
                }
            }
            (EditTarget::Cell(r, dc), None) => Some((r, dc + 1)),
            (EditTarget::Header(dc), _) => Some((0, dc + 1)),
        };
        if new_val == edit.original {
            if let Some((nr, nc)) = next_sel
                && let Some(page) = self
                    .tab()
                    .csv
                    .table
                    .as_ref()
                    .and_then(|tb| tb.page.as_ref())
                    .cloned()
            {
                page.update(c, |st, c| st.set_selected_cell(nr, nc, c));
            }
            if advance.is_some() {
                self.tab().csv.focus(w, c);
            }
            c.notify();
            return Ok(());
        }
        let patch = self
            .tab()
            .csv
            .table
            .as_ref()
            .and_then(|tb| tb.page.as_ref())
            .and_then(|page| {
                let g = page.read(c).delegate();
                match edit.target {
                    EditTarget::Cell(r, dc) => g.edit_cell_patch(r, dc, &new_val),
                    EditTarget::Header(dc) => g.edit_header_patch(dc, &new_val),
                }
            });
        if let Some((range, repl)) = patch {
            self.csv_apply_patch(range, repl, next_sel, true, w, c)?;
        }
        Ok(())
    }

    fn csv_apply_patch(
        &mut self,
        range: Range<usize>,
        replacement: String,
        next_cell: Option<(usize, usize)>,
        record_undo: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(self.tab().writable(), "当前文件为只读");
        let ed = self.tab().editor.clone();
        let text_len = ed.read(c).text().len();
        ensure!(
            range.start <= range.end && range.end <= text_len,
            "选区已发生变化"
        );
        let old_text = ed.read(c).text().slice(range.clone()).to_string();
        if record_undo && let Some(tb) = self.tab_mut().csv.table.as_mut() {
            tb.undo.push(CsvEditOp {
                start: range.start,
                old_text: old_text.clone(),
                new_text: replacement.clone(),
                cell: next_cell,
            });
            tb.redo.clear();
        }
        ed.update(c, |e, c| {
            let end = range.start + replacement.len();
            e.set_selected_range(range, c);
            e.replace(replacement, w, c);
            e.set_selected_range(end..end, c);
        });
        let tab = self.tab_mut();
        tab.change();
        let version = Version::of(tab);
        self.network.edited();
        self.csv_reload_page_sync(version, next_cell, w, c)?;
        Ok(())
    }

    fn csv_reload_page_sync(
        &mut self,
        version: Version,
        select_cell: Option<(usize, usize)>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let (key, text, cursor, prev_sel) = {
            let tab = self.tab();
            let Some(tb) = &tab.csv.table else {
                return Ok(());
            };
            let prev =
                select_cell.or_else(|| tb.page.as_ref().and_then(|p| p.read(c).selected_cell()));
            (
                tab.s.key.clone(),
                tab.editor.read(c).text().clone(),
                tb.history.last().cloned().flatten(),
                prev,
            )
        };
        let grid = match Source::Memory(text.clone()).read(version.tsv, cursor) {
            Ok(g) => g,
            Err(_) => {
                if let Some(tb) = self.tab_mut().csv.table.as_mut() {
                    tb.history.truncate(1);
                }
                Source::Memory(text).read(version.tsv, None)?
            }
        };
        let rows = grid.rows.len();
        let cols = 1 + grid.widths.len();
        if let Some(tb) = self.tab_mut().csv.table.as_mut() {
            tb.version = version;
            tb.ticket = None;
            tb.edit = None;
            if let Some(page) = &tb.page {
                page.update(c, |st, c| {
                    *st.delegate_mut() = grid;
                    st.refresh(c);
                    if let Some((r, col)) = prev_sel
                        && rows > 0
                        && cols > 1
                    {
                        st.set_selected_cell(r.min(rows - 1), col.min(cols - 1), c);
                    }
                });
                self.tab().csv.focus(w, c);
                c.notify();
                return Ok(());
            }
        }
        let (entity, sub) = self.make_table_entity(key, grid, w, c);
        if let Some((r, col)) = prev_sel
            && rows > 0
            && cols > 1
        {
            entity.update(c, |st, c| {
                st.set_selected_cell(r.min(rows - 1), col.min(cols - 1), c)
            });
        }
        if let Some(tb) = self.tab_mut().csv.table.as_mut() {
            tb.page = Some(entity);
            tb._table_sub = Some(sub);
        }
        self.tab().csv.focus(w, c);
        c.notify();
        Ok(())
    }

    pub fn csv_undo(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(self.tab().writable(), "CSV 只读表格");
        if self.csv_is_editing(w, c) {
            self.cancel_csv_edit(w, c);
            return Ok(());
        }
        let Some(op) = self
            .tab_mut()
            .csv
            .table
            .as_mut()
            .and_then(|tb| tb.undo.pop())
        else {
            return Ok(());
        };
        let range = op.start..(op.start + op.new_text.len());
        let res = self.csv_apply_patch(range, op.old_text.clone(), op.cell, false, w, c);
        if res.is_ok()
            && let Some(tb) = self.tab_mut().csv.table.as_mut()
        {
            tb.redo.push(op);
        }
        res
    }

    pub fn csv_redo(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(self.tab().writable(), "CSV 只读表格");
        let Some(op) = self
            .tab_mut()
            .csv
            .table
            .as_mut()
            .and_then(|tb| tb.redo.pop())
        else {
            return Ok(());
        };
        let range = op.start..(op.start + op.old_text.len());
        let res = self.csv_apply_patch(range, op.new_text.clone(), op.cell, false, w, c);
        if res.is_ok()
            && let Some(tb) = self.tab_mut().csv.table.as_mut()
        {
            tb.undo.push(op);
        }
        res
    }

    pub(super) fn csv_add_row(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let _ = self.commit_csv_edit(None, w, c);
        ensure!(self.tab().writable(), "CSV 只读表格");
        let eol = match self.tab().format.eol {
            Eol::Lf => "\n",
            Eol::Cr => "\r",
            _ => "\r\n",
        };
        let rope = self.tab().editor.read(c).text().clone();
        let Some((range, repl, target_row)) = self
            .tab()
            .csv
            .table
            .as_ref()
            .and_then(|tb| tb.page.as_ref())
            .map(|p| {
                let g = p.read(c).delegate();
                let (r, s) = g.append_row_patch(&rope, eol);
                (r, s, g.rows.len())
            })
        else {
            return Ok(());
        };
        self.csv_apply_patch(range, repl, Some((target_row, 1)), true, w, c)
    }

    pub(super) fn csv_delete_row(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let _ = self.commit_csv_edit(None, w, c);
        ensure!(self.tab().writable(), "CSV 只读表格");
        let rope = self.tab().editor.read(c).text().clone();
        let Some((range, repl, next_sel)) = self
            .tab()
            .csv
            .table
            .as_ref()
            .and_then(|tb| tb.page.as_ref())
            .and_then(|p| {
                let st = p.read(c);
                let (row, col) = st.selected_cell()?;
                let g = st.delegate();
                let (r, s) = g.delete_row_patch(row, &rope)?;
                let nr = row.min(g.rows.len().saturating_sub(2));
                Some((r, s, Some((nr, col))))
            })
        else {
            return Ok(());
        };
        self.csv_apply_patch(range, repl, next_sel, true, w, c)
    }

    pub(super) fn csv_add_column(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let _ = self.commit_csv_edit(None, w, c);
        ensure!(self.tab().writable(), "CSV 只读表格");
        let rope = self.tab().editor.read(c).text().clone();
        let tsv = self.tab().s.lang == "tsv";
        let Some((new_col_idx, header_name)) = self
            .tab()
            .csv
            .table
            .as_ref()
            .and_then(|tb| tb.page.as_ref())
            .map(|p| {
                let cols = p.read(c).delegate().widths.len();
                (cols, format!("列{}", cols + 1))
            })
        else {
            return Ok(());
        };
        let next_text = records::append_column_text(&rope, tsv, &header_name);
        self.csv_apply_patch(
            0..rope.len(),
            next_text,
            Some((0, new_col_idx + 1)),
            true,
            w,
            c,
        )
    }

    pub(super) fn csv_delete_column(
        &mut self,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let _ = self.commit_csv_edit(None, w, c);
        ensure!(self.tab().writable(), "CSV 只读表格");
        let rope = self.tab().editor.read(c).text().clone();
        let tsv = self.tab().s.lang == "tsv";
        let Some((data_col, cols_after)) = self
            .tab()
            .csv
            .table
            .as_ref()
            .and_then(|tb| tb.page.as_ref())
            .and_then(|p| {
                let st = p.read(c);
                let (_, col) = st.selected_cell()?;
                let total = st.delegate().widths.len();
                if col < 1 || total <= 1 {
                    return None;
                }
                Some((col - 1, total - 1))
            })
        else {
            return Ok(());
        };
        let Some(next_text) = records::delete_column_text(&rope, tsv, data_col) else {
            return Ok(());
        };
        let next_col = data_col.min(cols_after.saturating_sub(1)) + 1;
        self.csv_apply_patch(0..rope.len(), next_text, Some((0, next_col)), true, w, c)
    }

    fn csv_page(&mut self, direction: i8, w: &mut Window, c: &mut Context<Self>) {
        let _ = self.commit_csv_edit(None, w, c);
        let t = self.tab_mut();
        let Some(table) = &mut t.csv.table else {
            return;
        };
        if table.ticket.is_some() {
            return;
        }
        let cursor = match direction {
            1 => {
                let Some(next) = table
                    .page
                    .as_ref()
                    .and_then(|p| p.read(c).delegate().next.clone())
                else {
                    return;
                };
                Some(next)
            }
            -1 if table.history.len() > 1 => table.history[table.history.len() - 2].clone(),
            0 => None,
            _ => return,
        };
        let source = match (&t.big, &t.s.path) {
            (Some(reader), Some(path)) => {
                Source::Disk(path.clone(), t.format.encoding, reader.page.stamp.clone())
            }
            _ => Source::Memory(t.editor.read(c).text().clone()),
        };
        let key = t.s.key.clone();
        let version = table.version;
        let ticket = Arc::new(());
        table.ticket = Some(ticket.clone());
        let request = cursor.clone();
        self.work(
            move || Ok(source.read(version.tsv, request)),
            move |d, result, w, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let foreground =
                    i == d.active && !d.in_settings() && d.panel == crate::commands::Panel::None;
                let t = &mut d.tabs[i];
                if Version::of(t) != version {
                    return;
                }
                let Some(table) = &mut t.csv.table else {
                    return;
                };
                if !table
                    .ticket
                    .as_ref()
                    .is_some_and(|id| Arc::ptr_eq(id, &ticket))
                {
                    return;
                }
                table.ticket = None;
                match result {
                    Ok(grid) => {
                        match direction {
                            1 => table.history.push(cursor),
                            -1 => {
                                table.history.pop();
                            }
                            _ => table.history.truncate(1),
                        }
                        let (entity, sub) = d.make_table_entity(key.clone(), grid, w, c);
                        let Some(i) = d.index(&key) else {
                            return;
                        };
                        let t = &mut d.tabs[i];
                        let Some(table) = &mut t.csv.table else {
                            return;
                        };
                        table.page = Some(entity);
                        table._table_sub = Some(sub);
                        if foreground {
                            t.csv.focus(w, c);
                        }
                    }
                    Err(e) => {
                        if table.page.is_none() {
                            t.csv.table = None;
                            if foreground {
                                t.editor.update(c, |e, c| e.focus(w, c));
                            }
                        }
                        d.warn(e);
                    }
                }
                c.notify();
            },
        );
        c.notify();
    }
}
