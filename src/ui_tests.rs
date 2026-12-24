//! Exercise the production view, command dispatch and editor with an isolated
//! GPUI test window. The test platform doesn't activate a desktop window.
use crate::{
    app::{Desk, Settings},
    commands::{Cmd, Panel},
    platform::{Incoming, Launch},
};
use gpui_kit::{
    AppContext, Entity, Focusable, TestAppContext, WindowHandle, base::Root, px, size,
    test::TestWindowExt,
};
use std::{
    thread,
    time::{Duration, Instant},
};

mod chat;
mod csv;
mod documents;
mod elevate;
mod hex;
mod layout;
mod links;
mod material;
mod media;
mod menus;
mod numbers;
mod overlay;
mod piccc;
mod pickers;
mod quick_ai;
mod resident;
mod settings_tab;
mod shortcuts;
mod webdav;

struct Fixture {
    window: WindowHandle<Root>,
    view: Entity<Desk>,
    _home: tempfile::TempDir,
}
impl Fixture {
    fn start(cx: &mut TestAppContext) -> Self {
        Self::at_width(cx, 1120.)
    }
    fn at_width(cx: &mut TestAppContext, width: f32) -> Self {
        Self::launch(cx, width, Launch::default())
    }
    fn launch(cx: &mut TestAppContext, width: f32, launch: Launch) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("便笺");
        let db = flash_store::Store::open(home.path().join("Data"), &root).unwrap();
        let metadata = crate::app::Session::read(&db);
        let cfg = Settings {
            root,
            autosave_ms: 200,
            show_hot: false,
            ..Default::default()
        };
        let (tx, rx) = async_channel::unbounded();
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.open_window(size(px(width), px(750.)), |w, c| {
            let desk = c.new(|c| Desk::new(db, cfg, tx, rx, w, c));
            desk.update(c, |d, c| {
                d.start(Incoming { launch, wait: None }, metadata, w, c)
            });
            view = Some(desk.clone());
            Root::new(desk, w, c)
        });
        let this = Self {
            window,
            view: view.unwrap(),
            _home: home,
        };
        this.frame(cx);
        this
    }
    fn frame(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.window.into(), |_, w, c| w.render_frame(c))
            .unwrap();
    }
    fn run(&self, cx: &mut TestAppContext, cmd: Cmd) {
        cx.update_window(self.window.into(), |_, w, c| {
            self.view.update(c, |d, c| d.run(cmd, w, c))
        })
        .unwrap();
        self.frame(cx);
    }
    fn wait_for(&self, cx: &mut TestAppContext, condition: impl Fn(&Desk) -> bool) {
        let start = Instant::now();
        loop {
            self.frame(cx);
            if cx.update(|c| condition(self.view.read(c))) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(6),
                "operation timed out: {}",
                cx.update(|c| self.view.read(c).message.clone())
            );
            thread::sleep(Duration::from_millis(10));
            cx.update_window(self.window.into(), |_, w, c| {
                self.view.update(c, |d, c| d.tick(w, c))
            })
            .unwrap();
        }
    }
    fn type_in(&self, cx: &mut TestAppContext, s: &str) {
        cx.update_window(self.window.into(), |_, w, c| w.input(s, c))
            .unwrap();
        self.frame(cx);
    }
    fn key(&self, cx: &mut TestAppContext, s: &str) {
        cx.update_window(self.window.into(), |_, w, c| w.press(s, c))
            .unwrap();
        self.frame(cx);
    }
}

#[gpui_kit::test]
fn history_cleanup_waits_for_restore_and_editing(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.tabs[0].last_edit = Instant::now() - Duration::from_secs(3);
            d.tabs[0].loading = true;
            d.tick(w, c);
            assert!(d.prune_pending);
            d.tabs[0].loading = false;
            d.tabs[0].saving = true;
            d.tick(w, c);
            assert!(d.prune_pending);
            d.tabs[0].saving = false;
            d.tabs[0].last_edit = Instant::now();
            d.tick(w, c);
            assert!(d.prune_pending);
            d.tabs[0].last_edit = Instant::now() - Duration::from_secs(3);
            d.tick(w, c);
            assert!(!d.prune_pending);
        })
    })
    .unwrap();
    f.frame(cx);
}

