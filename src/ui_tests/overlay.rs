//! Regressions for the library dock, floating tools and messages. Use the editor's
//! measured input rectangle so these checks also exercise release builds.
use super::*;
use gpui_kit::{Bounds, MouseButton, Pixels, VisualTestContext};

fn editor(f: &Fixture, cx: &mut TestAppContext) -> Bounds<Pixels> {
    cx.update(|c| f.view.read(c).tab().editor.read(c).input_bounds())
}

fn element(f: &Fixture, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    VisualTestContext::from_window(f.window.into(), cx)
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
}

fn check_split(cx: &mut TestAppContext, width: f32) {
    let f = Fixture::at_width(cx, width);
    f.run(cx, Cmd::Language("markdown".into()));
    f.type_in(cx, "# 1111\n\ntest\n\n# 22222");
    f.run(cx, Cmd::Preview(1));
    f.wait_for(cx, |d| d.tab().preview.contains("22222"));
    if cx.update(|c| f.view.read(c).sidebar) {
        f.key(cx, "ctrl-b");
    }
    let full = editor(&f, cx);
    f.key(cx, "ctrl-p");
    f.key(cx, "escape");
    let source = editor(&f, cx);
    assert!(source.size.width < full.size.width);
    let preview = cfg!(debug_assertions).then(|| element(&f, cx, "markdown-preview"));
    if width > 650. {
        assert!(source.size.width > px(300.) && source.size.height > px(400.));
    } else {
        assert!(source.size.width > px(190.) && source.size.height < px(400.));
    }
    if let Some(bounds) = preview {
        let library = element(&f, cx, "library-dock");
        assert!(library.left() >= px(0.) && library.left() <= px(12.));
        assert!(library.size.width >= px(190.) && library.right() <= source.left());
        assert!(library.bottom() >= source.bottom() && library.top() < source.top());
        if width > 650. {
            assert!(bounds.left() >= source.right());
        } else {
            assert!(bounds.top() >= source.bottom());
        }
    }
    let assert_unchanged = |cx: &mut TestAppContext| {
        assert_eq!(editor(&f, cx), source, "Markdown source moved at {width}px");
        if let Some(bounds) = preview {
            assert_eq!(
                element(&f, cx, "markdown-preview"),
                bounds,
                "preview moved at {width}px"
            );
        }
    };
    for panel in [
        Panel::AI,
        Panel::Format,
        Panel::Commands,
        Panel::Tabs,
        Panel::Outline,
    ] {
        f.run(cx, Cmd::Panel(panel));
        cx.update(|c| assert_eq!(f.view.read(c).panel, panel));
        assert_unchanged(cx);
        if cfg!(debug_assertions) {
            if panel == Panel::Tabs {
                let trigger = element(&f, cx, "tab-list-menu");
                let pane = element(&f, cx, "fluent-menu");
                assert!(
                    pane.top() >= trigger.bottom()
                        && (pane.right() - trigger.right()).abs() < px(2.)
                        && pane.size.width > px(180.)
                        && pane.size.height >= px(70.)
                        && pane.size.height < px(200.)
                        && pane.left() > px(0.)
                        && pane.right() < px(width)
                        && pane.bottom() < px(750.),
                    "{panel:?} at {width}px: {pane:?} {trigger:?}"
                );
            } else {
                let menu = panel == Panel::Commands;
                let pane = element(&f, cx, if menu { "fluent-menu" } else { "tool-overlay" });
                assert!(
                    pane.size.width > px(if menu { 180. } else { 220. })
                        && pane.size.height > px(300.)
                        && pane.left() > px(0.)
                        && pane.right() < px(width)
                        && pane.top() >= element(&f, cx, "command-bar").bottom()
                        && pane.bottom() < px(750.),
                    "{panel:?} at {width}px: {pane:?}"
                );
            }
        }
        f.key(cx, "escape");
        cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
        assert_unchanged(cx);
    }
    f.key(cx, "ctrl-b");
    assert_eq!(editor(&f, cx), full);
}

#[gpui_kit::test]
fn floating_panels_preserve_side_by_side_markdown(cx: &mut TestAppContext) {
    check_split(cx, 1120.);
}

#[gpui_kit::test]
fn floating_panels_preserve_stacked_markdown(cx: &mut TestAppContext) {
    check_split(cx, 480.);
}

