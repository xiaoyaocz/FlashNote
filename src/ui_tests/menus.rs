//! Exercise the real editor event path in an isolated GPUI test window.
use super::*;
use gpui_kit::{Bounds, MouseButton, Pixels, VisualTestContext};

fn menu_bounds(f: &Fixture, cx: &mut TestAppContext, id: &'static str) -> Option<Bounds<Pixels>> {
    VisualTestContext::from_window(f.window.into(), cx).debug_bounds(id)
}

fn context(f: &Fixture, cx: &mut TestAppContext) {
    let bounds = cx.update(|c| f.view.read(c).tab().editor.read(c).input_bounds());
    let x = f32::from(bounds.right()) - 28.;
    let y = f32::from(bounds.bottom()) - 35.;
    f.click_at(cx, x, y, MouseButton::Right);
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::EditorMenu));
}

/// GPUI draws glyph selection paths only when has_selection_focus is true.
/// Check the next frame as well, after the new focus path has been committed.
fn highlighted(f: &Fixture, cx: &mut TestAppContext, expected: &str) {
    f.frame(cx);
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        let editor = d.tab().editor.read(c);
        assert_eq!(d.tab().selection(c), expected);
        assert!(
            editor.has_selection_focus(w, c),
            "highlight lost in {:?}",
            d.panel
        );
        assert!(
            !editor.focus_handle(c).is_focused(w),
            "editor retained input focus"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn wrapped_markdown_selection_stays_painted_under_menu_and_chat(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 640.);
    f.run(cx, Cmd::Toggle("ai"));
    f.run(cx, Cmd::Language("markdown".into()));
    let source = format!("# 标题\n\n**{}**\n第三行", "应保留折行高亮 ".repeat(8));
    f.type_in(cx, &source);
    f.key(cx, "ctrl-a");
    cx.update(|c| assert!(f.view.read(c).tab().s.wrap));
    context(&f, cx);
    highlighted(&f, cx, &source);
    f.type_in(cx, "x汉");
    f.key(cx, "ctrl-z");
    f.key(cx, "end");
    f.key(cx, "right");
    highlighted(&f, cx, &source);
    f.key(cx, "home");
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::AI));
    highlighted(&f, cx, &source);
    f.type_in(cx, "draft");
    highlighted(&f, cx, &source);
    f.run(cx, Cmd::AIHistory);
    highlighted(&f, cx, &source);
    f.run(cx, Cmd::AICheckDelete(Some(0)));
    highlighted(&f, cx, &source);
    f.run(cx, Cmd::AIHistory);
    highlighted(&f, cx, &source);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.field("instruction", c), "draft");
        assert_eq!(d.tab().text(c), source);
    });
    f.key(cx, "escape");
    cx.update_window(f.window.into(), |_, w, c| {
        assert!(
            f.view
                .read(c)
                .tab()
                .editor
                .read(c)
                .focus_handle(c)
                .is_focused(w)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn save_and_overflow_use_anchored_menus_without_losing_selection(cx: &mut TestAppContext) {
    if !cfg!(debug_assertions) {
        return;
    }
    let f = Fixture::start(cx);
    f.type_in(cx, "keep me");
    f.key(cx, "ctrl-a");
    for trigger in ["save-options", "more-commands"] {
        let button = menu_bounds(&f, cx, trigger).unwrap();
        f.click_control(cx, trigger, (0., 0.));
        let panel = menu_bounds(&f, cx, "fluent-menu").unwrap();
        assert!(
            panel.top() >= button.bottom() && panel.bottom() < px(750.),
            "{panel:?} {button:?}"
        );
        let aligned = if trigger == "save-options" {
            panel.left() - button.left()
        } else {
            panel.right() - button.right()
        };
        assert!(aligned.abs() < px(2.), "{panel:?} {button:?}");
        highlighted(&f, cx, "keep me");
        f.type_in(cx, "Z");
        f.key(cx, "home");
        cx.update(|c| {
            let d = f.view.read(c);
            assert_eq!(d.panel, Panel::Flyout);
            assert_eq!(d.tab().text(c), "keep me");
            if trigger == "save-options" {
                assert!(matches!(d.selected_menu_command(c), Some(Cmd::SaveAs)));
            } else {
                assert!(matches!(
                    d.selected_menu_command(c),
                    Some(Cmd::Panel(Panel::Commands))
                ));
            }
        });
        if trigger == "more-commands" {
            f.key(cx, "enter");
            f.type_in(cx, "Ctrl+F");
            highlighted(&f, cx, "keep me");
            cx.update(|c| assert_eq!(f.view.read(c).field("command", c), "Ctrl+F"));
        }
        f.key(cx, "escape");
        cx.update(|c| assert!(f.view.read(c).action_menu.is_none()));
    }
}

#[gpui_kit::test]
fn narrow_more_menu_stays_visible_and_toggles_line_numbers(cx: &mut TestAppContext) {
    if !cfg!(debug_assertions) {
        return;
    }
    let f = Fixture::at_width(cx, 480.);
    if cx.update(|c| !f.view.read(c).sidebar) {
        f.key(cx, "ctrl-b");
    }
    let before = cx.update(|c| f.view.read(c).cfg.line_numbers);
    f.click_control(cx, "more-commands", (0., 0.));
    let menu = menu_bounds(&f, cx, "fluent-menu").unwrap();
    assert!(menu.left() >= px(0.) && menu.right() <= px(480.) && menu.bottom() < px(750.));
    f.key(cx, "end");
    cx.update(|c| {
        assert!(matches!(
            f.view.read(c).selected_menu_command(c),
            Some(Cmd::Exit)
        ))
    });
    f.key(cx, "up");
    cx.update(|c| {
        assert!(matches!(
            f.view.read(c).selected_menu_command(c),
            Some(Cmd::Import)
        ))
    });
    f.key(cx, "home");
    f.click_control(cx, "menu-items-1", (0., 0.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_ne!(d.cfg.line_numbers, before);
        assert_eq!(d.panel, Panel::None);
    });
}

#[gpui_kit::test]
fn note_menu_targets_its_row_and_dismisses_on_outside_click(cx: &mut TestAppContext) {
    if !cfg!(debug_assertions) {
        return;
    }
    let f = Fixture::start(cx);
    f.type_in(cx, "saved note");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().saving && !d.notes.is_empty());
    if cx.update(|c| !f.view.read(c).sidebar) {
        f.key(cx, "ctrl-b");
    }
    f.click_control(cx, "note-options", (0., 0.));
    f.key(cx, "down");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(matches!(d.selected_menu_command(c), Some(Cmd::Star(id)) if id == d.notes[0].id));
    });
    f.key(cx, "enter");
    f.wait_for(cx, |d| d.notes.iter().any(|n| n.pinned));
    f.click_control(cx, "note-options", (0., 0.));
    f.key(cx, "end");
    cx.update(|c| {
        assert!(matches!(
            f.view.read(c).selected_menu_command(c),
            Some(Cmd::Trash(_))
        ))
    });
    f.click_at(cx, 850., 430., MouseButton::Left);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert!(d.action_menu.is_none());
        assert_eq!(d.tab().text(c), "saved note");
    });
}