#[gpui_kit::test]
fn editor_saves_and_switches_tabs(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.len(), 1);
        assert!(d.tab().path().is_none());
        assert!(d.store.notes().unwrap().is_empty());
    });
    f.type_in(cx, "联调记录 📎");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "联调记录 📎"));
    f.wait_for(cx, |d| !d.tab().dirty && d.tab().path().is_some());
    let path = cx.update(|c| f.view.read(c).tab().s.path.clone().unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "联调记录 📎");
    f.key(cx, "ctrl-n");
    cx.update(|c| assert_eq!(f.view.read(c).tabs.len(), 2));
    f.run(cx, Cmd::Language("markdown".into()));
    f.type_in(cx, "# 第二页");
    f.run(cx, Cmd::Preview(1));
    f.wait_for(cx, |d| d.tab().preview.contains("第二页"));
    f.key(cx, "ctrl-tab");
    cx.update(|c| assert_eq!(f.view.read(c).tab().path(), Some(path.as_path())));
    f.run(cx, Cmd::OpenPath(path));
    cx.update(|c| assert_eq!(f.view.read(c).tabs.len(), 2));
    f.wait_for(cx, |d| d.tabs.iter().all(|t| !t.saving && !t.dirty));
    cx.update(|c| assert_eq!(f.view.read(c).store.notes().unwrap().len(), 2));
}

#[gpui_kit::test]
fn renders_panels_and_settings(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    for p in [
        Panel::Commands,
        Panel::Language,
        Panel::Find,
        Panel::Format,
        Panel::Go,
        Panel::Outline,
        Panel::Tabs,
        Panel::AI,
        Panel::Sync,
        Panel::History,
        Panel::Compare,
    ] {
        f.run(cx, Cmd::Panel(p));
        f.run(cx, Cmd::Dismiss);
    }
    for i in 0..9 {
        f.run(cx, Cmd::Settings(i));
    }
    f.key(cx, "escape");
    f.key(cx, "ctrl-p");
    cx.update(|c| assert!(f.view.read(c).sidebar));
}

#[gpui_kit::test]
fn calculates_replaces_and_undoes(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "200*100.0");
    f.key(cx, "ctrl-a");
    cx.update(|c| assert_eq!(f.view.read(c).calculation(c).as_deref(), Some("20000")));
    f.key(cx, "ctrl-alt-enter");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "200*100.0 = 20000"));
    f.key(cx, "ctrl-z");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "200*100.0"));
    f.key(cx, "ctrl-a");
    f.run(cx, Cmd::Calculate(1));
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "20000"));
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().dirty);
}

#[gpui_kit::test]
fn markdown_tasks_are_mapped_and_undoable(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Language("markdown".into()));
    f.type_in(cx, "- [x] 草稿");
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "- [x] 草稿\n- [ ] "));
    f.type_in(cx, "核对路径");
    f.run(cx, Cmd::Preview(1));
    f.wait_for(cx, |d| d.presentation.previews.contains_key(&d.tab().s.key));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            let key = d.tab().s.key.clone();
            let rev = d.tab().revision;
            let offset = d.tab().preview.find("[ ]").unwrap();
            d.check_task(&key, rev, offset..offset + 3, true, w, c)
                .unwrap();
            assert!(
                d.check_task(&key, rev, offset..offset + 3, true, w, c)
                    .is_err()
            );
        })
    })
    .unwrap();
    f.frame(cx);
    cx.update(|c| assert!(f.view.read(c).tab().text(c).ends_with("[x] 核对路径")));
    f.key(cx, "ctrl-z");
    cx.update(|c| assert!(f.view.read(c).tab().text(c).ends_with("[ ] 核对路径")));
}

#[gpui_kit::test]
fn external_text_is_only_written_on_save(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("外部 编码 测试.rs");
    let original = "fn main() {\r\n    // 中文\r\n}\r\n";
    std::fs::write(&path, original).unwrap();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| !d.tab().loading && d.tab().doc.is_some());
    f.key(cx, "ctrl-end");
    f.type_in(cx, "// 本机内容");
    f.wait_for(cx, |d| {
        d.tab().dirty && d.tab().saved_draft == d.tab().revision
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    f.key(cx, "ctrl-s");
    f.wait_for(cx, |d| !d.tab().dirty && !d.tab().saving);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        format!("{original}// 本机内容")
    );
    cx.update(|c| assert!(f.view.read(c).store.notes().unwrap().is_empty()));
}

