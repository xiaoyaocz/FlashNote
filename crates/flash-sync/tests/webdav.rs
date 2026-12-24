//! Multi-dialect loopback WebDAV protocol tests covering plain-file layout,
//! capability adaptation, external edits, conflicts, throttling and security.
mod common;
use common::{Dav, Dialect};
use flash_sync::{
    Config, EtagSupport, Item, Kind, Note, Phase, Report, Request, Resolution, test_connection,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
    thread,
    time::Duration,
};
use tempfile::TempDir;
use tiny_http::{Header, Response, Server};

struct Peer {
    _tmp: TempDir,
    req: Request,
}

impl Peer {
    fn new(dav: &Dav, device: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("笔记库");
        fs::create_dir_all(&root).unwrap();
        let req = Request::new(dav.config(device), root, tmp.path().join("state"), vec![]);
        Self { _tmp: tmp, req }
    }
    fn write(&self, path: impl AsRef<Path>, content: &str) {
        let target = self.req.root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, content).unwrap();
    }
    fn add(&mut self, id: &str, path: &str, content: &str) {
        self.write(path, content);
        self.req.notes.push(Note {
            id: id.into(),
            path: path.into(),
            ..Note::default()
        });
    }
    fn remove(&mut self, idx: usize) {
        fs::remove_file(self.req.root.join(&self.req.notes[idx].path)).unwrap();
        self.req.notes[idx].deleted = true;
    }
    fn read(&self, path: impl AsRef<Path>) -> String {
        fs::read_to_string(self.req.root.join(path)).unwrap()
    }
    fn run(&mut self) -> Report {
        let report = self.req.sync("p").unwrap();
        for item in &report.items {
            match item.kind {
                Kind::Download | Kind::DeleteLocal => {
                    let next = Note {
                        id: item.id.clone(),
                        path: item.path.clone(),
                        deleted: item.kind == Kind::DeleteLocal,
                        attachments: item.attachments.clone(),
                        dirty: false,
                    };
                    if let Some(note) = self.req.notes.iter_mut().find(|n| n.id == item.id) {
                        *note = next;
                    } else {
                        self.req.notes.push(next);
                    }
                }
                _ => {}
            }
        }
        report
    }
    fn ok(&mut self) -> Report {
        let report = self.run();
        assert!(
            !report.items.iter().any(|i| i.kind == Kind::Error),
            "{report:#?}"
        );
        report
    }
    fn one(&mut self, kind: Kind) -> Item {
        let mut r = self.run();
        assert_eq!(r.items.len(), 1, "{r:#?}");
        let item = r.items.remove(0);
        assert_eq!(item.kind, kind, "{item:#?}");
        item
    }
}

#[test]
fn probe_adapts_capabilities_across_all_dialects() {
    for (dialect, exp_etag, exp_cond, exp_digest) in [
        (Dialect::StrictRfc, EtagSupport::Strong, true, false),
        (Dialect::Jianguoyun, EtagSupport::Weak, false, false),
        (Dialect::NextcloudHttp2, EtagSupport::Strong, true, false),
        (Dialect::NginxNoEtagDigest, EtagSupport::None, false, true),
    ] {
        let server = Dav::start_with(dialect);
        let cfg = server.config("甲");
        let caps = test_connection(&cfg, "p").unwrap();
        assert_eq!(caps.etag, exp_etag, "{dialect:?}: {caps:?}");
        assert_eq!(caps.conditional_writes(), exp_cond, "{dialect:?}: {caps:?}");
        assert_eq!(caps.digest_auth, exp_digest, "{dialect:?}: {caps:?}");
        server.check(|s| {
            // No user note uploaded; only disposable probe was touched and cleaned up.
            assert!(
                s.data.keys().all(|k| !k.ends_with(".md") && !k.contains("probe-")),
                "{dialect:?}: {:?}",
                s.data.keys().collect::<Vec<_>>()
            );
        });
    }

    // Wrong password still fails cleanly.
    let strict = Dav::start();
    assert!(
        test_connection(&strict.config("甲"), "wrong-password")
            .unwrap_err()
            .to_string()
            .contains("认证失败")
    );
    // Reject unsafe URLs.
    for bad in [
        "http://example.org",
        "https://u:p@example.org/",
        "https://example.org/?secret=abc",
    ] {
        let mut c = strict.config("甲");
        c.server = bad.into();
        assert!(test_connection(&c, "p").is_err());
    }
}