#[gpui_kit::test]
fn dragging_the_dock_resizes_the_editor_and_retains_width_on_reopen(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};
    let f = Fixture::start(cx);
    f.type_in(cx, "original");
    f.key(cx, "ctrl-p");
    let before = editor(&f, cx);
    let edges = |cx: &mut TestAppContext| {
        [
            element(&f, cx, "library-heading").right(),
            element(&f, cx, "library-dock").right(),
            element(&f, cx, "workspace-tabs").left(),
            element(&f, cx, "document-tab-0").left(),
            element(&f, cx, "command-bar").left(),
            element(&f, cx, "status-bar").left(),
        ]
    };
    let original_edges = cfg!(debug_assertions).then(|| edges(cx));
    let initial = cx.update(|c| f.view.read(c).side_width);
    let start = if cfg!(debug_assertions) {
        element(&f, cx, "library-resize").center()
    } else {
        point(px(initial + 2.), px(300.))
    };
    let end = start + point(px(70.), px(0.));
    cx.update_window(f.window.into(), |_, w, c| {
        let modifiers = w.modifiers();
        let button = MouseButton::Left;
        for input in [
            MouseMoveEvent {
                position: start,
                pressed_button: None,
                modifiers,
            }
            .to_platform_input(),
            MouseDownEvent {
                position: start,
                button,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            MouseMoveEvent {
                position: end,
                pressed_button: Some(button),
                modifiers,
            }
            .to_platform_input(),
            MouseUpEvent {
                position: end,
                button,
                modifiers,
                click_count: 1,
            }
            .to_platform_input(),
        ] {
            w.dispatch_event(input, c);
            w.render_frame(c);
        }
    })
    .unwrap();
    f.frame(cx);
    let after = editor(&f, cx);
    if let Some(original) = original_edges {
        assert_eq!(edges(cx), original.map(|x| x + px(70.)));
    }
    assert_eq!(after.size.width, before.size.width - px(70.));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.drag);
        assert_eq!(d.side_width, initial + 70.);
    });
    f.key(cx, "ctrl-b");
    assert!(editor(&f, cx).size.width > before.size.width);
    cx.update(|c| assert!(!f.view.read(c).cfg.show_sidebar));
    f.key(cx, "ctrl-b");
    assert_eq!(editor(&f, cx), after);
    f.key(cx, "escape");
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert!(d.sidebar && d.cfg.show_sidebar);
        assert!(d.tab().editor.read(c).focus_handle(c).is_focused(w));
        assert_eq!(d.tab().text(c), "original");
    })
    .unwrap();
    f.run(cx, Cmd::New);
    cx.update(|c| assert!(f.view.read(c).sidebar));
}

