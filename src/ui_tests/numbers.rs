use super::*;
use crate::app::Position;

#[test]
fn old_false_default_migrates_once_and_preserves_each_wrap_setting() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("Notes");
    let path = home.path().join("settings.json");
    std::fs::write(
        &path,
        serde_json::json!({
            "line_numbers": false,
            "preferences": {"plain":[false,false],"markdown":[true,false],"rust":[true,true]}
        })
        .to_string(),
    )
    .unwrap();
    let mut cfg = Settings::load(home.path(), root.clone()).unwrap();
    assert!(cfg.line_numbers);
    assert!(!cfg.wrap_for("plain"));
    assert!(cfg.wrap_for("markdown"));
    assert!(cfg.wrap_for("rust"));
    assert!(cfg.preferences.values().all(|p| p.1));
    cfg.set_line_numbers(false);
    std::fs::write(path, serde_json::to_vec(&cfg).unwrap()).unwrap();
    let cfg = Settings::load(home.path(), root).unwrap();
    assert!(!cfg.line_numbers);
    assert!(cfg.wrap_for("rust"));
    assert!(!cfg.wrap_for("plain"));
}

#[gpui_kit::test]
fn line_numbers_follow_one_saved_preference_across_documents(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "one\ntwo");
    let shown = cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.cfg.line_numbers && d.tab().s.numbers);
        d.tab().editor.read(c).line_number_width()
    });
    f.run(cx, Cmd::Toggle("wrap"));
    f.run(cx, Cmd::New);
    cx.update(|c| assert!(!f.view.read(c).tab().s.wrap));
    f.run(cx, Cmd::Language("rust".into()));
    f.run(cx, Cmd::Toggle("wrap"));
    f.run(cx, Cmd::Preview(1));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().s.lang, "markdown");
        assert!(d.tab().s.numbers && d.tab().s.wrap);
        assert!(d.cfg.wrap_for("rust"));
    });
    cx.update(|c| {
        f.view.update(c, |d, _| {
            d.closed.push(Position {
                key: "legacy".into(),
                lang: "plain".into(),
                numbers: false,
                ..Default::default()
            })
        });
    });
    f.run(cx, Cmd::Reopen);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().s.key, "legacy");
        assert!(d.tabs.iter().all(|t| t.s.numbers));
    });
    f.run(cx, Cmd::Toggle("numbers"));
    f.run(cx, Cmd::Tab(0));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.tabs.iter().all(|t| !t.s.numbers));
        assert!(d.tab().editor.read(c).line_number_width() < shown);
        let saved = Settings::load(d.store.data_dir(), d.cfg.root.clone()).unwrap();
        assert!(!saved.line_numbers);
        assert!(saved.wrap_for("rust"));
        assert!(!saved.wrap_for("plain"));
    });
    f.run(cx, Cmd::New);
    for lang in ["markdown", "plain", "rust"] {
        f.run(cx, Cmd::Language(lang.into()));
        cx.update(|c| assert!(!f.view.read(c).tab().s.numbers));
    }
    f.run(cx, Cmd::Toggle("numbers"));
    cx.update(|c| assert!(f.view.read(c).tabs.iter().all(|t| t.s.numbers)));
}

#[gpui_kit::test]
fn paged_reader_uses_physical_rows_and_hides_its_gutter_on_toggle(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("one-long-line.log");
    // An uninterrupted 64 KiB sample triggers the production page reader.
    std::fs::write(&path, format!("{}\nsecond\nthird", "x".repeat(70_000))).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| d.tab().big.is_some());
    let left = cx.update(|c| {
        let t = f.view.read(c).tab();
        let page = &t.big.as_ref().unwrap().page;
        assert!(t.s.numbers);
        assert!(!page.wraps.is_empty());
        assert_eq!(page.line_at(1), Some(1));
        assert_eq!(page.line_at(page.wraps.len() as u32 + 1), Some(2));
        t.editor.read(c).input_bounds().left()
    });
    f.run(cx, Cmd::Toggle("numbers"));
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(!t.s.numbers);
        assert!(t.editor.read(c).input_bounds().left() < left);
    });
    f.run(cx, Cmd::Toggle("numbers"));
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).tab().editor.read(c).input_bounds().left(),
            left
        )
    });
}
