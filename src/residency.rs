//! The editor, store, single-instance listener and timers stay alive together.
//! A hidden editor must always have a working way back to the foreground.
use crate::{
    app::Desk,
    commands::Cmd,
    tray::{self, Action, Tray},
};
use gpui_kit::*;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Resident {
    task: Option<Tray>,
    generation: u64,
    starting: bool,
    pending_hide: bool,
    pub hidden: bool,
    pub ever_shown: bool,
    silent_tray_only: bool,
}

impl Desk {
    #[cfg(test)]
    #[allow(dead_code)]
    pub fn init_tray(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.init_tray_for_launch(false, w, c);
    }

    pub fn init_tray_for_launch(&mut self, silent: bool, w: &mut Window, c: &mut Context<Self>) {
        if silent {
            self.resident.hidden = true;
            self.resident.ever_shown = false;
            self.resident.silent_tray_only = !self.cfg.tray;
        } else {
            self.resident.ever_shown = true;
            self.resident.silent_tray_only = false;
            if !self.cfg.tray {
                return;
            }
        }
        // Explorer can take up to two seconds to acknowledge the icon. Keep
        // the first frame and keyboard input independent of that handshake.
        let (tx, rx) = async_channel::unbounded();
        let tip = self.active_show_hotkey().to_owned();
        let ready = c
            .background_executor()
            .spawn(async move { Tray::start(tx, tip) });
        self.await_tray(ready, rx, w, c);
    }

    pub(crate) fn await_tray(
        &mut self,
        ready: Task<anyhow::Result<Tray>>,
        rx: async_channel::Receiver<Action>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.resident.starting = true;
        c.spawn_in(w, async move |this, cx| {
            let result = ready.await;
            let _ = this.update_in(cx, |d, w, c| d.tray_ready(result, rx, w, c));
        })
        .detach();
    }

    fn tray_ready(
        &mut self,
        result: anyhow::Result<Tray>,
        rx: async_channel::Receiver<Action>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        // The user can disable residency while Explorer is still responding.
        if !std::mem::take(&mut self.resident.starting) || self.quitting {
            return;
        }
        let hide = std::mem::take(&mut self.resident.pending_hide);
        match result {
            Ok(icon) => {
                self.install_tray(icon, rx, w, c);
                if hide {
                    self.hide_to_tray(w, c);
                }
            }
            Err(e) => {
                let was_hidden = self.resident.hidden;
                self.resident.silent_tray_only = false;
                if self.cfg.tray {
                    self.cfg.tray = false;
                }
                if was_hidden {
                    self.bring_back(w, c);
                }
                self.warn(format!(
                    "{} · {e:#}",
                    crate::i18n::tr("托盘不可用，关闭窗口将退出程序")
                ));
            }
        }
        c.notify();
    }

