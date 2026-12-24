//! Exercise asynchronous delivery with GPUI's deterministic executor. Supply
//! the OS selection over a channel so automated tests never open real windows.
use super::*;
use std::{fs, path::PathBuf};

fn picker<T: 'static>(
    f: &Fixture,
    cx: &mut TestAppContext,
    done: impl FnOnce(
        &mut Desk,
        T,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<Desk>,
    ) -> anyhow::Result<()>
    + 'static,
) -> async_channel::Sender<Option<T>> {
    let (tx, rx) = async_channel::bounded(1);
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.pick(w, c, async move { rx.recv().await.unwrap() }, done);
            assert!(d.picking);
        });
    })
    .unwrap();
    f.frame(cx);
    tx
}

#[gpui_kit::test]
fn cancelled_picker_keeps_its_owner_and_ignores_duplicate_shortcuts(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "保留当前内容");
    let tx = picker(&f, cx, Desk::open_selected);
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            assert!(!d.window_should_close(w, c));
            assert!(!d.shutdown(w, c));
            d.pick(
                w,
                c,
                async { panic!("second picker started") },
                |_, _: (), _, _| Ok(()),
            );
        });
    })
    .unwrap();
    f.key(cx, "ctrl-o");
    tx.try_send(None).unwrap();
    f.frame(cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.picking && !d.quitting && d.tabs.len() == 1);
        assert_eq!(d.tab().text(c), "保留当前内容");
    });
}

#[gpui_kit::test]
fn file_picker_opens_multiple_files_and_reuses_existing_tabs(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let a = f._home.path().join("中文 路径.txt");
    let b = f._home.path().join("第二份.md");
    fs::write(&a, "TestA").unwrap();
    fs::write(&b, "# TestB").unwrap();
    let tx = picker(&f, cx, Desk::open_selected);
    tx.try_send(Some(vec![
        a.clone().into(),
        b.clone().into(),
        a.clone().into(),
    ]))
    .unwrap();
    f.wait_for(cx, |d| !d.picking && d.tabs.iter().all(|t| !t.loading));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.iter().filter(|t| t.path() == Some(&a)).count(), 1);
        assert_eq!(d.tab().text(c), "TestA");
        assert_eq!(
            d.tabs
                .iter()
                .find(|t| t.path() == Some(&b))
                .unwrap()
                .text(c),
            "# TestB"
        );
    });
}

#[gpui_kit::test]
fn first_launch_with_files_selects_the_last_without_a_temporary_note(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("首个.txt");
    let b = dir.path().join("second.txt");
    fs::write(&a, "甲").unwrap();
    fs::write(&b, "乙").unwrap();
    let launch = Launch {
        files: vec![a.clone(), b.clone()],
        ..Default::default()
    };
    let f = Fixture::launch(cx, 900., launch);
    f.wait_for(cx, |d| d.tabs.iter().all(|t| !t.loading));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.len(), 2);
        assert_eq!(d.tabs[0].path(), Some(a.as_path()));
        assert_eq!(d.tabs[0].text(c), "甲");
        assert_eq!(d.tab().path(), Some(b.as_path()));
        assert_eq!(d.tab().text(c), "乙");
        assert!(d.tabs.iter().all(|t| t.writable() && !t.dirty));
    });
}

#[gpui_kit::test]
fn dense_plain_text_keeps_editing_and_respects_explicit_wrap(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "other");
    let path = f._home.path().join("many.txt");
    let text = ("x".repeat(65) + "\n").repeat(2048);
    fs::write(&path, &text).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| {
        let d = f.view.read(c);
        let t = d.tab();
        assert!(t.writable() && !t.dirty && !t.s.wrap);
        assert!(d.tabs[0].s.wrap && d.cfg.wrap_for("plain"));
        assert_eq!(t.text(c), text);
    });
    f.run(cx, Cmd::Toggle("wrap"));
    let next = f._home.path().join("next.txt");
    fs::write(&next, &text).unwrap();
    f.run(cx, Cmd::OpenPath(next));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.tab().s.wrap && d.tabs[1].s.wrap);
        assert_eq!(d.tab().text(c), text);
    });
}

#[gpui_kit::test]
fn background_open_wraps_only_after_the_tab_has_a_width(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 750.);
    let a = f._home.path().join("background.txt");
    let b = f._home.path().join("active.txt");
    let line = "When the editor has a real width it can wrap the text. ".repeat(100);
    fs::write(&a, &line).unwrap();
    fs::write(&b, "active").unwrap();
    let tx = picker(&f, cx, Desk::open_selected);
    tx.try_send(Some(vec![a.clone().into(), b.into()])).unwrap();
    f.wait_for(cx, |d| !d.picking && d.tabs.iter().all(|t| !t.loading));
    cx.update(|c| {
        let d = f.view.read(c);
        let tab = d.tabs.iter().find(|t| t.path() == Some(&a)).unwrap();
        let ed = tab.editor.read(c);
        assert!(tab.s.wrap && !tab.dirty && tab.writable());
        assert_eq!(tab.text(c), line);
        assert!(ed.text_bounds().is_none());
        assert!(ed.display_map().wrap_row_count() <= 1);
        assert_eq!(d.tab().text(c), "active");
    });
    f.run(cx, Cmd::OpenPath(a));
    cx.update(|c| {
        let d = f.view.read(c);
        let ed = d.tab().editor.read(c);
        assert!(ed.display_map().wrap_row_count() > 1);
        assert!(ed.display_map().wrap_row_count() < line.len() / 3);
        assert_eq!(d.tab().text(c), line);
    });
}

