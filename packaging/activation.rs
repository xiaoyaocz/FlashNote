//! Real multi-process regression for the Windows activation protocol. The child
//! uses the production parser, listener, wait-host and forwarding code. Only the
//! GUI is replaced by a fixture retaining one handle per simulated document.
#![cfg(windows)]
#[allow(dead_code, unused_imports)]
#[path = "../src/platform.rs"]
mod platform;

use anyhow::{Context, Result, ensure};
use platform::Launch;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ROLE: &str = "FLASHNOTE_TEST_ACTIVATION_HOME";
const TIMEOUT: Duration = Duration::from_secs(20);

fn worker(root: PathBuf) -> Result<()> {
    let launch = Launch::parse()?;
    let (tx, rx) = async_channel::unbounded();
    let Some(_owner) = platform::primary(&launch, tx)? else {
        return Ok(());
    };
    if launch.quick {
        // Model a closed GPUI window whose process still owns the pipe
        // while disposing of its tray and graphics resources.
        drop(rx);
        fs::write(root.join("closing"), "")?;
        thread::sleep(Duration::from_millis(600));
        return Ok(());
    }
    if !launch.host && root.join("closing").exists() {
        return platform::write_json(&root.join("request-1.json"), &launch);
    }
    ensure!(launch.host && !launch.wait && launch.files.is_empty());
    let mut handles = Vec::new();
    let start = Instant::now();
    let mut count = 0;
    while !root.join("finish").exists() && root.exists() {
        ensure!(start.elapsed() < TIMEOUT * 2, "fixture timeout");
        while let Ok(msg) = rx.try_recv() {
            count += 1;
            ensure!(msg.launch.wait == msg.wait.is_some());
            ensure!(!msg.launch.host);
            if let Some(wait) = msg.wait {
                for i in 0..msg.launch.files.len().max(1) {
                    handles.push((root.join(format!("close-{count}-{i}")), wait.clone()));
                }
            }
            platform::write_json(&root.join(format!("request-{count}.json")), &msg.launch)?;
        }
        handles.retain(|(marker, _)| !marker.exists());
        thread::sleep(Duration::from_millis(10));
    }
    fs::write(root.join("finished"), "")?;
    Ok(())
}

struct Fixture(tempfile::TempDir);
impl Fixture {
    fn path(&self) -> &Path {
        self.0.path()
    }

    fn start(&self, args: &[&str]) -> Result<Child> {
        Command::new(env::current_exe()?)
            .args(args)
            .current_dir(self.path())
            .env(ROLE, self.path())
            .env("FLASHNOTE_HOME", self.path())
            .stdin(Stdio::null())
            .spawn()
            .context("starting activation client")
    }

    fn received(&self, index: usize) -> Result<Launch> {
        let file = self.path().join(format!("request-{index}.json"));
        until(|| file.exists())?;
        Ok(serde_json::from_slice(&fs::read(file)?)?)
    }

    fn release(&self, index: usize, doc: usize) -> Result<()> {
        fs::write(self.path().join(format!("close-{index}-{doc}")), "")?;
        Ok(())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::write(self.path().join("finish"), "");
    }
}