#[gpui_kit::test]
fn ai_respects_changed_revision_and_old_selection(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "安全测试示例");
    f.key(cx, "ctrl-a");
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.cfg.ai = true;
            d.ai_open(false, w, c).unwrap();
            d.assistant.result = "改写结果".to_owned();
            d.commit(0..0, "新增".to_owned(), w, c).unwrap();
            assert!(d.ai_apply(false, w, c).is_err());
            assert_eq!(d.tab().text(c), "新增安全测试示例");
        })
    })
    .unwrap();
    f.key(cx, "ctrl-a");
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.ai_open(false, w, c).unwrap();
            d.assistant.result = "改写结果".to_owned();
            d.ai_apply(false, w, c).unwrap();
            assert_eq!(d.tab().text(c), "改写结果");
        })
    })
    .unwrap();
    f.frame(cx);
    f.key(cx, "ctrl-z");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "新增安全测试示例"));
}

#[gpui_kit::test]
fn filter_hit_selects_and_reveals_distant_row(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("定位测试.txt");
    let text = "INFO 正常\r\n".repeat(950) + "ERROR CODE=500\r\n" + &"INFO 完成\r\n".repeat(49);
    std::fs::write(&path, text).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading && d.tab().doc.is_some());
    f.frame(cx);
    cx.update(|c| {
        let ed = f.view.read(c).tab().editor.read(c);
        assert!(!ed.visible_row_range().unwrap().contains(&950));
    });
    f.run(cx, Cmd::Panel(Panel::Find));
    f.type_in(cx, "CODE");
    f.run(cx, Cmd::Filter);
    f.wait_for(cx, |d| d.panel == Panel::Results && d.results.len() == 1);
    f.run(cx, Cmd::Hit(0));
    f.frame(cx);
    cx.update(|c| {
        let desk = f.view.read(c);
        let ed = desk.tab().editor.read(c);
        assert_eq!(ed.selected_value().to_string(), "CODE");
        assert_eq!(ed.cursor_position().line, 950);
        let visible = ed.visible_row_range().unwrap();
        assert!(visible.contains(&950), "visible rows {visible:?}");
        assert!(ed.scroll_y_f64() < 0.);
    });
}

#[gpui_kit::test]
fn replace_all_then_undo_and_local_clip(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "红茶\n绿茶\n红茶");
    f.key(cx, "ctrl-h");
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            assert_eq!(d.panel, Panel::Find);
            d.put("find", "红茶", w, c);
            d.put("replace", "白茶", w, c);
        })
    })
    .unwrap();
    f.run(cx, Cmd::Replace(true));
    f.wait_for(cx, |d| !d.results.is_empty() || d.tab().revision > 1);
    f.run(cx, Cmd::Dismiss);
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "白茶\n绿茶\n白茶"));
    f.key(cx, "ctrl-z");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "红茶\n绿茶\n红茶"));
    f.key(cx, "ctrl-home");
    f.key(cx, "shift-end");
    f.run(cx, Cmd::ClipLocal);
    f.wait_for(cx, |d| d.tabs.len() == 2 && d.tab().doc.is_some());
    cx.update(|c| {
        let d = f.view.read(c);
        let path = d.tab().path().unwrap();
        assert!(path.starts_with(d.store.data_dir().join("Clips")));
        assert!(!path.starts_with(d.store.root()));
        assert!(d.tab().external());
        assert_eq!(d.tab().text(c), "红茶");
    });
}