#[gpui_kit::test]
fn sidebar_right_click_opens_extended_note_menu_and_renames_closed_note(cx: &mut TestAppContext) {
    if !cfg!(debug_assertions) {
        return;
    }
    let f = Fixture::start(cx);
    f.type_in(cx, "alpha note");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().saving && !d.notes.is_empty());
    let (note_id, note_path) = cx.update(|c| {
        let n = &f.view.read(c).notes[0];
        (n.id.clone(), n.path.clone())
    });
    if cx.update(|c| !f.view.read(c).sidebar) {
        f.key(cx, "ctrl-b");
    }
    f.click_control(cx, "library-note", (0., 0.));
    let row_center = {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        ui.debug_bounds("library-note").unwrap().center()
    };
    f.click_at(
        cx,
        f32::from(row_center.x),
        f32::from(row_center.y),
        MouseButton::Right,
    );
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Flyout);
        assert!(d.action_menu.is_some());
    });
    {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        for name in [
            "menu-items-0",
            "menu-items-1",
            "menu-items-2",
            "menu-items-3",
            "menu-items-4",
            "menu-items-5",
        ] {
            assert!(ui.debug_bounds(name).is_some(), "missing {name}");
        }
        assert!(ui.debug_bounds("menu-items-6").is_none());
    }
    // Check CopyNotePath normalizes path separators.
    f.run(cx, Cmd::CopyNotePath(note_path.clone()));
    cx.update(|c| {
        let copied = c.read_from_clipboard().and_then(|i| i.text()).unwrap();
        if cfg!(windows) {
            assert!(!copied.contains('/'));
        }
        assert!(copied.ends_with(note_path.file_name().unwrap().to_str().unwrap()));
    });
    // Close the note tab, then rename it via NameNote + RenameNote while closed.
    f.run(cx, Cmd::Close(0));
    f.wait_for(cx, |d| d.tabs.len() == 1 && d.tab().path().is_none());
    f.run(cx, Cmd::NameNote(note_id.clone()));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            assert_eq!(d.panel, Panel::Prompt);
            d.put("value", "renamed-closed.txt", w, c);
            d.run(Cmd::RenameNote(note_id.clone()), w, c);
        });
    })
    .unwrap();
    f.wait_for(cx, |d| {
        d.notes.iter().any(|n| {
            n.path
                .file_name()
                .is_some_and(|f| f == "renamed-closed.txt")
        })
    });
}

