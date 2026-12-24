//! Reusable Windows-style controls. Keep field editing, IME and undo with
//! the native GPUI input state while drawing the Fluent control surfaces here.
use super::*;
use gpui_kit::component::input::InputState;

#[derive(Clone, Copy)]
enum ButtonStyle {
    Subtle,
    Standard,
    Accent,
    Toggle(bool),
}

fn control(c: &Cx, name: impl Into<SharedString>, cmd: C, style: ButtonStyle) -> Stateful<Div> {
    let name = name.into();
    let id = SharedString::from(format!("{cmd:?}-{}", name.as_ref()));
    let name: SharedString = if matches!(
        cmd,
        C::OpenPath(_) | C::Tab(_) | C::GoLine(_) | C::Locale(_)
    ) {
        name
    } else {
        tr(&name).into()
    };
    let p = colors(c);
    let subtle = matches!(style, ButtonStyle::Subtle);
    let mut b = row()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .flex_shrink_0()
        .justify_center()
        .h(px(32.))
        .px(px(if subtle { 9. } else { 12. }))
        .gap(px(7.))
        .rounded(px(4.))
        .border_1()
        .border_color(transparent_black())
        .text_size(px(if subtle { 13. } else { 14. }))
        .text_color(p.ink)
        .whitespace_nowrap()
        .when(!name.is_empty(), |b| b.aria_label(name.clone()).child(name))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
        .on_click(c.listener(move |d, _, w, c| {
            c.stop_propagation();
            d.run(cmd.clone(), w, c);
        }));
    if let ButtonStyle::Toggle(active) = style {
        b = b
            .aria_toggled(if active {
                Toggled::True
            } else {
                Toggled::False
            })
            .px(px(9.))
            .text_size(px(13.));
    }
    b = match style {
        ButtonStyle::Subtle => b
            .hover(move |b| b.bg(p.hover))
            .active(move |b| b.bg(p.pressed).text_color(p.muted)),
        ButtonStyle::Standard | ButtonStyle::Toggle(false) => b
            .border_color(p.control_edge())
            .rounded(px(8.))
            .hover(move |b| b.bg(p.control_hover()))
            .active(move |b| b.bg(p.pressed).text_color(p.muted).shadow_none()),
        ButtonStyle::Accent | ButtonStyle::Toggle(true) => b
            .bg(p.fill)
            .text_color(p.on_fill)
            .border_color(p.fill)
            .hover(move |b| b.bg(p.fill_hover).border_color(p.fill_hover))
            .active(move |b| b.bg(p.fill_pressed()).border_color(p.fill_pressed())),
    };
    b.focus_visible(move |b| {
        b.border_color(p.ink).shadow(vec![BoxShadow {
            inset: false,
            color: p.ink,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
        }])
    })
}
pub(super) fn button(c: &Cx, name: impl Into<SharedString>, cmd: C) -> Stateful<Div> {
    control(c, name, cmd, ButtonStyle::Subtle)
}
pub(super) fn action(
    c: &Cx,
    icon: &'static str,
    tip: impl Into<SharedString>,
    cmd: C,
) -> Stateful<Div> {
    let tip = SharedString::from(tr(&tip.into()));
    button(c, "", cmd)
        .w(px(34.))
        .px_0()
        .aria_label(tip.clone())
        .child(ico(icon, 16.))
        .occlude()
        .tooltip(move |w, c| Tooltip::new(tip.clone()).build(w, c))
}
pub(super) fn command(
    c: &Cx,
    icon: &'static str,
    name: &'static str,
    tip: impl Into<SharedString>,
    cmd: C,
) -> Stateful<Div> {
    action(c, icon, tip, cmd)
        .w_auto()
        .px(px(10.))
        .gap(px(8.))
        .text_size(px(14.))
        .child(tr(name))
}
pub(super) fn secondary(c: &Cx, name: impl Into<SharedString>, cmd: C) -> Stateful<Div> {
    control(c, name, cmd, ButtonStyle::Standard)
}
pub(super) fn solid(c: &Cx, name: impl Into<SharedString>, cmd: C) -> Stateful<Div> {
    control(c, name, cmd, ButtonStyle::Accent)
}
pub(super) fn choice(c: &Cx, name: impl Into<SharedString>, active: bool, cmd: C) -> Stateful<Div> {
    control(c, name, cmd, ButtonStyle::Toggle(active))
}