#[gpui_kit::test]
fn readonly_blocks_autosave_and_save_all_but_keeps_draft(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("external.txt");
    std::fs::write(&path, "original").unwrap();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| d.tab().doc.is_some() && !d.tab().loading);
    cx.update_window(f.window.into(), |_, _, c| {
        f.view.update(c, |d, _| {
            d.cfg.autosave_ms = 10_000;
            d.tab_mut().s.autosave = true;
        })
    })
    .unwrap();
    f.key(cx, "ctrl-end");
    f.type_in(cx, " + edit");
    f.run(cx, Cmd::Toggle("readonly"));
    f.wait_for(cx, |d| !d.tab().saving);
    f.run(cx, Cmd::SaveAll);
    f.wait_for(cx, |d| {
        !d.tab().saving && d.presentation.saving_all.is_none()
    });
    cx.update(|c| {
        let d = f.view.read(c);
        let t = d.tab();
        assert!(t.s.readonly && t.dirty);
        assert_eq!(t.saved_draft, t.revision);
        assert_eq!(
            d.store.draft(&t.s.key).unwrap().unwrap().text,
            "original + edit"
        );
        assert!(d.store.history(&path).unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    });
    f.run(cx, Cmd::Toggle("readonly"));
    f.wait_for(cx, |d| !d.tab().saving && !d.tab().dirty);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original + edit");
}

#[gpui_kit::test]
fn multiple_carets_edit_together_and_show_line_ends(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "aa\nbb\ncc");
    f.run(cx, Cmd::Toggle("spaces"));
    cx.update_window(f.window.into(), |_, _, c| {
        f.view.update(c, |d, c| {
            assert!(d.cfg.spaces);
            d.tab().editor.update(c, |e, c| {
                e.set_selected_range(1..1, c);
                e.add_selection(4..4, c);
                e.add_selection(7..7, c);
            });
        })
    })
    .unwrap();
    f.type_in(cx, "X");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "aXa\nbXb\ncXc"));
    f.key(cx, "ctrl-z");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "aa\nbb\ncc"));
}

#[gpui_kit::test]
fn fluent_accent_repaints_controls_without_touching_the_document(cx: &mut TestAppContext) {
    use crate::{fluent, system_color::SystemColors};
    use gpui_kit::component::ActiveTheme;
    let f = Fixture::start(cx);
    f.type_in(cx, "200*100.0");
    f.key(cx, "ctrl-a");
    let original = cx.update(|c| f.view.read(c).tab().revision);
    let blue = SystemColors::default();
    let purple = SystemColors {
        accent: 0x9442cc,
        dark1: 0x7626ab,
        light1: 0xc990f4,
        high_contrast: false,
    };
    for mode in [0, 1, 2, 3] {
        let mut prior = None;
        for sys in [blue, purple] {
            cx.update_window(f.window.into(), |_, w, c| {
                f.view.update(c, |d, c| {
                    d.cfg.theme = mode;
                    fluent::apply(&d.cfg, sys, w, c);
                })
            })
            .unwrap();
            f.frame(cx);
            cx.update(|c| {
                let p = fluent::colors(c);
                let theme = c.theme();
                assert_eq!(p.raw, fluent::color(sys.accent));
                assert_eq!(theme.primary, p.fill);
                assert_eq!(theme.ring, p.fill);
                assert_eq!(
                    theme.highlight_theme.style.editor_active_line_number,
                    Some(p.accent)
                );
                assert_eq!(theme.highlight_theme.style.editor_background, Some(p.main));
                assert_ne!(prior, Some(p.fill));
                prior = Some(p.fill);
                let d = f.view.read(c);
                assert_eq!(d.tab().revision, original);
                assert_eq!(d.calculation(c).as_deref(), Some("20000"));
            });
        }
    }
}

#[gpui_kit::test]
fn sidebar_and_shortcut_activate_the_same_settings_tab(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Sidebar);
    f.key(cx, "ctrl-,");
    cx.update(|c| assert!(f.view.read(c).in_settings()));
    f.run(cx, Cmd::Dismiss);
    f.click_control(cx, "library-settings", (88., 726.));
    cx.update(|c| assert!(f.view.read(c).in_settings()));
}