    fn install_tray(
        &mut self,
        icon: Tray,
        rx: async_channel::Receiver<Action>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.resident.generation += 1;
        let generation = self.resident.generation;
        self.resident.task = Some(icon);
        c.spawn_in(w, async move |this, cx| {
            while let Ok(action) = rx.recv().await {
                if this
                    .update_in(cx, |d, w, c| {
                        if d.resident.generation == generation && d.resident.task.is_some() {
                            d.tray_action(action, w, c);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    pub fn toggle_tray(&mut self, w: &mut Window, c: &mut Context<Self>) -> anyhow::Result<()> {
        self.resident.silent_tray_only = false;
        if self.resident.starting || self.resident.task.is_some() {
            if self.resident.hidden {
                self.bring_back(w, c);
            }
            self.resident.task = None;
            self.resident.starting = false;
            self.resident.pending_hide = false;
            self.cfg.tray = false;
            self.announce("已关闭托盘常驻");
        } else {
            let (tx, rx) = async_channel::unbounded();
            let tip = self.active_show_hotkey().to_owned();
            self.install_tray(Tray::start(tx, tip)?, rx, w, c);
            self.cfg.tray = true;
            self.announce("关闭窗口后将在托盘运行。可从托盘菜单退出。");
        }
        Ok(())
    }
    pub fn active_show_hotkey(&self) -> &str {
        if self.cfg.show_hot {
            self.cfg.show_hotkey.trim()
        } else {
            ""
        }
    }
    pub fn refresh_tray(&self) {
        if let Some(icon) = &self.resident.task {
            icon.refresh(self.active_show_hotkey());
        }
    }
    pub fn toggle_from_hotkey(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let hidden_or_inactive = self.resident.hidden || !w.is_visible() || !w.is_window_active();
        if hidden_or_inactive {
            self.bring_back(w, c);
            if self.quick {
                self.quick = false;
                w.resize(size(px(1110.), px(738.)));
            }
            return;
        }
        if !self.hide_to_tray(w, c) {
            w.minimize_window();
        }
    }
    pub fn check_tray(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self
            .resident
            .task
            .as_ref()
            .is_some_and(|icon| !icon.is_alive())
        {
            self.tray_action(Action::Unavailable, w, c);
        }
    }
    pub(crate) fn tray_action(&mut self, action: Action, w: &mut Window, c: &mut Context<Self>) {
        if action == Action::Unavailable {
            if self.resident.hidden {
                self.bring_back(w, c);
            }
            self.resident.task = None;
            self.cfg.tray = false;
            self.warn("托盘不可用，关闭窗口将退出程序");
            c.notify();
            return;
        }
        if self.quitting {
            return;
        }
        self.bring_back(w, c);
        if self.quick {
            self.quick = false;
            w.resize(size(px(1110.), px(738.)));
        }
        match action {
            Action::Show => {}
            Action::New | Action::Library | Action::Open => {
                self.zen = false;
                self.dismiss(w, c);
                match action {
                    Action::New => self.run(Cmd::New, w, c),
                    Action::Library => {
                        self.put("library", "", w, c);
                        self.run(Cmd::QuickFind, w, c);
                    }
                    _ => self.run(Cmd::Open, w, c),
                }
            }
            // Always use the normal exit path. Async saves can postpone or
            // veto shutdown, and a prompt must never appear in a hidden owner.
            Action::Quit => self.run(Cmd::Exit, w, c),
            Action::Unavailable => unreachable!(),
        }
        c.notify();
    }
    pub fn bring_back(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.resident.pending_hide = false;
        if !self.resident.hidden && w.is_window_active() && w.is_visible() {
            return;
        }
        if self.resident.hidden {
            if let Some(v) = self.toast.as_mut() {
                v.hovered = false;
                v.expires = Instant::now() + Duration::from_secs(if v.warning { 8 } else { 4 });
            }
            self.resident.hidden = false;
            // On the very first reveal after a --silent cold start, let GPUI's
            // activate_window() run set_window_placement() to paint before showing.
            if self.resident.ever_shown {
                #[cfg(not(test))]
                tray::restore(w);
            } else {
                self.resident.ever_shown = true;
            }
            if std::mem::take(&mut self.resident.silent_tray_only) && !self.cfg.tray {
                self.resident.task = None;
                self.resident.starting = false;
            }
        }
        w.activate_window();
        if !self.in_settings() && !self.tabs.is_empty() {
            self.ensure_document();
            if self.tab().s.lang == "svg"
                && self.tab().s.view != 0
                && !self.tab().loading
                && !self.tab().asleep
            {
                if self.tab().svg.as_ref().is_some_and(|s| s.parsed.is_some()) {
                    self.reraster_svg(c);
                } else {
                    self.ensure_svg(false, c);
                }
            }
        }
        c.notify();
    }
    pub fn hide_to_tray(&mut self, w: &mut Window, c: &mut Context<Self>) -> bool {
        if !self.cfg.tray || self.quitting || self.tabs.iter().any(|t| !t.waiting.is_empty()) {
            return false;
        }
        if self.resident.starting {
            // Delay a very early X click until the icon is usable. A new
            // activation cancels the request. Never hide an orphan window.
            self.resident.pending_hide = true;
            return true;
        }
        if !self.resident.task.as_ref().is_some_and(Tray::is_alive) {
            return false;
        }
        if self.tabs.iter().any(|t| t.editor.read(c).is_composing()) {
            self.warn("请先完成输入法组词");
            c.notify();
            return true;
        }
        self.flush_all(false, w, c);
        if self
            .tabs
            .iter()
            .any(|t| t.dirty && !t.saving && t.saved_draft != t.revision)
        {
            self.warn("内容尚未保存，请先保存或另存副本");
            c.notify();
            return true;
        }
        self.persist(c);
        self.combo_box = None;
        if self.panel.is_menu() {
            self.dismiss(w, c);
        }
        if self.quick {
            self.quick = false;
            w.resize(size(px(1110.), px(738.)));
        }
        self.refresh_tray();
        self.resident.hidden = tray::hide(w);
        if self.resident.hidden {
            self.presentation.links.release_media(c);
            for t in &mut self.tabs {
                t.release_media(c);
            }
        } else {
            self.warn("未能隐藏窗口，请从「更多命令」菜单退出");
        }
        c.notify();
        true
    }
}
