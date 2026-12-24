//! The command bar, tabs and editor share the same cascading menu. Build the
//! command list only while a submenu or a search result is actually visible.
use super::*;
use component::input::{Cut, Paste, SelectAll};
use text::Transform as T;

const ROW: f32 = 32.;
const TAB_ROW: f32 = 34.;
const PAD: f32 = 5.;
const SEARCH: f32 = 42.;
const MARGIN: f32 = 6.;

pub(super) const QUICK_ACTIONS: &[(&str, &str, &str)] = &[
    (
        "pencil-line",
        "润色",
        "润色下文，保留原意，只返回修改后的文字",
    ),
    (
        "spell-check",
        "纠错",
        "纠正错别字和语法错误，只输出纠正后的正文",
    ),
    (
        "shrink",
        "精简",
        "精简文字，保留所有关键事实，只输出精简后的正文",
    ),
    (
        "file-pen",
        "改写",
        "改写为清晰自然的文字，保留原文语义，只输出改写后的正文",
    ),
    ("list", "总结", "简明总结下文的重点"),
    (
        "list-checks",
        "提取待办",
        "提取待办事项为 Markdown 清单，未给出的日期与负责人不要猜测",
    ),
    (
        "briefcase",
        "正式语气",
        "改为正式、专业的语气，保留原意和段落，只输出修改后的正文",
    ),
    (
        "message-circle",
        "口语化",
        "改为自然的口语表达，保留原意和段落，只输出修改后的正文",
    ),
    (
        "file-code",
        "解释",
        "解释此段代码或日志，分析原因与核查方法",
    ),
];

pub(super) const TRANSLATIONS: &[(&str, &str)] = &[
    ("简体中文", "翻译成简体中文，保留段落和格式，只输出译文"),
    ("繁体中文", "翻译成繁体中文，保留段落和格式，只输出译文"),
    ("英语", "翻译成英语，保留段落和格式，只输出译文"),
    ("日语", "翻译成日语，保留段落和格式，只输出译文"),
    ("韩语", "翻译成韩语，保留段落和格式，只输出译文"),
    ("法语", "翻译成法语，保留段落和格式，只输出译文"),
    ("德语", "翻译成德语，保留段落和格式，只输出译文"),
    ("西班牙语", "翻译成西班牙语，保留段落和格式，只输出译文"),
    ("意大利语", "翻译成意大利语，保留段落和格式，只输出译文"),
    ("葡萄牙语", "翻译成葡萄牙语，保留段落和格式，只输出译文"),
    ("俄语", "翻译成俄语，保留段落和格式，只输出译文"),
    ("阿拉伯语", "翻译成阿拉伯语，保留段落和格式，只输出译文"),
];

#[derive(Clone, Copy, PartialEq)]
enum Group {
    File,
    Edit,
    Find,
    View,
    Tabs,
    Notes,
    Text,
    Markdown,
    Marks,
    Tools,
    AI,
    Translate,
}

const GROUPS: &[(Group, &str, &str)] = &[
    (Group::File, "file-text", "文件"),
    (Group::Edit, "pencil-line", "编辑"),
    (Group::Find, "search", "查找"),
    (Group::View, "eye", "视图"),
    (Group::Tabs, "panels-top-left", "标签页"),
    (Group::Notes, "notebook-text", "笔记"),
    (Group::Text, "case-sensitive", "文本处理"),
    (Group::Markdown, "file-code", "Markdown"),
    (Group::Marks, "bookmark", "书签与标记"),
    (Group::Tools, "calculator", "工具"),
];

fn group_for(command: &C) -> Group {
    use Group::*;
    match command {
        C::Close(_)
        | C::Reopen
        | C::NextTab(_)
        | C::Pin(_)
        | C::CloseOthers
        | C::CloseAll
        | C::Left
        | C::Right
        | C::Panel(P::Tabs) => Tabs,
        C::QuickFind
        | C::CurrentFolder
        | C::Import
        | C::CopyNote
        | C::History
        | C::ClipLocal
        | C::ClipSource
        | C::Library(_)
        | C::Sync => Notes,
        C::Panel(P::Find | P::Go) | C::Next(_) | C::Filter | C::Batch(_) => Find,
        C::Bookmark | C::NextMark(_) | C::MarkGroup(_) | C::Panel(P::Outline) => Marks,
        C::Media(crate::commands::MediaCmd::ExportSvgPng(_)) => File,
        C::Media(_) => View,
        C::Sidebar
        | C::Zoom(_)
        | C::Fold(_)
        | C::Document
        | C::CsvTable
        | C::Hex
        | C::Toggle("wrap" | "numbers" | "spaces" | "zen" | "top") => View,
        C::AI(_) => AI,
        C::MarkDown
        | C::Preview(_)
        | C::Toggle("linked")
        | C::Edit(T::Heading | T::Bold | T::Italic | T::Link | T::Strike | T::Quote | T::Task) => {
            Markdown
        }
        C::Edit(
            T::Up
            | T::Down
            | T::Delete
            | T::Duplicate
            | T::Comment
            | T::Indent
            | T::Outdent
            | T::Now,
        )
        | C::Undo
        | C::Redo
        | C::Copy
        | C::Word => Edit,
        C::Edit(_) | C::PromptColumn => Text,
        C::Calculate(_) | C::Stats | C::OpenReference | C::Panel(P::Language | P::Format) => Tools,
        _ => File,
    }
}

pub(crate) struct MenuBranch {
    group: Group,
    cursor: Option<usize>,
    scroll: ScrollHandle,
    switch: Option<(usize, Task<()>)>,
}

