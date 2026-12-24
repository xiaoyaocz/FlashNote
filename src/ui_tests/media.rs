use super::*;
use crate::{commands::MediaCmd, image_view::CanvasBg};

fn write_png(path: &std::path::Path, w: u32, h: u32, color: [u8; 4]) -> Vec<u8> {
    let mut img = image::RgbaImage::new(w, h);
    for p in img.pixels_mut() {
        *p = image::Rgba(color);
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let out = bytes.into_inner();
    std::fs::write(path, &out).unwrap();
    out
}

#[gpui_kit::test]
fn image_preview_controls_hex_and_texture_release(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    f.type_in(cx, "keep text tab");
    let png_path = f._home.path().join("photo.png");
    let raw = write_png(&png_path, 4, 2, [20, 120, 240, 255]);
    f.run(cx, Cmd::OpenPath(png_path.clone()));
    f.wait_for(cx, |d| {
        d.tab()
            .viewer
            .as_ref()
            .is_some_and(|v| v.image.as_ref().is_some_and(|iv| iv.frame.is_some()))
    });

    let first_tex = cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.viewing() && !t.writable());
        let iv = t.viewer.as_ref().unwrap().image.as_ref().unwrap();
        let frame = iv.frame.as_ref().unwrap();
        assert_eq!(frame.format, "PNG");
        assert_eq!((frame.orig_width, frame.orig_height), (4, 2));
        std::sync::Arc::downgrade(&frame.image)
    });

    // Rotate 90° CW swaps dimensions and replaces previous texture.
    f.run(cx, Cmd::Media(MediaCmd::Rotate(true)));
    f.wait_for(cx, |d| {
        d.tab()
            .viewer
            .as_ref()
            .and_then(|v| v.image.as_ref())
            .and_then(|iv| iv.frame.as_ref())
            .is_some_and(|fr| (fr.orig_width, fr.orig_height) == (2, 4))
    });
    assert!(
        first_tex.upgrade().is_none(),
        "previous image bitmap leaked after rotate"
    );

    // Cycle background mode and zoom.
    f.run(cx, Cmd::Media(MediaCmd::BgCycle));
    cx.update(|c| {
        let iv = f
            .view
            .read(c)
            .tab()
            .viewer
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap();
        assert_eq!(iv.canvas.bg, CanvasBg::Light);
    });
    f.run(cx, Cmd::Media(MediaCmd::ZoomActual));
    f.run(cx, Cmd::Media(MediaCmd::ZoomFit));

    // Switching away releases GPU texture immediately.
    let second_tex = cx.update(|c| {
        let iv = f
            .view
            .read(c)
            .tab()
            .viewer
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap();
        std::sync::Arc::downgrade(&iv.frame.as_ref().unwrap().image)
    });
    f.run(cx, Cmd::Tab(0));
    assert!(
        second_tex.upgrade().is_none(),
        "image bitmap retained while inactive"
    );

    // Switching back re-decodes cleanly.
    f.run(cx, Cmd::Tab(1));
    f.wait_for(cx, |d| {
        d.tab()
            .viewer
            .as_ref()
            .is_some_and(|v| v.image.as_ref().is_some_and(|iv| iv.frame.is_some()))
    });

    // Entering Settings releases bitmap.
    let third_tex = cx.update(|c| {
        let iv = f
            .view
            .read(c)
            .tab()
            .viewer
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap();
        std::sync::Arc::downgrade(&iv.frame.as_ref().unwrap().image)
    });
    f.run(cx, Cmd::ShowSettings);
    assert!(
        third_tex.upgrade().is_none(),
        "image bitmap retained inside settings"
    );
    f.run(cx, Cmd::CloseSettings);
    f.wait_for(cx, |d| {
        d.tab()
            .viewer
            .as_ref()
            .is_some_and(|v| v.image.as_ref().is_some_and(|iv| iv.frame.is_some()))
    });

    // Switching to HEX releases bitmap and shows original bytes.
    let fourth_tex = cx.update(|c| {
        let iv = f
            .view
            .read(c)
            .tab()
            .viewer
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap();
        std::sync::Arc::downgrade(&iv.frame.as_ref().unwrap().image)
    });
    f.run(cx, Cmd::Hex);
    assert!(
        fourth_tex.upgrade().is_none(),
        "image bitmap retained in HEX mode"
    );
    cx.update(|c| assert!(f.view.read(c).tab().text(c).contains("89 50 4E 47")));
    assert_eq!(std::fs::read(&png_path).unwrap(), raw);

    // Corrupt image reports error and falls back cleanly to HEX.
    let bad_path = f._home.path().join("broken.png");
    std::fs::write(&bad_path, b"\x89PNG\r\n\x1a\ncorrupt").unwrap();
    f.run(cx, Cmd::OpenPath(bad_path));
    f.wait_for(cx, |d| {
        d.tab().viewer.as_ref().is_some_and(|v| v.error.is_some())
    });
    f.run(cx, Cmd::Hex);
    cx.update(|c| assert!(f.view.read(c).tab().text(c).contains("89 50 4E 47")));
}

