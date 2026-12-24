use anyhow::Result;
use flash_store::{Encoding, Eol, Format, Store, decode, encode};
use std::{fs, path::Path, sync::atomic::AtomicBool};
use tempfile::{TempDir, tempdir};

fn store() -> Result<(TempDir, Store)> {
    let dir = tempdir()?;
    let store = Store::open(dir.path().join("app"), dir.path().join("笔记"))?;
    Ok((dir, store))
}

fn fmt(encoding: Encoding, eol: Eol, bom: bool) -> Format {
    Format { encoding, eol, bom }
}

#[test]
fn opening_preserves_mixed_and_adjacent_line_endings() -> Result<()> {
    // Exhaust short combinations, including empty lines, leading/trailing
    // delimiters, CR-CRLF, LF-CRLF and CRLF-LF.
    for mut code in 0..4_usize.pow(6) {
        let mut input = String::new();
        for _ in 0..6 {
            input.push_str(["", "文", "\n", "\r"][code % 4]);
            code /= 4;
        }
        let single = input.replace("\r\n", "");
        let eol = match (
            input.contains("\r\n"),
            single.contains('\r'),
            single.contains('\n'),
        ) {
            (false, false, false) => Eol::default(),
            (true, false, false) => Eol::CrLf,
            (false, true, false) => Eol::Cr,
            (false, false, true) => Eol::Lf,
            _ => Eol::Mixed,
        };
        let (text, format) = decode(input.as_bytes(), Some(Encoding::Utf8))?;
        assert_eq!(format.eol, eol, "{input:?}");
        assert_eq!(
            text,
            input.replace("\r\n", "\n").replace('\r', "\n"),
            "{input:?}"
        );
    }
    Ok(())
}

#[test]
fn buffered_open_keeps_encoding_identity_and_conflict_guards() -> Result<()> {
    use flash_store::ReadSource;
    let (tmp, s) = store()?;
    let note = s.create_named("春天\n秋天", "txt", "", "四季")?;
    let mut input = ReadSource::open(&note.path)?;
    let bytes = input.buffer()?.to_vec();
    assert_eq!(bytes, fs::read(&note.path)?);
    let opened = s.load_source(input, None)?;
    assert_eq!(opened.id, note.id);
    assert_eq!(opened.stamp, note.stamp);
    assert_eq!(opened.text, note.text);

    let path = tmp.path().join("outer/inner/test.log");
    fs::create_dir_all(path.parent().unwrap())?;
    s.set_dir_encoding(tmp.path().join("outer"), Some(Encoding::Windows1252))?;
    let raw = b"caf\xe9\r\n";
    fs::write(&path, raw)?;
    let mut input = ReadSource::open(&path)?;
    assert_eq!(input.buffer()?, raw);
    // The checked buffer stays paired with its own stamp even if a writer
    // replaces the source between inspection and decoding.
    fs::write(&path, b"newer")?;
    let doc = s.load_source(input, None)?;
    assert_eq!(doc.text, "café\n");
    assert_eq!(doc.format, fmt(Encoding::Windows1252, Eol::CrLf, false));
    assert!(s.changed(&doc)?);
    assert!(s.save(&doc, "mine").is_err());
    assert_eq!(fs::read(&path)?, b"newer");

    let mut input = ReadSource::open(&path)?;
    fs::write(&path, b"changed during read")?;
    assert!(input.buffer().is_err());
    fs::write(&path, "\u{feff}中文")?;
    let mut input = ReadSource::open(&path)?;
    input.buffer()?;
    let doc = s.load_source(input, None)?;
    assert_eq!(doc.text, "中文");
    assert_eq!(doc.format.encoding, Encoding::Utf8);
    assert!(doc.format.bom);
    Ok(())
}

#[test]
fn encodings_survive_byte_exact_round_trip_and_mixed_line_insertions() -> Result<()> {
    let (tmp, store) = store()?;
    for enc in Encoding::ALL {
        let name = match enc {
            Encoding::Windows1252 => "Café",
            Encoding::ShiftJis => "東京",
            Encoding::Big5 => "臺灣",
            Encoding::Gbk => "测试",
            _ => "中文😀",
        };
        for &bom in if enc.marker().is_empty() {
            &[false][..]
        } else {
            &[true, false][..]
        } {
            let format = fmt(enc, Eol::Mixed, bom);
            let old = encode(&format!("{name}\r\nB\nC\rD"), format)?;
            let path = tmp.path().join("会议 记录.txt");
            fs::write(&path, &old)?;
            let d = store.load_as(&path, enc)?;
            assert_eq!(d.format, format);
            assert_eq!(d.text, format!("{name}\nB\nC\nD"));
            let d = store.save(&d, &d.text)?;
            assert_eq!(fs::read(&path)?, old);
            let changed = store.save(&d, &format!("{name}\nB\nedited\nD"))?;
            assert_eq!(
                fs::read(&path)?,
                encode(&format!("{name}\r\nB\nedited\rD"), format)?
            );
            store.save(&changed, &format!("{name}\nextra\nB\nedited\nD"))?;
            let new = fs::read(&path)?;
            assert!(new.ends_with(&encode("B\nedited\rD", fmt(enc, Eol::Mixed, false))?));
        }
    }
    Ok(())
}