#[test]
fn full_plain_file_lifecycle_works_on_every_dialect() {
    for dialect in [
        Dialect::StrictRfc,
        Dialect::Jianguoyun,
        Dialect::NextcloudHttp2,
        Dialect::NginxNoEtagDigest,
    ] {
        let dav = Dav::start_with(dialect);
        let mut a = Peer::new(&dav, "甲");
        let mut b = Peer::new(&dav, "乙");

        a.add("work", "子目录/计划.md", "# 甲\n![图](assets/a.png)");
        a.write("子目录/assets/a.png", "IMAGE-BYTES");
        a.req.notes[0]
            .attachments
            .push("子目录/assets/a.png".into());
        a.add("skip", "个人/私有.txt", "不要上传");
        a.req.config.exclude.push("个人".into());

        let preview = a.req.preview("p").unwrap();
        assert!(preview.items.iter().any(|i| i.kind == Kind::Upload), "{dialect:?}");
        assert!(preview.items.iter().any(|i| i.kind == Kind::Ignored), "{dialect:?}");
        dav.check(|s| assert!(s.data.is_empty(), "{dialect:?}: preview must not write"));

        // Upload produces readable plain files on the server.
        assert_eq!(a.ok().pending, 0, "{dialect:?}");
        dav.check(|s| {
            let body = s
                .data
                .iter()
                .find(|(k, _)| k.ends_with("/子目录/计划.md"))
                .expect("plain markdown file on WebDAV");
            assert_eq!(body.1.2, "# 甲\n![图](assets/a.png)".as_bytes());
            assert!(s.data.keys().any(|k| k.ends_with("/子目录/assets/a.png")));
        });

        // Second device downloads note and attachment cleanly.
        assert_eq!(b.req.preview("p").unwrap().items[0].kind, Kind::Download);
        assert!(!b.req.root.join("子目录/计划.md").exists());
        b.one(Kind::Download);
        assert_eq!(b.read("子目录/计划.md"), "# 甲\n![图](assets/a.png)");
        assert_eq!(b.read("子目录/assets/a.png"), "IMAGE-BYTES");

        // Rename moves the remote file cleanly.
        let old = a.req.root.join(&a.req.notes[0].path);
        a.req.notes[0].path = "子目录/改名.md".into();
        fs::rename(old, a.req.root.join(&a.req.notes[0].path)).unwrap();
        a.ok();
        let moved = b.one(Kind::Download);
        assert_eq!(moved.id, "work");
        assert!(!b.req.root.join("子目录/计划.md").exists());
        assert_eq!(b.read("子目录/改名.md"), "# 甲\n![图](assets/a.png)");

        // Soft delete propagates as DeleteLocal with a backup copy.
        b.remove(0);
        b.one(Kind::DeleteRemote);
        let result = a.ok();
        let deleted = result
            .items
            .iter()
            .find(|i| i.kind == Kind::DeleteLocal)
            .unwrap();
        assert_eq!(
            fs::read_to_string(deleted.backup_path.as_ref().unwrap()).unwrap(),
            "# 甲\n![图](assets/a.png)"
        );
        assert!(!a.req.root.join("子目录/改名.md").exists());
        assert!(b.ok().items.is_empty());
    }
}

#[test]
fn external_webdav_edits_create_modify_and_conflict_cleanly() {
    let dav = Dav::start_with(Dialect::Jianguoyun);
    let mut a = Peer::new(&dav, "甲");
    let dir = "/记事本/FlashNote";

    // External client creates a plain markdown file directly on the server.
    dav.check(|s| {
        s.put_external(dir, "移动端/随记.md", b"from phone");
        s.put_external(dir, "assets/ignored-orphan.png", b"orphan-img");
        s.put_external(dir, ".env", b"SECRET=1");
    });

    let r = a.ok();
    assert_eq!(r.items.len(), 1, "{r:#?}");
    assert_eq!(r.items[0].kind, Kind::Download);
    assert_eq!(a.read("移动端/随记.md"), "from phone");
    assert!(!a.req.root.join("assets/ignored-orphan.png").exists());
    assert!(!a.req.root.join(".env").exists());

    // External client edits the file while local stays unchanged -> Download.
    dav.check(|s| s.put_external(dir, "移动端/随记.md", b"from phone v2"));
    a.one(Kind::Download);
    assert_eq!(a.read("移动端/随记.md"), "from phone v2");

    // Both local and external client modify -> Conflict.
    a.write("移动端/随记.md", "local v3");
    dav.check(|s| s.put_external(dir, "移动端/随记.md", b"phone v3"));
    let conflict = a.one(Kind::Conflict);
    assert_eq!(
        fs::read_to_string(conflict.conflict_path.unwrap()).unwrap(),
        "phone v3"
    );
    a.req.resolve(&conflict.id, Resolution::Local);
    a.one(Kind::Upload);
    assert_eq!(a.read("移动端/随记.md"), "local v3");
    assert!(a.ok().items.is_empty());
}

