use super::*;
use crate::app::Settings;
use std::path::PathBuf;

// Page IDs are also used by direct links from the command palette, AI and WebDAV.
const PAGES: [(u8, &str, &str, &str); 9] = [
    (0, "语言与外观", "globe", "settings-content"),
    (5, "编辑区", "file-code", "settings-editor"),
    (6, "笔记与保存", "folder-open", "settings-notes"),
    (7, "后台运行", "power", "settings-background"),
    (4, "键盘快捷键", "keyboard", "settings-keys"),
    (1, "WebDAV", "cloud", "settings-dav"),
    (2, "AI 助手", "sparkles", "settings-ai"),
    (3, "系统集成", "monitor", "settings-system"),
    (8, "关于", "info", "settings-about"),
];

const FIELD_WIDTH: f32 = 152.;

fn navigation(c: &Cx, page: u8, compact: bool, horizontal: bool) -> Stateful<Div> {
    let p = colors(c);
    col()
        .id("settings-navigation")
        .debug_selector(|| "settings-navigation".into())
        .role(Role::TabList)
        .aria_label(tr("设置"))
        .flex_shrink_0()
        .when(horizontal, |b| b.flex_row().w_full().h(px(36.)).gap(px(2.)))
        .when(!horizontal, |b| {
            b.h_full()
                .w(px(if compact { 48. } else { 192. }))
                .pr(px(if compact { 5. } else { 10. }))
                .border_r_1()
                .border_color(p.line)
                .overflow_y_scroll()
                .gap(px(2.))
        })
        .children(PAGES.into_iter().map(|(i, text, symbol, id)| {
            let active = i == page;
            button(c, "", C::Settings(i))
                .id(("settings-page", i as usize))
                .debug_selector(move || format!("nav-{id}"))
                .role(Role::Tab)
                .aria_label(tr(text))
                .aria_selected(active)
                .relative()
                .when(horizontal, |b| b.flex_1().w_0().h_full())
                .when(!horizontal, |b| b.w_full().h(px(32.)))
                .px(px(if compact { 0. } else { 12. }))
                .gap(px(8.))
                .rounded(px(8.))
                .text_size(px(14.))
                .text_color(if active { p.ink } else { p.muted })
                .child(ico(symbol, 16.))
                .when(!compact, |b| {
                    b.justify_start()
                        .child(div().min_w_0().truncate().child(tr(text)))
                })
                .tooltip(move |w, c| Tooltip::new(tr(text)).build(w, c))
                .when(active, |b| {
                    b.bg(p.selected).when(p.contrast, |b| b.border_color(p.ink))
                })
        }))
}

fn section(c: &Cx, title: &'static str) -> Div {
    col().gap(px(8.)).flex_shrink_0().child(
        label(c, title)
            .text_size(px(14.))
            .text_color(colors(c).muted)
            .font_weight(FontWeight::SEMIBOLD),
    )
}

fn card(c: &Cx) -> Div {
    let p = colors(c);
    col()
        .flex_shrink_0()
        .bg(p.card)
        .border_1()
        .border_color(p.line)
        .rounded(px(8.))
}

fn content(c: &Cx) -> Div {
    card(c).p(px(14.)).gap(px(11.))
}

fn separator(c: &Cx) -> Div {
    div().h(px(1.)).flex_shrink_0().bg(colors(c).line)
}

fn card_row(c: &Cx, icon: &'static str, name: &'static str) -> Div {
    let description = match name {
        "背景质感" => Some("侧栏和顶栏"),
        "Windows 强调色" => Some("随 Windows 个性化设置自动更新。"),
        "正文字体" => Some("用于纯文本和 Markdown 笔记。"),
        "代码字体" => Some("用于源代码和其他语言的语法高亮。"),
        _ => None,
    };
    row()
        .flex_wrap()
        .flex_shrink_0()
        .min_h(px(52.))
        .px(px(14.))
        .py(px(8.))
        .gap(px(10.))
        .child(
            row()
                .flex_1()
                .min_w(px(140.))
                .gap(px(10.))
                .child(ico(icon, 16.).text_color(colors(c).ink))
                .child(
                    col()
                        .flex_1()
                        .gap(px(3.))
                        .child(label(c, name).text_size(px(14.)))
                        .when_some(description, |b, text| {
                            b.child(caption(c, text).line_height(px(17.)))
                        }),
                ),
        )
}

fn note(c: &Cx, icon: &'static str, text: &'static str) -> Div {
    row()
        .items_start()
        .gap(px(9.))
        .flex_shrink_0()
        .child(ico(icon, 16.).mt(px(1.)).text_color(colors(c).accent))
        .child(
            caption(c, text)
                .debug_selector(|| format!("note-{icon}"))
                .w_0()
                .flex_1()
                .line_height(px(18.)),
        )
}

