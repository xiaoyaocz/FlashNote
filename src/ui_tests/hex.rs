use super::*;
use std::fs;

#[gpui_kit::test]
fn missing_portable_code_font_keeps_monospace_and_the_saved_choice(cx: &mut TestAppContext) {
    use gpui_kit::component::Theme;

    let f = Fixture::start(cx);
    // The headless platform has no installed fonts. GPUI maps the Windows
    // default (Consolas) to its own stand-in there. Compare the resolved theme.
    let expected = cx.update(|c| {
        Theme::update(c, |t| t.mono_font_family = "Consolas".into());
        Theme::global(c).mono_font_family.clone()
    });
    let missing = "FlashNote Test Missing Font";
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.cfg.code_font = missing.into();
            d.theme(w, c);
            assert_eq!(Theme::global(c).mono_font_family, expected);
            assert_eq!(d.cfg.code_font, missing);
        });
    })
    .unwrap();
}

fn binary(f: &Fixture, cx: &mut TestAppContext) -> Vec<u8> {
    let path = f._home.path().join("误标为文本.md");
    let mut data = vec![0u8; 40_017];
    data[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    data[16_382..16_387].copy_from_slice(b"abXYZ");
    data[40_016] = 0xab;
    fs::write(&path, &data).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.hex() && !t.writable() && !t.dirty);
        assert!(t.text(c).starts_with("00000000  89 50 4E 47 0D 0A 1A 0A"));
        assert_eq!(t.s.view, 0);
        assert!(t.doc.is_none());
    });
    data
}

fn put(f: &Fixture, cx: &mut TestAppContext, key: &str, text: &'static str) {
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| d.put(key, text, w, c))
    })
    .unwrap();
}

#[gpui_kit::test]
fn hex_pages_offsets_and_raw_copies(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let bytes = binary(&f, cx);
    f.run(cx, Cmd::Page(1));
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.start == 16_384);
    f.run(cx, Cmd::Page(-1));
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.start == 0);
    f.run(cx, Cmd::Page(2));
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.end == 40_017);
    f.run(cx, Cmd::Panel(Panel::Go));
    put(&f, cx, "jump", "0x3FFF");
    f.run(cx, Cmd::Jump);
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.start == 16_368);
    f.run(cx, Cmd::Bookmark);
    let copy = f._home.path().join("二进制 副本");
    cx.update(|c| {
        f.view.update(c, |d, c| {
            let tab = d.tab();
            assert_eq!(tab.selection(c), "62");
            assert_eq!(tab.s.hex_bookmarks, vec![16_383]);
            assert!(tab.s.bookmarks.is_empty());
            assert!(d.calculation(c).is_none());
            d.save_selected(&tab.s.key.clone(), tab.revision, false, copy.clone(), c)
                .unwrap();
        })
    });
    f.wait_for(cx, |_| copy.exists());
    assert_eq!(fs::read(copy).unwrap(), bytes);
    assert_eq!(
        fs::read(f._home.path().join("误标为文本.md")).unwrap(),
        bytes
    );
}

#[gpui_kit::test]
fn find_bytes_across_pages_and_return_to_plain_text(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 490.);
    binary(&f, cx);
    f.run(cx, Cmd::Panel(Panel::Find));
    put(&f, cx, "find", "61 62 58 59 5A");
    f.run(cx, Cmd::Next(false));
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.start == 16_368);
    cx.update(|c| assert_eq!(f.view.read(c).tab().selection(c), "61"));
    put(&f, cx, "find", "89 50");
    f.run(cx, Cmd::Next(true));
    f.wait_for(cx, |d| d.tab().big.as_ref().unwrap().page.start == 0);
    f.run(cx, Cmd::Dismiss);
    f.run(cx, Cmd::Panel(Panel::Format));
    f.run(cx, Cmd::Dismiss);
    let path = f._home.path().join("任意后缀.bin");
    fs::write(&path, "可编辑的纯文本").unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(!t.hex() && t.writable());
        assert_eq!(t.text(c), "可编辑的纯文本");
    });
    f.run(cx, Cmd::Bookmark);
    f.run(cx, Cmd::Hex);
    f.wait_for(cx, |d| d.tab().hex());
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.s.hex_bookmarks.is_empty());
        assert_eq!(t.s.bookmarks, vec![0]);
    });
    f.run(cx, Cmd::Reload);
    f.wait_for(cx, |d| !d.tab().hex());
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "可编辑的纯文本"));
}

#[gpui_kit::test]
fn no_extension_and_bad_utf8_after_a_valid_prefix(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("LICENSE");
    fs::write(&path, "Plain\nText").unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| assert!(f.view.read(c).tab().writable()));
    let mut bytes = vec![b'a'; 2_000_000];
    bytes[..3].copy_from_slice(b"\xef\xbb\xbf");
    bytes[431_109] = 0xff;
    // Cover both the background long-line index and ordinary strict decoding.
    for name in ["long.txt", "normal.txt"] {
        let path = f._home.path().join(name);
        fs::write(&path, &bytes).unwrap();
        f.run(cx, Cmd::OpenPath(path));
        f.wait_for(cx, |d| !d.tab().loading && d.tab().hex());
        for i in (80..bytes.len()).step_by(80) {
            bytes[i] = b'\n';
        }
    }
}