impl MenuBranch {
    fn new(group: Group) -> Self {
        Self {
            group,
            cursor: None,
            scroll: ScrollHandle::new(),
            switch: None,
        }
    }
}

#[derive(Clone)]
enum Item {
    Group(Group),
    Command(C),
    Cut,
    Paste,
    SelectAll,
}

#[derive(Clone)]
struct Entry {
    title: &'static str,
    icon: &'static str,
    key: String,
    item: Item,
    enabled: bool,
    divider: bool,
}

pub(super) enum Flyout {
    Save,
    Overflow,
    Note(SharedString),
}

pub(crate) struct ActionMenu {
    id: SharedString,
    title: &'static str,
    anchor: Bounds<Pixels>,
    align_right: bool,
    width: f32,
    items: Vec<Entry>,
}

impl ActionMenu {
    fn origin(&self, width: f32, height: f32, viewport: f32) -> (f32, f32) {
        let x = if self.align_right {
            f32::from(self.anchor.right()) - width
        } else {
            f32::from(self.anchor.left())
        };
        let gap = if self.anchor.size.height > px(0.) {
            4.
        } else {
            0.
        };
        let below = f32::from(self.anchor.bottom()) + gap;
        let above = f32::from(self.anchor.top()) - gap - height;
        let y = if below + height > viewport - MARGIN && above >= MARGIN {
            above
        } else {
            below
        };
        (x, y)
    }
}

impl Entry {
    fn new(icon: &'static str, title: &'static str, key: impl Into<String>, item: Item) -> Self {
        Self {
            title,
            icon,
            key: key.into(),
            item,
            enabled: true,
            divider: false,
        }
    }

    fn available(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn section(mut self) -> Self {
        self.divider = true;
        self
    }
}

impl Desk {
    pub(super) fn command_flyout(
        &self,
        c: &Cx,
        kind: Flyout,
        items: impl Fn(&Desk) -> Vec<(&'static str, &'static str, C)> + 'static,
    ) -> Stateful<Div> {
        let p = colors(c);
        let save = matches!(kind, Flyout::Save);
        let overflow = matches!(kind, Flyout::Overflow);
        let (id, selector, title, icon, width, menu_width) = match kind {
            Flyout::Save => (
                "save-options".into(),
                "save-options",
                "保存选项",
                "chevron-down",
                24.,
                266.,
            ),
            Flyout::Overflow => (
                "more-commands".into(),
                "more-commands",
                "更多命令",
                "ellipsis",
                34.,
                293.,
            ),
            Flyout::Note(id) => (id, "note-options", "笔记操作", "ellipsis", 28., 236.),
        };
        let expanded =
            self.panel == P::Flyout && self.action_menu.as_ref().is_some_and(|m| m.id == id);
        let bounds = ScrollHandle::new();
        let anchor = bounds.clone();
        let trigger = id.clone();
        // Capture the commands and their shortcuts once on open, not while
        // rendering every note row or moving the pointer around the menu.
        let open = std::rc::Rc::new(
            move |desk: &mut Desk, keyboard: bool, last: bool, w: &mut Window, c: &mut Cx| {
                let actions = if save || overflow {
                    desk.actions(c)
                } else {
                    Vec::new()
                };
                let items = items(desk)
                    .into_iter()
                    .enumerate()
                    .map(|(i, (icon, label, cmd))| {
                        let id = match &cmd {
                            C::SaveAs => Some("file.save_as"),
                            C::SaveAll => Some("file.save_all"),
                            C::Reveal => Some("file.reveal"),
                            C::Import => Some("notes.import"),
                            C::Panel(P::Outline) => Some("marks.outline"),
                            C::Panel(P::Format) => Some("tools.format"),
                            C::History => Some("notes.history"),
                            C::AI(false) => Some("ai.selection"),
                            C::Reopen => Some("tab.reopen"),
                            C::MarkDown => Some("markdown.convert"),
                            C::Export(false) => Some("file.export_html"),
                            C::Export(true) => Some("file.export_pdf"),
                            C::Exit => Some("app.exit"),
                            C::Media(crate::commands::MediaCmd::ExportSvgPng(1)) => {
                                Some("media.export_png_1x")
                            }
                            C::Media(crate::commands::MediaCmd::ExportSvgPng(2)) => {
                                Some("media.export_png_2x")
                            }
                            C::Media(crate::commands::MediaCmd::ExportSvgPng(3)) => {
                                Some("media.export_png_3x")
                            }
                            _ => None,
                        };
                        let key = id
                            .map(|id| desk.shortcut_display_for(id))
                            .unwrap_or_else(|| {
                                actions
                                    .iter()
                                    .find(|a| a.0 == label)
                                    .map(|a| a.1.clone())
                                    .unwrap_or_default()
                            });
                        let divider = if overflow {
                            i == 1 || matches!(cmd, C::Exit)
                        } else {
                            matches!(cmd, C::Export(false) | C::NameNote(_) | C::Trash(_))
                        };
                        let enabled = match cmd {
                            C::Reopen => !desk.closed.is_empty(),
                            C::Reveal => desk.tab().path().is_some(),
                            _ => true,
                        };
                        let mut entry =
                            Entry::new(icon, label, key, Item::Command(cmd)).available(enabled);
                        entry.divider = divider;
                        entry
                    })
                    .collect::<Vec<_>>();
                desk.run(C::Panel(P::Flyout), w, c);
                if desk.panel != P::Flyout {
                    return;
                }
                desk.popup_cursor = if !keyboard {
                    None
                } else if last {
                    items.iter().rposition(|item| item.enabled)
                } else {
                    items.iter().position(|item| item.enabled)
                };
                desk.action_menu = Some(Box::new(ActionMenu {
                    id: trigger.clone(),
                    title,
                    anchor: anchor.bounds(),
                    align_right: !save,
                    width: menu_width,
                    items,
                }));
                c.notify();
            },
        );
        let keys = open.clone();
        row()
            .id(id)
            .debug_selector(move || selector.into())
            .track_scroll(&bounds)
            .tab_index(0)
            .role(Role::Button)
            .aria_label(tr(title))
            .aria_expanded(expanded)
            .h(px(32.))
            .w(px(width))
            .flex_shrink_0()
            .justify_center()
            .rounded(px(5.))
            .border_1()
            .border_color(transparent_black())
            .text_color(p.ink)
            .cursor_pointer()
            .when(expanded, |b| b.bg(p.pressed))
            .hover(move |b| b.bg(p.hover))
            .active(move |b| b.bg(p.pressed))
            .focus_visible(move |b| b.border_color(p.ink))
            .child(ico(icon, if save { 11. } else { 16. }))
            .tooltip(move |w, c| Tooltip::new(tr(title)).build(w, c))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_key_down(c.listener(move |desk, event: &KeyDownEvent, w, c| {
                if matches!(event.keystroke.key.as_str(), "up" | "down") {
                    c.stop_propagation();
                    w.prevent_default();
                    keys(desk, true, event.keystroke.key == "up", w, c);
                }
            }))
            .on_click(c.listener(move |desk, event: &ClickEvent, w, c| {
                c.stop_propagation();
                open(desk, matches!(event, ClickEvent::Keyboard(_)), false, w, c);
            }))
    }

