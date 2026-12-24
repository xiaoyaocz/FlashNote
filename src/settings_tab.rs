//! Settings participates in tab navigation but never in document persistence,
//! file operations, recovery, sync, or the list of recently closed notes.
use crate::{
    app::Desk,
    commands::{Cmd, Panel},
    i18n::tr,
};
use gpui_kit::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Closed,
    Background,
    Active,
}

impl Desk {
    pub fn in_settings(&self) -> bool {
        self.settings_tab == SettingsTab::Active
    }

    pub fn has_settings(&self) -> bool {
        self.settings_tab != SettingsTab::Closed
    }

    pub fn matches_settings(&self, c: &App) -> bool {
        if !self.has_settings() {
            return false;
        }
        // A tab search may still contain the title from the previous UI language.
        let query = self.field("tabs", c).to_lowercase();
        ["设置", "設定", "settings"]
            .iter()
            .any(|title| title.contains(&query))
    }

    pub fn settings_title(&self, w: &mut Window) {
        Self::set_window_title_for(&tr("设置"), w);
    }

    pub fn show_settings(&mut self, page: u8, w: &mut Window, c: &mut Context<Self>) {
        if !self.in_settings() {
            if self.tab().editor.read(c).is_composing() {
                self.warn("请先完成输入法组词");
                return;
            }
            self.flush(self.active, false, w, c);
            self.tab_mut().release_media(c);
        }
        self.cancel_shortcut_capture(w, c);
        self.zen = false;
        if self.quick {
            self.quick = false;
            w.resize(size(px(1110.), px(738.)));
        }
        self.ensure_settings_fields(w, c);
        if self.system_fonts.is_empty() {
            let dwrite = w.text_system().all_font_names();
            self.work(
                move || Ok(crate::platform::merge_system_fonts(dwrite)),
                |d, fonts, _, c| {
                    d.system_fonts = std::sync::Arc::new(fonts);
                    c.notify();
                },
            );
        }
        self.settings_tab = SettingsTab::Active;
        self.setting_page = page;
        self.dismiss(w, c);
        self.settings_title(w);
        self.tab_scroll.scroll_to_item(self.tabs.len());
        if page == 2 && self.using_piccc() {
            self.piccc_refresh(false);
        }
        if page == 3 {
            self.refresh_integration();
        }
        if page == 7 {
            self.refresh_startup();
        }
    }

    pub fn leave_settings(&mut self) {
        if self.in_settings() {
            if self.shortcut_capture.take().is_some() && (self.cfg.hot || self.cfg.show_hot) {
                self.set_hotkey();
            }
            self.settings_tab = SettingsTab::Background;
            self.combo_box = None;
        }
    }

    pub fn close_settings(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.cancel_shortcut_capture(w, c);
        let was_active = self.in_settings();
        self.settings_tab = SettingsTab::Closed;
        if was_active {
            self.dismiss(w, c);
            self.focus(self.active, w, c);
        }
    }

    // Apply custom bindings first. Native text boxes retain their own
    // selection, clipboard and undo actions, independent of the last note.
    pub fn settings_key(&self, cmd: Cmd) -> Option<Cmd> {
        match cmd {
            Cmd::Close(_) => Some(Cmd::CloseSettings),
            Cmd::Save if matches!(self.setting_page, 0 | 5 | 6) => Some(Cmd::Apply),
            Cmd::New
            | Cmd::Open
            | Cmd::Reopen
            | Cmd::NextTab(_)
            | Cmd::ShowSettings
            | Cmd::Settings(_)
            | Cmd::Exit
            | Cmd::Dismiss
            | Cmd::QuickFind
            | Cmd::Sidebar
            | Cmd::Panel(Panel::Tabs) => Some(cmd),
            _ => None,
        }
    }
}
