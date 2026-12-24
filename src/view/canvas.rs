//! Shared interactive preview canvas for raster images and live SVG preview.
//! Supports smooth GPU-scaled zooming, left-drag panning, double-click Fit/100%,
//! and checkerboard/light/dark transparency backdrops with zero per-frame allocs.
use super::*;
use crate::{
    commands::MediaCmd as M,
    image_view::{CanvasBg, CanvasState},
    preview::Viewer,
};
use std::sync::LazyLock;

static CHECKER_TILE: LazyLock<Arc<RenderImage>> = LazyLock::new(|| {
    const SIZE: u32 = 256;
    const CELL: u32 = 16;
    let mut data = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let light = ((x / CELL) + (y / CELL)).is_multiple_of(2);
            let v: u8 = if light { 242 } else { 216 };
            let i = ((y * SIZE + x) * 4) as usize;
            data[i] = v;
            data[i + 1] = v;
            data[i + 2] = v;
            data[i + 3] = 255;
        }
    }
    let rgba = image::RgbaImage::from_raw(SIZE, SIZE, data).expect("checker tile");
    Arc::new(RenderImage::new([image::Frame::new(rgba)]))
});

fn paint_backdrop(w: &mut Window, vis: Bounds<Pixels>, bg: CanvasBg) {
    match bg {
        CanvasBg::Light => {
            w.paint_quad(fill(vis, rgb(0xffffff)));
        }
        CanvasBg::Dark => {
            w.paint_quad(fill(vis, rgb(0x1b1d20)));
        }
        CanvasBg::Checker => {
            let tile = CHECKER_TILE.clone();
            let step = 256.0f32;
            let left = f32::from(vis.left());
            let top = f32::from(vis.top());
            let right = f32::from(vis.right());
            let bottom = f32::from(vis.bottom());
            let mut y = top;
            while y < bottom {
                let mut x = left;
                while x < right {
                    let tile_bounds = Bounds::new(point(px(x), px(y)), size(px(step), px(step)));
                    let _ =
                        w.paint_image(vis, tile_bounds, Corners::default(), tile.clone(), 0, false);
                    x += step;
                }
                y += step;
            }
        }
    }
}

fn bg_icon(bg: CanvasBg) -> &'static str {
    match bg {
        CanvasBg::Checker => "grid-2x2",
        CanvasBg::Light => "sun",
        CanvasBg::Dark => "moon",
    }
}