    pub(super) fn open_note_menu(
        &mut self,
        id: SharedString,
        anchor: Bounds<Pixels>,
        align_right: bool,
        items: Vec<(&'static str, &'static str, C)>,
        w: &mut Window,
        c: &mut Cx,
    ) {
        let entries = items
            .into_iter()
            .map(|(icon, label, cmd)| {
                let divider = matches!(cmd, C::NameNote(_) | C::Trash(_));
                let mut entry = Entry::new(icon, label, "", Item::Command(cmd));
                entry.divider = divider;
                entry
            })
            .collect::<Vec<_>>();
        self.run(C::Panel(P::Flyout), w, c);
        if self.panel != P::Flyout {
            return;
        }
        self.popup_cursor = None;
        self.action_menu = Some(Box::new(ActionMenu {
            id,
            title: "笔记操作",
            anchor,
            align_right,
            width: 236.,
            items: entries,
        }));
        c.notify();
    }

    fn menu_command(&self, icon: &'static str, title: &'static str, id: &str, cmd: C) -> Entry {
        Entry::new(icon, title, self.shortcut_display_for(id), Item::Command(cmd))
    }

    fn edit_items(&self, c: &App) -> Vec<Entry> {
        let tab = self.tab();
        let writable = tab.writable() && !tab.csv.active() && tab.s.view != 2;
        let selected = !tab.editor.read(c).selected_range().is_empty();
        vec![
            self.menu_command("undo-2", "撤销", "edit.undo", C::Undo)
                .available(writable),
            self.menu_command("redo-2", "重做", "edit.redo", C::Redo)
                .available(writable),
            Entry::new("scissors", "剪切", "ctrl-x", Item::Cut)
                .section()
                .available(selected && writable),
            Entry::new("copy", "复制", "ctrl-c", Item::Command(C::Copy)).available(selected),
            Entry::new("clipboard", "粘贴", "ctrl-v", Item::Paste).available(writable),
            Entry::new(
                "square-dashed-mouse-pointer",
                "全选",
                "ctrl-a",
                Item::SelectAll,
            ),
        ]
    }