#[gpui_kit::test]
fn svg_split_preview_error_tolerance_edit_and_release(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let svg_path = f._home.path().join("icon.svg");
    let src = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#ff0000"/></svg>"##;
    std::fs::write(&svg_path, src).unwrap();
    f.run(cx, Cmd::OpenPath(svg_path));
    f.wait_for(cx, |d| {
        d.tab().svg.as_ref().is_some_and(|s| s.raster.is_some())
    });

    let initial_tex = cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.s.lang, "svg");
        assert_eq!(t.s.view, 1);
        let svg = t.svg.as_ref().unwrap();
        assert!(svg.error.is_none());
        assert!(svg.parsed.as_ref().unwrap().viewbox.is_none());
        std::sync::Arc::downgrade(&svg.raster.as_ref().unwrap().image)
    });

    // Normalize missing viewBox adds attribute via undoable commit.
    f.run(cx, Cmd::Media(MediaCmd::SvgNormalizeViewBox));
    f.wait_for(cx, |d| {
        d.tab()
            .svg
            .as_ref()
            .is_some_and(|s| s.parsed.as_ref().is_some_and(|p| p.viewbox.is_some()))
    });
    cx.update(|c| {
        assert!(
            f.view
                .read(c)
                .tab()
                .text(c)
                .contains(r#"viewBox="0 0 40 40""#)
        );
    });
    assert!(
        initial_tex.upgrade().is_none(),
        "old SVG texture leaked after update"
    );

    // Format SVG produces indented XML (default 4 spaces).
    f.run(cx, Cmd::Edit(crate::text::Transform::Pretty));
    cx.update(|c| assert!(f.view.read(c).tab().text(c).contains("\n    <rect")));

    // Introducing invalid XML preserves last valid preview image while showing error.
    let valid_tex = cx.update(|c| {
        std::sync::Arc::downgrade(
            &f.view
                .read(c)
                .tab()
                .svg
                .as_ref()
                .unwrap()
                .raster
                .as_ref()
                .unwrap()
                .image,
        )
    });
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            let t = d.tab_mut();
            let len = t.editor.read(c).text().len();
            d.commit(
                0..len,
                "<svg width=\"10\" height=\"10\"><rect></svg>".into(),
                w,
                c,
            )
            .unwrap();
            d.ensure_svg(true, c);
        });
    })
    .unwrap();
    f.wait_for(cx, |d| {
        d.tab().svg.as_ref().is_some_and(|s| s.error.is_some())
    });
    assert!(
        valid_tex.upgrade().is_some(),
        "previous valid SVG render should stay visible on syntax error"
    );

    // Switching to source-only view releases SVG GPU texture.
    f.run(cx, Cmd::Preview(0));
    assert!(
        valid_tex.upgrade().is_none(),
        "SVG texture retained in source-only mode"
    );
}
