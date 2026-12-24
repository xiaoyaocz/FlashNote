use super::*;
use std::fs;

#[gpui_kit::test]
fn csv_table_is_a_read_only_projection_of_unsaved_edits(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("订单.CSV");
    let text = "名称,商品,数量\n01,\"面包,茶\",001";
    fs::write(&path, text).unwrap();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| !d.tab().loading);
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.s.lang, "csv");
        let spans = t.csv.painted(c);
        assert_eq!(spans.len(), 6);
        assert_eq!(&text[spans[4].clone()], "\"面包,茶\"");
    });
    f.key(cx, "ctrl-end");
    f.type_in(cx, "9");
    f.run(cx, Cmd::CsvTable);
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.csv.active());
        assert_eq!(t.csv.test_cell(0, 1, c).as_deref(), Some("面包,茶"));
        assert_eq!(t.csv.test_cell(0, 2, c).as_deref(), Some("0019"));
    });
    if cfg!(debug_assertions) {
        let mut ui = gpui_kit::VisualTestContext::from_window(f.window.into(), cx);
        let center = ui.debug_bounds("csv-cell-0-2").unwrap().center();
        f.click_at(
            cx,
            f32::from(center.x),
            f32::from(center.y),
            gpui_kit::MouseButton::Left,
        );
        f.key(cx, "ctrl-c");
        cx.update(|c| {
            assert_eq!(
                c.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("面包,茶")
            );
        });
    }
    for key in ["ctrl-d", "ctrl-shift-k", "f5"] {
        f.key(cx, key);
        cx.update(|c| {
            let t = f.view.read(c).tab();
            assert!(t.csv.active());
            assert_eq!(t.text(c), format!("{text}9"));
        });
    }
    f.run(cx, Cmd::New);
    cx.update(|c| assert!(!f.view.read(c).tab().csv.active()));
    f.run(cx, Cmd::Tab(0));
    cx.update(|c| assert!(f.view.read(c).tab().csv.active()));
    f.run(cx, Cmd::CsvTable);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.text(c), format!("{text}9"));
        assert!(!t.csv.active());
    });
    assert_eq!(fs::read_to_string(path).unwrap(), text);
    f.run(cx, Cmd::Language("plain".into()));
    cx.update(|c| assert!(f.view.read(c).tab().csv.painted(c).is_empty()));
}

#[gpui_kit::test]
fn csv_colors_follow_scrolling_with_stationary_caret(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("分列.csv");
    let text = format!(
        "id,item,note\n{}123,结束,备注",
        "42,茶,\"一,二\"\n".repeat(6000)
    );
    fs::write(&path, &text).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        let spans = t.csv.painted(c);
        assert!(spans.len() <= 4096);
        assert_eq!(spans[0], 0..2);
        assert!(spans.last().unwrap().end < text.len());
        let editor = t.editor.clone();
        editor.update(c, |e, c| e.set_scroll_y_f64(-1.0e9, c));
    });
    f.frame(cx);
    cx.update(|c| f.view.update(c, |d, c| d.update_presentation(c)));
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.editor.read(c).cursor(), 0);
        let spans = t.csv.painted(c);
        assert!(spans[0].start > 0);
        assert_eq!(&text[spans.last().unwrap().clone()], "备注");
    });
    f.run(cx, Cmd::Hex);
    f.wait_for(cx, |d| d.tab().hex());
    cx.update(|c| assert!(f.view.read(c).tab().csv.painted(c).is_empty()));
}

#[gpui_kit::test]
fn paged_tsv_grid_reads_whole_records_not_inserted_wraps(cx: &mut TestAppContext) {
    let f = Fixture::at_width(cx, 480.);
    let path = f._home.path().join("超长.tsv");
    let value = "0123456789".repeat(32000);
    let text = format!("id\tvalue\tcomment\n01\t{value}\t\"line1\nline2\"");
    fs::write(&path, &text).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    f.run(cx, Cmd::CsvTable);
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.s.lang, "tsv");
        assert!(t.big.is_some());
        assert!(t.csv.painted(c).is_empty());
        assert_eq!(t.csv.test_cell(0, 1, c).as_ref(), Some(&value));
        assert_eq!(t.csv.test_cell(0, 2, c).as_deref(), Some("line1\nline2"));
    });
}

