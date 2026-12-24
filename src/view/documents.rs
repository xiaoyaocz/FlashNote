use super::*;
use crate::{
    app::Reader,
    preview::{Content, Viewer},
};
use gpui_kit::component::spinner::Spinner;

pub(super) fn busy(c: &Cx, text: &'static str) -> Stateful<Div> {
    row()
        .id("reader-progress")
        .debug_selector(|| "reader-progress".into())
        .role(Role::Status)
        .gap(px(9.))
        .px(px(14.))
        .py(px(9.))
        .child(Spinner::new().color(colors(c).accent))
        .child(label(c, text))
}

impl Desk {
    pub(super) fn large_notice(&self, c: &Cx, width: f32, r: &Reader) -> Stateful<Div> {
        let p = colors(c);
        let message = if r.allow_edit {
            "已启用分页阅读，暂停编辑、语法高亮和实时预览。需要修改时可选择「启用编辑」。"
        } else {
            "已启用分页阅读，编辑、语法高亮和实时预览不可用。仍可查找、换行和复制。"
        };
        col()
            .id("large-notice")
            .debug_selector(|| "large-notice".into())
            .role(Role::Status)
            .absolute()
            .top(px(10.))
            .right(px(16.))
            .occlude()
            .w(px((width - 32.).min(395.)))
            .bg(p.surface)
            .border_color(p.control_edge())
            .border_1()
            .rounded(px(9.))
            .shadow_lg()
            .px(px(14.))
            .py(px(9.))
            .gap(px(5.))
            .child(
                row()
                    .child(ico("info", 16.).text_color(p.accent))
                    .child(
                        label(c, format!("{}  ·  {}", tr("大文件模式"), human(r.page.len)))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(gap())
                    .child(action(c, "x", "关闭", C::LargeNotice(false))),
            )
            .child(label(c, message).line_height(px(20.)))
            .child(
                row()
                    .child(button(c, "不再提示", C::LargeNotice(true)).text_color(p.accent))
                    .child(gap())
                    .child(secondary(c, "知道了", C::LargeNotice(false))),
            )
    }

    pub(super) fn document_view(&self, c: &Cx, width: f32) -> Div {
        let p = colors(c);
        let v = self.tab().viewer.as_ref().unwrap();
        if v.is_image() {
            return self.image_viewer_view(c, v, width);
        }
        let count = v.sheet.as_ref().map(|s| s.total).unwrap_or(0);
        let title = v.sheet.as_ref().map_or("", |s| s.title.as_str());
        let mut page = col()
            .flex_1()
            .min_w_0()
            .bg(p.track)
            .overflow_hidden()
            .debug_selector(|| "document-viewer".into());
        let nav = row()
            .bg(p.surface)
            .gap(px(1.))
            .px(px(9.))
            .h(px(40.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.line)
            .when(width > 530., |b| {
                b.child(action(c, "chevrons-left", "开头", C::Page(-2)))
            })
            .child(action(c, "chevron-left", "上一页", C::Page(-1)))
            .child(
                div()
                    .min_w(px(54.))
                    .text_center()
                    .text_size(px(13.))
                    .child(if count == 0 {
                        "…".to_owned()
                    } else {
                        format!("{} / {}", v.page + 1, count)
                    }),
            )
            .child(action(c, "chevron-right", "下一页", C::Page(1)))
            .when(width > 530., |b| {
                b.child(action(c, "chevrons-right", "末尾", C::Page(2)))
            })
            .child(gap())
            .when(width > 450., |b| {
                b.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(p.muted)
                        .text_size(px(13.))
                        .child(title.to_owned()),
                )
            })
            .child(gap())
            .child(
                button(c, "−", C::Zoom(-1.))
                    .text_size(px(19.))
                    .aria_label(tr("缩小")),
            )
            .child(button(c, format!("{}%", v.zoom), C::Zoom(0.)).aria_label(tr("重置缩放")))
            .child(
                button(c, "+", C::Zoom(1.))
                    .text_size(px(18.))
                    .aria_label(tr("放大")),
            );
        page = page.child(nav);
        let body = col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .px(px(12.));
        page = if let Some(err) = v.error.as_ref() {
            page.child(
                body.child(ico("circle-alert", 24.).text_color(p.warn))
                    .child(label(c, crate::i18n::message(err)).text_center())
                    .child(
                        row()
                            .child(secondary(c, "重新载入", C::Reload))
                            .child(solid(c, "以 HEX 模式查看", C::Hex)),
                    ),
            )
        } else if v.busy() || v.sheet.is_none() {
            page.child(body.child(busy(c, "正在加载预览…")))
        } else {
            page.child(self.sheet_view(c, v, width))
        };
        page.child(
            row()
                .flex_shrink_0()
                .h(px(31.))
                .border_t_1()
                .border_color(p.line)
                .bg(p.surface)
                .px(px(14.))
                .gap(px(7.))
                .child(ico("file-text", 14.).text_color(p.accent))
                .child(caption(c, format!("{}  ·  {}", v.kind, tr("只读"))))
                .when(width >= 540. && v.kind != "PDF", |b| {
                    b.child(rule(c))
                        .child(caption(c, "内容预览，排版可能与原文不同"))
                })
                .child(gap())
                .child(caption(c, human(self.tab().big.as_ref().unwrap().page.len))),
        )
    }

    fn sheet_view(&self, c: &Cx, v: &Viewer, width: f32) -> Div {
        let sheet = v.sheet.as_ref().unwrap();
        let p = colors(c);
        let scale = v.zoom as f32 / 100.;
        let pdf = v.kind == "PDF";
        let inset = if pdf || v.kind == "Excel" {
            0.
        } else {
            (width * 0.048).min(48.) * scale
        };
        let max_cols = sheet
            .blocks
            .iter()
            .filter_map(|b| {
                if let Content::Row(cells) = b {
                    Some(cells.len())
                } else {
                    None
                }
            })
            .max()
            .unwrap_or(0);
        let natural =
            (width - 42.).clamp(230., if v.kind == "PowerPoint" { 1080. } else { 880. }) * scale;
        let paper_width = natural.max(max_cols as f32 * 134. * scale + 2. * inset);
        let cell_width = (paper_width - 2. * inset - 2.) / max_cols.max(1) as f32;
        let mut paper = col()
            .flex_shrink_0()
            .bg(p.main)
            .text_color(p.ink)
            .shadow_md()
            .rounded(px(4.))
            .p(px(inset))
            .w(px(paper_width))
            .min_h(px(if v.kind == "PowerPoint" {
                paper_width * 0.5625
            } else if pdf || max_cols > 0 {
                0.
            } else {
                paper_width * 1.24
            }))
            .text_size(px(15. * scale))
            .line_height(px(25. * scale));
        for (i, b) in sheet.blocks.iter().enumerate() {
            paper = match b {
                Content::Heading(s) => paper.child(
                    div()
                        .flex_shrink_0()
                        .mb(px(15. * scale))
                        .text_size(px(23. * scale))
                        .line_height(px(33. * scale))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_normal()
                        .child(s.clone()),
                ),
                Content::Text(s) => paper.child(
                    div()
                        .flex_shrink_0()
                        .mb(px(10. * scale))
                        .whitespace_normal()
                        .child(s.clone()),
                ),
                Content::Row(cells) => paper.child(
                    row()
                        .flex_shrink_0()
                        .gap_0()
                        .items_stretch()
                        .text_size(px(13. * scale))
                        .line_height(px(20. * scale))
                        .border_b_1()
                        .border_color(p.line)
                        .when(i == 0, |r| r.bg(p.wash).font_weight(FontWeight::SEMIBOLD))
                        .when(i > 0 && i % 2 == 0, |r| r.bg(p.hover))
                        .children(cells.iter().map(|s| {
                            div()
                                .flex_shrink_0()
                                .w(px(cell_width))
                                .px(px(9. * scale))
                                .py(px(6. * scale))
                                .overflow_hidden()
                                .whitespace_normal()
                                .border_r_1()
                                .border_color(p.line)
                                .child(s.clone())
                        })),
                ),
                Content::Picture(data, ratio) => {
                    let fit = paper_width - 2. * inset;
                    paper.child(
                        img(data.clone())
                            .flex_shrink_0()
                            .w(px(fit))
                            .h(px(fit * ratio))
                            .object_fit(ObjectFit::Contain),
                    )
                }
            };
        }
        let space = ((width - paper_width) / 2.).max(16.);
        let id = format!("sheet-{}-{}", self.tab().load_id, sheet.index);
        col().flex_1().min_w_0().overflow_hidden().child(
            col()
                .size_full()
                .overflow_scrollbar()
                .id(SharedString::from(id))
                .child(
                    col()
                        .flex_shrink_0()
                        .py(px(18.))
                        .pl(px(space))
                        .w(px(paper_width + space + 16.))
                        .child(paper),
                ),
        )
    }
}