#[gpui_kit::test]
fn moving_diagonally_keeps_the_open_submenu_and_hover_can_switch_it(cx: &mut TestAppContext) {
    if !cfg!(debug_assertions) {
        return;
    }
    let f = Fixture::start(cx);
    f.key(cx, "ctrl-shift-p");
    let hover = |cx: &mut TestAppContext, id| {
        let point = menu_bounds(&f, cx, id).unwrap().center();
        VisualTestContext::from_window(f.window.into(), cx).simulate_mouse_move(
            point,
            None,
            Default::default(),
        );
        f.frame(cx);
    };
    hover(cx, "menu-items-0");
    hover(cx, "menu-items-1");
    hover(cx, "submenu-items-2");
    cx.executor().advance_clock(Duration::from_millis(200));
    f.frame(cx);
    cx.update(|c| assert_eq!(f.view.read(c).popup_cursor, Some(0)));
    hover(cx, "menu-items-2");
    cx.executor().advance_clock(Duration::from_millis(200));
    f.frame(cx);
    cx.update(|c| assert_eq!(f.view.read(c).popup_cursor, Some(2)));
    f.click_control(cx, "submenu-items-0", (0., 0.));
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::Find));
}

#[gpui_kit::test]
fn every_command_group_fits_the_narrow_docked_layout(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    if cx.update(|c| !f.view.read(c).sidebar) {
        f.key(cx, "ctrl-b");
    }
    f.key(cx, "ctrl-shift-p");
    for _ in 0..10 {
        f.key(cx, "right");
        cx.update(|c| assert_eq!(f.view.read(c).menu_branch.len(), 1));
        if cfg!(debug_assertions) {
            let sub = menu_bounds(&f, cx, "fluent-submenu").unwrap();
            assert!(
                sub.left() >= px(0.)
                    && sub.top() >= px(0.)
                    && sub.right() <= px(480.)
                    && sub.bottom() <= px(750.),
                "{sub:?}"
            );
            assert!(menu_bounds(&f, cx, "submenu-items-0").is_some());
        }
        f.key(cx, "left");
        f.key(cx, "down");
    }
    f.key(cx, "escape");
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
}

