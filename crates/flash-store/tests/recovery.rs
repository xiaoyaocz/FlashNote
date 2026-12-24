use anyhow::Result;
use flash_store::{Encoding, Format, Store};
use rusqlite::{Connection, params};
use std::{fs, path::Path};
use tempfile::tempdir;

fn open(base: &Path) -> Result<Store> {
    Store::open(base.join("data"), base.join("notes"))
}

#[test]
fn damaged_draft_cannot_block_other_tabs_or_recover_discarded_text() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    s.save_draft("broken", None, "draft", Format::default(), 2)?;
    let first = fs::read_dir(s.data_dir().join("drafts"))?
        .next()
        .unwrap()?
        .path();
    let path = folder.path().join("external.md");
    s.save_draft(
        "external",
        Some(&path),
        "原件被删除后仍要保留的内容",
        Format::default(),
        6,
    )?;
    s.save_draft("unnamed", None, "  \n😀", Format::default(), 8)?;
    s.clear_draft("explicit discard", 11)?;
    s.save_draft(
        "explicit discard",
        None,
        "late writer",
        Format::default(),
        9,
    )?;
    drop(s);
    fs::write(first, [0xff])?;
    let s = open(folder.path())?;
    let index = s.checkpoints()?;
    assert_eq!(index.iter().filter(|c| c.has_text).count(), 3);
    assert!(s.draft("broken").is_err());
    assert!(s.draft("explicit discard")?.is_none());
    assert_eq!(s.draft("external")?.unwrap().path.as_ref(), Some(&path));
    assert_eq!(s.draft("unnamed")?.unwrap().text, "  \n😀");
    assert!(!path.exists());
    assert!(s.notes()?.is_empty());
    Ok(())
}

#[test]
fn pending_save_replays_only_the_matching_disk_revision() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    let a = s.create("a", "txt")?;
    let b = s.create("b", "md")?;
    let before = s.data_dir().join("flashnote.db");
    drop(s);
    // Simulate interruption between publishing the file and committing the
    // SQLite index. The second file then receives another external edit.
    let db = Connection::open(before)?;
    for (doc, body) in [(&a, "changed"), (&b, "another application")] {
        db.execute(
            "INSERT INTO pending(id,kind,old_path,new_path,hash) VALUES(?1,'save',?2,?2,?3)",
            params![
                doc.id.as_deref(),
                doc.path.to_str(),
                blake3::hash(b"changed").as_bytes().as_slice()
            ],
        )?;
        fs::write(&doc.path, body)?;
    }
    drop(db);
    let s = open(folder.path())?;
    let notes = s.notes()?;
    assert_eq!(
        notes.iter().find(|n| n.path == a.path).unwrap().title,
        "changed"
    );
    assert_eq!(notes.iter().find(|n| n.path == b.path).unwrap().title, "b");
    assert_eq!(fs::read_to_string(b.path)?, "another application");
    assert!(s.save(&a, "stale").is_err());
    Ok(())
}

#[test]
fn encoding_default_yields_to_bom() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    let path = folder.path().join("explicit.txt");
    s.set_dir_encoding(folder.path(), Some(Encoding::Gbk))?;
    fs::write(&path, "\u{feff}雪と海")?;
    let doc = s.load(&path)?;
    assert_eq!(doc.text, "雪と海");
    assert!(doc.format.bom);
    assert_eq!(doc.format.encoding, Encoding::Utf8);
    fs::write(&path, [0xb2, 0xe2, 0xca, 0xd4])?;
    assert_eq!(s.load(&path)?.text, "测试");
    Ok(())
}

#[test]
fn two_windows_cannot_acknowledge_or_clear_a_conflicting_revision() -> Result<()> {
    let folder = tempdir()?;
    let a = open(folder.path())?;
    let b = open(folder.path())?;
    let path = folder.path().join("local.txt");
    let fmt = Format::default();
    a.checkpoint("tab", Some(&path), "one", fmt, 9)?;
    b.checkpoint("tab", Some(&path), "one", fmt, 9)?;
    for (rev, text) in [(9, "other writer"), (8, "late writer")] {
        let err = b
            .checkpoint("tab", Some(&path), text, fmt, rev)
            .unwrap_err();
        assert!(err.is::<flash_store::DraftConflict>());
    }
    assert!(b.save_draft("tab", None, "one", fmt, 9).is_err());
    assert!(b.clear_own_draft("tab", 9, "other writer").is_err());
    assert_eq!(a.draft("tab")?.unwrap().text, "one");
    a.clear_own_draft("tab", 9, "one")?;
    assert!(b.checkpoint("tab", None, "resurrected", fmt, 9).is_err());
    assert!(b.draft("tab")?.is_none());
    Ok(())
}

