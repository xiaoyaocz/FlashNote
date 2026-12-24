//! The library owns the left column from the title bar to the window bottom.
//! Check rendered hit boxes as well as command state, including at minimum width.
use super::*;
use gpui_kit::{Bounds, Pixels, VisualTestContext};

fn bounds(f: &Fixture, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    VisualTestContext::from_window(f.window.into(), cx)
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
}

fn assert_docked(f: &Fixture, cx: &mut TestAppContext, width: f32, settings: bool) {
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.sidebar && d.cfg.show_sidebar);
        assert_eq!(d.in_settings(), settings);
    });
    if !cfg!(debug_assertions) {
        return;
    }

    let dock = bounds(f, cx, "library-dock");
    let settings_link = bounds(f, cx, "library-settings");
    assert!(
        settings_link.left() - dock.left() <= px(14.)
            && dock.right() - settings_link.right() <= px(10.)
    );
    let heading = bounds(f, cx, "library-heading");
    let tabs = bounds(f, cx, "workspace-tabs");
    let active = bounds(
        f,
        cx,
        if settings {
            "settings-tab"
        } else {
            "document-tab-0"
        },
    );
    assert!(dock.size.width >= px(190.) && dock.size.width <= px(width - 260.));
    assert!((heading.left() - dock.left()).abs() <= px(2.));
    assert!((heading.right() - dock.right()).abs() <= px(5.));
    assert!(heading.size.height >= px(28.) && heading.bottom() <= dock.top() + px(1.));
    let icon = bounds(f, cx, "library-brand-icon");
    let name = bounds(f, cx, "library-brand");
    let folder = bounds(f, cx, "library-folder");
    let new = bounds(f, cx, "library-new");
    let toggle = bounds(f, cx, "library-toggle");
    assert_eq!(icon.size.width, icon.size.height);
    assert_eq!(icon.size.width, px(16.));
    assert!(icon.left() >= heading.left() && name.size.width >= px(68.));
    assert_eq!(name.left() - icon.right(), px(8.));
    assert!((icon.center().y - name.center().y).abs() <= px(1.));
    assert!(name.right() <= folder.left() && folder.right() <= new.left());
    assert!(new.right() <= toggle.left() && toggle.right() <= heading.right());
    for action in [folder, new, toggle] {
        assert!(action.size.width >= px(28.));
    }
    let plus = bounds(f, cx, "add-tab");
    let menu = bounds(f, cx, "tab-list-menu");
    assert!(
        tabs.left() >= heading.right() - px(1.)
            && tabs.right() <= plus.left() + px(1.)
            && plus.right() <= menu.left()
            && menu.right() <= px(width - 102.),
        "{heading:?} {tabs:?} {plus:?} {menu:?}"
    );
    assert!(tabs.bottom() <= dock.top() + px(1.));
    // A narrow strip may scroll or clip tab labels, but the active tab must
    // still have a visible and clickable portion.
    let visible = active.right().min(tabs.right()) - active.left().max(tabs.left());
    assert!(
        visible >= px(20.),
        "active tab {active:?} outside strip {tabs:?}"
    );

    let page = bounds(
        f,
        cx,
        if settings {
            "settings-page"
        } else {
            "command-bar"
        },
    );
    assert!(page.left() >= dock.right() && page.left() <= dock.right() + px(20.));
    assert!(page.size.width >= px(250.) && page.right() <= px(width));
    if settings {
        assert!(page.size.height >= px(600.));
    } else {
        let status = bounds(f, cx, "status-bar");
        let editor = cx.update(|c| f.view.read(c).tab().editor.read(c).input_bounds());
        assert!((status.left() - page.left()).abs() <= px(2.));
        assert!((status.right() - page.right()).abs() <= px(2.));
        assert!(editor.left() >= page.left() && editor.right() <= page.right() + px(1.));
        assert!(editor.top() >= page.bottom() && editor.bottom() <= status.top() + px(1.));
    }
}

