use super::menus::Flyout;
use super::*;

fn library_heading(c: &Cx, dock: f32, grip: f32, sidebar_tip: String) -> Stateful<Div> {
    // Keep the icon and wordmark in the title bar's drag area.
    let compact = dock < 224.;
    let button_width = px(if compact { 28. } else { 32. });
    row()
        .id("library-heading")
        .debug_selector(|| "library-heading".into())
        .w(px(dock))
        .mr(px(grip))
        .h_full()
        .flex_shrink_0()
        .pl(px(if compact { 8. } else { 14. }))
        .pr(px(if compact { 3. } else { 6. }))
        .gap_0()
        .child(
            img(APP_ICON.clone())
                .debug_selector(|| "library-brand-icon".into())
                .flex_shrink_0()
                .size(px(16.))
                .mr(px(8.)),
        )
        .child(
            div()
                .id("library-brand")
                .debug_selector(|| "library-brand".into())
                .role(Role::Heading)
                .aria_label("FlashNote")
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(crate::fluent::ui_font("en"))
                .font_weight(FontWeight::NORMAL)
                .text_size(px(12.))
                .text_color(colors(c).ink)
                .child("FlashNote"),
        )
        .child(
            action(c, "folder-open", "打开笔记目录", C::CurrentFolder)
                .debug_selector(|| "library-folder".into())
                .w(button_width),
        )
        .child(
            action(c, "file-plus", "新建笔记", C::New)
                .debug_selector(|| "library-new".into())
                .w(button_width),
        )
        .child(
            action(c, "panel-left", sidebar_tip, C::Sidebar)
                .debug_selector(|| "library-toggle".into())
                .w(button_width)
                .aria_expanded(true),
        )
}