#[derive(IntoElement)]
struct TextBox {
    key: &'static str,
    state: Entity<InputState>,
    icon: Option<&'static str>,
}
impl RenderOnce for TextBox {
    fn render(self, w: &mut Window, c: &mut App) -> impl IntoElement {
        let p = colors(c);
        let focused = self.state.read(c).focus_handle(c).is_focused(w);
        let clear = !matches!(
            self.key,
            "api_key"
                | "password"
                | "font_size"
                | "indent"
                | "lineheight"
                | "ruler"
                | "delay"
                | "keyword"
                | "string"
                | "comment"
        );
        let input = Input::new(&self.state)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .cleanable(clear)
            .when_some(self.icon, |input, key| {
                input.prefix(ico(key, 15.).text_color(p.muted))
            })
            .text_size(px(14.))
            .px(px(10.))
            .py_0()
            .h(px(30.));
        div()
            .relative()
            .h(px(32.))
            .w_full()
            .min_w_0()
            .rounded(px(8.))
            .bg(if focused { p.main } else { p.control() })
            .when(!focused, |b| b.hover(move |b| b.bg(p.control_hover())))
            .border_1()
            .border_color(if p.contrast {
                p.ink
            } else if focused {
                p.accent.opacity(0.65)
            } else if self.key == "library" {
                transparent_black()
            } else {
                p.line
            })
            .child(input)
    }
}

impl Desk {
    pub(super) fn field_view(&self, key: &'static str) -> Div {
        self.text_box(key, None)
    }
    pub(super) fn field_icon(&self, key: &'static str, icon: &'static str) -> Div {
        self.text_box(key, Some(icon))
    }
    fn text_box(&self, key: &'static str, icon: Option<&'static str>) -> Div {
        div()
            .w_full()
            .h(px(32.))
            .min_w_0()
            .flex_shrink_0()
            .child(TextBox {
                key,
                state: self.fields[key].clone(),
                icon,
            })
    }
    pub(super) fn toggle_view(
        &self,
        c: &Cx,
        name: &'static str,
        active: bool,
        cmd: C,
    ) -> Stateful<Div> {
        let p = colors(c);
        let label = tr(name);
        let group = SharedString::from(format!("switch-{name}"));
        let track = row()
            .id("switch-track")
            .flex_shrink_0()
            .w(px(40.))
            .h(px(20.))
            .px(px(3.))
            .rounded_full()
            .border_1()
            .border_color(if active { p.fill } else { p.muted })
            .when(active, |v| v.bg(p.fill).justify_end())
            .group_hover(group.clone(), move |v| {
                v.bg(if active { p.fill_hover } else { p.hover })
            })
            .group_active(group.clone(), move |v| {
                v.bg(if active { p.fill_pressed() } else { p.pressed })
            })
            .child(
                div()
                    .id("switch-thumb")
                    .size(px(12.))
                    .rounded_full()
                    .bg(if active { p.on_fill } else { p.muted })
                    .group_hover(group.clone(), |v| v.size(px(14.)))
                    .group_active(group.clone(), |v| v.w(px(17.)).h(px(14.))),
            );
        row()
            .id(group.clone())
            .debug_selector(|| format!("switch-{name}"))
            .group(group)
            .role(Role::Switch)
            .aria_label(label.clone())
            .aria_toggled(if active {
                Toggled::True
            } else {
                Toggled::False
            })
            .tab_index(0)
            .w_full()
            .min_h(px(32.))
            .flex_shrink_0()
            .text_size(px(14.))
            .text_color(p.ink)
            .gap(px(10.))
            .cursor_pointer()
            .rounded(px(4.))
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |b| b.border_color(p.ink))
            .child(div().flex_1().min_w_0().child(label))
            .child(track)
            .on_click(c.listener(move |d, _, w, c| {
                c.stop_propagation();
                d.run(cmd.clone(), w, c);
            }))
    }
}

