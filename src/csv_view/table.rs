use super::{Desk, EditTarget, Grid, tint};
use crate::{fluent::colors, fluent_icons::icon, i18n::tr};
use gpui_kit::{
    component::{
        Disableable as _,
        button::{Button, ButtonVariants},
        input::Textarea,
        spinner::Spinner,
        table::{Column, DataTable, TableDelegate, TableState},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};

// Keep layout and tooltips bounded for long fields. Copy always uses the
// original unquoted cell, preserving embedded newlines and leading zeros.
fn preview(text: &str) -> String {
    let stop = text.floor_char_boundary(512.min(text.len()));
    let mut label = text[..stop]
        .replace("\r\n", " ↵ ")
        .replace(['\n', '\r'], " ↵ ");
    if stop < text.len() {
        label.push('…');
    }
    label
}

impl Grid {
    fn cell(&self, row: usize, col: usize) -> Option<String> {
        if col == 0 {
            return Some((self.record + row as u64).to_string());
        }
        self.rows.get(row)?.get(col - 1).cloned()
    }
    fn label(&self, row: usize, col: usize) -> String {
        if col == 0 {
            return (self.record + row as u64).to_string();
        }
        self.rows
            .get(row)
            .and_then(|r| r.get(col - 1))
            .map_or_else(String::new, |v| preview(v))
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        1 + self.widths.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }
    fn column(&self, col: usize, _: &App) -> Column {
        if col == 0 {
            return Column::new("index", "#")
                .width(px(72.))
                .text_right()
                .fixed_left()
                .resizable(false);
        }
        let label = self
            .header
            .get(col - 1)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("#{col}"), |s| preview(s));
        let width = (self.widths[col - 1] as f32 * 8. + 38.).clamp(108., 340.);
        Column::new(format!("field-{col}"), label)
            .width(px(width))
            .min_width(px(60.))
    }
    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        c: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let p = colors(c);
        let label = self.column(col, c).name;
        div()
            .w_full()
            .truncate()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if col == 0 { p.hint } else { tint(p, col - 1) })
            .child(label)
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        c: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let p = colors(c);
        let label: SharedString = self.label(row, col).into();
        div()
            .id(("csv-cell", col))
            .debug_selector(move || format!("csv-cell-{row}-{col}"))
            .w_full()
            .min_w_0()
            .truncate()
            .text_color(if col == 0 { p.hint } else { p.ink })
            .child(label.clone())
            .tooltip(move |w, c| Tooltip::new(label.clone()).build(w, c))
    }
    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.label(row, col).into())
    }
    fn row_label(&self, row: usize, _: &App) -> Option<SharedString> {
        Some(format!("#{}", self.record + row as u64).into())
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        c: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(colors(c).hint)
            .child(tr("暂无记录"))
    }
}