impl Desk {
    pub(super) fn title(&self, c: &Cx, dock: f32, width: f32, grip: f32) -> TitleBar {
        let p = colors(c);
        let tight = width < 410.;
        let inset = if tight { 2. } else { 8. };
        let action_width = if tight { 28. } else { 34. };
        // Keep the active tab (including its close button) reachable beside the
        // system controls, add button, overflow menu and a draggable spacer.
        let available = (width
            - 102.
            - 2. * action_width
            - 4. * inset
            - if dock == 0. && !self.quick { 46. } else { 0. })
        .max(84.);
        let tab_width = |pin| available.min(if pin { 142. } else { 198. });
        let extent = self
            .tabs
            .iter()
            .map(|t| tab_width(t.s.pin) + 4.)
            .sum::<f32>()
            + if self.has_settings() {
                tab_width(false) + 4.
            } else {
                0.
            };
        let surface = |id, active: bool, title: String, width: f32| {
            row()
                .id(("tab", id))
                .group("window-tab")
                .block_mouse_except_scroll()
                .role(Role::Tab)
                .aria_selected(active)
                .tab_index(0)
                .tab_stop(active)
                .relative()
                .aria_label(title)
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .flex_shrink_0()
                .w(px(width))
                .h(px(32.))
                .pl(px(if tight { 6. } else { 10. }))
                .pr(px(4.))
                .gap(px(if tight { 4. } else { 9. }))
                .rounded(px(7.))
                .border_1()
                .border_color(transparent_black())
                .text_size(px(14.))
                .text_color(if active { p.ink } else { p.muted })
                .focus_visible(move |b| b.border_color(p.ink))
                .cursor_pointer()
                .when(active, |b| b.bg(p.tab).border_color(p.line))
                .when(!active, |b| {
                    b.hover(move |b| b.bg(p.hover).text_color(p.ink))
                        .active(move |b| b.bg(p.pressed))
                })
                .on_key_down(c.listener(move |d, e: &KeyDownEvent, w, c| {
                    if e.keystroke.modifiers.modified() {
                        return;
                    }
                    let cmd = match e.keystroke.key.as_str() {
                        "left" => C::NextTab(true),
                        "right" => C::NextTab(false),
                        "home" => C::Tab(0),
                        "end" if d.has_settings() => C::ShowSettings,
                        "end" => C::Tab(d.tabs.len().saturating_sub(1)),
                        _ => return,
                    };
                    w.prevent_default();
                    c.stop_propagation();
                    d.run(cmd, w, c);
                }))
        };
        let close = |cmd, active: bool| {
            button(c, "", cmd)
                .size(px(24.))
                .px_0()
                .block_mouse_except_scroll()
                .when(!active && !p.contrast, |b| {
                    b.opacity(0.)
                        .group_hover("window-tab", |b| b.opacity(1.))
                        .focus_visible(|b| b.opacity(1.))
                })
                .aria_label(tr("关闭标签"))
                .child(ico("x", 10.))
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .tooltip(|w, c| Tooltip::new(tr("关闭标签")).build(w, c))
        };
        let bar = row()
            .id("tabs")
            .debug_selector(|| "workspace-tabs".into())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .role(Role::TabList)
            .aria_label(tr("所有标签页"))
            .w(px(extent.min(available)))
            .min_w_0()
            .h(px(34.))
            .gap(px(4.))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .children(self.tabs.iter().enumerate().map(|(i, t)| {
                let active = i == self.active && !self.in_settings();
                let mut title = tab_name(t);
                if let Some(path) = t.path()
                    && self.tabs.iter().any(|other| {
                        other.s.key != t.s.key
                            && other
                                .path()
                                .is_some_and(|p| p.file_name() == path.file_name())
                    })
                    && let Some(dir) = path.parent().and_then(Path::file_name)
                {
                    title = format!("{title} · {}", dir.to_string_lossy());
                }
                let full = t
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| title.clone());
                surface(i, active, title.clone(), tab_width(t.s.pin))
                    .debug_selector(move || format!("document-tab-{i}"))
                    .child(
                        ico(
                            if t.s.pin {
                                "pin"
                            } else if t.viewing() {
                                if t.viewer.as_ref().is_some_and(|v| v.is_image()) {
                                    "image"
                                } else {
                                    "file-text"
                                }
                            } else if t.big.is_some() {
                                "logs"
                            } else if t.s.lang == "markdown" {
                                "file-type"
                            } else if t.s.lang == "svg" {
                                "code-xml"
                            } else if t.s.lang == "plain" {
                                "file-text"
                            } else {
                                "file-code"
                            },
                            16.,
                        )
                        .text_color(if active {
                            p.accent
                        } else {
                            p.muted
                        }),
                    )
                    .child(div().min_w_0().flex_1().truncate().child(title.clone()))
                    .when(t.dirty, |b| {
                        b.child(div().size(px(6.)).rounded_full().bg(if t.error.is_some() {
                            p.warn
                        } else {
                            p.accent
                        }))
                    })
                    .child(close(C::Close(i), active))
                    .tooltip(move |w, c| Tooltip::new(full.clone()).build(w, c))
                    .on_click(c.listener(move |d, _, w, c| d.run(C::Tab(i), w, c)))
                    .on_mouse_down(
                        MouseButton::Middle,
                        c.listener(move |d, _, w, c| d.run(C::Close(i), w, c)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        c.listener(move |d, e: &MouseDownEvent, w, c| {
                            w.prevent_default();
                            d.run(C::Tab(i), w, c);
                            d.popup_anchor = e.position;
                            d.run(C::Panel(P::Popup), w, c);
                        }),
                    )
                    .on_drag(DragTab(i, title), |tab, _, _, c| {
                        c.new(|_| DragTab(tab.0, tab.1.clone()))
                    })
                    .on_drop(c.listener(move |d, tab: &DragTab, w, c| {
                        if tab.0 < d.tabs.len()
                            && i < d.tabs.len()
                            && d.tabs[i].s.pin == d.tabs[tab.0].s.pin
                        {
                            let t = d.tabs.remove(tab.0);
                            d.tabs.insert(i, t);
                            d.leave_settings();
                            d.focus(i, w, c);
                        }
                    }))
            }))
            .when(self.has_settings(), |bar| {
                let selected = self.in_settings();
                bar.child(
                    surface(self.tabs.len(), selected, tr("设置"), tab_width(false))
                        .id("settings-tab")
                        .debug_selector(|| "settings-tab".into())
                        .child(ico("sliders-horizontal", 16.).text_color(if selected {
                            p.accent
                        } else {
                            p.muted
                        }))
                        .child(div().min_w_0().flex_1().truncate().child(tr("设置")))
                        .child(
                            close(C::CloseSettings, selected)
                                .debug_selector(|| "close-settings".into()),
                        )
                        .on_click(c.listener(|d, _, w, c| d.run(C::ShowSettings, w, c)))
                        .on_mouse_down(
                            MouseButton::Middle,
                            c.listener(|d, _, w, c| d.run(C::CloseSettings, w, c)),
                        ),
                )
            });
        TitleBar::new()
            .pl_0()
            .h(px(46.))
            .bg(p.rail.opacity(0.))
            .border_b_0()
            .on_close_window(c.listener(|d, _, w, c| {
                if d.window_should_close(w, c) {
                    c.quit();
                }
            }))
            .child(
                row()
                    .id("window-tabs")
                    .h_full()
                    .w_full()
                    .pr(px(inset))
                    .gap_0()
                    .when(dock > 0., |b| {
                        b.child(library_heading(
                            c,
                            dock,
                            grip,
                            self.tip_with_shortcut("笔记侧栏", "view.sidebar"),
                        ))
                    })
                    .when(dock == 0. && !self.quick, |b| {
                        b.child(
                            action(
                                c,
                                "panel-left",
                                self.tip_with_shortcut("笔记侧栏", "view.sidebar"),
                                C::Sidebar,
                            )
                            .debug_selector(|| "library-toggle".into())
                            .aria_expanded(false)
                            .ml(px(8.))
                            .mr(px(4.)),
                        )
                    })
                    .when(self.quick, |b| b.pl(px(8.)))
                    .child(bar)
                    .child(
                        action(
                            c,
                            "plus",
                            self.tip_with_shortcut("新建", "file.new"),
                            C::New,
                        )
                        .debug_selector(|| "add-tab".into())
                        .w(px(action_width)),
                    )
                    .child(gap().min_w(px(inset * 2.)))
                    .child(
                        action(c, "chevron-down", "所有标签页", C::Panel(P::Tabs))
                            .debug_selector(|| "tab-list-menu".into())
                            .track_scroll(&self.presentation.tab_menu_anchor)
                            .w(px(action_width))
                            .aria_expanded(self.panel == P::Tabs)
                            .when(self.panel == P::Tabs, |b| b.text_color(p.accent).bg(p.wash)),
                    ),
            )
    }

