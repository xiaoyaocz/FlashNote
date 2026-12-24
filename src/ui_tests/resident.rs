//! Inject tray events at the editor boundary. The test window has no HWND
//! and no notification icon, background process or native dialog is created.
use super::*;
use crate::tray::Action;

#[gpui_kit::test]
fn closing_before_tray_registration_never_hides_an_unreachable_editor(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "keep me");
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            let (_, rx) = async_channel::unbounded();
            let ready = gpui_kit::Task::ready(Err(anyhow::anyhow!("Explorer unavailable")));
            d.await_tray(ready, rx, w, c);
            assert!(!d.window_should_close(w, c));
            assert!(d.cfg.tray && !d.resident.hidden);
        });
    })
    .unwrap();
    f.frame(cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.cfg.tray && !d.resident.hidden);
        assert!(d.toast.as_ref().is_some_and(|toast| toast.warning));
        assert_eq!(d.tab().text(c), "keep me");
    });
}

fn from_tray(f: &Fixture, cx: &mut TestAppContext, action: Action) {
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.resident.hidden = true;
            d.tray_action(action, w, c);
            assert!(!d.resident.hidden, "{action:?} left the editor hidden");
        });
    })
    .unwrap();
    if action != Action::Quit {
        f.frame(cx);
    }
}

#[gpui_kit::test]
fn show_preserves_selection_and_new_keeps_the_original_tab(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "200*100.0");
    f.key(cx, "ctrl-a");
    let key = cx.update(|c| f.view.read(c).tab().s.key.clone());
    from_tray(&f, cx, Action::Show);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.len(), 1);
        assert_eq!(d.tab().s.key, key);
        assert_eq!(d.calculation(c).as_deref(), Some("20000"));
    });
    f.key(cx, "ctrl-p");
    f.key(cx, "escape");
    f.run(cx, Cmd::Panel(Panel::Outline));
    from_tray(&f, cx, Action::New);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert!(d.sidebar && !d.zen && !d.quick);
        assert_eq!(d.tabs.len(), 2);
        assert_ne!(d.tab().s.key, key);
        assert!(d.tab().text(c).is_empty());
    });
    f.type_in(cx, "新笔记");
    f.key(cx, "ctrl-tab");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().s.key, key);
        assert_eq!(d.tab().text(c), "200*100.0");
        assert_eq!(
            d.tabs.iter().find(|t| t.s.key != key).unwrap().text(c),
            "新笔记"
        );
    });
}

#[gpui_kit::test]
fn library_clears_old_filter_and_opens_a_saved_note(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "托盘打开的笔记");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| {
        !d.tab().dirty && !d.tab().saving && d.notes.len() == 1
    });
    let path = cx.update(|c| f.view.read(c).tab().path().unwrap().to_owned());
    f.run(cx, Cmd::Close(0));
    f.run(cx, Cmd::QuickFind);
    f.type_in(cx, "unmatched-filter");
    f.wait_for(cx, |d| d.notes.is_empty());
    f.key(cx, "ctrl-b");
    cx.update(|c| assert!(!f.view.read(c).sidebar));
    from_tray(&f, cx, Action::Library);
    f.wait_for(cx, |d| d.notes.len() == 1);
    cx.update_window(f.window.into(), |_, w, c| {
        let d = f.view.read(c);
        assert!(d.sidebar && !d.zen && !d.quick);
        assert_eq!(d.category, 0);
        assert!(d.field("library", c).is_empty());
        assert!(d.fields["library"].read(c).focus_handle(c).is_focused(w));
        assert_eq!(d.notes[0].path, path);
    })
    .unwrap();
    f.key(cx, "enter");
    f.wait_for(cx, |d| {
        d.tab().path() == Some(path.as_path()) && !d.tab().loading
    });
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.sidebar);
        assert_eq!(d.tab().text(c), "托盘打开的笔记");
    });
}

#[gpui_kit::test]
fn losing_the_icon_restores_the_window_and_warns(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "retain me");
    from_tray(&f, cx, Action::Unavailable);
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            assert!(!d.cfg.tray);
            assert!(!d.hide_to_tray(w, c));
            let toast = d.toast.as_ref().expect("missing tray failure warning");
            assert!(toast.warning);
            assert_eq!(
                toast.text,
                crate::i18n::tr("托盘不可用，关闭窗口将退出程序")
            );
            assert_eq!(d.tab().text(c), "retain me");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn quit_from_tray_keeps_the_window_valid_until_app_shutdown(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let f = Fixture::start(cx);
    assert_eq!(cx.windows().len(), 1);
    let (current, parked) = cx.update(|c| {
        f.view.update(c, |d, _| {
            let mut chat = std::mem::take(&mut d.assistant);
            chat.busy = true;
            let parked = chat.cancel.clone();
            d.chats.push_back(chat);
            d.assistant.busy = true;
            (d.assistant.cancel.clone(), parked)
        })
    });
    from_tray(&f, cx, Action::Quit);
    cx.run_until_parked();
    // GPUI's test platform ignores the native quit request. Model the
    // Windows event loop returning only after pending UIA queries finish.
    assert_eq!(cx.windows().len(), 1);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.resident.hidden);
        assert!(!d.tabs.iter().any(|t| t.saving || t.dirty));
        assert!(d.network.cancel.load(Ordering::Acquire));
        assert!(current.load(Ordering::Acquire));
        assert!(parked.load(Ordering::Acquire));
        assert!(d.chats.is_empty());
    });
    cx.quit();
    assert!(cx.windows().is_empty());
}

#[gpui_kit::test]
fn toggle_from_hotkey_restores_window_and_preserves_selection(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "待保留的文本");
    f.key(cx, "ctrl-a");
    let key = cx.update(|c| f.view.read(c).tab().s.key.clone());
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.resident.hidden = true;
            d.quick = true;
            d.toggle_from_hotkey(w, c);
            assert!(!d.resident.hidden);
            assert!(!d.quick);
            assert_eq!(d.tabs.len(), 1);
            assert_eq!(d.tab().s.key, key);
            assert_eq!(d.tab().selection(c), "待保留的文本");
        });
    })
    .unwrap();
    f.frame(cx);
    // Verify Settings defaults enable show_hot with Ctrl+Alt+F.
    let defaults = Settings::default();
    assert!(defaults.show_hot);
    assert_eq!(defaults.show_hotkey, "Ctrl+Alt+F");
}

#[gpui_kit::test]
fn silent_start_reveals_window_if_tray_fails_and_keeps_tray_pref(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.cfg.tray = false;
            d.resident.hidden = true;
            d.resident.ever_shown = false;
            let (_, rx) = async_channel::unbounded();
            let ready = gpui_kit::Task::ready(Err(anyhow::anyhow!("Tray unavailable")));
            d.await_tray(ready, rx, w, c);
            assert!(d.resident.hidden);
        });
    })
    .unwrap();
    f.frame(cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.cfg.tray);
        assert!(!d.resident.hidden);
        assert!(d.resident.ever_shown);
        assert!(d.toast.as_ref().is_some_and(|toast| toast.warning));
    });
}

#[gpui_kit::test]
fn silent_activation_while_hidden_stays_hidden(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.resident.hidden = true;
            let msg = crate::platform::Incoming {
                launch: crate::platform::Launch {
                    silent: true,
                    ..Default::default()
                },
                wait: None,
            };
            d.accept(msg, w, c);
            assert!(d.resident.hidden);
        });
    })
    .unwrap();
}