impl Desk {
    pub fn csv_table(&self, c: &Context<Self>) -> Div {
        let p = colors(c);
        let root = div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .bg(p.paper)
            .overflow_hidden()
            .debug_selector(|| "csv-grid".into());
        let Some(table) = &self.tab().csv.table else {
            return root;
        };
        let Some(entity) = &table.page else {
            return root
                .track_focus(&table.loading_focus)
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(Spinner::new().color(p.accent))
                .child(tr("正在读取表格…"));
        };
        let grid = entity.read(c).delegate();
        let editable = grid.editable && self.tab().writable();
        let busy = table.ticket.is_some();
        let selected_cell = entity.read(c).selected_cell();
        let pager = |direction: i8, name: &'static str, glyph: &'static str, enabled: bool| {
            Button::new(name)
                .ghost()
                .compact()
                .rounded(px(4.))
                .h(px(28.))
                .w(px(28.))
                .px_0()
                .disabled(!enabled || busy)
                .debug_selector(move || format!("csv-page-{direction}"))
                .accessibility_label(tr(name))
                .tooltip(tr(name))
                .child(icon(glyph, 14.))
                .on_click(c.listener(move |d, _, w, c| d.csv_page(direction, w, c)))
        };
        let range = if grid.rows.is_empty() {
            tr("暂无记录")
        } else {
            format!(
                "{}–{} {}  ·  {} {}",
                grid.record,
                grid.record + grid.rows.len() as u64 - 1,
                tr("条记录"),
                grid.widths.len(),
                tr("个字段")
            )
        };
        let footer = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .flex_shrink_0()
            .h(px(36.))
            .px(px(8.))
            .border_t_1()
            .border_color(p.line)
            .text_size(px(12.))
            .text_color(p.hint)
            .child(div().flex_1().min_w_0().truncate().child(range))
            .children(busy.then(|| Spinner::new().color(p.accent)))
            .child(pager(
                0,
                "返回首页",
                "chevrons-left",
                table.history.len() > 1,
            ))
            .child(pager(-1, "上一页", "chevron-left", table.history.len() > 1))
            .child(div().px(px(4.)).child(table.history.len().to_string()))
            .child(pager(1, "下一页", "chevron-right", grid.next.is_some()));

        let edit_bar = editable.then(|| {
            let coord = match table.edit.as_ref().map(|e| e.target) {
                Some(EditTarget::Cell(r, dc)) => {
                    let col_name = grid
                        .header
                        .get(dc)
                        .filter(|s| !s.is_empty())
                        .cloned()
                        .unwrap_or_else(|| format!("#{}", dc + 1));
                    format!("R{} · {}", grid.record + r as u64, preview(&col_name))
                }
                Some(EditTarget::Header(dc)) => format!("{} · #{}", tr("表头"), dc + 1),
                None => match selected_cell {
                    Some((r, col)) if col >= 1 => {
                        let col_name = grid
                            .header
                            .get(col - 1)
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .unwrap_or_else(|| format!("#{col}"));
                        format!("R{} · {}", grid.record + r as u64, preview(&col_name))
                    }
                    Some((r, _)) => format!("R{}", grid.record + r as u64),
                    None => tr("未选择单元格"),
                },
            };
            let has_row = selected_cell.is_some_and(|(r, _)| r < grid.rows.len());
            let has_del_col =
                selected_cell.is_some_and(|(_, col)| col >= 1) && grid.widths.len() > 1;
            let on_first_page = grid.header_span.is_some();
            let header_col =
                selected_cell.and_then(|(_, col)| (col >= 1 && on_first_page).then_some(col - 1));
            let center = if let Some(edit) = &table.edit {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "csv-cell-input".into())
                            .child(Textarea::new(&edit.input)),
                    )
                    .child(
                        Button::new("csv-edit-apply")
                            .ghost()
                            .compact()
                            .h(px(26.))
                            .w(px(26.))
                            .px_0()
                            .tooltip(tr("应用"))
                            .accessibility_label(tr("应用"))
                            .child(icon("check", 13.))
                            .on_click(c.listener(|d, _, w, c| {
                                if let Err(e) = d.commit_csv_edit(None, w, c) {
                                    d.warn(e);
                                }
                            })),
                    )
                    .child(
                        Button::new("csv-edit-cancel")
                            .ghost()
                            .compact()
                            .h(px(26.))
                            .w(px(26.))
                            .px_0()
                            .tooltip(tr("取消"))
                            .accessibility_label(tr("取消"))
                            .child(icon("x", 13.))
                            .on_click(c.listener(|d, _, w, c| d.cancel_csv_edit(w, c))),
                    )
                    .into_any_element()
            } else {
                let target_cell =
                    selected_cell.and_then(|(r, col)| (col >= 1).then_some((r, col - 1)));
                let text = match target_cell {
                    Some((r, dc)) => {
                        let raw = grid
                            .rows
                            .get(r)
                            .and_then(|row| row.get(dc))
                            .map(|s| preview(s))
                            .unwrap_or_default();
                        if raw.is_empty() {
                            tr("双击单元格或按 Enter 编辑")
                        } else {
                            raw
                        }
                    }
                    None => tr("双击单元格或按 Enter 编辑"),
                };
                div()
                    .id("csv-cell-preview")
                    .flex_1()
                    .min_w_0()
                    .h(px(26.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.main)
                    .text_size(px(12.5))
                    .text_color(if target_cell.is_some() { p.ink } else { p.hint })
                    .cursor_text()
                    .overflow_hidden()
                    .child(div().flex_1().min_w_0().truncate().child(text))
                    .on_click(c.listener(move |d, _, w, c| {
                        if let Some((r, dc)) = target_cell {
                            d.start_csv_edit(EditTarget::Cell(r, dc), w, c);
                        }
                    }))
                    .into_any_element()
            };
            let tool_btn =
                |id: &'static str, glyph: &'static str, label_key: &'static str, enabled: bool| {
                    Button::new(id)
                        .ghost()
                        .compact()
                        .rounded(px(4.))
                        .h(px(26.))
                        .px(px(6.))
                        .gap(px(3.))
                        .text_size(px(12.))
                        .disabled(!enabled || busy)
                        .debug_selector(move || id.into())
                        .tooltip(tr(label_key))
                        .accessibility_label(tr(label_key))
                        .child(icon(glyph, 12.))
                        .child(tr(label_key))
                };
            div()
                .debug_selector(|| "csv-edit-bar".into())
                .flex()
                .items_center()
                .gap(px(6.))
                .flex_shrink_0()
                .min_h(px(36.))
                .px(px(8.))
                .py(px(4.))
                .border_b_1()
                .border_color(p.line)
                .bg(p.rail)
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(140.))
                        .truncate()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(p.main)
                        .border_1()
                        .border_color(p.line)
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(coord),
                )
                .child(center)
                .when_some(header_col, |b, dc| {
                    b.child(
                        tool_btn("csv-edit-header", "pencil", "编辑表头", true).on_click(
                            c.listener(move |d, _, w, c| {
                                d.start_csv_edit(EditTarget::Header(dc), w, c);
                            }),
                        ),
                    )
                })
                .child(
                    tool_btn("csv-add-row", "plus", "添加行", true).on_click(c.listener(
                        |d, _, w, c| {
                            if let Err(e) = d.csv_add_row(w, c) {
                                d.warn(e);
                            }
                        },
                    )),
                )
                .child(
                    tool_btn("csv-del-row", "trash-2", "删除行", has_row).on_click(c.listener(
                        |d, _, w, c| {
                            if let Err(e) = d.csv_delete_row(w, c) {
                                d.warn(e);
                            }
                        },
                    )),
                )
                .child(
                    tool_btn("csv-add-col", "columns-2", "添加列", true).on_click(c.listener(
                        |d, _, w, c| {
                            if let Err(e) = d.csv_add_column(w, c) {
                                d.warn(e);
                            }
                        },
                    )),
                )
                .child(
                    tool_btn("csv-del-col", "minus", "删除列", has_del_col).on_click(c.listener(
                        |d, _, w, c| {
                            if let Err(e) = d.csv_delete_column(w, c) {
                                d.warn(e);
                            }
                        },
                    )),
                )
        });
        root.on_key_down(c.listener(|d, e: &KeyDownEvent, w, c| {
            let k = &e.keystroke;
            if d.csv_is_editing(w, c) {
                if d.csv_is_composing(c) {
                    return;
                }
                let multiline = d
                    .tab()
                    .csv
                    .table
                    .as_ref()
                    .and_then(|tb| tb.edit.as_ref())
                    .is_some_and(|ed| ed.multiline);
                if k.key == "escape" && !k.modifiers.control && !k.modifiers.alt {
                    d.cancel_csv_edit(w, c);
                    c.stop_propagation();
                    w.prevent_default();
                } else if k.key == "enter"
                    && !k.modifiers.control
                    && !k.modifiers.alt
                    && (!multiline || !k.modifiers.shift)
                {
                    if let Err(err) = d.commit_csv_edit(Some((1, 0)), w, c) {
                        d.warn(err);
                    }
                    c.stop_propagation();
                    w.prevent_default();
                } else if k.key == "tab" && !k.modifiers.control && !k.modifiers.alt {
                    let dir = if k.modifiers.shift { -1 } else { 1 };
                    if let Err(err) = d.commit_csv_edit(Some((0, dir)), w, c) {
                        d.warn(err);
                    }
                    c.stop_propagation();
                    w.prevent_default();
                }
                return;
            }
            if k.modifiers == Modifiers::control()
                && k.key.eq_ignore_ascii_case("c")
                && let Some(entity) = d.tab().csv.table.as_ref().and_then(|t| t.page.as_ref())
                && let state = entity.read(c)
                && let Some((row, col)) = state.selected_cell()
                && let Some(text) = state.delegate().cell(row, col)
            {
                c.write_to_clipboard(ClipboardItem::new_string(text));
                c.stop_propagation();
                w.prevent_default();
                d.info("已复制单元格");
                c.notify();
            } else if matches!(k.key.as_str(), "enter" | "f2")
                && !k.modifiers.control
                && !k.modifiers.alt
                && !k.modifiers.shift
                && d.tab().writable()
                && let Some(entity) = d.tab().csv.table.as_ref().and_then(|t| t.page.as_ref())
                && let Some((row, col)) = entity.read(c).selected_cell()
                && col >= 1
            {
                d.start_csv_edit(EditTarget::Cell(row, col - 1), w, c);
                c.stop_propagation();
                w.prevent_default();
            }
        }))
        .when_some(edit_bar, |b, bar| b.child(bar))
        .child(
            div().min_w_0().min_h_0().flex_1().overflow_hidden().child(
                DataTable::new(entity)
                    .stripe(true)
                    .bordered(false)
                    .scroll_bounce(false)
                    .accessibility_label(tr(if editable {
                        "CSV 表格"
                    } else {
                        "CSV 只读表格"
                    })),
            ),
        )
        .child(footer)
    }
}
