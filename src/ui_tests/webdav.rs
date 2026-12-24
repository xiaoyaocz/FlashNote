use super::*;
use crate::services::credential;
use flash_sync::{Kind, Resolution};

#[path = "../../crates/flash-sync/tests/common/mod.rs"]
mod dav_fixture;

struct CredGuard(String);

impl Drop for CredGuard {
    fn drop(&mut self) {
        let _ = crate::platform::set_secret(&self.0, "");
    }
}

#[gpui_kit::test]
fn webdav_settings_test_preview_sync_and_interval_picker(cx: &mut TestAppContext) {
    let dav = dav_fixture::Dav::start_with(dav_fixture::Dialect::Jianguoyun);
    let cfg = dav.config("ui-test");
    let _guard = CredGuard(credential("WebDAV", &cfg.server, &cfg.username));

    let f = Fixture::start(cx);
    // Create a saved note in the library so preview and sync have real content.
    let saved = cx.update(|c| {
        let store = f.view.read(c).store.clone();
        store
            .create_named("# 同步测试\nHello WebDAV", "md", "", "sync-note")
            .unwrap()
    });
    assert!(saved.id.is_some());

    f.run(cx, Cmd::Settings(1));
    cx.update_window(f.window.into(), |_, w, c| {
        for (name, val) in [
            ("server", cfg.server.clone()),
            ("directory", cfg.directory.clone()),
            ("username", cfg.username.clone()),
            ("password", "p".to_owned()),
            ("device", cfg.device.clone()),
        ] {
            let field = f.view.read(c).fields[name].clone();
            field.update(c, |e, c| e.set_value(val, w, c));
        }
    })
    .unwrap();
    f.frame(cx);

    f.run(cx, Cmd::Test);
    f.wait_for(cx, |d| {
        !d.network.busy && d.network.validated && d.network.capabilities.is_some()
    });

    f.run(cx, Cmd::PreviewSync);
    f.wait_for(cx, |d| !d.network.busy && d.network.preview.is_some());
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Sync);
        assert!(d.network.report.items.iter().any(|i| i.kind == Kind::Upload));
    });
    // Preview must never upload user files.
    dav.check(|s| assert!(s.data.is_empty()));

    // Enable sync and run the real upload.
    cx.update(|c| {
        f.view.update(c, |d, _| {
            d.cfg.sync = true;
            d.cfg.paused = false;
            d.network.preview = None;
        });
    });
    f.run(cx, Cmd::Sync);
    f.wait_for(cx, |d| !d.network.busy && d.network.last_sync.is_some());
    dav.check(|s| {
        let uploaded = s
            .data
            .iter()
            .find(|(k, _)| k.ends_with(".md"))
            .expect("plain markdown file uploaded");
        let text = String::from_utf8_lossy(&uploaded.1.2).replace("\r\n", "\n");
        assert_eq!(text, "# 同步测试\nHello WebDAV");
    });

    f.run(cx, Cmd::SetSyncInterval(300));
    cx.update(|c| assert_eq!(f.view.read(c).cfg.dav.sync_interval_secs, 300));
}

#[gpui_kit::test]
fn webdav_external_conflict_diff_and_resolution(cx: &mut TestAppContext) {
    let dav = dav_fixture::Dav::start();
    let cfg = dav.config("ui-conflict");
    let _guard = CredGuard(credential("WebDAV", &cfg.server, &cfg.username));

    let f = Fixture::start(cx);
    let (doc, rel) = cx.update(|c| {
        let store = f.view.read(c).store.clone();
        let doc = store.create_named("base", "md", "", "conflict-note").unwrap();
        let rel = doc
            .path
            .strip_prefix(store.root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        (doc, rel)
    });
    let id = doc.id.clone().unwrap();

    f.run(cx, Cmd::Settings(1));
    cx.update_window(f.window.into(), |_, w, c| {
        for (name, val) in [
            ("server", cfg.server.clone()),
            ("directory", cfg.directory.clone()),
            ("username", cfg.username.clone()),
            ("password", "p".to_owned()),
            ("device", cfg.device.clone()),
        ] {
            let field = f.view.read(c).fields[name].clone();
            field.update(c, |e, c| e.set_value(val, w, c));
        }
    })
    .unwrap();
    f.frame(cx);

    f.run(cx, Cmd::PreviewSync);
    f.wait_for(cx, |d| !d.network.busy && d.network.preview.is_some());
    cx.update(|c| {
        f.view.update(c, |d, _| {
            d.cfg.sync = true;
            d.cfg.paused = false;
            d.network.preview = None;
        });
    });
    f.run(cx, Cmd::Sync);
    f.wait_for(cx, |d| !d.network.busy && d.network.last_sync.is_some());

    // Modify both local note and remote plain file directly.
    cx.update(|c| {
        let store = f.view.read(c).store.clone();
        let loaded = store.load(&doc.path).unwrap();
        store.save(&loaded, "local edit").unwrap();
    });
    dav.check(|s| s.put_external("/记事本/FlashNote", &rel, b"remote edit"));

    f.run(cx, Cmd::Sync);
    f.wait_for(cx, |d| {
        !d.network.busy
            && d.network
                .report
                .items
                .iter()
                .any(|i| i.kind == Kind::Conflict)
    });

    f.run(cx, Cmd::Conflict(0));
    cx.update(|c| assert!(f.view.read(c).pane.is_some()));

    // Resolve directly with local version (Cmd::Resolve opens a confirmation prompt in UI).
    cx.update_window(f.window.into(), |_, _, c| {
        f.view
            .update(c, |d, c| d.sync(false, Some((id.clone(), Resolution::Local)), false, c).unwrap())
    })
    .unwrap();
    f.wait_for(cx, |d| {
        !d.network.busy
            && d.network.report.items.iter().any(|i| i.kind == Kind::Upload)
            && !d.network.report.items.iter().any(|i| i.kind == Kind::Conflict)
    });
}