#[allow(clippy::too_many_arguments)]
fn media_canvas(
    c: &Cx,
    id: &'static str,
    is_svg: bool,
    image: Arc<RenderImage>,
    content_w: f32,
    content_h: f32,
    max_fit: f32,
    crop: Option<(f32, f32, f32, f32)>,
    canvas_state: &CanvasState,
) -> Stateful<Div> {
    let p = colors(c);
    let bg = canvas_state.bg;
    let viewport = canvas_state.viewport.clone();
    let dpr_cell = canvas_state.dpr.clone();
    let zoom = canvas_state.zoom;
    let pan = canvas_state.pan;
    let border_color = p.line;
    let backdrop = p.track;

    div()
        .id(id)
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .bg(backdrop)
        .cursor_grab()
        .active(|b| b.cursor_grabbing())
        .on_scroll(c.listener(move |d, ev: &ScrollEvent, _, c| {
            let dy = f32::from(ev.delta.pixel_delta(px(30.)).y);
            if dy.abs() < 0.01 {
                return;
            }
            if is_svg {
                if let Some(svg) = d.tab_mut().svg.as_mut() {
                    svg.canvas
                        .zoom_step(dy, content_w, content_h, max_fit, None);
                    c.notify();
                }
            } else if let Some(iv) = d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut()) {
                iv.canvas.zoom_step(dy, content_w, content_h, max_fit, None);
                c.notify();
            }
            c.stop_propagation();
        }))
        .on_mouse_down(
            MouseButton::Left,
            c.listener(move |d, ev: &MouseDownEvent, w, c| {
                if ev.click_count >= 2 {
                    if is_svg {
                        if let Some(svg) = d.tab_mut().svg.as_mut() {
                            if matches!(svg.canvas.zoom, crate::image_view::ZoomMode::Fit) {
                                svg.canvas.actual();
                            } else {
                                svg.canvas.fit();
                            }
                        }
                    } else if let Some(iv) =
                        d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut())
                    {
                        if matches!(iv.canvas.zoom, crate::image_view::ZoomMode::Fit) {
                            iv.canvas.actual();
                        } else {
                            iv.canvas.fit();
                        }
                    }
                    c.notify();
                    return;
                }
                let start = ev.position;
                if is_svg {
                    if let Some(svg) = d.tab_mut().svg.as_mut() {
                        svg.canvas.drag = Some((start, svg.canvas.pan));
                    }
                } else if let Some(iv) = d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut())
                {
                    iv.canvas.drag = Some((start, iv.canvas.pan));
                }
                w.prevent_default();
                c.stop_propagation();
            }),
        )
        .on_mouse_move(c.listener(move |d, ev: &MouseMoveEvent, _, c| {
            if ev.pressed_button != Some(MouseButton::Left) {
                if is_svg {
                    if let Some(svg) = d.tab_mut().svg.as_mut() {
                        svg.canvas.drag = None;
                    }
                } else if let Some(iv) = d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut())
                {
                    iv.canvas.drag = None;
                }
                return;
            }
            if is_svg {
                if let Some(svg) = d.tab_mut().svg.as_mut()
                    && let Some((origin, base)) = svg.canvas.drag
                {
                    svg.canvas.pan = (
                        base.0 + f32::from(ev.position.x - origin.x),
                        base.1 + f32::from(ev.position.y - origin.y),
                    );
                    svg.canvas.clamp_pan(content_w, content_h, max_fit);
                    svg.canvas.last_interaction = std::time::Instant::now();
                    c.notify();
                }
            } else if let Some(iv) = d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut())
                && let Some((origin, base)) = iv.canvas.drag
            {
                iv.canvas.pan = (
                    base.0 + f32::from(ev.position.x - origin.x),
                    base.1 + f32::from(ev.position.y - origin.y),
                );
                iv.canvas.clamp_pan(content_w, content_h, max_fit);
                c.notify();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            c.listener(move |d, _, _, _| {
                if is_svg {
                    if let Some(svg) = d.tab_mut().svg.as_mut() {
                        svg.canvas.drag = None;
                    }
                } else if let Some(iv) = d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut())
                {
                    iv.canvas.drag = None;
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            c.listener(move |d, _, _, _| {
                if is_svg {
                    if let Some(svg) = d.tab_mut().svg.as_mut() {
                        svg.canvas.drag = None;
                    }
                } else if let Some(iv) = d.tab_mut().viewer.as_mut().and_then(|v| v.image.as_mut())
                {
                    iv.canvas.drag = None;
                }
            }),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let vw = f32::from(bounds.size.width).max(0.);
                    let vh = f32::from(bounds.size.height).max(0.);
                    viewport.set((vw, vh));
                    dpr_cell.set(w.scale_factor().max(1.0));
                    if vw <= 1. || vh <= 1. || content_w <= 0. || content_h <= 0. {
                        return;
                    }
                    let scale = match zoom {
                        crate::image_view::ZoomMode::Fit => {
                            if vw <= 32. || vh <= 32. {
                                1.0
                            } else {
                                ((vw - 32.).max(16.) / content_w)
                                    .min((vh - 32.).max(16.) / content_h)
                                    .min(max_fit)
                                    .clamp(
                                        crate::image_view::MIN_SCALE,
                                        crate::image_view::MAX_SCALE,
                                    )
                            }
                        }
                        crate::image_view::ZoomMode::Manual(s) => {
                            s.clamp(crate::image_view::MIN_SCALE, crate::image_view::MAX_SCALE)
                        }
                    };
                    let drawn_w = content_w * scale;
                    let drawn_h = content_h * scale;
                    let ox = f32::from(bounds.left()) + (vw - drawn_w) * 0.5 + pan.0;
                    let oy = f32::from(bounds.top()) + (vh - drawn_h) * 0.5 + pan.1;
                    let doc_bounds =
                        Bounds::new(point(px(ox), px(oy)), size(px(drawn_w), px(drawn_h)));
                    let vis = bounds.intersect(&doc_bounds);
                    if vis.size.width <= Pixels::ZERO || vis.size.height <= Pixels::ZERO {
                        return;
                    }
                    paint_backdrop(w, vis, bg);
                    let img_bounds = match crop {
                        Some((cx, cy, cw, ch)) => Bounds::new(
                            point(px(ox + cx * scale), px(oy + cy * scale)),
                            size(px(cw * scale), px(ch * scale)),
                        ),
                        None => doc_bounds,
                    };
                    let _ =
                        w.paint_image(vis, img_bounds, Corners::default(), image.clone(), 0, false);
                    let mut border = fill(vis, transparent_black());
                    border.border_color = border_color;
                    border.border_widths = Edges::all(px(1.));
                    w.paint_quad(border);
                },
            )
            .size_full(),
        )
}