#[gpui_kit::test]
fn compact_layout_preserves_a_visible_markdown_editor(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.run(cx, Cmd::Language("markdown".into()));
    f.type_in(cx, "# 记录");
    f.run(cx, Cmd::Preview(1));
    f.wait_for(cx, |d| d.tab().preview.contains("记录"));
    cx.update(|c| {
        let d = f.view.read(c);
        let bounds = d.tab().editor.read(c).input_bounds();
        assert!(
            bounds.size.width > px(350.)
                && bounds.size.height > px(150.)
                && bounds.size.height < px(420.),
            "{bounds:?}"
        );
    });
    f.run(cx, Cmd::Panel(Panel::Find));
    f.type_in(cx, "记录");
    cx.update(|c| assert_eq!(f.view.read(c).field("find", c), "记录"));
    f.run(cx, Cmd::Dismiss);
    f.run(cx, Cmd::Sidebar);
    f.run(cx, Cmd::Settings(0));
    f.run(cx, Cmd::Dismiss);
}
impl Fixture {
    fn click_at(&self, cx: &mut TestAppContext, x: f32, y: f32, button: gpui_kit::MouseButton) {
        use gpui_kit::{InputEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};
        cx.update_window(self.window.into(), |_, w, c| {
            let position = point(px(x), px(y));
            let modifiers = w.modifiers();

            for input in [
                MouseMoveEvent {
                    position,
                    modifiers,
                    pressed_button: None,
                }
                .to_platform_input(),
                MouseDownEvent {
                    position,
                    modifiers,
                    button,
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                MouseUpEvent {
                    position,
                    modifiers,
                    button,
                    click_count: 1,
                }
                .to_platform_input(),
            ] {
                w.dispatch_event(input, c);
                w.render_frame(c);
            }
        })
        .unwrap();
        self.frame(cx);
    }
}

// Use window coordinates recorded by the rendered controls. Fallbacks allow
// running the same regression suite without debug selectors in release builds.
impl Fixture {
    fn click_control(&self, cx: &mut TestAppContext, id: &'static str, fallback: (f32, f32)) {
        let mut ctx = gpui_kit::VisualTestContext::from_window(self.window.into(), cx);
        let (x, y) = if cfg!(debug_assertions) {
            let b = ctx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing control {id}"));
            assert!(
                b.size.width > px(15.) && b.size.height >= px(20.),
                "{id}: {b:?}"
            );
            let p = b.center();
            (f32::from(p.x), f32::from(p.y))
        } else {
            fallback
        };
        self.click_at(cx, x, y, gpui_kit::MouseButton::Left);
    }
}

#[gpui_kit::test]
fn fluent_combo_keyboard_commits_or_cancels_without_editing(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.type_in(cx, "200*100.0");
    f.key(cx, "ctrl-a");
    f.run(cx, Cmd::Settings(0));
    f.click_control(cx, "theme-picker", (378., 233.));
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).combo_box.as_ref().unwrap().id,
            "theme-picker"
        )
    });
    f.key(cx, "end");
    cx.update(|c| assert_eq!(f.view.read(c).combo_box.as_ref().unwrap().cursor, 3));
    f.key(cx, "escape");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.combo_box.is_none());
        assert_eq!(d.cfg.theme, 0);
        assert!(d.in_settings());
    });
    f.click_control(cx, "theme-picker", (378., 233.));
    f.key(cx, "down");
    f.key(cx, "down");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.cfg.theme, 2);
        assert!(d.combo_box.is_none());
        assert_eq!(d.calculation(c).as_deref(), Some("20000"));
    });
    f.click_control(cx, "theme-picker", (378., 233.));
    f.click_control(cx, "option-0", (378., 274.));
    cx.update(|c| assert_eq!(f.view.read(c).cfg.theme, 0));
}

#[gpui_kit::test]
fn fluent_language_combo_rebinds_a_translated_command(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.run(cx, Cmd::Settings(0));
    f.click_control(cx, "locale-picker", (1001., 172.));
    f.key(cx, "end");
    f.key(cx, "enter");
    cx.update(|c| assert_eq!(f.view.read(c).cfg.locale, "en"));
    f.run(cx, Cmd::Settings(4));
    f.run(
        cx,
        Cmd::ShortcutStartCapture(crate::shortcuts::CaptureTarget::InApp("file.new")),
    );
    f.key(cx, "ctrl-alt-f9");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.is_capturing_shortcut());
        assert_eq!(d.cfg.keys.get("file.new").map(String::as_str), Some("ctrl-alt-f9"));
        assert_eq!(d.shortcut_display_for("file.new"), "Ctrl+Alt+F9");
    });
    // Old binding no longer creates a tab; new binding creates one.
    f.key(cx, "ctrl-n");
    cx.update(|c| assert_eq!(f.view.read(c).tabs.len(), 1));
    f.key(cx, "ctrl-alt-f9");
    cx.update(|c| assert_eq!(f.view.read(c).tabs.len(), 2));
    f.run(cx, Cmd::Locale("zh-CN"));
}