#[gpui_kit::test]
fn main_menu_opens_settings_and_ai_directly_while_search_reaches_subpages(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.key(cx, "ctrl-shift-p");
    // Root has 10 groups (0..=9), AI (10), Settings (11), Help (12), Exit (13).
    for _ in 0..11 {
        f.key(cx, "down");
    }
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.menu_branch.is_empty());
        assert!(matches!(
            d.selected_menu_command(c),
            Some(Cmd::ShowSettings)
        ));
    });
    // Pressing right on a direct command must not open a submenu.
    f.key(cx, "right");
    cx.update(|c| assert!(f.view.read(c).menu_branch.is_empty()));
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.panel, Panel::None);
    });
    f.run(cx, Cmd::CloseSettings);

    // AI Assistant is also a direct top-level item in the main menu.
    f.key(cx, "ctrl-shift-p");
    for _ in 0..10 {
        f.key(cx, "down");
    }
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(matches!(d.selected_menu_command(c), Some(Cmd::AI(false))));
    });
    f.key(cx, "right");
    cx.update(|c| assert!(f.view.read(c).menu_branch.is_empty()));
    f.key(cx, "escape");

    // Searching still jumps straight to settings subpages.
    f.key(cx, "ctrl-shift-p");
    f.type_in(cx, "WebDAV");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 1);
    });
    f.run(cx, Cmd::CloseSettings);

    f.key(cx, "ctrl-shift-p");
    f.type_in(cx, "键盘快捷键");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert_eq!(d.setting_page, 4);
    });
}

#[gpui_kit::test]
fn hamburger_opens_cascade_and_keyboard_runs_a_file_command(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.type_in(cx, "original");
    if cfg!(debug_assertions) {
        f.click_control(cx, "main-menu-trigger", (24., 68.));
        assert!(menu_bounds(&f, cx, "tool-overlay").is_none());
        let root = menu_bounds(&f, cx, "fluent-menu").unwrap();
        assert!(root.top() >= menu_bounds(&f, cx, "command-bar").unwrap().bottom());
        assert!(root.left() >= px(0.) && root.right() <= px(480.));
    } else {
        f.key(cx, "ctrl-shift-p");
    }
    f.key(cx, "right");
    if cfg!(debug_assertions) {
        let sub = menu_bounds(&f, cx, "fluent-submenu").unwrap();
        assert!(sub.right() <= px(480.) && sub.bottom() <= px(750.) && sub.left() >= px(0.));
    }
    f.key(cx, "escape");
    cx.update(|c| {
        assert_eq!(f.view.read(c).panel, Panel::Commands);
        assert!(f.view.read(c).menu_branch.is_empty());
    });
    f.key(cx, "right");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert_eq!(d.tabs.len(), 2);
        assert_eq!(d.tabs[0].text(c), "original");
    });
}

#[gpui_kit::test]
fn command_search_works_after_opening_a_submenu(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "untouched");
    f.key(cx, "ctrl-shift-p");
    f.key(cx, "right");
    f.type_in(cx, "Ctrl+F");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.menu_branch.is_empty());
        assert_eq!(d.field("command", c), "Ctrl+F");
    });
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Find);
        assert_eq!(d.tab().text(c), "untouched");
    });
    f.key(cx, "escape");
    f.key(cx, "ctrl-shift-p");
    f.type_in(cx, "no such action");
    f.key(cx, "down");
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::Commands));
    f.click_at(cx, 1000., 340., MouseButton::Left);
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
}

#[gpui_kit::test]
fn editor_right_click_preserves_selection_and_clipboard_actions(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "选中文本 🤍");
    f.key(cx, "ctrl-a");
    context(&f, cx);
    highlighted(&f, cx, "选中文本 🤍");
    if cfg!(debug_assertions) {
        assert!(
            menu_bounds(&f, cx, "menu-items-7").is_none(),
            "AI starts disabled"
        );
        f.click_control(cx, "menu-items-2", (0., 0.));
    } else {
        f.key(cx, "down");
        f.key(cx, "down");
        f.key(cx, "down");
        f.key(cx, "enter");
    }
    cx.update(|c| assert!(f.view.read(c).tab().text(c).is_empty()));
    context(&f, cx);
    f.key(cx, "down");
    f.key(cx, "down");
    f.key(cx, "down"); // Cut and Copy are disabled with no selection.
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "选中文本 🤍"));
    context(&f, cx);
    f.key(cx, "home");
    f.key(cx, "enter");
    cx.update(|c| assert!(f.view.read(c).tab().text(c).is_empty()));
    context(&f, cx);
    f.key(cx, "home");
    f.key(cx, "down");
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "选中文本 🤍"));
}