// Keep the expanded list at window level so it can extend beyond the scroll
// viewport of the settings pane. Only the trigger owns keyboard focus unless
// the combo box is searchable, in which case the filter input holds focus.
#[derive(Clone)]
pub(crate) struct ComboOption {
    pub label: SharedString,
    pub search: String,
    pub badge: Option<&'static str>,
    pub cmd: C,
}

impl ComboOption {
    fn plain(label: SharedString, cmd: C) -> Self {
        Self {
            search: String::new(),
            badge: None,
            label,
            cmd,
        }
    }

    fn matches(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let q = query.to_lowercase();
        self.label.to_lowercase().contains(&q) || self.search.to_lowercase().contains(&q)
    }
}

pub(crate) struct ComboBox {
    pub id: &'static str,
    anchor: Bounds<Pixels>,
    selected: usize,
    pub cursor: usize,
    items: Vec<ComboOption>,
    list: ScrollHandle,
    searchable: bool,
    preview_font: Option<SharedString>,
}

impl ComboBox {
    pub(crate) fn reset_scroll(&self) {
        self.list.scroll_to_item(0);
    }

    fn visible_indices(&self, query: &str) -> Vec<usize> {
        if !self.searchable || query.is_empty() {
            return (0..self.items.len()).collect();
        }
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.matches(query))
            .map(|(idx, _)| idx)
            .collect()
    }
}

impl Desk {
    pub(super) fn combo(
        &self,
        c: &Cx,
        id: &'static str,
        selected: usize,
        items: Vec<(SharedString, C)>,
    ) -> Stateful<Div> {
        self.combo_button(c, id, Some(selected), None, items)
    }

    pub(super) fn combo_searchable(
        &self,
        c: &Cx,
        id: &'static str,
        selected_label: SharedString,
        selected: usize,
        items: Vec<ComboOption>,
        preview_font: Option<SharedString>,
    ) -> Stateful<Div> {
        let p = colors(c);
        let expanded = self.combo_box.as_ref().is_some_and(|box_| box_.id == id);
        let geometry = ScrollHandle::new();
        let track = geometry.clone();
        let open = move |d: &mut Desk, w: &mut Window, c: &mut Cx| {
            if items.is_empty() {
                return;
            }
            let list = ScrollHandle::new();
            let sel = selected.min(items.len().saturating_sub(1));
            list.scroll_to_item(sel);
            d.combo_box = Some(ComboBox {
                id,
                selected: if selected < items.len() {
                    selected
                } else {
                    usize::MAX
                },
                cursor: 0,
                items: items.clone(),
                anchor: geometry.bounds(),
                list,
                searchable: true,
                preview_font: preview_font.clone(),
            });
            if d.fields.contains_key("combo_filter") {
                d.put("combo_filter", "", w, c);
                d.focus_field("combo_filter", w, c);
            }
            c.notify();
        };
        let keyboard = open.clone();
        let text = selected_label;
        row()
            .id(id)
            .debug_selector(|| id.to_string())
            .track_scroll(&track)
            .tab_index(0)
            .h(px(32.))
            .w_full()
            .role(Role::ComboBox)
            .aria_label(text.clone())
            .aria_expanded(expanded)
            .px(px(11.))
            .rounded(px(8.))
            .gap(px(9.))
            .text_size(px(14.))
            .bg(p.control())
            .border_1()
            .border_color(p.control_edge())
            .text_color(p.ink)
            .cursor_pointer()
            .hover(move |b| b.bg(p.control_hover()))
            .active(move |b| b.bg(p.pressed))
            .focus_visible(move |b| b.border_color(p.ink))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                ico(
                    if expanded {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    12.,
                )
                .text_color(p.muted),
            )
            .on_key_down(c.listener(move |d, e: &KeyDownEvent, w, c| {
                if matches!(e.keystroke.key.as_str(), "up" | "down" | "f4") {
                    w.prevent_default();
                    c.stop_propagation();
                    keyboard(d, w, c);
                }
            }))
            .on_click(c.listener(move |d, _, w, c| {
                c.stop_propagation();
                open(d, w, c);
            }))
    }