    fn menu_items(&self, group: Option<Group>, c: &App) -> Vec<Entry> {
        if self.panel == P::Flyout {
            return self
                .action_menu
                .as_ref()
                .map(|menu| menu.items.clone())
                .unwrap_or_default();
        }
        if self.panel == P::Popup {
            return self
                .tab_actions()
                .into_iter()
                .enumerate()
                .map(|(i, (icon, title, name, key, cmd))| {
                    let mut entry = self.menu_command(icon, name, key, cmd);
                    entry.title = title;
                    entry.divider = matches!(i, 1 | 5);
                    entry
                })
                .collect();
        }
        let context = self.panel == P::EditorMenu;
        let tab = self.tab();
        let editor = tab.editor.read(c);
        let text = !tab.hex() && !tab.viewing() && !tab.csv.active() && !tab.loading && !tab.asleep;
        // Mirror ai_open without copying the document or selection into menu state.
        let selection_len = editor.selected_range().len();
        let ai_selection = text
            && (tab.big.is_some()
                || (editor.selections().len() == 1
                    && selection_len <= crate::services::Assistant::MAX_SOURCE));
        let ai_whole = text
            && !tab.light(c)
            && editor.text().len() <= crate::services::Assistant::MAX_DOCUMENT;
        if group == Some(Group::Translate) || (group == Some(Group::AI) && self.cfg.ai) {
            let quick = self.cfg.ai
                && ai_selection
                && selection_len > 0
                && tab.writable()
                && !tab.light(c)
                && !tab.external_change
                && tab.s.view != 2
                && !editor.is_composing()
                && editor.selections().len() == 1
                && self.can_quick_edit();
            if group == Some(Group::Translate) {
                return TRANSLATIONS
                    .iter()
                    .map(|&(title, prompt)| {
                        Entry::new("", title, "", Item::Command(C::AIQuick(prompt)))
                            .available(quick)
                    })
                    .collect();
            }
            let mut ask = self.menu_command("sparkles", "AI 处理选区", "ai.selection", C::AI(false));
            ask.title = "在 Agent 中提问";
            let mut entries = vec![
                ask.available(ai_selection),
                self.menu_command("file-text", "AI 处理全文", "ai.document", C::AI(true))
                    .available(ai_whole),
                Entry::new("languages", "翻译为", "", Item::Group(Group::Translate))
                    .section()
                    .available(quick),
            ];
            entries.extend(QUICK_ACTIONS.iter().map(|&(icon, title, prompt)| {
                Entry::new(icon, title, "", Item::Command(C::AIQuick(prompt))).available(quick)
            }));
            return entries;
        }
        if group.is_none() && context {
            let mut items = self.edit_items(c);
            items.push(
                self.menu_command("search", "查找", "find.find", C::Panel(P::Find))
                    .section(),
            );
            if self.calculation(c).is_some() {
                items.push(self.menu_command(
                    "calculator",
                    "求值 · 复制结果",
                    "tools.calc_copy",
                    C::Calculate(0),
                ));
            }
            if self.cfg.ai {
                items.push(
                    Entry::new("sparkles", "AI 助手", "", Item::Group(Group::AI))
                        .section()
                        .available(ai_selection || ai_whole),
                );
            }
            return items;
        }
        if group.is_none() && self.field("command", c).is_empty() {
            let mut items = GROUPS
                .iter()
                .map(|&(group, icon, title)| {
                    let entry = Entry::new(icon, title, "", Item::Group(group));
                    if group == Group::Notes {
                        entry.section()
                    } else {
                        entry
                    }
                })
                .collect::<Vec<_>>();
            items.push(
                self.menu_command("sparkles", "AI 处理选区", "ai.selection", C::AI(false))
                    .section()
                    .available(!self.cfg.ai || ai_selection || ai_whole),
            );
            items.last_mut().unwrap().title = "AI 助手";
            items.push(
                self.menu_command("settings", "设置", "app.settings", C::ShowSettings)
                    .section(),
            );
            items.push(self.menu_command("circle-question-mark", "帮助", "app.help", C::Help));
            items.push(
                self.menu_command("x", "退出 FlashNote", "app.exit", C::Exit)
                    .section(),
            );
            return items;
        }
        let mut items = if group == Some(Group::Edit) {
            self.edit_items(c)
        } else {
            Vec::new()
        };
        for (title, key, cmd) in self.filtered_actions(c, |cmd| {
            !matches!(cmd, C::Panel(P::Commands))
                && group.is_none_or(|g| g == group_for(cmd) && !matches!(cmd, C::Help | C::Exit))
                && !(group == Some(Group::Edit) && matches!(cmd, C::Undo | C::Redo | C::Copy))
        }) {
            let icon = match cmd {
                C::New => "file-plus",
                C::Open => "folder-open",
                C::Save => "save",
                C::Print => "printer",
                C::AI(false) => "sparkles",
                C::AI(true) => "file-text",
                C::Toggle("wrap") if self.tab().s.wrap => "check",
                C::Toggle("numbers") if self.cfg.line_numbers => "check",
                C::Toggle("spaces") if self.cfg.spaces => "check",
                C::Toggle("zen") if self.zen => "check",
                C::Toggle("top") if self.topmost => "check",
                _ => "",
            };
            let section = matches!(
                cmd,
                C::Name
                    | C::Print
                    | C::Zoom(1.)
                    | C::MarkGroup(1)
                    | C::Edit(T::Up | T::Upper | T::Url)
            );
            let available = match cmd {
                C::AI(true) if self.cfg.ai => ai_whole,
                C::AI(false) if self.cfg.ai => ai_selection,
                _ => true,
            };
            let entry = Entry::new(icon, title, key, Item::Command(cmd)).available(available);
            items.push(if section && group.is_some() {
                entry.section()
            } else {
                entry
            });
        }
        items
    }

    fn activate_menu_item(
        &mut self,
        depth: usize,
        i: usize,
        item: Item,
        w: &mut Window,
        c: &mut Cx,
    ) {
        match item {
            Item::Group(group) => {
                self.set_menu_path(depth, i, None);
                self.menu_branch.push(MenuBranch {
                    cursor: self
                        .menu_items(Some(group), c)
                        .iter()
                        .position(|e| e.enabled),
                    ..MenuBranch::new(group)
                });
                c.notify();
            }
            Item::Command(cmd) => self.run(cmd, w, c),
            other => {
                self.dismiss(w, c);
                // Route through the editor for undo history, image paste and multi-caret edits.
                let action: Box<dyn Action> = match other {
                    Item::Cut if self.tab().writable() => Box::new(Cut),
                    Item::Paste if self.tab().writable() => Box::new(Paste),
                    Item::SelectAll => Box::new(SelectAll),
                    _ => return,
                };
                w.dispatch_action(action, c);
            }
        }
    }

    fn selected_entry(&self, c: &App) -> Option<(usize, Item)> {
        let branch = self.menu_branch.last();
        let i = branch.map_or(self.popup_cursor, |b| b.cursor)?;
        let entry = self
            .menu_items(branch.map(|b| b.group), c)
            .into_iter()
            .nth(i)?;
        entry.enabled.then_some((i, entry.item))
    }

