use anyhow::Result;
use flash_store::{Encoding, Eol, Format, Store};
use std::{
    fs,
    sync::{Arc, Barrier, atomic::AtomicBool},
};
use tempfile::{TempDir, tempdir};

fn store() -> Result<(TempDir, Store)> {
    let dir = tempdir()?;
    let store = Store::open(dir.path().join("app"), dir.path().join("笔记"))?;
    Ok((dir, store))
}

#[test]
fn directory_replace_requires_matching_input_and_output() -> Result<()> {
    let (tmp, s) = store()?;
    let dir = tmp.path().join("外部");
    fs::create_dir_all(dir.join("更多"))?;
    let a = dir.join("有 空格.ini");
    let b = dir.join("更多").join("无扩展名");
    fs::write(&a, "标题\r\nA1\n2\rA")?;
    fs::write(&b, "A2")?;
    fs::write(dir.join("非文本.bin"), b"A\0\xffbad\x00")?;
    let replace = |s: &str| Ok(Some(s.replace("A", "更改")));
    let hits = s.find_files(&dir, &AtomicBool::new(false), replace)?;
    assert_eq!(hits.len(), 2);
    assert!(
        s.find_files(&dir, &AtomicBool::new(true), replace)?
            .is_empty()
    );
    let first = hits
        .iter()
        .find(|r| r.path.ends_with("有 空格.ini"))
        .unwrap();
    let second = hits.iter().find(|r| r.path.ends_with("无扩展名")).unwrap();
    assert!(first.snippet.contains("更改"));
    assert!(
        s.apply_replacement(first, |t| Ok(t.replace('A', "other")))
            .is_err()
    );
    assert_eq!(fs::read_to_string(&a)?, "标题\r\nA1\n2\rA");
    s.apply_replacement(first, |t| Ok(t.replace('A', "更改")))?;
    assert_eq!(fs::read_to_string(&a)?, "标题\r\n更改1\n2\r更改");
    assert_eq!(
        s.version_bytes(s.history(&a)?[0].id)?.0,
        "标题\r\nA1\n2\rA".as_bytes()
    );
    fs::write(&b, "changed externally")?;
    assert!(
        s.apply_replacement(second, |t| Ok(t.replace('A', "更改")))
            .is_err()
    );
    assert_eq!(fs::read_to_string(&b)?, "changed externally");
    assert!(s.notes()?.is_empty());
    Ok(())
}

#[test]
fn transcode_preview_checks_changed_inputs_and_keeps_mixed_eol() -> Result<()> {
    let (tmp, s) = store()?;
    let file = tmp.path().join("外部.txt");
    fs::write(&file, "甲\r\n乙\r丙\n😀")?;
    assert!(s.preview_conversion(&file, Encoding::Gbk, false).is_err());
    let p = s.preview_conversion(&file, Encoding::Utf16Le, true)?;
    assert_eq!(p.original.eol, Eol::Mixed);
    assert_eq!(p.target.encoding, Encoding::Utf16Le);
    let result = s.apply_conversion(&p)?;
    assert_eq!(result.format, p.target);
    assert_eq!(s.load(&file)?.format, p.target);
    assert!(fs::read(&file)?.starts_with(b"\xff\xfe"));
    assert_eq!(fs::metadata(&file)?.len(), p.bytes_after);
    assert!(s.apply_conversion(&p).is_err());
    Ok(())
}