#[test]
fn rate_limit_429_retries_and_reports_progress() {
    let dav = Dav::start_with(Dialect::Jianguoyun);
    dav.check(|s| s.rate_limit_once = 1);
    let mut a = Peer::new(&dav, "甲");
    let phases = Arc::new(Mutex::new(Vec::new()));
    let captured = phases.clone();
    a.req = a.req.with_progress(Arc::new(move |p| {
        captured.lock().unwrap().push(p.phase);
    }));
    a.add("doc", "限流测试.md", "hello");
    let r = a.ok();
    assert!(r.items.iter().any(|i| i.kind == Kind::Upload));
    let log = phases.lock().unwrap();
    assert!(log.contains(&Phase::Connecting));
    assert!(log.contains(&Phase::Scanning));
    assert!(log.contains(&Phase::Transferring));
    assert!(log.contains(&Phase::Committing));
}

#[test]
fn concurrent_edits_preserve_both_and_check_resolution_again() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    let mut b = Peer::new(&dav, "乙");
    a.add("doc", "会议.txt", "原稿");
    a.one(Kind::Upload);
    b.one(Kind::Download);
    a.write("会议.txt", "甲的改动");
    b.write("会议.txt", "乙的改动");
    a.one(Kind::Upload);
    let conflict = b.one(Kind::Conflict);
    assert_eq!(b.read("会议.txt"), "乙的改动");
    assert_eq!(
        fs::read_to_string(conflict.conflict_path.unwrap()).unwrap(),
        "甲的改动"
    );
    b.req.resolve("doc", Resolution::Both);
    a.write("会议.txt", "再次修改");
    a.one(Kind::Upload);
    b.one(Kind::Conflict);
    let r = b.ok();
    assert_eq!(r.items.len(), 2, "{r:?}");
    assert_eq!(b.read("会议.txt"), "再次修改");
    let copy = r.items.iter().find(|i| i.id != "doc").unwrap();
    assert_eq!(b.read(&copy.path), "乙的改动");
    a.one(Kind::Download);
    assert_eq!(a.read(&copy.path), "乙的改动");
    assert!(a.ok().items.is_empty());
    assert!(b.ok().items.is_empty());
}

#[test]
fn both_conflict_copies_keep_their_own_relative_image_tree() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    let mut b = Peer::new(&dav, "乙");
    a.add("doc", "docs/n.md", "![图](../assets/img.png)");
    a.write("assets/img.png", "base");
    a.req.notes[0].attachments.push("assets/img.png".into());
    a.one(Kind::Upload);
    b.one(Kind::Download);
    a.write("assets/img.png", "甲版本");
    b.write("assets/img.png", "乙版本");
    a.one(Kind::Upload);
    b.one(Kind::Conflict);
    b.req.resolve("doc", Resolution::Both);
    let result = b.ok();
    let fork = result.items.iter().find(|i| i.id != "doc").unwrap();
    let copied = fork
        .path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("assets/img.png");
    assert_eq!(b.read(&copied), "乙版本");
    assert_eq!(b.read("assets/img.png"), "甲版本");
    assert_eq!(b.read(&fork.path), "![图](../assets/img.png)");
    a.one(Kind::Download);
    assert_eq!(a.read(&copied), "乙版本");
    assert_eq!(a.read("assets/img.png"), "甲版本");
    assert!(a.ok().items.is_empty());
    assert!(b.ok().items.is_empty());
}

#[test]
fn same_name_case_insensitive_and_external_files() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    let mut b = Peer::new(&dav, "乙");
    a.add("a", "readme.md", "one");
    b.add("b", "README.md", "two");
    a.one(Kind::Upload);
    let report = b.ok();
    let new_name = report
        .items
        .iter()
        .find(|i| i.kind == Kind::Download)
        .unwrap()
        .path
        .clone();
    assert_ne!(new_name, PathBuf::from("readme.md"));
    assert_eq!(b.read("README.md"), "two");
    assert_eq!(b.read(&new_name), "one");
    let r = b.ok();
    assert!(
        !r.items.iter().any(|i| i.kind == Kind::Error),
        "{r:#?}"
    );
    a.ok();
    a.ok();
    b.ok();
    assert_eq!(a.req.notes.len(), 2);
    assert_eq!(b.req.notes.len(), 2);
}

