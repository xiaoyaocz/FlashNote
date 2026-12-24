mod canvas;
mod controls;
mod documents;
pub(crate) use controls::{ComboBox, ComboOption};
use controls::*;
mod links;
pub(crate) use links::Links;
mod menus;
pub(crate) use menus::{ActionMenu, MenuBranch};
mod chat;
mod numbers;
mod panels;
mod settings;
mod shell;
use crate::fluent_icons::icon as ico;
use crate::i18n::tr;
use crate::{
    app::Desk,
    commands::{
        Cmd as C, LIBRARY_NOTES, LIBRARY_RECENT, LIBRARY_STARRED, LIBRARY_TRASH, Panel as P,
    },
    markup, text,
};
use flash_store::{Encoding, Eol};
use gpui_kit::{
    component::{
        Theme, TitleBar,
        input::{Editor, Input, RopeExt},
        scroll::ScrollableElement as _,
        text::TextView,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};

type Cx<'a> = Context<'a, Desk>;
use crate::fluent::{color, colors};

static APP_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../packaging/FlashNote.png").to_vec(),
    ))
});

fn row() -> Div {
    div().flex().items_center().gap(px(4.)).min_w_0()
}
fn col() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
fn gap() -> Div {
    div().flex_1()
}
fn rule(c: &App) -> Div {
    div()
        .flex_shrink_0()
        .mx(px(5.))
        .w(px(1.))
        .h(px(15.))
        .bg(colors(c).line)
}
fn caption(c: &App, label: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .whitespace_normal()
        .text_size(px(12.))
        .text_color(colors(c).hint)
        .child(tr(&label.into()))
}
fn label(c: &App, s: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .whitespace_normal()
        .text_size(px(13.))
        .text_color(colors(c).ink)
        .child(tr(&s.into()))
}
fn head(c: &Cx, title: impl Into<SharedString>) -> Div {
    row()
        .h(px(49.))
        .flex_shrink_0()
        .border_b_1()
        .border_color(colors(c).line)
        .px(px(14.))
        .text_size(px(18.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(tr(&title.into()))
        .child(gap())
        .child(action(c, "x", "关闭 · Esc", C::Dismiss))
}
fn scroll(id: &'static str) -> Stateful<Div> {
    col()
        .flex_1()
        .id(id)
        .p(px(14.))
        .gap(px(10.))
        .overflow_y_scroll()
}
fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn tab_name(t: &crate::app::Tab) -> String {
    if !t.title.trim().is_empty() {
        t.title.clone()
    } else {
        t.path().map(filename).unwrap_or_else(|| tr("新建笔记"))
    }
}
fn human(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.2} GiB", n as f64 / 1073741824.)
    } else if n >= 1 << 20 {
        format!("{:.1} MiB", n as f64 / 1048576.)
    } else if n >= 1024 {
        format!("{:.1} KiB", n as f64 / 1024.)
    } else {
        format!("{n} B")
    }
}
struct DragTab(usize, String);

