use crate::{
    commands::{Cmd, Panel},
    i18n::{message, tr},
    platform::{self, Hotkey, Incoming},
    reader::{self, Index, Page},
    services::{Assistant, Network},
    text,
};
use anyhow::{Context as _, Result, bail, ensure};
use flash_store::{Document, Encoding, Format, Note, Store, Version};
use gpui_kit::{
    component::input::{EditorState, InputEvent, InputState},
    *,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    #[default]
    Custom,
    Piccc,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PicccSettings {
    pub model: String,
    pub display_name: String,
    pub key_prefix: String,
}

#[derive(Default)]
pub struct PicccState {
    pub signing_in: bool,
    pub user_code: String,
    pub verification_uri: String,
    pub auth_error: String,
    pub cancel: Arc<AtomicBool>,
    pub refreshing: bool,
    pub account: Option<crate::remote::piccc::PicccAccount>,
    pub models: Vec<crate::remote::piccc::PicccModel>,
    pub last_refresh: Option<Instant>,
    pub missing_secret: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub locale: String,
    pub root: PathBuf,
    /// The last location of the portable default. A custom root never
    /// receives this marker, even if its directory is named "Notes".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portable_default: Option<PathBuf>,
    pub ext: String,
    pub folder: String,
    pub pattern: String,
    pub autosave_ms: u64,
    pub recovery: bool,
    pub recent: bool,
    pub wrap: bool,
    pub line_numbers: bool,
    pub large_notice: bool,
    /// Version 0 stored a false default and per-language line-number flags.
    #[serde(default)]
    pub editor_preferences_version: u8,
    pub spaces: bool,
    pub font: String,
    pub code_font: String,
    pub font_size: f32,
    pub indent: usize,
    pub theme: u8,
    pub material: crate::material::Material,
    pub show_hot: bool,
    pub show_hotkey: String,
    pub quick: String,
    pub hot: bool,
    pub tray: bool,
    pub ai: bool,
    pub ai_agent: bool,
    #[serde(default)]
    pub ai_auto_apply: bool,
    #[serde(default)]
    pub ai_library_search: bool,
    pub thinking: crate::remote::agent::Thinking,
    pub endpoint: String,
    pub model: String,
    #[serde(default)]
    pub ai_provider: AiProvider,
    #[serde(default)]
    pub piccc: PicccSettings,
    #[serde(default)]
    pub dismissed_piccc_promo: bool,
    pub dav: flash_sync::Config,
    pub sync: bool,
    pub paused: bool,
    pub recent_files: Vec<PathBuf>,
    pub keys: HashMap<String, String>,
    pub preferences: HashMap<String, (bool, bool)>,
    pub show_sidebar: bool,
    pub display: crate::presentation::Display,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            locale: "zh-CN".into(),
            root: PathBuf::new(),
            portable_default: None,
            ext: "txt".into(),
            folder: "%Y-%m".into(),
            pattern: "%Y%m%d-%H%M%S-{id}".into(),
            autosave_ms: 800,
            recovery: true,
            recent: true,
            wrap: true,
            line_numbers: true,
            large_notice: true,
            editor_preferences_version: 1,
            spaces: false,
            font: "Microsoft YaHei UI".into(),
            code_font: "Cascadia Mono".into(),
            font_size: 16.,
            indent: 4,
            theme: 0,
            material: Default::default(),
            show_hot: true,
            show_hotkey: "Ctrl+Alt+F".into(),
            quick: "Ctrl+Alt+N".into(),
            hot: false,
            tray: true,
            ai: false,
            ai_agent: true,
            ai_auto_apply: false,
            ai_library_search: false,
            thinking: Default::default(),
            endpoint: "http://127.0.0.1:11434/v1".into(),
            model: String::new(),
            ai_provider: AiProvider::Custom,
            piccc: PicccSettings::default(),
            dismissed_piccc_promo: false,
            dav: flash_sync::Config {
                device: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "FlashNote".into()),
                ..Default::default()
            },
            sync: false,
            paused: false,
            recent_files: vec![],
            keys: HashMap::new(),
            preferences: HashMap::new(),
            show_sidebar: false,
            display: Default::default(),
        }
    }
}
impl Settings {
    pub fn wrap_for(&self, lang: &str) -> bool {
        self.preferences
            .get(lang)
            .map_or(self.wrap && matches!(lang, "plain" | "markdown"), |p| p.0)
    }

    // GPUI measures each distinct line with DirectWrite before the first
    // paint. Only limit the default for dense plain-text documents. An
    // explicit language preference always takes precedence.
    fn dense_plain_text(&self, pos: &Position, text: &str) -> bool {
        pos.wrap
            && pos.lang == "plain"
            && !self.preferences.contains_key(&pos.lang)
            && text.len() >= 128 * 1024
            && memchr::memchr_iter(b'\n', text.as_bytes())
                .nth(2047)
                .is_some()
    }

    pub fn set_line_numbers(&mut self, enabled: bool) {
        self.line_numbers = enabled;
        // Keep the tuple readable by older versions without letting its
        // second field override the single global preference on this version.
        for (_, numbers) in self.preferences.values_mut() {
            *numbers = enabled;
        }
    }

    pub(crate) fn portable_folder(data: &Path) -> Option<PathBuf> {
        let dir = data.parent()?;
        (data.file_name()? == "Data"
            && (dir.join("portable.flag").is_file() || dir.join("portable.txt").is_file()))
        // Match the store's path spelling, even on volumes using DOS 8.3 names.
        .then(|| {
            dunce::canonicalize(dir)
                .unwrap_or_else(|_| dir.to_owned())
                .join("Notes")
        })
    }

    fn previous_portable_root(&self, data: &Path) -> Option<&Path> {
        let old = self.portable_default.as_deref()?;
        (Self::portable_folder(data)? == self.root && old != self.root).then_some(old)
    }

    pub fn load(data: &Path, root: PathBuf) -> Result<Self> {
        let path = data.join("settings.json");
        let mut config: Self = if path.exists() {
            serde_json::from_slice(&fs::read(&path)?).context("设置文件格式异常，已保留原文件")?
        } else {
            Self::default()
        };
        if config.editor_preferences_version == 0 {
            config.set_line_numbers(true);
            config.editor_preferences_version = 1;
        }
        crate::shortcuts::migrate_settings_keys(&mut config.keys);
        crate::shortcuts::normalize_global_hotkey_string(&mut config.show_hotkey);
        crate::shortcuts::normalize_global_hotkey_string(&mut config.quick);
        let use_default = config.root.as_os_str().is_empty();
        if use_default {
            config.root = Self::portable_folder(data)
                .filter(|_| data.parent().is_some_and(|dir| dir.join("Notes") == root))
                .unwrap_or(root);
        }
        config.root = crate::platform::normalize_path(&config.root);
        config.portable_default = config
            .portable_default
            .as_deref()
            .map(crate::platform::normalize_path);
        for item in &mut config.recent_files {
            *item = crate::platform::normalize_path(item);
        }
        if !use_default || Self::portable_folder(data).as_deref() != Some(config.root.as_path()) {
            config.portable_default = None;
        }
        if let Some(old) = config.previous_portable_root(data).map(Path::to_owned) {
            ensure!(
                old.is_absolute()
                    && old.file_name().is_some_and(|n| n == "Notes")
                    && !old
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir)),
                "便携笔记库原位置无效，已保留原设置"
            );
            for item in &mut config.recent_files {
                if let Ok(tail) = item.strip_prefix(&old)
                    && tail
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
                {
                    *item = config.root.join(tail);
                }
            }
            // Require a fresh WebDAV comparison before any automatic upload
            // or deletion from a copied directory. Preserve connection details.
            config.sync = false;
            config.paused = false;
        }
        config.font_size = config.font_size.clamp(10., 48.);
        config.autosave_ms = config.autosave_ms.clamp(200, 10000);
        Ok(config)
    }

    pub fn open_store(&self, data: &Path) -> Result<Store> {
        let old = self.previous_portable_root(data);
        let store = Store::open_relocated(data, &self.root, old)?;
        if let Some(old) = old {
            crate::remote::rebase_portable(&store, old, &self.dav)
                .context("无法安全定位便携同步记录，原记录已保留")?;
        }
        if Self::portable_folder(data).as_deref() == Some(self.root.as_path())
            && self.portable_default.as_deref() != Some(self.root.as_path())
        {
            // Record the new root after the transactions succeed, including
            // first launch before a config change or an orderly shutdown.
            self.save_to(data)?;
        }
        Ok(store)
    }

    fn save_to(&self, data: &Path) -> Result<()> {
        let mut saved = self.clone();
        if Self::portable_folder(data).as_deref() == Some(self.root.as_path()) {
            saved.portable_default = Some(self.root.clone());
            saved.root.clear();
        } else {
            saved.portable_default = None;
        }
        platform::write_json(&data.join("settings.json"), &saved)
    }
}

#[cfg(test)]
mod portable_settings_tests {
    use super::{Position, Session, Settings};
    use anyhow::Result;
    use std::fs;