fn check_workspace(cx: &mut TestAppContext, width: f32) {
    let f = Fixture::at_width(cx, width);
    f.type_in(cx, "记事本");
    if cx.update(|c| f.view.read(c).sidebar) {
        f.key(cx, "ctrl-b");
    }
    let full = cx.update(|c| f.view.read(c).tab().editor.read(c).input_bounds());
    let tabs = cfg!(debug_assertions).then(|| bounds(&f, cx, "workspace-tabs"));
    f.key(cx, "ctrl-b");
    assert_docked(&f, cx, width, false);
    if let Some(tabs) = tabs {
        assert!(bounds(&f, cx, "workspace-tabs").left() > tabs.left() + px(100.));
    }
    let docked = cx.update(|c| f.view.read(c).tab().editor.read(c).input_bounds());
    assert!(docked.left() > full.left() + px(150.) && docked.size.width >= px(190.));
    f.key(cx, "escape");
    f.key(cx, "ctrl-,");
    assert_docked(&f, cx, width, true);
    let page = cfg!(debug_assertions).then(|| bounds(&f, cx, "settings-page"));
    f.key(cx, "ctrl-b");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings() && !d.sidebar);
    });
    if let Some(page) = page {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("library-brand-icon").is_none());
        assert!(ui.debug_bounds("library-brand").is_none());
        let expanded = bounds(&f, cx, "settings-page");
        assert!(expanded.left() + px(150.) < page.left());
        assert!(expanded.size.width > page.size.width + px(150.));
    }
    f.key(cx, "ctrl-b");
    assert_docked(&f, cx, width, true);
    if width > 800. {
        f.click_control(cx, "document-tab-0", (348., 24.));
    } else {
        f.key(cx, "ctrl-tab");
    }
    assert_docked(&f, cx, width, false);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.has_settings());
        assert_eq!(d.tab().text(c), "记事本");
        assert_eq!(d.tab().editor.read(c).input_bounds(), docked);
    });
    f.key(cx, "ctrl-b");
    cx.update(|c| assert_eq!(f.view.read(c).tab().editor.read(c).input_bounds(), full));
}

#[gpui_kit::test]
fn tabs_and_settings_follow_the_library_column(cx: &mut TestAppContext) {
    check_workspace(cx, 1120.);
}

#[gpui_kit::test]
fn narrow_window_keeps_active_tabs_and_editor_accessible(cx: &mut TestAppContext) {
    check_workspace(cx, 480.);
}

#[gpui_kit::test]
fn compact_library_brand_leaves_the_new_and_toggle_buttons_clickable(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.click_control(cx, "library-toggle", (25., 23.));
    for (locale, theme) in [("en", 2), ("zh-TW", 3), ("zh-CN", 1)] {
        f.run(cx, Cmd::Locale(locale));
        f.run(cx, Cmd::Theme(theme));
        assert_docked(&f, cx, 480., false);
    }
    f.click_control(cx, "library-new", (145., 23.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.len(), 2);
        assert_eq!(d.active, 1);
        assert!(d.sidebar);
    });
    f.click_control(cx, "library-toggle", (173., 23.));
    cx.update(|c| assert!(!f.view.read(c).sidebar));
}

#[gpui_kit::test]
fn overflowing_strip_reveals_the_selected_tab_and_close_button(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    for _ in 0..6 {
        f.run(cx, Cmd::New);
    }
    f.run(cx, Cmd::ShowSettings);
    f.click_control(cx, "library-toggle", (25., 23.));
    if cfg!(debug_assertions) {
        let strip = bounds(&f, cx, "workspace-tabs");
        let close = bounds(&f, cx, "close-settings");
        assert!(
            close.left() >= strip.left() && close.right() <= strip.right(),
            "{close:?} {strip:?}"
        );
    }
    f.click_control(cx, "close-settings", (296., 22.));
    f.run(cx, Cmd::Tab(0));
    assert_docked(&f, cx, 480., false);
    f.run(cx, Cmd::Tab(6));
    if cfg!(debug_assertions) {
        let strip = bounds(&f, cx, "workspace-tabs");
        let last = bounds(&f, cx, "document-tab-6");
        assert!(
            last.left() >= strip.left() - px(1.) && last.right() <= strip.right() + px(1.),
            "{last:?} in {strip:?}"
        );
    }
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.active, 6);
        assert!(!d.has_settings());
    });
}

