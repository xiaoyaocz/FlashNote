use super::*;

fn surface(c: &App) -> Div {
    let p = colors(c);
    col()
        .flex_shrink_0()
        .gap(px(10.))
        .p(px(12.))
        .border_1()
        .border_color(p.line)
        .rounded(px(8.))
        .bg(p.main)
}

fn separator(c: &App) -> Div {
    div().h(px(1.)).flex_shrink_0().bg(colors(c).line)
}

fn list_item(c: &Cx, cmd: C, selected: bool, name: &str) -> Stateful<Div> {
    let p = colors(c);
    button(c, "", cmd)
        .relative()
        .aria_label(SharedString::from(name.to_string()))
        .justify_start()
        .min_w_0()
        .h(px(36.))
        .px(px(12.))
        .gap(px(10.))
        .text_size(px(14.))
        .when(selected, |b| {
            b.bg(p.wash).child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(10.))
                    .w(px(3.))
                    .h(px(16.))
                    .rounded_full()
                    .bg(p.fill),
            )
        })
}

pub(super) fn accelerator(key: &str) -> String {
    if key.is_empty() {
        return String::new();
    }
    crate::shortcuts::Shortcut::parse(key)
        .map(crate::shortcuts::Shortcut::to_display)
        .unwrap_or_else(|_| key.to_owned())
}

fn item_name(name: impl Into<SharedString>) -> Div {
    div().min_w_0().flex_1().truncate().child(name.into())
}

impl Desk {
    fn ai_view(&self, c: &Cx) -> Div {
        self.chat_pane(c)
    }