    fn tab_menu_targets(&self, c: &App) -> Vec<C> {
        let mut cmds: Vec<C> = self.tabs_matching(c).into_iter().map(C::Tab).collect();
        if self.matches_settings(c) {
            cmds.push(C::ShowSettings);
        }
        cmds
    }

    #[cfg(test)]
    pub(crate) fn selected_menu_command(&self, c: &App) -> Option<C> {
        // Inspect the exact command that Enter would dispatch without sending a model request.
        if self.panel == P::Tabs {
            return self.tab_menu_targets(c).get(self.popup_cursor?).cloned();
        }
        match self.selected_entry(c)?.1 {
            Item::Command(cmd) => Some(cmd),
            _ => None,
        }
    }

    pub(crate) fn menu_key(&mut self, k: &Keystroke, w: &mut Window, c: &mut Cx) {
        let tabs = self.panel == P::Tabs;
        let search = self.panel == P::Commands || tabs;
        let field = if tabs { "tabs" } else { "command" };
        if search && self.fields[field].read(c).is_composing() {
            return;
        }
        for branch in &mut self.menu_branch {
            branch.switch = None;
        }
        let depth = self.menu_branch.len();
        let branch = self.menu_branch.last();
        let key = k.key.as_str();
        let query = search && !self.field(field, c).is_empty();
        match key {
            "escape" | "left" if branch.is_some() => {
                self.menu_branch.pop();
            }
            "escape" | "tab" => self.dismiss(w, c),
            "p" if k.modifiers.control && k.modifiers.shift => self.dismiss(w, c),
            "up" | "down" | "home" | "end" if !query || matches!(key, "up" | "down") => {
                if tabs {
                    let len = self.tab_menu_targets(c).len();
                    if len > 0 {
                        let up = matches!(key, "up" | "end");
                        let next = match key {
                            "home" => 0,
                            "end" => len - 1,
                            _ => {
                                let cur = self
                                    .popup_cursor
                                    .unwrap_or(if up { 0 } else { len - 1 })
                                    .min(len - 1);
                                (cur + if up { len - 1 } else { 1 }) % len
                            }
                        };
                        self.popup_cursor = Some(next);
                        self.presentation.commands.scroll_to_item(next);
                    }
                } else {
                    let entries = self.menu_items(branch.map(|b| b.group), c);
                    let len = entries.len();
                    let cursor = if matches!(key, "home" | "end") {
                        None
                    } else {
                        branch.map_or(self.popup_cursor, |b| b.cursor)
                    };
                    let up = matches!(key, "up" | "end");
                    let first = cursor.unwrap_or(if up { 0 } else { len.saturating_sub(1) });
                    if let Some(index) = (1..=len)
                        .map(|i| (first + if up { len - i } else { i }) % len)
                        .find(|&i| entries[i].enabled)
                    {
                        if let Some(b) = self.menu_branch.last_mut() {
                            b.cursor = Some(index);
                            b.scroll.scroll_to_item(index);
                        } else {
                            self.popup_cursor = Some(index);
                            self.presentation.commands.scroll_to_item(index);
                        }
                    }
                }
            }
            "enter" | "right" | "space"
                if key == "enter"
                    || (!tabs && key == "right" && !query)
                    || (key == "space" && !search) =>
            {
                if tabs {
                    let targets = self.tab_menu_targets(c);
                    if !targets.is_empty() {
                        let idx = self.popup_cursor.unwrap_or(0).min(targets.len() - 1);
                        self.run(targets[idx].clone(), w, c);
                    }
                } else if let Some((cursor, item)) = self.selected_entry(c)
                    && (key != "right" || matches!(item, Item::Group(_)))
                {
                    self.activate_menu_item(depth, cursor, item, w, c);
                }
            }
            _ if search => return, // Keep editing and IME shortcuts in the search field.
            _ => {}
        }
        c.stop_propagation();
        w.prevent_default();
        c.notify();
    }
}

const DIVIDER: f32 = 7.;

fn rows_height(items: &[Entry]) -> f32 {
    ROW * items.len() as f32 + DIVIDER * items.iter().filter(|e| e.divider).count() as f32
}

impl Desk {
    fn set_menu_path(&mut self, depth: usize, i: usize, group: Option<Group>) {
        self.menu_branch.truncate(depth);
        if let Some(branch) = self.menu_branch.last_mut() {
            branch.cursor = Some(i);
        } else {
            self.popup_cursor = Some(i);
        }
        if let Some(group) = group {
            self.menu_branch.push(MenuBranch::new(group));
        }
    }

