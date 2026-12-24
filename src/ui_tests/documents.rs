use super::*;
use std::io::Write;

#[gpui_kit::test]
fn office_preview_hex_and_lazy_tab_switching_preserve_the_source(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "保留这个标签");
    let path = f._home.path().join("周报.DOCX");
    let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    z.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    z.write_all(
        "<w:document><w:body><w:p><w:r><w:t>周报</w:t></w:r></w:p></w:body></w:document>"
            .as_bytes(),
    )
    .unwrap();
    drop(z.finish().unwrap());
    let bytes = std::fs::read(&path).unwrap();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.viewing() && !t.writable());
        let sheet = t.viewer.as_ref().unwrap().sheet.as_ref().unwrap();
        assert!(matches!(&sheet.blocks[0],crate::preview::Content::Text(s) if s=="周报"));
    });
    f.run(cx, Cmd::Hex);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.hex() && !t.viewing() && !t.writable());
        assert!(t.text(c).starts_with("00000000  50 4B"));
    });
    f.run(cx, Cmd::Document);
    f.run(cx, Cmd::Zoom(1.));
    f.run(cx, Cmd::Tab(0));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().text(c), "保留这个标签");
        assert!(d.tabs[1].viewer.as_ref().unwrap().sheet.is_none());
        assert_eq!(d.cfg.font_size, 16.);
    });
    f.run(cx, Cmd::Tab(1));
    f.wait_for(cx, |d| {
        d.tab().viewer.as_ref().is_some_and(|v| v.sheet.is_some())
    });
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[gpui_kit::test]
fn pdf_page_navigation_zoom_and_error_recovery(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    let path = f._home.path().join("测试.pdf");
    std::fs::write(&path, crate::pdf::tests::sample()).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    let first = cx.update(|c| {
        let t = f.view.read(c).tab();
        let v = t.viewer.as_ref().unwrap();
        assert!(t.viewing() && !t.writable(), "{:?}", v.error);
        assert_eq!(v.sheet.as_ref().unwrap().total, 2);
        let crate::preview::Content::Picture(picture, _) = &v.sheet.as_ref().unwrap().blocks[0]
        else {
            panic!("missing PDF bitmap")
        };
        std::sync::Arc::downgrade(picture)
    });
    f.key(cx, "pagedown");
    f.run(cx, Cmd::Zoom(1.));
    assert!(
        first.upgrade().is_none(),
        "previous bitmap retained after navigation"
    );
    let second = cx.update(|c| {
        let v = f.view.read(c).tab().viewer.as_ref().unwrap();
        assert_eq!((v.sheet.as_ref().unwrap().index, v.zoom), (1, 115));
        let crate::preview::Content::Picture(picture, _) = &v.sheet.as_ref().unwrap().blocks[0]
        else {
            panic!("missing PDF bitmap")
        };
        std::sync::Arc::downgrade(picture)
    });
    f.run(cx, Cmd::Hex);
    f.run(cx, Cmd::Encoding(flash_store::Encoding::Utf8, true));
    assert!(second.upgrade().is_none(), "bitmap retained in HEX");
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| assert!(f.view.read(c).tab().hex() && !f.view.read(c).tab().writable()));
    f.run(cx, Cmd::Document);
    cx.update(|c| assert_eq!(f.view.read(c).tab().s.document_page, 1));
    f.run(cx, Cmd::ShowSettings);
    cx.update(|c| {
        assert!(
            f.view
                .read(c)
                .tab()
                .viewer
                .as_ref()
                .unwrap()
                .sheet
                .is_none()
        )
    });
    f.run(cx, Cmd::CloseSettings);
    f.wait_for(cx, |d| {
        d.tab()
            .viewer
            .as_ref()
            .is_some_and(|v| v.sheet.as_ref().is_some_and(|p| p.index == 1))
    });
    let broken = f._home.path().join("坏文件.xlsx");
    std::fs::write(&broken, b"PK\x03\x04\x01").unwrap();
    f.run(cx, Cmd::OpenPath(broken));
    f.wait_for(cx, |d| {
        d.tab().viewer.as_ref().is_some_and(|v| v.error.is_some())
    });
    f.run(cx, Cmd::Hex);
    cx.update(|c| assert!(f.view.read(c).tab().text(c).contains("50 4B 03 04 01")));
}

#[gpui_kit::test]
fn large_wrap_is_page_bounded_and_does_not_change_other_tabs(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "other");
    let path = f._home.path().join("large.txt");
    let line = "0123456789长行".repeat(18) + "\n";
    let count = 21 * 1024 * 1024 / line.len();
    std::fs::write(&path, line.repeat(count)).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| d.tab().big.is_some());
    let check = |cx: &mut TestAppContext| {
        cx.update(|c| {
            let d = f.view.read(c);
            let t = d.tab();
            assert!(!t.writable() && t.big.as_ref().unwrap().allow_edit);
            assert!(t.editor.read(c).text().len() <= crate::reader::PAGE);
            assert!(d.cfg.wrap_for("plain") && d.tabs[0].s.wrap);
        })
    };
    check(cx);
    f.run(cx, Cmd::LargeNotice(true));
    let started = Instant::now();
    f.run(cx, Cmd::Toggle("wrap"));
    cx.update(|c| assert!(f.view.read(c).tab().wrapping));
    cx.update_window(f.window.into(), |_, w, c| w.simulate_next_frame(c))
        .unwrap();
    f.wait_for(cx, |d| !d.tab().wrapping);
    eprintln!(
        "21 MiB paged text: wrap action through test frame {:?}",
        started.elapsed()
    );
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.tab().s.wrap && !d.cfg.large_notice);
    });
    f.run(cx, Cmd::Page(1));
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.start > 0);
    check(cx);
    f.run(cx, Cmd::Toggle("wrap"));
    f.run(cx, Cmd::Tab(0));
    cx.update_window(f.window.into(), |_, w, c| w.simulate_next_frame(c))
        .unwrap();
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "other"));
    f.run(cx, Cmd::Tab(1));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.tab().s.wrap && d.tabs[0].s.wrap);
    });
}

#[gpui_kit::test]
fn large_edit_requires_opt_in_and_wrap_cannot_drop_changes(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("编辑.txt");
    let body = ("a".repeat(1023) + "\n").repeat(4096);
    std::fs::write(&path, &body).unwrap();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| d.tab().big.is_some());
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.big.as_ref().unwrap().notice && !t.writable());
    });
    let started = Instant::now();
    f.run(cx, Cmd::LargeEdit);
    f.wait_for(cx, |d| d.tab().writable());
    eprintln!(
        "4 MiB explicit edit through test frame {:?}",
        started.elapsed()
    );
    f.type_in(cx, "keep");
    f.run(cx, Cmd::Toggle("wrap"));
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.writable() && t.dirty && !t.s.wrap && !t.wrapping);
        assert!(t.text(c).contains("keep"));
    });
    assert_eq!(std::fs::read_to_string(path).unwrap(), body);
}