#[gpui_kit::test]
fn large_csv_pages_are_read_only_without_editor_decoration(cx: &mut TestAppContext) {
    use std::io::Write;
    let f = Fixture::start(cx);
    let path = f._home.path().join("导出.csv");
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(b"id,title,value\r\n").unwrap();
    let value = "d".repeat(1001);
    let mut chunk = String::with_capacity(1024 * 1024);
    for i in 0..1024 {
        chunk.push_str(&format!("{i:04},\"example,quote\",{value}\r\n"));
    }
    assert_eq!(chunk.len(), 1024 * 1024);
    for _ in 0..21 {
        file.write_all(chunk.as_bytes()).unwrap();
    }
    drop(file);
    let size = fs::metadata(&path).unwrap().len();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| !d.tab().loading);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.big.is_some() && !t.hex());
        assert!(t.csv.painted(c).is_empty());
        assert!(t.text(c).len() < 1024 * 1024);
    });
    f.run(cx, Cmd::CsvTable);
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert_eq!(t.csv.test_cell(0, 1, c).as_deref(), Some("example,quote"));
        assert_eq!(t.csv.test_cell(254, 0, c).as_deref(), Some("0254"));
        assert!(t.csv.test_cell(255, 0, c).is_none());
    });
    if cfg!(debug_assertions) {
        for (button, expected) in [("csv-page-1", "0255"), ("csv-page--1", "0000")] {
            let mut ui = gpui_kit::VisualTestContext::from_window(f.window.into(), cx);
            let center = ui.debug_bounds(button).unwrap().center();
            f.click_at(
                cx,
                f32::from(center.x),
                f32::from(center.y),
                gpui_kit::MouseButton::Left,
            );
            f.frame(cx);
            cx.update(|c| {
                assert_eq!(
                    f.view.read(c).tab().csv.test_cell(0, 0, c).as_deref(),
                    Some(expected)
                )
            });
        }
    }
    f.run(cx, Cmd::CsvTable);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(!t.csv.active() && !t.writable());
        assert!(t.csv.painted(c).is_empty());
    });
    assert_eq!(fs::metadata(path).unwrap().len(), size);
}

#[gpui_kit::test]
fn csv_table_supports_cell_editing_undo_and_row_column_ops(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let path = f._home.path().join("edit.csv");
    let text = "id,name,qty\n01,apple,007\n02,pear,12";
    fs::write(&path, text).unwrap();
    f.run(cx, Cmd::OpenPath(path));
    f.wait_for(cx, |d| !d.tab().loading);
    f.run(cx, Cmd::CsvTable);
    f.frame(cx);
    if cfg!(debug_assertions) {
        let mut ui = gpui_kit::VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("csv-edit-bar").is_some());
    }
    // Edit cell (0, 1) with a comma and quotes to verify RFC 4180 quoting.
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.start_csv_edit(crate::csv_view::EditTarget::Cell(0, 1), w, c);
            let input = d.tab().csv.test_edit_input().unwrap();
            input.update(c, |st, c| st.set_value("red, \"sweet\"", w, c));
            d.commit_csv_edit(None, w, c).unwrap();
        });
    })
    .unwrap();
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.dirty);
        assert_eq!(t.csv.test_cell(0, 1, c).as_deref(), Some("red, \"sweet\""));
        assert!(t.text(c).contains("\"red, \"\"sweet\"\"\""));
        assert!(t.text(c).contains("007"));
    });
    // Undo via Ctrl+Z stays inside CSV table mode.
    f.key(cx, "ctrl-z");
    f.frame(cx);
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(t.csv.active());
        assert_eq!(t.csv.test_cell(0, 1, c).as_deref(), Some("apple"));
        assert_eq!(t.text(c), text);
    });
    // Add row, add column, delete row, delete column.
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.csv_add_row(w, c).unwrap();
            assert_eq!(d.tab().csv.test_cell(2, 0, c).as_deref(), Some(""));
            d.csv_add_column(w, c).unwrap();
            assert_eq!(d.tab().text(c).lines().next(), Some("id,name,qty,列4"));
            d.csv_delete_row(w, c).unwrap();
            assert!(d.tab().csv.test_cell(2, 0, c).is_none());
            d.csv_delete_column(w, c).unwrap();
            assert_eq!(d.tab().text(c).lines().next(), Some("id,name,qty"));
        });
    })
    .unwrap();
    // Readonly tab hides edit bar.
    cx.update(|c| {
        f.view.update(c, |d, c| {
            d.tab_mut().s.readonly = true;
            c.notify();
        });
    });
    f.frame(cx);
    if cfg!(debug_assertions) {
        let mut ui = gpui_kit::VisualTestContext::from_window(f.window.into(), cx);
        assert!(ui.debug_bounds("csv-edit-bar").is_none());
    }
}