    // A command picker uses a fixed caption, with no checked value.
    pub(super) fn combo_button(
        &self,
        c: &Cx,
        id: &'static str,
        selection: Option<usize>,
        caption: Option<SharedString>,
        items: Vec<(SharedString, C)>,
    ) -> Stateful<Div> {
        let p = colors(c);
        let expanded = self.combo_box.as_ref().is_some_and(|box_| box_.id == id);
        let selected = selection
            .unwrap_or_default()
            .min(items.len().saturating_sub(1));
        let text = caption
            .or_else(|| items.get(selected).map(|v| v.0.clone()))
            .unwrap_or_default();
        let geometry = ScrollHandle::new();
        let track = geometry.clone();
        let options: Vec<ComboOption> = items
            .into_iter()
            .map(|(label, cmd)| ComboOption::plain(label, cmd))
            .collect();
        let open = move |d: &mut Desk, c: &mut Cx| {
            if options.is_empty() {
                return;
            }
            let list = ScrollHandle::new();
            list.scroll_to_item(selected);
            d.combo_box = Some(ComboBox {
                id,
                selected: if selection.is_some() {
                    selected
                } else {
                    usize::MAX
                },
                cursor: selected,
                items: options.clone(),
                anchor: geometry.bounds(),
                list,
                searchable: false,
                preview_font: None,
            });
            c.notify();
        };
        let keyboard = open.clone();
        row()
            .id(id)
            .debug_selector(|| id.to_string())
            .track_scroll(&track)
            .tab_index(0)
            .h(px(32.))
            .w_full()
            .role(Role::ComboBox)
            .aria_label(text.clone())
            .aria_expanded(expanded)
            .px(px(11.))
            .rounded(px(8.))
            .gap(px(9.))
            .text_size(px(14.))
            .bg(p.control())
            .border_1()
            .border_color(p.control_edge())
            .text_color(p.ink)
            .cursor_pointer()
            .hover(move |b| b.bg(p.control_hover()))
            .active(move |b| b.bg(p.pressed))
            .focus_visible(move |b| b.border_color(p.ink))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .child(
                ico(
                    if expanded {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    12.,
                )
                .text_color(p.muted),
            )
            .on_key_down(c.listener(move |d, e: &KeyDownEvent, w, c| {
                if matches!(e.keystroke.key.as_str(), "up" | "down" | "f4") {
                    w.prevent_default();
                    c.stop_propagation();
                    keyboard(d, c);
                }
            }))
            .on_click(c.listener(move |d, _, _, c| {
                c.stop_propagation();
                open(d, c);
            }))
    }

    pub(super) fn combo_icon_button(
        &self,
        c: &Cx,
        id: &'static str,
        icon: &'static str,
        tip: impl Into<SharedString>,
        items: Vec<(SharedString, C)>,
    ) -> Stateful<Div> {
        let p = colors(c);
        let tip = tip.into();
        let expanded = self.combo_box.as_ref().is_some_and(|box_| box_.id == id);
        let geometry = ScrollHandle::new();
        let track = geometry.clone();
        let options: Vec<ComboOption> = items
            .into_iter()
            .map(|(label, cmd)| ComboOption::plain(label, cmd))
            .collect();
        let open = move |d: &mut Desk, c: &mut Cx| {
            if options.is_empty() {
                return;
            }
            let list = ScrollHandle::new();
            list.scroll_to_item(0);
            d.combo_box = Some(ComboBox {
                id,
                selected: usize::MAX,
                cursor: 0,
                items: options.clone(),
                anchor: geometry.bounds(),
                list,
                searchable: false,
                preview_font: None,
            });
            c.notify();
        };
        let keyboard = open.clone();
        row()
            .id(id)
            .debug_selector(|| id.to_string())
            .track_scroll(&track)
            .tab_index(0)
            .size(px(28.))
            .flex_shrink_0()
            .justify_center()
            .role(Role::ComboBox)
            .aria_label(tip.clone())
            .aria_expanded(expanded)
            .rounded_full()
            .border_1()
            .border_color(transparent_black())
            .bg(if expanded {
                p.wash
            } else {
                transparent_black()
            })
            .text_color(if expanded { p.accent } else { p.muted })
            .cursor_pointer()
            .hover(move |b| b.bg(p.hover).text_color(p.ink))
            .active(move |b| b.bg(p.pressed))
            .focus_visible(move |b| b.border_color(p.ink))
            .child(ico(icon, 14.))
            .tooltip(move |w, c| Tooltip::new(tip.clone()).build(w, c))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_key_down(c.listener(move |d, e: &KeyDownEvent, w, c| {
                if matches!(
                    e.keystroke.key.as_str(),
                    "up" | "down" | "f4" | "enter" | "space"
                ) {
                    w.prevent_default();
                    c.stop_propagation();
                    keyboard(d, c);
                }
            }))
            .on_click(c.listener(move |d, _, _, c| {
                c.stop_propagation();
                open(d, c);
            }))
    }

    pub(crate) fn combo_key(&mut self, key: &Keystroke, w: &mut Window, c: &mut Cx) -> bool {
        let Some(searchable) = self.combo_box.as_ref().map(|b| b.searchable) else {
            return false;
        };
        if searchable
            && self
                .fields
                .get("combo_filter")
                .is_some_and(|f| f.read(c).is_composing())
        {
            return false;
        }
        if key.modifiers.control && self.combo_box.is_some() {
            if searchable && !matches!(key.key.as_str(), "escape" | "tab" | "enter") {
                return false;
            }
            self.combo_box = None;
            c.notify();
            return false;
        }
        let query = if searchable {
            self.field("combo_filter", c)
        } else {
            String::new()
        };
        let Some(combo) = &mut self.combo_box else {
            return false;
        };
        let visible = combo.visible_indices(&query);
        let count = visible.len();
        let mut accept = false;
        let mut close = false;
        match key.key.as_str() {
            "escape" | "f4" | "tab" => close = true,
            "enter" => accept = count > 0,
            "space" if !searchable => accept = count > 0,
            "up" if count > 0 => combo.cursor = combo.cursor.saturating_sub(1),
            "down" if key.modifiers.alt => close = true,
            "down" if count > 0 => combo.cursor = (combo.cursor + 1).min(count - 1),
            "home" if !searchable && count > 0 => combo.cursor = 0,
            "end" if !searchable && count > 0 => combo.cursor = count - 1,
            "pageup" if count > 0 => combo.cursor = combo.cursor.saturating_sub(7),
            "pagedown" if count > 0 => combo.cursor = (combo.cursor + 7).min(count - 1),
            s if !searchable && count > 0 && s.chars().count() == 1 => {
                if let Some(n) = (1..=count).map(|i| (combo.cursor + i) % count).find(|&i| {
                    combo.items[visible[i]]
                        .label
                        .to_lowercase()
                        .starts_with(&s.to_lowercase())
                }) {
                    combo.cursor = n;
                }
            }
            _ if searchable => return false,
            _ => {}
        }
        if accept {
            let idx = visible[combo.cursor.min(count - 1)];
            let cmd = combo.items[idx].cmd.clone();
            self.run(cmd, w, c);
        } else if close {
            self.combo_box = None;
            if self.in_settings() {
                self.settings_focus.focus(w, c);
            }
        } else if count > 0 {
            combo.list.scroll_to_item(combo.cursor.min(count - 1));
        }
        if key.key == "tab" {
            if key.modifiers.shift {
                w.focus_prev(c)
            } else {
                w.focus_next(c)
            }
        }
        c.stop_propagation();
        w.prevent_default();
        c.notify();
        true
    }

    pub(super) fn combo_layer(&self, combo: &ComboBox, window: Size<Pixels>, c: &Cx) -> Div {
        let p = colors(c);
        let query = if combo.searchable {
            self.field("combo_filter", c)
        } else {
            String::new()
        };
        let visible = combo.visible_indices(&query);
        let search_h = if combo.searchable { 42. } else { 0. };
        let preview_h = if combo.preview_font.is_some() { 32. } else { 0. };
        let max_h = if combo.searchable { 340. } else { 282. };
        let rows_h = (visible.len().max(1) as f32 * 34.) + 10.;
        let height = (rows_h + search_h + preview_h)
            .min(max_h)
            .min((f32::from(window.height) - 16.).max(44.));
        let min_w = if combo.searchable { 240. } else { 152. };
        let width = f32::from(combo.anchor.size.width)
            .max(min_w)
            .min((f32::from(window.width) - 16.).max(60.));
        let x = f32::from(combo.anchor.left())
            .clamp(8., (f32::from(window.width) - width - 8.).max(8.));
        // Keep the trigger visible when possible. On short windows place
        // the selected row over the trigger and clamp the menu to the client.
        let below = f32::from(combo.anchor.bottom()) + 3.;
        let above = f32::from(combo.anchor.top()) - height - 3.;
        let limit = (f32::from(window.height) - height - 8.).max(8.);
        let y = if below <= limit {
            below
        } else if above >= 8. {
            above
        } else {
            (f32::from(combo.anchor.top()) - 5. - 34. * combo.selected.min(6) as f32)
                .clamp(8., limit)
        };
        let list = col()
            .id("fluent-combo-items")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&combo.list)
            .role(Role::ListBox)
            .w_full()
            .when(visible.is_empty(), |b| {
                b.child(caption(c, "未找到匹配项").px(px(10.)).py(px(8.)))
            })
            .children(visible.iter().enumerate().map(|(pos, &idx)| {
                let item = &combo.items[idx];
                let selected = combo.selected == idx;
                let cursor = combo.cursor == pos;
                let cmd = item.cmd.clone();
                let name = item.label.clone();
                let badge = item.badge;
                row()
                    .id(("combo-option", pos))
                    .debug_selector(move || format!("option-{pos}"))
                    .role(Role::ListBoxOption)
                    .aria_selected(selected)
                    .aria_label(name.clone())
                    .when(cursor, |b| b.aria_active_descendant().bg(p.hover))
                    .relative()
                    .w_full()
                    .flex_shrink_0()
                    .h(px(34.))
                    .px(px(8.))
                    .gap(px(9.))
                    .rounded(px(5.))
                    .text_size(px(14.))
                    .text_color(p.ink)
                    .cursor_pointer()
                    .hover(move |b| b.bg(p.pressed))
                    .active(move |b| b.bg(p.wash))
                    .when(selected, |b| b.font_weight(FontWeight::SEMIBOLD))
                    .child(div().size(px(13.)).flex_shrink_0().when(selected, |b| {
                        b.child(ico("check", 13.).text_color(p.accent))
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when_some(badge, |b, tag| {
                        b.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(p.track)
                                .text_size(px(11.))
                                .text_color(p.muted)
                                .child(tr(tag)),
                        )
                    })
                    .on_mouse_down(MouseButton::Left, |_, w, c| {
                        w.prevent_default();
                        c.stop_propagation();
                    })
                    .on_click(c.listener(move |d, _, w, c| {
                        c.stop_propagation();
                        d.run(cmd.clone(), w, c);
                    }))
            }));
        let preview_name = combo.preview_font.clone();
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(c.listener(|d, _, w, c| {
                        w.prevent_default();
                        c.stop_propagation();
                        d.combo_box = None;
                        c.notify();
                    })),
            )
            .child(
                col()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.control_edge())
                    .bg(p.surface)
                    .p(px(4.))
                    .occlude()
                    .shadow_lg()
                    .when(combo.searchable && self.fields.contains_key("combo_filter"), |b| {
                        b.child(
                            div()
                                .h(px(42.))
                                .flex_shrink_0()
                                .p(px(4.))
                                .child(self.field_icon("combo_filter", "search")),
                        )
                    })
                    .child(list.vertical_scrollbar(&combo.list))
                    .when_some(preview_name, |b, fam| {
                        b.child(
                            row()
                                .flex_shrink_0()
                                .h(px(30.))
                                .px(px(10.))
                                .border_t_1()
                                .border_color(p.line)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(p.muted)
                                        .font_family(fam)
                                        .child("AaBb 中文 0123"),
                                ),
                        )
                    }),
            )
    }
}