#[test]
fn refuse_lossy_writes_and_invalid_input() -> Result<()> {
    let (tmp, s) = store()?;
    let file = tmp.path().join("old.txt");
    let gbk = fmt(Encoding::Gbk, Eol::CrLf, false);
    let doc = s.save_as(&file, "测试", gbk, false)?;
    assert!(s.save(&doc, "测试😀").is_err());
    assert_eq!(fs::read(&file)?, [0xb2, 0xe2, 0xca, 0xd4]);
    assert!(decode(&[0xff, 0xfe, 0x22], None).is_err());
    assert!(decode(&[0x80], Some(Encoding::Utf8)).is_err());
    assert!(encode("a", fmt(Encoding::Gbk, Eol::Lf, true)).is_err());
    let mut d = s.load_as(&file, Encoding::Gbk)?;
    d.format = fmt(Encoding::Utf16Be, Eol::Cr, true);
    s.save(&d, "文本😀\n第二行")?;
    assert_eq!(s.load(&file)?.text, "文本😀\n第二行");
    Ok(())
}

#[test]
fn save_as_guards_collisions_external_changes_and_absence() -> Result<()> {
    let (tmp, s) = store()?;
    let file = tmp.path().join("config.ini");
    let initial = s.save_as(&file, "v1", Format::default(), false)?;
    assert_eq!(initial.id, None);
    assert!(s.save_as(&file, "v2", Format::default(), false).is_err());
    let saved = s.save(&initial, "v2")?;
    assert!(!s.changed(&saved)?);
    assert!(s.changed(&initial)?);
    assert!(s.save(&initial, "stale").is_err());
    fs::write(&file, b"v3")?;
    assert!(s.changed(&saved)?);
    assert!(s.save(&saved, "v4").is_err());
    assert_eq!(fs::read(&file)?, b"v3");
    fs::remove_file(&file)?;
    assert!(s.changed(&saved)?);
    assert!(s.save(&saved, "v5").is_err());
    assert!(!file.exists());
    assert!(s.notes()?.is_empty());
    Ok(())
}

#[test]
fn create_rename_recycle_and_restore_keep_identity() -> Result<()> {
    let (_tmp, s) = store()?;
    assert!(s.create("  ", "txt").is_err());
    assert!(s.create_named("a", "txt", "../escaping", "name").is_err());
    assert!(s.create_named("a", "txt", "", "NUL").is_err());
    let doc = s.create_named("\n  测试内容\n求索", ".txt", "", "固定名称")?;
    let id = doc.id.as_ref().unwrap();
    assert_eq!(doc.path.file_name().unwrap(), "固定名称.txt");
    assert_eq!(s.notes()?[0].title, "测试内容");
    let second = s.create_named("same", "txt", "", "固定名称")?;
    assert_ne!(doc.path, second.path);
    assert!(s.rename(id, &second.path).is_err());
    s.set_flags(id, true, true)?;
    let changed = s.save(&doc, "新标题\n见下")?;
    assert_eq!(changed.path, doc.path);
    assert_eq!(s.notes()?[0].title, "新标题");
    let moved = s.rename(id, "文件夹/新名称.md")?;
    assert_eq!(moved.title, "新名称");
    assert_eq!(moved.id, *id);
    assert!(moved.pinned && moved.archived);
    assert!(!doc.path.exists());
    assert_eq!(s.history(&moved.path)?.len(), 1);
    s.delete(id)?;
    assert!(!moved.path.exists());
    assert_eq!(s.trash()?[0].path, moved.path);
    fs::write(&moved.path, "另一个文件")?;
    let restored = s.restore(id)?;
    assert_eq!(restored.id, *id);
    assert_ne!(restored.path, moved.path);
    assert_eq!(fs::read_to_string(&moved.path)?, "另一个文件");
    assert_eq!(s.load(restored.path)?.text, "新标题\n见下");
    assert!(s.trash()?.is_empty());
    Ok(())
}