#[gpui_kit::test]
fn language_menu_preserves_selection_and_routes_quick_actions(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.type_in(cx, "sample");
    f.key(cx, "ctrl-a");
    f.run(cx, Cmd::Toggle("ai"));
    context(&f, cx);
    if cfg!(debug_assertions) {
        f.click_control(cx, "menu-items-7", (0., 0.));
        let sub = menu_bounds(&f, cx, "fluent-submenu").unwrap();
        assert!(sub.left() >= px(0.) && sub.right() <= px(480.) && sub.bottom() < px(750.));
        f.click_control(cx, "submenu-items-2", (0., 0.));
        let langs = menu_bounds(&f, cx, "translation-menu").unwrap();
        assert!(langs.left() >= px(0.) && langs.right() <= px(480.) && langs.bottom() < px(750.));
        assert!(menu_bounds(&f, cx, "language-items-11").is_some());
    } else {
        f.key(cx, "up");
        f.key(cx, "right");
        f.key(cx, "down");
        f.key(cx, "down");
        f.key(cx, "right");
    }
    let selected = |cx: &mut TestAppContext| cx.update(|c| f.view.read(c).selected_menu_command(c));
    f.key(cx, "down");
    f.key(cx, "down");
    assert!(matches!(
        selected(cx),
        Some(Cmd::AIQuick("翻译成英语，保留段落和格式，只输出译文"))
    ));
    f.key(cx, "end");
    assert!(matches!(
        selected(cx),
        Some(Cmd::AIQuick("翻译成阿拉伯语，保留段落和格式，只输出译文"))
    ));
    f.key(cx, "escape");
    cx.update(|c| assert_eq!(f.view.read(c).menu_branch.len(), 1));
    f.key(cx, "right");
    cx.update(|c| assert_eq!(f.view.read(c).menu_branch.len(), 2));
    f.key(cx, "left");
    for prefix in [
        "润色",
        "纠正",
        "精简",
        "改写",
        "简明总结",
        "提取待办",
        "改为正式",
        "改为自然",
        "解释",
    ] {
        f.key(cx, "down");
        assert!(
            matches!(selected(cx), Some(Cmd::AIQuick(s)) if s.starts_with(prefix)),
            "{prefix}"
        );
    }
    f.key(cx, "home");
    assert!(matches!(selected(cx), Some(Cmd::AI(false))));
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::AI);
        assert_eq!(d.tab().text(c), "sample");
        assert_eq!(&*d.assistant.original, "sample");
        assert!(!d.assistant.busy && d.assistant.history.is_empty());
        assert!(d.tabs.iter().all(|t| t.quick_ai.is_none()));
    });
}

#[gpui_kit::test]
fn read_only_and_empty_selections_skip_all_quick_actions(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "do not send");
    f.run(cx, Cmd::Toggle("ai"));
    for readonly in [false, true] {
        if readonly {
            f.key(cx, "ctrl-a");
            f.run(cx, Cmd::Toggle("readonly"));
        }
        context(&f, cx);
        f.key(cx, "end");
        f.key(cx, "right");
        f.key(cx, "end");
        cx.update(|c| {
            assert!(matches!(
                f.view.read(c).selected_menu_command(c),
                Some(Cmd::AI(true))
            ))
        });
        f.key(cx, "down");
        cx.update(|c| {
            let d = f.view.read(c);
            assert!(matches!(d.selected_menu_command(c), Some(Cmd::AI(false))));
            assert_eq!(d.tab().text(c), "do not send");
            assert!(d.tabs.iter().all(|t| t.quick_ai.is_none()));
        });
        f.key(cx, "escape");
        f.key(cx, "escape");
    }
}

