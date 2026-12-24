use super::*;
use gpui_kit::{
    InputEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, point,
};

fn at(f: &Fixture, cx: &mut TestAppContext, offset: usize) -> Point<Pixels> {
    cx.update(|c| {
        let e = f.view.read(c).tab().editor.read(c);
        e.range_to_bounds(&(offset..offset + 1)).unwrap().center()
    })
}

fn pointer(
    f: &Fixture,
    cx: &mut TestAppContext,
    start: Point<Pixels>,
    end: Point<Pixels>,
    clicks: usize,
    [modifiers, release]: [Modifiers; 2],
) {
    cx.update_window(f.window.into(), |_, w, c| {
        let button = MouseButton::Left;
        let drag = MouseMoveEvent {
            position: end,
            pressed_button: Some(button),
            modifiers,
        };
        let mut events = vec![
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
                click_count: clicks,
                first_mouse: false,
            }
            .to_platform_input(),
        ];
        if start != end {
            events.push(drag.to_platform_input());
        }
        events.push(
            MouseUpEvent {
                position: end,
                button,
                modifiers: release,
                click_count: clicks,
            }
            .to_platform_input(),
        );
        for ev in events {
            w.dispatch_event(ev, c);
            w.render_frame(c);
        }
    })
    .unwrap();
    f.frame(cx);
}

fn finish_click(f: &Fixture, cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_secs(5));
    f.frame(cx);
}

#[gpui_kit::test]
fn plain_click_places_the_caret_and_only_ctrl_click_opens_the_link(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let prefix = "详见：";
    let url = "https://example.net/docs?x=1&y=2#ref";
    let text = format!("{prefix}{url}。");
    f.type_in(cx, &text);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(
            d.presentation.links.painted(c),
            vec![prefix.len()..prefix.len() + url.len()]
        );
        assert_eq!(d.tab().text(c), text);
    });
    let offset = prefix.len() + 10;
    let hit = at(&f, cx, offset);
    // Clicking on empty space to the right must not open the preceding link.
    let blank = hit + point(px(520.), px(0.));
    pointer(&f, cx, blank, blank, 1, [Modifiers::control(); 2]);
    assert_eq!(cx.opened_url(), None);
    pointer(&f, cx, hit, hit, 1, [Modifiers::none(); 2]);
    assert_eq!(cx.opened_url(), None);
    finish_click(&f, cx);
    assert_eq!(cx.opened_url(), None);
    cx.update(|c| {
        let editor = f.view.read(c).tab().editor.read(c);
        assert!(editor.selected_range().is_empty());
        // The middle of the glyph may snap to either adjoining caret.
        assert!((offset..=offset + 1).contains(&editor.cursor()));
    });
    pointer(&f, cx, hit, hit, 1, [Modifiers::control(); 2]);
    assert_eq!(cx.opened_url().as_deref(), Some(url));
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), text));
    f.key(cx, "ctrl-a");
    f.type_in(cx, "普通文本");
    cx.update(|c| assert!(f.view.read(c).presentation.links.painted(c).is_empty()));
}

#[gpui_kit::test]
fn link_requires_ctrl_alone_on_both_press_and_release_without_dragging(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "https://example.net/readme");
    let hit = at(&f, cx, 10);
    let ctrl = Modifiers::control();
    let shift_ctrl = Modifiers {
        shift: true,
        ..ctrl
    };
    for keys in [
        [ctrl, Modifiers::none()],
        [Modifiers::none(), ctrl],
        [ctrl, shift_ctrl],
        [shift_ctrl, ctrl],
    ] {
        pointer(&f, cx, hit, hit, 1, keys);
        finish_click(&f, cx);
        assert_eq!(cx.opened_url(), None);
    }
    let end = at(&f, cx, 16);
    pointer(&f, cx, hit, end, 1, [ctrl; 2]);
    finish_click(&f, cx);
    assert_eq!(cx.opened_url(), None);
}

#[gpui_kit::test]
fn links_allow_drag_double_click_and_typing(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let text = "www.example.net/readme";
    f.type_in(cx, text);
    let start = at(&f, cx, 4);
    let end = at(&f, cx, 10);
    let plain = [Modifiers::none(); 2];
    pointer(&f, cx, start, end, 1, plain);
    finish_click(&f, cx);
    cx.update(|c| assert!(!f.view.read(c).tab().selection(c).is_empty()));
    pointer(&f, cx, start, start, 1, plain); // dismiss the existing selection
    finish_click(&f, cx);
    assert_eq!(cx.opened_url(), None);
    pointer(&f, cx, start, start, 1, plain);
    pointer(&f, cx, start, start, 2, plain);
    finish_click(&f, cx);
    assert_eq!(cx.opened_url(), None);
    cx.update(|c| assert!(!f.view.read(c).tab().selection(c).is_empty()));
    pointer(&f, cx, start, start, 1, plain);
    let caret = cx.update(|c| f.view.read(c).tab().editor.read(c).cursor());
    f.type_in(cx, "a");
    finish_click(&f, cx);
    assert_eq!(cx.opened_url(), None);
    let mut edited = String::from(text);
    edited.insert(caret, 'a');
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), edited));
}