impl Render for Desk {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        self.refresh_links(c);
        self.refresh_csv(c);
        let p = colors(c);
        let width = f32::from(w.viewport_size().width);
        let dialog = matches!(self.panel, P::Prompt | P::Go);
        let tool = self.panel.is_tool();
        let pane_width = if self.panel == P::AI {
            self.ai_width
        } else {
            405.0f32
        };
        let height = f32::from(w.viewport_size().height);
        let left = self.sidebar && !self.quick && !self.zen;
        // Clamp only the rendered dock when the window shrinks, preserving
        // the user's preferred width when they maximize it again.
        const GRIP: f32 = 4.;
        let max_sidebar = (width - GRIP - 320.).clamp(190., 420.);
        let dock_width = self.side_width.clamp(190., max_sidebar);
        let editor_width = width - if left { dock_width + GRIP } else { 0. };
        // Reveal the active tab on resize, but do not undo manual horizontal scrolling.
        if editor_width != self.presentation.tab_viewport_width {
            self.presentation.tab_viewport_width = editor_width;
            self.tab_scroll.scroll_to_item(if self.in_settings() {
                self.tabs.len()
            } else {
                self.active
            });
        }
        let main = if self.in_settings() {
            self.settings(c, editor_width)
        } else {
            self.document_workspace(c, editor_width)
        };
        // The library is part of the workspace. Temporary tools float above
        // it without changing the editor or Markdown preview breakpoints.
        let mut body = row()
            .relative()
            .flex_1()
            .min_h_0()
            .gap_0()
            .overflow_hidden();
        if left {
            body = body
                .child(
                    self.sidebar_view(c)
                        .id("library-dock")
                        .debug_selector(|| "library-dock".into())
                        .w(px(dock_width)),
                )
                .child(
                    div()
                        .id("library-resize")
                        .debug_selector(|| "library-resize".into())
                        .w(px(GRIP))
                        .h_full()
                        .flex_shrink_0()
                        .cursor_col_resize()
                        .hover(move |b| b.bg(p.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            c.listener(|d, _, w, c| {
                                d.drag = true;
                                w.prevent_default();
                                c.stop_propagation();
                            }),
                        )
                        .on_mouse_up(MouseButton::Left, c.listener(|d, _, _, _| d.drag = false))
                        .on_mouse_up_out(
                            MouseButton::Left,
                            c.listener(|d, _, _, _| d.drag = false),
                        ),
                );
        }
        body = body.child(main.min_w_0().when(left, |b| {
            b.rounded_tl(px(9.))
                .border_t_1()
                .border_l_1()
                .border_color(p.line)
                .overflow_hidden()
        }));
        let top: f32 = if !self.in_settings() && !self.zen && !self.quick && height >= 490. {
            58.
        } else {
            10.
        };
        let bottom: f32 = if !self.in_settings() && !self.zen && height >= 490. {
            41.
        } else {
            10.
        };
        if !self.in_settings()
            && let Some(job) = &self.tab().quick_ai
        {
            body = body.child(
                self.quick_progress(c, job)
                    .bottom(px(bottom + 6.))
                    .right(px(20.)),
            );
        }
        let body_h = (height - 46.).max(200.);
        let max_ai_w = (width - 20.).max(320.);
        let min_ai_w = 320.0f32.min(max_ai_w);
        let min_ai_h = 300.0f32.min((body_h - 20.).max(160.));
        let cur_ai_w = pane_width.clamp(min_ai_w, max_ai_w).min(width - 20.);
        let default_ai_h = (body_h - top - bottom).max(min_ai_h);
        let ai_custom = self.panel == P::AI && (self.ai_top.is_some() || self.ai_height.is_some());
        let cur_ai_top = if ai_custom {
            self.ai_top
                .unwrap_or(top)
                .clamp(10., (body_h - 10. - min_ai_h).max(10.))
        } else {
            top
        };
        let cur_ai_h = if ai_custom {
            self.ai_height
                .unwrap_or(default_ai_h)
                .clamp(min_ai_h, (body_h - 10. - cur_ai_top).max(min_ai_h))
        } else {
            default_ai_h
        };
        if tool {
            let drag_move = move |d: &mut Desk, e: &MouseMoveEvent, c: &mut Context<Desk>| {
                if let Some(drag) = d.ai_drag {
                    use crate::app::AiResizeEdge;
                    if d.panel == P::AI && e.pressed_button == Some(MouseButton::Left) {
                        let dx = f32::from(e.position.x - drag.origin.x);
                        let dy = f32::from(e.position.y - drag.origin.y);
                        if matches!(
                            drag.edge,
                            AiResizeEdge::Left | AiResizeEdge::TopLeft | AiResizeEdge::BottomLeft
                        ) {
                            d.ai_width = (drag.start_width - dx).clamp(min_ai_w, max_ai_w);
                        }
                        if matches!(drag.edge, AiResizeEdge::Bottom | AiResizeEdge::BottomLeft) {
                            d.ai_top = Some(drag.start_top);
                            d.ai_height = Some(
                                (drag.start_height + dy)
                                    .clamp(min_ai_h, (body_h - 10. - drag.start_top).max(min_ai_h)),
                            );
                        }
                        if matches!(drag.edge, AiResizeEdge::Top | AiResizeEdge::TopLeft) {
                            let bottom_y = drag.start_top + drag.start_height;
                            let new_top =
                                (drag.start_top + dy).clamp(10., (bottom_y - min_ai_h).max(10.));
                            d.ai_top = Some(new_top);
                            d.ai_height = Some((bottom_y - new_top).max(min_ai_h));
                        }
                        c.notify();
                    } else {
                        d.ai_drag = None;
                    }
                }
            };
            body = body.child(
                div()
                    .id("tool-backdrop")
                    .absolute()
                    .inset_0()
                    .top(px((top - 10.).max(0.)))
                    .bottom(px((bottom - 10.).max(0.)))
                    .occlude()
                    .on_mouse_move(c.listener(move |d, e: &MouseMoveEvent, _, c| {
                        drag_move(d, e, c);
                    }))
                    .on_mouse_up(MouseButton::Left, c.listener(|d, _, _, _| d.ai_drag = None))
                    .on_any_mouse_down(c.listener(|d, _, w, c| {
                        w.prevent_default();
                        c.stop_propagation();
                        d.dismiss(w, c);
                    })),
            );
            let mut overlay = div()
                .id("tool-overlay")
                .track_focus(&self.tool_focus)
                .debug_selector(|| "tool-overlay".into())
                .role(Role::Group)
                .absolute()
                .right(px(10.))
                .w(px(cur_ai_w))
                .when(!ai_custom, |b| b.top(px(top)).bottom(px(bottom)))
                .when(ai_custom, |b| b.top(px(cur_ai_top)).h(px(cur_ai_h)))
                .rounded(px(9.))
                .border_1()
                .border_color(p.control_edge())
                .bg(p.surface)
                .shadow_lg()
                .overflow_hidden()
                .occlude()
                .on_mouse_move(c.listener(move |d, e: &MouseMoveEvent, _, c| {
                    drag_move(d, e, c);
                }))
                .on_mouse_up(MouseButton::Left, c.listener(|d, _, _, _| d.ai_drag = None))
                .child(self.panel_view(c).id("tool-panel"));
            if self.panel == P::AI {
                use crate::app::{AiDrag, AiResizeEdge};
                let make_handle = |edge: AiResizeEdge, id: &'static str| {
                    let h = div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .absolute()
                        .on_mouse_down(
                            MouseButton::Left,
                            c.listener(move |d, e: &MouseDownEvent, w, c| {
                                d.ai_drag = Some(AiDrag {
                                    edge,
                                    origin: e.position,
                                    start_width: cur_ai_w,
                                    start_top: cur_ai_top,
                                    start_height: cur_ai_h,
                                });
                                w.prevent_default();
                                c.stop_propagation();
                            }),
                        )
                        .on_mouse_up(MouseButton::Left, c.listener(|d, _, _, _| d.ai_drag = None))
                        .on_mouse_up_out(
                            MouseButton::Left,
                            c.listener(|d, _, _, _| d.ai_drag = None),
                        );
                    match edge {
                        AiResizeEdge::Left => h
                            .left_0()
                            .top(px(12.))
                            .bottom(px(12.))
                            .w(px(6.))
                            .cursor_col_resize()
                            .hover(move |b| b.bg(p.accent.opacity(0.35))),
                        AiResizeEdge::Top => h
                            .top_0()
                            .left(px(12.))
                            .right(px(12.))
                            .h(px(6.))
                            .cursor_row_resize()
                            .hover(move |b| b.bg(p.accent.opacity(0.35))),
                        AiResizeEdge::Bottom => h
                            .bottom_0()
                            .left(px(12.))
                            .right(px(12.))
                            .h(px(6.))
                            .cursor_row_resize()
                            .hover(move |b| b.bg(p.accent.opacity(0.35))),
                        AiResizeEdge::TopLeft => h
                            .top_0()
                            .left_0()
                            .w(px(12.))
                            .h(px(12.))
                            .cursor_nwse_resize()
                            .hover(move |b| b.bg(p.accent.opacity(0.45))),
                        AiResizeEdge::BottomLeft => h
                            .bottom_0()
                            .left_0()
                            .w(px(12.))
                            .h(px(12.))
                            .cursor_nesw_resize()
                            .hover(move |b| b.bg(p.accent.opacity(0.45))),
                    }
                };
                overlay = overlay
                    .child(make_handle(AiResizeEdge::Left, "ai-resize-left"))
                    .child(make_handle(AiResizeEdge::Top, "ai-resize-top"))
                    .child(make_handle(AiResizeEdge::Bottom, "ai-resize-bottom"))
                    .child(make_handle(AiResizeEdge::TopLeft, "ai-resize-top-left"))
                    .child(make_handle(
                        AiResizeEdge::BottomLeft,
                        "ai-resize-bottom-left",
                    ));
            }
            body = body.child(overlay);
        }
        col()
            .id("flashnote")
            .relative()
            .size_full()
            .text_color(p.ink)
            .font_family(crate::fluent::ui_font(&self.cfg.locale))
            .text_size(px(14.))
            .overflow_hidden()
            .on_modifiers_changed(c.listener(|d, event: &ModifiersChangedEvent, _, c| {
                if let Some(cap) = d.shortcut_capture.as_mut() {
                    let next = crate::shortcuts::ModifiersMask::from_gpui(event.modifiers);
                    if cap.live_modifiers != next {
                        cap.live_modifiers = next;
                        c.notify();
                    }
                }
            }))
            .on_mouse_move(c.listener(move |d, e: &MouseMoveEvent, _, c| {
                if d.drag {
                    if left && e.pressed_button == Some(MouseButton::Left) {
                        d.side_width =
                            (f32::from(e.position.x) - GRIP / 2.).clamp(190., max_sidebar);
                        c.notify();
                    } else {
                        d.drag = false;
                    }
                }
                if let Some(drag) = d.ai_drag {
                    use crate::app::AiResizeEdge;
                    if d.panel == P::AI && e.pressed_button == Some(MouseButton::Left) {
                        let dx = f32::from(e.position.x - drag.origin.x);
                        let dy = f32::from(e.position.y - drag.origin.y);
                        if matches!(
                            drag.edge,
                            AiResizeEdge::Left | AiResizeEdge::TopLeft | AiResizeEdge::BottomLeft
                        ) {
                            d.ai_width = (drag.start_width - dx).clamp(min_ai_w, max_ai_w);
                        }
                        if matches!(drag.edge, AiResizeEdge::Bottom | AiResizeEdge::BottomLeft) {
                            d.ai_top = Some(drag.start_top);
                            d.ai_height = Some(
                                (drag.start_height + dy)
                                    .clamp(min_ai_h, (body_h - 10. - drag.start_top).max(min_ai_h)),
                            );
                        }
                        if matches!(drag.edge, AiResizeEdge::Top | AiResizeEdge::TopLeft) {
                            let bottom_y = drag.start_top + drag.start_height;
                            let new_top =
                                (drag.start_top + dy).clamp(10., (bottom_y - min_ai_h).max(10.));
                            d.ai_top = Some(new_top);
                            d.ai_height = Some((bottom_y - new_top).max(min_ai_h));
                        }
                        c.notify();
                    } else {
                        d.ai_drag = None;
                    }
                }
            }))
            .on_drop(c.listener(|d, paths: &ExternalPaths, w, c| {
                for path in &paths.0 {
                    d.open(path.clone(), w, c);
                }
                c.notify();
            }))
            .child(self.title(c, if left { dock_width } else { 0. }, editor_width, GRIP))
            .child(body)
            .when(dialog, |b| {
                b.child(
                    div()
                        .id("modal-layer")
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .occlude()
                        .bg(black().opacity(0.34))
                        .on_any_mouse_down(|_, w, c| {
                            w.prevent_default();
                            c.stop_propagation();
                        })
                        .child(
                            div()
                                .id("content-dialog")
                                .role(Role::Dialog)
                                .w(px((width - 32.).clamp(280., 380.)))
                                .h(px(220.))
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.control_edge())
                                .rounded(px(8.))
                                .shadow_xl()
                                .overflow_hidden()
                                .child(self.panel_view(c)),
                        ),
                )
            })
            .when(self.panel.is_menu(), |b| {
                b.child(self.command_menu(c, width, height, width - editor_width))
            })
            .when_some(self.toast.as_ref(), |b, toast| {
                let accent = if toast.warning { p.warn } else { p.accent };
                let y = if dialog {
                    8.
                } else if self.zen || self.quick {
                    54.
                } else {
                    102.
                };
                b.child(
                    div()
                        .absolute()
                        .top(px(y))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            row()
                                .id("app-toast")
                                .debug_selector(|| "app-toast".to_owned())
                                .role(if toast.warning {
                                    Role::Alert
                                } else {
                                    Role::Status
                                })
                                .aria_label(toast.text.clone())
                                .occlude()
                                .max_w(px((width - 32.).min(418.)))
                                .min_h(px(44.))
                                .gap(px(10.))
                                .pl(px(14.))
                                .pr(px(6.))
                                .py(px(6.))
                                .bg(p.surface)
                                .text_color(p.ink)
                                .rounded(px(8.))
                                .border_1()
                                .border_color(p.control_edge())
                                .shadow_lg()
                                .on_hover(c.listener(|d, inside: &bool, _, c| {
                                    if let Some(v) = d.toast.as_mut() {
                                        v.hovered = *inside;
                                        if !*inside {
                                            v.expires = v.expires.max(
                                                std::time::Instant::now()
                                                    + std::time::Duration::from_secs(2),
                                            );
                                        }
                                        c.notify();
                                    }
                                }))
                                .child(
                                    ico(
                                        if toast.warning {
                                            "circle-alert"
                                        } else {
                                            "circle-check"
                                        },
                                        17.,
                                    )
                                    .text_color(accent),
                                )
                                .child(
                                    div()
                                        .id("toast-text")
                                        .min_w_0()
                                        .max_h(px(96.))
                                        .overflow_y_scroll()
                                        .text_size(px(13.))
                                        .line_height(px(19.))
                                        .whitespace_normal()
                                        .child(toast.text.clone()),
                                )
                                .child(
                                    action(c, "x", "关闭提示", C::ClearMessage)
                                        .size(px(28.))
                                        .text_color(p.muted),
                                ),
                        ),
                )
            })
            .when_some(self.combo_box.as_ref(), |b, combo| {
                b.child(self.combo_layer(combo, w.viewport_size(), c))
            })
            .when_some(
                (!self.panel.is_menu() && self.combo_box.is_none() && !self.in_settings())
                    .then(|| self.image_hover_layer(w.viewport_size(), c))
                    .flatten(),
                |b, card| b.child(card),
            )
    }
}
impl Render for DragTab {
    fn render(&mut self, _: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        label(c, self.1.clone())
            .bg(colors(c).main)
            .rounded_md()
            .shadow_md()
            .px_3()
            .py_2()
    }
}
impl Desk {
    fn titled(&self, c: &Cx, name: &'static str, key: &'static str) -> Div {
        col()
            .gap(px(5.))
            .flex_shrink_0()
            .child(caption(c, name))
            .child(self.field_view(key))
    }
    fn document_workspace(&self, c: &Cx, editor_width: f32) -> Div {
        let p = colors(c);
        let narrow = editor_width < 810.;
        let mut main = col().flex_1().h_full().bg(p.paper);
        if !self.zen && !self.quick {
            main = main.child(
                self.toolbar(c, editor_width)
                    .id("command-bar")
                    .debug_selector(|| "command-bar".into())
                    .role(Role::Toolbar),
            );
        }
        if self.panel == P::Find {
            main = main.child(
                self.searchbar(c, editor_width < 680.)
                    .id("find-bar")
                    .role(Role::Search)
                    .aria_label(tr("查找与替换")),
            );
        }
        let t = self.tab();
        if t.viewing() && !t.loading {
            return main.child(
                self.document_view(c, editor_width)
                    .id("document-focus")
                    .when(!self.panel.is_tool(), |v| v.track_focus(&self.tool_focus)),
            );
        }
        if t.big.is_some() && !t.csv.active() && !t.loading {
            main = main.child(self.large_bar(c, editor_width).id("log-bar"));
        }
        if self.tab().external_change {
            main = main.child(
                row()
                    .px_3()
                    .py_1()
                    .bg(p.wash)
                    .child(label(c, "磁盘变更 · 自动写回已暂停"))
                    .child(gap())
                    .child(button(c, "比较", C::Compare))
                    .child(button(c, "另存副本", C::SaveAs)),
            );
        }
        if self.tab().permission_denied
            && !self.tab().external_change
            && !crate::platform::is_elevated()
        {
            main = main.child(
                row()
                    .id("permission-banner")
                    .debug_selector(|| "permission-banner".into())
                    .px_3()
                    .py_1()
                    .bg(p.wash)
                    .child(ico("circle-alert", 14.).text_color(p.warn))
                    .child(label(c, "没有此文件的写入权限 · 修改已暂存为本机草稿"))
                    .child(gap())
                    .child(button(c, "以管理员身份保存", C::SaveElevated))
                    .child(button(c, "另存副本", C::SaveAs)),
            );
        }
        if t.csv.active() && !t.loading {
            return main.child(self.csv_table(c));
        }
        let mut content = col()
            .relative()
            .flex_1()
            .overflow_hidden()
            .child(self.editor(c, editor_width < 650.));
        if !t.loading
            && let Some(r) = t.big.as_ref()
        {
            let wrapping = t.wrapping
                || r.wrap_hint
                    .is_some_and(|until| std::time::Instant::now() < until);
            if r.moving || wrapping {
                content = content.child(
                    documents::busy(
                        c,
                        if wrapping {
                            "正在调整自动换行…"
                        } else {
                            "正在读取文件…"
                        },
                    )
                    .absolute()
                    .top(px(10.))
                    .right(px(22.))
                    .rounded(px(6.))
                    .bg(p.surface)
                    .shadow_sm(),
                );
            } else if r.notice && self.cfg.large_notice {
                content = content.child(self.large_notice(c, editor_width, r));
            }
        }
        main = main.child(content);
        if !self.zen {
            main = main.child(
                self.status(c, narrow, editor_width < 550.)
                    .id("status-bar")
                    .debug_selector(|| "status-bar".into()),
            );
        }
        main
    }
    fn editor(&self, c: &Cx, narrow: bool) -> Div {
        let t = self.tab();
        let p = colors(c);
        let simple = !t.hex() && matches!(t.s.lang.as_str(), "markdown" | "plain");
        let stacked = narrow && t.s.view == 1;
        let mut area = row()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .when(stacked, |b| b.flex_col())
            .gap_0()
            .bg(p.main)
            .overflow_hidden();
        if t.loading {
            return area
                .justify_center()
                .items_center()
                .child(documents::busy(c, "正在读取文件…"));
        }
        if t.s.view != 2 {
            let tx = self.sender.clone();
            let ed = Editor::new(&t.editor)
                .appearance(false)
                .bordered(false)
                .h(relative(1.))
                .readonly(!t.writable())
                .font_family(if simple {
                    self.cfg.font.clone().into()
                } else {
                    Theme::global(c).mono_font_family.clone()
                })
                .text_size(px(self.cfg.font_size))
                .aria_label(tr("正文编辑器"))
                .on_paste(move |item, _, _| {
                    if let Some(img) = item.entries().iter().find_map(|e| {
                        if let ClipboardEntry::Image(i) = e {
                            Some(i)
                        } else {
                            None
                        }
                    }) {
                        let data = img.bytes.clone();
                        let ext = format!("{:?}", img.format).to_lowercase();
                        tx.post(move |d, w, c| {
                            if let Err(e) = d.image_paste(data, &ext, w, c) {
                                d.warn(e);
                            }
                        });
                        true
                    } else {
                        false
                    }
                });
            let e = t.editor.read(c);
            let gutter = numbers::page_gutter_width(self);
            let padding = if t.s.numbers && !t.hex() { gutter } else { 18. };
            let x = f32::from(e.text_origin_offset().unwrap_or_default() + e.scroll_offset().x)
                + padding
                + self.cfg.display.ruler as f32 * self.cfg.font_size * 0.6;
            area = area.child(
                div()
                    .relative()
                    .size_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .capture_any_mouse_down(c.listener(|d, e: &MouseDownEvent, w, c| {
                        if e.button == MouseButton::Right {
                            // Intercept before the native text menu moves the selection.
                            w.prevent_default();
                            c.stop_propagation();
                            d.popup_anchor = e.position;
                            d.run(C::Panel(P::EditorMenu), w, c);
                        }
                    }))
                    .when(t.big.is_some(), |d| {
                        d.on_scroll(c.listener(|desk, ev: &ScrollEvent, w, c| {
                            desk.scroll_large(ev.delta.pixel_delta(px(30.)).y > px(0.), w, c)
                        }))
                    })
                    .line_height(px(self.cfg.font_size * self.cfg.display.line_height))
                    .pt(px(if t.hex() {
                        self.cfg.font_size * 1.6 + 14.
                    } else {
                        12.
                    }))
                    .pl(px(padding))
                    .child(ed)
                    .when(t.hex(), |d| {
                        d.child(numbers::hex_header(c, self.cfg.font_size))
                    })
                    .when(!t.hex(), |d| self.link_interaction(d, c))
                    .when(gutter > 0., |d| d.child(numbers::page_gutter(c, gutter)))
                    .when(self.cfg.spaces && t.big.is_none(), |d| {
                        let editor = t.editor.clone();
                        let glyph = match t.format.eol {
                            Eol::CrLf => "↵",
                            Eol::Cr => "←",
                            Eol::Lf => "↓",
                            Eol::Mixed => "¶",
                        };
                        let font_size = self.cfg.font_size;
                        d.child(
                            canvas(
                                |_, _, _| (),
                                move |_, _, w, c| {
                                    use gpui_kit::component::input::RopeExt;
                                    let ed = editor.read(c);
                                    let Some(visible) = ed.visible_row_range() else {
                                        return;
                                    };
                                    let Some(text_bounds) = ed.text_bounds() else {
                                        return;
                                    };
                                    let text = ed.text();
                                    let origins = visible
                                        .take(512)
                                        .filter_map(|row| {
                                            let end = text.line_end_offset(row);
                                            if end >= text.len() {
                                                return None;
                                            }
                                            let b = ed.range_to_bounds(&(end..end))?;
                                            let start = b.origin + point(px(3.), px(0.));
                                            if !text_bounds.contains(&start)
                                                || start.x + px(font_size) > text_bounds.right()
                                            {
                                                return None;
                                            }
                                            Some((start, b.size.height))
                                        })
                                        .collect::<Vec<_>>();
                                    let line = w.text_system().shape_line(
                                        SharedString::new_static(glyph),
                                        px(font_size * 0.78),
                                        &[TextRun {
                                            len: glyph.len(),
                                            font: font("Segoe UI Symbol"),
                                            color: p.muted.opacity(0.7),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        }],
                                        None,
                                    );
                                    for (at, height) in origins {
                                        let _ = line.paint(at, height, TextAlign::Left, None, w, c);
                                    }
                                },
                            )
                            .absolute()
                            .size_full()
                            .left_0()
                            .top_0(),
                        )
                    })
                    .when(!t.hex() && self.cfg.display.ruler > 0 && x > 0., |b| {
                        b.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(x))
                                .w(px(1.))
                                .h_full()
                                .bg(p.muted.opacity(0.25)),
                        )
                    }),
            );
        }
        if t.s.view != 0 {
            if t.s.lang == "svg" {
                area = area.child(self.svg_preview_pane(c, stacked));
            } else {
                let tx = self.sender.clone();
                let tab = t.s.key.clone();
                let rev = t.revision;
                let preview = self
                    .presentation
                    .previews
                    .get(&tab)
                    .map(|p| TextView::new(&p.state))
                    .unwrap_or_else(|| {
                        TextView::markdown(("preview", self.active), t.preview.clone())
                    })
                    .scrollable(true)
                    .selectable(true)
                    .on_task_toggle(move |event, _, _| {
                        let key = tab.clone();
                        let marker = event.marker_range();
                        let checked = event.checked();
                        tx.post(move |d, w, c| {
                            if let Err(e) = d.check_task(&key, rev, marker, checked, w, c) {
                                d.warn(e);
                            }
                        });
                    })
                    .on_link_click(|url, _, _, c| {
                        if let Some(target) = links::web_target(url) {
                            c.open_url(target.as_str());
                        }
                    })
                    .px(px(24.))
                    .py(px(14.));
                area = area.child(
                    div()
                        .debug_selector(|| "markdown-preview".to_owned())
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .h_full()
                        .overflow_hidden()
                        .when(stacked, |b| b.border_t_1())
                        .when(!stacked, |b| b.border_l_1())
                        .border_color(p.line)
                        .on_scroll(c.listener(|d, _, _, _| d.reader_moved()))
                        .text_size(px(self.cfg.font_size))
                        .child(preview),
                );
            }
        }
        area
    }
    fn status(&self, c: &Cx, narrow: bool, compact: bool) -> Div {
        let t = self.tab();
        let p = colors(c);
        let e = t.editor.read(c);
        let pos = e.cursor_position();
        let current = match &t.big {
            Some(reader) => reader
                .page
                .line_at(pos.line)
                .map(|n| n.to_string())
                .unwrap_or_else(|| "…".to_string()),
            None => (pos.line + 1).to_string(),
        };
        let total = match &t.big {
            Some(reader) => reader
                .index
                .done
                .load(Ordering::Acquire)
                .then(|| reader.index.lines.load(Ordering::Relaxed)),
            None => Some(e.text().lines_len() as u64),
        };
        let position =
            |line: &str| format!("{} {}  {} {}", tr("行"), line, tr("列"), pos.character + 1);
        let hex = t.big.as_ref().filter(|r| r.page.hex);
        let full_position = match hex {
            Some(r) => format!(
                "{} 0x{:08X}",
                tr("偏移量"),
                r.page.hex_offset(pos.line, pos.character)
            ),
            None => match total {
                Some(count) => position(&format!("{current} / {count}")),
                None => position(&current),
            },
        };
        let hint = !self.message.is_empty() && t.error.is_none() && !t.saving;
        let state = if let Some(msg) = &t.error {
            msg.to_owned()
        } else if t.saving {
            if t.elevating {
                "等待管理员授权…".into()
            } else {
                "正在保存".into()
            }
        } else if hint {
            self.message.clone()
        } else if t.hex() {
            "HEX · 只读".into()
        } else if t.big.is_some() {
            "大文件 · 只读".into()
        } else if t.readonly_file || t.s.readonly {
            "只读".into()
        } else if t.dirty && t.saved_draft == t.revision {
            "仅草稿已保存".into()
        } else if t.dirty {
            "未保存".into()
        } else if t.path().is_none() {
            "输入后自动保存".into()
        } else if t.external() && !t.s.autosave {
            "外部文件".into()
        } else {
            "已保存到本机".into()
        };
        let cloud = if !self.cfg.sync {
            "仅本机"
        } else if self.cfg.paused {
            "同步暂停"
        } else if self.network.busy
            && let Some(progress) = self.network.progress.as_deref()
        {
            progress
        } else if self.network.updated {
            "待同步"
        } else if self.network.status.is_empty() {
            "WebDAV"
        } else {
            &self.network.status
        };
        let link = |s: String, cmd| {
            button(c, s, cmd)
                .px(px(5.))
                .text_color(p.muted)
                .h(px(24.))
                .text_size(px(12.))
        };
        row()
            .flex_shrink_0()
            .border_t_1()
            .border_color(p.line)
            .h(px(31.))
            .px(px(13.))
            .text_color(p.muted)
            .text_size(px(12.))
            .child(
                ico(
                    if t.error.is_some() {
                        "circle-alert"
                    } else if hint {
                        "info"
                    } else if t.dirty {
                        "circle-dashed"
                    } else {
                        "circle-check"
                    },
                    13.,
                )
                .text_color(if t.error.is_some() { p.warn } else { p.muted }),
            )
            .child(
                div()
                    .id("save-state")
                    .when(hint, |b| {
                        b.debug_selector(|| "status-hint".into()).role(Role::Status)
                    })
                    .min_w_0()
                    .truncate()
                    .max_w(px(if narrow {
                        160.
                    } else if hint {
                        360.
                    } else {
                        270.
                    }))
                    .child(if hint {
                        state.clone()
                    } else {
                        crate::i18n::message(&state)
                    })
                    .cursor_pointer()
                    .tooltip({
                        let path = if hint {
                            state.clone()
                        } else {
                            t.path().unwrap_or(self.store.root()).display().to_string()
                        };
                        move |w, c| Tooltip::new(path.clone()).build(w, c)
                    })
                    .on_click(c.listener(|d, _, w, c| d.run(C::Save, w, c))),
            )
            .when(
                !hint && t.path().is_none() && !narrow && e.text().len() == 0,
                |b| {
                    b.child(
                        div()
                            .max_w(px(250.))
                            .truncate()
                            .child(self.store.root().display().to_string()),
                    )
                },
            )
            .when(crate::platform::is_elevated() && !narrow, |b| {
                b.child(rule(c)).child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(p.wash)
                        .text_color(p.warn)
                        .text_size(px(11.))
                        .child(tr("管理员")),
                )
            })
            .when(!narrow, |b| {
                b.child(rule(c)).child(ico("cloud", 14.)).child(link(
                    crate::i18n::message(cloud),
                    if self.cfg.sync {
                        C::Panel(P::Sync)
                    } else {
                        C::Settings(1)
                    },
                ))
            })
            .child(gap())
            .when_some(self.calculation(c), |b, v| {
                let replace_key = self.shortcut_display_for("tools.calc_replace");
                let calc_tip = if replace_key.is_empty() {
                    tr("点击复制结果")
                } else {
                    crate::i18n::message(&format!("点击复制结果 · {replace_key} 替换选区"))
                };
                b.child(
                    link(format!("{}  {v}", tr("求值")), C::Calculate(0))
                        .bg(p.wash)
                        .text_color(p.accent)
                        .font_weight(FontWeight::MEDIUM)
                        .tooltip(move |w, c| {
                            Tooltip::new(calc_tip.clone()).build(w, c)
                        }),
                )
            })
            .when(!narrow, |b| {
                b.child(link(
                    if let Some(r) = hex {
                        format!("{} {}", r.page.len, tr("字节"))
                    } else if !e.selected_range().is_empty() {
                        format!(
                            "{} {} {}",
                            tr("已选"),
                            e.selected_text().len_chars(),
                            tr("字")
                        )
                    } else if t.big.is_some() {
                        format!("{} {} {}", tr("本页"), e.text().len_chars(), tr("字"))
                    } else {
                        format!("{} {}", e.text().len_chars(), tr("字"))
                    },
                    C::Stats,
                ))
            })
            .child(
                link(
                    if compact && hex.is_none() {
                        position(&current)
                    } else {
                        full_position.clone()
                    },
                    C::Panel(P::Go),
                )
                .tooltip(move |w, c| Tooltip::new(full_position.clone()).build(w, c)),
            )
            .when(!narrow, |b| {
                b.child(rule(c)).child(link(
                    format!("{}%", (self.cfg.font_size / 16. * 100.) as u32),
                    C::Zoom(0.),
                ))
            })
            .child(link(
                if t.hex() {
                    "HEX".into()
                } else {
                    t.format.to_string()
                },
                C::Panel(P::Format),
            ))
            .when(!compact && !t.hex(), |b| {
                b.child(link(
                    crate::syntax::display_name(&t.s.lang).to_owned(),
                    C::Panel(P::Language),
                ))
            })
    }
    fn request_seek(&mut self, x: Pixels, c: &mut Cx) {
        let bounds = self.presentation.scrub.bounds();
        let width = f32::from(bounds.size.width);
        if width <= 0. {
            return;
        }
        let Some(r) = &self.tab().big else {
            return;
        };
        let ratio = (f32::from(x - bounds.left()) / width).clamp(0., 1.);
        let offset = if ratio >= 0.999 {
            u64::MAX
        } else {
            (r.page.len as f64 * ratio as f64) as u64
        };
        self.presentation.seek = Some((self.tab().s.key.clone(), offset));
        c.notify();
    }
    pub fn apply_seek(&mut self, w: &mut Window, c: &mut Cx) {
        let Some((key, offset)) = self.presentation.seek.take() else {
            return;
        };
        if self.tab().s.key != key || self.tab().external_change || self.tab().loading {
            return;
        }
        let Some(r) = self.tab_mut().big.as_mut() else {
            return;
        };
        if r.moving {
            self.presentation.seek = Some((key, offset));
            return;
        }
        r.tail = false;
        self.clear_find(c);
        if offset == u64::MAX {
            self.page(offset, true, w, c);
        } else {
            self.seek_row(offset, c);
        }
    }
    fn large_bar(&self, c: &Cx, width: f32) -> Div {
        let r = self.tab().big.as_ref().unwrap();
        let palette = colors(c);
        let progress = r.index.progress.load(Ordering::Acquire);
        let pc = (r.page.start as f64 * 100. / r.page.len.max(1) as f64).min(100.);
        let indexing = if r.page.hex {
            format!(
                "0x{:08X} – 0x{:08X}",
                r.page.start,
                r.page.end.saturating_sub(1)
            )
        } else if r.index.done.load(Ordering::Acquire) {
            format!("{} 行", r.index.lines.load(Ordering::Relaxed))
        } else {
            format!(
                "索引 {:.0}%",
                progress as f64 * 100. / r.page.len.max(1) as f64
            )
        };
        let length = r.page.len;
        row()
            .px_2()
            .py(px(4.))
            .flex_wrap()
            .flex_shrink_0()
            .bg(palette.surface)
            .border_b_1()
            .border_color(palette.line)
            .child(action(c, "chevrons-left", "开头", C::Page(-2)))
            .child(action(c, "chevron-left", "上一页", C::Page(-1)))
            .child(button(
                c,
                format!("{pc:.2}%  /  {}", human(r.page.len)),
                C::Panel(P::Go),
            ))
            .child(action(c, "chevron-right", "下一页", C::Page(1)))
            .child(action(c, "chevrons-right", "末尾", C::Page(2)))
            .when(width >= if r.page.hex { 820. } else { 680. }, |b| {
                b.child(caption(c, crate::i18n::message(&indexing)))
            })
            .child(
                row()
                    .flex_1()
                    .mx(px(6.))
                    .id("file-position")
                    .role(Role::Slider)
                    .aria_label(tr("点击或拖动跳转到文件位置"))
                    .aria_min_numeric_value(0.)
                    .aria_max_numeric_value(100.)
                    .aria_numeric_value(pc)
                    .tab_index(0)
                    .group("file-seek")
                    .focus_visible(move |b| b.border_1().border_color(palette.ink).rounded(px(4.)))
                    .min_w(px(88.))
                    .h(px(24.))
                    .cursor_pointer()
                    .overflow_hidden()
                    .track_scroll(&self.presentation.scrub)
                    .on_key_down(c.listener(move |d, e: &KeyDownEvent, w, c| {
                        if e.keystroke.modifiers.modified() {
                            return;
                        }
                        let target = match e.keystroke.key.as_str() {
                            "home" => 0.,
                            "end" => 100.,
                            "left" | "down" => pc - 1.,
                            "right" | "up" => pc + 1.,
                            _ => return,
                        };
                        w.prevent_default();
                        c.stop_propagation();
                        let offset = if target >= 100. {
                            u64::MAX
                        } else {
                            (length as f64 * target.max(0.) / 100.) as u64
                        };
                        d.presentation.seek = Some((d.tab().s.key.clone(), offset));
                        d.apply_seek(w, c);
                        c.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        c.listener(|d, e: &MouseDownEvent, w, c| {
                            d.presentation.dragging = true;
                            d.request_seek(e.position.x, c);
                            d.apply_seek(w, c);
                        }),
                    )
                    .on_mouse_move(c.listener(|d, e: &MouseMoveEvent, _, c| {
                        if d.presentation.dragging && e.dragging() {
                            d.request_seek(e.position.x, c);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        c.listener(|d, _, _, _| d.presentation.dragging = false),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        c.listener(|d, _, _, _| d.presentation.dragging = false),
                    )
                    .tooltip(|w, c| Tooltip::new(tr("点击或拖动跳转到文件位置")).build(w, c))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .mx(px(10.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(palette.muted.opacity(0.6))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(pc as f32 / 100.))
                                    .min_w(px(4.))
                                    .rounded_full()
                                    .bg(palette.fill),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(relative(pc as f32 / 100.))
                                    .ml(px(-10.))
                                    .top(px(-8.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(20.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(palette.control_edge())
                                    .bg(palette.control())
                                    .shadow_sm()
                                    .child(
                                        div()
                                            .size(px(10.))
                                            .rounded_full()
                                            .bg(palette.fill)
                                            .group_hover("file-seek", |b| b.size(px(14.))),
                                    ),
                            ),
                    ),
            )
            .when(r.page.hex, |b| b.child(button(c, "跳转", C::Panel(P::Go))))
            .when(!r.page.hex, |b| {
                b.when(width >= 630., |b| {
                    b.child(choice(c, "跟随末尾", r.tail, C::Tail))
                        .child(button(c, "筛选", C::Panel(P::Find)))
                        .child(button(c, "摘录", C::CopyNote))
                })
                .when(r.allow_edit && width >= 460., |b| {
                    b.child(button(c, "启用编辑", C::LargeEdit).text_color(palette.accent))
                })
            })
    }
    fn image_paste(
        &mut self,
        data: Vec<u8>,
        ext: &str,
        w: &mut Window,
        c: &mut Cx,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(self.tab().writable(), "文档只读");
        if self.tab().path().is_none() {
            let t = self.tab();
            anyhow::ensure!(!t.saving, "正在保存，完成后请重新粘贴");
            let mut doc =
                self.store
                    .create_named(&t.text(c), "md", &self.cfg.folder, &self.cfg.pattern)?;
            doc.text = String::new();
            let t = self.tab_mut();
            t.s.path = Some(doc.path.clone());
            t.doc = Some(std::sync::Arc::new(doc));
            t.s.lang = "markdown".into();
        }
        let path = self.tab().path().unwrap();
        let value = markup::paste_image(&data, ext, path, self.store.root())?;
        let range = self.tab().editor.read(c).selected_range();
        self.commit(range, value, w, c)
    }
}
