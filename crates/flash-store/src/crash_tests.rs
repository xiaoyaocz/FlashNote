//! Real process interruptions against an isolated store. Every probe point
//! lives behind cfg(test). No fault injection is compiled into FlashNote.
use crate::{Format, Store};
use anyhow::{Result, bail, ensure};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const CHILD_DIR: &str = "FLASH_STORE_TEST_CRASH_DIR";
const CHILD_TARGET: &str = "FLASH_STORE_TEST_CRASH_STAGE";
const EDIT: &str = "尚未确认写盘的编辑 😀";
const ORIGINAL: &str = "原始内容";

pub(crate) fn pause(point: &str) {
    if env::var(CHILD_TARGET).as_deref() != Ok(point) {
        return;
    }
    let Some(home) = env::var_os(CHILD_DIR) else {
        return;
    };
    let marker = Path::new(&home).join("ready");
    fs::File::create_new(marker).unwrap().sync_all().unwrap();
    thread::sleep(Duration::from_secs(20));
    panic!("test parent did not terminate worker at {point}");
}

fn open(home: &Path) -> Result<Store> {
    Store::open(home.join("application"), home.join("笔记"))
}

fn worker(home: &Path, stage: &str) -> Result<()> {
    let s = open(home)?;
    let notes = s.notes()?;
    match stage {
        "create" => {
            s.create_named(EDIT, "md", "", "自动命名")?;
        }
        "rename" => {
            s.rename(&notes[0].id, "目录/改名.txt")?;
        }
        "delete" => {
            s.delete(&notes[0].id)?;
        }
        "restore" => {
            s.restore(&s.trash()?[0].id)?;
        }
        "staged" | "draft" | "save" => {
            let doc = s.load(&notes[0].path)?;
            s.save_draft("tab", Some(&doc.path), EDIT, Format::default(), 11)?;
            pause("draft");
            s.save(&doc, EDIT)?;
        }
        _ => bail!("unknown interruption target"),
    }
    bail!("worker passed injection point without waiting")
}

fn terminate_worker(home: &Path, stage: &str) -> Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command
        .args([
            "--exact",
            "crash_tests::restart_after_forced_termination",
            "--nocapture",
        ])
        .env(CHILD_DIR, home)
        .env(CHILD_TARGET, stage)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;
    let start = Instant::now();
    while !home.join("ready").try_exists()? {
        if let Some(code) = child.try_wait()? {
            bail!("worker exited early at {stage}: {code}");
        }
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("worker timed out at {stage}");
        }
        thread::sleep(Duration::from_millis(5));
    }
    child.kill()?;
    ensure!(!child.wait()?.success(), "worker exited normally");
    Ok(())
}

#[test]
fn restart_after_forced_termination() -> Result<()> {
    if let (Some(home), Ok(stage)) = (env::var_os(CHILD_DIR), env::var(CHILD_TARGET)) {
        return worker(Path::new(&home), &stage);
    }
    for stage in [
        "draft", "staged", "save", "create", "rename", "delete", "restore",
    ] {
        let temp = tempfile::tempdir()?;
        let s = open(temp.path())?;
        let original = s.create_named(ORIGINAL, "txt", "", "原始")?;
        let id = original.id.as_deref().unwrap();
        if stage == "restore" {
            s.delete(id)?;
        }
        drop(s);
        terminate_worker(temp.path(), stage)?;
        // Repeat recovery to make sure redo is idempotent after a crash.
        drop(open(temp.path())?);
        let s = open(temp.path())?;
        let notes = s.notes()?;
        match stage {
            "draft" | "staged" | "save" => {
                let expected = if stage == "save" { EDIT } else { ORIGINAL };
                assert_eq!(s.load(&original.path)?.text, expected);
                assert_eq!(notes.len(), 1);
                assert_eq!(notes[0].id, id);
                assert_eq!(notes[0].title, expected);
                let draft = s.draft("tab")?.unwrap();
                assert_eq!(draft.text, EDIT);
                assert_eq!(draft.revision, 11);
                if stage != "draft" {
                    let snapshots = s.history(&original.path)?;
                    assert_eq!(s.version(snapshots[0].id)?, ORIGINAL);
                }
            }
            "create" => {
                assert_eq!(notes.len(), 2);
                let note = notes.iter().find(|n| n.id != id).unwrap();
                assert_eq!(s.load(&note.path)?.text, EDIT);
            }
            "rename" => {
                assert!(!original.path.exists());
                assert_eq!(notes[0].id, id);
                assert!(notes[0].path.ends_with("目录/改名.txt"));
                assert_eq!(s.load(&notes[0].path)?.text, ORIGINAL);
            }
            "delete" => {
                assert!(notes.is_empty());
                assert_eq!(s.trash()?[0].id, id);
                let restored = s.restore(id)?;
                assert_eq!(s.load(restored.path)?.text, ORIGINAL);
            }
            "restore" => {
                assert!(s.trash()?.is_empty());
                assert_eq!(notes.len(), 1);
                assert_eq!(notes[0].id, id);
                assert_eq!(s.load(&original.path)?.text, ORIGINAL);
            }
            _ => unreachable!(),
        }
        let pending: i64 = s
            .lock()?
            .query_row("SELECT count(*) FROM pending", [], |row| row.get(0))?;
        assert_eq!(pending, 0, "unresolved crash stage {stage}");
    }
    Ok(())
}
