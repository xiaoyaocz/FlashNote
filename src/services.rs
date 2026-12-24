use crate::{
    app::Desk,
    commands::{Cmd, Panel},
    platform, remote,
};
use anyhow::{Result, ensure};
use gpui_kit::{
    component::input::{InputEvent, InputState},
    *,
};
use sha2::{Digest, Sha256};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod chat;
mod piccc;
mod quick_edit;
pub use chat::{Assistant, ChangeCard, ChangeState, ChatQueue, LiveItem, LiveStep};
pub use quick_edit::QuickEdit;
pub struct Network {
    pub status: String,
    pub progress: Option<String>,
    pub last_sync: Option<i64>,
    pub capabilities: Option<flash_sync::ServerCapabilities>,
    pub busy: bool,
    pub cancel: Arc<AtomicBool>,
    pub due: Instant,
    pub failures: u32,
    pub report: flash_sync::Report,
    pub preview: Option<String>,
    pub updated: bool,
    pub validated: bool,
}
impl Default for Network {
    fn default() -> Self {
        Self {
            status: String::new(),
            progress: None,
            last_sync: None,
            capabilities: None,
            busy: false,
            cancel: Default::default(),
            due: Instant::now() + Duration::from_secs(2),
            failures: 0,
            report: Default::default(),
            preview: None,
            updated: false,
            validated: false,
        }
    }
}
impl Network {
    pub fn edited(&mut self) {
        self.updated = true;
        self.due = Instant::now() + Duration::from_secs(3);
    }
    pub fn wake(&mut self) {
        self.due = Instant::now() + Duration::from_millis(1200);
    }
}
pub(crate) fn credential(service: &str, url: &str, user: &str) -> String {
    format!("{service}/{:x}", Sha256::digest(format!("{url}\0{user}")))
}
pub(crate) fn is_local_or_private_host(host: &str) -> bool {
    let clean = host.trim_matches(['[', ']']);
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with(".local") || lower.ends_with(".lan") || lower.ends_with(".home.arpa") {
        return true;
    }
    match clean.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            let octets = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

fn check_host(input: &str) -> Result<()> {
    let parsed = url::Url::parse(input.trim())?;
    ensure!(
        parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "地址内请勿嵌入凭据或查询参数"
    );
    let local = parsed.host_str().is_some_and(is_local_or_private_host);
    ensure!(
        parsed.scheme() == "https" || (parsed.scheme() == "http" && local),
        "公网服务须使用 HTTPS，本机和局域网可使用 HTTP"
    );
    Ok(())
}

impl Desk {
    pub fn ensure_settings_fields(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if !self.fields.contains_key("lineheight") {
            self.build_fields(true, w, c);
        }
    }
    pub fn localize_fields(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.build_fields(self.fields.contains_key("lineheight"), w, c);
    }
    fn build_fields(&mut self, settings: bool, w: &mut Window, c: &mut Context<Self>) {
        // Every GPUI input adds its own blink cursor and window listeners.
        // Keep settings-only inputs out of the editor's startup path.
        let cfg = &self.cfg;
        let mut defs = vec![
            ("library", "搜索笔记和正文", String::new()),
            ("command", "搜索命令", String::new()),
            ("tabs", "按标题或路径搜索标签页", String::new()),
            ("find", "查找文字或正则表达式", String::new()),
            ("replace", "替换为", String::new()),
            ("value", "输入内容", String::new()),
            ("jump", "行:列、百分比或 @字节", String::new()),
            // Zoom and folder commands also work outside the settings tab.
            ("font_size", "字号", cfg.font_size.to_string()),
            ("root", "默认笔记目录", cfg.root.display().to_string()),
        ];
        if settings {
            defs.extend([
                ("lineheight", "1.5", cfg.display.line_height.to_string()),
                ("ruler", "0", cfg.display.ruler.to_string()),
                ("keyword", "默认", cfg.display.colors[0].clone()),
                ("string", "默认", cfg.display.colors[1].clone()),
                ("comment", "默认", cfg.display.colors[2].clone()),
                ("folder", "日期目录，留空可关闭", cfg.folder.clone()),
                ("pattern", "%Y%m%d-%H%M%S-{id}", cfg.pattern.clone()),
                ("delay", "自动保存间隔（毫秒）", cfg.autosave_ms.to_string()),
                ("combo_filter", "搜索字体…", String::new()),
                ("indent", "缩进", cfg.indent.to_string()),
                ("shortcut_search", "搜索命令或快捷键", String::new()),
                (
                    "endpoint",
                    "OpenAI 兼容地址或本机 Ollama",
                    cfg.endpoint.clone(),
                ),
                ("model", "模型名称", cfg.model.clone()),
                ("api_key", "留空沿用已保存密钥", String::new()),
                ("server", "https://…", cfg.dav.server.clone()),
                ("username", "用户名", cfg.dav.username.clone()),
                ("password", "密码或应用专用密码", String::new()),
                ("directory", "远端目录", cfg.dav.directory.clone()),
                ("device", "设备名", cfg.dav.device.clone()),
                ("exclude", "忽略路径，以分号分隔", cfg.dav.exclude.join(";")),
                ("format_search", "搜索扩展名，例如 .md", String::new()),
                ("format_custom", "添加扩展名，例如 .log2", String::new()),
            ]);
        }
        for (key, hint, value) in defs {
            let hint = crate::i18n::tr(hint);
            if let Some(field) = self.fields.get(key) {
                field.update(c, |e, c| e.set_placeholder(hint, w, c));
                continue;
            }
            let field = c.new(|c| {
                InputState::new(w, c)
                    .placeholder(hint)
                    .masked(matches!(key, "password" | "api_key"))
                    .default_value(value)
            });
            c.subscribe_in(&field, w, move |d, _, ev: &InputEvent, w, c| match ev {
                InputEvent::Change => {
                    if key == "command" && d.panel == Panel::Commands {
                        d.menu_branch.clear();
                        d.popup_cursor = Some(0);
                        d.presentation.commands.scroll_to_item(0);
                    }
                    if key == "tabs" && d.panel == Panel::Tabs {
                        d.popup_cursor = Some(0);
                        d.presentation.commands.scroll_to_item(0);
                    }
                    if key == "library" {
                        d.filter_notes(c);
                    }
                    if key == "combo_filter"
                        && let Some(combo) = d.combo_box.as_mut()
                    {
                        combo.cursor = 0;
                        combo.reset_scroll();
                    }
                    if matches!(
                        key,
                        "server" | "username" | "password" | "directory" | "exclude" | "device"
                    ) {
                        d.network.preview = None;
                    }
                    c.notify();
                }
                InputEvent::PressEnter { shift, .. } => {
                    let cmd = match key {
                        // Menu navigation, including Enter, is handled in menu_key.
                        "command" | "tabs" | "combo_filter" => None,
                        "value" => d.pop.clone(),
                        "find" => Some(Cmd::Next(*shift)),
                        "replace" => Some(Cmd::Replace(false)),
                        "jump" => Some(Cmd::Jump),
                        "library" => d.notes.first().map(|n| Cmd::OpenPath(n.path.clone())),
                        "format_custom" => Some(Cmd::AddCustomFormat),
                        _ => None,
                    };
                    if let Some(cmd) = cmd {
                        d.run(cmd, w, c);
                    }
                }
                InputEvent::Focus | InputEvent::Blur => c.notify(),
            })
            .detach();
            self.fields.insert(key, field);
        }
    }
    pub fn field(&self, name: &str, c: &App) -> String {
        if name == "instruction" {
            return self
                .assistant
                .input
                .as_ref()
                .map(|input| input.read(c).value().to_string())
                .unwrap_or_default();
        }
        self.fields
            .get(name)
            .map(|f| f.read(c).value().to_string())
            .unwrap_or_default()
    }
    pub fn put(&self, name: &str, value: impl Into<SharedString>, w: &mut Window, c: &mut App) {
        if name == "instruction" {
            if let Some(input) = &self.assistant.input {
                input.update(c, |f, c| f.set_value(value.into(), w, c));
            }
            return;
        }
        self.fields[name].update(c, |f, c| f.set_value(value.into(), w, c));
    }
    pub fn focus_field(&self, name: &str, w: &mut Window, c: &mut App) {
        if name == "instruction" {
            if let Some(input) = &self.assistant.input {
                input.update(c, |f, c| f.focus(w, c));
            }
            return;
        }
        self.fields[name].update(c, |f, c| {
            let hex = self.tabs.get(self.active).is_some_and(crate::app::Tab::hex);
            let hint = match (name, hex) {
                ("find", true) => Some("查找十六进制字节或 UTF-8 文本"),
                ("find", false) => Some("查找文字或正则表达式"),
                ("jump", true) => Some("字节偏移量或百分比"),
                ("jump", false) => Some("行:列、百分比或 @字节"),
                _ => None,
            };
            if let Some(hint) = hint {
                f.set_placeholder(crate::i18n::tr(hint), w, c);
            }
            f.focus(w, c);
            f.select_all(w, c);
        });
    }
    pub fn preferences(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.ensure_settings_fields(w, c);
        let cfg = &mut self.cfg.clone();
        cfg.root =
            crate::platform::normalize_path(std::path::Path::new(self.field("root", c).trim()));
        ensure!(cfg.root.is_absolute(), "请选择笔记文件夹的绝对路径");
        cfg.pattern = self.field("pattern", c);
        cfg.folder = self.field("folder", c);
        ensure!(!cfg.pattern.trim().is_empty(), "文件名规则不能为空");
        cfg.autosave_ms = self
            .field("delay", c)
            .trim()
            .parse::<u64>()?
            .clamp(200, 10000);
        cfg.font_size = self
            .field("font_size", c)
            .trim()
            .parse::<f32>()?
            .clamp(10., 48.);
        ensure!(cfg.font_size.is_finite(), "无效字号");
        cfg.indent = self
            .field("indent", c)
            .trim()
            .parse::<usize>()?
            .clamp(1, 16);
        cfg.display.line_height = self
            .field("lineheight", c)
            .trim()
            .parse::<f32>()?
            .clamp(1., 3.);
        ensure!(cfg.display.line_height.is_finite(), "行距无效");
        cfg.display.ruler = self.field("ruler", c).trim().parse::<usize>()?.min(500);
        for (value, field) in cfg
            .display
            .colors
            .iter_mut()
            .zip(["keyword", "string", "comment"])
        {
            *value = self.field(field, c).trim().to_owned();
            let code = value.trim_start_matches('#');
            ensure!(
                value.is_empty() || code.len() == 6 && code.bytes().all(|n| n.is_ascii_hexdigit()),
                "请填写六位十六进制颜色或留空"
            );
        }
        let cfg = cfg.clone();
        if self.cfg.root != cfg.root {
            ensure!(
                !self.network.busy && !self.tabs.iter().any(|t| t.saving),
                "有同步或保存正在进行"
            );
            self.ask(
                "更改默认文件夹只影响新笔记。WebDAV 会停用，重新预览并确认后才会继续。是否更改？",
                w,
                c,
                move |d, w, c| d.finish_apply(cfg, true, w, c),
            );
            return Ok(());
        }
        self.finish_apply(cfg, false, w, c)
    }
    fn finish_apply(
        &mut self,
        mut cfg: crate::app::Settings,
        change_root: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        if change_root {
            ensure!(
                !self.network.busy && !self.tabs.iter().any(|t| t.saving),
                "有同步或保存正在进行"
            );
            let store = self.store.with_root(&cfg.root)?;
            std::fs::create_dir_all(store.root())?;
            self.store = store;
            cfg.sync = false;
            self.network = Network::default();
        }
        self.cfg = cfg;
        self.theme(w, c);
        for t in &self.tabs {
            t.editor.update(c, |e, c| {
                e.set_tab_size(
                    component::input::TabSize {
                        tab_size: self.cfg.indent,
                        hard_tabs: false,
                    },
                    c,
                )
            });
        }
        self.announce("设置已更新");
        self.save_cfg();
        Ok(())
    }
    pub fn save_ai(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.ensure_settings_fields(w, c);
        let url = self
            .field("endpoint", c)
            .trim()
            .trim_end_matches('/')
            .to_owned();
        check_host(&url)?;
        let model = self.field("model", c).trim().to_owned();
        ensure!(!model.is_empty() && model.len() <= 256, "请填写模型名称");
        let key = self.field("api_key", c);
        if !key.is_empty() {
            platform::set_secret(&credential("AI", &url, ""), &key)?;
        }
        if url != self.cfg.endpoint || model != self.cfg.model || !key.is_empty() {
            self.reset_ai();
        }
        self.cfg.ai_provider = crate::app::AiProvider::Custom;
        self.cfg.endpoint = url;
        self.cfg.model = model;
        self.cfg.ai = true;
        self.put("api_key", "", w, c);
        self.announce("AI 已启用，右键快捷操作会直接替换选区");
        self.save_cfg();
        Ok(())
    }
    pub fn save_dav(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.ensure_settings_fields(w, c);
        ensure!(!self.network.busy, "请等待当前操作结束");
        let mut cfg = self.cfg.dav.clone();
        cfg.server = self
            .field("server", c)
            .trim()
            .trim_end_matches('/')
            .to_owned();
        check_host(&cfg.server)?;
        cfg.username = self.field("username", c);
        cfg.directory = self.field("directory", c).trim_matches('/').to_string();
        ensure!(!cfg.directory.is_empty(), "请指定 FlashNote 独占的远端目录");
        cfg.device = self.field("device", c);
        cfg.exclude = self
            .field("exclude", c)
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        let password = self.field("password", c);
        if serde_json::to_string(&cfg)? != serde_json::to_string(&self.cfg.dav)?
            || !password.is_empty()
        {
            self.cfg.sync = false;
            self.cfg.paused = false;
            self.network = Network::default();
        }
        if !password.is_empty() {
            platform::set_secret(&credential("WebDAV", &cfg.server, &cfg.username), &password)?;
        }
        self.put("password", "", w, c);
        self.cfg.dav = cfg;
        self.save_cfg();
        Ok(())
    }
    pub fn forget_secret(&mut self, ai: bool) -> Result<()> {
        if ai {
            if self.using_piccc() {
                self.piccc_logout();
                return Ok(());
            }
            self.cfg.ai = false;
            self.reset_ai();
            platform::set_secret(&credential("AI", &self.cfg.endpoint, ""), "")?;
        } else {
            self.network.cancel.store(true, Ordering::Release);
            self.cfg.sync = false;
            self.network.preview = None;
            platform::set_secret(
                &credential("WebDAV", &self.cfg.dav.server, &self.cfg.dav.username),
                "",
            )?;
        }
        self.announce("已断开连接，已保留文件");
        self.save_cfg();
        Ok(())
    }
    pub fn test_dav(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.save_dav(w, c)?;
        let cfg = self.cfg.dav.clone();
        let password = platform::get_secret(&credential("WebDAV", &cfg.server, &cfg.username))
            .unwrap_or_default();
        self.network.busy = true;
        self.info("正在测试 WebDAV 连接与兼容能力…");
        self.work(
            move || Ok(flash_sync::test_connection(&cfg, &password)),
            |d, r, _, _| {
                d.network.busy = false;
                match r {
                    Ok(caps) => {
                        let summary = crate::i18n::tr(caps.summary());
                        d.network.capabilities = Some(caps);
                        d.network.validated = true;
                        d.announce(format!(
                            "{}（{summary}）",
                            crate::i18n::tr("WebDAV 连接测试通过")
                        ));
                    }
                    Err(e) => {
                        d.network.validated = false;
                        d.warn(format!("{e:#}"));
                    }
                }
            },
        );
        Ok(())
    }
    pub fn auto_sync(&mut self, c: &mut Context<Self>) {
        if self.cfg.sync
            && !self.cfg.paused
            && self.cfg.dav.sync_interval_secs > 0
            && !self.network.busy
            && self.network.due <= Instant::now()
        {
            if let Err(e) = self.sync(false, None, false, c) {
                self.network.due =
                    Instant::now() + Duration::from_secs(self.cfg.dav.sync_interval_secs.max(15));
                self.warn(e);
            }
            c.notify();
        }
    }
    pub fn sync(
        &mut self,
        preview: bool,
        resolve: Option<(String, flash_sync::Resolution)>,
        deletes: bool,
        c: &App,
    ) -> Result<()> {
        ensure!(!self.network.busy, "正在同步");
        ensure!(
            self.cfg.sync && !self.cfg.paused || preview,
            "请先预览并启用 WebDAV"
        );
        let store = self.store.clone();
        let cfg = self.cfg.dav.clone();
        let password = platform::get_secret(&credential("WebDAV", &cfg.server, &cfg.username))
            .unwrap_or_default();
        let dirty = self
            .tabs
            .iter()
            .filter(|t| t.saving || t.dirty || t.editor.read(c).is_composing())
            .filter_map(|t| t.s.path.clone())
            .collect();
        let network = &mut self.network;
        network.busy = true;
        network.updated = false;
        network.cancel = Arc::default();
        network.progress = Some(crate::i18n::tr("正在连接 WebDAV…"));
        let cancel = network.cancel.clone();
        network.status = if preview {
            "准备预览"
        } else {
            "正在同步"
        }
        .into();
        let sender = self.sender.clone();
        let throttle = std::sync::Mutex::new((Option::<flash_sync::Phase>::None, Instant::now()));
        let progress_cb: Arc<dyn Fn(flash_sync::Progress) + Send + Sync> = Arc::new(move |p| {
            let should_send = if let Ok(mut guard) = throttle.lock() {
                let changed_phase = guard.0 != Some(p.phase);
                let elapsed = guard.1.elapsed() >= Duration::from_millis(100);
                if changed_phase || elapsed || (p.total > 0 && p.done >= p.total) {
                    *guard = (Some(p.phase), Instant::now());
                    true
                } else {
                    false
                }
            } else {
                true
            };
            if !should_send {
                return;
            }
            let text = match p.phase {
                flash_sync::Phase::Connecting => crate::i18n::tr("正在连接 WebDAV…"),
                flash_sync::Phase::Scanning => crate::i18n::tr("正在扫描远端目录…"),
                flash_sync::Phase::Transferring => {
                    if p.current.is_empty() {
                        format!("{} ({}/{})", crate::i18n::tr("正在同步"), p.done, p.total)
                    } else {
                        format!(
                            "{} ({}/{}) · {}",
                            crate::i18n::tr("正在同步"),
                            p.done,
                            p.total,
                            p.current
                        )
                    }
                }
                flash_sync::Phase::Committing => crate::i18n::tr("正在写入同步索引…"),
            };
            sender.post(move |d, _, c| {
                if d.network.busy {
                    d.network.progress = Some(text);
                    c.notify();
                }
            });
        });
        let config = serde_json::to_string(&cfg)?;
        self.work(
            move || {
                Ok(remote::sync(
                    store,
                    cfg,
                    password,
                    dirty,
                    preview,
                    cancel,
                    resolve,
                    deletes,
                    Some(progress_cb),
                ))
            },
            move |d, result, w, c| {
                let n = &mut d.network;
                n.busy = false;
                n.progress = None;
                let interval = Duration::from_secs(d.cfg.dav.sync_interval_secs.max(15));
                if n.cancel.load(Ordering::Acquire) {
                    n.status = "已取消".into();
                    n.due = Instant::now() + interval;
                    return;
                }
                let report = match result {
                    Ok(v) => v,
                    Err(e) => {
                        n.failures += 1;
                        n.due = Instant::now() + flash_sync::retry_delay(n.failures);
                        n.status = "同步失败".into();
                        d.warn(format!("{e:#}"));
                        return;
                    }
                };
                if let Some(caps) = report.capabilities.clone() {
                    n.capabilities = Some(caps);
                }
                use flash_sync::Kind::*;
                let errors = report.items.iter().any(|i| i.kind == Error);
                let conflicts = report.items.iter().any(|i| i.kind == Conflict);
                n.failures = if errors { n.failures + 1 } else { 0 };
                if !preview && !errors {
                    n.last_sync = Some(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs() as i64,
                    );
                }
                if !n.updated {
                    n.due = Instant::now()
                        + if errors {
                            flash_sync::retry_delay(n.failures)
                        } else {
                            interval
                        };
                }
                n.status = if preview {
                    "已生成预览".into()
                } else if errors {
                    "部分失败".into()
                } else if conflicts {
                    "同步冲突".into()
                } else if report.deletes_pending > 0 {
                    "待确认批量删除".into()
                } else if report.pending > 0 {
                    format!("{} 项待同步", report.pending)
                } else if n.updated {
                    "等待同步".into()
                } else {
                    "已同步".into()
                };
                if preview && !errors {
                    n.preview = Some(config);
                }
                let report_warning = errors || conflicts || report.deletes_pending > 0;
                let new_warning = report_warning
                    && (n.report.deletes_pending != report.deletes_pending
                        || n.report
                            .items
                            .iter()
                            .filter(|item| matches!(item.kind, Conflict | Error))
                            .map(|item| (&item.id, &item.kind))
                            .ne(report
                                .items
                                .iter()
                                .filter(|item| matches!(item.kind, Conflict | Error))
                                .map(|item| (&item.id, &item.kind))));
                n.report = report.clone();
                if new_warning {
                    d.warn(d.network.status.clone());
                }
                if !preview {
                    d.refresh();
                    for item in report.items {
                        if !matches!(item.kind, DeleteLocal | Download) {
                            continue;
                        }
                        let path = d.store.root().join(item.path);
                        if let Some(i) = d.tabs.iter().position(|t| {
                            t.doc.as_ref().and_then(|doc| doc.id.as_ref()) == Some(&item.id)
                                || t.path() == Some(&path)
                        }) {
                            let t = &mut d.tabs[i];
                            if t.dirty
                                || t.saving
                                || item.kind == DeleteLocal
                                || t.editor.read(c).is_composing()
                            {
                                t.external_change = true;
                                t.error = Some("远端内容已变更，请先比较或另存副本".to_string());
                            } else {
                                t.s.path = Some(path);
                                d.reload(i, None, false, w, c);
                            }
                        }
                    }
                }
            },
        );
        Ok(())
    }
    pub fn refresh_integration(&mut self) {
        self.work(
            || Ok(flash_windows::status()),
            |d, status, _, c| {
                d.sync_integration(status);
                c.notify();
            },
        );
    }
    pub(crate) fn sync_integration(&mut self, status: flash_windows::Status) {
        if !self.format_dirty {
            self.format_draft = status
                .formats
                .iter()
                .filter(|f| f.registered)
                .map(|f| f.extension.clone())
                .collect();
            self.format_custom_draft = status
                .formats
                .iter()
                .filter(|f| f.group == flash_windows::FormatGroup::Custom)
                .map(|f| f.extension.clone())
                .collect();
        }
        self.integration = status;
    }
    pub fn run_windows_action(&mut self, action: fn() -> std::result::Result<(), String>) {
        self.work(
            move || Ok(action()),
            |d, res, _, _| {
                if let Err(e) = res {
                    d.warn(e);
                }
            },
        );
    }
    pub fn apply_portable_formats(&mut self) {
        let extensions: Vec<String> = self.format_draft.iter().cloned().collect();
        self.work(
            move || {
                let res = flash_windows::apply_associations(&extensions);
                Ok((flash_windows::status(), res))
            },
            |d, (status, res), _, c| {
                match res {
                    Ok(()) => {
                        d.format_dirty = false;
                        d.sync_integration(status);
                        d.announce("已更新关联格式，可在 Windows 默认应用中设为默认");
                    }
                    Err(e) => {
                        d.integration = status;
                        d.warn(e);
                    }
                }
                c.notify();
            },
        );
    }
    pub fn clear_portable_formats(&mut self) {
        self.work(
            || {
                let res = flash_windows::clear_associations();
                Ok((flash_windows::status(), res))
            },
            |d, (status, res), _, c| {
                match res {
                    Ok(()) => {
                        d.format_dirty = false;
                        d.format_custom_draft.clear();
                        d.sync_integration(status);
                        d.announce("已清除全部本机关联");
                    }
                    Err(e) => {
                        d.integration = status;
                        d.warn(e);
                    }
                }
                c.notify();
            },
        );
    }
    pub fn refresh_startup(&mut self) {
        self.work(
            || Ok(flash_windows::startup_status()),
            |d, res, _, c| {
                match res {
                    Ok(state) => d.startup = Some(state),
                    Err(e) => d.warn(e),
                }
                c.notify();
            },
        );
    }
    pub fn apply_startup(&mut self, enabled: bool) {
        if self.startup_busy {
            return;
        }
        self.startup_busy = true;
        self.work(
            move || Ok(flash_windows::set_startup(enabled)),
            |d, res, _, c| {
                d.startup_busy = false;
                match res {
                    Ok(state) => {
                        match &state {
                            flash_windows::StartupState::Enabled
                            | flash_windows::StartupState::EnabledByPolicy => {
                                d.announce("已开启开机静默启动");
                            }
                            flash_windows::StartupState::Disabled => {
                                d.announce("已关闭开机静默启动");
                            }
                            flash_windows::StartupState::DisabledByUser => {
                                d.warn("已在 Windows 启动设置中禁用，请前往系统设置重新开启");
                            }
                            flash_windows::StartupState::DisabledByPolicy => {
                                d.warn("受系统策略限制，无法修改开机启动设置");
                            }
                            flash_windows::StartupState::OtherPath(_) => {}
                        }
                        d.startup = Some(state);
                    }
                    Err(e) => d.warn(e),
                }
                c.notify();
            },
        );
    }

    pub fn ai_apply(&mut self, append: bool, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let a = &self.assistant;
        ensure!(!a.busy && !a.result.is_empty(), "请等待生成内容");
        let t = self.tab();
        ensure!(
            a.key == t.s.key && a.rev == t.revision && !a.detached,
            "原文已发生变化，请重新选择后生成，或复制到新笔记"
        );
        ensure!(
            t.writable() && !t.light(c),
            "文件只读或较大，请复制到新笔记"
        );
        let (r, content) = if append {
            chat::below(&t.text(c), a.selection.clone(), &a.result)
        } else {
            (a.selection.clone(), a.result.clone())
        };
        if let Some(doc) = &t.doc {
            self.store.snapshot(doc, &t.text(c), "AI 修改前")?;
        }
        self.commit(r, content, w, c)?;
        self.dismiss(w, c);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::check_host;

    #[test]
    fn check_host_allows_local_and_private_http_only() {
        for ok in [
            "http://192.168.31.200:5005",
            "http://10.0.0.2:5005",
            "http://172.16.0.1:8080",
            "http://100.64.0.1:5005",
            "http://nas.local:5005",
            "http://[fd00::1]:5005",
            "http://localhost:11434/v1",
            "http://127.0.0.1:11434/v1",
            "https://dav.example.org/user/",
        ] {
            assert!(check_host(ok).is_ok(), "expected ok for {ok}");
        }
        for bad in [
            "http://example.org",
            "http://8.8.8.8:5005",
            "http://100.128.0.1:5005",
            "https://u:p@example.org/",
            "https://example.org/?token=1",
        ] {
            assert!(check_host(bad).is_err(), "expected err for {bad}");
        }
    }
}
