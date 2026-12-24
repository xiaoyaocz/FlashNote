use anyhow::Result;
use flash_store::{Encoding, Format, Store};
use rusqlite::{Connection, params};
use serde_json::json;
use std::fs;
use tempfile::tempdir;

#[test]
fn portable_copy_rebases_sqlite_and_keeps_original_disk_untouched() -> Result<()> {
    let temp = tempdir()?;
    let base = dunce::canonicalize(temp.path())?;
    let old = base.join("原盘/Notes");
    let new = base.join("新盘/Notes");
    let data = base.join("原盘/Data");
    let moved = base.join("新盘/Data");
    let store = Store::open(&data, &old)?;
    let first = store.create_named("原版", "md", "项目", "计划")?;
    store.save(&first, "第二版")?;
    let deleted = store.create_named("删除内容", "txt", "", "撤回")?;
    store.delete(deleted.id.as_deref().unwrap())?;
    let missing = store.create_named("只复制数据库", "txt", "", "未搬迁")?;
    let outside = base.join("原盘/Notes-old/外部.txt");
    store.save_draft("a", Some(&first.path), "编辑进行中", Format::default(), 7)?;
    store.save_draft("b", Some(&outside), "外部草稿", Format::default(), 5)?;
    store.save_draft("c", Some(&missing.path), "缺失草稿", Format::default(), 4)?;
    store.set_dir_encoding(old.join("项目"), Some(Encoding::Gbk))?;
    store.save_session(&json!({"tabs":[{"path":first.path,"label":first.path},{"path":outside},{"path":null}],"active":1}).to_string())?;
    drop(store);
    fs::create_dir_all(new.join("项目"))?;
    let new_note = new.join("项目/计划.md");
    fs::copy(&first.path, &new_note)?;
    fs::rename(&data, &moved)?;
    fs::write(&first.path, "旧盘上的不同内容")?;
    let store = Store::open_relocated(&moved, &new, Some(&old))?;
    assert_eq!(store.load_as(&new_note, Encoding::Utf8)?.id, first.id);
    assert_eq!(store.version(store.history(&new_note)?[0].id)?, "原版");
    assert_eq!(store.draft("a")?.unwrap().path, Some(new_note.clone()));
    assert_eq!(store.draft("b")?.unwrap().path, Some(outside.clone()));
    assert_eq!(
        store.draft("c")?.unwrap().path,
        Some(new.join("未搬迁.txt"))
    );
    assert!(!new.join("未搬迁.txt").exists());
    let session: serde_json::Value = serde_json::from_str(&store.session()?.unwrap())?;
    assert_eq!(
        session["tabs"][0]["path"],
        json!(dunce::canonicalize(&new_note)?)
    );
    assert_eq!(session["tabs"][0]["label"], json!(first.path));
    assert_eq!(session["tabs"][1]["path"], json!(outside));
    assert_eq!(store.trash()?[0].path, new.join("撤回.txt"));
    assert_eq!(fs::read_to_string(&first.path)?, "旧盘上的不同内容");
    let test_encoding = new.join("项目/test.ini");
    fs::write(&test_encoding, [0xb2, 0xe2, 0xca, 0xd4])?;
    assert_eq!(store.load(&test_encoding)?.format.encoding, Encoding::Gbk);
    drop(store);
    let reopened = Store::open_relocated(&moved, &new, Some(&old))?;
    assert_eq!(reopened.notes()?.len(), 2);
    Ok(())
}

#[test]
fn portable_collision_rolls_back_every_row() -> Result<()> {
    let temp = tempdir()?;
    let data = temp.path().join("Data");
    let old = temp.path().join("Old");
    let new = temp.path().join("New");
    let store = Store::open(&data, &old)?;
    let a = store.create_named("A", "txt", "", "first")?;
    let b = store.create_named("B", "txt", "", "second")?;
    let occupied = store
        .with_root(&new)?
        .create_named("C", "txt", "", "second")?;
    let old = store.root().to_owned();
    drop(store);
    assert!(Store::open_relocated(&data, &new, Some(&old)).is_err());
    let store = Store::open(&data, &old)?;
    for doc in [a, b, occupied] {
        let current = store.load(&doc.path)?;
        assert_eq!(current.id, doc.id);
        assert_eq!(current.text, doc.text);
    }
    Ok(())
}

#[test]
fn unfinished_creation_uses_the_new_location_before_replay() -> Result<()> {
    let temp = tempdir()?;
    let data = temp.path().join("Data");
    let old = temp.path().join("Old");
    let new = temp.path().join("New");
    let store = Store::open(&data, &old)?;
    let old = store.root().to_owned();
    drop(store);
    let db = Connection::open(data.join("flashnote.db"))?;
    db.execute(
        "INSERT INTO pending(id,kind,new_path,hash) VALUES('copied','create',?1,?2)",
        params![
            old.join("note.txt").to_str(),
            blake3::hash(b"note").as_bytes().as_slice()
        ],
    )?;
    drop(db);
    fs::create_dir_all(&new)?;
    fs::write(new.join("note.txt"), "note")?;
    let store = Store::open_relocated(&data, &new, Some(&old))?;
    assert_eq!(store.notes()?[0].id, "copied");
    assert_eq!(store.load(new.join("note.txt"))?.text, "note");
    assert!(!old.exists());
    Ok(())
}
