use super::*;
use gpui_kit::VisualTestContext;

#[gpui_kit::test]
fn deferred_preferences_preserve_zoom_and_unsaved_fields(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "keep this document");
    f.run(cx, Cmd::Zoom(2.));
    f.run(cx, Cmd::Locale("en"));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.fields.contains_key("password"));
        assert!(!d.fields.contains_key("lineheight"));
        assert_eq!(d.field("font_size", c), "18");
        assert_eq!(d.field("root", c), d.cfg.root.display().to_string());
    });
    f.run(cx, Cmd::Settings(1));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            assert_eq!(
                d.field("lineheight", c),
                d.cfg.display.line_height.to_string()
            );
            assert_eq!(d.field("pattern", c), d.cfg.pattern);
            assert!(d.fields.contains_key("password"));
            d.put("username", "unsaved", w, c);
        });
    })
    .unwrap();
    f.run(cx, Cmd::CloseSettings);
    f.run(cx, Cmd::Locale("zh-CN"));
    f.run(cx, Cmd::Settings(5));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.field("username", c), "unsaved");
        assert_eq!(d.field("font_size", c), "18");
        assert_eq!(d.tab().text(c), "keep this document");
    });
}

#[gpui_kit::test]
fn settings_is_one_tab_and_never_a_document(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "200*100.0");
    f.key(cx, "ctrl-a");
    let before = cx.update(|c| f.view.read(c).tab().revision);
    f.key(cx, "ctrl-,");
    f.key(cx, "ctrl-,");
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.panel, Panel::None);
        assert!(d.settings_focus.is_focused(w));
        assert_eq!(d.tabs.len(), 1);
    })
    .unwrap();
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("settings-tab").is_some());
        assert!(ui.debug_bounds("tool-overlay").is_none());
        assert!(ui.debug_bounds("settings-page").unwrap().size.width >= px(1110.));
    }
    for key in ["ctrl-shift-k", "ctrl-d", "ctrl-r", "ctrl-f", "f5", "ctrl-j"] {
        f.key(cx, key);
    }
    f.key(cx, "ctrl-w");
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert!(!d.has_settings());
        assert_eq!(d.tabs.len(), 1);
        assert_eq!(d.tab().revision, before);
        assert_eq!(d.tab().text(c), "200*100.0");
        assert_eq!(d.calculation(c).as_deref(), Some("20000"));
        assert!(d.tab().editor.read(c).focus_handle(c).is_focused(w));
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_cycles_with_notes_and_retains_the_selected_category(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "A");
    f.key(cx, "ctrl-n");
    f.type_in(cx, "B");
    f.run(cx, Cmd::Settings(1));
    f.key(cx, "ctrl-tab");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.in_settings() && d.has_settings());
        assert_eq!(d.tab().text(c), "A");
    });
    f.key(cx, "ctrl-shift-tab");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 1);
    });
    f.key(cx, "ctrl-shift-tab");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "B"));
    f.run(cx, Cmd::Panel(Panel::Tabs));
    f.type_in(cx, &crate::i18n::tr("设置"));
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.panel, Panel::None);
        assert_eq!(d.tabs.len(), 2);
    });
    f.click_control(cx, "close-settings", (629., 25.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.has_settings());
        assert_eq!(d.tab().text(c), "B");
    });
}

#[gpui_kit::test]
fn settings_navigation_and_line_number_switch_apply_to_the_current_note(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "one\n\nthree");
    f.key(cx, "ctrl-b");
    f.click_control(cx, "library-settings", (84., 726.));
    f.click_control(cx, "theme-2", (976., 245.));
    cx.update(|c| assert_eq!(f.view.read(c).cfg.theme, 2));
    f.click_control(cx, "theme-0", (857., 245.));
    f.click_control(cx, "nav-settings-editor", (89., 170.));
    f.click_control(cx, "switch-显示行号", (1046., 172.));
    f.click_control(cx, "document-tab-0", (345., 24.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.in_settings() && d.has_settings() && d.sidebar);
        assert!(!d.tab().s.numbers);
        assert_eq!(d.tab().text(c), "one\n\nthree");
    });
    f.click_control(cx, "settings-tab", (319., 26.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 5);
    });
    f.click_control(cx, "switch-显示行号", (1046., 172.));
    f.key(cx, "escape");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.in_settings() && d.sidebar && d.tab().s.numbers);
    });
}

#[gpui_kit::test]
fn closing_background_notes_and_combos_never_intercepts_tab_switches(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.run(cx, Cmd::New);
    f.run(cx, Cmd::ShowSettings);
    f.run(cx, Cmd::Close(1));
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert!(d.in_settings() && d.settings_focus.is_focused(w));
        assert_eq!(d.tabs.len(), 1);
    })
    .unwrap();
    f.click_control(cx, "theme-picker", (378., 233.));
    f.key(cx, "ctrl-tab");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.in_settings() && d.has_settings() && d.combo_box.is_none());
    });
    f.key(cx, "ctrl-tab");
    f.click_control(cx, "locale-picker", (378., 162.));
    f.key(cx, "ctrl-w");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.has_settings() && d.combo_box.is_none());
        assert_eq!(d.tabs.len(), 1);
    });
}
#[gpui_kit::test]
fn portable_format_controls_allow_selection_and_custom_extensions(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::ShowSettings);
    cx.update(|c| {
        f.view.update(c, |d, c| {
            d.setting_page = 3;
            d.sync_integration(flash_windows::Status {
                loaded: true,
                packaged: false,
                modern_menu: false,
                formats: vec![
                    flash_windows::FormatAssociation {
                        extension: ".txt".into(),
                        group: flash_windows::FormatGroup::Text,
                        registered: true,
                        is_default: true,
                        current_app: "FlashNote".into(),
                    },
                    flash_windows::FormatAssociation {
                        extension: ".md".into(),
                        group: flash_windows::FormatGroup::Markdown,
                        registered: false,
                        is_default: false,
                        current_app: "Notepad".into(),
                    },
                ],
                ..Default::default()
            });
            c.notify();
        });
    });
    f.frame(cx);
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        for id in [
            "portable-formats-hint",
            "open-default-apps",
            "format-apply",
            "format-clear",
            "format-add-custom",
            "portable-menu-note",
        ] {
            assert!(ui.debug_bounds(id).is_some(), "expected {id}");
        }
        assert!(ui.debug_bounds("msix-alias-managed").is_none());
    }
    f.run(cx, Cmd::ToggleFormat(".md".into()));
    f.run(cx, Cmd::ToggleFormat(".txt".into()));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.put("format_custom", "LOG2", w, c);
        });
    })
    .unwrap();
    f.run(cx, Cmd::AddCustomFormat);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.format_dirty);
        assert!(!d.format_draft.contains(".txt"));
        assert!(d.format_draft.contains(".md"));
        assert!(d.format_draft.contains(".log2"));
        assert!(d.format_custom_draft.contains(&".log2".to_owned()));
    });
}