#[gpui_kit::test]
fn paged_text_allows_agent_selection_but_no_direct_actions(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("large-menu.txt");
    std::fs::write(
        &path,
        "abc\n".repeat(crate::reader::LIGHT_LIMIT as usize / 4 + 1),
    )
    .unwrap();
    f.run(cx, Cmd::Toggle("ai"));
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| d.tab().big.is_some());
    f.run(cx, Cmd::LargeNotice(true));
    cx.update(|c| {
        let editor = f.view.read(c).tab().editor.clone();
        editor.update(c, |e, c| e.set_selected_range(0..1, c));
    });
    f.frame(cx);
    context(&f, cx);
    f.key(cx, "end");
    f.key(cx, "right");
    f.key(cx, "end");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().selection(c), "a");
        assert_eq!(d.menu_branch.len(), 1);
        assert!(matches!(d.selected_menu_command(c), Some(Cmd::AI(false))));
        assert!(d.tabs.iter().all(|t| t.quick_ai.is_none()));
    });
}

#[gpui_kit::test]
fn toolbar_ai_is_icon_only_and_settings_remain_accessible(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    if cfg!(debug_assertions) {
        let icon = menu_bounds(&f, cx, "toolbar-ai").unwrap();
        assert_eq!(icon.size.width, px(34.));
        assert!(menu_bounds(&f, cx, "open-settings").is_none());
    }
    f.key(cx, "ctrl-,");
    cx.update(|c| assert!(f.view.read(c).in_settings()));
}

#[gpui_kit::test]
fn keyboard_menu_selects_and_copies_without_altering_a_read_only_tab(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "123*456");
    f.run(cx, Cmd::Toggle("readonly"));
    f.key(cx, "shift-f10");
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::EditorMenu));
    f.key(cx, "down"); // Read-only with no selection leaves Select all and Find enabled.
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).tab().selection(c), "123*456"));
    context(&f, cx);
    f.key(cx, "down");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().text(c), "123*456");
        assert!(d.tab().s.readonly);
        assert_eq!(d.panel, Panel::None);
        assert_eq!(
            c.read_from_clipboard().unwrap().text().as_deref(),
            Some("123*456")
        );
    });
}

#[gpui_kit::test]
fn tab_list_opens_as_anchored_dropdown_menu_with_search_pin_and_close(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "Alpha");
    f.run(cx, Cmd::New);
    f.type_in(cx, "Beta");
    f.run(cx, Cmd::New);
    f.type_in(cx, "Gamma");
    f.key(cx, "ctrl-a");

    f.click_control(cx, "tab-list-menu", (0., 0.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Tabs);
        assert_eq!(d.active, 2);
    });
    if cfg!(debug_assertions) {
        let trigger = menu_bounds(&f, cx, "tab-list-menu").unwrap();
        let pane = menu_bounds(&f, cx, "fluent-menu").unwrap();
        assert!(menu_bounds(&f, cx, "tool-overlay").is_none());
        assert!(
            pane.top() >= trigger.bottom()
                && (pane.right() - trigger.right()).abs() < px(2.)
                && pane.size.height < px(220.),
            "{pane:?} {trigger:?}"
        );
    }
    highlighted(&f, cx, "Gamma");

    f.key(cx, "up");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert_eq!(d.active, 1);
    });

    f.click_control(cx, "tab-list-menu", (0., 0.));
    f.click_control(cx, "tab-menu-pin-0", (0., 0.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Tabs);
        assert!(d.tabs[0].s.pin);
    });

    f.click_control(cx, "tab-menu-close-2", (0., 0.));
    f.wait_for(cx, |d| d.tabs.len() == 2);
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Tabs);
        assert!(d.fields["tabs"].read(c).focus_handle(c).is_focused(w));
    })
    .unwrap();

    let target = cx.update(|c| f.view.read(c).tabs[0].title.clone());
    f.type_in(cx, &target);
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert_eq!(d.active, 0);
    });

    f.click_control(cx, "tab-list-menu", (0., 0.));
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::Tabs));
    f.click_at(cx, 500., 450., MouseButton::Left);
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
}