impl Desk {
    pub(super) fn image_viewer_view(&self, c: &Cx, v: &Viewer, width: f32) -> Div {
        let p = colors(c);
        let iv = v.image.as_ref().unwrap();
        let pct = iv.frame.as_ref().map_or(100, |f| {
            (iv.canvas
                .effective_scale(f.width as f32, f.height as f32, 8.0)
                * 100.0)
                .round() as u32
        });
        let bg_tip = format!("{} · {}", tr("切换背景"), tr(iv.canvas.bg.label()));
        let nav = row()
            .bg(p.surface)
            .gap(px(2.))
            .px(px(9.))
            .h(px(40.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.line)
            .child(action(
                c,
                "chevron-left",
                "上一张图片",
                C::Media(M::Sibling(-1)),
            ))
            .child(action(
                c,
                "chevron-right",
                "下一张图片",
                C::Media(M::Sibling(1)),
            ))
            .child(rule(c))
            .child(
                button(c, "−", C::Media(M::ZoomOut))
                    .text_size(px(19.))
                    .aria_label(tr("缩小")),
            )
            .child(button(c, format!("{pct}%"), C::Media(M::ZoomFit)).aria_label(tr("适应窗口")))
            .child(
                button(c, "+", C::Media(M::ZoomIn))
                    .text_size(px(18.))
                    .aria_label(tr("放大")),
            )
            .when(width >= 560., |b| {
                b.child(button(c, "适应", C::Media(M::ZoomFit)))
                    .child(button(c, "100%", C::Media(M::ZoomActual)))
            })
            .child(gap())
            .child(action(
                c,
                bg_icon(iv.canvas.bg),
                bg_tip,
                C::Media(M::BgCycle),
            ))
            .when(width >= 480., |b| {
                b.child(rule(c))
                    .child(action(
                        c,
                        "rotate-ccw",
                        "逆时针旋转",
                        C::Media(M::Rotate(false)),
                    ))
                    .child(action(
                        c,
                        "rotate-cw",
                        "顺时针旋转",
                        C::Media(M::Rotate(true)),
                    ))
                    .child(action(
                        c,
                        "flip-horizontal-2",
                        "水平翻转",
                        C::Media(M::FlipH),
                    ))
            })
            .child(action(c, "copy", "复制图片", C::Media(M::CopyImage)));

        let body = col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .px(px(12.));
        let mut page = col()
            .flex_1()
            .min_w_0()
            .bg(p.track)
            .overflow_hidden()
            .debug_selector(|| "image-viewer".into())
            .child(nav);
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
        } else if let Some(frame) = iv.frame.as_ref() {
            page.child(media_canvas(
                c,
                "image-canvas",
                false,
                frame.image.clone(),
                frame.width as f32,
                frame.height as f32,
                8.0,
                None,
                &iv.canvas,
            ))
        } else {
            page.child(body.child(documents::busy(c, "正在加载预览…")))
        };

        let meta_info = iv.frame.as_ref().map(|f| {
            let mut s = format!("{} × {}", f.orig_width, f.orig_height);
            if f.downsampled {
                s.push_str(&format!(" ({})", tr("已缩放显示")));
            }
            if f.animated {
                s.push_str(&format!(" · {}", tr("动图（首帧）")));
            }
            s
        });
        let format_label = iv.frame.as_ref().map_or("图片", |f| f.format);
        let file_len = self.tab().big.as_ref().map_or(0, |r| r.page.len);
        page.child(
            row()
                .flex_shrink_0()
                .h(px(31.))
                .border_t_1()
                .border_color(p.line)
                .bg(p.surface)
                .px(px(14.))
                .gap(px(7.))
                .child(ico("image", 14.).text_color(p.accent))
                .child(caption(c, format!("{format_label}  ·  {}", tr("只读"))))
                .when_some(meta_info, |b, info| {
                    b.child(rule(c)).child(caption(c, info))
                })
                .when(width >= 600., |b| {
                    b.when_some(iv.frame.as_ref(), |b, f| {
                        b.child(rule(c)).child(caption(c, f.color))
                    })
                })
                .child(gap())
                .child(caption(c, human(file_len))),
        )
    }