#[gpui_kit::test]
fn msix_mode_shows_managed_formats_menu_and_alias_controls(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::ShowSettings);
    cx.update(|c| {
        f.view.update(c, |d, c| {
            d.setting_page = 3;
            d.sync_integration(flash_windows::Status {
                loaded: true,
                packaged: true,
                modern_menu: true,
                formats: vec![flash_windows::FormatAssociation {
                    extension: ".txt".into(),
                    group: flash_windows::FormatGroup::Text,
                    registered: true,
                    is_default: true,
                    current_app: "FlashNote".into(),
                }],
                ..Default::default()
            });
            c.notify();
        });
    });
    f.frame(cx);
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        for id in [
            "msix-formats-hint",
            "open-default-apps",
            "msix-menu-managed",
            "msix-alias-managed",
        ] {
            assert!(ui.debug_bounds(id).is_some(), "expected {id}");
        }
        for id in [
            "portable-formats-hint",
            "format-apply",
            "format-clear",
            "format-add-custom",
            "portable-menu-note",
        ] {
            assert!(ui.debug_bounds(id).is_none(), "unexpected {id}");
        }
    }
}

#[gpui_kit::test]
fn background_settings_show_startup_states_and_hints(cx: &mut TestAppContext) {
    use flash_windows::StartupState;
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(7));
    for (state, expected_id) in [
        (StartupState::Disabled, None),
        (StartupState::Enabled, None),
        (
            StartupState::DisabledByUser,
            Some("startup-disabled-by-user"),
        ),
        (
            StartupState::DisabledByPolicy,
            Some("startup-disabled-by-policy"),
        ),
        (
            StartupState::EnabledByPolicy,
            Some("startup-enabled-by-policy"),
        ),
        (
            StartupState::OtherPath(r"D:\Old\FlashNote.exe".into()),
            Some("startup-other-path"),
        ),
    ] {
        cx.update(|c| {
            f.view.update(c, |d, c| {
                d.startup = Some(state);
                c.notify();
            });
        });
        f.frame(cx);
        if cfg!(debug_assertions) {
            let mut ui = VisualTestContext::from_window(f.window.into(), cx);
            assert!(ui.debug_bounds("switch-开机静默启动").is_some());
            for id in [
                "startup-disabled-by-user",
                "startup-disabled-by-policy",
                "startup-enabled-by-policy",
                "startup-other-path",
            ] {
                assert_eq!(
                    ui.debug_bounds(id).is_some(),
                    expected_id == Some(id),
                    "{id}"
                );
            }
        }
    }
}

#[gpui_kit::test]
fn about_settings_page_shows_version_and_directories_without_save_button(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(8));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 8);
    });
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("nav-settings-about").is_some());
    }
    f.run(cx, Cmd::CloseSettings);
    cx.update(|c| assert!(!f.view.read(c).has_settings()));
}

#[gpui_kit::test]
fn font_pickers_filter_and_update_config_while_preserving_missing_portable_font(
    cx: &mut TestAppContext,
) {
    let f = Fixture::start(cx);
    cx.update(|c| {
        f.view.update(c, |d, _| {
            d.system_fonts = std::sync::Arc::new(vec![
                crate::platform::SystemFont {
                    name: "Consolas".into(),
                    aliases: vec![],
                    monospace: true,
                },
                crate::platform::SystemFont {
                    name: "Microsoft YaHei UI".into(),
                    aliases: vec!["微软雅黑 UI".into()],
                    monospace: false,
                },
                crate::platform::SystemFont {
                    name: "Cascadia Mono".into(),
                    aliases: vec![],
                    monospace: true,
                },
            ]);
            d.cfg.code_font = "Portable Missing Mono".into();
        });
    });
    f.run(cx, Cmd::Settings(0));
    f.click_control(cx, "font-picker", (0., 0.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.combo_box.as_ref().map(|b| b.id), Some("font-picker"));
    });
    // Search by Chinese alias and select with Enter.
    f.type_in(cx, "微软雅黑");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.combo_box.is_none());
        assert_eq!(d.cfg.font, "Microsoft YaHei UI");
    });
    // Missing portable font stays visible and is never overwritten on Apply.
    f.run(cx, Cmd::Apply);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.cfg.code_font, "Portable Missing Mono");
    });
    f.click_control(cx, "codefont-picker", (0., 0.));
    f.type_in(cx, "Consolas");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.cfg.code_font, "Consolas");
    });
}