    #[test]
    fn moved_portable_notes_keep_tabs_drafts_and_never_touch_previous_drive() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let old = tmp.path().join("旧盘");
        let new = tmp.path().join("新盘");
        let data = old.join("Data");
        fs::create_dir(&old)?;
        fs::write(old.join("portable.flag"), "")?;
        let previous = dunce::canonicalize(&old)?;
        let mut settings = Settings::load(&data, old.join("Notes"))?;
        let store = settings.open_store(&data)?;
        let doc = store.create_named("原稿", "txt", "", "会议-{id}")?;
        let first = doc.path.clone();
        let external = tmp.path().join("外部.txt");
        settings.recent_files = vec![first.clone(), external.clone()];
        settings.sync = true;
        settings.save_to(&data)?;
        let disk: serde_json::Value =
            serde_json::from_slice(&fs::read(data.join("settings.json"))?)?;
        assert_eq!(disk["root"], "");
        store.save_draft("draft", Some(&first), "未保存", doc.format, 3)?;
        store.save_session(&serde_json::to_string(&Session {
            active: 0,
            tabs: vec![Position {
                key: "draft".into(),
                path: Some(first.clone()),
                ..Default::default()
            }],
        })?)?;
        drop(store);
        fs::rename(&old, &new)?;
        fs::create_dir_all(first.parent().unwrap())?;
        fs::write(&first, "旧盘已重新分配")?;
        let next = dunce::canonicalize(&new)?.join(first.strip_prefix(&previous)?);
        let data = new.join("Data");
        let moved = Settings::load(&data, new.join("Notes"))?;
        assert_eq!(moved.recent_files, [next.clone(), external]);
        assert!(!moved.sync);
        let store = moved.open_store(&data)?;
        assert_eq!(store.root(), dunce::canonicalize(new.join("Notes"))?);
        let draft = store.draft("draft")?.unwrap();
        assert_eq!(draft.text, "未保存");
        assert_eq!(draft.path.as_ref(), Some(&next));
        let session: Session = serde_json::from_str(&store.session()?.unwrap())?;
        assert_eq!(session.tabs[0].path.as_ref(), Some(&next));
        assert_eq!(fs::read_to_string(&first)?, "旧盘已重新分配");
        assert_eq!(fs::read_to_string(&next)?, "原稿");
        assert!(
            Settings::load(&data, new.join("Notes"))?
                .previous_portable_root(&data)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn user_selected_folder_named_notes_stays_absolute() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("portable");
        let data = home.join("Data");
        fs::create_dir_all(&data)?;
        fs::write(home.join("portable.flag"), "")?;
        let external = tmp.path().join("定制目录/Notes");
        let settings = Settings {
            root: external.clone(),
            ..Default::default()
        };
        settings.save_to(&data)?;
        let loaded = Settings::load(&data, home.join("Notes"))?;
        assert_eq!(loaded.root, external);
        assert!(loaded.portable_default.is_none());
        assert!(!external.exists());
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Position {
    #[serde(skip)]
    pub revision: u64,
    pub key: String,
    pub path: Option<PathBuf>,
    pub lang: String,
    pub pin: bool,
    pub view: u8,
    pub selection: Range<usize>,
    pub scroll: f64,
    pub byte: u64,
    /// User explicitly opened a text file in HEX. Auto-detected files are
    /// probed again on restore so a replaced file can become editable.
    pub force_hex: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub document_page: usize,
    pub wrap: bool,
    pub numbers: bool,
    pub bookmarks: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hex_bookmarks: Vec<usize>,
    pub autosave: bool,
    pub readonly: bool,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Session {
    pub tabs: Vec<Position>,
    pub active: usize,
}
impl Session {
    /// Read the tab index only. Documents and draft bodies are still requested
    /// on focus, after any portable-directory recovery has completed.
    pub fn read(store: &Store) -> Result<(Self, HashSet<String>)> {
        let saved = store.session()?;
        let session = saved
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        Ok(restore_session(session, store.checkpoints()?))
    }
}
pub struct Reader {
    pub wrap_hint: Option<Instant>,
    pub allow_edit: bool,
    pub notice: bool,
    pub page: Page,
    pub index: Arc<Index>,
    pub tail: bool,
    pub moving: bool,
}
impl Drop for Reader {
    fn drop(&mut self) {
        self.index.cancel();
    }
}
pub struct Tab {
    pub quick_ai: Option<Box<crate::services::QuickEdit>>,
    pub viewer: Option<Box<crate::preview::Viewer>>,
    pub svg: Option<Box<crate::svg::SvgPreview>>,
    pub csv: crate::csv_view::Csv,
    pub wrapping: bool,
    pub s: Position,
    pub editor: Entity<EditorState>,
    pub doc: Option<Arc<Document>>,
    pub format: Format,
    pub big: Option<Reader>,
    pub revision: u64,
    pub dirty: bool,
    pub saved_draft: u64,
    pub last_edit: Instant,
    pub checkpoint: Instant,
    pub title: String,
    pub preview: SharedString,
    pub preview_rev: Option<u64>,
    pub saving: bool,
    pub loading: bool,
    pub asleep: bool,
    pub error: Option<String>,
    pub external_change: bool,
    pub permission_denied: bool,
    pub elevating: bool,
    pub waiting: Vec<Arc<std::fs::File>>,
    pub readonly_file: bool,
    pub load_id: u64,
    pub print: bool,
}
impl Tab {
    pub fn viewing(&self) -> bool {
        self.viewer.is_some() && !self.s.force_hex
    }
    pub fn supports_split_preview(&self) -> bool {
        matches!(self.s.lang.as_str(), "markdown" | "svg")
    }
    pub fn release_media(&mut self, c: &mut App) {
        if let Some(v) = self.viewer.as_mut() {
            v.release(c);
        }
        if let Some(svg) = self.svg.as_mut() {
            svg.release(c);
        }
    }
    pub fn light(&self, c: &App) -> bool {
        self.big.is_some()
            || self.editor.read(c).text().len() as u64 >= reader::LIGHT_LIMIT
            || self
                .doc
                .as_ref()
                .is_some_and(|d| d.stamp.bytes >= reader::LIGHT_LIMIT)
    }
    pub fn hex(&self) -> bool {
        self.big.as_ref().is_some_and(|r| r.page.hex)
    }
    pub fn writable(&self) -> bool {
        !self.s.readonly
            && !self.readonly_file
            && self.big.is_none()
            && !self.loading
            && !self.asleep
    }
    pub fn external(&self) -> bool {
        self.s.path.is_some() && self.doc.as_ref().is_none_or(|d| d.id.is_none())
    }
    pub fn auto_titled(&self) -> bool {
        self.s.path.is_none() || self.doc.as_ref().is_some_and(|d| d.automatic)
    }
    pub fn autosaves(&self) -> bool {
        !self.external() || self.s.autosave
    }
    pub fn path(&self) -> Option<&Path> {
        self.s.path.as_deref()
    }
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_string()
    }
    pub fn position(&self, cx: &App) -> Position {
        let mut pos = self.s.clone();
        pos.revision = self.revision;
        if !self.asleep && !self.loading {
            let state = self.editor.read(cx);
            pos.selection = state.selected_range();
            pos.scroll = state.scroll_y_f64();
            if let Some(r) = &self.big {
                pos.byte = r.page.start;
            }
        }
        pos
    }
    pub fn change(&mut self) {
        self.dirty = true;
        self.revision += 1;
        self.last_edit = Instant::now();
        if !self.external_change && !self.permission_denied {
            self.error = None;
        }
    }
}

type Event = Box<dyn FnOnce(&mut Desk, &mut Window, &mut Context<Desk>) + Send>;
#[derive(Clone)]
pub struct Sender(async_channel::Sender<Event>);
impl Sender {
    pub fn post(
        &self,
        f: impl FnOnce(&mut Desk, &mut Window, &mut Context<Desk>) + Send + 'static,
    ) {
        let _ = self.0.try_send(Box::new(f));
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiResizeEdge {
    Left,
    Top,
    Bottom,
    TopLeft,
    BottomLeft,
}

#[derive(Clone, Copy, Debug)]
pub struct AiDrag {
    pub edge: AiResizeEdge,
    pub origin: Point<Pixels>,
    pub start_width: f32,
    pub start_top: f32,
    pub start_height: f32,
}

pub struct Desk {
    system_colors: crate::system_color::Watcher,
    pub store: Store,
    pub cfg: Settings,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub closed: Vec<Position>,
    pub sender: Sender,
    pub incoming: async_channel::Sender<Incoming>,
    pub hot: Option<Hotkey>,
    pub shortcut_index: HashMap<crate::shortcuts::Shortcut, &'static str>,
    pub shortcut_capture: Option<crate::shortcuts::ShortcutCapture>,
    pub shortcut_recorder_focus: FocusHandle,
    pub shortcut_filter: crate::shortcuts::ShortcutFilter,
    pub shortcut_key_filter: Option<crate::shortcuts::Shortcut>,
    pub global_hotkey_errors: HashMap<crate::platform::HotkeyKind, String>,
    pub system_fonts: Arc<Vec<crate::platform::SystemFont>>,
    pub resident: crate::residency::Resident,
    pub panel: Panel,
    pub popup_anchor: Point<Pixels>,
    pub popup_cursor: Option<usize>,
    pub menu_branch: Vec<crate::view::MenuBranch>,
    pub action_menu: Option<Box<crate::view::ActionMenu>>,
    pub popup_focus: FocusHandle,
    pub tool_focus: FocusHandle,
    pub dialog_buttons: [FocusHandle; 2],
    pub combo_box: Option<crate::view::ComboBox>,
    pub picking: bool,
    pub pane: Option<Entity<EditorState>>,
    pub fields: HashMap<&'static str, Entity<InputState>>,
    pub message: String,
    pub hint_until: Instant,
    pub toast: Option<Toast>,
    pub sidebar: bool,
    pub category: usize,
    pub library: Vec<Note>,
    pub trash: Vec<Note>,
    pub notes: Vec<Note>,
    pub history: Vec<Version>,
    pub query_revision: u64,
    pub search: text::Options,
    pub results: Vec<reader::Hit>,
    pub search_stop: Arc<AtomicBool>,
    pub scope: Option<Range<usize>>,
    pub network: Network,
    pub assistant: Assistant,
    pub piccc: PicccState,
    pub chats: std::collections::VecDeque<Assistant>,
    pub chat_io: crate::services::ChatQueue,
    pub integration: flash_windows::Status,
    pub startup: Option<flash_windows::StartupState>,
    pub startup_busy: bool,
    pub format_filter: u8,
    pub format_draft: std::collections::BTreeSet<String>,
    pub format_dirty: bool,
    pub format_custom_draft: Vec<String>,
    pub pop: Option<Cmd>,
    pub zen: bool,
    pub topmost: bool,
    pub quick: bool,
    pub setting_page: u8,
    pub settings_tab: crate::settings_tab::SettingsTab,
    pub settings_focus: FocusHandle,
    pub side_width: f32,
    pub drag: bool,
    pub ai_width: f32,
    pub ai_top: Option<f32>,
    pub ai_height: Option<f32>,
    pub ai_drag: Option<AiDrag>,
    pub tab_scroll: ScrollHandle,
    pub last_watch: Instant,
    pub last_session: Instant,
    pub(crate) prune_pending: bool,
    pub watching: bool,
    pub quitting: bool,
    pub preview_busy: bool,
    pub pinned_name: HashSet<PathBuf>,
    pub presentation: crate::presentation::Presentation,
    pub closing: HashSet<String>,
    pub force: HashSet<String>,
    pub batch: Vec<flash_store::Replacement>,
    pub batch_pattern: Option<(String, text::Options, String)>,
    pub(crate) compared: Option<(String, u64, PathBuf, flash_store::Stamp)>,
    pub(crate) pending: HashSet<String>,
    library_seq: u64,
    library_stop: Arc<AtomicBool>,
    session_seq: u64,
    session_guard: Arc<Mutex<u64>>,
    pub last_selection: Option<Range<usize>>,
}
pub struct Toast {
    pub text: String,
    pub warning: bool,
    pub hovered: bool,
    pub expires: Instant,
}
enum Opened {
    Text(Document),
    Large(Page, Encoding, bool, bool),
    Missing,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn clip_selection(value: &str, range: Range<usize>) -> Range<usize> {
    let start = value.floor_char_boundary(range.start.min(value.len()));
    let end = value.ceil_char_boundary(range.end.min(value.len()));
    start..end.max(start)
}

fn generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// A session only carries display state. A newer checkpoint owns the path and
// revision even after a crash between rename and the next session update.
fn restore_session(
    session: Session,
    checkpoints: Vec<flash_store::Checkpoint>,
) -> (Session, HashSet<String>) {
    let mut order = vec![];
    let mut metadata = HashMap::new();
    let mut pending = HashSet::new();
    for item in checkpoints {
        if item.has_text {
            order.push(item.key.clone());
            pending.insert(item.key.clone());
        }
        metadata.insert(item.key.clone(), item);
    }
    let mut ready = Session::default();
    let mut seen = HashSet::new();
    for (i, mut pos) in session.tabs.into_iter().enumerate() {
        if pos.key.is_empty() || !seen.insert(pos.key.clone()) {
            continue;
        }
        if let Some(item) = metadata.remove(&pos.key) {
            pos.revision = item.revision;
            if item.has_text {
                pos.path = item.path;
            }
        }
        if pos.path.is_none() && !pending.contains(&pos.key) {
            continue;
        }
        if i == session.active {
            ready.active = ready.tabs.len();
        }
        ready.tabs.push(pos);
    }
    // Keep orphaned checkpoints discoverable without stealing active focus.
    for key in order {
        if let Some(item) = metadata.remove(&key) {
            let lang = item
                .path
                .as_deref()
                .map(text::language)
                .unwrap_or("plain")
                .to_owned();
            ready.tabs.push(Position {
                key,
                path: item.path,
                lang,
                revision: item.revision,
                wrap: true,
                ..Default::default()
            });
        }
    }
    (ready, pending)
}

// A save already in progress can only clear its own revision.
fn can_commit(revision: u64, saved: u64) -> bool {
    revision == saved
}

impl Desk {
    pub fn tick(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.poll_ai(c);
        self.check_tray(w, c);
        self.expire_notices(Instant::now(), c);
        if self.system_colors.poll() {
            self.theme(w, c);
            c.notify();
        }
        if self.tabs.is_empty() {
            return;
        }
        if let Some(reader) = self.tab_mut().big.as_mut()
            && reader
                .wrap_hint
                .is_some_and(|until| Instant::now() >= until)
        {
            reader.wrap_hint = None;
            c.notify();
        }
        let active = self.tab();
        if !active.loading
            && !active.external_change
            && !self.quitting
            && active
                .big
                .as_ref()
                .is_some_and(|r| !r.moving && r.index.binary.swap(false, Ordering::AcqRel))
        {
            self.clear_find(c);
            self.reload(self.active, None, true, w, c);
            return;
        }
        let due = Duration::from_millis(self.cfg.autosave_ms);
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if t.dirty
                && !t.saving
                && (t.error.is_none()
                    || (t.external_change || t.permission_denied) && t.checkpoint.elapsed() >= due)
                && t.revision != t.saved_draft
                && (t.last_edit.elapsed() >= due
                    || t.checkpoint.elapsed() >= Duration::from_secs(5))
            {
                self.flush(i, false, w, c);
            }
        }
        let t = &self.tabs[self.active];
        if !self.in_settings() && !t.asleep && !t.loading {
            let sel = t.editor.read(c).selected_range();
            if self.last_selection.as_ref() != Some(&sel) {
                self.last_selection = Some(sel);
                c.notify();
            }
            if t.s.view > 0
                && t.s.lang == "markdown"
                && t.preview_rev != Some(t.revision)
                && !self.preview_busy
                && t.last_edit.elapsed() >= Duration::from_millis(240)
            {
                self.preview(false, c);
            } else if t.s.view > 0 && t.s.lang == "svg" {
                let needs_parse = t
                    .svg
                    .as_ref()
                    .is_none_or(|s| s.revision != Some(t.revision));
                let needs_raster = t.svg.as_ref().is_some_and(|s| s.needs_reraster());
                let paused = t.svg.as_ref().is_some_and(|s| s.paused);
                let busy = t.svg.as_ref().is_some_and(|s| s.busy());
                let composing = t.editor.read(c).is_composing();
                if !busy && !composing {
                    if needs_parse && !paused && t.last_edit.elapsed() >= Duration::from_millis(200)
                    {
                        self.ensure_svg(false, c);
                    } else if !needs_parse
                        && needs_raster
                        && t.svg.as_ref().is_some_and(|s| {
                            s.canvas.last_interaction.elapsed() >= Duration::from_millis(120)
                        })
                    {
                        self.reraster_svg(c);
                    }
                }
            }
        }
        // History maintenance scans the same database used for document
        // recovery. Wait for the first quiet interval instead of racing it.
        if self.prune_pending
            && !self.quitting
            && self
                .tabs
                .iter()
                .all(|t| !t.loading && !t.saving && t.last_edit.elapsed() >= Duration::from_secs(1))
        {
            self.prune_pending = false;
            let store = self.store.clone();
            self.work(
                move || store.prune(30, 512 * 1024 * 1024),
                |d, removed, _, _| {
                    if removed > 0 {
                        d.refresh();
                    }
                },
            );
        }
        if self.last_watch.elapsed() > Duration::from_secs(2) && !self.watching {
            self.last_watch = Instant::now();
            self.watch(c);
        }
        self.auto_sync(c);
        self.report_save_all(c);
        if !self.in_settings() {
            self.apply_seek(w, c);
            self.update_presentation(c);
        }
        if self.last_session.elapsed() >= Duration::from_secs(12) {
            self.last_session = Instant::now();
            self.persist(c);
        }
    }
    fn watch(&mut self, c: &mut Context<Self>) {
        let t = self.tab();
        if t.saving || t.loading || t.external_change || t.editor.read(c).is_composing() {
            return;
        }
        let id = t.s.key.clone();
        let rev = t.revision;
        if t.big.is_some() {
            self.watch_large(c);
        } else if let Some(doc) = t.doc.clone() {
            self.watching = true;
            let store = self.store.clone();
            let expected = doc.clone();
            self.work(
                move || {
                    let changed = doc.may_have_changed() && store.changed(&doc).unwrap_or(true);
                    let exists = !changed || doc.path.is_file();
                    Ok((changed, exists))
                },
                move |d, (changed, exists), w, c| {
                    d.watching = false;
                    let Some(i) = d.index(&id) else {
                        return;
                    };
                    let t = &mut d.tabs[i];
                    if !changed
                        || t.revision != rev
                        || t.saving
                        || t.loading
                        || t.editor.read(c).is_composing()
                        || !t
                            .doc
                            .as_ref()
                            .is_some_and(|doc| Arc::ptr_eq(doc, &expected))
                    {
                        return;
                    }
                    if t.dirty || !exists {
                        t.external_change = true;
                        t.error = Some("原文件已变化，写回已暂停".into());
                        d.warn("磁盘内容已变化。请比较差异、另存副本或重新载入");
                    } else {
                        d.reload(i, None, false, w, c);
                    }
                },
            );
        }
    }
    pub fn ensure_svg(&mut self, manual: bool, c: &mut Context<Self>) {
        if self.in_settings() {
            return;
        }
        let i = self.active;
        let t = &self.tabs[i];
        if t.s.lang != "svg" || t.s.view == 0 || t.loading || t.asleep {
            return;
        }
        if t.light(c) {
            return;
        }
        let rev = t.revision;
        let key = t.s.key.clone();
        let text = t.editor.read(c).text().clone();
        if !manual && text.len() > crate::svg::MAX_AUTO_PREVIEW {
            let svg = self.tabs[i].svg.get_or_insert_with(Box::default);
            svg.paused = true;
            svg.revision = Some(rev);
            self.info("SVG 较大，已暂停实时预览。点击刷新以更新");
            c.notify();
            return;
        }
        let svg = self.tabs[i].svg.get_or_insert_with(Box::default);
        if manual {
            svg.paused = false;
            svg.last_manual_rev = Some(rev);
        }
        svg.stop();
        let token = Arc::new(AtomicBool::new(false));
        svg.pending = Some(token.clone());
        let vp = svg.canvas.viewport.get();
        let dpr = svg.canvas.dpr.get().max(1.0);
        let zoom = svg.canvas.zoom;
        let pan = svg.canvas.pan;
        let fit_fn = move |w: f32, h: f32| match zoom {
            crate::image_view::ZoomMode::Fit => {
                if vp.0 <= 32.0 || vp.1 <= 32.0 || w <= 0.0 || h <= 0.0 {
                    1.0
                } else {
                    ((vp.0 - 32.0).max(16.0) / w)
                        .min((vp.1 - 32.0).max(16.0) / h)
                        .min(4.0)
                        .clamp(crate::image_view::MIN_SCALE, crate::image_view::MAX_SCALE)
                }
            }
            crate::image_view::ZoomMode::Manual(s) => {
                s.clamp(crate::image_view::MIN_SCALE, crate::image_view::MAX_SCALE)
            }
        };
        let tx = self.sender.clone();
        crate::preview::schedule(move || {
            if token.load(Ordering::Acquire) {
                return;
            }
            let src = text.to_string();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let parsed = crate::svg::parse(&src)?;
                let scale = fit_fn(parsed.width, parsed.height);
                let raster = crate::svg::rasterize(
                    &parsed.tree,
                    crate::svg::RasterRequest {
                        scale,
                        dpr,
                        viewport: vp,
                        pan,
                    },
                    &token,
                )
                .map_err(|e| crate::svg::SvgError {
                    message: e.to_string(),
                    line: None,
                    col: None,
                })?;
                Ok((parsed, raster))
            }))
            .unwrap_or_else(|_| {
                Err(crate::svg::SvgError {
                    message: "SVG 渲染失败".into(),
                    line: None,
                    col: None,
                })
            });
            if token.load(Ordering::Acquire) {
                return;
            }
            tx.post(move |d, _, c| {
                let Some(i) = d.index(&key) else { return };
                let t = &mut d.tabs[i];
                let Some(svg) = t
                    .svg
                    .as_mut()
                    .filter(|s| s.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &token)))
                else {
                    return;
                };
                svg.pending = None;
                if t.revision != rev || t.s.lang != "svg" || t.s.view == 0 {
                    return;
                }
                svg.revision = Some(rev);
                match result {
                    Ok((parsed, raster)) => {
                        svg.release_texture(c);
                        if let Some(old_parsed) = svg.parsed.replace(parsed) {
                            crate::preview::schedule(move || drop(old_parsed));
                        }
                        svg.raster = Some(raster);
                        svg.error = None;
                    }
                    Err(err) => {
                        // Keep previous valid raster visible to avoid white flashing while editing.
                        svg.error = Some(err);
                    }
                }
                if i == d.active {
                    c.notify();
                }
            });
        });
    }

    pub fn reraster_svg(&mut self, c: &mut Context<Self>) {
        if self.in_settings() {
            return;
        }
        let i = self.active;
        let t = &mut self.tabs[i];
        if t.s.lang != "svg" || t.s.view == 0 || t.loading || t.asleep {
            return;
        }
        let key = t.s.key.clone();
        let Some(svg) = t.svg.as_mut() else { return };
        if svg.busy() {
            return;
        }
        let Some(parsed) = svg.parsed.as_ref() else {
            return;
        };
        let tree = parsed.tree.clone();
        let scale = svg.canvas.effective_scale(parsed.width, parsed.height, 4.0);
        let dpr = svg.canvas.dpr.get().max(1.0);
        let viewport = svg.canvas.viewport.get();
        let pan = svg.canvas.pan;
        let token = Arc::new(AtomicBool::new(false));
        svg.pending = Some(token.clone());
        let tx = self.sender.clone();
        crate::preview::schedule(move || {
            if token.load(Ordering::Acquire) {
                return;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::svg::rasterize(
                    &tree,
                    crate::svg::RasterRequest {
                        scale,
                        dpr,
                        viewport,
                        pan,
                    },
                    &token,
                )
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("SVG 渲染失败")));
            if token.load(Ordering::Acquire) {
                return;
            }
            tx.post(move |d, _, c| {
                let Some(i) = d.index(&key) else { return };
                let Some(svg) = d.tabs[i]
                    .svg
                    .as_mut()
                    .filter(|s| s.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &token)))
                else {
                    return;
                };
                svg.pending = None;
                if let Ok(raster) = result {
                    svg.release_texture(c);
                    svg.raster = Some(raster);
                    if i == d.active {
                        c.notify();
                    }
                }
            });
        });
        let _ = c;
    }

    pub fn preview(&mut self, manual: bool, c: &mut Context<Self>) {
        if self.tab().light(c) {
            return;
        }
        let t = self.tab();
        let text = t.editor.read(c).text().clone();
        let rev = t.revision;
        let key = t.s.key.clone();
        let path = t.s.path.clone();
        let root = self.store.root().to_owned();
        if !manual && text.len() > 2 * 1024 * 1024 {
            self.tab_mut().preview_rev = Some(rev);
            self.info("文档较大，已暂停实时预览。点击刷新以更新");
            c.notify();
            return;
        }
        self.preview_busy = true;
        self.work(
            move || {
                Ok(crate::markup::mapped_preview(
                    &text.to_string(),
                    path.as_deref(),
                    &root,
                ))
            },
            move |d, (md, map), _, cx| {
                d.preview_busy = false;
                if let Some(i) = d.index(&key)
                    && d.tabs[i].revision == rev
                    && d.tabs[i].s.view != 0
                {
                    d.tabs[i].preview = md.into();
                    d.tabs[i].preview_rev = Some(rev);
                    d.attach_preview(i, map, cx);
                }
            },
        );
    }
    fn session(&self, c: &App) -> Session {
        let mut tabs = vec![];
        let mut active = 0;
        for (i, t) in self.tabs.iter().enumerate() {
            let external = t.s.path.as_ref().is_some_and(|p| {
                t.doc.as_ref().map_or_else(
                    || !self.library.iter().any(|n| n.path == *p),
                    |doc| doc.id.is_none(),
                )
            });
            if (t.path().is_some() && (self.cfg.recent || !external))
                || (t.path().is_none() && (t.dirty || self.pending.contains(&t.s.key)))
            {
                if i == self.active {
                    active = tabs.len();
                }
                tabs.push(t.position(c));
            }
        }
        Session { tabs, active }
    }
    pub fn persist(&mut self, c: &App) {
        let session = self.session(c);
        let store = self.store.clone();
        self.session_seq += 1;
        let seq = self.session_seq;
        let guard = self.session_guard.clone();
        self.work(
            move || {
                let json = serde_json::to_string(&session)?;
                let mut last = guard.lock().map_err(|_| anyhow::anyhow!("会话写入异常"))?;
                if *last < seq {
                    store.save_session(&json)?;
                    *last = seq;
                }
                Ok(())
            },
            |_, _, _, _| {},
        );
    }
    fn persist_final(&self, c: &App) -> Result<()> {
        let json = serde_json::to_string(&self.session(c))?;
        let mut last = self
            .session_guard
            .lock()
            .map_err(|_| anyhow::anyhow!("会话写入异常"))?;
        self.store.save_session(&json)?;
        *last = self.session_seq + 1;
        Ok(())
    }
    pub fn flush_all(&mut self, explicit: bool, w: &mut Window, c: &mut Context<Self>) {
        if explicit {
            self.presentation.saving_all = Some(
                self.tabs
                    .iter()
                    .filter(|t| t.dirty)
                    .map(|t| t.s.key.clone())
                    .collect(),
            );
        }
        for i in 0..self.tabs.len() {
            self.flush(i, explicit, w, c);
        }
        self.report_save_all(c);
    }
    fn report_save_all(&mut self, c: &mut Context<Self>) {
        let Some(batch) = &self.presentation.saving_all else {
            return;
        };
        let mut pending = Vec::new();
        for key in batch {
            if let Some(t) = self.tabs.iter().find(|t| &t.s.key == key) {
                if t.saving || self.force.contains(key) {
                    return;
                }
                if t.dirty {
                    pending.push(
                        t.path()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| tr("新建笔记")),
                    );
                }
            }
        }
        let total = batch.len();
        self.presentation.saving_all = None;
        if pending.is_empty() {
            self.info(format!("保存完成 · {total} 个文档"));
        } else {
            self.warn(format!(
                "仍有 {} 个文档未写入磁盘 · {}",
                pending.len(),
                pending.join("、")
            ));
        }
        c.notify();
    }
    pub fn flush(&mut self, i: usize, explicit: bool, w: &mut Window, c: &mut Context<Self>) {
        let t = &mut self.tabs[i];
        if t.saving {
            if explicit {
                self.force.insert(t.s.key.clone());
            }
            return;
        }
        let ed = t.editor.read(c);
        if !t.dirty || t.big.is_some() || ed.is_composing() || t.loading || t.asleep {
            return;
        }
        if explicit && t.writable() && t.external_change && t.path().is_some() {
            self.warn("原文件已变更，请先比较差异或另存副本");
            self.active = i;
            self.compare_disk(w, c);
            return;
        }
        let recovery = !t.external() || self.cfg.recovery;
        let write = t.writable()
            && !t.external_change
            && (explicit || t.autosaves() && !t.permission_denied && t.error.is_none());
        if !write && (t.saved_draft == t.revision || !recovery) {
            return;
        }
        let store = self.store.clone();
        let path = t.s.path.clone();
        let key = t.s.key.clone();
        let text = ed.text().clone();
        let rev = t.revision;
        let format = t.format;
        let ext = match t.s.lang.as_str() {
            "markdown" => "md",
            "svg" => "svg",
            _ => "txt",
        };
        let doc = t.doc.clone();
        let folder = self.cfg.folder.clone();
        let pattern = self.cfg.pattern.clone();
        t.saving = true;
        t.checkpoint = Instant::now();
        self.work(
            move || {
                let text = text.to_string();
                let draft = if recovery {
                    store.checkpoint(&key, path.as_deref(), &text, format, rev)
                } else {
                    Ok(())
                };
                let recovered = recovery && draft.is_ok();
                let mut cleanup = None;
                let result = (|| -> Result<Option<Document>> {
                    if let Err(e) = &draft
                        && e.is::<flash_store::DraftConflict>()
                    {
                        bail!("{e:#}");
                    }
                    if !write {
                        draft.context("无法保存本机草稿")?;
                        return Ok(None);
                    }
                    let mut saved = match doc {
                        None if path.is_none() && text.is_empty() => {
                            store.clear_own_draft(&key, rev, &text)?;
                            return Ok(None);
                        }
                        None if path.is_none() && text.trim().is_empty() => {
                            draft.context("无法保存本机草稿")?;
                            return Ok(None);
                        }
                        Some(doc) => {
                            if format == doc.format {
                                store.save(&doc, &text)?
                            } else {
                                let mut doc = (*doc).clone();
                                doc.format = format;
                                store.save(&doc, &text)?
                            }
                        }
                        None if path.is_none() => {
                            store.create_formatted(&text, ext, &folder, &pattern, format)?
                        }
                        _ => bail!("原件不可访问，请另存为副本"),
                    };
                    saved.text = String::new();
                    cleanup = if recovered {
                        store.clear_draft(&key, rev)
                    } else {
                        store.clear_own_draft(&key, rev, &text)
                    }
                    .err();
                    Ok(Some(saved))
                })();
                Ok((key, result, recovered, text.is_empty(), cleanup))
            },
            move |d, (key, result, recovered, empty, cleanup), w, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let t = &mut d.tabs[i];
                t.saving = false;
                if recovered {
                    t.saved_draft = rev;
                }
                let current = can_commit(t.revision, rev);
                match result {
                    Ok(Some(doc)) => {
                        let managed = doc.id.is_some();
                        let first = t.s.path.is_none();
                        t.s.path = Some(doc.path.clone());
                        t.doc = Some(Arc::new(doc));
                        t.saved_draft = 0;
                        if current {
                            t.dirty = false;
                            t.error = None;
                            t.external_change = false;
                            t.permission_denied = false;
                        }
                        if managed {
                            d.network.edited();
                            d.refresh();
                        }
                        if first {
                            d.bind_chat(i);
                            d.persist(c);
                        }
                        // Managed notes already show their saved state in the status bar.
                        if explicit && current && i == d.active && !managed && !d.tab().s.autosave {
                            d.info("已保存到本机");
                        }
                        if let Some(e) = cleanup {
                            d.warn(format!("文件已保存，但旧草稿未清理 · {e:#}"));
                        }
                    }
                    Ok(None) => {
                        if write && current {
                            if empty {
                                t.dirty = false;
                                t.saved_draft = 0;
                            } else {
                                t.error = Some("空白内容已保留为本机草稿".into());
                                if d.closing.remove(&key) {
                                    d.pending.insert(key.clone());
                                    d.remove(i, w, c);
                                    d.finish_quit(w, c);
                                    return;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let denied = flash_store::is_permission_denied(&e);
                        if denied && !crate::platform::is_elevated() {
                            t.permission_denied = true;
                            let status = if recovered {
                                "无写入权限 · 仅草稿已保存"
                            } else {
                                "无写入权限 · 未保存"
                            };
                            if current {
                                t.error = Some(status.into());
                            }
                            let was_closing = d.closing.remove(&key);
                            let was_quitting = d.quitting;
                            d.force.remove(&key);
                            d.quitting = false;
                            if explicit && d.presentation.saving_all.is_none() {
                                d.prompt_elevated_save(
                                    key,
                                    was_closing,
                                    was_quitting,
                                    recovered,
                                    w,
                                    c,
                                );
                            } else {
                                d.warn(status);
                            }
                            return;
                        }
                        if denied && crate::platform::is_elevated() {
                            t.permission_denied = false;
                            let status = if recovered {
                                "管理员权限仍无法写入 · 仅草稿已保存"
                            } else {
                                "管理员权限仍无法写入 · 未保存"
                            };
                            if current {
                                t.error = Some(status.into());
                            }
                            d.warn("已具备管理员权限但仍被拒绝写入，可能受系统或安全软件保护");
                            if !recovered {
                                d.bring_back(w, c);
                            }
                            d.closing.remove(&key);
                            d.force.remove(&key);
                            d.quitting = false;
                            return;
                        }
                        let message = format!(
                            "{e:#} · {}",
                            if recovered {
                                "仅草稿已保存"
                            } else {
                                "未保存"
                            }
                        );
                        t.external_change |= message.contains("其他程序")
                            || message.contains("已变化")
                            || message.contains("无法读取原文件");
                        if t.external_change {
                            t.permission_denied = false;
                        }
                        if current || t.external_change {
                            t.error = Some(message.clone());
                        }
                        d.warn(message);
                        if !recovered {
                            d.bring_back(w, c);
                        }
                        d.closing.remove(&key);
                        d.force.remove(&key);
                        d.quitting = false;
                        return;
                    }
                }
                d.resume_tab(i, w, c);
            },
        );
    }
    pub(crate) fn finish_quit(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.quitting && !self.tabs.iter().any(|t| t.saving) && self.shutdown(w, c) {
            c.quit();
        }
    }
    pub(crate) fn resume_tab(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) {
        let key = self.tabs[i].s.key.clone();
        if self.tabs[i].saving {
            return;
        }
        let explicit = self.force.remove(&key);
        if self.tabs[i].dirty && explicit {
            self.flush(i, true, w, c);
        }
        if !self.tabs[i].saving && self.closing.remove(&key) {
            self.close(i, w, c);
        }
        self.finish_quit(w, c);
    }
    pub fn close(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) {
        let Some(t) = self.tabs.get(i) else {
            return;
        };
        if t.editor.read(c).is_composing() {
            self.warn("请先完成输入法组词");
            return;
        }
        if t.saving {
            self.closing.insert(t.s.key.clone());
            return;
        }
        if !t.dirty {
            self.remove(i, w, c);
            return;
        }
        if t.loading {
            self.warn("正在载入文件，请稍后关闭");
            return;
        }
        let key = t.s.key.clone();
        let only_copy = t.readonly_file || t.s.readonly;
        let elevate_save =
            !only_copy && t.permission_denied && !crate::platform::is_elevated();
        if t.external() && !t.s.autosave || t.external_change || t.error.is_some() || only_copy {
            let save_label = tr(if only_copy {
                "另存副本"
            } else if elevate_save {
                "以管理员身份保存"
            } else {
                "保存原件"
            });
            let keep_label = tr("保留本机草稿");
            let discard_label = tr("放弃修改…");
            let dialog = rfd::AsyncMessageDialog::new()
                .set_parent(&*w)
                .set_title(tr("FlashNote · 未保存的修改"))
                .set_description(message(&format!(
                    "如何处理“{}”中的修改？\n保留的本机草稿将在下次打开时恢复。",
                    t.title
                )))
                .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                    keep_label.clone(),
                    save_label.clone(),
                    discard_label.clone(),
                ))
                .show();
            self.pick(
                w,
                c,
                async move { Some(dialog.await) },
                move |d, result, w, c| {
                    let Some(i) = d.index(&key) else {
                        return Ok(());
                    };
                    match result {
                        rfd::MessageDialogResult::Yes => d.finish_close(i, false, w, c),
                        rfd::MessageDialogResult::Custom(ref v) if v == &keep_label => {
                            d.finish_close(i, false, w, c);
                        }
                        rfd::MessageDialogResult::No => d.close_and_save(i, only_copy, w, c),
                        rfd::MessageDialogResult::Custom(ref v) if v == &save_label => {
                            d.close_and_save(i, only_copy, w, c);
                        }
                        rfd::MessageDialogResult::Custom(ref v) if v == &discard_label => {
                            let quitting = d.quitting;
                            d.quitting = false;
                            d.ask(
                                "放弃此标签的修改并清除本机草稿？此操作无法撤销。",
                                w,
                                c,
                                move |d, w, c| {
                                    if let Some(i) = d.index(&key) {
                                        d.finish_close(i, true, w, c);
                                    }
                                    Ok(())
                                },
                            );
                            if quitting && d.picking {
                                d.quitting = true;
                            }
                        }
                        _ => d.quitting = false,
                    }
                    Ok(())
                },
            );
            return;
        }
        self.close_and_save(i, only_copy, w, c);
    }
    fn close_and_save(&mut self, i: usize, only_copy: bool, w: &mut Window, c: &mut Context<Self>) {
        let key = self.tabs[i].s.key.clone();
        if only_copy {
            self.focus(i, w, c);
            let quitting = self.quitting;
            self.quitting = false;
            let err = self.save_as_dialog(true, w, c).err();
            if quitting && self.picking {
                self.quitting = true;
            }
            if let Some(e) = err {
                self.warn(e);
            }
            return;
        }
        if self.tabs[i].permission_denied && !crate::platform::is_elevated() {
            self.closing.insert(key.clone());
            if let Err(e) = self.save_elevated(&key, w, c) {
                self.closing.remove(&key);
                self.quitting = false;
                self.warn(e);
            }
            return;
        }
        self.flush(i, true, w, c);
        if self.tabs[i].saving {
            self.closing.insert(key);
        }
    }
    pub(crate) fn prompt_elevated_save(
        &mut self,
        key: String,
        was_closing: bool,
        was_quitting: bool,
        recovered: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let Some(i) = self.index(&key) else {
            return;
        };
        let target = self.tabs[i]
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| self.tabs[i].title.clone());
        let prompt = if recovered {
            message(&format!(
                "没有写入“{target}”的权限。\n当前修改已保留为本机草稿，是否以管理员身份保存？"
            ))
        } else {
            message(&format!(
                "没有写入“{target}”的权限。\n是否以管理员身份保存？"
            ))
        };
        let elevate_label = tr("以管理员身份保存");
        let copy_label = tr("另存为副本…");
        let cancel_label = tr("取消");
        let dialog = rfd::AsyncMessageDialog::new()
            .set_parent(&*w)
            .set_title(tr("FlashNote · 需要管理员权限"))
            .set_description(prompt)
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                elevate_label.clone(),
                copy_label.clone(),
                cancel_label,
            ))
            .show();
        self.pick(
            w,
            c,
            async move { Some(dialog.await) },
            move |d, result, w, c| {
                match result {
                    rfd::MessageDialogResult::Yes => {
                        if was_closing {
                            d.closing.insert(key.clone());
                        }
                        if was_quitting {
                            d.quitting = true;
                        }
                        if let Err(e) = d.save_elevated(&key, w, c) {
                            d.closing.remove(&key);
                            d.quitting = false;
                            return Err(e);
                        }
                    }
                    rfd::MessageDialogResult::Custom(ref v) if v == &elevate_label => {
                        if was_closing {
                            d.closing.insert(key.clone());
                        }
                        if was_quitting {
                            d.quitting = true;
                        }
                        if let Err(e) = d.save_elevated(&key, w, c) {
                            d.closing.remove(&key);
                            d.quitting = false;
                            return Err(e);
                        }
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
                    rfd::MessageDialogResult::Custom(ref v) if v == &copy_label => {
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
    }
    pub(crate) fn save_elevated_active(
        &mut self,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let key = self.tab().s.key.clone();
        self.save_elevated(&key, w, c)
    }
    pub(crate) fn save_elevated(
        &mut self,
        key: &str,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(!platform::is_elevated(), "当前已以管理员身份运行");
        let i = self.index(key).context("目标标签页已关闭")?;
        let t = &self.tabs[i];
        ensure!(
            !t.saving && !t.loading && !t.asleep && !t.editor.read(c).is_composing(),
            "请等待载入、保存或输入法组词结束"
        );
        ensure!(t.writable(), "当前文件为只读");
        ensure!(!t.external_change, "原文件已变更，请先比较差异或另存副本");
        let doc = t.doc.clone().context("请先使用另存为指定文件路径")?;
        let store = self.store.clone();
        let tab_key = t.s.key.clone();
        let path = doc.path.clone();
        let text = t.editor.read(c).text().clone();
        let rev = t.revision;
        let format = t.format;
        let recovery = !t.external() || self.cfg.recovery;
        let hwnd = platform::window_hwnd(w);
        self.tabs[i].saving = true;
        self.tabs[i].elevating = true;
        self.tabs[i].checkpoint = Instant::now();
        let tx = self.sender.clone();
        enum ElevatedSaveOutcome {
            Saved {
                doc: Document,
                cleanup: Option<anyhow::Error>,
            },
            Elevation(crate::elevate::ElevatedError),
            Store(anyhow::Error),
        }
        platform::spawn_elevate(move || {
            let text = text.to_string();
            let draft = if recovery {
                store.checkpoint(&tab_key, Some(&path), &text, format, rev)
            } else {
                Ok(())
            };
            let recovered = recovery && draft.is_ok();
            let outcome = if let Err(e) = &draft
                && e.is::<flash_store::DraftConflict>()
            {
                ElevatedSaveOutcome::Store(anyhow::anyhow!("{e:#}"))
            } else {
                let doc_to_save = if format == doc.format {
                    (*doc).clone()
                } else {
                    let mut next = (*doc).clone();
                    next.format = format;
                    next
                };
                match store.prepare_elevated_save(&doc_to_save, &text) {
                    Ok(flash_store::ElevatedPlan::NoChange(mut saved)) => {
                        saved.text = String::new();
                        let cleanup = if recovered {
                            store.clear_draft(&tab_key, rev)
                        } else {
                            store.clear_own_draft(&tab_key, rev, &text)
                        }
                        .err();
                        ElevatedSaveOutcome::Saved {
                            doc: saved,
                            cleanup,
                        }
                    }
                    Ok(flash_store::ElevatedPlan::Write(prepared)) => {
                        match crate::elevate::write(&prepared.op, &prepared.bytes, hwnd) {
                            Ok(written) => match store.commit_elevated_save(prepared, written) {
                                Ok(mut saved) => {
                                    saved.text = String::new();
                                    let cleanup = if recovered {
                                        store.clear_draft(&tab_key, rev)
                                    } else {
                                        store.clear_own_draft(&tab_key, rev, &text)
                                    }
                                    .err();
                                    ElevatedSaveOutcome::Saved {
                                        doc: saved,
                                        cleanup,
                                    }
                                }
                                Err(e) => ElevatedSaveOutcome::Store(e),
                            },
                            Err(err) => {
                                let _ = store.abort_elevated_save(prepared);
                                ElevatedSaveOutcome::Elevation(err)
                            }
                        }
                    }
                    Err(e) => ElevatedSaveOutcome::Store(e),
                }
            };
            tx.post(move |d, w, c| {
                let Some(i) = d.index(&tab_key) else { return };
                let t = &mut d.tabs[i];
                t.saving = false;
                t.elevating = false;
                if recovered {
                    t.saved_draft = rev;
                }
                let current = can_commit(t.revision, rev);
                match outcome {
                    ElevatedSaveOutcome::Saved { doc, cleanup } => {
                        let managed = doc.id.is_some();
                        t.doc = Some(Arc::new(doc));
                        t.saved_draft = 0;
                        t.permission_denied = false;
                        if current {
                            t.dirty = false;
                            t.error = None;
                            t.external_change = false;
                        }
                        if managed {
                            d.network.edited();
                            d.refresh();
                        }
                        if current && i == d.active {
                            d.info("已通过管理员权限保存");
                        }
                        if let Some(err) = cleanup {
                            d.warn(format!("文件已保存，但旧草稿未清理 · {err:#}"));
                        }
                        d.resume_tab(i, w, c);
                    }
                    ElevatedSaveOutcome::Elevation(err) => {
                        match err {
                            crate::elevate::ElevatedError::Cancelled => {
                                t.permission_denied = true;
                                if current {
                                    t.error = Some(
                                        if recovered {
                                            "已取消管理员授权 · 仅草稿已保存"
                                        } else {
                                            "已取消管理员授权 · 未保存"
                                        }
                                        .into(),
                                    );
                                }
                                d.info("已取消管理员授权，修改保留在本机草稿");
                            }
                            crate::elevate::ElevatedError::ContentChanged => {
                                t.permission_denied = false;
                                t.external_change = true;
                                t.error = Some("原文件已变化，写回已暂停".into());
                                d.warn("等待授权期间原文件已被修改，未覆盖原件，请先比较差异");
                            }
                            crate::elevate::ElevatedError::StillDenied(msg) => {
                                t.permission_denied = false;
                                if current {
                                    t.error = Some(
                                        if recovered {
                                            "管理员权限仍无法写入 · 仅草稿已保存"
                                        } else {
                                            "管理员权限仍无法写入 · 未保存"
                                        }
                                        .into(),
                                    );
                                }
                                d.warn(format!(
                                    "已以管理员身份尝试，仍无法写入（可能受系统或安全软件保护），请另存为副本 · {msg}"
                                ));
                            }
                            crate::elevate::ElevatedError::SharingViolation(msg) => {
                                if current {
                                    t.error = Some(
                                        if recovered {
                                            "文件正被其他程序占用 · 仅草稿已保存"
                                        } else {
                                            "文件正被其他程序占用 · 未保存"
                                        }
                                        .into(),
                                    );
                                }
                                d.warn(format!("文件正被其他程序占用，原件未修改 · {msg}"));
                            }
                            other => {
                                if current {
                                    t.error = Some(format!(
                                        "{other} · {}",
                                        if recovered {
                                            "仅草稿已保存"
                                        } else {
                                            "未保存"
                                        }
                                    ));
                                }
                                d.warn(format!("管理员保存失败 · {other}"));
                            }
                        }
                        d.closing.remove(&tab_key);
                        d.force.remove(&tab_key);
                        d.quitting = false;
                    }
                    ElevatedSaveOutcome::Store(e) => {
                        let status = format!(
                            "{e:#} · {}",
                            if recovered {
                                "仅草稿已保存"
                            } else {
                                "未保存"
                            }
                        );
                        t.external_change |=
                            status.contains("其他程序") || status.contains("已变化");
                        if t.external_change {
                            t.permission_denied = false;
                        }
                        if current || t.external_change {
                            t.error = Some(status.clone());
                        }
                        d.warn(status);
                        d.closing.remove(&tab_key);
                        d.force.remove(&tab_key);
                        d.quitting = false;
                    }
                }
            });
        });
        Ok(())
    }
    pub fn discard_tab(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let t = self.tab();
        ensure!(
            !t.saving && !t.loading && !t.asleep && !t.editor.read(c).is_composing(),
            "请等待载入、保存或输入法组词结束"
        );
        let key = t.s.key.clone();
        let rev = t.revision;
        self.ask(
            "放弃当前标签所有未保存的修改和草稿？此操作无法撤销。",
            w,
            c,
            move |d, w, c| {
                let Some(i) = d.index(&key) else {
                    return Ok(());
                };
                if d.tabs[i].revision != rev {
                    d.warn("文档已变化，请重试");
                    return Ok(());
                }
                d.finish_close(i, true, w, c);
                Ok(())
            },
        );
        Ok(())
    }
    fn finish_close(&mut self, i: usize, discard: bool, w: &mut Window, c: &mut Context<Self>) {
        let t = &mut self.tabs[i];
        let key = t.s.key.clone();
        let rev = t.revision;
        if !discard && t.saved_draft == rev {
            self.pending.insert(key);
            self.remove(i, w, c);
            return;
        }
        let path = t.s.path.clone();
        let fmt = t.format;
        let text = t.editor.read(c).text().clone();
        let store = self.store.clone();
        t.saving = true;
        self.work(
            move || {
                Ok(if discard {
                    store.clear_own_draft(&key, rev, &text.to_string())
                } else {
                    store.checkpoint(&key, path.as_deref(), &text.to_string(), fmt, rev)
                }
                .map(|_| key))
            },
            {
                let key = self.tabs[i].s.key.clone();
                move |d, result, w, c| {
                    let Some(i) = d.index(&key) else {
                        return;
                    };
                    let t = &mut d.tabs[i];
                    t.saving = false;
                    d.closing.remove(&key);
                    if let Err(e) = result {
                        d.warn(format!("操作未完成，保留编辑内容 · {e:#}"));
                        d.quitting = false;
                        return;
                    }
                    t.saved_draft = if discard { 0 } else { rev };
                    if t.revision != rev
                        || t.editor.read(c).is_composing()
                        || d.force.contains(&key)
                    {
                        d.quitting = false;
                        d.warn("内容已有新变化，已取消关闭");
                        d.resume_tab(i, w, c);
                        return;
                    }
                    if !discard {
                        d.pending.insert(key);
                    }
                    d.remove(i, w, c);
                    d.finish_quit(w, c);
                }
            },
        );
    }
    pub fn remove(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) {
        let mut t = self.tabs.remove(i);
        self.forget_chat(&t.s.key);
        t.release_media(c);
        self.closing.remove(&t.s.key);
        self.force.remove(&t.s.key);
        if t.path().is_some() || self.pending.contains(&t.s.key) {
            self.closed.push(t.position(c));
        }
        if self.active > i {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            self.blank(w, c);
        } else {
            self.focus(self.active, w, c);
        }
        self.persist(c);
    }
    pub fn reopen(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if let Some(pos) = self.closed.pop() {
            self.leave_settings();
            if let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.s.key == pos.key || pos.path.is_some() && t.s.path == pos.path)
            {
                self.focus(i, w, c);
                return;
            }
            let t = self.make_tab(pos, w, c);
            self.tabs.push(t);
            self.focus(self.tabs.len() - 1, w, c);
        }
    }
    pub fn shutdown(&mut self, w: &mut Window, c: &mut Context<Self>) -> bool {
        // The native dialog owns a copy of the parent HWND until it returns.
        if self.picking {
            return false;
        }
        self.quitting = false;
        if self.tabs.iter().any(|t| t.editor.read(c).is_composing()) {
            self.warn("请先完成输入法组词");
            c.notify();
            return false;
        }
        if self.tabs.iter().any(|t| {
            t.dirty
                && !t.saving
                && t.error.is_some()
                && t.revision != t.saved_draft
                && !t.external_change
                && !t.permission_denied
        }) {
            self.warn("有未能保存的修改，请重试或另存为副本");
            c.notify();
            return false;
        }
        self.flush_all(false, w, c);
        if self.chat_io.busy() || self.tabs.iter().any(|t| t.saving) {
            self.quitting = true;
            return false;
        }
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.dirty && t.saved_draft != t.revision)
        {
            self.active = i;
            self.close(i, w, c);
            self.quitting = self.picking || self.tabs.iter().any(|t| t.saving);
            c.notify();
            return false;
        }
        if let Err(e) = self.persist_final(c) {
            self.warn(format!("会话未保存 · {e:#}"));
            c.notify();
            return false;
        }
        self.network.cancel.store(true, Ordering::Release);
        self.piccc.cancel.store(true, Ordering::Release);
        self.search_stop.store(true, Ordering::Release);
        self.library_stop.store(true, Ordering::Release);
        self.reset_ai();
        self.save_cfg();
        // Remove the notification icon before the last native window closes.
        self.resident = Default::default();
        true
    }
}
impl Desk {
    pub fn new(
        store: Store,
        cfg: Settings,
        incoming: async_channel::Sender<Incoming>,
        rx: async_channel::Receiver<Incoming>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, events) = async_channel::unbounded::<Event>();
        // GPUI resolves native input actions before dispatching key-down.
        let owner = cx.weak_entity();
        let window_id = window.window_handle().window_id();
        cx.intercept_keystrokes(move |event, w, c| {
            if w.window_handle().window_id() != window_id {
                return;
            }
            let _ = owner.update(c, |d, c| {
                if d.is_capturing_shortcut() {
                    d.handle_shortcut_capture_key(event, w, c);
                    return;
                }
                if event.input_preference == InputPreference::CharacterInput {
                    return;
                }
                d.key(event, w, c);
            });
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(callback) = events.recv().await {
                if this
                    .update_in(cx, |d, w, c| {
                        callback(d, w, c);
                        c.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                if this
                    .update_in(cx, |d, w, c| {
                        d.accept(msg, w, c);
                        c.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(165))
                    .await;
                if this.update_in(cx, |d, w, c| d.tick(w, c)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.observe_window_activation(window, |desk, w, c| {
            if !w.is_window_active() {
                desk.cancel_shortcut_capture(w, c);
                if desk.combo_box.take().is_some() {
                    c.notify();
                }
                if desk.panel.is_menu() {
                    desk.dismiss(w, c);
                }
                desk.flush_all(false, w, c);
            } else {
                desk.last_watch = Instant::now() - Duration::from_secs(5);
                desk.network.wake();
                if desk.system_colors.refresh() {
                    desk.theme(w, c);
                    c.notify();
                }
                if desk.in_settings() {
                    if desk.setting_page == 3 {
                        desk.refresh_integration();
                    } else if desk.setting_page == 7 {
                        desk.refresh_startup();
                    }
                }
            }
        })
        .detach();
        let mut appearance = window.appearance();
        cx.observe_window_appearance(window, move |desk, w, c| {
            let next = w.appearance();
            if desk.system_colors.refresh() || next != appearance {
                appearance = next;
                desk.theme(w, c);
                c.notify();
            }
        })
        .detach();
        let mut d = Self {
            system_colors: crate::system_color::Watcher::new(),
            sidebar: cfg.show_sidebar,
            store,
            cfg,
            tabs: vec![],
            active: 0,
            closed: vec![],
            sender: Sender(tx),
            incoming,
            hot: None,
            shortcut_index: HashMap::new(),
            shortcut_capture: None,
            shortcut_recorder_focus: cx.focus_handle(),
            shortcut_filter: crate::shortcuts::ShortcutFilter::default(),
            shortcut_key_filter: None,
            global_hotkey_errors: HashMap::new(),
            system_fonts: Arc::new(Vec::new()),
            resident: Default::default(),
            panel: Panel::None,
            popup_anchor: point(px(80.), px(42.)),
            popup_cursor: None,
            menu_branch: Vec::new(),
            action_menu: None,
            popup_focus: cx.focus_handle(),
            tool_focus: cx.focus_handle(),
            dialog_buttons: [cx.focus_handle(), cx.focus_handle()],
            combo_box: None,
            picking: false,
            pane: None,
            fields: HashMap::new(),
            message: String::new(),
            hint_until: Instant::now(),
            toast: None,
            category: 0,
            library: vec![],
            trash: vec![],
            notes: vec![],
            history: vec![],
            query_revision: 0,
            search: Default::default(),
            results: vec![],
            search_stop: Default::default(),
            scope: None,
            network: Default::default(),
            assistant: Default::default(),
            piccc: Default::default(),
            chats: Default::default(),
            chat_io: Default::default(),
            integration: Default::default(),
            startup: None,
            startup_busy: false,
            format_filter: 0,
            format_draft: Default::default(),
            format_dirty: false,
            format_custom_draft: Vec::new(),
            pop: None,
            zen: false,
            topmost: false,
            quick: false,
            setting_page: 0,
            settings_tab: Default::default(),
            settings_focus: cx.focus_handle(),
            side_width: 242.,
            drag: false,
            ai_width: 438.,
            ai_top: None,
            ai_height: None,
            ai_drag: None,
            tab_scroll: ScrollHandle::new(),
            last_watch: Instant::now(),
            last_session: Instant::now(),
            prune_pending: true,
            watching: false,
            quitting: false,
            preview_busy: false,
            pinned_name: HashSet::new(),
            presentation: Default::default(),
            pending: HashSet::new(),
            compared: None,
            library_seq: 0,
            library_stop: Arc::default(),
            session_seq: 0,
            session_guard: Arc::default(),
            closing: HashSet::new(),
            force: HashSet::new(),
            batch: vec![],
            batch_pattern: None,
            last_selection: None,
        };
        d.theme(window, cx);
        d.localize_fields(window, cx);
        d.rebuild_shortcut_index();
        d
    }
    pub fn init_hotkeys(&mut self) {
        if self.cfg.hot || self.cfg.show_hot {
            self.set_hotkey();
        }
    }
    pub fn theme(&self, w: &mut Window, cx: &mut App) {
        crate::fluent::apply(&self.cfg, self.system_colors.current(), w, cx);
    }
    pub fn set_hotkey(&mut self) {
        use crate::platform::HotkeyKind;
        self.global_hotkey_errors.clear();
        let mut requested = Vec::new();
        if self.cfg.show_hot && !self.cfg.show_hotkey.trim().is_empty() {
            requested.push((
                HotkeyKind::ToggleWindow,
                self.cfg.show_hotkey.trim().to_owned(),
            ));
        }
        if self.cfg.hot && !self.cfg.quick.trim().is_empty() {
            requested.push((HotkeyKind::QuickNote, self.cfg.quick.trim().to_owned()));
        }
        if requested.len() == 2 {
            let a = crate::shortcuts::parse_hotkey(&requested[0].1).ok();
            let b = crate::shortcuts::parse_hotkey(&requested[1].1).ok();
            if a.is_some() && a == b {
                self.cfg.hot = false;
                requested.pop();
                let msg = "唤出快捷键与快捷速记快捷键不能相同".to_owned();
                self.global_hotkey_errors
                    .insert(HotkeyKind::QuickNote, msg.clone());
                self.warn(msg);
            }
        }
        let mut parsed = Vec::new();
        let mut errors = Vec::new();
        for (kind, raw) in requested {
            match crate::shortcuts::parse_hotkey(&raw) {
                Ok((mods, vk)) => parsed.push((kind, mods, vk)),
                Err(e) => errors.push((kind, format!("{e:#}"))),
            }
        }
        if parsed.is_empty() {
            if let Some(hot) = &self.hot {
                hot.suspend();
            }
        } else {
            if self.hot.is_none() {
                match platform::Hotkey::start(self.incoming.clone()) {
                    Ok(hot) => self.hot = Some(hot),
                    Err(e) => {
                        errors.push((HotkeyKind::ToggleWindow, format!("热键线程启动失败：{e}")));
                    }
                }
            }
            if let Some(hot) = &self.hot {
                errors.extend(hot.sync(&parsed));
            }
        }
        for (kind, err) in errors {
            self.global_hotkey_errors.insert(kind, err.clone());
            match kind {
                HotkeyKind::ToggleWindow => {
                    self.cfg.show_hot = false;
                    self.warn(format!("唤出主窗口快捷键注册失败 · {err}"));
                }
                HotkeyKind::QuickNote => {
                    self.cfg.hot = false;
                    self.warn(format!("快捷速记快捷键注册失败 · {err}"));
                }
            }
        }
        self.refresh_tray();
    }
    pub fn start(
        &mut self,
        msg: Incoming,
        metadata: Result<(Session, HashSet<String>)>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let (session, pending, problem) = match metadata {
            Ok((s, p)) => (s, p, None),
            Err(e) => (Session::default(), HashSet::new(), Some(e)),
        };
        self.pending = pending;
        for pos in session.tabs {
            let t = self.make_tab(pos, w, c);
            self.tabs.push(t);
        }
        if self.tabs.is_empty() && (msg.launch.host || msg.launch.files.is_empty()) {
            self.blank(w, c);
        }
        self.active = session.active.min(self.tabs.len().saturating_sub(1));
        if msg.launch.host {
            // The first --wait request arrives through the same queue as a
            // warm activation. Keep restored tabs asleep until it selects one.
        } else if msg.launch.files.is_empty() && !msg.launch.quick && !msg.launch.wait {
            self.focus(self.active, w, c);
        } else {
            self.open_launch(msg, false, w, c);
        }
        self.refresh();
        if let Some(e) = problem {
            self.warn(format!("恢复索引暂不可用 · {e:#}"));
        } else if self
            .cfg
            .previous_portable_root(self.store.data_dir())
            .is_some()
        {
            self.announce("已定位到新的便携笔记目录。如需使用 WebDAV，请先重新预览同步。");
        } else if !self.pending.is_empty() {
            self.announce(format!(
                "找到 {} 份本机草稿，点开标签即可恢复",
                self.pending.len()
            ));
        }
    }
    pub fn dismiss_quick(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.tab().editor.read(c).is_composing() {
            self.warn("请先完成输入法组词");
            return;
        }
        self.flush(self.active, false, w, c);
        if self.tab().dirty && !self.tab().saving && self.tab().revision != self.tab().saved_draft {
            self.warn("内容尚未保存，请先保存或另存副本");
            return;
        }
        self.quick = false;
        w.resize(size(px(1110.), px(738.)));
        if !self.hide_to_tray(w, c) {
            w.minimize_window();
        }
    }
    pub fn window_should_close(&mut self, w: &mut Window, c: &mut Context<Self>) -> bool {
        if self.picking {
            return false;
        }
        if self.hide_to_tray(w, c) {
            return false;
        }
        if self.quick
            && self.hot.is_some()
            && !self.quitting
            && self.tabs.iter().all(|t| t.waiting.is_empty())
        {
            self.dismiss_quick(w, c);
            c.notify();
            return false;
        }
        self.shutdown(w, c)
    }
    pub(crate) fn accept(&mut self, msg: Incoming, w: &mut Window, c: &mut Context<Self>) {
        if msg.launch.toggle_window {
            self.toggle_from_hotkey(w, c);
            return;
        }
        if msg.launch.is_silent_only() && msg.wait.is_none() {
            return;
        }
        let was_hidden = self.resident.hidden;
        self.bring_back(w, c);
        self.dismiss(w, c);
        self.open_launch(msg, was_hidden, w, c);
    }
    fn open_launch(
        &mut self,
        msg: Incoming,
        was_hidden: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.drag = false;
        if self.quick && !msg.launch.quick {
            w.resize(size(px(1110.), px(738.)));
        }
        self.quick = msg.launch.quick;
        if msg.launch.quick {
            w.resize(size(px(580.), px(360.)));
        }
        if was_hidden
            && msg.launch.files.is_empty()
            && !msg.launch.quick
            && !msg.launch.wait
            && msg.wait.is_none()
        {
            return;
        }
        self.leave_settings();
        if msg.launch.files.is_empty() {
            let t = self.tab();
            let reuse = t.path().is_none()
                && !t.dirty
                && !t.saving
                && !t.asleep
                && !t.loading
                && t.waiting.is_empty()
                && !t.editor.read(c).is_composing()
                && t.editor.read(c).text().len() == 0
                && !self.pending.contains(&t.s.key);
            if reuse {
                self.focus(self.active, w, c);
            } else {
                self.blank(w, c);
            }
            if let Some(wait) = msg.wait {
                self.tab_mut().waiting.push(wait);
            }
        } else {
            for path in msg.launch.files {
                let i = self.open(path, w, c);
                if let Some(wait) = &msg.wait {
                    self.tabs[i].waiting.push(wait.clone());
                }
                if msg.launch.print {
                    if self.tabs[i].loading || self.tabs[i].asleep {
                        self.tabs[i].print = true;
                    } else {
                        self.run(Cmd::Print, w, c);
                    }
                }
                if let Some(line) = msg.launch.line {
                    let col = msg.launch.col.unwrap_or(1);
                    self.tabs[i].editor.update(c, |e, c| {
                        e.set_cursor_position(
                            component::input::Position::new(
                                line.saturating_sub(1),
                                col.saturating_sub(1),
                            ),
                            w,
                            c,
                        )
                    });
                    self.tabs[i].s.selection =
                        usize::MAX..(((line as u64) << 32 | col as u64) as usize);
                }
            }
        }
    }
    pub fn work<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + Send + 'static,
    ) {
        let tx = self.sender.clone();
        crate::platform::schedule(move || {
            let result = f();
            tx.post(move |d, w, c| match result {
                Ok(v) => done(d, v, w, c),
                Err(e) => d.warn(format!("{e:#}")),
            });
        });
    }
    pub fn save_cfg(&mut self) {
        if let Err(err) = self.cfg.save_to(self.store.data_dir()) {
            self.warn(err);
        }
    }
    pub fn info(&mut self, msg: impl ToString) {
        self.message = crate::i18n::message(&msg.to_string());
        self.hint_until = Instant::now() + Duration::from_secs(5);
        if self.zen {
            self.announce(self.message.clone());
        }
    }
    pub fn announce(&mut self, msg: impl ToString) {
        self.push_toast(msg.to_string(), false);
    }
    pub fn warn(&mut self, msg: impl ToString) {
        self.push_toast(msg.to_string(), true);
    }
    fn push_toast(&mut self, msg: String, warning: bool) {
        let now = Instant::now();
        if !warning
            && self.toast.as_ref().is_some_and(|v| {
                v.warning && (v.hovered || self.resident.hidden || v.expires > now)
            })
        {
            return;
        }
        self.toast = Some(Toast {
            text: crate::i18n::message(&msg),
            warning,
            hovered: false,
            expires: now + Duration::from_secs(if warning { 8 } else { 4 }),
        });
    }
    pub(crate) fn expire_notices(&mut self, now: Instant, c: &mut Context<Self>) {
        if !self.message.is_empty() && now >= self.hint_until {
            self.message.clear();
            c.notify();
        }
        if !self.resident.hidden
            && self
                .toast
                .as_ref()
                .is_some_and(|v| !v.hovered && now >= v.expires)
        {
            self.toast = None;
            c.notify();
        }
    }
    pub(crate) fn set_window_title_for(name: &str, w: &mut Window) {
        if platform::is_elevated() {
            w.set_window_title(&format!("{name} · FlashNote ({})", tr("管理员")));
        } else {
            w.set_window_title(&format!("{name} · FlashNote"));
        }
    }
    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
    pub fn index(&self, key: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.s.key == key)
    }
    pub fn refresh(&mut self) {
        self.library_seq += 1;
        let seq = self.library_seq;
        let store = self.store.clone();
        self.work(
            move || Ok((store.notes()?, store.recoverable_trash()?)),
            move |d, (notes, trash), _, c| {
                if seq != d.library_seq {
                    return;
                }
                d.pinned_name = notes
                    .iter()
                    .filter(|n| n.pinned)
                    .map(|n| n.path.clone())
                    .collect();
                d.trash = trash;
                d.library = notes;
                d.filter_notes(c);
            },
        );
    }
    pub fn filter_notes(&mut self, c: &App) {
        self.query_revision += 1;
        let seq = self.query_revision;
        self.library_stop.store(true, Ordering::Release);
        self.library_stop = Arc::default();
        let cancel = self.library_stop.clone();
        let q = self.field("library", c);
        self.presentation.snippets.clear();
        if q.is_empty() {
            self.notes = self.library.clone();
            return;
        }
        let store = self.store.clone();
        self.work(
            move || store.search_hits(&q, 300, &cancel),
            move |d, hits, _, _| {
                if seq == d.query_revision {
                    d.presentation.snippets = hits
                        .iter()
                        .filter(|h| !h.snippet.is_empty() && h.snippet != h.note.title)
                        .map(|h| {
                            (
                                h.note.id.clone(),
                                h.snippet.replace(['\n', '\r', '\t'], " "),
                            )
                        })
                        .collect();
                    d.notes = hits.into_iter().map(|hit| hit.note).collect();
                }
            },
        );
    }
    fn make_tab(&self, mut s: Position, w: &mut Window, c: &mut Context<Self>) -> Tab {
        // Reopened and lazily restored tabs may carry a legacy session value.
        if matches!(s.lang.as_str(), "" | "plain")
            && let Some(lang) = s
                .path
                .as_deref()
                .map(text::language)
                .filter(|v| crate::csv_view::is_csv(v))
        {
            s.lang = lang.into();
        }
        s.numbers = self.cfg.line_numbers;
        if s.key.is_empty() {
            s.key = Uuid::new_v4().to_string();
        }
        let key = s.key.clone();
        let spaces = self.cfg.spaces;
        let editor = c.new(|c| {
            EditorState::new(w, c)
                .language(s.lang.clone())
                .line_number(s.numbers)
                .tab_size(component::input::TabSize {
                    tab_size: self.cfg.indent.clamp(1, 16),
                    hard_tabs: false,
                })
                .folding(true)
                .indent_guides(!matches!(s.lang.as_str(), "plain" | "markdown"))
                .soft_wrap(s.wrap)
                .show_whitespaces(spaces)
                .smart_indent(s.lang != "plain" && !crate::csv_view::is_csv(&s.lang))
                .auto_close(s.lang != "plain" && !crate::csv_view::is_csv(&s.lang))
                .placeholder(tr("在这里开始记录…"))
        });
        c.subscribe_in(&editor, w, move |desk, editor, event: &InputEvent, w, c| {
            let Some(i) = desk.index(&key) else { return };
            match event {
                InputEvent::Change if desk.tabs[i].writable() => {
                    if i == desk.active {
                        desk.message.clear();
                    }
                    let tab = &mut desk.tabs[i];
                    tab.change();
                    let value = editor.read(c).text();
                    if tab.auto_titled() {
                        tab.title = text::title(&value.chars().take(120).collect::<String>());
                    }
                    if tab.s.autosave || !tab.external() {
                        desk.network.edited();
                    }
                    c.notify();
                }
                InputEvent::Blur => desk.flush(i, false, w, c),
                _ => (),
            }
        })
        .detach();
        let title = s
            .path
            .as_deref()
            .and_then(Path::file_name)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let revision = s.revision;
        let asleep = s.path.is_some() || self.pending.contains(&s.key);
        Tab {
            quick_ai: None,
            viewer: None,
            svg: None,
            csv: Default::default(),
            wrapping: false,
            editor,
            title,
            asleep,
            s,
            doc: None,
            format: Format::default(),
            big: None,
            revision,
            dirty: false,
            saved_draft: 0,
            last_edit: Instant::now(),
            checkpoint: Instant::now(),
            preview: SharedString::default(),
            preview_rev: None,
            saving: false,
            loading: false,
            error: None,
            external_change: false,
            permission_denied: false,
            elevating: false,
            waiting: vec![],
            readonly_file: false,
            load_id: generation(),
            print: false,
        }
    }
    pub fn blank(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let lang = if self.cfg.ext == "md" {
            "markdown"
        } else {
            "plain"
        };
        let s = Position {
            lang: lang.into(),
            wrap: self.cfg.wrap_for(lang),
            ..Default::default()
        };
        let t = self.make_tab(s, w, c);
        self.tabs.push(t);
        self.focus(self.tabs.len() - 1, w, c);
    }
    pub fn open(&mut self, path: PathBuf, w: &mut Window, c: &mut Context<Self>) -> usize {
        self.leave_settings();
        let id = path.to_string_lossy().to_lowercase();
        if let Some(i) = self.tabs.iter().position(|t| {
            t.path()
                .is_some_and(|p| p.to_string_lossy().to_lowercase() == id)
        }) {
            self.focus(i, w, c);
            return i;
        }
        let lang = text::language(&path);
        let position = if let Some(index) = self.closed.iter().position(|s| {
            self.pending.contains(&s.key)
                && s.path
                    .as_ref()
                    .is_some_and(|p| p.to_string_lossy().to_lowercase() == id)
        }) {
            self.closed.remove(index)
        } else {
            Position {
                path: Some(path.clone()),
                lang: lang.into(),
                wrap: self.cfg.wrap_for(lang),
                view: if lang == "svg" { 1 } else { 0 },
                ..Default::default()
            }
        };
        let t = self.make_tab(position, w, c);
        if self.tabs.len() == 1
            && self.tab().s.path.is_none()
            && !self.tab().dirty
            && !self.tab().saving
            && !self.tab().asleep
            && !self.tab().loading
            && !self.pending.contains(&self.tab().s.key)
            && !self.tab().editor.read(c).is_composing()
            && self.tab().waiting.is_empty()
        {
            self.tabs[0] = t;
        } else {
            self.tabs.push(t);
        }
        if self.cfg.recent {
            self.cfg.recent_files.retain(|p| p != &path);
            self.cfg.recent_files.insert(0, path);
            self.cfg.recent_files.truncate(50);
        }
        self.focus(self.tabs.len() - 1, w, c);
        self.active
    }
    pub fn focus(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        if self.active != i && self.active < self.tabs.len() {
            self.flush(self.active, false, w, c);
            self.tabs[self.active].release_media(c);
        }
        if !self.tabs.is_empty() {
            self.clear_find(c);
        }
        self.active = i;
        if self.panel == Panel::AI && self.assistant.key != self.tab().s.key {
            self.panel = Panel::None;
        }
        self.scope = None;
        self.search_stop.store(true, Ordering::Relaxed);
        self.results.clear();
        self.message.clear();
        if self.tab().asleep {
            if self.pending.contains(&self.tab().s.key) {
                self.recover(i);
            } else {
                self.reload(i, None, self.tab().s.force_hex, w, c);
            }
        }
        if self.in_settings() {
            // A background document can finish closing while settings has focus.
            self.tab_scroll.scroll_to_item(self.tabs.len());
            c.notify();
            return;
        }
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
        self.focus_content(w, c);
        let name = if self.tab().title.is_empty() {
            tr("新建笔记")
        } else {
            self.tab().title.clone()
        };
        Self::set_window_title_for(&name, w);
        self.tab_scroll.scroll_to_item(i);
        c.notify();
    }
    fn recover(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        if t.loading || t.saving {
            return;
        }
        let key = t.s.key.clone();
        let store = self.store.clone();
        let ticket = generation();
        t.load_id = ticket;
        t.loading = true;
        let request = key.clone();
        self.work(
            move || {
                Ok((|| -> Result<_> {
                    let draft = store
                        .draft(&request)?
                        .context("找不到草稿，将保留原始恢复记录")?;
                    let mut doc = draft.path.as_ref().and_then(|p| store.load(p).ok());
                    let identical = doc
                        .as_ref()
                        .is_some_and(|doc| doc.text == draft.text && doc.format == draft.format);
                    if let Some(doc) = &mut doc {
                        doc.text = String::new();
                    }
                    Ok((draft, doc, identical))
                })())
            },
            move |d, result, w, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let show_title = !d.in_settings() && i == d.active;
                let t = &mut d.tabs[i];
                if t.load_id != ticket {
                    return;
                }
                t.loading = false;
                let (draft, doc, identical) = match result {
                    Ok(value) => value,
                    Err(e) => {
                        t.error = Some(format!("草稿恢复失败 · {e:#}"));
                        d.warn(format!("无法读取草稿，已保留恢复区文件 · {e:#}"));
                        return;
                    }
                };
                d.pending.remove(&key);
                t.asleep = false;
                t.big = None;
                t.s.path = draft.path;
                t.external_change = t.path().is_some() && !identical;
                t.permission_denied = false;
                t.elevating = false;
                t.readonly_file = identical && doc.as_ref().is_some_and(|d| d.read_only);
                t.doc = doc.map(Arc::new);
                t.format = draft.format;
                t.revision = draft.revision;
                t.saved_draft = if identical { 0 } else { draft.revision };
                t.dirty = !identical;
                if t.auto_titled() {
                    t.title = text::title(&draft.text);
                } else if let Some(path) = t.path() {
                    t.title = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                }
                let window_title = show_title.then(|| {
                    if t.title.is_empty() {
                        tr("新建笔记")
                    } else {
                        t.title.clone()
                    }
                });
                if t.external_change {
                    t.error = Some("草稿已恢复，请比较原件后保存".into());
                } else if !identical {
                    t.error = Some("已恢复本机草稿".into());
                } else {
                    t.error = None;
                }
                let limit = draft.text.len() as u64 >= reader::LIGHT_LIMIT;
                let skip_wrap = limit || d.cfg.dense_plain_text(&t.s, &draft.text);
                if skip_wrap {
                    t.s.wrap = false;
                }
                if limit {
                    t.s.view = 0;
                }
                let large_language = if limit {
                    "plain".to_string()
                } else {
                    t.s.lang.clone()
                };
                let selection = clip_selection(&draft.text, t.s.selection.clone());
                t.editor.update(c, |e, c| {
                    e.set_highlighter(large_language, c);
                    e.set_line_number(t.s.numbers, w, c);
                    // The constructor already set the requested wrap mode.
                    // Forcing it on before layout wraps every glyph at width 0.
                    if skip_wrap {
                        e.set_soft_wrap(false, w, c);
                    }
                    e.set_value(draft.text, w, c);
                    e.set_selected_range(selection, c);
                    if t.s.scroll != 0. {
                        e.set_scroll_y_f64(t.s.scroll, c);
                    }
                });
                if let Some(name) = window_title {
                    Self::set_window_title_for(&name, w);
                }
                if t.print {
                    t.print = false;
                    d.active = i;
                    d.run(Cmd::Print, w, c);
                }
                if identical {
                    let store = d.store.clone();
                    d.work(
                        move || store.clear_draft(&key, draft.revision),
                        |_, _, _, _| {},
                    );
                } else if i == d.active {
                    d.info("已恢复本机草稿，原件未改动");
                }
            },
        );
    }
    pub fn reload(
        &mut self,
        i: usize,
        enc: Option<Encoding>,
        force_hex: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.reload_mode(i, enc, force_hex, false, w, c);
    }
    pub fn reload_mode(
        &mut self,
        i: usize,
        enc: Option<Encoding>,
        force_hex: bool,
        edit: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let Some(path) = self.tabs[i].s.path.clone() else {
            return;
        };
        let t = &mut self.tabs[i];
        if t.saving
            || t.loading
            || self.pending.contains(&t.s.key)
            || t.editor.read(c).is_composing()
        {
            return;
        }
        if !t.asleep {
            t.s = t.position(c);
        }
        let snapshot = if t.dirty {
            let Some(doc) = t.doc.clone() else {
                self.warn("原件无法读取，请先另存为副本");
                return;
            };
            Some((doc, t.editor.read(c).text().clone()))
        } else {
            None
        };
        let discarded = snapshot.as_ref().map(|(_, body)| body.clone());
        let offer_create = t.doc.is_none() && !t.dirty && t.big.is_none();
        t.loading = true;
        t.asleep = false;
        t.load_id = generation();
        let key = t.s.key.clone();
        let generation = t.load_id;
        let offset = t.s.byte;
        t.wrapping = false;
        let store = self.store.clone();
        self.work(
            move || {
                Ok((|| -> Result<Opened> {
                    let mut source = match flash_store::ReadSource::open(&path) {
                        Ok(file) => file,
                        Err(e)
                            if offer_create
                                && e.downcast_ref::<std::io::Error>().is_some_and(|err| {
                                    err.kind() == std::io::ErrorKind::NotFound
                                }) =>
                        {
                            return Ok(Opened::Missing);
                        }
                        Err(e) => return Err(e),
                    };
                    let probe = reader::probe_source(&mut source, force_hex)?;
                    if let Some((doc, body)) = snapshot {
                        store.snapshot(&doc, &body.to_string(), "重新载入前")?;
                    }
                    let hex = || -> Result<Opened> {
                        Ok(Opened::Large(
                            Page::hex(&path, offset, false)?,
                            probe.encoding,
                            false,
                            probe.image,
                        ))
                    };
                    if force_hex
                        || (probe.binary
                            && (enc.is_none()
                                || crate::preview::Viewer::new_detected(&path, 0, probe.image)
                                    .is_some()))
                    {
                        return hex();
                    }
                    if probe.large || (!edit && probe.len >= reader::LIGHT_LIMIT) {
                        let e = enc.unwrap_or(probe.encoding);
                        let page =
                            Page::read(&path, e, offset.min(probe.len.saturating_sub(1)), false)?;
                        if reader::unreadable(&page.text) {
                            return hex();
                        }
                        return Ok(Opened::Large(page, e, !probe.large, false));
                    }
                    let loaded = store.load_source(source, enc);
                    match loaded {
                        Ok(doc) if reader::unreadable(&doc.text) => hex(),
                        Ok(doc) => Ok(Opened::Text(doc)),
                        Err(error) if enc.is_none() && error.is::<flash_store::DecodeError>() => {
                            hex()
                        }
                        Err(error) => Err(error),
                    }
                })())
            },
            move |d, result, w, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let show_title = !d.in_settings() && i == d.active;
                let t = &mut d.tabs[i];
                if t.load_id != generation {
                    return;
                }
                t.loading = false;
                let rewrap = std::mem::take(&mut t.wrapping);
                let path = t.s.path.clone().unwrap();
                let (value, light, detected_image) = match result {
                    Ok(Opened::Missing) => {
                        let msg =
                            format!("{}\n文件不存在，是否在这个位置创建文件？", path.display());
                        t.readonly_file = true;
                        t.error = Some("文件不存在".into());
                        let dialog = rfd::AsyncMessageDialog::new()
                            .set_parent(&*w)
                            .set_title("FlashNote")
                            .set_description(crate::i18n::message(&msg))
                            .set_buttons(rfd::MessageButtons::OkCancel)
                            .show();
                        d.pick(
                            w,
                            c,
                            async move { Some(dialog.await == rfd::MessageDialogResult::Ok) },
                            move |d, create, _w, _c| {
                                let Some(i) = d.index(&key) else {
                                    return Ok(());
                                };
                                if d.tabs[i].load_id != generation {
                                    return Ok(());
                                }
                                if create {
                                    let store = d.store.clone();
                                    let create_path = path.clone();
                                    d.tabs[i].saving = true;
                                    d.work(
                                        move || {
                                            Ok(store.save_as(
                                                &create_path,
                                                "",
                                                Format::default(),
                                                false,
                                            ))
                                        },
                                        move |d, result, w, c| {
                                            let Some(i) = d.index(&key) else {
                                                return;
                                            };
                                            if d.tabs[i].load_id != generation {
                                                return;
                                            }
                                            d.tabs[i].saving = false;
                                            match result {
                                                Ok(_) => d.reload(i, None, false, w, c),
                                                Err(e)
                                                    if flash_store::is_permission_denied(&e)
                                                        && !platform::is_elevated() =>
                                                {
                                                    let prompt = format!(
                                                        "没有在“{}”创建文件的权限。\n是否以管理员身份创建此文件？",
                                                        path.display()
                                                    );
                                                    let missing_path = path.clone();
                                                    let tab_key = key.clone();
                                                    d.ask(prompt, w, c, move |d, w, _| {
                                                        let Some(i) = d.index(&tab_key) else {
                                                            return Ok(());
                                                        };
                                                        if d.tabs[i].load_id != generation {
                                                            return Ok(());
                                                        }
                                                        let store = d.store.clone();
                                                        let hwnd = platform::window_hwnd(w);
                                                        d.tabs[i].saving = true;
                                                        d.tabs[i].elevating = true;
                                                        let tx = d.sender.clone();
                                                        platform::spawn_elevate(move || {
                                                            let outcome = match store
                                                                .prepare_elevated_create(
                                                                    &missing_path,
                                                                    "",
                                                                    Format::default(),
                                                                ) {
                                                                Ok(
                                                                    flash_store::ElevatedPlan::Write(
                                                                        prepared,
                                                                    ),
                                                                ) => match crate::elevate::write(
                                                                    &prepared.op,
                                                                    &prepared.bytes,
                                                                    hwnd,
                                                                ) {
                                                                    Ok(written) => store
                                                                        .commit_elevated_save(
                                                                            prepared, written,
                                                                        )
                                                                        .map(|_| ())
                                                                        .map_err(|err| {
                                                                            format!("{err:#}")
                                                                        }),
                                                                    Err(err) => {
                                                                        let _ = store
                                                                            .abort_elevated_save(
                                                                                prepared,
                                                                            );
                                                                        Err(err.to_string())
                                                                    }
                                                                },
                                                                Ok(
                                                                    flash_store::ElevatedPlan::NoChange(
                                                                        _,
                                                                    ),
                                                                ) => Ok(()),
                                                                Err(err) => Err(format!("{err:#}")),
                                                            };
                                                            tx.post(move |d, w, c| {
                                                                let Some(i) = d.index(&tab_key)
                                                                else {
                                                                    return;
                                                                };
                                                                if d.tabs[i].load_id != generation {
                                                                    return;
                                                                }
                                                                d.tabs[i].saving = false;
                                                                d.tabs[i].elevating = false;
                                                                match outcome {
                                                                    Ok(()) => {
                                                                        d.reload(i, None, false, w, c)
                                                                    }
                                                                    Err(msg) => {
                                                                        d.warn(format!(
                                                                            "创建失败 · {msg}"
                                                                        ));
                                                                        d.tabs[i].waiting.clear();
                                                                    }
                                                                }
                                                                d.resume_tab(i, w, c);
                                                            });
                                                        });
                                                        Ok(())
                                                    });
                                                }
                                                Err(e) => {
                                                    d.warn(format!("创建失败 · {e:#}"));
                                                    d.tabs[i].waiting.clear();
                                                }
                                            }
                                            d.resume_tab(i, w, c);
                                        },
                                    );
                                } else {
                                    d.tabs[i].waiting.clear();
                                    d.warn("找不到文件，已保留标签入口");
                                }
                                Ok(())
                            },
                        );
                        return;
                    }
                    Ok(Opened::Text(mut doc)) => {
                        if t.big.is_some() {
                            t.s.scroll = 0.;
                            t.s.selection = 0..0;
                            t.s.byte = 0;
                        }
                        t.format = doc.format;
                        t.readonly_file = doc.read_only;
                        let text = std::mem::take(&mut doc.text);
                        t.title = if doc.automatic {
                            crate::text::title(&text)
                        } else {
                            path.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        };
                        let light = doc.stamp.bytes >= reader::LIGHT_LIMIT
                            || text.len() as u64 >= reader::LIGHT_LIMIT;
                        if light {
                            t.s.wrap = false;
                            t.s.view = 0;
                        }
                        t.doc = Some(Arc::new(doc));
                        t.big = None;
                        (text, light, false)
                    }
                    Ok(Opened::Large(page, enc, allow_edit, detected_image)) => {
                        t.readonly_file = true;
                        t.format.encoding = enc;
                        t.s.view = 0;
                        if !page.hex {
                            t.s.wrap = false;
                        }
                        if t.big.as_ref().is_some_and(|r| r.page.hex != page.hex)
                            || (t.doc.is_some() && page.hex)
                        {
                            t.s.scroll = 0.;
                            t.s.selection = 0..0;
                        }
                        let value = page.text.clone();
                        let index = if page.hex {
                            Index::hex(page.len)
                        } else {
                            Index::spawn(path.clone(), enc)
                        };
                        t.big = Some(Reader {
                            wrap_hint: None,
                            notice: d.cfg.large_notice && !page.hex,
                            allow_edit,
                            page,
                            index,
                            tail: false,
                            moving: false,
                        });
                        t.doc = None;
                        (value, true, detected_image)
                    }
                    Err(err) => {
                        let why = format!("无法打开 {} · {err:#}", path.display());
                        t.error = Some(why.clone());
                        if t.doc.is_none() && !t.dirty && t.big.is_none() {
                            t.readonly_file = true;
                            t.waiting.clear();
                        }
                        d.warn(why);
                        return;
                    }
                };
                t.s.force_hex = force_hex;
                let dense = offer_create && !light && d.cfg.dense_plain_text(&t.s, &value);
                if dense {
                    t.s.wrap = false;
                }
                t.csv.reset(c);
                t.release_media(c);
                t.viewer = if t.hex() {
                    crate::preview::Viewer::new_detected(&path, t.s.document_page, detected_image)
                        .map(Box::new)
                } else {
                    None
                };
                let selection = clip_selection(&value, t.s.selection.clone());
                t.editor.update(c, |e, c| {
                    e.set_highlighter(if light { "plain" } else { &t.s.lang }.to_string(), c);
                    e.set_line_number(t.s.numbers && t.big.is_none(), w, c);
                    // For a newly opened tab the editor has no bounds yet.
                    // Its first layout will wrap at the actual viewport width.
                    if dense || light || !offer_create || e.text_bounds().is_some() {
                        e.set_soft_wrap(t.s.wrap && !light, w, c);
                    }
                    e.set_value(value, w, c);
                    if t.s.selection.start == usize::MAX {
                        let target = t.s.selection.end;
                        e.set_cursor_position(
                            component::input::Position::new(
                                ((target >> 32) as u32).saturating_sub(1),
                                (target as u32).saturating_sub(1),
                            ),
                            w,
                            c,
                        );
                    } else {
                        e.set_selected_range(selection, c);
                        if t.s.scroll != 0. {
                            e.set_scroll_y_f64(t.s.scroll, c);
                        }
                    }
                });
                let clear = t.dirty.then_some(t.revision);
                t.saved_draft = 0;
                t.revision += 1;
                t.dirty = false;
                t.error = None;
                t.external_change = false;
                t.permission_denied = false;
                t.elevating = false;
                if show_title {
                    let name = if t.title.is_empty() {
                        tr("新建笔记")
                    } else {
                        t.title.clone()
                    };
                    Self::set_window_title_for(&name, w);
                }
                if t.viewer.is_some() {
                    t.print = false;
                }
                if t.print {
                    t.print = false;
                    d.active = i;
                    d.run(Cmd::Print, w, c);
                }
                if let (Some(rev), Some(discarded)) = (clear, discarded) {
                    let store = d.store.clone();
                    d.work(
                        move || store.clear_own_draft(&key, rev, &discarded.to_string()),
                        |_, _, _, _| {},
                    );
                }
                if d.active == i && !d.in_settings() {
                    if dense {
                        d.info("行数较多，按 Alt+Z 可开启自动换行");
                    }
                    if rewrap && d.tab().big.is_some() && !d.tab().hex() {
                        d.wrap_page(w, c);
                    }
                    d.ensure_document();
                    if d.tab().s.lang == "svg" && d.tab().s.view != 0 && !light {
                        d.ensure_svg(false, c);
                    }
                    if d.tab().viewing() && d.panel == Panel::None {
                        d.focus_content(w, c);
                    }
                }
            },
        );
        let _ = w;
    }
    // Soft wrapping is synchronous in GPUI. Never give its layout pass an
    // unbounded buffer. Show progress first, then reflow just one reader page.
    pub fn wrap_page(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let t = self.tab_mut();
        if t.wrapping || t.loading || t.big.is_none() || t.hex() {
            return;
        }
        t.wrapping = true;
        // Give the indicator a short visible lifetime without blocking input
        // or delaying the actual reflow. Expiration uses the regular UI tick.
        t.big.as_mut().unwrap().wrap_hint = Some(Instant::now() + Duration::from_millis(185));
        let id = t.load_id;
        let owner = c.weak_entity();
        w.on_next_frame(move |w, c| {
            let _ = owner.update(c, |d, c| {
                let Some(t) = d.tabs.iter_mut().find(|t| t.load_id == id && t.wrapping) else {
                    return;
                };
                t.wrapping = false;
                if t.big.is_none() || t.hex() || t.loading {
                    return;
                }
                t.s.wrap ^= true;
                t.editor.update(c, |e, c| {
                    let top = e
                        .visible_row_range()
                        .map(|rows| e.display_map().display_row_to_buffer_line(rows.start));
                    e.set_soft_wrap(t.s.wrap, w, c);
                    if let Some(line) = top {
                        use gpui_kit::component::input::RopeExt;
                        let row = e
                            .display_map()
                            .offset_to_display_row(e.text().line_start_offset(line), false);
                        e.set_scroll_y_f64(
                            -(row as f64)
                                * f64::from(f32::from(e.line_height().unwrap_or(px(24.)))),
                            c,
                        );
                    }
                });
                c.notify();
            });
        });
        c.notify();
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::{Position, Session, can_commit, clip_selection, generation, restore_session};
    use flash_store::Checkpoint;
    use std::path::{Path, PathBuf};

    #[test]
    fn startup_rebuilds_session_from_checkpoint_metadata_on_worker() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let data = tmp.path().join("Data");
        let root = tmp.path().join("Notes");
        let store = flash_store::Store::open(&data, &root)?;
        store.save_session(&serde_json::to_string(&Session {
            tabs: vec![Position {
                key: "note".into(),
                path: Some(root.join("stale.txt")),
                ..Default::default()
            }],
            active: 0,
        })?)?;
        let path = root.join("current.txt");
        store.save_draft("note", Some(&path), "recovery", Default::default(), 8)?;
        drop(store);
        let (store, (session, pending)) = std::thread::spawn(move || -> anyhow::Result<_> {
            let store = flash_store::Store::open(&data, &root)?;
            let metadata = Session::read(&store)?;
            Ok((store, metadata))
        })
        .join()
        .unwrap()?;
        assert_eq!(session.tabs.len(), 1);
        assert_eq!(session.tabs[0].path.as_ref(), Some(&path));
        assert_eq!(session.tabs[0].revision, 8);
        assert!(pending.contains("note"));
        assert_eq!(store.draft("note")?.unwrap().text, "recovery");
        Ok(())
    }

    #[test]
    fn keep_session_focus_and_restore_unnamed_drafts() {
        let pos = |key: &str, path: Option<&str>| Position {
            key: key.into(),
            path: path.map(PathBuf::from),
            lang: "markdown".into(),
            pin: true,
            ..Default::default()
        };
        let session = Session {
            tabs: vec![
                pos("empty", None),
                pos("active", Some("old.md")),
                pos("closed", None),
                pos("active", Some("duplicate.md")),
            ],
            active: 1,
        };
        let checkpoints = vec![
            Checkpoint {
                key: "lost".into(),
                path: None,
                revision: 9,
                has_text: true,
            },
            Checkpoint {
                key: "closed".into(),
                path: None,
                revision: 17,
                has_text: false,
            },
            Checkpoint {
                key: "active".into(),
                path: Some("renamed.md".into()),
                revision: 42,
                has_text: true,
            },
        ];
        let (session, pending) = restore_session(session, checkpoints);
        assert_eq!(session.tabs.len(), 2);
        assert_eq!(session.active, 0);
        let active = &session.tabs[0];
        assert_eq!(active.key, "active");
        assert_eq!(active.revision, 42);
        assert_eq!(active.path.as_deref(), Some(Path::new("renamed.md")));
        assert!(active.pin);
        assert_eq!(session.tabs[1].key, "lost");
        assert!(pending.contains("lost") && !pending.contains("closed"));
    }

    #[test]
    fn old_workers_and_invalid_cursors_cannot_overwrite_current_edits() {
        assert_ne!(generation(), generation());
        assert!(!can_commit(7, 6));
        assert!(can_commit(7, 7));
        assert_eq!(clip_selection("a书", 2..9), 1..4);
        assert_eq!(clip_selection("", 59..69), 0..0);
    }

    #[test]
    fn normalize_path_and_settings_load_unify_separators() {
        let mixed = Path::new(r"C:\Users\example\FlashNote/Notes");
        let normalized = crate::platform::normalize_path(mixed);
        if cfg!(windows) {
            assert_eq!(
                normalized,
                PathBuf::from(r"C:\Users\example\FlashNote\Notes")
            );
            assert!(!normalized.display().to_string().contains('/'));
        }
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let root_raw = format!("{}/Notes", dir.path().display());
        let recent_raw = format!("{}/a.md", dir.path().display());
        std::fs::write(
            data.join("settings.json"),
            serde_json::json!({
                "root": root_raw,
                "recent_files": [recent_raw],
            })
            .to_string(),
        )
        .unwrap();
        let cfg = super::Settings::load(&data, dir.path().join("fallback")).unwrap();
        assert_eq!(
            cfg.root,
            crate::platform::normalize_path(Path::new(&root_raw))
        );
        assert_eq!(
            cfg.recent_files[0],
            crate::platform::normalize_path(Path::new(&recent_raw))
        );
        if cfg!(windows) {
            assert!(!cfg.root.display().to_string().contains('/'));
            assert!(!cfg.recent_files[0].display().to_string().contains('/'));
        }
    }
}