#[gpui_kit::test]
fn dock_groups_can_fold_without_hiding_search_results(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "Foldable");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| {
        !d.tab().dirty && !d.tab().saving && d.notes.len() == 1
    });
    f.run(cx, Cmd::QuickFind);
    f.click_control(cx, "note-group", (70., 283.));
    cx.update(|c| assert_eq!(f.view.read(c).presentation.folded_note_groups.len(), 1));
    f.run(cx, Cmd::QuickFind);
    f.type_in(cx, "Foldable");
    f.wait_for(cx, |d| d.notes.len() == 1);
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("note-group").is_none());
        assert!(ui.debug_bounds("library-note").is_some());
    }
    f.key(cx, "ctrl-a");
    f.key(cx, "backspace");
    f.click_control(cx, "note-group", (70., 283.));
    cx.update(|c| assert!(f.view.read(c).presentation.folded_note_groups.is_empty()));
}

#[gpui_kit::test]
fn sidebar_navigation_lists_my_notes_recent_starred_and_trash(cx: &mut TestAppContext) {
    use crate::commands::{LIBRARY_NOTES, LIBRARY_RECENT, LIBRARY_STARRED, LIBRARY_TRASH};

    let f = Fixture::start(cx);
    f.type_in(cx, "Archived still visible");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| {
        !d.tab().dirty && !d.tab().saving && d.notes.len() == 1
    });
    f.run(cx, Cmd::QuickFind);

    if cfg!(debug_assertions) {
        let cat0 = bounds(&f, cx, "library-category-0");
        let cat1 = bounds(&f, cx, "library-category-1");
        let cat2 = bounds(&f, cx, "library-category-2");
        let cat3 = bounds(&f, cx, "library-category-3");
        assert!(cat0.bottom() < cat1.top(), "{cat0:?} {cat1:?}");
        assert!(cat1.bottom() < cat2.top(), "{cat1:?} {cat2:?}");
        assert!(cat2.bottom() < cat3.top(), "{cat2:?} {cat3:?}");
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("library-category-4").is_none());
        let group = ui.debug_bounds("note-group").expect("missing note-group");
        assert!(
            group.contains(&gpui_kit::point(px(70.), px(283.))),
            "note-group fallback (70, 283) outside {group:?}"
        );
    }

    for (selector, expected) in [
        ("library-category-1", LIBRARY_RECENT),
        ("library-category-2", LIBRARY_STARRED),
        ("library-category-3", LIBRARY_TRASH),
        ("library-category-0", LIBRARY_NOTES),
    ] {
        f.click_control(cx, selector, (70., 0.));
        cx.update(|c| assert_eq!(f.view.read(c).category, expected));
    }

    let id = cx.update(|c| {
        let d = f.view.read(c);
        let id = d.notes[0].id.clone();
        d.store.set_flags(&id, false, true).unwrap();
        id
    });
    cx.update_window(f.window.into(), |_, _, c| {
        f.view.update(c, |d, _| d.refresh());
    })
    .unwrap();
    f.wait_for(cx, |d| d.notes.iter().any(|n| n.id == id && n.archived));
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("library-note").is_some());
    }

    cx.update(|c| {
        let actions = f.view.read(c).actions(c);
        let (_, _, cmd) = actions
            .into_iter()
            .find(|(label, _, _)| *label == "回收站")
            .expect("missing trash action");
        assert!(matches!(cmd, Cmd::Library(LIBRARY_TRASH)));
    });

    if cfg!(debug_assertions) {
        f.click_control(cx, "note-options", (0., 0.));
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
        drop(ui);
        f.key(cx, "down");
        cx.update(|c| {
            assert!(matches!(
                f.view.read(c).selected_menu_command(c),
                Some(Cmd::Star(_))
            ))
        });
        f.key(cx, "end");
        cx.update(|c| {
            assert!(matches!(
                f.view.read(c).selected_menu_command(c),
                Some(Cmd::Trash(_))
            ))
        });
        f.key(cx, "escape");
    }

    crate::i18n::set("zh-TW");
    assert_eq!(crate::i18n::tr("我的笔记"), "我的筆記");
    crate::i18n::set("en");
    assert_eq!(crate::i18n::tr("我的笔记"), "My notes");
    crate::i18n::set("zh-CN");
    assert_eq!(crate::i18n::tr("我的笔记"), "我的笔记");
}