#[test]
fn save_as_never_turns_private_text_into_a_managed_note_or_replaces_its_source() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    let managed = s.create_named("visible", "txt", "", "managed")?;
    let original = s.save_as(
        folder.path().join("private.txt"),
        "private",
        Format::default(),
        false,
    )?;
    let alias = managed.path.parent().unwrap().join(".").join("managed.txt");
    assert!(
        s.save_copy(Some(&original), &alias, "private", original.format, true)
            .is_err()
    );
    assert!(
        s.save_as(&alias, "log selection", original.format, true)
            .is_err()
    );
    assert!(
        s.save_copy(
            Some(&original),
            &original.path,
            "cannot overwrite",
            original.format,
            true
        )
        .is_err()
    );
    assert!(
        s.copy_target(&original.path, std::slice::from_ref(&original.path))
            .is_err()
    );
    assert_eq!(fs::read_to_string(&managed.path)?, "visible");
    assert_eq!(fs::read_to_string(&original.path)?, "private");
    assert!(s.history(&managed.path)?.is_empty());
    fs::remove_file(&managed.path)?;
    assert!(s.copy_target(&managed.path, &[]).is_err());
    assert!(
        s.save_as(&managed.path, "private", original.format, false)
            .is_err()
    );
    assert!(!managed.path.exists());
    Ok(())
}

#[test]
fn expired_trash_keeps_sync_identity_even_when_a_path_is_reused() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    let old = s.create_named("旧设备内容", "txt", "", "会议记录")?;
    let id = old.id.as_deref().unwrap();
    s.delete(id)?;
    assert_eq!(s.recoverable_trash()?[0].id, id);
    let connection = Connection::open(s.data_dir().join("flashnote.db"))?;
    connection.execute("UPDATE notes SET deleted=1 WHERE id=?1", [id])?;
    drop(connection);
    s.prune(30, 1024 * 1024)?;
    assert!(s.recoverable_trash()?.is_empty());
    let replacement = s.create_named("新版", "txt", "", "会议记录")?;
    assert_eq!(replacement.path, old.path);
    assert_ne!(replacement.id, old.id);
    drop(s);
    let s = open(folder.path())?;
    assert_eq!(s.trash()?[0].id, id);
    assert!(s.recoverable_trash()?.is_empty());
    assert!(s.restore(id).is_err());
    assert!(s.save(&old, "旧设备离线输入").is_err());
    assert_eq!(s.load(&old.path)?.text, "新版");
    assert_eq!(s.notes()?.len(), 1);
    Ok(())
}

#[test]
fn malformed_encodings_keep_original_bytes_and_recoverable_unicode_edits() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    let path = folder.path().join("legacy.ini");
    let malformed: &[(Encoding, &[u8])] = &[
        (Encoding::Utf8, &[0xef, 0xbb, 0xbf, 0xc0, 0x80]),
        (Encoding::Utf16Le, &[0xff, 0xfe, 0x00, 0xd8]),
        (Encoding::Utf16Be, &[0xfe, 0xff, 0xdc, 0x00]),
        (Encoding::Gbk, &[0xb2]),
        (Encoding::Gb18030, &[0x81, 0x31, 0x81]),
        (Encoding::ShiftJis, &[0x82]),
        (Encoding::Big5, &[0xa4]),
    ];
    for &(encoding, bytes) in malformed {
        fs::write(&path, bytes)?;
        s.set_dir_encoding(folder.path(), Some(encoding))?;
        assert!(s.load_as(&path, encoding).is_err(), "{encoding}");
        assert!(
            s.preview_conversion(&path, Encoding::Utf8, false).is_err(),
            "{encoding}"
        );
        assert!(s.save_as(&path, "新文本", Format::default(), true).is_err());
        assert_eq!(fs::read(&path)?, bytes);
    }
    s.set_dir_encoding(folder.path(), Some(Encoding::Gbk))?;
    fs::write(&path, [0xb2, 0xe2, 0xca, 0xd4])?;
    let doc = s.load(&path)?;
    let edit = "中文 😀";
    s.save_draft("legacy", Some(&path), edit, doc.format, 3)?;
    assert!(s.save(&doc, edit).is_err());
    drop(s);
    let s = open(folder.path())?;
    let draft = s.draft("legacy")?.unwrap();
    assert_eq!(draft.text, edit);
    assert_eq!(draft.format.encoding, Encoding::Gbk);
    assert_eq!(fs::read(&path)?, [0xb2, 0xe2, 0xca, 0xd4]);
    Ok(())
}

#[test]
fn missing_delete_backup_does_not_publish_a_tombstone_or_block_healthy_notes() -> Result<()> {
    let folder = tempdir()?;
    let s = open(folder.path())?;
    let missing = s.create("unavailable", "txt")?;
    let healthy = s.create("healthy", "txt")?;
    let db = Connection::open(s.data_dir().join("flashnote.db"))?;
    db.execute(
        "INSERT INTO pending(id,kind,old_path,blob,hash) VALUES(?1,'delete',?2,?3,?4)",
        params![
            missing.id,
            missing.path.to_str(),
            uuid::Uuid::new_v4().to_string(),
            missing.stamp.hash.as_slice()
        ],
    )?;
    fs::remove_file(missing.path)?;
    drop(db);
    drop(s);
    let s = open(folder.path())?;
    assert!(s.trash()?.is_empty());
    assert!(
        s.notes()?
            .iter()
            .any(|n| Some(&n.id) == missing.id.as_ref())
    );
    assert_eq!(s.load(&healthy.path)?.text, "healthy");
    Ok(())
}