#[gpui_kit::test]
fn delayed_save_as_writes_only_the_original_tab(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "First");
    let (key, revision) = cx.update(|c| {
        let t = f.view.read(c).tab();
        (t.s.key.clone(), t.revision)
    });
    let tx = picker(&f, cx, move |d, file: PathBuf, _, c| {
        d.save_selected(&key, revision, false, file, c)
    });
    f.run(cx, Cmd::New);
    f.type_in(cx, "Second");
    let dest = f._home.path().join("原始文档.txt");
    tx.try_send(Some(dest.clone())).unwrap();
    f.wait_for(cx, |d| !d.picking && !d.tabs[0].saving);
    assert_eq!(fs::read_to_string(&dest).unwrap(), "First");
    cx.update(|c| {
        let d = f.view.read(c);
        // The temp path may start with Windows' 8.3 user name, while the
        // store returns its normalized long spelling after saving the copy.
        assert_eq!(
            fs::canonicalize(d.tabs[0].path().unwrap()).unwrap(),
            fs::canonicalize(&dest).unwrap()
        );
        assert_eq!(d.tab().text(c), "Second");
    });
}

#[gpui_kit::test]
fn stale_save_as_never_overwrites_or_closes_the_changed_note(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "original");
    let (key, revision) = cx.update(|c| {
        let t = f.view.read(c).tab();
        (t.s.key.clone(), t.revision)
    });
    let tx = picker(&f, cx, move |d, file: PathBuf, _, c| {
        d.save_selected(&key, revision, true, file, c)
    });
    f.type_in(cx, " updated");
    let dest = f._home.path().join("existing.txt");
    fs::write(&dest, "existing").unwrap();
    tx.try_send(Some(dest.clone())).unwrap();
    f.frame(cx);
    assert_eq!(fs::read_to_string(dest).unwrap(), "existing");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.picking && !d.quitting && d.closing.is_empty());
        assert_eq!(d.tab().text(c), "original updated");
    });

    // A fresh, confirmed request may now close the document, after the copy
    // is safely written. A failed earlier request must not poison the retry.
    let (key, revision) = cx.update(|c| {
        let t = f.view.read(c).tab();
        (t.s.key.clone(), t.revision)
    });
    let original = key.clone();
    let dest = f._home.path().join("accepted.txt");
    let tx = picker(&f, cx, move |d, file: PathBuf, _, c| {
        d.save_selected(&key, revision, true, file, c)
    });
    tx.try_send(Some(dest.clone())).unwrap();
    f.wait_for(cx, |d| d.index(&original).is_none());
    assert_eq!(fs::read_to_string(dest).unwrap(), "original updated");
}

#[gpui_kit::test]
fn renamed_note_keeps_filename_as_tab_title_on_edit_and_reopen(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "- AI助手无法复制\n正文");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| {
        !d.tab().dirty && !d.tab().saving && d.tab().path().is_some()
    });
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.title, "- AI助手无法复制");
        assert!(t.doc.as_ref().unwrap().automatic);
    });

    f.run(cx, Cmd::Name);
    cx.update_window(f.window.into(), |_, w, c| {
        let field = f.view.read(c).fields["value"].clone();
        field.update(c, |e, c| e.set_value("记事本问题.md", w, c));
    })
    .unwrap();
    f.run(cx, Cmd::Rename);
    f.wait_for(cx, |d| {
        !d.tab().saving
            && d.tab()
                .path()
                .is_some_and(|p| p.file_name().and_then(|n| n.to_str()) == Some("记事本问题.md"))
    });
    let renamed = cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.title, "记事本问题.md");
        assert!(!t.doc.as_ref().unwrap().automatic);
        assert!(!t.auto_titled());
        t.path().unwrap().to_owned()
    });

    f.type_in(cx, "\n补充一行");
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.title, "记事本问题.md");
    });
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().dirty && !d.tab().saving);
    f.run(cx, Cmd::Close(0));
    f.run(cx, Cmd::OpenPath(renamed));
    f.wait_for(cx, |d| !d.tab().loading && d.tab().doc.is_some());
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.title, "记事本问题.md");
        assert!(!t.auto_titled());
        assert!(!t.doc.as_ref().unwrap().automatic);
    });
}

#[gpui_kit::test]
fn trash_confirmation_runs_asynchronously_without_blocking_cursor(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "待删除笔记");
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| {
        !d.tab().dirty && !d.tab().saving && d.library.len() == 1
    });
    let id = cx.update(|c| f.view.read(c).library[0].id.clone());

    f.type_in(cx, " 未保存");
    f.run(cx, Cmd::Trash(id.clone()));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.picking);
        let expected = crate::i18n::message("笔记含未保存修改，请先保存");
        assert!(
            d.toast
                .as_ref()
                .is_some_and(|t| t.warning && t.text == expected),
            "unexpected toast: {:?}",
            d.toast.as_ref().map(|t| (&t.text, t.warning))
        );
    });

    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().dirty && !d.tab().saving);

    let tx = picker(&f, cx, |d, id: String, _, c| d.finish_trash(id, c));
    cx.executor().advance_clock(Duration::from_secs(1));
    f.frame(cx);
    cx.update(|c| assert!(f.view.read(c).picking));

    tx.try_send(Some(id)).unwrap();
    f.wait_for(cx, |d| d.trash.len() == 1 && d.library.is_empty());
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.picking);
        assert_eq!(d.tabs.len(), 1);
        assert!(d.tab().path().is_none());
    });
}