    fn sync_view(&self, c: &Cx) -> Div {
        let n = &self.network;
        let p = colors(c);
        let mut header = surface(c).child(
            row()
                .gap(px(10.))
                .child(ico("cloud", 22.).text_color(p.accent))
                .child(
                    col()
                        .flex_1()
                        .gap(px(3.))
                        .child(
                            label(
                                c,
                                crate::i18n::message(&format!(
                                    "{} · {} 项待处理",
                                    crate::i18n::message(&n.status),
                                    n.report.pending,
                                )),
                            )
                            .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(caption(c, self.cfg.dav.server.clone()).truncate())
                        .when(n.busy, |b| {
                            b.when_some(n.progress.as_ref(), |b, progress| {
                                b.child(caption(c, progress.clone()).truncate())
                            })
                        }),
                ),
        );
        if n.busy {
            header = header.child(secondary(c, "取消同步", C::CancelSync));
        } else if n.preview.is_some() {
            header = header.child(solid(c, "确认并启用双向同步", C::Connect));
        } else {
            header = header.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(secondary(c, "立即同步", C::Sync))
                    .child(secondary(c, "管理连接", C::Settings(1))),
            );
        }
        let mut body = scroll("sync-report").child(header);
        if n.report.has_legacy_v1 {
            body = body.child(
                surface(c).child(
                    row()
                        .gap(px(8.))
                        .items_start()
                        .child(ico("info", 16.).mt(px(1.)).text_color(p.accent))
                        .child(
                            caption(
                                c,
                                "检测到远端存在旧版同步目录（.flashnote-v1），已保留未修改，不会影响当前同步。",
                            )
                            .flex_1()
                            .line_height(px(18.)),
                        ),
                ),
            );
        }
        for (i, item) in n.report.items.iter().enumerate() {
            use flash_sync::Kind::*;
            let (name, icon) = match item.kind {
                Upload => ("上传", "arrow-up"),
                Download => ("下载", "arrow-down"),
                DeleteLocal => ("本机回收", "trash"),
                DeleteRemote => ("远端回收", "trash"),
                Conflict => ("冲突", "circle-alert"),
                Ignored => ("已跳过", "circle-dashed"),
                Error => ("错误", "circle-alert"),
            };
            let mut entry = surface(c)
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(ico(icon, 16.).text_color(
                            if matches!(item.kind, Conflict | Error) {
                                p.warn
                            } else {
                                p.accent
                            },
                        ))
                        .child(label(c, name).font_weight(FontWeight::SEMIBOLD)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .child(item.path.display().to_string()),
                )
                .child(caption(c, crate::i18n::message(&item.detail)));
            if item.kind == Conflict && n.preview.is_none() {
                use flash_sync::Resolution::*;
                entry = entry.child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(secondary(c, "查看差异", C::Conflict(i)))
                        .child(secondary(c, "用本机", C::Resolve(item.id.clone(), Local)))
                        .child(secondary(c, "用远端", C::Resolve(item.id.clone(), Remote)))
                        .child(secondary(c, "保留两份", C::Resolve(item.id.clone(), Both))),
                );
            }
            body = body.child(entry);
        }
        if n.report.deletes_pending > 0 && self.cfg.sync {
            body = body.child(secondary(c, "确认批量删除…", C::CheckDeletes));
        }
        col()
            .size_full()
            .bg(p.surface)
            .child(head(c, "WebDAV 同步"))
            .child(body.overflow_y_scrollbar().id("sync-scroll"))
            .when_some(self.pane.clone(), |b, ed| {
                b.child(
                    div()
                        .h(px(210.))
                        .border_t_1()
                        .border_color(p.line)
                        .child(Editor::new(&ed).h(relative(1.)).readonly(true)),
                )
            })
    }

    pub(super) fn searchbar(&self, c: &Cx, compact: bool) -> Div {
        let s = self.search;
        let p = colors(c);
        let flag = |icon, tip: &'static str, selected, index| {
            choice(c, "", selected, C::SearchFlag(index))
                .w(px(32.))
                .px_0()
                .aria_label(tr(tip))
                .child(ico(icon, 17.))
                .tooltip(move |w, c| Tooltip::new(tr(tip)).build(w, c))
        };
        let options = || {
            row()
                .gap(px(2.))
                .flex_shrink_0()
                .child(flag("case-sensitive", "区分大小写", s.case, 0))
                .child(flag("whole-word", "全词", s.word, 1))
                .child(flag("regex", "正则表达式", s.regex, 2))
                .child(
                    choice(c, "PCRE2", s.pcre, C::SearchFlag(3))
                        .text_size(px(12.))
                        .px(px(8.)),
                )
        };
        let regular = self.tab().big.is_none();
        let hex = self.tab().hex();
        col()
            .gap(px(7.))
            .px(px(14.))
            .py(px(10.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(p.line)
            .bg(p.surface)
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.field_icon("find", "search")),
                    )
                    .when(!compact && !hex, |b| b.child(options()).child(rule(c)))
                    .child(action(c, "arrow-up", "上一个匹配", C::Next(true)))
                    .child(action(c, "arrow-down", "下一个匹配", C::Next(false)))
                    .child(action(c, "x", "关闭", C::Dismiss)),
            )
            .when(hex, |b| {
                b.child(caption(
                    c,
                    "输入十六进制字节（如 4D 5A）或用双引号查找 UTF-8 文本",
                ))
            })
            .when(compact && !hex, |b| {
                b.child(
                    row()
                        .flex_wrap()
                        .child(options())
                        .child(gap())
                        .when(regular, |b| {
                            b.child(choice(c, "选区", s.selection, C::SearchFlag(4)))
                        }),
                )
            })
            .when(regular, |b| {
                b.child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(
                            div()
                                .min_w(px(120.))
                                .when(compact, |v| v.w_full().flex_shrink_0())
                                .when(!compact, |v| v.flex_1())
                                .child(self.field_icon("replace", "replace")),
                        )
                        .when(!compact, |b| {
                            b.child(choice(c, "选区", s.selection, C::SearchFlag(4)))
                        })
                        .child(secondary(c, "替换", C::Replace(false)))
                        .child(secondary(c, "全部替换", C::Replace(true)))
                        .child(button(c, "跨文件", C::Batch(false)))
                        .child(button(c, "只看匹配行", C::Filter)),
                )
            })
            .when(!regular && !hex, |b| {
                b.child(
                    row()
                        .flex_wrap()
                        .child(secondary(c, "只看匹配行", C::Filter))
                        .child(secondary(c, "导出命中行", C::ExportHits)),
                )
            })
    }

    pub(crate) fn tab_actions(
        &self,
    ) -> [(&'static str, &'static str, &'static str, &'static str, C); 7] {
        [
            (
                "pin",
                "固定或取消固定",
                "固定 / 取消固定标签",
                "tab.pin",
                C::Pin(self.active),
            ),
            ("pencil", "重命名或移动", "重命名或移动笔记", "file.rename", C::Name),
            ("save", "另存为…", "另存为…", "file.save_as", C::SaveAs),
            ("copy", "复制路径", "复制文件路径", "file.copy_path", C::CopyPath),
            (
                "folder-open",
                "打开所在目录",
                "在文件夹中显示",
                "file.reveal",
                C::Reveal,
            ),
            (
                "columns-2",
                "关闭其他标签",
                "关闭其他标签",
                "tab.close_others",
                C::CloseOthers,
            ),
            ("x", "关闭", "关闭标签页", "tab.close", C::Close(self.active)),
        ]
    }

    fn input_dialog(&self, c: &Cx) -> Div {
        let p = colors(c);
        let jump = self.panel == P::Go;
        let (title, field, accept, cmd) = if jump {
            ("跳转", "jump", "跳转", C::Jump)
        } else {
            let title = if matches!(self.pop, Some(C::Rename | C::RenameNote(_))) {
                "重命名或移动笔记"
            } else {
                "排序起始列"
            };
            (
                title,
                "value",
                "确认",
                self.pop.clone().unwrap_or(C::Dismiss),
            )
        };
        col()
            .size_full()
            .bg(p.main)
            .child(
                col()
                    .id("dialog-content")
                    .overflow_y_scroll()
                    .flex_1()
                    .p(px(22.))
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr(title)),
                    )
                    .child(self.field_view(field))
                    .when(jump, |b| {
                        b.child(caption(
                            c,
                            if self.tab().hex() {
                                "输入字节偏移量，例如 0x20、32 或 50%"
                            } else {
                                "输入 12:8、50% 或 @1024"
                            },
                        ))
                    }),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(p.line)
                    .bg(p.rail)
                    .px(px(22.))
                    .py(px(18.))
                    .gap(px(8.))
                    .child(
                        solid(c, accept, cmd)
                            .id("dialog-confirm")
                            .track_focus(&self.dialog_buttons[0])
                            .role(Role::DefaultButton)
                            .flex_1(),
                    )
                    .child(
                        secondary(c, "取消", C::Dismiss)
                            .id("dialog-cancel")
                            .track_focus(&self.dialog_buttons[1])
                            .flex_1(),
                    ),
            )
    }

    fn format_panel(&self, c: &Cx) -> Div {
        let t = self.tab();
        let mut endings = vec![Eol::CrLf, Eol::Lf, Eol::Cr];
        if t.format.eol == Eol::Mixed
            || t.doc
                .as_ref()
                .is_some_and(|d| d.stamp.format.eol == Eol::Mixed)
        {
            endings.push(Eol::Mixed);
        }
        let ending_index = endings.iter().position(|&e| e == t.format.eol).unwrap_or(0);
        let current = Encoding::ALL
            .iter()
            .position(|&e| e == t.format.encoding)
            .unwrap_or(0);
        let format_choice = |title: &'static str, id, selected, entries| {
            col()
                .gap(px(6.))
                .flex_shrink_0()
                .child(label(c, title))
                .child(self.combo(c, id, selected, entries))
        };
        let encoding_entries = |open| {
            Encoding::ALL
                .into_iter()
                .map(|e| (e.to_string().into(), C::Encoding(e, open)))
                .collect()
        };
        // A batch or directory target is chosen after selecting an action.
        // The current tab's encoding must not be shown as that target's value.
        let placeholder = || (tr("选择编码").into(), C::CloseCombo);
        let folder_entries = std::iter::once(placeholder())
            .chain(std::iter::once((tr("自动").into(), C::DirEncoding(None))))
            .chain(
                Encoding::ALL
                    .into_iter()
                    .map(|e| (e.to_string().into(), C::DirEncoding(Some(e)))),
            )
            .collect();
        let batch_entries = std::iter::once(placeholder())
            .chain(
                Encoding::ALL
                    .into_iter()
                    .map(|e| (e.to_string().into(), C::ConvertBatch(e))),
            )
            .collect();
        if t.hex() {
            let mut entries = vec![(tr("选择编码").into(), C::CloseCombo)];
            entries.extend(
                Encoding::ALL
                    .into_iter()
                    .map(|e| (e.to_string().into(), C::Encoding(e, true))),
            );
            return col()
                .size_full()
                .bg(colors(c).surface)
                .child(head(c, "HEX · 只读"))
                .child(
                    scroll("encoding-options")
                        .gap(px(14.))
                        .child(
                            surface(c)
                                .gap(px(12.))
                                .child(secondary(c, "自动识别文件内容", C::Reload))
                                .child(format_choice(
                                    "按编码重新打开",
                                    "reopen-encoding",
                                    0,
                                    entries,
                                )),
                        )
                        .overflow_y_scrollbar()
                        .id("format-scroll"),
                );
        }
        let body = scroll("encoding-options")
            .gap(px(14.))
            .child(
                surface(c)
                    .child(format_choice(
                        "行尾",
                        "line-endings",
                        ending_index,
                        endings
                            .into_iter()
                            .map(|e| (tr(&e.to_string()).into(), C::Eol(e)))
                            .collect(),
                    ))
                    .child(separator(c))
                    .child(self.toggle_view(c, "字节顺序标记（BOM）", t.format.bom, C::Bom)),
            )
            .child(
                surface(c)
                    .gap(px(14.))
                    .child(format_choice(
                        "按编码重新打开",
                        "reopen-encoding",
                        current,
                        encoding_entries(true),
                    ))
                    .child(format_choice(
                        "转码保存",
                        "save-encoding",
                        current,
                        encoding_entries(false),
                    )),
            )
            .child(
                surface(c)
                    .gap(px(14.))
                    .child(format_choice(
                        "目录默认编码",
                        "folder-encoding",
                        0,
                        folder_entries,
                    ))
                    .child(format_choice(
                        "批量转码预览",
                        "batch-encoding",
                        0,
                        batch_entries,
                    )),
            );
        col()
            .size_full()
            .bg(colors(c).surface)
            .child(head(c, "编码与换行"))
            .child(body.overflow_y_scrollbar().id("format-scroll"))
    }

    pub(super) fn panel_view(&self, c: &Cx) -> Div {
        let p = colors(c);
        let t = self.tab();
        let mut body = scroll(match self.panel {
            P::Language => "language-list",
            P::Results => "result-list",
            P::Help => "help",
            P::History => "history",
            P::Compare => "comparison",
            P::Outline => "outline",
            P::Batch => "batch-preview",
            _ => "tools",
        })
        .gap(px(8.));
        let mut outer = col().size_full().bg(p.surface);
        let title = match self.panel {
            P::Help => {
                let intro = row()
                    .gap(px(10.))
                    .mb(px(6.))
                    .flex_shrink_0()
                    .child(img(APP_ICON.clone()).size(px(22.)).flex_shrink_0())
                    .child(
                        label(c, concat!("FlashNote  ", env!("CARGO_PKG_VERSION")))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.)),
                    );
                let tips = [
                    "新建笔记会自动保存。外部文件默认只保留草稿，按 Ctrl+S 写回。",
                    "选中算式即可求值，点击状态栏结果复制。支持括号、幂运算、数学函数与十六进制。",
                    "按住 Alt 点击添加光标，Alt+Shift 拖动进行矩形选择。",
                ];
                let mut guide = surface(c).gap(px(12.));
                for (i, tip) in tips.into_iter().enumerate() {
                    guide = guide
                        .when(i > 0, |v| v.child(separator(c)))
                        .child(label(c, tip));
                }
                body = body.child(intro).child(guide);
                for (icon, name, cmd) in [
                    ("menu", "全部命令", C::Panel(P::Commands)),
                    ("keyboard", "键盘快捷键", C::Settings(4)),
                    ("folder", "打开默认笔记目录", C::CurrentFolder),
                ] {
                    let title = tr(name);
                    body = body.child(
                        list_item(c, cmd, false, &title)
                            .child(ico(icon, 16.))
                            .child(item_name(title))
                            .child(ico("chevron-right", 12.).text_color(p.muted)),
                    );
                }
                "帮助"
            }
            P::Go | P::Prompt => return self.input_dialog(c),
            P::Sync => return self.sync_view(c),
            P::AI => return self.ai_view(c),
            P::Format => return self.format_panel(c),
            P::Language => {
                let hint = if crate::syntax::supports_folding(&t.s.lang) {
                    "支持结构折叠"
                } else {
                    "纯文本 · 语法解析已关闭"
                };
                let current = crate::syntax::display_name(&t.s.lang);
                outer = outer.child(head(c, "文档语言")).child(
                    row()
                        .flex_shrink_0()
                        .gap(px(10.))
                        .px(px(18.))
                        .py(px(12.))
                        .child(ico("file-code", 18.).text_color(p.accent))
                        .child(label(c, current).font_weight(FontWeight::SEMIBOLD))
                        .child(gap())
                        .child(caption(c, hint)),
                );
                body = body
                    .role(Role::ListBox)
                    .aria_label(tr("文档语言"))
                    .p(px(8.))
                    .gap(px(2.));
                for &lang in text::LANGUAGES {
                    let title = tr(crate::syntax::display_name(lang));
                    let selected = t.s.lang == lang;
                    body = body.child(
                        list_item(c, C::Language(lang.to_owned()), selected, &title)
                            .role(Role::ListBoxOption)
                            .aria_selected(selected)
                            .child(item_name(title))
                            .when(selected, |b| {
                                b.child(ico("check", 15.).text_color(p.accent))
                            }),
                    );
                }
                return outer.child(body.overflow_y_scrollbar().id("tabs-scroll"));
            }

            P::Results => {
                // Keep exactly two children before the hits; keyboard navigation
                // calls ScrollHandle::scroll_to_item(chosen + 2).
                body = body.p(px(8.)).gap(px(2.)).child(
                    row()
                        .gap(px(6.))
                        .flex_shrink_0()
                        .flex_wrap()
                        .px(px(4.))
                        .py(px(6.))
                        .child(secondary(c, "返回查找", C::Panel(P::Find)))
                        .child(button(c, "停止", C::CancelSearch))
                        .child(button(c, "导出", C::ExportHits)),
                );
                body = body.child(
                    row()
                        .justify_center()
                        .flex_shrink_0()
                        .mb(px(4.))
                        .child(action(c, "chevrons-left", "开头", C::HitPage(-2)))
                        .child(action(c, "chevron-left", "上一页", C::HitPage(-1)))
                        .child(
                            caption(c, format!("{} / {}", self.hits_page(c), self.hits_pages(c)))
                                .px(px(6.)),
                        )
                        .child(action(c, "chevron-right", "下一页", C::HitPage(1)))
                        .child(action(c, "chevrons-right", "末尾", C::HitPage(2))),
                );
                for (i, hit) in self.results.iter().enumerate().take(100) {
                    body = body.child(
                        list_item(c, C::Hit(i), i == self.presentation.chosen, &hit.excerpt)
                            .child(caption(c, hit.line.to_string()).text_color(p.accent))
                            .child(item_name(hit.excerpt.clone())),
                    );
                }
                body = body.track_scroll(&self.presentation.commands);
                "匹配行"
            }
            P::Batch => {
                body = body.child(solid(c, "确认批量替换…", C::Batch(true)));
                for item in &self.batch {
                    let title = filename(&item.path);
                    let path = item.path.display().to_string();
                    body = body.child(
                        surface(c)
                            .gap(px(4.))
                            .p(px(8.))
                            .child(
                                list_item(c, C::OpenPath(item.path.clone()), false, &title)
                                    .child(ico("file-text", 16.))
                                    .child(item_name(title))
                                    .tooltip(move |w, c| Tooltip::new(path.clone()).build(w, c)),
                            )
                            .child(
                                div()
                                    .px(px(10.))
                                    .pb(px(4.))
                                    .text_size(px(13.))
                                    .text_color(p.muted)
                                    .child(item.snippet.clone()),
                            ),
                    );
                }
                "跨文件预览"
            }
            P::Outline => {
                body = body
                    .gap(px(2.))
                    .child(secondary(c, "添加或移除此处书签", C::Bookmark));
                body = body.child(
                    row()
                        .flex_wrap()
                        .flex_shrink_0()
                        .gap(px(2.))
                        .my(px(8.))
                        .children(
                            [
                                (0xf7a800, "标记选区 · 橙色"),
                                (0x10ac8e, "标记选区 · 绿色"),
                                (0xa366cd, "标记选区 · 紫色"),
                                (0x1b95f9, "标记选区 · 蓝色"),
                                (0xf35678, "标记选区 · 粉色"),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (v, name))| {
                                button(c, "", C::MarkGroup((i + 1) as u8))
                                    .size(px(30.))
                                    .px_0()
                                    .aria_label(tr(name))
                                    .child(
                                        div()
                                            .size(px(16.))
                                            .rounded_full()
                                            .bg(color(v))
                                            .border_1()
                                            .border_color(p.ink.opacity(0.15)),
                                    )
                                    .tooltip(move |w, c| Tooltip::new(tr(name)).build(w, c))
                            }),
                        )
                        .child(gap())
                        .child(button(c, "清除全部标记", C::MarkGroup(0))),
                );
                let marks = if t.hex() {
                    &t.s.hex_bookmarks
                } else {
                    &t.s.bookmarks
                };
                for &n in marks {
                    let title = crate::i18n::message(&if t.hex() {
                        format!("0x{n:08X}")
                    } else if t.big.is_some() {
                        format!("字节 @{n}")
                    } else {
                        format!("第 {} 行", n + 1)
                    });
                    body = body.child(
                        list_item(c, C::GotoMark(n), false, &title)
                            .child(ico("bookmark", 16.).text_color(p.accent))
                            .child(item_name(title)),
                    );
                }
                if !t.hex() && t.s.lang == "markdown" {
                    for (i, s) in t
                        .text(c)
                        .lines()
                        .enumerate()
                        .filter(|(_, s)| s.starts_with('#'))
                        .take(300)
                    {
                        let level = s.bytes().take_while(|&b| b == b'#').take(6).count();
                        body = body.child(
                            list_item(c, C::GoLine(i as u32), false, s)
                                .pl(px(10. + (level - 1) as f32 * 12.))
                                .child(caption(c, format!("H{level}")))
                                .child(item_name(s[level..].trim_start().to_string())),
                        );
                    }
                } else if !t.hex() && t.s.lang == "svg" {
                    for item in crate::svg::outline(&t.text(c), 300) {
                        let indent = (item.depth.min(6) as f32) * 12.;
                        let label_text = item.label.clone();
                        body = body.child(
                            list_item(c, C::GoLine(item.line), false, &label_text)
                                .pl(px(10. + indent))
                                .child(caption(c, format!("{}", item.line + 1)))
                                .child(item_name(label_text)),
                        );
                    }
                }
                "大纲与书签"
            }
            P::History => {
                if self.history.is_empty() {
                    body = body.child(
                        col()
                            .items_center()
                            .my(px(24.))
                            .gap(px(12.))
                            .child(ico("rotate-ccw-clock", 26.).text_color(p.muted))
                            .child(caption(c, "当前文件暂无历史快照")),
                    );
                }
                for h in &self.history {
                    let dt = chrono::DateTime::from_timestamp_millis(h.modified)
                        .unwrap_or_default()
                        .with_timezone(&chrono::Local);
                    let title = dt.format("%m-%d %H:%M:%S").to_string();
                    body = body.child(
                        row()
                            .flex_shrink_0()
                            .gap(px(8.))
                            .child(
                                list_item(c, C::Version(h.id), false, &title)
                                    .h(px(50.))
                                    .flex_1()
                                    .child(ico("clock-3", 16.).text_color(p.muted))
                                    .child(
                                        col()
                                            .flex_1()
                                            .child(div().truncate().child(title))
                                            .child(caption(c, h.reason.clone()).truncate()),
                                    ),
                            )
                            .child(secondary(c, "恢复", C::UseVersion(h.id))),
                    );
                }
                body = body.child(secondary(c, "清理历史", C::ClearHistory));
                "版本历史"
            }
            P::Compare => {
                body = body.child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .flex_shrink_0()
                        .child(secondary(c, "重新载入", C::AcceptDisk))
                        .child(secondary(c, "另存副本", C::SaveAs))
                        .child(secondary(c, "保留当前", C::KeepMine)),
                );
                "比较差异"
            }
            _ => return outer,
        };
        outer = outer.child(head(c, title));
        outer = if self.panel == P::Results {
            outer.child(body.vertical_scrollbar(&self.presentation.commands))
        } else {
            outer.child(
                body.overflow_y_scrollbar()
                    .id(SharedString::from(format!("panel-scroll-{:?}", self.panel))),
            )
        };
        if matches!(self.panel, P::History | P::Compare)
            && let Some(ed) = &self.pane
        {
            outer = outer.child(
                div()
                    .h(relative(0.56))
                    .border_t_1()
                    .border_color(p.line)
                    .child(Editor::new(ed).h(relative(1.)).readonly(true)),
            );
        }
        outer
    }
}