fn until(mut condition: impl FnMut() -> bool) -> Result<()> {
    let start = Instant::now();
    while !condition() {
        ensure!(start.elapsed() < TIMEOUT, "activation timed out");
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn completed(child: &mut Child) -> Result<()> {
    until(|| child.try_wait().is_ok_and(|status| status.is_some()))?;
    ensure!(child.wait()?.success(), "client failed");
    Ok(())
}

fn concurrent_waiters() -> Result<()> {
    let fixture = Fixture(tempfile::tempdir()?);
    let root = fixture.path();
    let mut clients = Vec::new();
    for n in 0..5 {
        let file = format!("{n}.txt");
        clients.push((root.join(&file), fixture.start(&["--wait", "--", &file])?));
    }
    let mut delivered = std::collections::HashSet::new();
    for i in 1..=clients.len() {
        let received = fixture.received(i)?;
        ensure!(received.wait && received.files.len() == 1);
        let path = &received.files[0];
        ensure!(delivered.insert(path.clone()), "request delivered twice");
        let (_, child) = clients
            .iter_mut()
            .find(|(p, _)| p == path)
            .context("unexpected path")?;
        ensure!(child.try_wait()?.is_none());
        fixture.release(i, 0)?;
        completed(child)?;
    }
    fs::write(root.join("finish"), "")?;
    until(|| root.join("finished").exists())
}

fn reopen_during_shutdown(wait: bool) -> Result<()> {
    let fixture = Fixture(tempfile::tempdir()?);
    let root = fixture.path();
    let mut old = fixture.start(&["--quick"])?;
    until(|| root.join("closing").exists())?;
    let mut args = vec!["--", "接力 106.txt"];
    if wait {
        args.insert(0, "--wait");
    }
    let mut new = fixture.start(&args)?;
    completed(&mut old)?;
    if !wait {
        completed(&mut new)?;
    }
    let request = fixture.received(1)?;
    ensure!(request.wait == wait && request.files == [root.join("接力 106.txt")]);
    if wait {
        ensure!(new.try_wait()?.is_none());
        fixture.release(1, 0)?;
        completed(&mut new)?;
        fs::write(root.join("finish"), "")?;
        until(|| root.join("finished").exists())?;
        ensure!(!root.join("request-2.json").exists());
    }
    Ok(())
}

fn run() -> Result<()> {
    let fixture = Fixture(tempfile::tempdir()?);
    let root = fixture.path();
    let mut cold = fixture.start(&["--wait", "--", "中文 笔记🚀.txt", "A & %x%.log"])?;
    let first = fixture.received(1)?;
    ensure!(first.wait && !first.print);
    ensure!(first.files == [root.join("中文 笔记🚀.txt"), root.join("A & %x%.log")]);
    ensure!(cold.try_wait()?.is_none());
    fixture.release(1, 0)?;

    let mut blank = fixture.start(&["--wait", "--"])?;
    let second = fixture.received(2)?;
    ensure!(second.wait && second.files.is_empty());
    ensure!(blank.try_wait()?.is_none());
    fixture.release(2, 0)?;
    completed(&mut blank)?;
    ensure!(cold.try_wait()?.is_none(), "closed an unrelated request");

    let mut warm = fixture.start(&["--wait", "--", "--literal.md"])?;
    let third = fixture.received(3)?;
    ensure!(third.wait && third.files == [root.join("--literal.md")]);
    fixture.release(1, 1)?;
    completed(&mut cold)?;
    ensure!(
        warm.try_wait()?.is_none(),
        "closing the cold request stopped the host"
    );

    // A racing cold-start helper must not generate an extra blank tab.
    completed(&mut fixture.start(&["--wait-host"])?)?;
    completed(&mut fixture.start(&["--", "1.txt", "--print", "2.log"])?)?;
    let menu = fixture.received(4)?;
    ensure!(!menu.wait && !menu.print && menu.files.len() == 3);
    ensure!(menu.files[1] == root.join("--print"));
    completed(&mut fixture.start(&["--print", "--", "打印.txt"])?)?;
    let print = fixture.received(5)?;
    ensure!(print.print && !print.wait && print.files == [root.join("打印.txt")]);
    completed(&mut fixture.start(&["/P", "打印.txt"])?)?;
    ensure!(fixture.received(6)?.print);
    fixture.release(3, 0)?;
    completed(&mut warm)?;
    ensure!(!root.join("Data").exists() && !root.join("Notes").exists());
    fs::write(root.join("finish"), "")?;
    until(|| root.join("finished").exists())?;
    concurrent_waiters()?;
    reopen_during_shutdown(false)?;
    reopen_during_shutdown(true)?;
    println!(
        "activation passed: cold/warm waits, blank request, independent tabs, menu, print, reopen during shutdown"
    );
    Ok(())
}

fn main() -> Result<()> {
    // Ignore all rust-test options in the coordinator. Only the workers parse
    // editor flags, so --include-ignored and --test-threads remain harmless.
    if let Some(root) = env::var_os(ROLE) {
        worker(root.into())
    } else {
        run()
    }
}