#[gpui_kit::test]
fn outside_click_and_escape_dismiss_without_changing_text(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "200*100.0");
    let revision = cx.update(|c| f.view.read(c).tab().revision);
    f.run(cx, Cmd::Panel(Panel::Outline));
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert!(d.tool_focus.is_focused(w));
        assert!(!d.tab().editor.read(c).focus_handle(c).is_focused(w));
    })
    .unwrap();
    f.click_at(cx, 180., 250., MouseButton::Left);
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
    f.key(cx, "ctrl-p");
    f.click_at(cx, 800., 250., MouseButton::Left);
    cx.update(|c| assert!(f.view.read(c).sidebar));
    f.run(cx, Cmd::Panel(Panel::Commands));
    f.type_in(cx, "cmd");
    f.key(cx, "escape");
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert!(d.sidebar);
        assert_eq!(d.tab().text(c), "200*100.0");
        assert_eq!(d.tab().revision, revision);
        assert!(d.tab().editor.read(c).focus_handle(c).is_focused(w));
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_ai_overlay_resizes_width_and_height_and_retains_size(cx: &mut TestAppContext) {
    if !cfg!(debug_assertions) {
        return;
    }
    use gpui_kit::{InputEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Panel(Panel::AI));
    let before = element(&f, cx, "tool-overlay");
    let drag =
        |cx: &mut TestAppContext, start: gpui_kit::Point<Pixels>, end: gpui_kit::Point<Pixels>| {
            cx.update_window(f.window.into(), |_, w, c| {
                let modifiers = w.modifiers();
                let button = MouseButton::Left;
                for input in [
                    MouseMoveEvent {
                        position: start,
                        pressed_button: None,
                        modifiers,
                    }
                    .to_platform_input(),
                    MouseDownEvent {
                        position: start,
                        button,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    MouseMoveEvent {
                        position: end,
                        pressed_button: Some(button),
                        modifiers,
                    }
                    .to_platform_input(),
                    MouseUpEvent {
                        position: end,
                        button,
                        modifiers,
                        click_count: 1,
                    }
                    .to_platform_input(),
                ] {
                    w.dispatch_event(input, c);
                    w.render_frame(c);
                }
            })
            .unwrap();
            f.frame(cx);
        };
    let left = element(&f, cx, "ai-resize-left").center();
    drag(cx, left, left + point(px(-120.), px(0.)));
    let bottom = element(&f, cx, "ai-resize-bottom").center();
    drag(cx, bottom, bottom + point(px(0.), px(-80.)));
    let after = element(&f, cx, "tool-overlay");
    assert!(
        after.size.width >= before.size.width + px(110.),
        "width did not grow: before={before:?} after={after:?}"
    );
    assert!(
        after.size.height <= before.size.height - px(70.),
        "height did not shrink: before={before:?} after={after:?}"
    );
    f.key(cx, "escape");
    f.run(cx, Cmd::Panel(Panel::AI));
    let reopened = element(&f, cx, "tool-overlay");
    assert_eq!(reopened.size, after.size);
}

#[gpui_kit::test]
fn save_and_transient_messages_never_resize_the_editor(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.type_in(cx, "status test");
    let original = editor(&f, cx);
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| {
        !d.tab().saving && !d.tab().dirty && d.tab().path().is_some()
    });
    assert_eq!(editor(&f, cx), original);
    if cfg!(debug_assertions) {
        assert!(
            VisualTestContext::from_window(f.window.into(), cx)
                .debug_bounds("app-toast")
                .is_none(),
            "a routine save should not pop a toast"
        );
    }
    for warning in [false, true] {
        cx.update_window(f.window.into(), |_, _, c| {
            f.view.update(c, |d, c| {
                if warning {
                    d.warn("原文件已变更，请先比较差异或另存副本");
                } else {
                    d.info("已复制到剪贴板");
                }
                c.notify();
            });
        })
        .unwrap();
        f.frame(cx);
        assert_eq!(editor(&f, cx), original);
        if cfg!(debug_assertions) {
            if warning {
                let toast = element(&f, cx, "app-toast");
                assert!(
                    toast.size.width > px(60.)
                        && toast.size.height > px(20.)
                        && toast.left() >= px(0.)
                        && toast.right() <= px(480.)
                        && toast.top() < original.bottom(),
                    "{toast:?}"
                );
            } else {
                let hint = element(&f, cx, "status-hint");
                assert!(
                    hint.size.width > px(0.)
                        && hint.top() >= original.bottom()
                        && hint.bottom() <= px(750.),
                    "{hint:?}"
                );
                assert!(
                    VisualTestContext::from_window(f.window.into(), cx)
                        .debug_bounds("app-toast")
                        .is_none()
                );
            }
        }
    }
    f.run(cx, Cmd::ClearMessage);
    assert_eq!(editor(&f, cx), original);
}

#[gpui_kit::test]
fn status_and_toast_have_independent_lifetimes(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Panel(Panel::Commands));
    cx.update_window(f.window.into(), |_, _, c| {
        f.view.update(c, |d, c| {
            d.info("status");
            d.warn("warning");
            d.announce("success");
            let toast = d.toast.as_mut().unwrap();
            assert_eq!(toast.text, "warning");
            toast.hovered = true;
            let expired = toast.expires + Duration::from_secs(1);
            d.expire_notices(expired, c);
            assert!(d.message.is_empty());
            assert_eq!(d.toast.as_ref().unwrap().text, "warning");
            d.toast.as_mut().unwrap().hovered = false;
            d.expire_notices(expired, c);
            assert!(d.toast.is_none());
            d.announce("success");
            d.info("status");
        });
    })
    .unwrap();
    f.run(cx, Cmd::ClearMessage);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.toast.is_none());
        assert_eq!(d.message, "status");
        assert_eq!(d.panel, Panel::Commands);
    });
}