#[gpui_kit::test]
fn fluent_modal_traps_tab_and_restores_focus(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.key(cx, "ctrl-g");
    for i in 0..3 {
        f.key(cx, "tab");
        cx.update_window(f.window.into(), |_, w, c| {
            let d = f.view.read(c);
            assert_eq!(d.panel, Panel::Go);
            if i < 2 {
                assert!(d.dialog_buttons[i].is_focused(w));
            } else {
                assert!(d.fields["jump"].read(c).focus_handle(c).is_focused(w));
            }
        })
        .unwrap();
    }
    f.key(cx, "ctrl-n");
    f.click_at(cx, 320., 22., gpui_kit::MouseButton::Left);
    cx.update(|c| assert_eq!(f.view.read(c).tabs.len(), 1));
    f.key(cx, "escape");
    f.type_in(cx, "focus");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "focus"));
}
#[gpui_kit::test]
fn fluent_tab_menu_is_anchored_and_runs_once(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.click_at(cx, 160., 24., gpui_kit::MouseButton::Right);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Popup);
        assert_eq!(d.popup_anchor.x, px(160.));
    });
    f.key(cx, "down");
    f.key(cx, "enter");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert!(d.tab().s.pin);
        assert_eq!(d.tabs.len(), 1);
        assert_eq!(d.tab().text(c), "");
    });
    f.click_at(cx, 128., 22., gpui_kit::MouseButton::Right);
    f.click_at(cx, 691., 277., gpui_kit::MouseButton::Left);
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
}
#[gpui_kit::test]
fn fluent_switch_and_encoding_options_in_compact_window(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.run(cx, Cmd::Panel(Panel::Format));
    let bom = cx.update(|c| f.view.read(c).tab().format.bom);
    f.click_control(cx, "switch-字节顺序标记（BOM）", (397., 218.));
    cx.update(|c| assert_ne!(f.view.read(c).tab().format.bom, bom));
    f.click_control(cx, "batch-encoding", (315., 559.));
    f.key(cx, "end");
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).combo_box.as_ref().unwrap().cursor,
            flash_store::Encoding::ALL.len()
        )
    });
    f.click_at(cx, 60., 410., gpui_kit::MouseButton::Left);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Format);
        assert!(d.combo_box.is_none());
    });
}
#[gpui_kit::test]
fn fluent_settings_long_translations_fit_beside_icons_and_actions(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    for locale in ["zh-CN", "zh-TW", "en"] {
        f.run(cx, Cmd::Locale(locale));
        for (page, id) in [
            (1, "note-info"),
            (2, "note-shield-check"),
            (3, "portable-formats-hint"),
            (4, "keys-hint"),
        ] {
            f.run(cx, Cmd::Settings(page));
            if page == 3 {
                // The portable build shows the opt-in format guidance after
                // the asynchronous Windows query has completed.
                f.wait_for(cx, |d| d.integration.loaded);
            }
            if cfg!(debug_assertions) {
                let mut window = gpui_kit::VisualTestContext::from_window(f.window.into(), cx);
                let b = window
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("{locale} {id}"));
                assert!(
                    b.size.width > px(120.) && b.right() <= px(470.),
                    "{locale} {id} {b:?}"
                );
                if page == 4 {
                    let act = window.debug_bounds("keys-reset-all").unwrap();
                    assert!(
                        act.left() > b.right() && act.right() <= px(470.),
                        "{locale} {b:?} {act:?}"
                    );
                }
            }
        }
    }
    f.run(cx, Cmd::Locale("zh-CN"));
}