#[gpui_kit::test]
fn ctrl_click_follows_wrapped_markdown_source_link_without_delay(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    f.run(cx, Cmd::Language("markdown".into()));
    let link = format!("www.example.net/{}?x=1&y=2", "part/".repeat(22));
    let text = format!("[网址]({link})");
    f.type_in(cx, &text);
    let start = at(&f, cx, text.find("www").unwrap());
    let hit = at(&f, cx, text.find("x=1").unwrap());
    assert!(hit.y > start.y);
    pointer(&f, cx, hit, hit, 1, [Modifiers::none(); 2]);
    finish_click(&f, cx);
    assert_eq!(cx.opened_url(), None);
    pointer(&f, cx, hit, hit, 1, [Modifiers::control(); 2]);
    assert_eq!(cx.opened_url(), Some(format!("https://{link}")));
}

#[gpui_kit::test]
fn scroll_refreshes_links_with_stationary_caret_and_hex_clears_them(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let first = "https://example.org/";
    let last = "www.example.net/end";
    let text = format!(
        "{first}\n{}{last}",
        "text before the final link\n".repeat(3200)
    );
    let path = f._home.path().join("links.txt");
    std::fs::write(&path, &text).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    let painted =
        |cx: &mut TestAppContext| cx.update(|c| f.view.read(c).presentation.links.painted(c));
    assert_eq!(painted(cx), vec![0..first.len()]);
    cx.update(|c| {
        let editor = f.view.read(c).tab().editor.clone();
        editor.update(c, |e, c| e.set_scroll_y_f64(-1.0e9, c));
    });
    f.frame(cx);
    cx.update(|c| {
        f.view.update(c, |d, c| {
            assert_eq!(d.tab().editor.read(c).cursor(), 0);
            d.update_presentation(c);
        })
    });
    f.frame(cx);
    assert_eq!(painted(cx), vec![text.len() - last.len()..text.len()]);
    f.run(cx, Cmd::Hex);
    f.wait_for(cx, |d| d.tab().hex());
    assert!(painted(cx).is_empty());
    f.run(cx, Cmd::Reload);
    f.wait_for(cx, |d| !d.tab().hex());
    assert!(!painted(cx).is_empty());
}

#[gpui_kit::test]
fn image_link_underlines_path_ctrl_clicks_to_viewer_and_hovers_preview(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let root = cx.update(|c| f.view.read(c).store.root().to_path_buf());
    let assets = root.join("assets");
    let note_dir = root.join("2026-12");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::create_dir_all(&note_dir).unwrap();
    let bmp_path = assets.join("sample.bmp");
    let img = image::RgbaImage::from_pixel(32, 24, image::Rgba([0x20, 0x80, 0xe0, 0xff]));
    image::DynamicImage::ImageRgba8(img)
        .save_with_format(&bmp_path, image::ImageFormat::Bmp)
        .unwrap();
    let note_path = note_dir.join("note.md");
    let rel = "../assets/sample.bmp";
    let text = format!("![图片]({rel})");
    std::fs::write(&note_path, &text).unwrap();

    f.run(cx, Cmd::OpenPath(note_path));
    f.wait_for(cx, |d| !d.tab().loading);

    let start = text.find(rel).unwrap();
    cx.update(|c| {
        assert_eq!(
            f.view.read(c).presentation.links.painted(c),
            vec![start..start + rel.len()]
        );
    });

    // Plain hover opens the debounced preview card.
    let hit = at(&f, cx, start + 4);
    cx.update_window(f.window.into(), |_, w, c| {
        w.dispatch_event(
            MouseMoveEvent {
                position: hit,
                pressed_button: None,
                modifiers: Modifiers::none(),
            }
            .to_platform_input(),
            c,
        );
        w.render_frame(c);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(250));
    f.frame(cx);
    cx.update(|c| {
        assert!(
            f.view.read(c).presentation.links.has_hover(),
            "expected hover preview card after 250ms"
        );
    });

    // Pressing plain click dismisses hover and never opens the image.
    pointer(&f, cx, hit, hit, 1, [Modifiers::none(); 2]);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.presentation.links.has_hover());
        assert_eq!(d.tabs.len(), 1);
    });

    // Ctrl+click opens the image in FlashNote's built-in image viewer tab.
    pointer(&f, cx, hit, hit, 1, [Modifiers::control(); 2]);
    f.wait_for(cx, |d| {
        d.tabs.len() == 2 && d.tab().viewing() && d.tab().viewer.as_ref().is_some_and(|v| v.is_image())
    });
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(
            d.tab().path().and_then(|p| p.file_name()).and_then(|n| n.to_str()),
            Some("sample.bmp")
        );
    });
    // HTML <img src="..."> also receives an underline decoration.
    let html_note = root.join("html_img.md");
    let html_src = "assets/sample.bmp";
    let html_text = format!("<img src=\"{html_src}\" alt=\"demo\">");
    std::fs::write(&html_note, &html_text).unwrap();
    f.run(cx, Cmd::OpenPath(html_note));
    f.wait_for(cx, |d| !d.tab().loading);
    let h_start = html_text.find(html_src).unwrap();
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(
            d.presentation
                .links
                .active_painted(d.tab().editor.entity_id(), c),
            vec![h_start..h_start + html_src.len()]
        );
    });
    cx.update(|c| {
        f.view.update(c, |d, c| d.presentation.links.release_media(c));
        assert!(!f.view.read(c).presentation.links.has_hover());
    });
}