    fn menu_hover(&mut self, depth: usize, i: usize, group: Option<Group>, c: &mut Cx) {
        // Stop pending switches in every ancestor as soon as the pointer enters its submenu.
        for parent in self.menu_branch.iter_mut().take(depth) {
            parent.switch = None;
        }
        if let Some(branch) = self.menu_branch.get_mut(depth) {
            if group == Some(branch.group) {
                branch.switch = None;
                return;
            }
            // Allow diagonal travel across neighbouring rows without losing an open submenu.
            if branch
                .switch
                .as_ref()
                .is_none_or(|(pending, _)| *pending != i)
            {
                branch.switch = Some((
                    i,
                    c.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(155))
                            .await;
                        let _ = this.update(cx, |desk, c| {
                            if desk.panel.is_menu() && desk.menu_branch.len() > depth {
                                desk.set_menu_path(depth, i, group);
                                c.notify();
                            }
                        });
                    }),
                ));
            }
        } else if self.menu_branch.len() == depth
            && (self
                .menu_branch
                .last()
                .map_or(self.popup_cursor, |b| b.cursor)
                != Some(i)
                || group.is_some())
        {
            self.set_menu_path(depth, i, group);
            c.notify();
        }
    }

    fn menu_rows(&self, entries: Vec<Entry>, depth: usize, c: &Cx) -> impl IntoElement {
        let p = colors(c);
        let id = match depth {
            0 => "menu-items",
            1 => "submenu-items",
            _ => "language-items",
        };
        let (cursor, scroll) = match depth {
            0 => (self.popup_cursor, &self.presentation.commands),
            _ => {
                let parent = &self.menu_branch[depth - 1];
                (parent.cursor, &parent.scroll)
            }
        };
        let mut rows = col()
            .id(id)
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(scroll);
        if entries.is_empty() {
            rows = rows.child(caption(c, "未找到匹配项").p(px(8.)));
        }
        for (i, entry) in entries.into_iter().enumerate() {
            let group = match entry.item {
                Item::Group(g) => Some(g),
                _ => None,
            };
            let expanded =
                group.is_some_and(|g| self.menu_branch.get(depth).is_some_and(|b| b.group == g));
            let active = cursor == Some(i) && entry.enabled;
            let title = tr(entry.title);
            let key = panels::accelerator(&entry.key);
            let mut item = row()
                .id((id, i))
                .debug_selector(move || format!("{id}-{i}"))
                .role(Role::MenuItem)
                .aria_label(title.clone())
                .when(group.is_some(), |b| b.aria_expanded(expanded))
                .h(px(ROW))
                .flex_shrink_0()
                .px(px(10.))
                .gap(px(9.))
                .rounded(px(5.))
                .text_size(px(13.))
                .text_color(p.ink)
                .when(active, |b| b.bg(p.hover).aria_active_descendant())
                .when(!entry.enabled, |b| b.opacity(0.45))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .w(px(16.))
                        .justify_center()
                        .when(
                            entry.icon == "check" || (entry.icon == "pin" && self.tab().s.pin),
                            |b| b.text_color(p.accent),
                        )
                        .when(!entry.icon.is_empty(), |b| b.child(ico(entry.icon, 16.))),
                )
                .child(div().min_w_0().flex_1().truncate().child(title.clone()))
                .when(!key.is_empty(), |b| {
                    b.aria_keyshortcuts(key.clone()).child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(key),
                    )
                })
                .when(group.is_some(), |b| {
                    b.child(ico("chevron-right", 11.).text_color(p.muted))
                })
                .when(depth > 0 && group.is_none(), |b| {
                    b.tooltip(move |w, c| Tooltip::new(title.clone()).build(w, c))
                });
            item = item.on_mouse_move(c.listener(move |desk, _, _, c| {
                desk.menu_hover(depth, i, group.filter(|_| entry.enabled), c)
            }));
            if entry.enabled {
                item = item
                    .hover(move |b| b.bg(p.hover))
                    .active(move |b| b.bg(p.pressed))
                    .on_click(c.listener(move |desk, _, w, c| {
                        desk.activate_menu_item(depth, i, entry.item.clone(), w, c);
                    }));
            }
            rows = rows.child(
                col()
                    .flex_shrink_0()
                    .when(entry.divider, |b| {
                        b.child(div().h(px(1.)).my(px(3.)).mx(px(5.)).bg(p.line))
                    })
                    .child(item),
            );
        }
        rows.vertical_scrollbar(scroll).id(match depth {
            0 => "menu-scroll",
            1 => "submenu-scroll",
            _ => "language-scroll",
        })
    }

    fn tab_menu(&self, c: &Cx, width: f32, height: f32) -> Div {
        let p = colors(c);
        let matches = self.tabs_matching(c);
        let show_settings = self.matches_settings(c);
        let count = matches.len() + usize::from(show_settings);
        let max_w = (width - 2. * MARGIN).max(1.);
        let menu_w = 320.0f32.min(max_w);
        let anchor = self.presentation.tab_menu_anchor.bounds();
        let (raw_x, raw_y) = if anchor.size.width > px(0.) && anchor.size.height > px(0.) {
            (
                f32::from(anchor.right()) - menu_w,
                f32::from(anchor.bottom()) + 4.,
            )
        } else {
            (width - menu_w - 102. - 8., 42.)
        };
        let x = raw_x.clamp(MARGIN, (width - menu_w - MARGIN).max(MARGIN));
        let avail_h = (height - raw_y - MARGIN).max(SEARCH + TAB_ROW + 2. * PAD);
        let menu_h = (count.max(1) as f32 * TAB_ROW + SEARCH + 2. * PAD).min(avail_h.min(440.));
        let y = raw_y.clamp(MARGIN, (height - menu_h - MARGIN).max(MARGIN));
        let cursor = self.popup_cursor;
        let mut rows = col()
            .id("menu-items")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.presentation.commands);
        if count == 0 {
            rows = rows.child(caption(c, "未找到匹配项").px(px(10.)).py(px(8.)));
        }
        let mut row_idx = 0usize;
        for tab_i in matches {
            let tab = &self.tabs[tab_i];
            let title = tab_name(tab);
            let full = tab
                .path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| title.clone());
            let selected = tab_i == self.active && !self.in_settings();
            let active = cursor == Some(row_idx);
            let icon = if tab.viewing() {
                if tab.viewer.as_ref().is_some_and(|v| v.is_image()) {
                    "image"
                } else {
                    "file-text"
                }
            } else if tab.big.is_some() {
                "logs"
            } else if tab.s.lang == "markdown" {
                "file-type"
            } else if tab.s.lang == "svg" {
                "code-xml"
            } else if tab.s.lang == "plain" {
                "file-text"
            } else {
                "file-code"
            };
            let dirty = tab.dirty;
            let error = tab.error.is_some();
            let pinned = tab.s.pin;
            rows = rows.child(
                row()
                    .id(("tab-menu-row", row_idx))
                    .debug_selector(move || format!("menu-items-{row_idx}"))
                    .relative()
                    .h(px(TAB_ROW))
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .gap(px(2.))
                    .pr(px(2.))
                    .when(selected, |b| {
                        b.bg(p.wash).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(9.))
                                .w(px(3.))
                                .h(px(16.))
                                .rounded_full()
                                .bg(p.fill),
                        )
                    })
                    .when(active && !selected, |b| b.bg(p.hover))
                    .when(active, |b| b.aria_active_descendant())
                    .hover(move |b| b.bg(if selected { p.wash } else { p.hover }))
                    .on_mouse_move(c.listener(move |desk, _, _, c| {
                        if desk.popup_cursor != Some(row_idx) {
                            desk.popup_cursor = Some(row_idx);
                            c.notify();
                        }
                    }))
                    .child(
                        row()
                            .id(("tab-menu-item", row_idx))
                            .role(Role::MenuItem)
                            .aria_label(title.clone())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pl(px(10.))
                            .pr(px(4.))
                            .gap(px(9.))
                            .text_size(px(13.))
                            .text_color(p.ink)
                            .cursor_pointer()
                            .when(selected, |b| b.font_weight(FontWeight::MEDIUM))
                            .child(ico(icon, 16.).flex_shrink_0().text_color(if selected {
                                p.accent
                            } else {
                                p.muted
                            }))
                            .child(div().min_w_0().flex_1().truncate().child(title))
                            .when(dirty, |b| {
                                b.child(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(if error { p.warn } else { p.accent }),
                                )
                            })
                            .tooltip(move |w, c| Tooltip::new(full.clone()).build(w, c))
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_mouse_down(
                                MouseButton::Middle,
                                c.listener(move |d, _, w, c| {
                                    c.stop_propagation();
                                    d.run(C::Close(tab_i), w, c);
                                }),
                            )
                            .on_click(c.listener(move |d, _, w, c| {
                                c.stop_propagation();
                                d.run(C::Tab(tab_i), w, c);
                            })),
                    )
                    .child(
                        action(c, "pin", "置顶", C::Pin(tab_i))
                            .debug_selector(move || format!("tab-menu-pin-{row_idx}"))
                            .size(px(28.))
                            .when(pinned, |b| b.text_color(p.accent).bg(p.pressed)),
                    )
                    .child(
                        action(c, "x", "关闭", C::Close(tab_i))
                            .debug_selector(move || format!("tab-menu-close-{row_idx}"))
                            .size(px(28.)),
                    ),
            );
            row_idx += 1;
        }
        if show_settings {
            let title = tr("设置");
            let selected = self.in_settings();
            let active = cursor == Some(row_idx);
            rows = rows.child(
                row()
                    .id(("tab-menu-row", row_idx))
                    .debug_selector(move || format!("menu-items-{row_idx}"))
                    .relative()
                    .h(px(TAB_ROW))
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .gap(px(2.))
                    .pr(px(2.))
                    .when(selected, |b| {
                        b.bg(p.wash).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(9.))
                                .w(px(3.))
                                .h(px(16.))
                                .rounded_full()
                                .bg(p.fill),
                        )
                    })
                    .when(active && !selected, |b| b.bg(p.hover))
                    .when(active, |b| b.aria_active_descendant())
                    .hover(move |b| b.bg(if selected { p.wash } else { p.hover }))
                    .on_mouse_move(c.listener(move |desk, _, _, c| {
                        if desk.popup_cursor != Some(row_idx) {
                            desk.popup_cursor = Some(row_idx);
                            c.notify();
                        }
                    }))
                    .child(
                        row()
                            .id(("tab-menu-item", row_idx))
                            .role(Role::MenuItem)
                            .aria_label(title.clone())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .pl(px(10.))
                            .pr(px(4.))
                            .gap(px(9.))
                            .text_size(px(13.))
                            .text_color(p.ink)
                            .cursor_pointer()
                            .when(selected, |b| b.font_weight(FontWeight::MEDIUM))
                            .child(
                                ico("sliders-horizontal", 16.)
                                    .flex_shrink_0()
                                    .text_color(if selected { p.accent } else { p.muted }),
                            )
                            .child(div().min_w_0().flex_1().truncate().child(title))
                            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                            .on_mouse_down(
                                MouseButton::Middle,
                                c.listener(|d, _, w, c| {
                                    c.stop_propagation();
                                    d.run(C::CloseSettings, w, c);
                                }),
                            )
                            .on_click(c.listener(|d, _, w, c| {
                                c.stop_propagation();
                                d.run(C::ShowSettings, w, c);
                            })),
                    )
                    .child(
                        action(c, "x", "关闭", C::CloseSettings)
                            .debug_selector(move || format!("tab-menu-close-{row_idx}"))
                            .size(px(28.)),
                    ),
            );
        }
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(c.listener(|d, _, w, c| {
                        c.stop_propagation();
                        w.prevent_default();
                        d.dismiss(w, c);
                    })),
            )
            .child(
                col()
                    .id("fluent-menu")
                    .debug_selector(|| "fluent-menu".to_owned())
                    .role(Role::Menu)
                    .aria_label(tr("所有标签页"))
                    .track_focus(&self.popup_focus)
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(menu_w))
                    .h(px(menu_h))
                    .occlude()
                    .bg(p.surface)
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.control_edge())
                    .shadow_lg()
                    .overflow_hidden()
                    .p(px(PAD - 1.))
                    .child(
                        div()
                            .h(px(SEARCH))
                            .flex_shrink_0()
                            .p(px(4.))
                            .child(self.field_icon("tabs", "search")),
                    )
                    .child(
                        rows.vertical_scrollbar(&self.presentation.commands)
                            .id("tabs-list"),
                    ),
            )
    }

    pub(super) fn command_menu(&self, c: &Cx, width: f32, height: f32, editor_x: f32) -> Div {
        if self.panel == P::Tabs {
            return self.tab_menu(c, width, height);
        }
        let p = colors(c);
        let search = self.panel == P::Commands;
        let root = self.menu_items(None, c);
        let field_h = if search { SEARCH } else { 0. };
        let max_w = (width - 2. * MARGIN).max(1.);
        let max_h = (height - 2. * MARGIN).max(1.);
        let query = search && !self.field("command", c).is_empty();
        let flyout = self
            .action_menu
            .as_deref()
            .filter(|_| self.panel == P::Flyout);
        let root_w = if let Some(menu) = flyout {
            menu.width
        } else if query {
            340.
        } else if self.panel == P::Popup {
            256.
        } else {
            228.0f32
        }
        .min(max_w);
        let root_h = (rows_height(&root).max(ROW) + field_h + 2. * PAD).min(max_h.min(540.));
        let (x, y) = if let Some(menu) = flyout {
            menu.origin(root_w, root_h, height)
        } else if search {
            (
                editor_x + 10.,
                if self.zen || self.quick { 50. } else { 96. },
            )
        } else {
            (
                f32::from(self.popup_anchor.x),
                f32::from(self.popup_anchor.y),
            )
        };
        let x = x.clamp(MARGIN, (width - root_w - MARGIN).max(MARGIN));
        let y = y.clamp(MARGIN, (height - root_h - MARGIN).max(MARGIN));
        let row_offset = |rows: &[Entry], cursor: Option<usize>, scroll: &ScrollHandle| {
            let chosen = cursor.unwrap_or_default().min(rows.len());
            rows_height(&rows[..chosen])
                + if rows.get(chosen).is_some_and(|e| e.divider) {
                    DIVIDER
                } else {
                    0.
                }
                + f32::from(scroll.offset().y)
        };
        let mut row_y =
            y + field_h + row_offset(&root, self.popup_cursor, &self.presentation.commands);
        let frame = |id: &'static str, x: f32, y: f32, w: f32, h: f32| {
            col()
                .id(id)
                .debug_selector(move || id.to_owned())
                .role(Role::Menu)
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .occlude()
                .bg(p.surface)
                .rounded(px(8.))
                .border_1()
                .border_color(p.control_edge())
                .shadow_lg()
                .overflow_hidden()
                .p(px(PAD - 1.))
        };
        let mut overlay = div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(c.listener(|d, _, w, c| {
                        c.stop_propagation();
                        w.prevent_default();
                        d.dismiss(w, c);
                    })),
            )
            .child(
                frame("fluent-menu", x, y, root_w, root_h)
                    .aria_label(tr(match self.panel {
                        P::Commands => "全部命令",
                        P::Popup => "标签操作",
                        P::Flyout => flyout.map_or("更多命令", |m| m.title),
                        _ => "编辑菜单",
                    }))
                    .track_focus(&self.popup_focus)
                    .when(search, |b| {
                        b.child(
                            div()
                                .h(px(SEARCH))
                                .flex_shrink_0()
                                .p(px(4.))
                                .child(self.field_icon("command", "search")),
                        )
                    })
                    .child(self.menu_rows(root, 0, c)),
            );
        let (mut parent_x, mut parent_w) = (x, root_w);
        for (i, branch) in self.menu_branch.iter().enumerate() {
            let entries = self.menu_items(Some(branch.group), c);
            let h = (rows_height(&entries) + 2. * PAD).min(max_h);
            let y = row_y.clamp(MARGIN, (height - h - MARGIN).max(MARGIN));
            let right = width - parent_x - parent_w - MARGIN;
            let left = parent_x - MARGIN;
            let room = right.max(left);
            let w = match branch.group {
                Group::Translate => 185.,
                Group::AI => room.clamp(214., 250.),
                _ => room.clamp(240., 324.),
            }
            .min(max_w);
            let reserve = if branch.group == Group::AI { 185. } else { 0. };
            let next = if right >= w + reserve || right >= left {
                parent_x + parent_w - 1.
            } else {
                parent_x - w + 1.
            };
            parent_x = next.clamp(MARGIN, (width - w - MARGIN).max(MARGIN));
            parent_w = w;
            row_y = y + row_offset(&entries, branch.cursor, &branch.scroll);
            let id = if i == 0 {
                "fluent-submenu"
            } else {
                "translation-menu"
            };
            overlay = overlay.child(frame(id, parent_x, y, w, h).child(self.menu_rows(
                entries,
                i + 1,
                c,
            )));
        }
        overlay
    }
}