#[test]
fn migration_rechecks_conflicts_keeps_identity_and_referenced_assets() -> Result<()> {
    let (tmp, s) = store()?;
    let first = s.create_named(
        "说明\n![图](../assets/one%20two.png)",
        "md",
        "日期",
        "原文件",
    )?;
    let other = s.create("也要移动", "txt")?;
    fs::create_dir_all(s.root().join("assets"))?;
    let image = s.root().join("assets/one two.png");
    fs::write(&image, b"raw image data")?;
    fs::write(s.root().join("其他.txt"), b"external file")?;
    let target = tmp.path().join("新位置");
    let initial = s.plan_migration(&target)?;
    assert_eq!(initial.len(), 3);
    assert_eq!(initial.iter().filter(|e| e.is_attachment).count(), 1);
    fs::create_dir_all(target.join("日期"))?;
    let collision = target.join("日期/原文件.md");
    fs::write(&collision, b"collision")?;
    assert!(s.migrate(&initial).is_err());
    assert!(first.path.exists());
    let issue = s.plan_migration(&target)?;
    assert!(issue.iter().any(|e| e.issue.is_some()));
    fs::remove_file(&collision)?;
    let plan = s.plan_migration(&target)?;
    let moved = s.migrate(&plan)?;
    assert_eq!(moved.notes()?.len(), 2);
    assert!(!first.path.exists());
    assert!(!other.path.exists());
    assert!(s.root().join("其他.txt").exists());
    assert_eq!(moved.load(collision)?.id, first.id);
    assert_eq!(
        fs::read(target.join("assets/one two.png"))?,
        b"raw image data"
    );
    assert!(image.exists());
    assert_eq!(
        moved
            .notes()?
            .iter()
            .find(|n| n.id == first.id.as_deref().unwrap())
            .unwrap()
            .title,
        "说明"
    );
    Ok(())
}

#[test]
fn stale_tasks_cannot_overwrite_each_other_across_stores() -> Result<()> {
    let (_tmp, s) = store()?;
    let other = Store::open(s.data_dir(), s.root())?;
    let base = s.create("initial", "txt")?;
    let barrier = Arc::new(Barrier::new(2));
    let a = std::thread::spawn({
        let base = base.clone();
        let barrier = Arc::clone(&barrier);
        move || {
            barrier.wait();
            other.save(&base, "A")
        }
    });
    barrier.wait();
    let b = s.save(&base, "B");
    let a = a.join().unwrap();
    assert_ne!(a.is_ok(), b.is_ok());
    let newest = s.load(&base.path)?;
    assert!(matches!(newest.text.as_str(), "A" | "B"));
    assert_eq!(s.history(&base.path)?.len(), 1);
    Ok(())
}

#[test]
fn taking_doc_text_does_not_make_saving_empty_document_a_no_op() -> Result<()> {
    let (_tmp, s) = store()?;
    let mut doc = s.create("original", "txt")?;
    doc.text.clear();
    let cleared = s.save(&doc, "")?;
    assert_eq!(fs::read(&doc.path)?, b"");
    let mut d = s.save(&cleared, "first")?;
    for i in 1..5 {
        d = s.save(&d, &format!("next {i}"))?;
    }
    let versions = s.history(&d.path)?;
    assert_eq!(versions.len(), 2);
    assert_eq!(s.version(versions[0].id)?, "next 3");
    assert_eq!(s.version(versions[1].id)?, "original");
    Ok(())
}

#[test]
fn recovery_watermark_survives_restart() -> Result<()> {
    let (tmp, s) = store()?;
    s.clear_draft("A", 17)?;
    drop(s);
    let s = Store::open(tmp.path().join("app"), tmp.path().join("笔记"))?;
    let next = s.last_revision("A")? + 1;
    assert_eq!(next, 18);
    s.save_draft("A", None, "recovered", Format::default(), next)?;
    assert_eq!(s.drafts()?[0].text, "recovered");
    Ok(())
}

#[cfg(windows)]
#[test]
fn competing_open_writer_does_not_lose_data() -> Result<()> {
    let (_tmp, s) = store()?;
    let d = s.create("before", "txt")?;
    let writer = fs::OpenOptions::new().write(true).open(&d.path)?;
    assert!(s.save(&d, "after").is_err());
    assert_eq!(fs::read_to_string(&d.path)?, "before");
    drop(writer);
    s.save(&d, "after")?;
    assert_eq!(fs::read_to_string(&d.path)?, "after");
    assert_eq!(fs::read_dir(d.path.parent().unwrap())?.count(), 1);
    Ok(())
}
