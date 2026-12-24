use super::*;
use crate::shortcuts::{CaptureTarget, ConflictOwner, Shortcut, ShortcutFilter};
use gpui_kit::VisualTestContext;

#[gpui_kit::test]
fn capture_isolates_navigation_and_supports_escape_cancel(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(4));
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    // Pressing Escape cancels capture without leaving settings.
    f.key(cx, "escape");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.is_capturing_shortcut());
        assert!(d.in_settings());
        assert_eq!(d.shortcut_display_for("file.new"), "Ctrl+N");
    });

    // While capturing, pressing Ctrl+W conflicts with tab.close instead of closing settings.
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    f.key(cx, "ctrl-w");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.in_settings());
        assert!(d.is_capturing_shortcut());
        let cap = d.shortcut_capture.as_ref().unwrap();
        assert_eq!(
            cap.conflict,
            Some((
                Shortcut::parse("ctrl-w").unwrap(),
                ConflictOwner::InApp {
                    id: "tab.close",
                    label: "关闭标签页",
                }
            ))
        );
    });
    f.run(cx, Cmd::ShortcutCancelCapture);
    cx.update(|c| assert!(!f.view.read(c).is_capturing_shortcut()));
}

#[gpui_kit::test]
fn conflict_replace_unbind_reset_and_reset_all(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(4));

    // Rebind file.new to Ctrl+S -> conflict with file.save -> confirm replace.
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    f.key(cx, "ctrl-s");
    f.run(cx, Cmd::ShortcutConfirmConflict);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.is_capturing_shortcut());
        assert_eq!(d.shortcut_display_for("file.new"), "Ctrl+S");
        assert_eq!(d.shortcut_display_for("file.save"), "");
        assert_eq!(d.cfg.keys.get("file.save").map(String::as_str), Some(""));
        assert_eq!(d.modified_shortcut_count(), 2);
    });

    // Backspace while capturing explicitly unbinds file.new.
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    f.key(cx, "backspace");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.shortcut_display_for("file.new"), "");
        assert_eq!(d.cfg.keys.get("file.new").map(String::as_str), Some(""));
    });

    // Reset single command restores default.
    f.run(cx, Cmd::ShortcutReset(CaptureTarget::InApp("file.save")));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.shortcut_display_for("file.save"), "Ctrl+S");
        assert!(!d.cfg.keys.contains_key("file.save"));
    });

    // Reset all restores every command and global hotkey default.
    cx.update(|c| {
        f.view.update(c, |d, w_unused| {
            let _ = w_unused;
            d.cfg.show_hotkey = "Ctrl+Alt+K".into();
        })
    });
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| d.reset_all_shortcuts(w, c))
    })
    .unwrap();
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.modified_shortcut_count(), 0);
        assert_eq!(d.shortcut_display_for("file.new"), "Ctrl+N");
        assert_eq!(d.cfg.show_hotkey, crate::shortcuts::DEFAULT_SHOW_HOTKEY);
    });
}

#[gpui_kit::test]
fn validation_errors_keep_recorder_active(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(4));
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    for invalid in ["ctrl-c", "ctrl-space"] {
        f.key(cx, invalid);
        cx.update(|c| {
            let cap = f.view.read(c).shortcut_capture.as_ref().unwrap();
            assert!(cap.error.is_some(), "expected error for {invalid}");
            assert!(cap.conflict.is_none());
        });
    }
    // Pressing a valid unused shortcut after an error immediately commits it.
    f.key(cx, "alt-shift-n");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.is_capturing_shortcut());
        assert_eq!(d.shortcut_display_for("file.new"), "Alt+Shift+N");
    });
}

#[gpui_kit::test]
fn windows_shifted_glyph_captures_and_dispatches_ctrl_shift_0(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(4));
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    // Simulate Windows GPUI stripping shift and emitting ")" for Ctrl+Shift+0.
    f.key(cx, "ctrl-)");
    cx.update(|c| {
        let cap = f.view.read(c).shortcut_capture.as_ref().unwrap();
        assert_eq!(
            cap.conflict,
            Some((
                Shortcut::parse("ctrl-shift-0").unwrap(),
                ConflictOwner::InApp {
                    id: "marks.clear",
                    label: "清除全部标记",
                }
            ))
        );
    });
    f.run(cx, Cmd::ShortcutCancelCapture);
}

#[gpui_kit::test]
fn shortcuts_page_lists_context_commands_and_filters_by_key_and_state(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(4));
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        // Context-specific commands must stay visible even while active tab is plain text.
        assert!(ui.debug_bounds("shortcut-rec-view.csv_table").is_some());
        assert!(ui.debug_bounds("shortcut-rec-media.export_png_2x").is_some());
        assert!(ui.debug_bounds("shortcut-rec-file.save_elevated").is_some());
    }

    // Rebind one command and verify Modified filter + key filter.
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    f.key(cx, "ctrl-alt-f8");
    f.run(cx, Cmd::ShortcutSetFilter(ShortcutFilter::Modified));
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("shortcut-rec-file.new").is_some());
        assert!(ui.debug_bounds("shortcut-rec-file.save").is_none());
    }

    f.run(cx, Cmd::ShortcutSetFilter(ShortcutFilter::All));
    f.run(cx, Cmd::ShortcutStartCapture(CaptureTarget::Filter));
    f.key(cx, "ctrl-s");
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).shortcut_key_filter,
            Some(Shortcut::parse("ctrl-s").unwrap())
        );
    });
    if cfg!(debug_assertions) {
        let mut ui = VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("shortcut-rec-file.save").is_some());
        assert!(ui.debug_bounds("shortcut-rec-file.new").is_none());
    }
    f.run(cx, Cmd::ShortcutClearKeyFilter);
    cx.update(|c| assert!(f.view.read(c).shortcut_key_filter.is_none()));
}

#[gpui_kit::test]
fn tooltip_and_menu_reflect_rebound_shortcut(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).tip_with_shortcut("新建", "file.new"),
            "新建 · Ctrl+N"
        );
    });
    f.run(cx, Cmd::Settings(4));
    f.run(
        cx,
        Cmd::ShortcutStartCapture(CaptureTarget::InApp("file.new")),
    );
    f.key(cx, "ctrl-alt-f9");
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).tip_with_shortcut("新建", "file.new"),
            "新建 · Ctrl+Alt+F9"
        );
    });
}