impl Desk {
    pub(super) fn settings(&self, c: &Cx, width: f32) -> Div {
        let page = self.setting_page;
        let p = colors(c);
        let compact = width < 770.;
        let horizontal = width < 440.;
        let margin = if horizontal {
            8.
        } else if compact {
            10.
        } else {
            ((width - 1140.) * 0.5).clamp(28., 420.)
        };
        let gutter = if horizontal {
            6.
        } else if compact {
            10.
        } else {
            26.
        };
        let content_width = width
            - margin * 2.
            - if horizontal {
                0.
            } else {
                gutter + if compact { 48. } else { 192. }
            };
        let page_id = PAGES.iter().find(|v| v.0 == page).unwrap_or(&PAGES[0]).3;
        let content = match page {
            1 => self.dav_settings(c),
            2 => self.ai_settings(c),
            3 => self.system_settings(c),
            4 => self.shortcut_list(c),
            5 => self.editor_settings(c),
            6 => self.note_settings(c),
            7 => self.background_settings(c),
            8 => self.about_settings(c),
            _ => self.appearance(c, content_width),
        };
        let header = row()
            .flex_shrink_0()
            .gap(px(8.))
            .when(horizontal, |b| b.flex_wrap().justify_end())
            .when(!horizontal, |b| {
                b.px(px(if compact { 14. } else { 28. }))
                    .h(px(if compact { 54. } else { 64. }))
                    .child(
                        label(c, "设置")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(21.)),
                    )
                    .child(gap())
            });
        let header = match page {
            1 => header.child(secondary(c, "测试连接", C::Test)).child(solid(
                c,
                "预览同步",
                C::PreviewSync,
            )),
            2 => {
                if self.using_piccc() {
                    if self.piccc_available() && !self.piccc_connected() && self.piccc.signing_in {
                        header.child(secondary(c, "取消登录", C::PicccCancelLogin))
                    } else if self.piccc_connected() {
                        header.child(secondary(c, "刷新余额", C::PicccRefresh))
                    } else {
                        header
                    }
                } else {
                    header.child(solid(c, "保存并启用 AI", C::SaveAI))
                }
            }
            3 => header.child(secondary(c, "刷新状态", C::RefreshIntegration)),
            4 | 7 | 8 => header,
            _ => header.child(solid(c, "保存设置", C::Apply).min_w(px(102.))),
        };
        let details = col().flex_1().when(!horizontal, |b| b.h_full()).child(
            col()
                .flex_1()
                .overflow_y_scrollbar()
                .id(page_id)
                .pr(px(4.))
                .pb(px(20.))
                .child(content),
        );
        let surface = col()
            .id("settings-page")
            .debug_selector(|| "settings-page".into())
            .track_focus(&self.settings_focus)
            .on_mouse_down(
                MouseButton::Left,
                c.listener(|d, _, w, c| {
                    d.cancel_shortcut_capture(w, c);
                }),
            )
            .size_full();
        let body = row()
            .flex_1()
            .min_h_0()
            .gap(px(gutter))
            .px(px(margin))
            .pb(px(12.))
            .child(navigation(c, page, compact, horizontal));
        // Keep the category buttons stationary as page actions wrap.
        col().flex_1().h_full().bg(p.paper).child(if horizontal {
            surface.child(
                body.flex_col()
                    .items_stretch()
                    .pt(px(6.))
                    .when(!matches!(page, 4 | 8), |b| b.child(header))
                    .child(details),
            )
        } else {
            surface
                .child(header)
                .child(body.items_start().child(details))
        })
    }

    fn about_settings(&self, c: &Cx) -> Div {
        let p = colors(c);
        let version = format!("v{}", env!("CARGO_PKG_VERSION"));
        let env_info = match flash_windows::windows_build_number() {
            Some(build) => format!("Windows (Build {build}) · {}", std::env::consts::ARCH),
            None => format!("Windows · {}", std::env::consts::ARCH),
        };
        let run_mode = if flash_windows::is_packaged() {
            tr("MSIX 安装版")
        } else if Settings::portable_folder(self.store.data_dir()).is_some() {
            tr("便携模式")
        } else {
            tr("独立运行")
        };
        let notes_dir = crate::platform::normalize_path(self.store.root());
        let data_dir = crate::platform::normalize_path(self.store.data_dir());
        let info_row = |k: &'static str, v: String| {
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .child(label(c, k).w(px(110.)).flex_shrink_0())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .text_color(p.muted)
                        .child(v),
                )
        };
        let dir_row = |k: &'static str, path: PathBuf| {
            let display = path.display().to_string();
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.))
                .items_center()
                .child(label(c, k).w(px(110.)).flex_shrink_0())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .text_color(p.muted)
                        .whitespace_normal()
                        .child(display),
                )
                .child(secondary(c, "打开目录", C::RevealPath(path)))
        };
        col()
            .w_full()
            .gap(px(14.))
            .child(
                content(c).child(
                    row()
                        .gap(px(14.))
                        .items_center()
                        .child(
                            img(super::APP_ICON.clone())
                                .size(px(44.))
                                .rounded(px(9.))
                                .flex_shrink_0(),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(3.))
                                .child(
                                    row()
                                        .gap(px(8.))
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(18.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.ink)
                                                .child("FlashNote"),
                                        )
                                        .child(
                                            div()
                                                .px(px(8.))
                                                .py(px(2.))
                                                .rounded(px(4.))
                                                .bg(p.accent.opacity(0.12))
                                                .text_size(px(12.))
                                                .text_color(p.accent)
                                                .child(version),
                                        ),
                                )
                                .child(caption(c, "快速记录与文本编辑")),
                        ),
                ),
            )
            .child(
                section(c, "版本信息").child(
                    content(c)
                        .gap(px(8.))
                        .child(info_row("软件版本", env!("CARGO_PKG_VERSION").to_owned()))
                        .child(info_row("系统环境", env_info))
                        .child(info_row("运行模式", run_mode)),
                ),
            )
            .child(
                section(c, "目录位置").child(
                    content(c)
                        .gap(px(10.))
                        .child(dir_row("默认笔记目录", notes_dir))
                        .child(dir_row("应用数据目录", data_dir)),
                ),
            )
            .child(
                section(c, "说明与致谢").child(
                    content(c)
                        .gap(px(8.))
                        .child(
                            caption(
                                c,
                                "本地优先的桌面笔记与文本编辑器，支持 Markdown、LaTeX、Mermaid、CSV 表格与可选 WebDAV 同步。",
                            )
                            .line_height(px(19.)),
                        )
                        .child(
                            caption(
                                c,
                                "基于 Rust 与 GPUI / gpui-component（Apache-2.0）构建，感谢相关开源项目。",
                            )
                            .line_height(px(19.)),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .pt(px(4.))
                                .child(secondary(c, "查看快捷键", C::Settings(4))),
                        )
                        .when(self.piccc_available(), |b| {
                            b.child(separator(c)).child(
                                row()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .items_center()
                                    .child(ico("sparkles", 15.).text_color(p.accent))
                                    .child(
                                        caption(
                                            c,
                                            "推荐 AI 服务：皮可 AI — 接入即享 DeepSeek 8 折优惠",
                                        )
                                        .flex_1()
                                        .min_w(px(140.)),
                                    )
                                    .child(secondary(c, "一键接入", C::PicccOpenSetup))
                                    .child(button(
                                        c,
                                        "访问官网",
                                        C::OpenPicccUrl(crate::remote::piccc::HOME_URL),
                                    )),
                            )
                        }),
                ),
            )
    }

    fn background_settings(&self, c: &Cx) -> Div {
        use crate::platform::HotkeyKind;
        use flash_windows::StartupState;
        let startup_card = match &self.startup {
            None => content(c)
                .gap(px(4.))
                .child(label(c, "开机静默启动").text_size(px(14.)))
                .child(caption(c, "正在检测开机启动状态…")),
            Some(state) => {
                let locked_by_policy = matches!(
                    state,
                    StartupState::DisabledByPolicy | StartupState::EnabledByPolicy
                );
                let toggle_cmd = if locked_by_policy {
                    C::RefreshStartup
                } else {
                    C::SetStartup(!state.is_enabled())
                };
                content(c)
                    .gap(px(6.))
                    .child(self.toggle_view(
                        c,
                        "开机静默启动",
                        state.is_enabled(),
                        toggle_cmd,
                    ))
                    .child(
                        caption(c, "开机登录 Windows 后自动在系统托盘启动，不弹出主窗口。")
                            .line_height(px(18.)),
                    )
                    .when(matches!(state, StartupState::DisabledByUser), |b| {
                        b.child(
                            caption(
                                c,
                                "已在 Windows 启动设置中禁用，请前往系统设置重新开启。",
                            )
                            .debug_selector(|| "startup-disabled-by-user".into())
                            .text_color(colors(c).warn)
                            .line_height(px(18.)),
                        )
                        .child(row().child(secondary(
                            c,
                            "打开 Windows 启动设置",
                            C::OpenStartupSettings,
                        )))
                    })
                    .when(matches!(state, StartupState::DisabledByPolicy), |b| {
                        b.child(
                            caption(c, "受系统策略限制，无法启用开机静默启动。")
                                .debug_selector(|| "startup-disabled-by-policy".into())
                                .text_color(colors(c).warn)
                                .line_height(px(18.)),
                        )
                    })
                    .when(matches!(state, StartupState::EnabledByPolicy), |b| {
                        b.child(
                            caption(c, "已由系统策略强制启用开机启动。")
                                .debug_selector(|| "startup-enabled-by-policy".into())
                                .line_height(px(18.)),
                        )
                    })
                    .when_some(
                        match state {
                            StartupState::OtherPath(path) => Some(path.clone()),
                            _ => None,
                        },
                        |b, path| {
                            b.child(
                                caption(c, format!("当前开机启动指向其他位置：{path}"))
                                    .debug_selector(|| "startup-other-path".into())
                                    .text_color(colors(c).warn)
                                    .line_height(px(18.)),
                            )
                            .child(row().child(secondary(
                                c,
                                "切换为当前目录",
                                C::SetStartup(true),
                            )))
                        },
                    )
            }
        };
        section(c, "后台运行")
            .child(startup_card)
            .child(
                content(c)
                    .gap(px(4.))
                    .child(self.toggle_view(
                        c,
                        "关闭窗口后常驻系统托盘",
                        self.cfg.tray,
                        C::Toggle("tray"),
                    ))
                    .child(
                        caption(
                            c,
                            "右键托盘图标可打开或新建笔记，也可选择「退出 FlashNote」。",
                        )
                        .line_height(px(18.)),
                    ),
            )
            .child(
                content(c)
                    .child(self.global_hotkey_row(c, HotkeyKind::ToggleWindow, "bg"))
                    .child(
                        caption(
                            c,
                            "点击快捷键框直接按下组合键，支持字母、数字、方向键、符号键与 F1–F24。窗口在前台时再按一次可收起到托盘。",
                        )
                        .line_height(px(18.)),
                    ),
            )
            .child(content(c).child(self.global_hotkey_row(c, HotkeyKind::QuickNote, "bg")))
    }

    pub(crate) fn material_control(&self, c: &Cx, width: f32, supported: bool) -> AnyElement {
        use crate::material::Material;

        // A portable copy can return to Windows 11. Never commit a fallback
        // value over the user's preference when the control is unavailable.
        if !supported {
            return col()
                .debug_selector(|| "material-solid".into())
                .gap(px(3.))
                .max_w(px(235.))
                .child(label(c, "纯色"))
                .child(caption(c, "其他材质需要 Windows 11 22H2 或更高版本。"))
                .into_any_element();
        }
        let materials = [
            (Material::Mica, "Mica"),
            (Material::MicaAlt, "Mica Alt"),
            (Material::Acrylic, "亚克力（半透明）"),
            (Material::Solid, "纯色"),
        ];
        let material = materials
            .iter()
            .position(|&(kind, _)| kind == self.cfg.material)
            .unwrap_or(0);
        self.combo(
            c,
            "material-picker",
            material,
            materials
                .into_iter()
                .map(|(kind, text)| (tr(text).into(), C::Material(kind)))
                .collect(),
        )
        .aria_description(tr("背景质感"))
        .w(px(188.))
        .when(width < 380., |b| b.w_full())
        .into_any_element()
    }

    fn appearance(&self, c: &Cx, width: f32) -> Div {
        let p = colors(c);
        let raw = p.raw.to_rgb();
        let hex = format!(
            "#{:02X}{:02X}{:02X}",
            (raw.r * 255.).round() as u8,
            (raw.g * 255.).round() as u8,
            (raw.b * 255.).round() as u8
        );
        let locales = [
            ("zh-CN", "简体中文"),
            ("zh-TW", "繁體中文"),
            ("en", "English"),
        ];
        let locale = locales
            .iter()
            .position(|&(key, _)| key == self.cfg.locale)
            .unwrap_or(0);
        let themes = ["跟随系统", "浅色", "深色", "高对比"];
        let theme = usize::from(self.cfg.theme).min(themes.len() - 1);
        let entry = |icon, name| card_row(c, icon, name).min_h(px(64.)).px(px(16.));
        let theme_control = if width >= 565. {
            row()
                .id("theme-selector")
                .debug_selector(|| "theme-selector".into())
                .role(Role::Group)
                .aria_label(tr("主题"))
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(8.))
                .border_1()
                .border_color(p.line)
                .bg(p.track)
                .children(themes.into_iter().enumerate().map(|(i, text)| {
                    let selected = theme == i;
                    button(c, text, C::Theme(i as u8))
                        .debug_selector(move || format!("theme-{i}"))
                        .aria_toggled(if selected {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .h(px(28.))
                        .rounded(px(6.))
                        .px(px(10.))
                        .when(selected, |b| {
                            b.bg(p.surface)
                                .border_color(p.line)
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                }))
                .into_any_element()
        } else {
            self.combo(
                c,
                "theme-picker",
                theme,
                themes
                    .into_iter()
                    .enumerate()
                    .map(|(i, text)| (tr(text).into(), C::Theme(i as u8)))
                    .collect(),
            )
            .aria_description(tr("主题"))
            .w(px(FIELD_WIDTH))
            .when(width < 350., |b| b.w_full())
            .into_any_element()
        };
        let font_picker = |name, is_code: bool| {
            let current = if is_code {
                &self.cfg.code_font
            } else {
                &self.cfg.font
            };
            let picker_id = if is_code {
                "codefont-picker"
            } else {
                "font-picker"
            };
            let make_cmd = |f: String| {
                if is_code {
                    C::SetCodeFont(f)
                } else {
                    C::SetFont(f)
                }
            };
            let installed = |name: &str, aliases: &[String]| {
                name.eq_ignore_ascii_case(current)
                    || aliases.iter().any(|a| a.eq_ignore_ascii_case(current))
            };
            let loaded = !self.system_fonts.is_empty();
            let mut options = Vec::with_capacity(self.system_fonts.len() + 1);
            let mut selected = usize::MAX;
            let mut current_installed = !loaded;
            if loaded {
                if self.system_fonts.iter().any(|f| installed(&f.name, &f.aliases)) {
                    current_installed = true;
                } else if !current.trim().is_empty() {
                    selected = 0;
                    options.push(ComboOption {
                        label: current.clone().into(),
                        search: current.clone(),
                        badge: Some("未安装"),
                        cmd: make_cmd(current.clone()),
                    });
                }
            } else if !current.trim().is_empty() {
                selected = 0;
                options.push(ComboOption {
                    label: current.clone().into(),
                    search: current.clone(),
                    badge: is_code.then_some("等宽").filter(|_| {
                        current.to_ascii_lowercase().contains("mono")
                            || current.eq_ignore_ascii_case("Consolas")
                    }),
                    cmd: make_cmd(current.clone()),
                });
            }
            if is_code {
                for f in self.system_fonts.iter().filter(|f| f.monospace) {
                    if selected == usize::MAX && installed(&f.name, &f.aliases) {
                        selected = options.len();
                    }
                    options.push(ComboOption {
                        label: f.name.clone().into(),
                        search: f.aliases.join(" "),
                        badge: Some("等宽"),
                        cmd: make_cmd(f.name.clone()),
                    });
                }
                for f in self.system_fonts.iter().filter(|f| !f.monospace) {
                    if selected == usize::MAX && installed(&f.name, &f.aliases) {
                        selected = options.len();
                    }
                    options.push(ComboOption {
                        label: f.name.clone().into(),
                        search: f.aliases.join(" "),
                        badge: None,
                        cmd: make_cmd(f.name.clone()),
                    });
                }
            } else {
                for f in self.system_fonts.iter() {
                    if selected == usize::MAX && installed(&f.name, &f.aliases) {
                        selected = options.len();
                    }
                    options.push(ComboOption {
                        label: f.name.clone().into(),
                        search: f.aliases.join(" "),
                        badge: None,
                        cmd: make_cmd(f.name.clone()),
                    });
                }
            }
            let display_label: SharedString = if !current_installed && loaded {
                format!("{current} ({})", tr("未安装")).into()
            } else {
                current.clone().into()
            };
            entry(if is_code { "file-code" } else { "type" }, name).child(
                div()
                    .w(px((width * 0.47).clamp(162., 330.)))
                    .when(width < 350., |b| b.w_full())
                    .min_w_0()
                    .child(
                        self.combo_searchable(
                            c,
                            picker_id,
                            display_label,
                            selected,
                            options,
                            current_installed.then(|| current.clone().into()),
                        )
                        .aria_description(tr(name)),
                    ),
            )
        };
        let appearance = card(c)
            .child(
                entry("globe", "界面语言").child(
                    self.combo(
                        c,
                        "locale-picker",
                        locale,
                        locales
                            .into_iter()
                            .map(|(id, name)| (name.into(), C::Locale(id)))
                            .collect(),
                    )
                    .aria_description(tr("界面语言"))
                    .w(px(FIELD_WIDTH))
                    .when(width < 350., |b| b.w_full()),
                ),
            )
            .child(separator(c))
            .child(entry("sun-moon", "主题").child(theme_control))
            .child(separator(c))
            .child(entry("app-window", "背景质感").child(self.material_control(
                c,
                width,
                crate::material::Material::supports_backdrops(),
            )))
            .child(separator(c))
            .child(
                entry("palette", "Windows 强调色").child(
                    row()
                        .gap(px(10.))
                        .flex_shrink_0()
                        .child(
                            div()
                                .size(px(20.))
                                .rounded(px(4.))
                                .bg(p.raw)
                                .border_1()
                                .border_color(p.ink.opacity(0.24)),
                        )
                        .child(caption(c, hex).font_family("Consolas").text_size(px(13.))),
                ),
            );
        let fonts = card(c)
            .child(
                col()
                    .flex_shrink_0()
                    .px(px(16.))
                    .min_h(px(64.))
                    .justify_center()
                    .child(
                        row().gap(px(10.)).child(ico("type", 16.)).child(
                            self.number_box(c, "字号", "font_size", (10., 48., 1.))
                                .flex_1(),
                        ),
                    ),
            )
            .child(separator(c))
            .child(font_picker("正文字体", false))
            .child(separator(c))
            .child(font_picker("代码字体", true));
        col()
            .gap(px(22.))
            .flex_shrink_0()
            .child(section(c, "语言与外观").child(appearance))
            .child(section(c, "字体与大小").child(fonts))
    }

    fn note_settings(&self, c: &Cx) -> Div {
        let p = colors(c);
        section(c, "笔记与保存")
            .child(
                content(c)
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(10.))
                            .child(ico("folder-open", 16.))
                            .child(label(c, "默认笔记目录")),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(div().min_w_0().flex_1().child(self.field_view("root")))
                            .child(secondary(c, "浏览", C::PickFolder)),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .child(caption(c, "仅影响新笔记"))
                            .child(gap())
                            .child(button(c, "迁移已有笔记…", C::Migrate).text_color(p.accent)),
                    ),
            )
            .child(
                card(c)
                    .child(
                        card_row(c, "file-plus", "新建格式").child(
                            self.combo(
                                c,
                                "format-picker",
                                usize::from(self.cfg.ext == "md"),
                                vec![
                                    (".txt".into(), C::SetFormat("txt")),
                                    (".md".into(), C::SetFormat("md")),
                                ],
                            )
                            .aria_description(tr("新建格式"))
                            .w(px(FIELD_WIDTH)),
                        ),
                    )
                    .child(separator(c))
                    .child(
                        col()
                            .p(px(14.))
                            .gap(px(10.))
                            .child(self.titled(c, "日期子目录", "folder"))
                            .child(self.titled(c, "自动命名规则", "pattern")),
                    ),
            )
            .child(
                content(c)
                    .child(self.number_box(
                        c,
                        "停输后自动保存（毫秒）",
                        "delay",
                        (200., 10000., 100.),
                    ))
                    .child(separator(c))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                self.toggle_view(
                                    c,
                                    "记录最近文件",
                                    self.cfg.recent,
                                    C::Toggle("recent"),
                                )
                                .flex_1()
                                .min_w_0(),
                            )
                            .child(secondary(c, "清空", C::ClearRecent)),
                    )
                    .child(self.toggle_view(
                        c,
                        "保留外部文件的恢复草稿",
                        self.cfg.recovery,
                        C::Toggle("recovery"),
                    )),
            )
    }

    fn editor_settings(&self, c: &Cx) -> Div {
        section(c, "编辑区")
            .child(
                content(c)
                    .child(self.toggle_view(
                        c,
                        "显示行号",
                        self.cfg.line_numbers,
                        C::Toggle("numbers"),
                    ))
                    .child(self.toggle_view(c, "显示空白符", self.cfg.spaces, C::Toggle("spaces")))
                    .child(self.toggle_view(
                        c,
                        "显示大文件功能限制提示",
                        self.cfg.large_notice,
                        C::Toggle("large-notice"),
                    ))
                    .child(self.toggle_view(
                        c,
                        "联动滚动预览",
                        self.cfg.display.linked,
                        C::Toggle("linked"),
                    )),
            )
            .child(
                content(c)
                    .child(self.number_box(c, "缩进宽度", "indent", (1., 16., 1.)))
                    .child(self.number_box(c, "行距倍数", "lineheight", (1., 3., 0.1)))
                    .child(self.number_box(c, "标尺列（0 关闭）", "ruler", (0., 500., 1.))),
            )
            .child(
                content(c)
                    .child(caption(c, "语法颜色 · #RRGGBB，留空跟随主题"))
                    .children(
                        [
                            ("关键词", "keyword"),
                            ("字符串", "string"),
                            ("注释", "comment"),
                        ]
                        .into_iter()
                        .map(|(name, key)| {
                            let input = self.field(key, c);
                            let code = input.trim().trim_start_matches('#');
                            let preview = u32::from_str_radix(code, 16)
                                .ok()
                                .filter(|_| code.len() == 6);
                            row()
                                .gap(px(10.))
                                .flex_wrap()
                                .child(label(c, name).flex_1().min_w(px(88.)))
                                .child(
                                    row()
                                        .gap(px(10.))
                                        .flex_shrink_0()
                                        .when_some(preview, |b, rgb| {
                                            b.child(
                                                div()
                                                    .size(px(20.))
                                                    .rounded(px(4.))
                                                    .bg(color(rgb))
                                                    .border_1()
                                                    .border_color(colors(c).stroke),
                                            )
                                        })
                                        .child(
                                            div().w(px(FIELD_WIDTH)).child(self.field_view(key)),
                                        ),
                                )
                        }),
                    ),
            )
    }

    // Keep numeric edits in the same InputState as typed text. Save performs
    // final validation and applies all options together.
    fn number_box(
        &self,
        c: &Cx,
        name: &'static str,
        field: &'static str,
        (min, max, step): (f64, f64, f64),
    ) -> Div {
        let p = colors(c);
        let adjust = move |d: &mut Desk, increase: bool, w: &mut Window, c: &mut Cx| {
            let old = d
                .field(field, c)
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite());
            let value = old
                .map_or(min, |v| v + if increase { step } else { -step })
                .clamp(min, max);
            // Keep fractional font sizes and line spacing when stepping.
            let value = if matches!(field, "font_size" | "lineheight") {
                ((value * 1000.).round() / 1000.).to_string()
            } else {
                value.round().to_string()
            };
            d.put(field, value, w, c);
            c.notify();
        };
        let spin = |increase| {
            let symbol = if increase {
                "chevron-up"
            } else {
                "chevron-down"
            };
            let sign = if increase { "+" } else { "−" };
            row()
                .id(SharedString::from(format!("step-{field}-{sign}")))
                .role(Role::Button)
                .tab_index(0)
                .aria_label(format!("{} {sign}", tr(name)))
                .size(px(30.))
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .hover(move |b| b.bg(p.hover))
                .active(move |b| b.bg(p.pressed))
                .focus_visible(move |b| b.border_1().border_color(p.fill))
                .child(ico(symbol, 12.))
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(c.listener(move |d, _, w, c| {
                    c.stop_propagation();
                    adjust(d, increase, w, c);
                }))
        };
        let buttons = row()
            .gap_0()
            .flex_shrink_0()
            .bg(p.control())
            .rounded(px(8.))
            .border_1()
            .border_color(p.control_edge())
            .child(spin(false))
            .child(div().w(px(1.)).h(px(16.)).bg(p.line))
            .child(spin(true));
        row()
            .flex_wrap()
            .gap(px(6.))
            .child(label(c, name).flex_1().min_w(px(100.)))
            .child(
                row()
                    .id(SharedString::from(format!("setting-number-{field}")))
                    .w(px(FIELD_WIDTH))
                    .gap(px(6.))
                    .flex_shrink_0()
                    .capture_key_down(c.listener(move |d, e: &KeyDownEvent, w, c| {
                        let key = &e.keystroke;
                        if key.modifiers != Default::default()
                            || d.fields[field].read(c).is_composing()
                        {
                            return;
                        }
                        let increase = match key.key.as_str() {
                            "up" => true,
                            "down" => false,
                            _ => return,
                        };
                        w.prevent_default();
                        c.stop_propagation();
                        adjust(d, increase, w, c);
                    }))
                    .child(div().min_w_0().flex_1().child(self.field_view(field)))
                    .child(buttons),
            )
    }

    fn dav_settings(&self, c: &Cx) -> Div {
        let p = colors(c);
        let state_text = if self.cfg.sync {
            if self.cfg.paused {
                "同步已暂停"
            } else {
                "已启用双向同步"
            }
        } else if self.network.validated {
            "连接已验证，请预览后启用"
        } else {
            "未连接"
        };
        let state_icon = if self.cfg.sync && !self.cfg.paused {
            "circle-check"
        } else if self.cfg.paused {
            "pause"
        } else if self.network.validated {
            "shield-check"
        } else {
            "cloud"
        };
        let cap_badge = self.network.capabilities.as_ref().map(|caps| {
            if caps.digest_auth {
                format!("{} · Digest", tr(caps.summary()))
            } else {
                tr(caps.summary())
            }
        });
        let last_sync_text = self.network.last_sync.and_then(|ts| {
            chrono::DateTime::from_timestamp(ts, 0).map(|dt| {
                format!(
                    "{}: {}",
                    tr("上次同步"),
                    dt.with_timezone(&chrono::Local).format("%H:%M:%S")
                )
            })
        });
        let intervals: [(u64, &'static str); 4] = [
            (60, "1 分钟"),
            (300, "5 分钟"),
            (900, "15 分钟"),
            (0, "仅手动"),
        ];
        let interval_idx = intervals
            .iter()
            .position(|&(secs, _)| secs == self.cfg.dav.sync_interval_secs)
            .unwrap_or(0);
        let interval_items = intervals
            .into_iter()
            .map(|(secs, text)| (tr(text).into(), C::SetSyncInterval(secs)))
            .collect();
        section(c, "WebDAV 双向同步")
            .child(note(c, "info", "先保存在本机。只同步笔记与关联图片，外部文件不会自动上传。服务端可以读取上传内容。"))
            .child(
                content(c)
                    .debug_selector(|| "dav-status-card".into())
                    .gap(px(6.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .child(ico(state_icon, 16.).text_color(if self.cfg.sync && !self.cfg.paused {
                                p.accent
                            } else {
                                p.muted
                            }))
                            .child(label(c, state_text).font_weight(FontWeight::SEMIBOLD))
                            .when_some(cap_badge, |b, badge| {
                                b.child(
                                    div()
                                        .px(px(7.))
                                        .py(px(2.))
                                        .rounded(px(4.))
                                        .bg(p.accent.opacity(0.12))
                                        .text_size(px(11.5))
                                        .text_color(p.accent)
                                        .child(badge),
                                )
                            }),
                    )
                    .when_some(last_sync_text, |b, text| b.child(caption(c, text))),
            )
            .child(content(c)
                .child(self.titled(c, "服务器地址", "server"))
                .child(self.titled(c, "远端专用目录", "directory"))
                .child(
                    caption(
                        c,
                        "支持坚果云（https://dav.jianguoyun.com/dav/）、Nextcloud、群晖 NAS、Alist 等主流 WebDAV 服务。",
                    )
                    .line_height(px(17.)),
                )
                .child(separator(c))
                .child(self.titled(c, "用户名", "username"))
                .child(self.titled(c, "密码或应用密码", "password")))
            .child(content(c)
                .child(self.titled(c, "设备名称", "device"))
                .child(self.titled(c, "忽略路径", "exclude"))
                .child(separator(c))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .items_center()
                        .child(label(c, "自动同步间隔").flex_1().min_w(px(100.)))
                        .child(
                            self.combo(c, "sync-interval-picker", interval_idx, interval_items)
                                .aria_description(tr("自动同步间隔"))
                                .w(px(FIELD_WIDTH)),
                        ),
                ))
            .child(note(c, "lock", "更换连接或忽略规则后，需再次预览确认。密码保存在 Windows 凭据管理器。"))
            .when(self.cfg.sync, |b| b.child(row()
                .gap(px(8.)).flex_wrap()
                .child(secondary(c, "立即同步", C::Sync))
                .child(secondary(c, if self.cfg.paused { "继续同步" } else { "暂停同步" }, C::Toggle("paused")))))
            .child(row().child(button(c, "断开并清除凭据", C::Forget(false)).text_color(colors(c).warn)))
    }

    fn ai_settings(&self, c: &Cx) -> Div {
        use crate::{app::AiProvider, remote::piccc};
        use gpui_kit::component::spinner::Spinner;

        let p = colors(c);
        let piccc_avail = self.piccc_available();
        let using_piccc = self.using_piccc();
        let active_model = self.active_ai_target().1;

        let mut root = section(c, "AI 助手").child(note(
            c,
            "shield-check",
            "连接 OpenAI 兼容服务或本机 Ollama。对话按文档加密保存在本机。右键快捷操作会直接替换选区，可按 Ctrl+Z 撤销。",
        ));

        if piccc_avail {
            let switcher = row()
                .id("ai-provider-selector")
                .debug_selector(|| "ai-provider-selector".into())
                .role(Role::Group)
                .flex_wrap()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(8.))
                .border_1()
                .border_color(p.line)
                .bg(p.track)
                .child(
                    button(
                        c,
                        "皮可 AI · DeepSeek 8 折",
                        C::SetAiProvider(AiProvider::Piccc),
                    )
                    .debug_selector(|| "ai-provider-piccc".into())
                    .h(px(28.))
                    .rounded(px(6.))
                    .px(px(10.))
                    .aria_toggled(if using_piccc {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .when(using_piccc, |b| {
                        b.bg(p.surface)
                            .border_color(p.line)
                            .text_color(p.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                    }),
                )
                .child(
                    button(c, "自定义服务", C::SetAiProvider(AiProvider::Custom))
                        .debug_selector(|| "ai-provider-custom".into())
                        .h(px(28.))
                        .rounded(px(6.))
                        .px(px(10.))
                        .aria_toggled(if !using_piccc {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .when(!using_piccc, |b| {
                            b.bg(p.surface)
                                .border_color(p.line)
                                .font_weight(FontWeight::SEMIBOLD)
                        }),
                );
            root = root.child(row().flex_wrap().child(switcher));
        }

        if using_piccc {
            if !piccc_avail {
                root = root.child(
                    content(c)
                        .debug_selector(|| "piccc-minimal-card".into())
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(ico("circle-check", 16.).text_color(p.accent))
                                .child(label(c, "皮可 AI").font_weight(FontWeight::SEMIBOLD))
                                .child(caption(c, self.active_ai_display_model())),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(secondary(
                                    c,
                                    "切换到自定义服务",
                                    C::SetAiProvider(AiProvider::Custom),
                                ))
                                .child(
                                    button(c, "退出并吊销密钥", C::PicccLogout).text_color(p.warn),
                                ),
                        ),
                );
            } else if !self.piccc_connected() {
                let mut promo = content(c)
                    .debug_selector(|| "piccc-login-card".into())
                    .bg(p.wash.opacity(0.65))
                    .border_color(p.accent.opacity(0.35))
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .child(ico("sparkles", 17.).text_color(p.accent))
                            .child(label(c, "皮可 AI").font_weight(FontWeight::SEMIBOLD))
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(p.accent.opacity(0.14))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.accent)
                                    .child("DeepSeek 8 折"),
                            ),
                    )
                    .child(
                        caption(
                            c,
                            "接入皮可 AI，即享 DeepSeek 8 折优惠。浏览器一键授权自动配置，无需手动复制密钥，按量计费即开即用。",
                        )
                        .line_height(px(19.))
                        .text_color(p.ink.opacity(0.88)),
                    );
                if self.piccc.missing_secret {
                    promo = promo.child(
                        row()
                            .gap(px(6.))
                            .child(ico("circle-alert", 14.).text_color(p.warn))
                            .child(
                                caption(
                                    c,
                                    "本机未找到已保存的皮可 AI 密钥（便携版换机后需重新授权）。",
                                )
                                .text_color(p.warn),
                            ),
                    );
                }
                if self.piccc.signing_in {
                    promo = promo
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .items_center()
                                .child(Spinner::new().color(p.accent))
                                .child(label(c, "正在浏览器中完成授权…")),
                        )
                        .when(!self.piccc.user_code.is_empty(), |b| {
                            b.child(caption(c, format!("授权码：{}", self.piccc.user_code)))
                        })
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .when(!self.piccc.verification_uri.is_empty(), |b| {
                                    b.child(secondary(
                                        c,
                                        "重新打开授权页",
                                        C::PicccReopenBrowser,
                                    ))
                                })
                                .child(button(c, "取消", C::PicccCancelLogin)),
                        );
                } else {
                    promo = promo.child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                solid(c, "一键登录皮可 AI", C::PicccLogin)
                                    .debug_selector(|| "piccc-login-btn".into()),
                            )
                            .child(secondary(
                                c,
                                "查看定价",
                                C::OpenPicccUrl(piccc::PRICING_URL),
                            )),
                    );
                }
                if !self.piccc.auth_error.is_empty() {
                    promo = promo
                        .child(caption(c, self.piccc.auth_error.clone()).text_color(p.warn));
                }
                root = root.child(promo);
            } else {
                let display_name = if !self.cfg.piccc.display_name.trim().is_empty() {
                    self.cfg.piccc.display_name.clone()
                } else {
                    "皮可用户".to_owned()
                };
                let credits_text = if self.piccc.refreshing {
                    "余额刷新中…".to_owned()
                } else if let Some(acc) = &self.piccc.account {
                    format!("可用积分：{:.2}", acc.available_credits)
                } else {
                    "点击刷新查看余额".to_owned()
                };
                let account_card = content(c)
                    .debug_selector(|| "piccc-account-card".into())
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .child(ico("circle-check", 16.).text_color(p.accent))
                            .child(label(c, display_name).font_weight(FontWeight::SEMIBOLD))
                            .child(caption(c, self.cfg.piccc.key_prefix.clone()))
                            .child(gap())
                            .child(
                                div()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(p.accent.opacity(0.12))
                                    .text_size(px(11.5))
                                    .text_color(p.accent)
                                    .child("DeepSeek 8 折生效中"),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .child(label(c, credits_text).flex_1().min_w(px(120.)))
                            .child(secondary(c, "刷新", C::PicccRefresh))
                            .child(solid(
                                c,
                                "前往充值",
                                C::OpenPicccUrl(piccc::BILLING_URL),
                            ))
                            .child(secondary(
                                c,
                                "管理密钥",
                                C::OpenPicccUrl(piccc::KEYS_URL),
                            )),
                    );

                let models: Vec<piccc::PicccModel> = if self.piccc.models.is_empty() {
                    let mut list = vec![piccc::PicccModel::fallback_default()];
                    if active_model != piccc::DEFAULT_MODEL {
                        list.push(piccc::PicccModel {
                            id: active_model.clone(),
                            display_name: active_model.clone(),
                            short_label: active_model.clone(),
                            badge: String::new(),
                            is_special_offer: false,
                            supports_thinking: false,
                        });
                    }
                    list
                } else {
                    self.piccc.models.clone()
                };
                let selected_idx = models
                    .iter()
                    .position(|m| m.id == active_model)
                    .unwrap_or(0);
                let model_items = models
                    .iter()
                    .map(|m| (m.label().into(), C::PicccSelectModel(m.id.clone())))
                    .collect();

                let model_card = content(c)
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .child(label(c, "当前模型").flex_1().min_w(px(100.)))
                            .child(
                                self.combo(c, "piccc-model-picker", selected_idx, model_items)
                                    .aria_description("当前模型")
                                    .w(px(230.)),
                            ),
                    )
                    .child(caption(
                        c,
                        "优先置顶 DeepSeek 系列模型，已接入皮可 AI 即可享受 8 折优惠。",
                    ));

                root = root.child(account_card).child(model_card);
            }
        } else {
            if piccc_avail {
                root = root.child(
                    row()
                        .debug_selector(|| "piccc-custom-banner".into())
                        .flex_wrap()
                        .flex_shrink_0()
                        .px(px(12.))
                        .py(px(9.))
                        .gap(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(p.accent.opacity(0.3))
                        .bg(p.wash.opacity(0.55))
                        .child(ico("sparkles", 15.).text_color(p.accent))
                        .child(
                            caption(c, "想免配置使用？接入皮可 AI，即享 DeepSeek 8 折优惠")
                                .flex_1()
                                .min_w(px(140.))
                                .text_color(p.ink.opacity(0.9)),
                        )
                        .child(secondary(
                            c,
                            "一键接入",
                            C::SetAiProvider(AiProvider::Piccc),
                        )),
                );
            }
            root = root.child(
                content(c)
                    .child(self.titled(c, "服务地址", "endpoint"))
                    .child(self.titled(c, "模型", "model"))
                    .child(self.titled(c, "API 密钥（本机可留空）", "api_key")),
            );
        }

        root = root
            .child(content(c)
                .child(self.toggle_view(c,"Agent 模式",self.cfg.ai_agent,C::Toggle("agent")))
                .child(caption(c,"允许模型多步阅读、搜索并精准编辑文档。关闭后仅问答分析。"))
                .child(self.toggle_view(c,"自动应用 Agent 修改",self.cfg.ai_auto_apply,C::Toggle("ai_auto_apply")))
                .child(caption(c,"关闭时先展示差异卡片，确认后才写入；开启后自动写入并保留一键撤销。"))
                .child(self.toggle_view(c,"允许 Agent 检索笔记库",self.cfg.ai_library_search,C::Toggle("ai_library_search")))
                .child(caption(c,"开启后 Agent 可按需搜索和读取受管笔记（不含回收站和外部文件）。"))
                .child(row().child(label(c,"思考模式")).child(gap()).child(self.thinking_choice(c,"settings-thinking").w(px(182.))))
                .child(caption(c,"自动使用服务默认值。若模型不支持指定的思考强度，请选自动。")))
            .when(!active_model.is_empty(), |b| {
                b.child(content(c).child(self.toggle_view(
                    c,
                    "允许调用 AI",
                    self.cfg.ai,
                    C::Toggle("ai"),
                )))
            });

        if using_piccc {
            if self.piccc_connected() {
                root = root.child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(piccc_avail, |b| {
                            b.child(secondary(c, "重新授权", C::PicccLogin))
                        })
                        .child(button(c, "退出并吊销密钥", C::PicccLogout).text_color(p.warn)),
                );
            }
        } else {
            root = root.child(
                row().child(button(c, "停用并清除密钥", C::Forget(true)).text_color(p.warn)),
            );
        }
        root
    }

    fn system_settings(&self, c: &Cx) -> Div {
        use flash_windows::FormatGroup;
        let p = colors(c);
        let status = &self.integration;
        let root_section = section(c, "文件关联与系统集成");
        if !status.loaded {
            return root_section.child(caption(c, "正在检测系统集成…"));
        }
        let group_card = |icon, title| {
            content(c).child(
                row()
                    .gap(px(10.))
                    .child(ico(icon, 16.))
                    .child(label(c, title).font_weight(FontWeight::SEMIBOLD)),
            )
        };

        let total_count = status.formats.len();
        let default_count = status.formats.iter().filter(|f| f.is_default).count();
        let query = self.field("format_search", c).trim().to_ascii_lowercase();

        let mut format_card = content(c)
            .gap(px(10.))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(10.))
                    .items_center()
                    .child(
                        row()
                            .gap(px(10.))
                            .items_center()
                            .child(ico("file-text", 16.))
                            .child(label(c, "关联格式").font_weight(FontWeight::SEMIBOLD))
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(p.accent.opacity(0.12))
                                    .text_size(px(12.))
                                    .text_color(p.accent)
                                    .child(format!(
                                        "{} {default_count} / {total_count}",
                                        tr("已设为默认")
                                    )),
                            ),
                    )
                    .child(gap())
                    .child(
                        solid(c, "在 Windows 设置中管理默认应用", C::OpenDefaults)
                            .debug_selector(|| "open-default-apps".into()),
                    ),
            )
            .child(
                caption(
                    c,
                    if status.packaged {
                        "MSIX 安装版已向 Windows 注册下列格式与图标。点击按钮前往系统「默认应用」即可逐项设为默认，切回本窗口自动刷新。"
                    } else {
                        "便携模式默认不写入注册表。勾选需要的格式并应用后，将在当前用户注册候选关联，随后可在 Windows 默认应用中设为默认；换盘或停用前可一键清除。"
                    },
                )
                .debug_selector(move || {
                    if status.packaged {
                        "msix-formats-hint".into()
                    } else {
                        "portable-formats-hint".into()
                    }
                })
                .line_height(px(18.)),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        row()
                            .gap(px(4.))
                            .child(choice(c, "全部", self.format_filter == 0, C::FormatFilter(0)))
                            .child(choice(
                                c,
                                "已设为默认",
                                self.format_filter == 1,
                                C::FormatFilter(1),
                            ))
                            .child(choice(
                                c,
                                "未设为默认",
                                self.format_filter == 2,
                                C::FormatFilter(2),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .child(self.field_icon("format_search", "search")),
                    ),
            );

        if !status.packaged {
            if let Some(other) = &status.owner_conflict {
                let text = if other.is_empty() {
                    tr("发现其他应用创建的文件关联，请先检查系统注册表后再应用。")
                } else {
                    crate::i18n::message(&format!(
                        "当前电脑已有另一路径的 FlashNote 注册了文件关联（{other}），请先在原位置清除后再操作。"
                    ))
                };
                format_card = format_card.child(
                    caption(c, text)
                        .debug_selector(|| "format-owner-conflict".into())
                        .text_color(p.warn)
                        .line_height(px(18.)),
                );
            }
            format_card = format_card
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(140.))
                                .child(self.field_view("format_custom")),
                        )
                        .child(
                            secondary(c, "添加格式", C::AddCustomFormat)
                                .debug_selector(|| "format-add-custom".into()),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .items_center()
                        .child(
                            solid(c, "应用关联设置", C::ApplyFormats)
                                .debug_selector(|| "format-apply".into()),
                        )
                        .child(
                            secondary(c, "清除全部本机关联", C::ClearFormats)
                                .debug_selector(|| "format-clear".into()),
                        )
                        .when(self.format_dirty, |b| {
                            b.child(caption(c, "有未应用的更改").text_color(p.accent))
                        }),
                );
        }

        // Build list including any unsaved custom extensions in portable draft.
        let mut items: Vec<flash_windows::FormatAssociation> = status.formats.clone();
        if !status.packaged {
            for ext in &self.format_custom_draft {
                if !items.iter().any(|f| &f.extension == ext) {
                    items.push(flash_windows::FormatAssociation {
                        extension: ext.clone(),
                        group: FormatGroup::Custom,
                        registered: false,
                        is_default: false,
                        current_app: tr("未指定"),
                    });
                }
            }
        }

        let groups = [
            (FormatGroup::Text, "文本文档"),
            (FormatGroup::Markdown, "Markdown"),
            (FormatGroup::ConfigData, "配置与数据"),
            (FormatGroup::Code, "代码与网页"),
            (FormatGroup::Custom, "自定义格式"),
        ];
        let mut any_shown = false;
        for (group_kind, group_title) in groups {
            let group_all: Vec<_> = items.iter().filter(|f| f.group == group_kind).collect();
            if group_all.is_empty() {
                continue;
            }
            let filtered: Vec<_> = group_all
                .iter()
                .copied()
                .filter(|f| match self.format_filter {
                    1 => f.is_default,
                    2 => !f.is_default,
                    _ => true,
                })
                .filter(|f| query.is_empty() || f.extension.to_ascii_lowercase().contains(&query))
                .collect();
            if filtered.is_empty() {
                continue;
            }
            any_shown = true;
            let all_checked = !status.packaged
                && group_all
                    .iter()
                    .all(|f| self.format_draft.contains(&f.extension));
            let mut section_div = col()
                .gap(px(6.))
                .pt(px(6.))
                .child(separator(c))
                .child(
                    row()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            label(c, group_title)
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.muted),
                        )
                        .child(caption(c, format!("{}", filtered.len())))
                        .child(gap())
                        .when(!status.packaged, |b| {
                            b.child(button(
                                c,
                                if all_checked { "取消全选" } else { "全选" },
                                C::ToggleFormatGroup(group_kind),
                            ))
                        }),
                );

            let mut list_grid = row().flex_wrap().gap(px(6.));
            for item in filtered {
                let ext = item.extension.clone();
                let is_default = item.is_default;
                let checked = !status.packaged && self.format_draft.contains(&ext);
                let app_text = item.current_app.clone();
                let cmd = if status.packaged {
                    C::OpenDefaults
                } else {
                    C::ToggleFormat(ext.clone())
                };
                let chip = button(c, "", cmd)
                    .id(SharedString::from(format!("format-row-{ext}")))
                    .debug_selector({
                        let ext = ext.clone();
                        move || format!("format-{ext}")
                    })
                    .h(px(30.))
                    .px(px(9.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_default {
                        p.accent.opacity(0.45)
                    } else if checked {
                        p.accent.opacity(0.35)
                    } else {
                        p.line
                    })
                    .bg(if is_default {
                        p.accent.opacity(0.08)
                    } else {
                        p.paper
                    })
                    .when(!status.packaged, |b| {
                        b.child(
                            ico(if checked { "square-check" } else { "square" }, 14.)
                                .text_color(if checked { p.accent } else { p.muted }),
                        )
                    })
                    .when(status.packaged && is_default, |b| {
                        b.child(ico("circle-check", 14.).text_color(p.accent))
                    })
                    .child(
                        div()
                            .font_family("Consolas")
                            .text_size(px(13.))
                            .text_color(p.ink)
                            .child(ext),
                    )
                    .when(!status.packaged && item.registered, |b| {
                        b.child(
                            div()
                                .text_size(px(11.))
                                .text_color(p.accent)
                                .child(tr("已注册")),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if is_default { p.accent } else { p.muted })
                            .max_w(px(140.))
                            .truncate()
                            .child(app_text),
                    );
                list_grid = list_grid.child(chip);
            }
            section_div = section_div.child(list_grid);
            format_card = format_card.child(section_div);
        }
        if !any_shown {
            format_card = format_card.child(caption(c, "没有匹配的格式。"));
        }

        let menu = group_card("mouse-right", "文件右键菜单");
        let menu = if status.packaged {
            let summary = if status.modern_menu {
                "Windows 11 新版右键菜单「使用FlashNote打开」已随 MSIX 安装自动集成，卸载时自动移除。"
            } else {
                "Windows 11 新版右键菜单仅支持 Windows 11。"
            };
            menu.child(caption(c, summary).debug_selector(|| "msix-menu-managed".into()))
        } else {
            menu.child(
                caption(
                    c,
                    "文件资源管理器右键菜单由 MSIX 安装版提供，便携模式不写入右键菜单项。",
                )
                .debug_selector(|| "portable-menu-note".into()),
            )
        };

        root_section
            .child(format_card)
            .child(menu)
            .when(status.packaged, |b| {
                b.child(
                    group_card("file-code", "命令行别名")
                        .debug_selector(|| "msix-alias-managed".into())
                        .child(caption(
                            c,
                            "MSIX 安装版提供 flashnote.exe 命令别名，可在 Windows「应用执行别名」中开关。",
                        ))
                        .child(row().child(secondary(
                            c,
                            "打开应用执行别名设置",
                            C::OpenAliasSettings,
                        ))),
                )
            })
            .when(!status.details.is_empty(), |b| {
                b.child(caption(c, crate::i18n::message(&status.details)))
            })
    }

    fn keycaps(c: &Cx, tokens: &[&str], active: bool) -> Div {
        let p = colors(c);
        let mut container = row().gap(px(4.)).flex_shrink_0().items_center();
        for (i, token) in tokens.iter().enumerate() {
            if i > 0 {
                container = container.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.muted)
                        .child("+"),
                );
            }
            container = container.child(
                div()
                    .px(px(6.))
                    .py(px(2.))
                    .min_w(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if active { p.accent } else { p.line })
                    .bg(if active { p.wash } else { p.paper })
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if active { p.accent } else { p.ink })
                    .child((*token).to_owned()),
            );
        }
        container
    }

    fn shortcut_recorder_control(
        &self,
        c: &Cx,
        target: crate::shortcuts::CaptureTarget,
        current: Option<crate::shortcuts::Shortcut>,
        default_key: Option<crate::shortcuts::Shortcut>,
        reg_error: Option<&str>,
        debug_id: String,
    ) -> Div {
        let p = colors(c);
        let cap = self
            .shortcut_capture
            .as_ref()
            .filter(|cap| cap.target == target);
        let is_capturing = cap.is_some();
        let has_error = cap.is_some_and(|c| c.error.is_some());
        let has_conflict = cap.is_some_and(|c| c.conflict.is_some());
        let modified = current != default_key;

        let pill_body: AnyElement = if let Some(cap) = cap {
            if let Some((conflict_sc, _)) = &cap.conflict {
                Self::keycaps(c, &conflict_sc.display_tokens(), true).into_any_element()
            } else if cap.live_modifiers.any() {
                let mut tokens = cap.live_modifiers.tokens();
                tokens.push("…");
                Self::keycaps(c, &tokens, true).into_any_element()
            } else {
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.accent)
                    .child(tr("请按下快捷键…"))
                    .into_any_element()
            }
        } else if let Some(sc) = current {
            Self::keycaps(c, &sc.display_tokens(), false).into_any_element()
        } else {
            div()
                .text_size(px(12.))
                .text_color(p.hint)
                .child(tr("未设置"))
                .into_any_element()
        };

        let start_target = target.clone();
        let recorder_id = SharedString::from(debug_id.clone());
        let selector = debug_id.clone();
        let pill = row()
            .id(recorder_id)
            .debug_selector(move || selector.clone())
            .role(Role::Button)
            .tab_index(0)
            .aria_label(match current {
                Some(sc) => format!("{} · {}", tr("录制快捷键"), sc.to_display()),
                None => tr("录制快捷键"),
            })
            .when(is_capturing, |b| b.track_focus(&self.shortcut_recorder_focus))
            .min_h(px(30.))
            .min_w(px(96.))
            .px(px(8.))
            .py(px(3.))
            .justify_center()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(if has_error || has_conflict {
                p.warn
            } else if is_capturing {
                p.fill
            } else {
                p.control_edge()
            })
            .bg(if is_capturing {
                p.wash
            } else {
                p.control()
            })
            .when(!is_capturing, |b| {
                b.hover(move |b| b.bg(p.control_hover()))
            })
            .focus_visible(move |b| b.border_color(p.fill))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, w, c| {
                w.prevent_default();
                c.stop_propagation();
            })
            .on_click(c.listener(move |d, _, w, c| {
                c.stop_propagation();
                if d.shortcut_capture
                    .as_ref()
                    .is_some_and(|cap| cap.target == start_target)
                {
                    d.cancel_shortcut_capture(w, c);
                } else {
                    d.start_shortcut_capture(start_target.clone(), w, c);
                }
            }))
            .child(pill_body);

        let clear_target = target.clone();
        let reset_target = target;
        let controls = row()
            .gap(px(4.))
            .items_center()
            .flex_shrink_0()
            .child(pill)
            .when(!is_capturing && current.is_some(), |b| {
                let id = SharedString::from(format!("{debug_id}-clear"));
                b.child(
                    action(c, "x", "清除快捷键", C::ShortcutUnbind(clear_target))
                        .id(id)
                        .size(px(28.))
                        .on_mouse_down(MouseButton::Left, |_, w, c| {
                            w.prevent_default();
                            c.stop_propagation();
                        }),
                )
            })
            .when(!is_capturing && modified, |b| {
                let id = SharedString::from(format!("{debug_id}-reset"));
                let tip = match default_key {
                    Some(sc) => format!("{} ({})", tr("恢复默认"), sc.to_display()),
                    None => tr("恢复默认（未设置）"),
                };
                b.child(
                    button(c, "", C::ShortcutReset(reset_target))
                        .id(id)
                        .size(px(28.))
                        .px_0()
                        .aria_label(tip.clone())
                        .child(ico("rotate-ccw", 13.))
                        .tooltip(move |w, c| Tooltip::new(tip.clone()).build(w, c))
                        .on_mouse_down(MouseButton::Left, |_, w, c| {
                            w.prevent_default();
                            c.stop_propagation();
                        }),
                )
            });

        let mut wrapper = col()
            .items_end()
            .gap(px(4.))
            .min_w_0()
            .flex_shrink_0()
            .child(controls);

        if let Some(cap) = cap {
            if let Some(err) = &cap.error {
                wrapper = wrapper.child(
                    row()
                        .gap(px(6.))
                        .items_center()
                        .child(ico("circle-alert", 13.).text_color(p.warn))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.warn)
                                .child(crate::i18n::message(err)),
                        ),
                );
            } else if let Some((_, owner)) = &cap.conflict {
                let conflict_text = crate::i18n::message(&format!(
                    "与「{}」冲突",
                    owner.display_name()
                ));
                wrapper = wrapper.child(
                    row()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(6.))
                        .items_center()
                        .on_mouse_down(MouseButton::Left, |_, w, c| {
                            w.prevent_default();
                            c.stop_propagation();
                        })
                        .child(ico("circle-alert", 13.).text_color(p.warn))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.warn)
                                .child(conflict_text),
                        )
                        .child(
                            solid(c, "替换并解绑原项", C::ShortcutConfirmConflict)
                                .debug_selector(|| "keys-conflict-replace".into())
                                .h(px(26.))
                                .px(px(9.))
                                .text_size(px(12.)),
                        )
                        .child(
                            secondary(c, "取消", C::ShortcutCancelCapture)
                                .debug_selector(|| "keys-conflict-cancel".into())
                                .h(px(26.))
                                .px(px(9.))
                                .text_size(px(12.)),
                        ),
                );
            } else {
                wrapper = wrapper.child(caption(c, "按下组合键立即生效 · Esc 取消 · Backspace 清除"));
            }
        } else if let Some(err) = reg_error {
            wrapper = wrapper.child(
                row()
                    .gap(px(6.))
                    .items_center()
                    .child(ico("circle-alert", 13.).text_color(p.warn))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.warn)
                            .child(crate::i18n::message(err)),
                    ),
            );
        }

        wrapper
    }

    fn global_hotkey_row(
        &self,
        c: &Cx,
        kind: crate::platform::HotkeyKind,
        prefix: &str,
    ) -> Div {
        use crate::platform::HotkeyKind;
        use crate::shortcuts::{CaptureTarget, default_global_shortcut};
        let p = colors(c);
        let (toggle_label, toggle_key, enabled, status_id) = match kind {
            HotkeyKind::ToggleWindow => (
                "启用全局唤出 / 隐藏窗口",
                "show_hot",
                self.cfg.show_hot,
                "toggle",
            ),
            HotkeyKind::QuickNote => ("启用快捷速记", "hot", self.cfg.hot, "quick"),
        };
        let current = self.global_shortcut(kind);
        let default_key = Some(default_global_shortcut(kind));
        let reg_error = self.global_hotkey_errors.get(&kind).map(String::as_str);
        let badge = if let Some(_) = reg_error {
            Some((p.warn, "注册失败"))
        } else if enabled && current.is_some() {
            Some((p.accent, "已生效"))
        } else {
            None
        };
        col()
            .gap(px(8.))
            .flex_shrink_0()
            .child(self.toggle_view(c, toggle_label, enabled, C::Toggle(toggle_key)))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        row()
                            .flex_1()
                            .min_w(px(120.))
                            .gap(px(8.))
                            .items_center()
                            .child(caption(c, "快捷键"))
                            .when_some(badge, |b, (color, text)| {
                                b.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(color.opacity(0.14))
                                        .text_size(px(11.))
                                        .text_color(color)
                                        .child(tr(text)),
                                )
                            }),
                    )
                    .child(self.shortcut_recorder_control(
                        c,
                        CaptureTarget::Global(kind),
                        current,
                        default_key,
                        reg_error,
                        format!("shortcut-rec-{prefix}-global-{status_id}"),
                    )),
            )
    }

    fn shortcut_list(&self, c: &Cx) -> Div {
        use crate::platform::HotkeyKind;
        use crate::shortcuts::{
            COMMAND_SPECS, CaptureTarget, ShortcutCategory, ShortcutFilter, default_shortcut,
        };
        let p = colors(c);
        let query = self.field("shortcut_search", c).trim().to_lowercase();
        let query_hyphen = query.replace('+', "-");
        let modified_count = self.modified_shortcut_count();
        let filter_capturing = self
            .shortcut_capture
            .as_ref()
            .is_some_and(|cap| cap.target == CaptureTarget::Filter);

        let global_card = section(c, "全局快捷键").child(
            content(c)
                .gap(px(12.))
                .child(self.global_hotkey_row(c, HotkeyKind::ToggleWindow, "keys"))
                .child(separator(c))
                .child(self.global_hotkey_row(c, HotkeyKind::QuickNote, "keys")),
        );

        let modified_label = if modified_count > 0 {
            format!("{} ({modified_count})", tr("已修改"))
        } else {
            tr("已修改")
        };

        let toolbar = content(c)
            .gap(px(10.))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(150.))
                            .child(self.field_icon("shortcut_search", "search")),
                    )
                    .child(
                        choice(
                            c,
                            "按键筛选",
                            filter_capturing || self.shortcut_key_filter.is_some(),
                            if filter_capturing {
                                C::ShortcutCancelCapture
                            } else {
                                C::ShortcutStartCapture(CaptureTarget::Filter)
                            },
                        )
                        .debug_selector(|| "shortcut-rec-filter".into())
                        .when(filter_capturing, |b| b.track_focus(&self.shortcut_recorder_focus))
                        .on_mouse_down(MouseButton::Left, |_, w, c| {
                            w.prevent_default();
                            c.stop_propagation();
                        }),
                    )
                    .when_some(self.shortcut_key_filter, |b, sc| {
                        b.child(
                            row()
                                .gap(px(4.))
                                .pl(px(6.))
                                .pr(px(2.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(p.accent)
                                .bg(p.wash)
                                .child(Self::keycaps(c, &sc.display_tokens(), true))
                                .child(
                                    action(c, "x", "清除筛选", C::ShortcutClearKeyFilter)
                                        .size(px(24.)),
                                ),
                        )
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .items_center()
                    .child(choice(
                        c,
                        "全部",
                        self.shortcut_filter == ShortcutFilter::All,
                        C::ShortcutSetFilter(ShortcutFilter::All),
                    ))
                    .child(choice(
                        c,
                        "已绑定",
                        self.shortcut_filter == ShortcutFilter::Bound,
                        C::ShortcutSetFilter(ShortcutFilter::Bound),
                    ))
                    .child(choice(
                        c,
                        modified_label,
                        self.shortcut_filter == ShortcutFilter::Modified,
                        C::ShortcutSetFilter(ShortcutFilter::Modified),
                    )),
            )
            .child(
                row()
                    .gap(px(8.))
                    .items_center()
                    .justify_end()
                    .child(
                        caption(
                            c,
                            if filter_capturing {
                                "请按下要筛选的组合键 · Esc 取消"
                            } else {
                                "点击快捷键即可直接按键录制，无需手动输入。"
                            },
                        )
                        .debug_selector(|| "keys-hint".to_string())
                        .w_0()
                        .flex_1()
                        .line_height(px(18.)),
                    )
                    .child(
                        secondary(c, "全部恢复默认", C::ShortcutResetAll)
                            .debug_selector(|| "keys-reset-all".to_string())
                            .when(modified_count == 0, |b| b.opacity(0.6)),
                    ),
            );

        let mut list = col().gap(px(16.)).flex_shrink_0().child(global_card).child(
            section(c, "应用内快捷键")
                .child(toolbar),
        );

        let mut total_visible = 0usize;
        for &cat in ShortcutCategory::ALL {
            let items: Vec<_> = COMMAND_SPECS
                .iter()
                .filter(|m| m.bindable && m.category == cat)
                .filter_map(|meta| {
                    let current = self.effective_shortcut(meta.id);
                    let default_key = default_shortcut(meta.id);
                    let modified = current != default_key;
                    match self.shortcut_filter {
                        ShortcutFilter::All => {}
                        ShortcutFilter::Bound if current.is_none() => return None,
                        ShortcutFilter::Modified if !modified => return None,
                        _ => {}
                    }
                    if let Some(target_key) = self.shortcut_key_filter
                        && current != Some(target_key)
                    {
                        return None;
                    }
                    if !query.is_empty() {
                        let translated = tr(meta.label).to_lowercase();
                        let display = current.map(|s| s.to_display().to_lowercase()).unwrap_or_default();
                        let storage = current.map(|s| s.to_storage()).unwrap_or_default();
                        let matches = meta.label.to_lowercase().contains(&query)
                            || translated.contains(&query)
                            || meta.id.to_lowercase().contains(&query)
                            || display.contains(&query)
                            || storage.contains(&query_hyphen);
                        if !matches {
                            return None;
                        }
                    }
                    Some((meta, current, default_key, modified))
                })
                .collect();
            if items.is_empty() {
                continue;
            }
            total_visible += items.len();
            let mut group_card = card(c).p(px(4.));
            for (idx, (meta, current, default_key, modified)) in items.into_iter().enumerate() {
                if idx > 0 {
                    group_card = group_card.child(separator(c).mx(px(10.)));
                }
                let text = tr(meta.label);
                let capturing_here = self
                    .shortcut_capture
                    .as_ref()
                    .is_some_and(|cap| cap.target == CaptureTarget::InApp(meta.id));
                group_card = group_card.child(
                    row()
                        .id(SharedString::from(format!("hotkey-row-{}", meta.id)))
                        .min_h(px(44.))
                        .px(px(10.))
                        .py(px(6.))
                        .gap(px(10.))
                        .flex_wrap()
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .when(capturing_here, |b| b.bg(p.wash.opacity(0.6)))
                        .when(!capturing_here, |b| b.hover(move |b| b.bg(p.hover.opacity(0.5))))
                        .child(
                            row()
                                .flex_1()
                                .min_w(px(140.))
                                .gap(px(8.))
                                .items_center()
                                .when(modified, |b| {
                                    b.child(
                                        div()
                                            .size(px(6.))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(p.accent),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(13.))
                                        .text_color(p.ink)
                                        .child(text),
                                ),
                        )
                        .child(self.shortcut_recorder_control(
                            c,
                            CaptureTarget::InApp(meta.id),
                            current,
                            default_key,
                            None,
                            format!("shortcut-rec-{}", meta.id),
                        )),
                );
            }
            list = list.child(section(c, cat.label()).child(group_card));
        }

        if total_visible == 0 {
            list = list.child(
                content(c)
                    .items_center()
                    .py(px(24.))
                    .child(caption(c, "未找到匹配的快捷键")),
            );
        }
        list
    }
}
