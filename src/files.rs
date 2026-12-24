//! File operations are dispatched on workers. Only stable tab keys and versioned
//! snapshots cross the thread boundary.
use crate::{
    app::Desk,
    commands::{Cmd, Panel},
    i18n::{message, tr},
    reader,
    services::Network,
    text::{self, Pattern},
};
use anyhow::{Context as _, Result, bail, ensure};
use flash_store::{Encoding, Eol, Format};
use gpui_kit::{App, Context, Window};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || a.to_string_lossy().replace('/', "\\").to_lowercase()
            == b.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn preview_list(items: impl IntoIterator<Item = String>) -> String {
    let mut rows = items.into_iter().take(13).collect::<Vec<_>>();
    if rows.len() > 12 {
        rows[12] = "…".into();
    }
    rows.join("\n")
}

fn diff(before: &str, after: &str, before_label: &str, after_label: &str) -> String {
    if before == after {
        return tr("两份内容完全相同。");
    }
    // Avoid constructing a multi-million-line diff for a large one-line file.
    if before.len().saturating_add(after.len()) > 2 * 1024 * 1024 {
        let at = before
            .chars()
            .zip(after.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let fragment = |s: &str| {
            s.chars()
                .skip(at.saturating_sub(80))
                .take(1500)
                .collect::<String>()
        };
        return message(&format!(
            "文档较大，显示第 {} 个字符附近的首处差异\n\n− {before_label}\n{}\n\n+ {after_label}\n{}",
            at + 1,
            fragment(before),
            fragment(after)
        ));
    }
    similar::TextDiff::configure()
        .timeout(Duration::from_millis(250))
        .diff_lines(before, after)
        .unified_diff()
        .context_radius(3)
        .header(&tr(before_label), &tr(after_label))
        .to_string()
}

fn copy_large(source: &Path, path: &Path) -> Result<()> {
    ensure!(
        !path.try_exists()?,
        "为避免覆盖原件，大文件副本请另选新文件名"
    );
    let mut src = fs::File::open(source)?;
    let initial = src.metadata()?;
    let mut target = tempfile::NamedTempFile::new_in(path.parent().context("目标目录无效")?)?;
    let copied = io::copy(&mut src, target.as_file_mut())?;
    ensure!(
        copied == initial.len() && initial.modified().ok() == src.metadata()?.modified().ok(),
        "复制期间原件已变化，请重试"
    );
    target.as_file().sync_all()?;
    target.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

impl Desk {
    // IFileDialog::Show pumps Win32 messages. Running it from a GPUI input
    // listener would re-enter AppCell::borrow_mut across an extern callback.
    // rfd's asynchronous backend uses its own STA, with an owned parent HWND.
    pub(crate) fn pick<T: 'static>(
        &mut self,
        w: &mut Window,
        c: &mut Context<Self>,
        selection: impl Future<Output = Option<T>> + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Result<()> + 'static,
    ) {
        if self.picking || self.quitting {
            return;
        }
        self.picking = true;
        c.spawn_in(w, async move |this, cx| {
            let result = selection.await;
            let _ = this.update_in(cx, |d, w, c| {
                d.picking = false;
                match result {
                    Some(value) => {
                        if let Err(err) = done(d, value, w, c) {
                            d.quitting = false;
                            d.warn(format!("{err:#}"));
                        }
                    }
                    None => d.quitting = false,
                }
                c.notify();
            });
        })
        .detach();
    }

    pub(crate) fn ask(
        &mut self,
        msg: impl AsRef<str>,
        w: &mut Window,
        c: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> Result<()> + 'static,
    ) {
        let dialog = rfd::AsyncMessageDialog::new()
            .set_parent(&*w)
            .set_title("FlashNote")
            .set_description(message(msg.as_ref()))
            .set_buttons(rfd::MessageButtons::OkCancel)
            .show();
        self.pick(
            w,
            c,
            async move { (dialog.await == rfd::MessageDialogResult::Ok).then_some(()) },
            move |d, (), w, c| done(d, w, c),
        );
    }

    pub(crate) fn open_selected(
        &mut self,
        files: Vec<rfd::FileHandle>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        if !files.is_empty() {
            self.dismiss(w, c);
            for file in files {
                self.open(file.into(), w, c);
            }
        }
        Ok(())
    }

    pub fn files(&mut self, cmd: Cmd, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        match cmd {
            Cmd::SaveAs => self.save_as_dialog(false, w, c)?,
            Cmd::Import => self.import_dialog(w, c)?,
            Cmd::CopyNote => self.copy_note(false, false, w, c)?,
            Cmd::ClipLocal => self.copy_note(true, false, w, c)?,
            Cmd::ClipSource => self.copy_note(false, true, w, c)?,
            Cmd::Rename => self.rename_file(w, c)?,
            Cmd::RenameNote(id) => self.rename_note_by_id(id, w, c)?,
            Cmd::SaveNoteAs(id) => self.save_note_as(id, w, c)?,
            Cmd::Trash(id) => self.trash_note(id, w, c)?,
            Cmd::Restore(id) => {
                ensure!(!self.network.busy, "请等待同步完成");
                let store = self.store.clone();
                self.work(
                    move || store.restore(&id),
                    |d, n, w, c| {
                        d.network.edited();
                        d.refresh();
                        if !d.in_settings() {
                            d.open(n.path, w, c);
                        }
                        d.info("笔记已还原");
                    },
                );
            }
            Cmd::Star(id) => self.toggle_star(id)?,
            Cmd::Reload => self.reopen_file(None, w, c)?,
            Cmd::Hex => {
                let t = self.tab();
                ensure!(t.path().is_some(), "请先打开或保存文件");
                ensure!(!t.dirty, "请先保存修改再查看 HEX");
                ensure!(
                    !t.saving && !t.loading && !t.editor.read(c).is_composing(),
                    "请等待载入、保存或输入法组词结束"
                );
                self.dismiss(w, c);
                if !self.tab().hex() {
                    self.reload(self.active, None, true, w, c);
                }
            }
            Cmd::Encoding(enc, true) => self.reopen_file(Some(enc), w, c)?,
            Cmd::Encoding(enc, false) => {
                let mut fmt = self.tab().format;
                fmt.encoding = enc;
                fmt.bom = match enc {
                    Encoding::Utf16Le | Encoding::Utf16Be => true,
                    Encoding::Utf8 => fmt.bom,
                    _ => false,
                };
                self.change_format(fmt, w, c)?;
            }
            Cmd::Eol(eol) => {
                let mut fmt = self.tab().format;
                ensure!(
                    eol != Eol::Mixed
                        || self
                            .tab()
                            .doc
                            .as_ref()
                            .is_some_and(|d| d.stamp.format.eol == Eol::Mixed),
                    "原文件未使用混合行尾"
                );
                fmt.eol = eol;
                self.change_format(fmt, w, c)?;
            }
            Cmd::Bom => {
                let mut fmt = self.tab().format;
                ensure!(!fmt.encoding.marker().is_empty(), "当前编码不支持 BOM");
                fmt.bom = !fmt.bom;
                self.change_format(fmt, w, c)?;
            }
            Cmd::History => {
                let path = self
                    .tab()
                    .s
                    .path
                    .clone()
                    .context("保存文件后才能查看版本历史")?;
                let key = self.tab().s.key.clone();
                let store = self.store.clone();
                self.history.clear();
                self.panel = Panel::History;
                self.work(
                    move || store.history(path),
                    move |d, items, _, _| {
                        if d.tab().s.key == key {
                            d.history = items;
                            if d.history.is_empty() {
                                d.info("此文档还没有历史版本");
                            }
                        }
                    },
                );
            }
            Cmd::Version(id) => self.review_version(id, false, w, c)?,
            Cmd::UseVersion(id) => self.review_version(id, true, w, c)?,
            Cmd::Migrate => self.move_library(w, c)?,
            Cmd::ConvertBatch(encoding) => {
                let picker = rfd::AsyncFileDialog::new()
                    .set_parent(w)
                    .set_title(tr("选择需要转码的文本文件"));
                self.pick(w, c, picker.pick_files(), move |d, paths, _, _| {
                    d.convert_files(encoding, paths);
                    Ok(())
                });
            }
            Cmd::DirEncoding(enc) => {
                let mut dialog = rfd::AsyncFileDialog::new()
                    .set_parent(&*w)
                    .set_title(tr("选择默认编码适用的文件夹"));
                if let Some(parent) = self.tab().path().and_then(Path::parent) {
                    dialog = dialog.set_directory(parent);
                }
                self.pick(w, c, dialog.pick_folder(), move |d, folder, _, _| {
                    let dir = PathBuf::from(folder);
                    let store = d.store.clone();
                    d.work(
                        move || {
                            store.set_dir_encoding(&dir, enc)?;
                            Ok(dir)
                        },
                        move |d, dir, _, _| {
                            let label = enc.map_or_else(|| tr("自动检测"), |enc| enc.to_string());
                            d.info(format!(
                                "{} 的默认编码为 {label}，重新打开时生效",
                                dir.display()
                            ));
                        },
                    );
                    Ok(())
                });
            }
            Cmd::Batch(apply) => self.folder_search(apply, w, c)?,
            _ => bail!("未识别的文件操作"),
        }
        Ok(())
    }

    pub(crate) fn save_as_dialog(
        &mut self,
        close: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let tab = self.tab();
        ensure!(
            !tab.asleep && !tab.loading && !tab.saving && !tab.editor.read(c).is_composing(),
            "请等待载入、保存或输入法组词结束"
        );
        let suggested = tab.path().map(name).unwrap_or_else(|| {
            message(&format!(
                "未命名.{}",
                match tab.s.lang.as_str() {
                    "markdown" => "md",
                    "svg" => "svg",
                    _ => "txt",
                }
            ))
        });
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_parent(&*w)
            .set_title(tr("另存为"))
            .set_file_name(&suggested);
        if let Some(dir) = tab.path().and_then(Path::parent) {
            dialog = dialog.set_directory(dir);
        }
        let key = tab.s.key.clone();
        let revision = tab.revision;
        self.pick(w, c, dialog.save_file(), move |d, file, _, c| {
            d.save_selected(&key, revision, close, file.into(), c)
        });
        Ok(())
    }

    pub(crate) fn save_selected(
        &mut self,
        key: &str,
        revision: u64,
        close: bool,
        path: PathBuf,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let index = self.index(key).context("请等待文件操作或组词完成")?;
        let tab = &self.tabs[index];
        ensure!(
            tab.revision == revision
                && !tab.asleep
                && !tab.loading
                && !tab.saving
                && !tab.editor.read(c).is_composing(),
            "请等待载入、保存或输入法组词结束"
        );
        ensure!(
            !self
                .tabs
                .iter()
                .any(|t| t.path().is_some_and(|p| same_path(p, &path))),
            "此文件已在标签中打开，请选择不同文件名"
        );
        let open_paths = self
            .tabs
            .iter()
            .filter_map(|t| {
                t.doc
                    .as_ref()
                    .map(|doc| doc.path.clone())
                    .or_else(|| t.s.path.clone())
            })
            .collect::<Vec<_>>();
        let overwrite = path.try_exists()?;
        let ed = tab.editor.read(c);
        let fmt = tab.format;
        let store = self.store.clone();
        if tab.big.is_some() {
            let src = tab.s.path.clone().context("缺少源文件路径")?;
            // A HEX selection is a range of rendered glyphs. Saving a binary
            // copy must preserve the actual bytes even after a search/jump.
            let part = if tab.hex() || ed.selected_range().is_empty() {
                String::new()
            } else {
                let value = tab.selection(c);
                ensure!(!value.is_empty(), "请选择日志中的实际内容");
                value
            };
            self.work(
                move || {
                    let path = store.copy_target(&path, &open_paths)?;
                    if part.is_empty() {
                        copy_large(&src, &path)?;
                    } else {
                        store.save_as(&path, &part, fmt, overwrite)?;
                    }
                    Ok(path)
                },
                |d, path, _, _| d.info(format!("已导出 {}", path.display())),
            );
            self.info("正在导出大文件或选区…");
            return Ok(());
        }
        let rev = tab.revision;
        let key = tab.s.key.clone();
        let doc = tab.doc.clone();
        let clear_key = key.clone();
        let snapshot = ed.text().clone();
        if close {
            self.closing.insert(key.clone());
        }
        self.tabs[index].saving = true;
        let save_path = path.clone();
        self.work(
            move || {
                Ok(store.copy_target(&save_path, &open_paths).and_then(|dest| {
                    let text = snapshot.to_string();
                    let saved = store.save_copy(doc.as_deref(), dest, &text, fmt, overwrite)?;
                    Ok((saved, store.clear_own_draft(&clear_key, rev, &text).err()))
                }))
            },
            move |d, result, w, c| {
                let Some(i) = d.index(&key) else { return };
                d.tabs[i].saving = false;
                match result {
                    Ok((mut saved, cleanup)) => {
                        saved.text = String::new();
                        let dest = saved.path.clone();
                        let tab = &mut d.tabs[i];
                        tab.saved_draft = 0;
                        tab.s.autosave = false;
                        tab.s.readonly = false;
                        tab.readonly_file = false;
                        tab.external_change = false;
                        tab.permission_denied = false;
                        tab.error = None;
                        if tab.revision == rev {
                            tab.dirty = false;
                            tab.format = saved.format;
                        }
                        tab.doc = Some(Arc::new(saved));
                        d.attach_path(i, &dest, w, c);
                        if d.cfg.recent {
                            let dest = crate::platform::normalize_path(&dest);
                            d.cfg.recent_files.retain(|p| !same_path(p, &dest));
                            d.cfg.recent_files.insert(0, dest.clone());
                            d.cfg.recent_files.truncate(50);
                        }
                        d.info(format!("已另存为 {}", dest.display()));
                        if let Some(err) = cleanup {
                            d.warn(err);
                        }
                        d.persist(c);
                    }
                    Err(e) => {
                        let was_closing = d.closing.remove(&key);
                        let was_quitting = d.quitting;
                        d.force.remove(&key);
                        d.quitting = false;
                        if flash_store::is_permission_denied(&e) && !crate::platform::is_elevated()
                        {
                            let dest = path.clone();
                            let prompt = message(&format!(
                                "没有写入“{}”的权限。\n是否以管理员身份另存到此位置？",
                                dest.display()
                            ));
                            let elevate_label = tr("以管理员身份保存");
                            let other_label = tr("选择其他位置…");
                            let cancel_label = tr("取消");
                            let dialog = rfd::AsyncMessageDialog::new()
                                .set_parent(&*w)
                                .set_title(tr("FlashNote · 需要管理员权限"))
                                .set_description(prompt)
                                .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                                    elevate_label.clone(),
                                    other_label.clone(),
                                    cancel_label.clone(),
                                ))
                                .show();
                            d.pick(
                                w,
                                c,
                                async move { Some(dialog.await) },
                                move |d, result, w, c| {
                                    match result {
                                        rfd::MessageDialogResult::Yes => {
                                            if was_quitting {
                                                d.quitting = true;
                                            }
                                            d.save_selected_elevated(
                                                &key,
                                                rev,
                                                was_closing,
                                                dest,
                                                overwrite,
                                                w,
                                                c,
                                            )?;
                                        }
                                        rfd::MessageDialogResult::Custom(ref v)
                                            if v == &elevate_label =>
                                        {
                                            if was_quitting {
                                                d.quitting = true;
                                            }
                                            d.save_selected_elevated(
                                                &key,
                                                rev,
                                                was_closing,
                                                dest,
                                                overwrite,
                                                w,
                                                c,
                                            )?;
                                        }
                                        rfd::MessageDialogResult::No => {
                                            if let Some(i) = d.index(&key) {
                                                d.focus(i, w, c);
                                            }
                                            if was_quitting {
                                                d.quitting = true;
                                            }
                                            let err = d.save_as_dialog(was_closing, w, c).err();
                                            if let Some(err) = err {
                                                d.quitting = false;
                                                d.warn(err);
                                            }
                                        }
                                        rfd::MessageDialogResult::Custom(ref v)
                                            if v == &other_label =>
                                        {
                                            if let Some(i) = d.index(&key) {
                                                d.focus(i, w, c);
                                            }
                                            if was_quitting {
                                                d.quitting = true;
                                            }
                                            let err = d.save_as_dialog(was_closing, w, c).err();
                                            if let Some(err) = err {
                                                d.quitting = false;
                                                d.warn(err);
                                            }
                                        }
                                        _ => {
                                            d.quitting = false;
                                        }
                                    }
                                    Ok(())
                                },
                            );
                        } else {
                            d.warn(format!("另存失败，原内容已保留 · {e:#}"));
                        }
                    }
                }
                d.resume_tab(i, w, c);
            },
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn save_selected_elevated(
        &mut self,
        key: &str,
        revision: u64,
        close: bool,
        path: PathBuf,
        overwrite: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(!crate::platform::is_elevated(), "当前已以管理员身份运行");
        let index = self.index(key).context("请等待文件操作或组词完成")?;
        let tab = &self.tabs[index];
        ensure!(
            tab.revision == revision
                && !tab.asleep
                && !tab.loading
                && !tab.saving
                && !tab.editor.read(c).is_composing(),
            "请等待载入、保存或输入法组词结束"
        );
        let open_paths = self
            .tabs
            .iter()
            .filter_map(|t| {
                t.doc
                    .as_ref()
                    .map(|doc| doc.path.clone())
                    .or_else(|| t.s.path.clone())
            })
            .collect::<Vec<_>>();
        let fmt = tab.format;
        let doc = tab.doc.clone();
        let snapshot = tab.editor.read(c).text().clone();
        let store = self.store.clone();
        let clear_key = key.to_owned();
        let tab_key = key.to_owned();
        let hwnd = crate::platform::window_hwnd(w);
        if close {
            self.closing.insert(tab_key.clone());
        }
        self.tabs[index].saving = true;
        self.tabs[index].elevating = true;
        let tx = self.sender.clone();
        crate::platform::spawn_elevate(move || {
            let text = snapshot.to_string();
            let result = match store.prepare_elevated_save_copy(
                doc.as_deref(),
                &path,
                &open_paths,
                &text,
                fmt,
                overwrite,
            ) {
                Ok(flash_store::ElevatedPlan::NoChange(saved)) => {
                    Ok((saved, store.clear_own_draft(&clear_key, revision, &text).err()))
                }
                Ok(flash_store::ElevatedPlan::Write(prepared)) => {
                    match crate::elevate::write(&prepared.op, &prepared.bytes, hwnd) {
                        Ok(written) => match store.commit_elevated_save(prepared, written) {
                            Ok(saved) => {
                                Ok((saved, store.clear_own_draft(&clear_key, revision, &text).err()))
                            }
                            Err(e) => Err(Err(e)),
                        },
                        Err(err) => {
                            let _ = store.abort_elevated_save(prepared);
                            Err(Ok(err))
                        }
                    }
                }
                Err(e) => Err(Err(e)),
            };
            tx.post(move |d, w, c| {
                let Some(i) = d.index(&tab_key) else { return };
                d.tabs[i].saving = false;
                d.tabs[i].elevating = false;
                match result {
                    Ok((mut saved, cleanup)) => {
                        saved.text = String::new();
                        let dest = saved.path.clone();
                        let tab = &mut d.tabs[i];
                        tab.saved_draft = 0;
                        tab.s.autosave = false;
                        tab.s.readonly = false;
                        tab.readonly_file = false;
                        tab.external_change = false;
                        tab.permission_denied = false;
                        tab.error = None;
                        if tab.revision == revision {
                            tab.dirty = false;
                            tab.format = saved.format;
                        }
                        tab.doc = Some(Arc::new(saved));
                        d.attach_path(i, &dest, w, c);
                        if d.cfg.recent {
                            let dest = crate::platform::normalize_path(&dest);
                            d.cfg.recent_files.retain(|p| !same_path(p, &dest));
                            d.cfg.recent_files.insert(0, dest.clone());
                            d.cfg.recent_files.truncate(50);
                        }
                        d.info(format!("已另存为 {}", dest.display()));
                        if let Some(err) = cleanup {
                            d.warn(err);
                        }
                        d.persist(c);
                    }
                    Err(Ok(crate::elevate::ElevatedError::Cancelled)) => {
                        d.quitting = false;
                        d.closing.remove(&tab_key);
                        d.force.remove(&tab_key);
                        d.warn("已取消管理员授权，修改保留在本机草稿");
                    }
                    Err(Ok(crate::elevate::ElevatedError::StillDenied(msg))) => {
                        d.quitting = false;
                        d.closing.remove(&tab_key);
                        d.force.remove(&tab_key);
                        d.warn(format!(
                            "已以管理员身份尝试，仍无法写入（可能受系统或安全软件保护），请另存为副本 · {msg}"
                        ));
                    }
                    Err(Ok(err)) => {
                        d.quitting = false;
                        d.closing.remove(&tab_key);
                        d.force.remove(&tab_key);
                        d.warn(format!("另存失败，原内容已保留 · {err}"));
                    }
                    Err(Err(e)) => {
                        d.quitting = false;
                        d.closing.remove(&tab_key);
                        d.force.remove(&tab_key);
                        d.warn(format!("另存失败，原内容已保留 · {e:#}"));
                    }
                }
                d.resume_tab(i, w, c);
            });
        });
        Ok(())
    }

    fn attach_path(&mut self, i: usize, path: &Path, w: &mut Window, c: &mut Context<Self>) {
        let visible = !self.in_settings() && i == self.active;
        let path = crate::platform::normalize_path(path);
        let t = &mut self.tabs[i];
        t.s.path = Some(path.clone());
        t.title = name(&path);
        t.s.lang = text::language(&path).into();
        if !t.supports_split_preview() {
            t.s.view = 0;
            if let Some(svg) = t.svg.as_mut() {
                svg.release(c);
            }
            t.svg = None;
        }
        t.preview_rev = None;
        if let Some(doc) = &mut t.doc {
            let doc = Arc::make_mut(doc);
            doc.path = path;
            doc.automatic = false;
        }
        let lang = t.s.lang.clone();
        t.editor.update(c, |e, c| e.set_highlighter(lang, c));
        if visible {
            Self::set_window_title_for(&t.title, w);
        }
    }

    fn sync_notice(&self) -> String {
        let target = if self.cfg.sync {
            message(&format!(
                "WebDAV 目标为 {} / {}。",
                self.cfg.dav.server, self.cfg.dav.directory
            ))
        } else {
            tr("当前为本机保存。")
        };
        message(&format!(
            "将加入笔记目录 {}。启用 WebDAV 时未排除的笔记会上传。{target}",
            self.store.root().display()
        ))
    }

    fn copy_note(
        &mut self,
        local: bool,
        source: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let t = self.tab();
        ensure!(!t.loading, "请等待文件加载");
        let selected = t.selection(c);
        let whole = selected.is_empty();
        ensure!(!whole || t.big.is_none(), "请先选择需要摘录的日志内容");
        let mut body = if whole { t.text(c) } else { selected };
        ensure!(!body.trim().is_empty(), "请先输入或选中文本");
        if source {
            use gpui_kit::component::input::RopeExt;
            let path = t.path().context("请先保存当前文档")?;
            let ed = t.editor.read(c);
            let row = if whole {
                0
            } else {
                ed.text().offset_to_position(ed.selected_range().start).line
            };
            let line = match &t.big {
                Some(r) => r.page.line_at(row).context("正在索引，请稍后重试")?,
                None => u64::from(row) + 1,
            };
            body = format!("{}:{}\n\n{}", name(path), line, body);
        }
        let store = self.store.clone();
        if local {
            let dir = store.data_dir().join("Clips");
            let ext = if t.s.lang == "markdown" { "md" } else { "txt" };
            let filename = format!(
                "{}-{}.{}",
                chrono::Local::now().format("%Y%m%d-%H%M%S"),
                uuid::Uuid::new_v4().simple(),
                ext
            );
            self.work(
                move || {
                    fs::create_dir_all(&dir)?;
                    let canonical = dunce::canonicalize(&dir)?;
                    let root = if store.root().try_exists()? {
                        dunce::canonicalize(store.root())?
                    } else {
                        store.root().to_owned()
                    };
                    ensure!(
                        canonical == store.data_dir().join("Clips")
                            && !canonical.starts_with(&root)
                            && !root.starts_with(&canonical),
                        "本机摘录目录不能与同步目录重叠"
                    );
                    store.save_as(dir.join(filename), &body, Format::default(), false)
                },
                |d, doc, w, c| {
                    if !d.in_settings() {
                        d.open(doc.path, w, c);
                    }
                    d.info("已保存到本机摘录目录，不会同步");
                },
            );
            return Ok(());
        }
        let scope = tr(if whole { "全文" } else { "选区" });
        let ext = if t.s.lang == "markdown" {
            "md".to_owned()
        } else {
            self.cfg.ext.clone()
        };
        let folder = self.cfg.folder.clone();
        let pattern = self.cfg.pattern.clone();
        let prompt = format!(
            "将{scope}复制为新笔记吗？\n{}\n不附带原始绝对路径。\n\n{}",
            self.sync_notice(),
            body.chars().take(420).collect::<String>()
        );
        self.ask(prompt, w, c, move |d, _, _| {
            d.work(
                move || store.create_named(&body, &ext, &folder, &pattern),
                |d, doc, w, c| {
                    d.network.edited();
                    d.refresh();
                    if !d.in_settings() {
                        d.open(doc.path, w, c);
                    }
                    d.info("已摘录为新笔记");
                },
            );
            Ok(())
        });
        Ok(())
    }
}
impl Desk {
    fn import_dialog(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.network.busy, "请等待 WebDAV 完成当前操作");
        let picker = rfd::AsyncFileDialog::new()
            .set_parent(&*w)
            .set_title(tr("导入文本笔记"));
        self.pick(w, c, picker.pick_files(), |d, files, _, _| {
            d.import_paths(files.into_iter().map(PathBuf::from).collect())
        });
        Ok(())
    }

    fn import_paths(&mut self, paths: Vec<PathBuf>) -> Result<()> {
        ensure!(!self.network.busy, "请等待 WebDAV 完成当前操作");
        let store = self.store.clone();
        let folder = self.cfg.folder.clone();
        let scope = self.sync_notice();
        let root = store.root().to_owned();
        self.work(move||{
            let mut eligible=Vec::new();let mut skipped=Vec::new();
            for path in paths {
                match reader::probe(&path) {
                    Ok(p) if !p.binary&&!p.large=>eligible.push((path,p.len)),
                    Ok(_)=>skipped.push(format!("{}（大文件或二进制）",path.display())),
                    Err(err)=>skipped.push(format!("{}（{err}）",path.display())),
                }
            }
            Ok((eligible,skipped))
        },move|d,(items,mut errors),w,c|{
            if items.is_empty(){d.warn(format!("没有可导入的文本 · {}",errors.join("，")));return;}
            if d.store.root()!=root {d.warn("目录已变化，请重新选择");return;}
            let list=preview_list(items.iter().map(|(path,size)|format!("{} · {size} B",path.display())));
            let prompt=format!("导入 {} 个文件，跳过 {} 个不可用文件？\n已在笔记目录内的文件将直接登记，外部文件只复制正文，保留原文件。\n{scope}\n\n{list}",items.len(),errors.len());
            d.ask(prompt,w,c,move|d,_,_|{
                ensure!(!d.network.busy,"请等待 WebDAV 完成当前操作");
                if d.store.root()!=root {d.warn("目录已变化，请重新选择");return Ok(());}
                d.work(move||{
                    let mut completed=Vec::new();
                    for (path,_) in items {
                        let result=(||->Result<(PathBuf,String)>{
                            if path.starts_with(store.root()){
                                let note=store.import(&path)?;
                                return Ok((note.path,note.id));
                            }
                            let doc=store.load(&path)?;
                            ensure!(!doc.text.contains('\0'),"文件包含二进制内容");
                            let stem=path.file_stem().and_then(|n|n.to_str()).unwrap_or("笔记").replace('%',"%%");
                            let ext=path.extension().and_then(|n|n.to_str()).unwrap_or("txt");
                            let new=store.create_formatted(&doc.text,ext,&folder,&stem,doc.format)?;
                            Ok((new.path,new.id.context("缺少新笔记标识")?))
                        })();
                        match result{Ok(p)=>completed.push(p),Err(e)=>errors.push(format!("{} · {e:#}",path.display()))}
                    }
                    Ok((completed,errors))
                },|d,(completed,errors),w,c|{
                    if !completed.is_empty(){
                        for (path,id) in &completed {
                            for tab in &mut d.tabs {
                                if tab.path().is_some_and(|p|same_path(p,path)) && let Some(doc)=&mut tab.doc {
                                    let doc=Arc::make_mut(doc);
                                    doc.id=Some(id.clone());
                                    doc.automatic=false;
                                }
                            }
                        }
                        d.network.edited();d.refresh();
                        if !d.in_settings() { d.open(completed[0].0.clone(),w,c); }
                    }
                    d.report_files("导入",completed.len(),errors,w,c);
                });
                Ok(())
            });
        });
        Ok(())
    }

    fn rename_file(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let t = self.tab();
        ensure!(
            !self.network.busy && !t.saving && !t.loading,
            "请等待文件操作或同步完成"
        );
        let doc = t.doc.clone().context("请先保存当前文档")?;
        ensure!(!t.s.readonly && !t.readonly_file, "当前文件为只读");
        ensure!(!t.external_change, "原文件已有变化，请先处理冲突");
        let raw = self.field("value", c);
        let value = raw.trim();
        ensure!(!value.is_empty(), "请输入文件名");
        let mut target = PathBuf::from(value);
        if target.extension().is_none()
            && let Some(ext) = doc.path.extension()
        {
            target.set_extension(ext);
        }
        if target.is_relative() {
            target = if target.components().count() == 1 {
                doc.path.with_file_name(target)
            } else {
                self.store.root().join(target)
            };
        }
        ensure!(
            !self
                .tabs
                .iter()
                .any(|other| other.path().is_some_and(|p| same_path(p, &target))),
            "同名文件已打开"
        );
        let old = doc.path.clone();
        let key = t.s.key.clone();
        if target.parent() != old.parent() && t.s.lang == "markdown" {
            self.ask(
                "跨目录移动可能改变相对图片和链接的位置。请确认已检查引用，继续移动吗？",
                w,
                c,
                move |d, w, c| d.finish_rename(key, doc, old, target, w, c),
            );
            return Ok(());
        }
        self.finish_rename(key, doc, old, target, w, c)
    }

    fn rename_note_by_id(
        &mut self,
        id: String,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(!self.network.busy, "请等待文件操作或同步完成");
        let note = self
            .library
            .iter()
            .find(|n| n.id == id)
            .context("未找到笔记")?
            .clone();
        let old = note.path.clone();
        let raw = self.field("value", c);
        let value = raw.trim();
        ensure!(!value.is_empty(), "请输入文件名");
        let mut target = PathBuf::from(value);
        if target.extension().is_none()
            && let Some(ext) = old.extension()
        {
            target.set_extension(ext);
        }
        if target.is_relative() {
            target = if target.components().count() == 1 {
                old.with_file_name(target)
            } else {
                self.store.root().join(target)
            };
        }
        target = crate::platform::normalize_path(&target);
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.path().is_some_and(|p| same_path(p, &old)))
        {
            let t = &self.tabs[i];
            ensure!(!t.saving && !t.loading, "请等待文件操作或同步完成");
            ensure!(!t.s.readonly && !t.readonly_file, "当前文件为只读");
            ensure!(!t.external_change, "原文件已有变化，请先处理冲突");
            let doc = t.doc.clone().context("请先保存当前文档")?;
            let key = t.s.key.clone();
            ensure!(
                !self
                    .tabs
                    .iter()
                    .enumerate()
                    .any(|(j, other)| j != i && other.path().is_some_and(|p| same_path(p, &target))),
                "同名文件已打开"
            );
            if target.parent() != old.parent() && t.s.lang == "markdown" {
                self.ask(
                    "跨目录移动可能改变相对图片和链接的位置。请确认已检查引用，继续移动吗？",
                    w,
                    c,
                    move |d, w, c| d.finish_rename(key, doc, old, target, w, c),
                );
                return Ok(());
            }
            return self.finish_rename(key, doc, old, target, w, c);
        }
        ensure!(
            !self
                .tabs
                .iter()
                .any(|other| other.path().is_some_and(|p| same_path(p, &target))),
            "同名文件已打开"
        );
        let is_md = text::language(&old) == "markdown";
        if target.parent() != old.parent() && is_md {
            self.ask(
                "跨目录移动可能改变相对图片和链接的位置。请确认已检查引用，继续移动吗？",
                w,
                c,
                move |d, w, c| d.finish_closed_rename(id, old, target, w, c),
            );
            return Ok(());
        }
        self.finish_closed_rename(id, old, target, w, c)
    }

    fn finish_closed_rename(
        &mut self,
        id: String,
        old: PathBuf,
        target: PathBuf,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(!self.network.busy, "请等待文件操作或同步完成");
        ensure!(
            !self
                .tabs
                .iter()
                .any(|other| other.path().is_some_and(|p| same_path(p, &target))),
            "同名文件已打开"
        );
        let store = self.store.clone();
        self.dismiss(w, c);
        self.work(
            move || Ok(store.rename(&id, target).map(|n| n.path)),
            move |d, result, _, c| match result {
                Ok(path) => {
                    let path = crate::platform::normalize_path(&path);
                    for p in &mut d.cfg.recent_files {
                        if same_path(p, &old) {
                            *p = path.clone();
                        }
                    }
                    for pos in &mut d.closed {
                        if pos.path.as_ref().is_some_and(|p| same_path(p, &old)) {
                            pos.path = Some(path.clone());
                        }
                    }
                    d.persist(c);
                    d.refresh();
                    d.network.edited();
                    d.info(format!("已重命名为 {}", name(&path)));
                }
                Err(e) => d.warn(format!("重命名失败 · {e:#}")),
            },
        );
        Ok(())
    }

    fn save_note_as(&mut self, id: String, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let note = self
            .library
            .iter()
            .find(|n| n.id == id)
            .context("未找到笔记")?;
        let src = note.path.clone();
        let suggested = name(&src);
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_parent(&*w)
            .set_title(tr("另存为"))
            .set_file_name(&suggested);
        if let Some(dir) = src.parent() {
            dialog = dialog.set_directory(dir);
        }
        self.pick(w, c, dialog.save_file(), move |d, file, _, c| {
            let dest = crate::platform::normalize_path(&PathBuf::from(file));
            if let Some(i) = d
                .tabs
                .iter()
                .position(|t| t.path().is_some_and(|p| same_path(p, &src)))
                && !d.tabs[i].asleep
            {
                let key = d.tabs[i].s.key.clone();
                let rev = d.tabs[i].revision;
                return d.save_selected(&key, rev, false, dest, c);
            }
            ensure!(!same_path(&src, &dest), "请选择不同的目标文件名");
            let open_paths = d
                .tabs
                .iter()
                .filter_map(|t| {
                    t.doc
                        .as_ref()
                        .map(|doc| doc.path.clone())
                        .or_else(|| t.s.path.clone())
                })
                .collect::<Vec<_>>();
            ensure!(
                !open_paths.iter().any(|p| same_path(p, &dest)),
                "此文件已在标签中打开，请选择不同文件名"
            );
            let store = d.store.clone();
            let src_copy = src.clone();
            d.work(
                move || {
                    let target = store.copy_target(&dest, &open_paths)?;
                    let target = crate::platform::normalize_path(&target);
                    fs::copy(&src_copy, &target)?;
                    Ok(target)
                },
                |d, target, _, _| d.info(format!("已另存为 {}", target.display())),
            );
            Ok(())
        });
        Ok(())
    }

    fn finish_rename(
        &mut self,
        key: String,
        doc: Arc<flash_store::Document>,
        old: PathBuf,
        target: PathBuf,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let Some(i) = self.index(&key) else {
            return Ok(());
        };
        let t = &self.tabs[i];
        ensure!(
            !self.network.busy && !t.saving && !t.loading,
            "请等待文件操作或同步完成"
        );
        ensure!(!t.s.readonly && !t.readonly_file, "当前文件为只读");
        ensure!(!t.external_change, "原文件已有变化，请先处理冲突");
        ensure!(
            !self
                .tabs
                .iter()
                .any(|other| other.path().is_some_and(|p| same_path(p, &target))),
            "同名文件已打开"
        );
        let store = self.store.clone();
        self.tabs[i].saving = true;
        self.dismiss(w, c);
        self.work(
            move || {
                Ok(match &doc.id {
                    Some(id) => store.rename(id, target).map(|n| n.path),
                    None => store.rename_external(&doc, target),
                })
            },
            move |d, result, w, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                d.tabs[i].saving = false;
                match result {
                    Ok(path) => {
                        d.attach_path(i, &path, w, c);
                        for p in &mut d.cfg.recent_files {
                            if same_path(p, &old) {
                                *p = path.clone();
                            }
                        }
                        if d.tabs[i].dirty {
                            d.tabs[i].change();
                            d.flush(i, false, w, c);
                        }
                        d.persist(c);
                        d.refresh();
                        d.network.edited();
                        d.info(format!("已重命名为 {}", name(&path)));
                    }
                    Err(e) => d.warn(format!("重命名失败 · {e:#}")),
                }
                d.resume_tab(i, w, c);
            },
        );
        Ok(())
    }

    fn toggle_star(&mut self, id: String) -> Result<()> {
        let note = self
            .library
            .iter()
            .find(|n| n.id == id)
            .context("未找到笔记")?;
        let pinned = !note.pinned;
        let archived = note.archived;
        let store = self.store.clone();
        self.work(
            move || store.set_flags(&id, pinned, archived),
            |d, _, _, _| d.refresh(),
        );
        Ok(())
    }

    fn trash_note(&mut self, id: String, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.network.busy, "请等待 WebDAV 完成当前操作");
        let item = self
            .library
            .iter()
            .find(|n| n.id == id)
            .context("未找到笔记")?;
        let path = item.path.clone();
        let tab = self
            .tabs
            .iter()
            .find(|t| t.path().is_some_and(|p| same_path(p, &path)));
        if let Some(t) = tab {
            ensure!(!t.s.readonly && !t.readonly_file, "当前文件为只读");
            ensure!(
                !t.dirty && !t.loading && !t.saving && !t.editor.read(c).is_composing(),
                "笔记含未保存修改，请先保存"
            );
        }
        let msg = if self.cfg.sync {
            tr("删除会同步到 WebDAV。")
        } else {
            String::new()
        };
        let prompt = format!(
            "将“{}”移入回收站？{msg}\n可在 30 天内恢复。\n{}",
            item.title,
            path.display()
        );
        self.ask(prompt, w, c, move |d, _, c| d.finish_trash(id, c));
        Ok(())
    }

    pub(crate) fn finish_trash(&mut self, id: String, c: &App) -> Result<()> {
        ensure!(!self.network.busy, "请等待 WebDAV 完成当前操作");
        let item = self
            .library
            .iter()
            .find(|n| n.id == id)
            .context("未找到笔记")?;
        let path = item.path.clone();
        let tab = self
            .tabs
            .iter()
            .find(|t| t.path().is_some_and(|p| same_path(p, &path)));
        if let Some(t) = tab {
            ensure!(!t.s.readonly && !t.readonly_file, "当前文件为只读");
            ensure!(
                !t.dirty && !t.loading && !t.saving && !t.editor.read(c).is_composing(),
                "笔记含未保存修改，请先保存"
            );
        }
        let store = self.store.clone();
        self.work(
            move || store.delete(&id),
            move |d, _, w, c| {
                d.refresh();
                d.network.edited();
                if let Some(i) = d
                    .tabs
                    .iter()
                    .position(|t| t.path().is_some_and(|p| same_path(p, &path)))
                {
                    let t = &mut d.tabs[i];
                    if t.dirty || t.saving || t.editor.read(c).is_composing() {
                        t.external_change = true;
                        t.error = Some("原文件已移入回收站，请另存新修改".into());
                        d.warn("笔记已移入回收站，保留当前修改");
                        return;
                    }
                    d.remove(i, w, c);
                    d.closed
                        .retain(|entry| entry.path.as_ref().is_none_or(|p| !same_path(p, &path)));
                }
                d.info("已移入回收站，30 天内可恢复");
            },
        );
        Ok(())
    }

    fn reopen_file(
        &mut self,
        enc: Option<Encoding>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let t = self.tab();
        ensure!(t.path().is_some(), "请先打开或保存文件");
        ensure!(enc.is_none() || t.viewer.is_none(), "当前文件为只读");
        ensure!(
            !t.saving && !t.loading && !t.editor.read(c).is_composing(),
            "请等待文件操作或组词完成"
        );
        if t.dirty {
            ensure!(t.doc.is_some(), "原文件不可用，请先另存当前内容");
            let key = t.s.key.clone();
            self.ask(
                "重新载入会舍弃编辑区的修改。是否保留一份本机快照并重新载入？",
                w,
                c,
                move |d, w, c| {
                    let Some(i) = d.index(&key) else {
                        return Ok(());
                    };
                    let t = &d.tabs[i];
                    ensure!(
                        !t.saving && !t.loading && !t.editor.read(c).is_composing(),
                        "请等待文件操作或组词完成"
                    );
                    ensure!(t.doc.is_some(), "原文件不可用，请先另存当前内容");
                    if t.viewer.is_some() {
                        d.tabs[i].s.document_page = 0;
                    }
                    d.dismiss(w, c);
                    d.reload(i, enc, false, w, c);
                    Ok(())
                },
            );
            return Ok(());
        }
        if t.viewer.is_some() {
            self.tab_mut().s.document_page = 0;
        }
        self.dismiss(w, c);
        self.reload(self.active, enc, false, w, c);
        Ok(())
    }

    fn change_format(&mut self, fmt: Format, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let t = self.tab_mut();
        ensure!(
            t.writable() && !t.editor.read(c).is_composing(),
            "只读或输入法组词中，无法更改格式"
        );
        if t.format != fmt {
            t.format = fmt;
            if t.path().is_some() || t.editor.read(c).text().len() != 0 {
                t.change();
            }
        }
        // Format controls apply independently. Keep the pane open to allow
        // choosing an encoding, its BOM and the line ending in one visit.
        if self.panel != Panel::Format {
            self.dismiss(w, c);
        }
        self.info(format!("{fmt} · 保存时应用"));
        Ok(())
    }

    fn review_version(
        &mut self,
        id: i64,
        apply: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.history.iter().any(|version| version.id == id),
            "请选择当前文档的历史版本"
        );
        let t = self.tab();
        ensure!(t.big.is_none() && !t.loading, "请在普通文档中查看版本");
        let doc = t.doc.clone().context("缺少原文件")?;
        let store = self.store.clone();
        let key = t.s.key.clone();
        let rev = t.revision;
        let current = t.editor.read(c).text().clone();
        if apply {
            ensure!(t.writable() && !t.saving, "请等待保存完成或解除只读");
            self.ask(
                "将此历史版本应用到当前文档？应用前会创建快照，可撤销。",
                w,
                c,
                move |d, _, _| {
                    d.work(
                        move || {
                            ensure!(
                                store.history(&doc.path)?.iter().any(|v| v.id == id),
                                "此版本不属于当前文档"
                            );
                            let prior = store.version(id)?;
                            store.snapshot(&doc, &current.to_string(), "还原版本前")?;
                            Ok(prior)
                        },
                        move |d, value, w, c| {
                            if d.in_settings() || d.tab().s.key != key || d.tab().revision != rev {
                                d.warn("文档已变化，请重新选择版本");
                                return;
                            }
                            let len = d.tab().editor.read(c).text().len();
                            match d.commit(0..len, value, w, c) {
                                Ok(_) => {
                                    d.dismiss(w, c);
                                    d.info("已应用历史版本，可撤销");
                                }
                                Err(e) => d.warn(e),
                            }
                        },
                    );
                    Ok(())
                },
            );
            return Ok(());
        }
        self.work(
            move || {
                ensure!(
                    store.history(&doc.path)?.iter().any(|v| v.id == id),
                    "此版本不属于当前文档"
                );
                let prior = store.version(id)?;
                Ok(diff(&current.to_string(), &prior, "当前编辑", "历史版本"))
            },
            move |d, value, w, c| {
                if d.in_settings() || d.tab().s.key != key || d.tab().revision != rev {
                    d.warn("文档已变化，请重新选择版本");
                    return;
                }
                d.compared = None;
                d.show_text(value, w, c);
                d.panel = Panel::Compare;
            },
        );
        Ok(())
    }

    pub fn keep_mine(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let t = self.tab();
        ensure!(
            t.writable() && !t.saving && !t.editor.read(c).is_composing(),
            "请等待保存结束或解除只读"
        );
        let path = t.path().context("缺少原件路径")?;
        let Some((key, rev, origin, expected)) =
            self.compared.clone().filter(|(key, rev, origin, _)| {
                key == &t.s.key && *rev == t.revision && same_path(origin, path)
            })
        else {
            self.compare_disk(w, c);
            self.info("请先检查当前差异，再选择保留编辑区内容");
            return Ok(());
        };
        let prompt = format!(
            "将当前编辑内容写入 {}？覆盖前会保留一份原件快照。",
            origin.display()
        );
        self.ask(prompt, w, c, move |d, _, c| {
            let Some(i) = d.index(&key) else {
                return Ok(());
            };
            let t = &d.tabs[i];
            ensure!(
                t.writable() && !t.saving && !t.editor.read(c).is_composing(),
                "请等待保存结束或解除只读"
            );
            ensure!(
                t.revision == rev && t.path().is_some_and(|p| same_path(p, &origin)),
                "文档已变化，请重新比较"
            );
            let store = d.store.clone();
            d.compared = None;
            d.tabs[i].saving = true;
            d.work(
                move || {
                    Ok((|| -> Result<_> {
                        let mut fresh = store.load(&origin)?;
                        ensure!(!fresh.read_only, "原件为只读，请另存副本");
                        ensure!(
                            fresh.stamp == expected,
                            "比较后磁盘文件再次变化，请重新比较"
                        );
                        store.snapshot(&fresh, &fresh.text, "覆盖外部修改前")?;
                        fresh.text = String::new();
                        Ok(fresh)
                    })())
                },
                move |d, result, w, c| {
                    let Some(i) = d.index(&key) else {
                        return;
                    };
                    let t = &mut d.tabs[i];
                    t.saving = false;
                    match result {
                        Ok(doc)
                            if t.revision == rev
                                && t.writable()
                                && !t.editor.read(c).is_composing()
                                && t.path().is_some_and(|p| same_path(p, &doc.path)) =>
                        {
                            t.doc = Some(Arc::new(doc));
                            t.external_change = false;
                            t.error = None;
                            t.change();
                            if i == d.active && !d.in_settings() {
                                d.dismiss(w, c);
                            }
                            d.flush(i, true, w, c);
                        }
                        other => {
                            t.external_change = true;
                            t.error = Some("原件或编辑区已变化，写回已暂停".into());
                            d.closing.remove(&key);
                            d.force.remove(&key);
                            d.quitting = false;
                            if let Err(e) = other {
                                d.warn(format!("保留编辑稿，未覆盖原件 · {e:#}"));
                            } else {
                                d.warn("编辑区已变化，未覆盖原件，请重新比较");
                            }
                        }
                    }
                },
            );
            Ok(())
        });
        Ok(())
    }

    pub fn compare_disk(&mut self, _w: &mut Window, c: &mut Context<Self>) {
        self.compared = None;
        let tab = self.tab();
        let Some(path) = tab.s.path.clone() else {
            self.warn("此文档尚未保存到磁盘");
            return;
        };
        if tab.big.is_some() {
            self.warn("大文件阅读模式请重新载入");
            return;
        }
        let key = tab.s.key.clone();
        let rev = tab.revision;
        let text = tab.editor.read(c).text().clone();
        let store = self.store.clone();
        self.work(
            move || {
                let disk = store
                    .load(&path)
                    .context("无法读取当前磁盘版本，请另存为副本")?;
                Ok((
                    diff(&disk.text, &text.to_string(), "磁盘原件", "编辑区"),
                    disk.path,
                    disk.stamp,
                ))
            },
            move |d, (message, path, stamp), w, c| {
                if !d.in_settings()
                    && d.tab().s.key == key
                    && d.tab().revision == rev
                    && d.tab().path().is_some_and(|p| same_path(p, &path))
                {
                    d.compared = Some((key, rev, path, stamp));
                    d.show_text(message, w, c);
                    d.panel = Panel::Compare;
                }
            },
        );
    }
}
impl Desk {
    fn move_library(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.network.busy, "同步中，请等待完成");
        let input = PathBuf::from(self.field("root", c).trim());
        if input.is_absolute() && !same_path(self.store.root(), &input) {
            return self.move_library_to(input);
        }
        let picker = rfd::AsyncFileDialog::new()
            .set_parent(w)
            .set_title(tr("选择迁移目标文件夹"));
        self.pick(w, c, picker.pick_folder(), |d, dir, _, _| {
            d.move_library_to(dir.into())
        });
        Ok(())
    }

    fn move_library_to(&mut self, dest: PathBuf) -> Result<()> {
        ensure!(!self.network.busy, "同步中，请等待完成");
        let store = self.store.clone();
        let source = store.root().to_owned();
        self.info("正在检查迁移目标、同名文件和图片链接…");
        self.work(move||store.plan_migration(dest),move|d,plan,w,c|{
            if d.network.busy||d.store.root()!=source {d.warn("同步或目录有变化，请重新预览");return;}
            if plan.iter().any(|item|item.issue.is_some()) {
                let conflicts=plan.iter().filter_map(|item|item.issue.as_ref().map(|s|format!("{} · {s}",item.from.display()))).collect::<Vec<_>>();
                d.report_files("迁移预检",0,conflicts,w,c);
                return;
            }
            if d.tabs.iter().any(|t|t.dirty||t.loading||t.saving||t.editor.read(c).is_composing()){
                d.warn("请先保存所有修改并等待加载结束，再执行迁移");return;
            }
            let assets=plan.iter().filter(|e|e.is_attachment).count();
            let amount=plan.len()-assets;
            let details=preview_list(plan.iter().map(|v|format!("{} → {}",v.from.display(),v.to.display())));
            let prompt=format!("将 {amount} 份笔记移动至 {}，同时复制 {assets} 张引用图片？其余文件不变。WebDAV 会停用，重新预览确认后才继续。\n\n{details}",plan.target().display());
            d.ask(prompt,w,c,move|d,_,c|{
                ensure!(!d.network.busy&&d.store.root()==source,"同步或目录有变化，请重新预览");
                ensure!(!d.tabs.iter().any(|t|t.dirty||t.loading||t.saving||t.editor.read(c).is_composing()),"请先保存所有修改并等待加载结束，再执行迁移");
                let mut locked=Vec::new();
                for t in &mut d.tabs {
                    if t.path().is_some_and(|p|plan.iter().any(|m|same_path(&m.from,p)&&!m.is_attachment)){
                        t.saving=true;
                        locked.push(t.s.key.clone());
                    }
                }
                d.network.busy=true;
                d.info("正在迁移笔记和本地图片…");
                let store=d.store.clone();
                d.work(move||Ok((store.migrate(&plan),plan)),move|d,(res,plan),w,c|{
                    d.network.busy=false;
                    match res{
                        Ok(updated)=>{
                            d.store=updated;
                            d.cfg.root=d.store.root().to_owned();
                            d.cfg.sync=false;d.cfg.paused=false;d.network=Network::default();
                            d.put("root",d.cfg.root.display().to_string(),w,c);
                            for item in plan.iter().filter(|item|!item.is_attachment) {
                                for p in &mut d.cfg.recent_files {if same_path(p,&item.from){*p=item.to.clone();}}
                                for position in &mut d.closed {if position.path.as_ref().is_some_and(|p|same_path(p,&item.from)){position.path=Some(item.to.clone());}}
                                if let Some(i)=d.tabs.iter().position(|t|t.path().is_some_and(|p|same_path(p,&item.from))) {
                                    let title=d.tabs[i].title.clone();
                                    let automatic=d.tabs[i].doc.as_ref().is_some_and(|doc|doc.automatic);
                                    d.attach_path(i,&item.to,w,c);
                                    d.tabs[i].title=title;
                                    if let Some(doc)=&mut d.tabs[i].doc {
                                        Arc::make_mut(doc).automatic=automatic;
                                    }
                                }
                            }
                            d.save_cfg();d.persist(c);
                            d.announce(format!("已迁移 {amount} 份笔记，WebDAV 已暂停，请重新预览并启用"));
                        }
                        Err(e)=>d.warn(format!("迁移未完成 · {e:#}"))
                    }
                    d.refresh();
                    for key in &locked {
                        if let Some(i)=d.index(key){d.tabs[i].saving=false;}
                    }
                    for key in &locked{
                        if let Some(i)=d.index(key){d.resume_tab(i,w,c);}
                    }
                });
                Ok(())
            });
        });
        Ok(())
    }

    fn report_files(
        &mut self,
        action: &str,
        done: usize,
        errors: Vec<String>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let action = tr(action);
        let msg = message(&format!("{action}完成 {done} 项"));
        if errors.is_empty() {
            self.info(msg);
        } else {
            let status = message(&format!("{msg}，另有 {} 项未完成", errors.len()));
            self.warn(&status);
            self.compared = None;
            let errors = errors.iter().map(|item| message(item)).collect::<Vec<_>>();
            self.show_text(format!("{status}\n\n{}", errors.join("\n")), w, c);
            self.panel = Panel::Compare;
        }
    }

    fn open_changes(&self, c: &App) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .filter(|t| {
                t.dirty || t.saving || t.loading || t.s.readonly || t.editor.read(c).is_composing()
            })
            .filter_map(|t| t.s.path.clone())
            .collect()
    }

    fn finish_bulk(
        &mut self,
        label: &str,
        paths: Vec<PathBuf>,
        errors: Vec<String>,
        enc: Option<Encoding>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.network.busy = false;
        if !paths.is_empty() {
            self.network.edited();
            self.refresh();
        }
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if t.asleep
                || !t
                    .path()
                    .is_some_and(|file| paths.iter().any(|p| same_path(p, file)))
            {
                continue;
            }
            if t.dirty || t.saving || t.loading || t.editor.read(c).is_composing() {
                t.external_change = true;
                t.error = Some("磁盘已批量修改，请比较差异或另存".into());
            } else {
                self.reload(i, enc, false, w, c);
            }
        }
        self.report_files(label, paths.len(), errors, w, c);
    }

    fn convert_files(&mut self, enc: Encoding, files: Vec<rfd::FileHandle>) {
        let store = self.store.clone();
        let bom = matches!(enc, Encoding::Utf16Le | Encoding::Utf16Be);
        self.info("正在检查编码与目标字符集…");
        self.work(
            move || {
                let mut plans = Vec::new();
                let mut errors = Vec::new();
                for file in files {
                    let path = PathBuf::from(file);
                    match store.preview_conversion(&path, enc, bom) {
                        Ok(p) => plans.push(p),
                        Err(e) => errors.push(format!("{} · {e:#}", path.display())),
                    }
                }
                Ok((plans, errors))
            },
            |d, (plans, mut errors), w, c| {
                if plans.is_empty() {
                    d.report_files("转码预检", 0, errors, w, c);
                    return;
                }
                if d.network.busy {
                    d.warn("同步中，请等待完成");
                    return;
                }
                let details = preview_list(plans.iter().map(|p| {
                    format!(
                        "{}\n  {} → {}，{} → {} B",
                        p.path.display(),
                        p.original,
                        p.target,
                        p.bytes_before,
                        p.bytes_after
                    )
                }));
                let prompt = format!(
                    "转码以下 {} 个文件？不支持的 {} 项将跳过。写入前将保留原件快照。\n\n{details}",
                    plans.len(),
                    errors.len()
                );
                d.ask(prompt, w, c, move |d, _, c| {
                    ensure!(!d.network.busy, "同步中，请等待完成");
                    let enc = plans[0].target.encoding;
                    let store = d.store.clone();
                    let busy = d.open_changes(c);
                    d.network.busy = true;
                    d.work(
                        move || {
                            let mut done = Vec::new();
                            for plan in plans {
                                if busy.iter().any(|p| same_path(p, &plan.path)) {
                                    errors.push(format!(
                                        "{} · 有未保存修改、正在使用或只读",
                                        plan.path.display()
                                    ));
                                    continue;
                                }
                                match store.apply_conversion(&plan) {
                                    Ok(saved) => done.push(saved.path),
                                    Err(e) => {
                                        errors.push(format!("{} · {e:#}", plan.path.display()))
                                    }
                                }
                            }
                            Ok((done, errors))
                        },
                        move |d, (paths, errors), w, c| {
                            d.finish_bulk("转码", paths, errors, Some(enc), w, c)
                        },
                    );
                    Ok(())
                });
            },
        );
    }

    fn folder_search(&mut self, apply: bool, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let store = self.store.clone();
        if apply {
            ensure!(!self.network.busy, "同步中，请等待完成");
            let (find, opts, repl) = self.batch_pattern.clone().context("请先预览替换结果")?;
            let pattern = Pattern::new(&find, opts)?;
            let count = self.batch.iter().filter(|r| r.changed).count();
            ensure!(count > 0, "本次查找不会改变文件");
            let prompt = format!(
                "将按预览修改 {count} 个文件？\n查找：{find}\n替换：{repl}\n\n每个文件写入前均保留快照，跳过预览后已变化或正编辑的文件。"
            );
            self.ask(prompt, w, c, move |d, _, c| {
                ensure!(!d.network.busy, "同步中，请等待完成");
                let busy = d.open_changes(c);
                let items = std::mem::take(&mut d.batch);
                d.batch_pattern = None;
                d.network.busy = true;
                d.info("正在执行已确认的跨文件替换…");
                d.search_stop = Arc::default();
                let stop = d.search_stop.clone();
                d.work(
                    move || {
                        let mut done = Vec::new();
                        let mut errors = Vec::new();
                        for item in items.into_iter().filter(|r| r.changed) {
                            if stop.load(Ordering::Acquire) {
                                errors.push("已取消，其余文件未改动。".into());
                                break;
                            }
                            if busy.iter().any(|p| same_path(p, &item.path)) {
                                errors.push(format!(
                                    "{} · 有未保存修改、正在使用或只读",
                                    item.path.display()
                                ));
                                continue;
                            }
                            match store.apply_replacement(&item, |s| pattern.replace(s, &repl, 0)) {
                                Ok(()) => done.push(item.path),
                                Err(e) => errors.push(format!("{} · {e:#}", item.path.display())),
                            }
                        }
                        Ok((done, errors))
                    },
                    |d, (paths, errors), w, c| {
                        if d.panel == Panel::Batch {
                            d.dismiss(w, c);
                        }
                        d.finish_bulk("替换", paths, errors, None, w, c);
                    },
                );
                Ok(())
            });
        } else {
            let find = self.field("find", c);
            if find.is_empty() {
                self.panel = Panel::Find;
                self.focus_field("find", w, c);
                self.info("填写查找与替换内容后，再选择跨文件查找");
                return Ok(());
            }
            let replace = self.field("replace", c);
            let mut opts = self.search;
            opts.selection = false;
            let pattern = Pattern::new(&find, opts)?;
            let picker = rfd::AsyncFileDialog::new()
                .set_parent(&*w)
                .set_title(tr("查找与替换 · 选择文件夹"));
            self.pick(w, c, picker.pick_folder(), move |d, folder, w, c| {
                let folder = PathBuf::from(folder);
                d.search_stop.store(true, Ordering::Release);
                d.search_stop = Arc::new(AtomicBool::new(false));
                let stop = d.search_stop.clone();
                let worker_stop = stop.clone();
                d.batch.clear();
                d.batch_pattern = None;
                d.panel = Panel::Batch;
                d.tool_focus.focus(w, c);
                d.info(format!("正在搜索 {}…", folder.display()));
                d.work(
                    move || {
                        let hits = store.find_files(&folder, &worker_stop, |s| {
                            if pattern.hits(s, 1)?.is_empty() {
                                return Ok(None);
                            }
                            Ok(Some(pattern.replace(s, &replace, 0)?))
                        })?;
                        Ok((hits, find, replace))
                    },
                    move |d, (hits, find, replace), _, _| {
                        if stop.load(Ordering::Acquire) || !Arc::ptr_eq(&stop, &d.search_stop) {
                            return;
                        }
                        let n = hits.len();
                        d.batch = hits;
                        d.batch_pattern = Some((find, opts, replace));
                        d.panel = Panel::Batch;
                        d.info(format!("命中 {n} 个文件 · 仅预览，尚未写入"));
                    },
                );
                Ok(())
            });
        }
        Ok(())
    }
}
