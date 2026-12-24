//! The normal editor numbers its buffer. A reader buffer is only a page,
//! with extra breaks inserted to shape exceptionally long lines.
use super::*;

/// Paint outside the read-only buffer so copying, selecting and searching
/// never include labels. Use the current layout's horizontal scroll position.
pub(super) fn hex_header(c: &Cx, size: f32) -> Div {
    let desk = c.entity();
    let p = colors(c);
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(size * 1.6 + 8.))
        .bg(p.paper)
        .border_b_1()
        .border_color(p.line)
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, c| {
                    let d = desk.read(c);
                    let t = d.tab();
                    let Some(r) = t.big.as_ref().filter(|r| r.page.hex) else {
                        return;
                    };
                    let e = t.editor.read(c);
                    let x = e.input_bounds().left()
                        + e.text_origin_offset().unwrap_or_default()
                        + e.scroll_offset().x;
                    let digits = if r.page.len > 1 << 32 { 16 } else { 8 };
                    let label = format!(
                        "{:<digits$}  00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F   ASCII",
                        "OFFSET"
                    );
                    let run = TextRun {
                        len: label.len(),
                        font: font(Theme::global(c).mono_font_family.clone()),
                        color: p.accent,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = w
                        .text_system()
                        .shape_line(label.into(), px(size), &[run], None);
                    let at = point(x, bounds.top());
                    let _ = line.paint(at, bounds.size.height, TextAlign::Left, None, w, c);
                },
            )
            .size_full(),
        )
}

fn label_size(d: &Desk) -> f32 {
    (d.cfg.font_size * 0.85).clamp(10., 30.)
}

pub(super) fn page_gutter_width(d: &Desk) -> f32 {
    let t = d.tab();
    let Some(r) = t.big.as_ref().filter(|r| t.s.numbers && !r.page.hex) else {
        return 0.;
    };
    // The byte length is a stable upper bound while the index is still
    // being built. Turning a page should not move the text horizontally.
    let digits = (r.page.len.saturating_add(1).ilog10() + 1).max(3);
    16. + digits as f32 * label_size(d) * 0.6
}

pub(super) fn page_gutter(c: &Cx, width: f32) -> Div {
    let desk = c.entity();
    div()
        .absolute()
        .left_0()
        .top(px(12.))
        .bottom_0()
        .w(px(width))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, c| {
                    let d = desk.read(c);
                    let t = d.tab();
                    let Some(r) = &t.big else { return };
                    let e = t.editor.read(c);
                    let (Some(rows), Some(height)) = (e.visible_row_range(), e.line_height())
                    else {
                        return;
                    };
                    let active = e.cursor_position().line;
                    let size = px(label_size(d));
                    let p = colors(c);
                    // Use the editor's just-painted row geometry, including
                    // fractional scrolling and the current zoom.
                    let labels = rows
                        .take(512)
                        .filter_map(|row| {
                            let top = e.row_bounds(row)?.top();
                            let row = row as u32;
                            let n = r.page.line_at(row);
                            if row > 0 && n.is_some() && n == r.page.line_at(row - 1) {
                                return None;
                            }
                            let label = n.map_or_else(|| "…".to_owned(), |n| n.to_string());
                            Some((top, row == active, label))
                        })
                        .collect::<Vec<_>>();
                    for (top, current, label) in labels {
                        let run = TextRun {
                            len: label.len(),
                            font: font("Consolas"),
                            color: if current { p.accent } else { p.muted },
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = w.text_system().shape_line(label.into(), size, &[run], None);
                        let at = point(bounds.right() - px(8.) - line.width, top);
                        let _ = line.paint(at, height, TextAlign::Left, None, w, c);
                    }
                },
            )
            .size_full(),
        )
}
