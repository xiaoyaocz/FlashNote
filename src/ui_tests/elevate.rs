use super::*;
use crate::elevate::{ElevatedError, set_test_handler};
use crate::platform::set_test_elevated;
use flash_store::WriteOp;
use gpui_kit::VisualTestContext;
use std::fs;

fn has_banner(f: &Fixture, cx: &mut TestAppContext) -> bool {
    VisualTestContext::from_window(f.window.into(), cx)
        .debug_bounds("permission-banner")
        .is_some()
}

fn elevate_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

struct ElevationGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl ElevationGuard {
    fn non_elevated(
        handler: impl Fn(&WriteOp, &[u8]) -> Result<flash_store::WrittenMeta, ElevatedError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let lock = elevate_test_lock();
        set_test_elevated(Some(false));
        set_test_handler(Some(handler));
        Self { _lock: lock }
    }

    fn elevated() -> Self {
        let lock = elevate_test_lock();
        set_test_elevated(Some(true));
        set_test_handler(
            None::<fn(&WriteOp, &[u8]) -> Result<flash_store::WrittenMeta, ElevatedError>>,
        );
        Self { _lock: lock }
    }
}

impl Drop for ElevationGuard {
    fn drop(&mut self) {
        set_test_elevated(None);
        set_test_handler(None::<fn(&WriteOp, &[u8]) -> Result<flash_store::WrittenMeta, ElevatedError>>);
    }
}

fn open_and_mark_denied(
    f: &Fixture,
    cx: &mut TestAppContext,
    name: &str,
    original: &str,
    edited: &str,
) -> std::path::PathBuf {
    let path = f._home.path().join(name);
    fs::write(&path, original).unwrap();
    f.run(cx, Cmd::OpenPath(path.clone()));
    f.wait_for(cx, |d| !d.tab().loading && d.tab().doc.is_some());
    f.key(cx, "ctrl-end");
    f.type_in(cx, edited);
    cx.update_window(f.window.into(), |_, _, c| {
        f.view.update(c, |d, _| {
            let t = d.tab_mut();
            t.permission_denied = true;
            t.error = Some("无写入权限 · 仅草稿已保存".into());
        });
    })
    .unwrap();
    f.frame(cx);
    path
}

#[gpui_kit::test]
fn elevated_save_succeeds_clears_banner_and_archives_history(cx: &mut TestAppContext) {
    let _guard = ElevationGuard::non_elevated(|op, bytes| match op {
        WriteOp::Replace {
            path,
            expected_hash,
        } => flash_store::elevated_replace(path, bytes, expected_hash)
            .map_err(|e| ElevatedError::Other(format!("{e:#}"))),
        WriteOp::Create { path } => flash_store::elevated_create(path, bytes)
            .map_err(|e| ElevatedError::Other(format!("{e:#}"))),
    });
    let f = Fixture::start(cx);
    let path = open_and_mark_denied(&f, cx, "hosts.txt", "127.0.0.1 localhost\n", "# test\n");
    cx.update(|c| {
        assert!(f.view.read(c).tab().permission_denied);
    });
    assert!(has_banner(&f, cx));

    f.run(cx, Cmd::SaveElevated);
    f.wait_for(cx, |d| !d.tab().saving && !d.tab().dirty);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "127.0.0.1 localhost\n# test\n"
    );
    cx.update(|c| {
        let d = f.view.read(c);
        let t = d.tab();
        assert!(!t.permission_denied && !t.elevating && t.error.is_none());
        assert!(d.store.draft(&t.s.key).unwrap().is_none());
        assert!(!d.store.history(&path).unwrap().is_empty());
    });
    assert!(!has_banner(&f, cx));
}

#[gpui_kit::test]
fn elevated_save_cancelled_keeps_banner_and_draft(cx: &mut TestAppContext) {
    let _guard = ElevationGuard::non_elevated(|_, _| Err(ElevatedError::Cancelled));
    let f = Fixture::start(cx);
    let path = open_and_mark_denied(&f, cx, "protected.ini", "mode=safe\n", "x=1\n");

    f.run(cx, Cmd::SaveElevated);
    f.wait_for(cx, |d| !d.tab().saving);
    assert_eq!(fs::read_to_string(&path).unwrap(), "mode=safe\n");
    cx.update(|c| {
        let d = f.view.read(c);
        let t = d.tab();
        assert!(t.permission_denied && t.dirty);
        assert!(t.error.as_deref().is_some_and(|m| m.contains("取消")));
        assert_eq!(
            d.store.draft(&t.s.key).unwrap().unwrap().text,
            "mode=safe\nx=1\n"
        );
    });
}

#[gpui_kit::test]
fn elevated_save_content_changed_switches_to_external_change(cx: &mut TestAppContext) {
    let _guard = ElevationGuard::non_elevated(|_, _| Err(ElevatedError::ContentChanged));
    let f = Fixture::start(cx);
    let path = open_and_mark_denied(&f, cx, "config.cfg", "v=1\n", "v=2\n");

    f.run(cx, Cmd::SaveElevated);
    f.wait_for(cx, |d| !d.tab().saving);
    assert_eq!(fs::read_to_string(&path).unwrap(), "v=1\n");
    cx.update(|c| {
        let t = f.view.read(c).tab();
        assert!(!t.permission_denied && t.external_change && t.dirty);
    });
}

#[gpui_kit::test]
fn elevated_save_still_denied_clears_elevation_prompt(cx: &mut TestAppContext) {
    let _guard =
        ElevationGuard::non_elevated(|_, _| Err(ElevatedError::StillDenied("TrustedInstaller".into())));
    let f = Fixture::start(cx);
    let path = open_and_mark_denied(&f, cx, "system.conf", "orig\n", "edit\n");

    f.run(cx, Cmd::SaveElevated);
    f.wait_for(cx, |d| !d.tab().saving);
    assert_eq!(fs::read_to_string(&path).unwrap(), "orig\n");
    cx.update(|c| {
        let d = f.view.read(c);
        let t = d.tab();
        assert!(!t.permission_denied && t.dirty);
        assert_eq!(
            d.store.draft(&t.s.key).unwrap().unwrap().text,
            "orig\nedit\n"
        );
    });
}

#[gpui_kit::test]
fn already_elevated_hides_banner_and_rejects_re_elevation(cx: &mut TestAppContext) {
    let _guard = ElevationGuard::elevated();
    let f = Fixture::start(cx);
    let _path = open_and_mark_denied(&f, cx, "admin.txt", "a\n", "b\n");
    assert!(!has_banner(&f, cx));
    f.run(cx, Cmd::SaveElevated);
    cx.update(|c| {
        let toast = f.view.read(c).toast.as_ref().unwrap();
        assert!(toast.warning && toast.text.contains("管理员"));
    });
}