    pub(super) fn toolbar(&self, c: &Cx, width: f32) -> Div {
        let t = self.tab();
        let p = colors(c);
        let hex = t.hex();
        let viewer = t.viewing();
        let csv = !hex && crate::csv_view::is_csv(&t.s.lang);
        let table = t.csv.active();
        let paged = !hex && t.big.is_some();
        let normal = !hex && !table && !paged;
        let md = normal && t.s.lang == "markdown";
        let svg = normal && t.s.lang == "svg";
        let previewable = md || svg;
        // Keep the menu button accessible when the notebook dock is open.
        let width = if width < 660. { width - 36. } else { width };
        let labels = width >= if previewable || csv { 1010. } else { 810. };
        let split_save = normal && width >= 410.;
        let editing = normal && width >= 520.;
        let history = normal && width >= 460.;
        let preview_modes = previewable && width >= 750.;
        let outline = !viewer && !table && width >= 610.;
        let preview = normal && !csv && width >= 385.;
        let linked = md && t.s.view == 1 && width >= 630.;
        let ai = !viewer && !table && width >= 395.;

        let overflow = move |desk: &Desk| {
            let t = desk.tab();
            let mut overflow = vec![
                ("menu", "全部命令", C::Panel(P::Commands)),
                (
                    if desk.cfg.line_numbers {
                        "check"
                    } else {
                        "list-ordered"
                    },
                    "显示行号",
                    C::Toggle("numbers"),
                ),
            ];
            if hex {
                overflow.truncate(1);
                overflow.push(("refresh-cw", "重新载入", C::Reload));
                if t.viewer.is_none() {
                    overflow.push(("file-code", "按编码重新打开", C::Panel(P::Format)));
                }
                overflow.push(("save", "另存副本", C::SaveAs));
            } else if t.path().is_some() && t.viewer.is_none() {
                overflow.push(("file-code", "以 HEX 模式查看", C::Hex));
            }
            if t.viewer.is_some() {
                overflow.push(if viewer {
                    ("file-code", "以 HEX 模式查看", C::Hex)
                } else {
                    ("file-text", "文档预览", C::Document)
                });
            }
            if t.big.as_ref().is_some_and(|r| r.allow_edit) {
                overflow.push(("file-text", "启用编辑", C::LargeEdit));
            }
            if csv {
                overflow.push(("file-text", "切换 CSV 表格视图", C::CsvTable));
            }
            if !split_save && !hex {
                overflow.extend([
                    ("save", "另存为…", C::SaveAs),
                    ("file-text", "保存全部", C::SaveAll),
                ]);
            }
            if !editing && normal {
                overflow.extend([
                    ("undo-2", "撤销", C::Undo),
                    ("redo-2", "重做", C::Redo),
                    ("text-wrap", "自动换行", C::Toggle("wrap")),
                ]);
            }
            if paged && !table {
                overflow.push(("text-wrap", "自动换行", C::Toggle("wrap")));
            }
            if !outline && !viewer && !table {
                overflow.push(("list-tree", "大纲和书签", C::Panel(P::Outline)));
            }
            if !preview && normal && !csv {
                overflow.push(("columns-2", "切换 Markdown 预览", C::Preview(3)));
            }
            if t.s.view != 0 && !history {
                overflow.push(("refresh-cw", "刷新预览", C::Refresh));
            }
            if t.s.view == 1 && md && !linked {
                overflow.push(("link", "联动滚动预览", C::Toggle("linked")));
            }
            if !history && normal {
                overflow.push(("rotate-ccw-clock", "历史版本", C::History));
            }
            if !ai && !viewer && !table {
                overflow.push(("sparkles", "AI 助手", C::AI(false)));
            }
            overflow.push(("rotate-ccw", "恢复关闭的标签", C::Reopen));
            if normal {
                overflow.push(("file-type", "转为 Markdown 笔记", C::MarkDown));
            }
            overflow.extend([
                ("file-input", "导入笔记", C::Import),
                ("folder-open", "打开所在目录", C::Reveal),
                ("x", "退出 FlashNote", C::Exit),
            ]);
            overflow
        };
        let cmd = |icon, name, tip, key| {
            if labels {
                command(c, icon, name, tip, key)
            } else {
                action(c, icon, tip, key)
            }
        };
        row()
            .h(px(48.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.line)
            .px(px(10.))
            .gap(px(2.))
            .child(
                action(
                    c,
                    "menu",
                    self.tip_with_shortcut("全部命令", "app.commands"),
                    C::Panel(P::Commands),
                )
                .debug_selector(|| "main-menu-trigger".into())
                .aria_expanded(self.panel == P::Commands)
                .when(self.panel == P::Commands, |b| {
                    b.bg(p.pressed).text_color(p.accent)
                }),
            )
            .child(cmd(
                "folder-open",
                "打开",
                self.tip_with_shortcut("打开文件", "file.open"),
                C::Open,
            ))
            .child(
                row()
                    .gap_0()
                    .flex_shrink_0()
                    .when(split_save, |b| {
                        b.rounded(px(4.)).hover(move |b| b.bg(p.hover))
                    })
                    .child(if hex || paged {
                        cmd("save", "另存副本", "另存副本".to_owned(), C::SaveAs)
                    } else {
                        cmd(
                            "save",
                            "保存",
                            self.tip_with_shortcut("保存", "file.save"),
                            C::Save,
                        )
                    })
                    .when(split_save, |b| {
                        b.child(div().w(px(1.)).h(px(16.)).bg(p.stroke))
                            .child(self.command_flyout(c, Flyout::Save, move |_| {
                                if svg {
                                    vec![
                                        ("save", "另存为…", C::SaveAs),
                                        ("file-text", "保存全部", C::SaveAll),
                                        (
                                            "download",
                                            "导出 PNG (1x)",
                                            C::Media(crate::commands::MediaCmd::ExportSvgPng(1)),
                                        ),
                                        (
                                            "download",
                                            "导出 PNG (2x)",
                                            C::Media(crate::commands::MediaCmd::ExportSvgPng(2)),
                                        ),
                                        (
                                            "download",
                                            "导出 PNG (3x)",
                                            C::Media(crate::commands::MediaCmd::ExportSvgPng(3)),
                                        ),
                                    ]
                                } else {
                                    vec![
                                        ("save", "另存为…", C::SaveAs),
                                        ("file-text", "保存全部", C::SaveAll),
                                        ("file-code", "导出 HTML", C::Export(false)),
                                        ("file-type", "导出 PDF", C::Export(true)),
                                    ]
                                }
                            }))
                    }),
            )
            .when(editing, |b| {
                b.child(rule(c))
                    .child(action(c, "undo-2", "撤销 · Ctrl+Z", C::Undo))
                    .child(action(c, "redo-2", "重做 · Ctrl+Y", C::Redo))
            })
            .when(
                !viewer && !table && (width >= 385. || !(csv || t.viewer.is_some())),
                |b| {
                    b.child(rule(c)).child(
                        cmd(
                            "search",
                            "查找",
                            if hex {
                                self.tip_with_shortcut("查找字节", "find.find")
                            } else {
                                self.tip_with_shortcut("查找替换", "find.find")
                            },
                            C::Panel(P::Find),
                        )
                        .aria_expanded(self.panel == P::Find)
                        .when(self.panel == P::Find, |b| {
                            b.bg(p.pressed).text_color(p.accent)
                        }),
                    )
                },
            )
            .when(hex && width >= 430., |b| {
                b.child(cmd("refresh-cw", "重新载入", "重新载入".to_owned(), C::Reload))
            })
            .when(editing || (paged && !table && width >= 385.), |b| {
                b.child(
                    action(
                        c,
                        "text-wrap",
                        self.tip_with_shortcut("自动换行", "view.wrap"),
                        C::Toggle("wrap"),
                    )
                        .aria_toggled(if t.s.wrap {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .when(t.s.wrap, |b| b.bg(p.pressed).text_color(p.accent)),
                )
            })
            .when(outline, |b| {
                b.child(
                    action(c, "list-tree", "大纲和书签", C::Panel(P::Outline))
                        .aria_expanded(self.panel == P::Outline)
                        .when(self.panel == P::Outline, |b| {
                            b.bg(p.pressed).text_color(p.accent)
                        }),
                )
            })
            .child(gap())
            .when(t.viewer.is_some() || csv, |b| {
                let items = if csv {
                    [
                        (if paged { "文本" } else { "编辑" }, !table, C::CsvTable),
                        ("表格", table, C::CsvTable),
                    ]
                } else {
                    [("预览", viewer, C::Document), ("HEX", !viewer, C::Hex)]
                };
                b.child(
                    row()
                        .rounded(px(6.))
                        .p(px(2.))
                        .gap(px(1.))
                        .bg(p.track)
                        .children(
                            items
                                .into_iter()
                                .filter(|(_, selected, _)| !selected || width >= 515.)
                                .map(|(name, chosen, cmd)| {
                                    let cmd = if csv && chosen { C::Dismiss } else { cmd };
                                    button(c, name, cmd)
                                        .h(px(28.))
                                        .px(px(9.))
                                        .aria_toggled(if chosen {
                                            Toggled::True
                                        } else {
                                            Toggled::False
                                        })
                                        .when(chosen, |b| {
                                            b.bg(p.surface)
                                                .border_1()
                                                .border_color(p.line)
                                                .text_color(p.accent)
                                                .font_weight(FontWeight::SEMIBOLD)
                                        })
                                }),
                        ),
                )
            })
            .when(preview_modes, |b| {
                b.child(
                    row()
                        .gap(px(2.))
                        .rounded(px(6.))
                        .p(px(2.))
                        .bg(p.track)
                        .children(["编辑", "分栏", "预览"].into_iter().enumerate().map(
                            |(i, label)| {
                                let selected = t.s.view == i as u8;
                                button(c, label, C::Preview(i as u8))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .aria_toggled(if selected {
                                        Toggled::True
                                    } else {
                                        Toggled::False
                                    })
                                    .when(selected, |b| {
                                        b.bg(p.surface)
                                            .border_1()
                                            .border_color(p.line)
                                            .text_color(p.accent)
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                            },
                        )),
                )
            })
            .when(!preview_modes && preview, |b| {
                b.child(
                    action(
                        c,
                        "columns-2",
                        self.tip_with_shortcut("Markdown 分栏预览", "markdown.preview_toggle"),
                        C::Preview(3),
                    )
                    .aria_toggled(if t.s.view != 0 {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .when(t.s.view != 0, |b| b.bg(p.pressed).text_color(p.accent)),
                )
            })
            .when(t.s.view != 0 && history, |b| {
                b.child(action(c, "refresh-cw", "刷新预览", C::Refresh))
            })
            .when(linked, |b| {
                b.child(
                    action(
                        c,
                        if self.cfg.display.linked {
                            "link"
                        } else {
                            "unlink"
                        },
                        "联动滚动预览",
                        C::Toggle("linked"),
                    )
                    .aria_toggled(if self.cfg.display.linked {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .when(self.cfg.display.linked, |b| b.text_color(p.accent)),
                )
            })
            .when(ai, |b| {
                b.child(
                    action(c, "sparkles", "AI 助手", C::AI(false))
                        .debug_selector(|| "toolbar-ai".into())
                        .text_color(p.accent)
                        .aria_expanded(self.panel == P::AI)
                        .when(self.panel == P::AI, |b| b.bg(p.wash)),
                )
            })
            .when(history, |b| {
                b.child(
                    action(c, "rotate-ccw-clock", "历史版本", C::History)
                        .aria_expanded(self.panel == P::History)
                        .when(self.panel == P::History, |b| {
                            b.text_color(p.accent).bg(p.pressed)
                        }),
                )
            })
            .child(rule(c))
            .child(self.command_flyout(c, Flyout::Overflow, overflow))
    }

    pub(super) fn sidebar_view(&self, c: &Cx) -> Div {
        let p = colors(c);
        let side = col().h_full().flex_shrink_0().child(
            div()
                .px(px(12.))
                .mt(px(4.))
                .mb(px(9.))
                .flex_shrink_0()
                .child(self.field_icon("library", "search")),
        );
        // Give the list a reachable viewport even when the window is short.
        let mut navigation = col()
            .id("library-folders")
            .role(Role::Navigation)
            .aria_label(tr("笔记本"))
            .max_h(relative(0.46))
            .overflow_y_scroll()
            .px(px(9.))
            .gap(px(2.));
        for (i, (icon, name)) in [
            ("notebook-text", "我的笔记"),
            ("clock-3", "最近文件"),
            ("star", "星标"),
            ("trash", "回收站"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = self.category == i;
            if i == LIBRARY_STARRED {
                navigation = navigation.child(
                    div()
                        .mx(px(8.))
                        .my(px(4.))
                        .h(px(1.))
                        .bg(p.line)
                        .flex_shrink_0(),
                );
            }
            let count = match i {
                LIBRARY_NOTES => Some(self.library.len()),
                LIBRARY_RECENT => Some(self.cfg.recent_files.len()),
                LIBRARY_TRASH => Some(self.trash.len()),
                _ => None,
            };
            navigation = navigation.child(
                button(c, "", C::Library(i))
                    .relative()
                    .debug_selector(move || format!("library-category-{i}"))
                    .aria_label(tr(name))
                    .aria_selected(active)
                    .h(px(34.))
                    .w_full()
                    .pl(px(12.))
                    .pr(px(12.))
                    .rounded(px(7.))
                    .justify_start()
                    .gap(px(12.))
                    .text_size(px(14.))
                    .when(active, |b| b.bg(p.selected).font_weight(FontWeight::MEDIUM))
                    .child(ico(icon, 16.).text_color(if active { p.accent } else { p.ink }))
                    .child(div().flex_1().min_w_0().truncate().child(tr(name)))
                    .when_some(count, |b, n| {
                        b.child(caption(c, n.to_string()).flex_shrink_0())
                    }),
            );
        }
        let mut list = scroll("notes").px(px(9.)).py(px(6.)).gap(px(2.));
        if self.category == LIBRARY_RECENT {
            for path in &self.cfg.recent_files {
                let full = path.display().to_string();
                list = list.child(
                    button(c, "", C::OpenPath(path.clone()))
                        .w_full()
                        .h(px(36.))
                        .aria_label(full.clone())
                        .justify_start()
                        .px(px(12.))
                        .gap(px(10.))
                        .when(
                            !self.in_settings() && self.tab().path() == Some(path),
                            |b| b.bg(p.tab).border_color(p.line).text_color(p.ink),
                        )
                        .child(ico("file-text", 16.))
                        .child(div().min_w_0().flex_1().truncate().child(filename(path)))
                        .tooltip(move |w, c| Tooltip::new(full.clone()).build(w, c)),
                );
            }
            if self.cfg.recent_files.is_empty() {
                list = list.child(caption(c, "暂无记录").px_3().py_3());
            } else {
                list = list.child(
                    secondary(c, "清空最近列表", C::ClearRecent)
                        .mx(px(6.))
                        .mt(px(8.)),
                );
            }
        } else {
            let notes = if self.category == LIBRARY_TRASH {
                self.trash.iter().collect::<Vec<_>>()
            } else {
                self.notes
                    .iter()
                    .filter(|n| match self.category {
                        LIBRARY_STARRED => n.pinned,
                        _ => true,
                    })
                    .collect()
            };
            let empty = notes.is_empty();
            let mut prev = None;
            let mut folded = false;
            // Search hits should be visible even if the user folded their date.
            let searching = !self.field("library", c).is_empty() && self.category != LIBRARY_TRASH;
            for n in notes.into_iter().take(500) {
                let time = chrono::DateTime::from_timestamp_millis(n.modified)
                    .unwrap_or_default()
                    .with_timezone(&chrono::Local);
                let group = match (chrono::Local::now().date_naive() - time.date_naive()).num_days()
                {
                    0 => "今天".to_owned(),
                    1 => "昨天".to_owned(),
                    _ => time.format("%Y-%m-%d").to_string(),
                };
                if prev.as_ref() != Some(&group) {
                    let text = tr(&group);
                    folded = !searching
                        && self
                            .presentation
                            .folded_note_groups
                            .contains(&(self.category, group.clone()));
                    let heading = div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(text.clone());
                    list = if searching {
                        list.child(heading.mx(px(12.)).my(px(6.)).flex_shrink_0())
                    } else {
                        list.child(
                            button(c, "", C::ToggleNoteGroup(group.clone()))
                                .debug_selector(|| "note-group".into())
                                .aria_expanded(!folded)
                                .aria_label(text)
                                .justify_start()
                                .px(px(12.))
                                .gap(px(6.))
                                .rounded(px(7.))
                                .child(heading)
                                .child(
                                    ico(
                                        if folded {
                                            "chevron-right"
                                        } else {
                                            "chevron-down"
                                        },
                                        10.,
                                    )
                                    .text_color(p.muted),
                                ),
                        )
                    };
                    prev = Some(group);
                }
                if folded {
                    continue;
                }
                let trash = self.category == LIBRARY_TRASH;
                let sample = self
                    .presentation
                    .snippets
                    .get(&n.id)
                    .filter(|_| !trash)
                    .cloned();
                let name = if n.title.is_empty() {
                    filename(&n.path)
                } else {
                    n.title.clone()
                };
                let active = !self.in_settings() && !trash && self.tab().path() == Some(&n.path);
                let tooltip = if trash {
                    format!("{} · {}", tr("恢复"), name)
                } else {
                    n.path.display().to_string()
                };
                let icon = if trash {
                    "rotate-ccw"
                } else if n.pinned {
                    "star"
                } else {
                    "file-text"
                };
                let item = button(
                    c,
                    "",
                    if trash {
                        C::Restore(n.id.clone())
                    } else {
                        C::OpenPath(n.path.clone())
                    },
                )
                .min_w_0()
                .debug_selector(|| "library-note".into())
                .aria_label(name.clone())
                .aria_selected(active)
                .h(px(if sample.is_some() { 54. } else { 36. }))
                .flex_1()
                .justify_start()
                .gap(px(10.))
                .pl(px(12.))
                .pr(px(4.))
                .child(ico(icon, 16.).text_color(if n.pinned || active {
                    p.accent
                } else {
                    p.muted
                }))
                .child(
                    col()
                        .flex_1()
                        .gap(px(1.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(active, |b| {
                                    b.text_color(p.ink).font_weight(FontWeight::MEDIUM)
                                })
                                .child(name),
                        )
                        .when_some(sample, |b, s| {
                            b.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .truncate()
                                    .child(s),
                            )
                        }),
                )
                .tooltip(move |w, c| Tooltip::new(tooltip.clone()).build(w, c));
                let note_menu = |id: String, path: std::path::PathBuf, pinned: bool| {
                    vec![
                        (
                            "star",
                            if pinned {
                                "取消星标"
                            } else {
                                "添加星标"
                            },
                            C::Star(id.clone()),
                        ),
                        ("pencil", "重命名或移动", C::NameNote(id.clone())),
                        ("save", "另存为…", C::SaveNoteAs(id.clone())),
                        ("copy", "复制路径", C::CopyNotePath(path.clone())),
                        ("folder-open", "打开所在目录", C::RevealPath(path)),
                        ("trash", "移入回收站", C::Trash(id)),
                    ]
                };
                let trigger_id: SharedString = format!("note-options-{}", n.id).into();
                list = list.child(
                    row()
                        .pl_0()
                        .pr(px(3.))
                        .gap_0()
                        .rounded(px(7.))
                        .flex_shrink_0()
                        .border_1()
                        .border_color(transparent_black())
                        .when(active, |b| b.bg(p.tab).border_color(p.line))
                        .when(!trash, |b| {
                            let (id, path, pinned) = (n.id.clone(), n.path.clone(), n.pinned);
                            let trigger = trigger_id.clone();
                            b.on_mouse_down(
                                MouseButton::Right,
                                c.listener(move |d, e: &MouseDownEvent, w, c| {
                                    w.prevent_default();
                                    c.stop_propagation();
                                    let items = note_menu(id.clone(), path.clone(), pinned);
                                    d.open_note_menu(
                                        trigger.clone(),
                                        Bounds::new(e.position, size(px(0.), px(0.))),
                                        false,
                                        items,
                                        w,
                                        c,
                                    );
                                }),
                            )
                        })
                        .child(item)
                        .when(!trash, |b| {
                            let (id, path, pinned) = (n.id.clone(), n.path.clone(), n.pinned);
                            b.child(self.command_flyout(c, Flyout::Note(trigger_id), move |_| {
                                note_menu(id.clone(), path.clone(), pinned)
                            }))
                        }),
                );
            }
            if empty {
                list = list.child(caption(c, "暂无记录").px_3().py_3());
            }
        }
        side.child(navigation)
            .child(
                div()
                    .mt(px(8.))
                    .mx(px(14.))
                    .h(px(1.))
                    .bg(p.line)
                    .flex_shrink_0(),
            )
            .child(list.overflow_y_scrollbar().id("notes-scroller"))
            .child(
                row()
                    .flex_shrink_0()
                    .h(px(44.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .child(
                        command(
                            c,
                            "sliders-horizontal",
                            "设置",
                            self.tip_with_shortcut("设置", "app.settings"),
                            C::ShowSettings,
                        )
                        .debug_selector(|| "library-settings".into())
                        .flex_1()
                        .min_w_0()
                        .h(px(32.))
                        .rounded(px(8.))
                        .justify_start()
                        .pl(px(8.))
                        .gap(px(8.)),
                    ),
            )
    }
}