    pub(super) fn svg_preview_pane(&self, c: &Cx, stacked: bool) -> Div {
        let p = colors(c);
        let svg = self.tab().svg.as_ref();
        let canvas_state = svg.map(|s| &s.canvas);
        let parsed = svg.and_then(|s| s.parsed.as_ref());
        let raster = svg.and_then(|s| s.raster.as_ref());
        let err = svg.and_then(|s| s.error.as_ref());
        let paused = svg.is_some_and(|s| s.paused);
        let bg = canvas_state.map_or(CanvasBg::Checker, |s| s.bg);
        let pct = match (canvas_state, parsed) {
            (Some(cs), Some(pd)) => {
                (cs.effective_scale(pd.width, pd.height, 4.0) * 100.0).round() as u32
            }
            _ => 100,
        };
        let bg_tip = format!("{} · {}", tr("切换背景"), tr(bg.label()));
        let needs_viewbox = parsed.is_some_and(|pd| pd.viewbox.is_none());

        let bar = row()
            .flex_shrink_0()
            .h(px(36.))
            .px(px(8.))
            .gap(px(2.))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.line)
            .child(
                button(c, "−", C::Media(M::ZoomOut))
                    .h(px(26.))
                    .px(px(6.))
                    .text_size(px(16.))
                    .aria_label(tr("缩小")),
            )
            .child(
                button(c, format!("{pct}%"), C::Media(M::ZoomFit))
                    .h(px(26.))
                    .px(px(6.))
                    .text_size(px(12.))
                    .aria_label(tr("适应窗口")),
            )
            .child(
                button(c, "+", C::Media(M::ZoomIn))
                    .h(px(26.))
                    .px(px(6.))
                    .text_size(px(15.))
                    .aria_label(tr("放大")),
            )
            .child(
                button(c, "100%", C::Media(M::ZoomActual))
                    .h(px(26.))
                    .px(px(6.))
                    .text_size(px(12.)),
            )
            .child(gap())
            .when(needs_viewbox, |b| {
                b.child(
                    button(c, "补全 viewBox", C::Media(M::SvgNormalizeViewBox))
                        .h(px(26.))
                        .px(px(7.))
                        .text_size(px(12.))
                        .text_color(p.accent),
                )
            })
            .child(
                action(c, bg_icon(bg), bg_tip, C::Media(M::BgCycle))
                    .h(px(26.))
                    .w(px(28.)),
            )
            .child(
                action(c, "copy", "复制图片", C::Media(M::CopyImage))
                    .h(px(26.))
                    .w(px(28.)),
            )
            .child(
                action(c, "download", "导出 PNG (2x)", C::Media(M::ExportSvgPng(2)))
                    .h(px(26.))
                    .w(px(28.)),
            )
            .child(
                action(
                    c,
                    "code-xml",
                    "复制 SVG Data URI",
                    C::Media(M::CopySvgDataUri),
                )
                .h(px(26.))
                .w(px(28.)),
            );