#[test]
fn offline_retries_conditional_race_and_corrupt_content() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    let mut b = Peer::new(&dav, "乙");
    a.add("1", "n.txt", "old");
    dav.check(|s| s.offline = true);
    assert!(a.req.sync("p").is_err());
    a.write("n.txt", "latest");
    dav.check(|s| {
        s.offline = false;
        s.expire_commit = true;
    });
    let e = a.one(Kind::Error);
    assert!(e.detail.contains("412"), "{e:?}");
    a.one(Kind::Upload);
    dav.check(|s| s.corrupt = true);
    b.one(Kind::Error);
    assert!(!b.req.root.join("n.txt").exists());
    dav.check(|s| s.corrupt = false);
    b.one(Kind::Download);
    assert_eq!(b.read("n.txt"), "latest");
    a.write("n.txt", "incoming");
    a.one(Kind::Upload);
    b.req.notes[0].dirty = true;
    b.one(Kind::Ignored);
    assert_eq!(b.read("n.txt"), "latest");
    b.req.notes[0].dirty = false;
    b.one(Kind::Download);
    assert_eq!(b.read("n.txt"), "incoming");
    fs::remove_file(b.req.root.join("n.txt")).unwrap();
    b.one(Kind::Error);
    assert!(a.ok().items.is_empty());
}

#[test]
fn missing_directories_malicious_paths_and_bulk_deletes() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    let mut b = Peer::new(&dav, "乙");
    a.add("a", "a.txt", "a");
    a.add("b", "b.txt", "b");
    a.ok();
    b.ok();
    a.remove(0);
    a.remove(1);
    let held = a.ok();
    assert!(held.items.iter().all(|i| i.kind == Kind::Ignored));
    assert_eq!(held.deletes_pending, 2);
    assert!(b.ok().items.is_empty());
    a.req.confirm_deletes = true;
    assert_eq!(a.ok().items.len(), 2);
    let held = b.ok();
    assert!(held.items.iter().all(|i| i.kind == Kind::Ignored));
    assert_eq!(held.deletes_pending, 2);
    b.req.confirm_deletes = true;
    assert_eq!(b.ok().items.len(), 2);
    for bad in [
        "../x.txt",
        "C:/x.txt",
        "/abs",
        "NUL.txt",
        "report.txt:ads",
        "..\\test",
        "foo/bar./x",
    ] {
        b.req.notes[0].path = bad.into();
        let report = b.run();
        assert!(
            report.items.iter().any(|i| i.kind == Kind::Error),
            "{bad} {report:?}"
        );
    }
    b.req.root = b.req.root.join("missing");
    assert!(b.req.sync("p").is_err());
}

#[test]
fn cross_origin_redirect_never_forwards_credentials() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let destination = Server::http("127.0.0.1:0").unwrap();
    let host = server
        .server_addr()
        .to_string()
        .replace("127.0.0.1", "localhost");
    let config = Config {
        server: format!("http://{host}/"),
        username: "loopback".into(),
        ..Default::default()
    };
    let next = format!("http://{}/sensitive", destination.server_addr());
    let worker = thread::spawn(move || {
        let req = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(req.method().as_str(), "PROPFIND");
        assert!(req.headers().iter().any(|h| h.field.equiv("Authorization")));
        let redirect = Response::from_string("do-not-log-this-reply")
            .with_status_code(307)
            .with_header(Header::from_bytes("Location", next).unwrap());
        req.respond(redirect).unwrap();
    });
    let error = test_connection(&config, "do-not-log-this-secret").unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("跨源重定向"));
    assert!(!text.contains("do-not-log"));
    worker.join().unwrap();
    assert!(
        destination
            .recv_timeout(Duration::from_millis(50))
            .unwrap()
            .is_none()
    );
}

#[test]
fn legacy_v1_remote_dir_is_detected_and_left_untouched() {
    let dav = Dav::start();
    dav.check(|s| {
        s.put_external("/记事本/FlashNote", "flashnote-v1/notes/abc.json", b"{}");
    });
    let mut a = Peer::new(&dav, "甲");
    let report = a.ok();
    assert!(report.has_legacy_v1);
    assert!(report.items.is_empty());
    dav.check(|s| {
        assert!(s.data.keys().any(|k| k.contains("/flashnote-v1/notes/abc.json")));
    });
}

#[test]
fn legacy_v1_local_ledger_upgrades_gracefully() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    let root = a.req.root.canonicalize().unwrap();
    let state = a
        .req
        .state_dir
        .join(flash_sync::state_name(&a.req.config, &root).unwrap());
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("ledger.json"),
        br#"{"bases":{},"pending":{},"conflicts":{},"unreferenced":{},"last_gc":0}"#,
    )
    .unwrap();
    a.add("doc", "hello.md", "hi");
    a.one(Kind::Upload);
    assert!(state.join("ledger.v1.bak").is_file());
}

#[test]
fn cancellation_stops_sync_without_uploading_notes() {
    let dav = Dav::start();
    let mut a = Peer::new(&dav, "甲");
    a.add("1", "秘密.txt", "不应上传");
    a.req.cancel.store(true, Ordering::Relaxed);
    assert!(a.req.sync("p").is_err());
    dav.check(|s| assert!(s.data.is_empty()));
}