#[test]
fn session_drafts_and_history_survive_restart_and_reordering() -> Result<()> {
    let (tmp, s) = store()?;
    let d = s.create("one", "txt")?;
    let version = s.snapshot(&d, "before AI", "AI 前")?;
    s.save_session(r#"{"tabs": ["a"]}"#)?;
    s.save_draft("key", Some(&d.path), "new", d.format, 3)?;
    s.save_draft("key", Some(&d.path), "obsolete", d.format, 2)?;
    s.clear_draft("key", 1)?;
    s.clear_draft("late", 3)?;
    s.save_draft("late", None, "arrived too late", d.format, 3)?;
    drop(s);
    let s = Store::open(tmp.path().join("app"), tmp.path().join("笔记"))?;
    assert_eq!(s.session()?.as_deref(), Some(r#"{"tabs": ["a"]}"#));
    let drafts = s.drafts()?;
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].path.as_ref(), Some(&d.path));
    assert_eq!(drafts[0].text, "new");
    assert_eq!(s.version(version)?, "before AI");
    s.clear_draft("key", 3)?;
    assert!(s.drafts()?.is_empty());
    s.save(&d, "two")?;
    assert_eq!(s.history(&d.path)?.len(), 2);
    assert_eq!(s.prune(30, 0)?, 2);
    assert!(s.history(&d.path)?.is_empty());
    Ok(())
}

#[test]
fn search_is_literal_respects_cancel_delete_and_external_edits() -> Result<()> {
    let (_tmp, s) = store()?;
    let a = s.create("标题一\n硬盘加密\nAlpha beta + \"quoted\"", "txt")?;
    let b = s.create("标题二\n另一个文件", "md")?;
    assert_eq!(s.search("硬盘", 10)?.len(), 1);
    assert_eq!(s.search("ALPHA", 10)?.len(), 1);
    assert_eq!(s.search("+ \"quoted\"", 10)?.len(), 1);
    assert!(
        s.search_hits("硬盘", 10, &AtomicBool::new(true))?
            .is_empty()
    );
    assert_eq!(s.search("标题", 1)?.len(), 1);
    s.delete(b.id.as_deref().unwrap())?;
    assert!(s.search("另一个", 10)?.is_empty());
    fs::write(&a.path, "本机外部变更\n新的数据")?;
    assert_eq!(s.search("新的数据", 10)?.len(), 1);
    assert_eq!(s.search("硬盘", 10)?.len(), 0);
    Ok(())
}

#[test]
fn sync_adopts_only_explicit_files_and_recovers_remote_delete() -> Result<()> {
    let (tmp, s) = store()?;
    fs::create_dir_all(s.root())?;
    let path = s.root().join("remote.md");
    fs::write(&path, "远端")?;
    fs::write(s.root().join("private.txt"), "秘密")?;
    assert_eq!(s.load(&path)?.id, None);
    assert!(s.adopt("id", "..\\other.txt").is_err());
    let n = s.adopt("id", Path::new("remote.md"))?;
    assert_eq!(s.notes()?.len(), 1);
    assert_eq!(n.id, "id");
    assert_eq!(s.load(&path)?.id.as_deref(), Some("id"));
    assert!(s.adopt("other", "remote.md").is_err());
    assert!(s.remote_deleted("id").is_err());
    let backup = tmp.path().join("old.md");
    fs::rename(&path, &backup)?;
    s.remote_deleted_with_copy("id", &backup)?;
    let n = s.restore("id")?;
    assert_eq!(n.path, path);
    assert_eq!(s.load(n.path)?.text, "远端");
    let new = s.with_root(tmp.path().join("another"))?;
    let next = new.create("in other root", "md")?;
    assert!(next.path.starts_with(new.root()));
    assert!(path.exists());
    assert_eq!(new.notes()?.len(), 2);
    Ok(())
}

#[test]
fn document_automatic_flag_tracks_create_rename_import_and_save_as() -> Result<()> {
    let (tmp, s) = store()?;
    let created = s.create("- AI助手无法复制\n正文", "md")?;
    assert!(created.automatic);
    let id = created.id.clone().unwrap();
    let loaded = s.load(&created.path)?;
    assert!(loaded.automatic);
    let saved = s.save(&loaded, "- AI助手无法复制\n已修改")?;
    assert!(saved.automatic);

    let renamed = s.rename(&id, s.root().join("记事本问题.md"))?;
    let reloaded = s.load(&renamed.path)?;
    assert!(!reloaded.automatic);
    assert_eq!(renamed.title, "记事本问题");
    let resaved = s.save(&reloaded, "- 新首行\n已修改")?;
    assert!(!resaved.automatic);
    assert_eq!(s.notes()?[0].title, "记事本问题");

    let raw = s.root().join("existing.md");
    fs::write(&raw, "existing body")?;
    let imported = s.import(&raw)?;
    assert!(!s.load(&imported.path)?.automatic);

    let copy = s.save_as(
        tmp.path().join("copy.md"),
        "copy body",
        Format::default(),
        false,
    )?;
    assert!(!copy.automatic);
    assert!(!s.load(&copy.path)?.automatic);
    Ok(())
}
