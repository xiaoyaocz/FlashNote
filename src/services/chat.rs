use super::*;
use crate::remote::agent::{
    self, ContextScope, DocMeta, Event, HighlightProposal, MAX_DOCUMENT, MAX_REF_BYTES,
    MAX_REFERENCES, ReferenceDoc, ReferenceKind, Reply, Request, TraceItem, Turn, line_at_offset,
};
use gpui_kit::component::input::TextareaState;
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

mod apply;
mod archive;
mod sessions;
pub(super) use apply::below;
pub use apply::{ChangeCard, ChangeState, NoteCard};
pub use sessions::ChatQueue;

const HISTORY_BYTES: usize = 128 * 1024;
const HISTORY_TURNS: usize = 24;
const MAX_PROMPT: usize = 16 * 1024;
const MAX_LIVE_THINKING: usize = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatRefKind {
    Tab(String),
    Note(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRef {
    pub id: String,
    pub title: String,
    pub kind: ChatRefKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveStep {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub detail: String,
    pub done: bool,
    pub ok: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveItem {
    Thinking(String),
    Tool(LiveStep),
}

// GPUI polls a single bounded mailbox. Never queue one UI closure per token.
#[derive(Default)]
struct Stream {
    thinking: String,
    text: String,
    steps: Vec<LiveStep>,
    timeline: Vec<LiveItem>,
    thinking_started: Option<Instant>,
    thinking_ended: Option<Instant>,
    tools_fallback: bool,
    needs_break: bool,
    dirty: bool,
}

impl Stream {
    fn elapsed_thinking_ms(&self) -> u64 {
        match (self.thinking_started, self.thinking_ended) {
            (Some(start), Some(end)) => end.saturating_duration_since(start).as_millis() as u64,
            (Some(start), None) => start.elapsed().as_millis() as u64,
            _ => 0,
        }
    }

    fn push(&mut self, event: Event) {
        match event {
            Event::Thinking(delta) => {
                if !delta.is_empty() {
                    self.thinking_started.get_or_insert_with(Instant::now);
                    self.thinking_ended = None;
                }
                if self.thinking.len() < MAX_LIVE_THINKING {
                    let room = MAX_LIVE_THINKING - self.thinking.len();
                    let cut = delta.floor_char_boundary(room.min(delta.len()));
                    let slice = &delta[..cut];
                    self.thinking.push_str(slice);
                    if !slice.is_empty() {
                        if let Some(LiveItem::Thinking(buf)) = self.timeline.last_mut() {
                            buf.push_str(slice);
                        } else {
                            self.timeline.push(LiveItem::Thinking(slice.to_owned()));
                        }
                    }
                }
            }
            Event::Delta(delta) => {
                if !delta.trim().is_empty()
                    && self.thinking_started.is_some()
                    && self.thinking_ended.is_none()
                {
                    self.thinking_ended = Some(Instant::now());
                }
                if self.needs_break && !self.text.is_empty() && !delta.is_empty() {
                    self.text.push_str("\n\n");
                }
                self.needs_break = false;
                if self.text.len() < HISTORY_BYTES {
                    let room = HISTORY_BYTES - self.text.len();
                    let cut = delta.floor_char_boundary(room.min(delta.len()));
                    self.text.push_str(&delta[..cut]);
                }
            }
            Event::ToolStart { id, name, summary } => {
                self.thinking_started.get_or_insert_with(Instant::now);
                self.thinking_ended = None;
                if !self.text.is_empty() {
                    self.needs_break = true;
                }
                let step = LiveStep {
                    id,
                    name,
                    summary,
                    detail: String::new(),
                    done: false,
                    ok: true,
                };
                self.steps.push(step.clone());
                self.timeline.push(LiveItem::Tool(step));
            }
            Event::ToolDone {
                id,
                name,
                ok,
                summary,
                detail,
            } => {
                if let Some(step) = self.steps.iter_mut().rev().find(|s| s.id == id && !s.done) {
                    step.summary.clone_from(&summary);
                    step.detail.clone_from(&detail);
                    step.done = true;
                    step.ok = ok;
                } else {
                    self.steps.push(LiveStep {
                        id: id.clone(),
                        name: name.clone(),
                        summary: summary.clone(),
                        detail: detail.clone(),
                        done: true,
                        ok,
                    });
                }
                if let Some(LiveItem::Tool(step)) = self
                    .timeline
                    .iter_mut()
                    .rev()
                    .find(|item| matches!(item, LiveItem::Tool(s) if s.id == id && !s.done))
                {
                    step.summary = summary;
                    step.detail = detail;
                    step.done = true;
                    step.ok = ok;
                } else {
                    self.timeline.push(LiveItem::Tool(LiveStep {
                        id,
                        name,
                        summary,
                        detail,
                        done: true,
                        ok,
                    }));
                }
            }
            Event::Notice => {
                self.tools_fallback = true;
            }
        }
        self.dirty = true;
    }
}

#[derive(Default)]
pub struct Assistant {
    pub busy: bool,
    pub browsing: bool,
    pub deleting: Option<usize>,
    pub loading: bool,
    pub detached: bool,
    instance: Arc<()>,
    saved: archive::Archive,
    scope_key: String,
    archive_error: bool,
    pub cancel: Arc<AtomicBool>,
    pub result: String,
    pub original: Arc<str>,
    pub source_chars: usize,
    pub key: String,
    pub selection: Range<usize>,
    pub rev: u64,
    pub instruction: String,
    pub entire: bool,
    pub scope: ContextScope,
    pub doc_title: String,
    pub doc_lang: String,
    pub doc_lines: usize,
    pub paged_notice: Option<String>,
    pub history: Vec<Turn>,
    pub scroll: Option<ScrollHandle>,
    pub trimmed: bool,
    pub usage: String,
    pub error: String,
    pub diff: Option<String>,
    pub input: Option<Entity<TextareaState>>,
    pub live_thinking: String,
    pub live_steps: Vec<LiveStep>,
    pub live_timeline: Vec<LiveItem>,
    pub live_thinking_started: Option<Instant>,
    pub live_thinking_ms: u64,
    pub active_change: Option<ChangeCard>,
    pub pending_notes: Vec<NoteCard>,
    pub active_highlight: Option<HighlightProposal>,
    pub refs: Vec<ChatRef>,
    pub thinking_open: HashSet<usize>,
    pub timeline_override: HashMap<usize, bool>,
    pub step_open: HashSet<(usize, usize)>,
    pub tools_fallback: bool,
    pub hit_step_limit: bool,
    pub stopped: bool,
    stream: Option<Arc<Mutex<Stream>>>,
}

impl Assistant {
    pub const MAX_SOURCE: usize = 512 * 1024;
    pub const MAX_DOCUMENT: usize = MAX_DOCUMENT;

    fn follow_stream(&self) {
        if let Some(s) = &self.scroll
            && s.max_offset().y + s.offset().y < px(42.)
        {
            s.scroll_to_bottom();
        }
    }

    pub fn active_turn_idx(&self) -> usize {
        let skip = usize::from(
            !self.busy
                && !self.stopped
                && self.error.is_empty()
                && (!self.result.is_empty() || self.active_change.is_some())
                && !self.history.is_empty(),
        );
        self.history.len().saturating_sub(skip)
    }

    pub fn timeline_open(&self, idx: usize) -> bool {
        if let Some(&forced) = self.timeline_override.get(&idx) {
            return forced;
        }
        idx == self.active_turn_idx()
            && self.result.is_empty()
            && (self.busy || self.stopped || !self.error.is_empty())
    }

    pub fn toggle_timeline(&mut self, idx: usize) {
        let next = !self.timeline_open(idx);
        self.timeline_override.insert(idx, next);
        if next {
            self.thinking_open.insert(idx);
        } else {
            self.thinking_open.remove(&idx);
        }
    }

    /// Stop generation while preserving any content and steps already received.
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(s) = self.stream.take()
            && let Ok(s) = s.try_lock()
        {
            if !s.text.is_empty() {
                self.result.clone_from(&s.text);
            }
            if !s.thinking.is_empty() {
                self.live_thinking.clone_from(&s.thinking);
            }
            if !s.steps.is_empty() {
                self.live_steps.clone_from(&s.steps);
            }
            if !s.timeline.is_empty() {
                self.live_timeline.clone_from(&s.timeline);
            }
            let elapsed = s.elapsed_thinking_ms();
            if elapsed > 0 {
                self.live_thinking_ms = elapsed;
            }
            self.tools_fallback |= s.tools_fallback;
        }
        if self.live_thinking_ms == 0
            && let Some(start) = self.live_thinking_started
        {
            self.live_thinking_ms = start.elapsed().as_millis() as u64;
        }
        self.live_thinking_started = None;
        if self.busy {
            self.busy = false;
            self.stopped = true;
            if self.result.is_empty()
                && self.live_steps.is_empty()
                && self.live_thinking.is_empty()
                && self.live_timeline.is_empty()
            {
                self.error = crate::i18n::tr("生成已停止");
            }
        }
    }

    fn finish(&mut self, reply: Reply) {
        self.follow_stream();
        self.stream = None;
        self.busy = false;
        self.stopped = false;
        let final_ms = if reply.thinking_ms > 0 {
            reply.thinking_ms
        } else if let Some(start) = self.live_thinking_started {
            start.elapsed().as_millis() as u64
        } else {
            self.live_thinking_ms
        };
        self.live_thinking_ms = final_ms;
        self.live_thinking_started = None;
        self.result = reply.answer;
        self.live_thinking = reply.thinking;
        self.live_steps = reply
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| LiveStep {
                id: format!("step_{i}"),
                name: s.name.clone(),
                summary: s.summary.clone(),
                detail: s.detail.clone(),
                done: true,
                ok: s.ok,
            })
            .collect();
        self.live_timeline = if !reply.timeline.is_empty() {
            reply
                .timeline
                .iter()
                .enumerate()
                .map(|(i, item)| match item {
                    TraceItem::Thinking(t) => LiveItem::Thinking(t.clone()),
                    TraceItem::Tool(s) => LiveItem::Tool(LiveStep {
                        id: format!("step_{i}"),
                        name: s.name.clone(),
                        summary: s.summary.clone(),
                        detail: s.detail.clone(),
                        done: true,
                        ok: s.ok,
                    }),
                })
                .collect()
        } else {
            let mut items = Vec::new();
            if !self.live_thinking.is_empty() {
                items.push(LiveItem::Thinking(self.live_thinking.clone()));
            }
            for step in &self.live_steps {
                items.push(LiveItem::Tool(step.clone()));
            }
            items
        };
        self.tools_fallback = reply.tools_fallback;
        self.hit_step_limit = reply.hit_step_limit;
        let changeset_summary = reply.changeset.as_ref().map(|c| c.summary.clone());
        self.archive_turn(&reply.steps, changeset_summary.clone());
        if !reply.steps.is_empty() {
            self.usage = format!("{} × {}  ", crate::i18n::tr("工具调用"), reply.steps.len());
        }
        if reply.prompt_tokens > 0 {
            self.usage.push_str(&format!(
                "↑ {}  ↓ {}",
                reply.prompt_tokens, reply.completion_tokens
            ));
            if reply.cache_reported {
                self.usage.push_str(&format!(
                    "  ·  {} {}/{}",
                    crate::i18n::tr("缓存命中"),
                    reply.cached_tokens,
                    reply.prompt_tokens
                ));
            }
        }
        let oversized = self.result.len() + self.instruction.len() > HISTORY_BYTES;
        self.trimmed |= oversized;
        if let Some(stored) = self.saved.sessions.first().and_then(|s| s.turns.last()) {
            self.history.push(Turn {
                user: stored.user.clone(),
                assistant: stored.assistant.clone(),
                thinking: self.live_thinking.clone(),
                thinking_ms: final_ms,
                steps: reply.steps,
                timeline: reply.timeline,
                changeset_summary,
                trace: if oversized {
                    Default::default()
                } else {
                    reply.trace
                },
            });
        }
        let mut bytes = self.history.iter().map(Turn::bytes).sum::<usize>();
        for turn in &mut self.history {
            if bytes <= HISTORY_BYTES {
                break;
            }
            let size = turn.bytes();
            turn.trace = Default::default();
            bytes -= size - turn.bytes();
        }
        while self.history.len() > HISTORY_TURNS || bytes > HISTORY_BYTES {
            bytes -= self.history.remove(0).bytes();
            self.trimmed = true;
        }
    }

    pub fn copyable(&self) -> &str {
        &self.result
    }

    pub fn toggle_active_diff(&mut self) {
        if let Some(card) = &mut self.active_change {
            card.expanded = !card.expanded;
        }
    }

    pub fn toggle_diff(&mut self) {
        if self.diff.take().is_some()
            || self.busy
            || self.original.len() + self.result.len() > 32768
        {
            return;
        }
        self.diff = Some(
            similar::TextDiff::configure()
                .timeout(Duration::from_millis(12))
                .diff_lines(self.original.as_ref(), self.result.as_str())
                .unified_diff()
                .header(&crate::i18n::tr("原文"), &crate::i18n::tr("建议"))
                .to_string(),
        );
    }

    fn output(&self) -> &str {
        self.diff.as_deref().unwrap_or(&self.result)
    }

    pub fn visible_answer(&self) -> &str {
        self.output()
    }
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        memchr::memchr_iter(b'\n', text.as_bytes()).count() + usize::from(!text.ends_with('\n'))
    }
}

impl Desk {
    pub fn reset_ai(&mut self) {
        for t in &mut self.tabs {
            t.quick_ai = None;
        }
        self.assistant.stop();
        self.assistant = Assistant::default();
        for mut chat in self.chats.drain(..) {
            chat.stop();
        }
        if self.panel == Panel::AI {
            self.panel = Panel::None;
        }
    }

    pub fn forget_chat(&mut self, key: &str) {
        if self.assistant.key == key {
            self.assistant.stop();
            self.assistant = Assistant::default();
            if self.panel == Panel::AI {
                self.panel = Panel::None;
            }
        }
        if let Some(i) = self.chats.iter().position(|a| a.key == key) {
            self.chats.remove(i).unwrap().stop();
        }
    }

    fn capture_tab_meta(
        &self,
        scope: ContextScope,
        c: &App,
    ) -> Result<(String, Range<usize>, Option<String>)> {
        let t = self.tab();
        let e = t.editor.read(c);
        if let Some(reader) = &t.big {
            let notice = Some(format!(
                "大文件只读模式：当前仅提供已加载页面（字节 {}–{} / {}），如需排查其他段落请先在编辑器中跳转或搜索。",
                reader.page.start, reader.page.end, reader.page.len
            ));
            match scope {
                ContextScope::None => return Ok((String::new(), 0..0, notice)),
                ContextScope::Selection => {
                    let sel = e.selected_range();
                    let text = t.selection(c);
                    ensure!(
                        text.len() <= Assistant::MAX_SOURCE,
                        "请缩小要发送的文本范围"
                    );
                    return Ok((text, sel, notice));
                }
                ContextScope::Document => {
                    let text = reader.page.text.clone();
                    return Ok((text, 0..0, notice));
                }
            }
        }
        match scope {
            ContextScope::None => Ok((String::new(), 0..0, None)),
            ContextScope::Selection => {
                ensure!(e.selections().len() == 1, "请先选择一段文字");
                let range = e.selected_range();
                ensure!(
                    range.len() <= Assistant::MAX_SOURCE,
                    "请缩小要发送的文本范围"
                );
                Ok((t.selection(c), range, None))
            }
            ContextScope::Document => {
                let text = t.text(c);
                ensure!(
                    text.len() <= Assistant::MAX_DOCUMENT,
                    "文档超过 2 MiB，请先选中部分内容"
                );
                let range = if e.selections().len() == 1 {
                    e.selected_range()
                } else {
                    0..0
                };
                Ok((text, range, None))
            }
        }
    }

    fn attach_scope(&mut self, scope: ContextScope, c: &App) -> Result<()> {
        let t = self.tab();
        let (text, range, paged_notice) = self.capture_tab_meta(scope, c)?;
        let title = if let Some(name) = t.path().and_then(|p| p.file_name()) {
            name.to_string_lossy().into_owned()
        } else if scope == ContextScope::Selection {
            "选区".into()
        } else if !t.title.is_empty() {
            t.title.clone()
        } else {
            "未命名".into()
        };
        let lang = t.s.lang.clone();
        let rev = t.revision;
        let a = &mut self.assistant;
        if a.busy {
            return Ok(());
        }
        if !a.instruction.is_empty()
            && (a.rev != rev
                || a.scope != scope
                || a.selection != range
                || a.original.as_ref() != text)
        {
            a.detached = true;
            a.diff = None;
        }
        a.scope = scope;
        a.entire = scope == ContextScope::Document;
        a.selection = range;
        a.rev = rev;
        a.doc_title = title;
        a.doc_lang = lang;
        a.doc_lines = count_lines(&text);
        a.paged_notice = paged_notice;
        a.source_chars = text.chars().count();
        a.original = text.into();
        Ok(())
    }

    pub fn ai_set_scope(&mut self, scope: ContextScope, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.assistant.busy, "请先停止正在进行的生成");
        self.attach_scope(scope, c)?;
        self.assistant.detached = false;
        c.notify();
        Ok(())
    }

    pub fn ai_add_ref_tab(&mut self, tab_key: String, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.assistant.busy, "请先停止正在进行的生成");
        ensure!(tab_key != self.assistant.key, "当前文档已在上下文中");
        let id = format!("tab:{tab_key}");
        if self.assistant.refs.iter().any(|r| r.id == id) {
            return Ok(());
        }
        ensure!(
            self.assistant.refs.len() < MAX_REFERENCES,
            "最多同时引用 5 份文档"
        );
        let Some(tab) = self.tabs.iter().find(|t| t.s.key == tab_key) else {
            anyhow::bail!("目标标签页已关闭");
        };
        let title = if let Some(name) = tab.path().and_then(|p| p.file_name()) {
            name.to_string_lossy().into_owned()
        } else if !tab.title.is_empty() {
            tab.title.clone()
        } else {
            "未命名".into()
        };
        self.assistant.refs.push(ChatRef {
            id,
            title,
            kind: ChatRefKind::Tab(tab_key),
        });
        c.notify();
        Ok(())
    }

    pub fn ai_add_ref_note(&mut self, note_id: String, c: &mut Context<Self>) -> Result<()> {
        ensure!(!self.assistant.busy, "请先停止正在进行的生成");
        let id = format!("note:{note_id}");
        if self.assistant.refs.iter().any(|r| r.id == id) {
            return Ok(());
        }
        ensure!(
            self.assistant.refs.len() < MAX_REFERENCES,
            "最多同时引用 5 份文档"
        );
        let Some(note) = self.library.iter().find(|n| n.id == note_id) else {
            anyhow::bail!("未在笔记库中找到该笔记");
        };
        let title = if note.title.trim().is_empty() {
            note.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "笔记".into())
        } else {
            note.title.clone()
        };
        self.assistant.refs.push(ChatRef {
            id,
            title,
            kind: ChatRefKind::Note(note_id),
        });
        c.notify();
        Ok(())
    }

    pub fn ai_remove_ref(&mut self, id: &str, c: &mut Context<Self>) {
        self.assistant.refs.retain(|r| r.id != id);
        c.notify();
    }

    pub fn ai_open(&mut self, entire: bool, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        if !self.cfg.ai {
            if self.piccc_available() {
                self.panel = Panel::AI;
                self.tool_focus.focus(w, c);
                return Ok(());
            }
            self.run(Cmd::Settings(2), w, c);
            self.info("请设置模型和服务地址");
            return Ok(());
        }
        let t = self.tab();
        ensure!(
            !t.hex() && !t.viewing() && !t.csv.active() && !t.loading && !t.asleep,
            "请在文本编辑器中使用 AI"
        );
        let key = t.s.key.clone();
        let ed = t.editor.read(c);
        let has_selection = ed.selections().len() == 1 && !ed.selected_range().is_empty();
        let target_scope = if entire {
            ContextScope::Document
        } else if has_selection {
            ContextScope::Selection
        } else {
            ContextScope::Document
        };
        if target_scope == ContextScope::Selection {
            ensure!(
                ed.selected_range().len() <= Assistant::MAX_SOURCE,
                "请缩小要发送的文本范围"
            );
        }
        let effective_scope = if target_scope == ContextScope::Document
            && t.big.is_none()
            && ed.text().len() > Assistant::MAX_DOCUMENT
        {
            ContextScope::None
        } else {
            target_scope
        };

        if self.assistant.key != key {
            let old = std::mem::take(&mut self.assistant);
            if let Some(i) = self.chats.iter().position(|a| a.key == key) {
                self.assistant = self.chats.remove(i).unwrap();
            }
            if !old.key.is_empty() {
                self.chats.push_back(old);
            }
            if self.chats.len() > 2 {
                self.chats.pop_front().unwrap().stop();
            }
        }
        if self.assistant.key.is_empty() {
            self.assistant.key = key;
            self.load_chat();
        }
        self.attach_scope(effective_scope, c)?;
        if target_scope == ContextScope::Document && effective_scope == ContextScope::None {
            self.info("文档超过 2 MiB，已切换为自由对话；选中片段可继续分析");
        }
        let a = &mut self.assistant;
        a.browsing = false;
        a.deleting = None;
        a.scroll
            .get_or_insert_with(ScrollHandle::new)
            .scroll_to_bottom();
        if a.input.is_none() {
            let input = c.new(|c| {
                TextareaState::new(w, c)
                    .auto_grow(2, 5)
                    .submit_on_enter(true)
                    .placeholder(crate::i18n::tr("输入消息，Shift+Enter 换行"))
            });
            c.subscribe_in(&input, w, |d, sender, event: &InputEvent, w, c| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. })
                    && d.panel == Panel::AI
                    && !d.assistant.busy
                    && !d.assistant.browsing
                    && d.assistant.input.as_ref() == Some(sender)
                    && !sender.read(c).is_composing()
                {
                    d.run(Cmd::SendAI, w, c);
                }
            })
            .detach();
            a.input = Some(input);
        }
        self.panel = Panel::AI;
        self.focus_field("instruction", w, c);
        Ok(())
    }

    pub fn poll_ai(&mut self, c: &mut Context<Self>) {
        if self.panel != Panel::AI {
            return;
        }
        if !self.assistant.busy {
            let t = self.tab();
            if self.assistant.key == t.s.key
                && self.assistant.scope == ContextScope::Selection
                && !t.loading
                && !t.asleep
                && (t.revision != self.assistant.rev
                    || t.editor.read(c).selected_range() != self.assistant.selection)
                && self.attach_scope(ContextScope::Selection, c).is_ok()
            {
                c.notify();
            }
            return;
        }
        let a = &mut self.assistant;
        if let Some(s) = &a.stream
            && let Ok(mut s) = s.try_lock()
        {
            if s.dirty {
                a.result.clone_from(&s.text);
                a.live_thinking.clone_from(&s.thinking);
                a.live_steps.clone_from(&s.steps);
                a.live_timeline.clone_from(&s.timeline);
                a.live_thinking_started = s.thinking_started;
                a.live_thinking_ms = s.elapsed_thinking_ms();
                a.tools_fallback |= s.tools_fallback;
                a.follow_stream();
                s.dirty = false;
                c.notify();
            } else if a.result.is_empty()
                && let Some(start) = a.live_thinking_started
                && start.elapsed().as_secs() != a.live_thinking_ms / 1000
            {
                a.live_thinking_ms = start.elapsed().as_millis() as u64;
                c.notify();
            }
        }
    }

    pub fn ai_continue(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.put("instruction", "请继续完成剩余修改并总结结果", w, c);
        self.ai_send(w, c)
    }

    pub fn ai_send(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        ensure!(self.cfg.ai && self.panel == Panel::AI, "AI 未启用");
        let prompt = self.field("instruction", c);
        ensure!(
            !self.assistant.busy && !prompt.trim().is_empty(),
            "请填写指令"
        );
        ensure!(prompt.len() <= MAX_PROMPT, "指令过长，请缩短至 16 KiB 以内");
        ensure!(
            !self.assistant.loading && !self.assistant.browsing,
            "正在读取对话记录…"
        );
        let (endpoint, model, secret_name) = self.active_ai_target();
        let is_piccc = self.using_piccc();
        check_host(&endpoint)?;
        ensure!(!model.trim().is_empty(), "请填写模型名称");
        #[cfg(not(test))]
        let api_key = {
            let key = platform::get_secret(&secret_name).unwrap_or_default();
            if is_piccc && key.trim().is_empty() {
                self.piccc.missing_secret = true;
                anyhow::bail!("本机未找到皮可 AI 授权密钥，请重新一键登录");
            }
            self.piccc.missing_secret = false;
            key
        };
        #[cfg(test)]
        let _ = (&secret_name, is_piccc);

        // Refresh the current scope snapshot right before sending so minor
        // cursor moves or edits never cause spurious send failures.
        let scope = self.assistant.scope;
        if self.tab().s.key == self.assistant.key {
            let _ = self.attach_scope(scope, c);
        }

        let t = self.tab();
        let ed = t.editor.read(c);
        let writable = self.cfg.ai_agent
            && scope != ContextScope::None
            && t.writable()
            && !t.light(c)
            && !t.external_change
            && !ed.is_composing()
            && !t.viewing()
            && !t.csv.active()
            && t.quick_ai.is_none();

        let (
            selection_payload,
            document_payload,
            selection_start_line,
            sel_at_line_start,
            sel_at_line_end,
        ) = match scope {
            ContextScope::Selection => {
                if t.big.is_none() {
                    let full = t.text(c);
                    let r = &self.assistant.selection;
                    let start_line = line_at_offset(&full, r.start);
                    let at_start = r.start == 0
                        || full.as_bytes().get(r.start.saturating_sub(1)) == Some(&b'\n');
                    let at_end = r.end >= full.len()
                        || matches!(full.as_bytes().get(r.end), Some(b'\n' | b'\r'))
                        || (r.end > r.start && full.as_bytes().get(r.end - 1) == Some(&b'\n'));
                    (
                        self.assistant.original.clone(),
                        Arc::default(),
                        start_line,
                        at_start,
                        at_end,
                    )
                } else {
                    (
                        self.assistant.original.clone(),
                        Arc::default(),
                        1,
                        false,
                        false,
                    )
                }
            }
            ContextScope::Document => {
                let sel_text: Arc<str> =
                    if ed.selections().len() == 1 && !ed.selected_range().is_empty() {
                        t.selection(c).into()
                    } else {
                        Arc::default()
                    };
                let start_line =
                    line_at_offset(&self.assistant.original, self.assistant.selection.start);
                (
                    sel_text,
                    self.assistant.original.clone(),
                    start_line,
                    false,
                    false,
                )
            }
            ContextScope::None => (Arc::default(), Arc::default(), 1, false, false),
        };

        let meta = DocMeta {
            title: self.assistant.doc_title.clone(),
            lang: self.assistant.doc_lang.clone(),
            writable,
            scope,
            selection_range: self.assistant.selection.clone(),
            selection_start_line,
            sel_at_line_start,
            sel_at_line_end,
            paged_notice: self.assistant.paged_notice.clone(),
        };

        let a = &mut self.assistant;
        if let Some(scroll) = &a.scroll {
            scroll.scroll_to_bottom();
        }
        let next_idx = a.history.len();
        a.busy = true;
        a.detached = false;
        a.diff = None;
        a.error.clear();
        a.usage.clear();
        a.result.clear();
        a.live_thinking.clear();
        a.live_steps.clear();
        a.live_timeline.clear();
        a.live_thinking_started = None;
        a.live_thinking_ms = 0;
        a.timeline_override.remove(&next_idx);
        a.active_change = None;
        a.pending_notes.clear();
        a.active_highlight = None;
        a.tools_fallback = false;
        a.hit_step_limit = false;
        a.stopped = false;
        a.instruction = prompt.clone();
        let stream = Arc::new(Mutex::new(Stream::default()));
        a.stream = Some(stream.clone());
        let id = Arc::<AtomicBool>::default();
        a.cancel = id.clone();
        let cancel = id.clone();
        let mut tab_refs: Vec<ReferenceDoc> = Vec::new();
        let mut note_ref_ids: Vec<(String, String)> = Vec::new();
        for item in &a.refs {
            match &item.kind {
                ChatRefKind::Tab(key) => {
                    if let Some(tab) = self.tabs.iter().find(|t| &t.s.key == key)
                        && !tab.hex()
                        && !tab.viewing()
                        && !tab.csv.active()
                        && !tab.loading
                        && !tab.asleep
                    {
                        let body = if let Some(reader) = &tab.big {
                            reader.page.text.clone()
                        } else {
                            tab.text(c)
                        };
                        let text: Arc<str> = if body.len() > MAX_REF_BYTES {
                            Arc::from(&body[..body.floor_char_boundary(MAX_REF_BYTES)])
                        } else {
                            Arc::from(body)
                        };
                        tab_refs.push(ReferenceDoc {
                            id: item.id.clone(),
                            title: item.title.clone(),
                            lang: tab.s.lang.clone(),
                            kind: ReferenceKind::Tab,
                            text,
                        });
                    }
                }
                ChatRefKind::Note(note_id) => {
                    note_ref_ids.push((item.id.clone(), note_id.clone()));
                }
            }
        }
        let store_for_notes = (!note_ref_ids.is_empty()).then(|| self.store.clone());
        let library = (self.cfg.ai_agent && self.cfg.ai_library_search).then(|| self.store.clone());

        let request = Request {
            endpoint,
            key: String::new(),
            model,
            agent: self.cfg.ai_agent,
            writable,
            thinking: self.cfg.thinking,
            selection: selection_payload,
            document: document_payload,
            meta,
            references: tab_refs,
            library,
            instruction: prompt,
            history: a.history.clone(),
        };
        self.put("instruction", "", w, c);
        self.focus_field("instruction", w, c);
        self.work(
            move || {
                let response = std::panic::catch_unwind(move || {
                    let mut references = request.references;
                    if let Some(store) = store_for_notes
                        && let Ok(notes) = store.notes()
                    {
                        for (ref_id, note_id) in note_ref_ids {
                            if let Some(note) = notes.iter().find(|n| n.id == note_id)
                                && std::fs::metadata(&note.path)
                                    .is_ok_and(|m| m.len() <= MAX_REF_BYTES as u64)
                                && let Ok(doc) = store.load(&note.path)
                            {
                                references.push(ReferenceDoc {
                                    id: ref_id,
                                    title: note.title.clone(),
                                    lang: "markdown".into(),
                                    kind: ReferenceKind::Note,
                                    text: Arc::from(doc.text),
                                });
                            }
                        }
                    }
                    #[cfg(not(test))]
                    let request = Request {
                        key: api_key,
                        references,
                        ..request
                    };
                    #[cfg(test)]
                    let request = Request {
                        references,
                        ..request
                    };
                    agent::run(request, cancel, move |event| {
                        if let Ok(mut s) = stream.lock() {
                            s.push(event);
                        }
                    })
                })
                .unwrap_or_else(|_| Err(anyhow::anyhow!("AI 请求异常，请重试")));
                Ok(response)
            },
            move |d, response, w, c| d.finish_agent(id, response, w, c),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Assistant, Event, HISTORY_BYTES, Reply, Stream, Turn};

    #[test]
    fn stream_preserves_text_across_tool_events_and_bounds_history() {
        let mut s = Stream::default();
        s.push(Event::Thinking("先分析一下".into()));
        s.push(Event::Delta("先查看文档。".into()));
        s.push(Event::ToolStart {
            id: "1".into(),
            name: "read_lines".into(),
            summary: "正在读取…".into(),
        });
        s.push(Event::ToolDone {
            id: "1".into(),
            name: "read_lines".into(),
            ok: true,
            summary: "读取第 1–10 行".into(),
            detail: "ok".into(),
        });
        s.push(Event::Delta("已完成分析。".into()));
        assert_eq!(s.thinking, "先分析一下");
        assert!(s.text.contains("先查看文档。") && s.text.contains("已完成分析。"));
        assert_eq!(s.steps.len(), 1);
        assert!(s.steps[0].done && s.steps[0].ok);

        for _ in 0..10_000 {
            s.push(Event::Delta("📌段落".into()));
        }
        assert!(s.text.len() <= HISTORY_BYTES);
        assert!(s.text.starts_with("先查看文档。"));

        let mut a = Assistant::default();
        for n in 0..50 {
            a.instruction = n.to_string();
            a.finish(Reply {
                answer: "完成".into(),
                ..Default::default()
            });
        }
        assert!(a.trimmed);
        assert_eq!(a.history.len(), super::HISTORY_TURNS);
        assert_eq!(a.history[0].user, (50 - super::HISTORY_TURNS).to_string());
        for _ in 0..8 {
            a.finish(Reply {
                answer: "😀好".repeat(5000),
                ..Default::default()
            });
        }
        assert!(a.history.iter().map(Turn::bytes).sum::<usize>() <= HISTORY_BYTES);
        a.finish(Reply {
            answer: "😀好".repeat(20000),
            ..Default::default()
        });
        assert_eq!(a.history.len(), 1);
        assert!(a.history[0].assistant.ends_with('…'));
        assert!(a.history[0].bytes() <= HISTORY_BYTES);
        assert_eq!(a.visible_answer(), a.result);
    }
}