        let mut pane = col()
            .debug_selector(|| "svg-preview".to_owned())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .overflow_hidden()
            .bg(p.track)
            .when(stacked, |b| b.border_t_1())
            .when(!stacked, |b| b.border_l_1())
            .border_color(p.line)
            .child(bar);

        if let Some(pd) = parsed
            && !pd.colors.is_empty()
        {
            let swatch_row = row()
                .flex_shrink_0()
                .px(px(10.))
                .py(px(4.))
                .gap(px(5.))
                .bg(p.surface)
                .border_b_1()
                .border_color(p.line)
                .overflow_hidden()
                .children(pd.colors.iter().take(12).enumerate().map(|(i, col_item)| {
                    let tip = col_item.raw.clone();
                    let offset = col_item.offset;
                    let len = col_item.len;
                    let swatch_color = rgb(col_item.rgba);
                    div()
                        .id(("svg-swatch", i))
                        .size(px(14.))
                        .flex_shrink_0()
                        .rounded(px(3.))
                        .bg(swatch_color)
                        .border_1()
                        .border_color(p.control_edge())
                        .cursor_pointer()
                        .aria_label(tip.clone())
                        .tooltip(move |w, c| Tooltip::new(tip.clone()).build(w, c))
                        .on_click(c.listener(move |d, _, w, c| {
                            d.run(C::Media(M::SvgSelectColor(offset, len)), w, c);
                        }))
                }))
                .child(gap())
                .when_some(pd.viewbox.clone(), |b, vb| {
                    b.child(caption(c, format!("viewBox {vb}")).truncate())
                });
            pane = pane.child(swatch_row);
        }

        if let Some(err) = err {
            let loc = match (err.line, err.col) {
                (Some(line), Some(col)) => Some(format!("{}:{}", line, col)),
                (Some(line), None) => Some(format!("{line}")),
                _ => None,
            };
            pane = pane.child(
                row()
                    .flex_shrink_0()
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(6.))
                    .bg(p.wash)
                    .border_b_1()
                    .border_color(p.line)
                    .child(ico("circle-alert", 14.).text_color(p.warn))
                    .child(caption(c, err.message.clone()).flex_1().truncate())
                    .when_some(loc, |b, loc| {
                        b.child(
                            button(c, loc, C::Media(M::SvgGotoError))
                                .h(px(22.))
                                .px(px(6.))
                                .text_size(px(11.))
                                .text_color(p.accent),
                        )
                    }),
            );
        }

        if paused && raster.is_none() {
            pane = pane.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(caption(c, "SVG 较大，已暂停实时预览。点击刷新以更新"))
                    .child(secondary(c, "刷新预览", C::Refresh)),
            );
        } else if let (Some(cs), Some(pd), Some(r)) = (canvas_state, parsed, raster) {
            pane = pane.child(media_canvas(
                c,
                "svg-canvas",
                true,
                r.image.clone(),
                pd.width,
                pd.height,
                4.0,
                r.crop,
                cs,
            ));
        } else if err.is_none() {
            pane = pane.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(documents::busy(c, "正在加载预览…")),
            );
        } else {
            pane = pane.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(ico("code-xml", 24.).text_color(p.muted)),
            );
        }

        if let Some(pd) = parsed {
            let dim = format!(
                "{} × {} px",
                pd.width.round() as i64,
                pd.height.round() as i64
            );
            pane = pane.child(
                row()
                    .flex_shrink_0()
                    .h(px(26.))
                    .px(px(10.))
                    .gap(px(8.))
                    .bg(p.surface)
                    .border_t_1()
                    .border_color(p.line)
                    .child(ico("code-xml", 13.).text_color(p.accent))
                    .child(caption(c, format!("SVG  ·  {dim}")))
                    .when(raster.is_some_and(|r| r.crop.is_some()), |b| {
                        b.child(caption(c, "局部高清渲染"))
                    }),
            );
        }
        pane
    }
}
