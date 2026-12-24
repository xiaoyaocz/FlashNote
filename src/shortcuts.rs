use crate::{app::Desk, platform::HotkeyKind};
use anyhow::{Result, bail, ensure};
use gpui_kit::{Context, Keystroke, KeystrokeEvent, Modifiers, Window};
use std::collections::HashMap;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ModifiersMask {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl ModifiersMask {
    pub const fn is_empty(self) -> bool {
        !self.ctrl && !self.alt && !self.shift && !self.win
    }

    pub const fn any(self) -> bool {
        !self.is_empty()
    }

    pub const fn from_gpui(m: Modifiers) -> Self {
        Self {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
            win: m.platform,
        }
    }

    pub fn tokens(self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(4);
        if self.ctrl {
            out.push("Ctrl");
        }
        if self.alt {
            out.push("Alt");
        }
        if self.shift {
            out.push("Shift");
        }
        if self.win {
            out.push("Win");
        }
        out
    }

    fn to_storage_prefix(self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("ctrl-");
        }
        if self.alt {
            s.push_str("alt-");
        }
        if self.shift {
            s.push_str("shift-");
        }
        if self.win {
            s.push_str("win-");
        }
        s
    }

    fn to_win32(self) -> u32 {
        let mut flags = MOD_NOREPEAT;
        if self.ctrl {
            flags |= MOD_CONTROL;
        }
        if self.alt {
            flags |= MOD_ALT;
        }
        if self.shift {
            flags |= MOD_SHIFT;
        }
        if self.win {
            flags |= MOD_WIN;
        }
        flags
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Letter(char),
    Digit(u8),
    Function(u8),
    Space,
    Tab,
    Enter,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    Backquote,
}

impl Key {
    pub fn display_label(self) -> &'static str {
        match self {
            Key::Letter(c) => match c {
                'A' => "A",
                'B' => "B",
                'C' => "C",
                'D' => "D",
                'E' => "E",
                'F' => "F",
                'G' => "G",
                'H' => "H",
                'I' => "I",
                'J' => "J",
                'K' => "K",
                'L' => "L",
                'M' => "M",
                'N' => "N",
                'O' => "O",
                'P' => "P",
                'Q' => "Q",
                'R' => "R",
                'S' => "S",
                'T' => "T",
                'U' => "U",
                'V' => "V",
                'W' => "W",
                'X' => "X",
                'Y' => "Y",
                'Z' => "Z",
                _ => "?",
            },
            Key::Digit(n) => match n {
                0 => "0",
                1 => "1",
                2 => "2",
                3 => "3",
                4 => "4",
                5 => "5",
                6 => "6",
                7 => "7",
                8 => "8",
                9 => "9",
                _ => "?",
            },
            Key::Function(n) => match n {
                1 => "F1",
                2 => "F2",
                3 => "F3",
                4 => "F4",
                5 => "F5",
                6 => "F6",
                7 => "F7",
                8 => "F8",
                9 => "F9",
                10 => "F10",
                11 => "F11",
                12 => "F12",
                13 => "F13",
                14 => "F14",
                15 => "F15",
                16 => "F16",
                17 => "F17",
                18 => "F18",
                19 => "F19",
                20 => "F20",
                21 => "F21",
                22 => "F22",
                23 => "F23",
                24 => "F24",
                _ => "?",
            },
            Key::Space => "Space",
            Key::Tab => "Tab",
            Key::Enter => "Enter",
            Key::Backspace => "Backspace",
            Key::Delete => "Delete",
            Key::Insert => "Insert",
            Key::Home => "Home",
            Key::End => "End",
            Key::PageUp => "PgUp",
            Key::PageDown => "PgDn",
            Key::Up => "↑",
            Key::Down => "↓",
            Key::Left => "←",
            Key::Right => "→",
            Key::Minus => "-",
            Key::Equal => "=",
            Key::BracketLeft => "[",
            Key::BracketRight => "]",
            Key::Backslash => "\\",
            Key::Semicolon => ";",
            Key::Quote => "'",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Slash => "/",
            Key::Backquote => "`",
        }
    }

    fn storage_label(self) -> String {
        match self {
            Key::Letter(c) => c.to_ascii_lowercase().to_string(),
            Key::Digit(n) => n.to_string(),
            Key::Function(n) => format!("f{n}"),
            Key::Space => "space".into(),
            Key::Tab => "tab".into(),
            Key::Enter => "enter".into(),
            Key::Backspace => "backspace".into(),
            Key::Delete => "delete".into(),
            Key::Insert => "insert".into(),
            Key::Home => "home".into(),
            Key::End => "end".into(),
            Key::PageUp => "pageup".into(),
            Key::PageDown => "pagedown".into(),
            Key::Up => "up".into(),
            Key::Down => "down".into(),
            Key::Left => "left".into(),
            Key::Right => "right".into(),
            Key::Minus => "-".into(),
            Key::Equal => "=".into(),
            Key::BracketLeft => "[".into(),
            Key::BracketRight => "]".into(),
            Key::Backslash => "\\".into(),
            Key::Semicolon => ";".into(),
            Key::Quote => "'".into(),
            Key::Comma => ",".into(),
            Key::Period => ".".into(),
            Key::Slash => "/".into(),
            Key::Backquote => "`".into(),
        }
    }

    fn to_vk(self) -> u32 {
        match self {
            Key::Letter(c) => c as u32,
            Key::Digit(n) => (b'0' + n) as u32,
            Key::Function(n) => VK_F1 as u32 + u32::from(n - 1),
            Key::Space => VK_SPACE as u32,
            Key::Tab => VK_TAB as u32,
            Key::Enter => VK_RETURN as u32,
            Key::Backspace => VK_BACK as u32,
            Key::Delete => VK_DELETE as u32,
            Key::Insert => VK_INSERT as u32,
            Key::Home => VK_HOME as u32,
            Key::End => VK_END as u32,
            Key::PageUp => VK_PRIOR as u32,
            Key::PageDown => VK_NEXT as u32,
            Key::Up => VK_UP as u32,
            Key::Down => VK_DOWN as u32,
            Key::Left => VK_LEFT as u32,
            Key::Right => VK_RIGHT as u32,
            Key::Minus => VK_OEM_MINUS as u32,
            Key::Equal => VK_OEM_PLUS as u32,
            Key::BracketLeft => VK_OEM_4 as u32,
            Key::BracketRight => VK_OEM_6 as u32,
            Key::Backslash => VK_OEM_5 as u32,
            Key::Semicolon => VK_OEM_1 as u32,
            Key::Quote => VK_OEM_7 as u32,
            Key::Comma => VK_OEM_COMMA as u32,
            Key::Period => VK_OEM_PERIOD as u32,
            Key::Slash => VK_OEM_2 as u32,
            Key::Backquote => VK_OEM_3 as u32,
        }
    }

    /// Parse a single key token, optionally returning `true` when the token
    /// represents a Windows shifted glyph (e.g. `")"`, `"!"`, `"{"`, `"+"`).
    fn parse_token(raw: &str, allow_shifted_glyph: bool) -> Option<(Self, bool)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if allow_shifted_glyph {
            let shifted = match trimmed {
                ")" => Some(Key::Digit(0)),
                "!" => Some(Key::Digit(1)),
                "@" => Some(Key::Digit(2)),
                "#" => Some(Key::Digit(3)),
                "$" => Some(Key::Digit(4)),
                "%" => Some(Key::Digit(5)),
                "^" => Some(Key::Digit(6)),
                "&" => Some(Key::Digit(7)),
                "*" => Some(Key::Digit(8)),
                "(" => Some(Key::Digit(9)),
                "~" => Some(Key::Backquote),
                "_" => Some(Key::Minus),
                "+" => Some(Key::Equal),
                "{" => Some(Key::BracketLeft),
                "}" => Some(Key::BracketRight),
                "|" => Some(Key::Backslash),
                ":" => Some(Key::Semicolon),
                "\"" => Some(Key::Quote),
                "<" => Some(Key::Comma),
                ">" => Some(Key::Period),
                "?" => Some(Key::Slash),
                _ => None,
            };
            if let Some(key) = shifted {
                return Some((key, true));
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        let key = match lower.as_str() {
            "space" => Key::Space,
            "tab" => Key::Tab,
            "enter" | "return" => Key::Enter,
            "backspace" | "back" => Key::Backspace,
            "delete" | "del" => Key::Delete,
            "insert" | "ins" => Key::Insert,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "pgup" => Key::PageUp,
            "pagedown" | "pgdn" => Key::PageDown,
            "up" | "↑" => Key::Up,
            "down" | "↓" => Key::Down,
            "left" | "←" => Key::Left,
            "right" | "→" => Key::Right,
            "-" | "minus" => Key::Minus,
            "=" | "equal" | "plus" => Key::Equal,
            "[" => Key::BracketLeft,
            "]" => Key::BracketRight,
            "\\" => Key::Backslash,
            ";" => Key::Semicolon,
            "'" => Key::Quote,
            "," => Key::Comma,
            "." => Key::Period,
            "/" => Key::Slash,
            "`" | "backquote" | "grave" => Key::Backquote,
            // Allow `Ctrl++` or `Win+~` when explicitly typed/loaded in legacy strings.
            "+" => Key::Equal,
            "~" => return Some((Key::Backquote, true)),
            s if s.starts_with('f') && s.len() >= 2 => {
                let n = s[1..].parse::<u8>().ok()?;
                if (1..=24).contains(&n) {
                    Key::Function(n)
                } else {
                    return None;
                }
            }
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_lowercase() {
                    Key::Letter((b as char).to_ascii_uppercase())
                } else if b.is_ascii_digit() {
                    Key::Digit(b - b'0')
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        Some((key, false))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub mods: ModifiersMask,
    pub key: Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutScope {
    InApp,
    Global,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShortcutFilter {
    #[default]
    All,
    Bound,
    Modified,
}

impl Shortcut {
    pub fn from_gpui_keystroke(k: &Keystroke) -> Option<Self> {
        let lower = k.key.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "" | "escape"
                | "control"
                | "ctrl"
                | "alt"
                | "shift"
                | "meta"
                | "super"
                | "win"
                | "platform"
                | "function"
                | "capslock"
        ) {
            return None;
        }
        let (key, implied_shift) = Key::parse_token(&k.key, true)?;
        let mut mods = ModifiersMask::from_gpui(k.modifiers);
        mods.shift |= implied_shift;
        Some(Self { mods, key })
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let mut rest = raw.trim();
        ensure!(!rest.is_empty(), "快捷键不能为空");
        let mut mods = ModifiersMask::default();
        loop {
            let lower = rest.to_ascii_lowercase();
            let mut matched = None;
            for (prefix, kind) in [
                ("control", 0u8),
                ("ctrl", 0),
                ("alt", 1),
                ("shift", 2),
                ("super", 3),
                ("meta", 3),
                ("win", 3),
            ] {
                if let Some(after) = lower.strip_prefix(prefix)
                    && let Some(sep) = after.chars().next()
                    && (sep == '+' || sep == '-')
                {
                    let offset = prefix.len() + sep.len_utf8();
                    matched = Some((kind, &rest[offset..]));
                    break;
                }
            }
            if let Some((kind, next)) = matched {
                match kind {
                    0 => {
                        ensure!(!mods.ctrl, "快捷键包含重复的 Ctrl 修饰键");
                        mods.ctrl = true;
                    }
                    1 => {
                        ensure!(!mods.alt, "快捷键包含重复的 Alt 修饰键");
                        mods.alt = true;
                    }
                    2 => {
                        ensure!(!mods.shift, "快捷键包含重复的 Shift 修饰键");
                        mods.shift = true;
                    }
                    _ => {
                        ensure!(!mods.win, "快捷键包含重复的 Win 修饰键");
                        mods.win = true;
                    }
                }
                rest = next.trim_start();
            } else {
                break;
            }
        }
        ensure!(!rest.is_empty(), "请继续按下主键，不能只包含修饰键");
        let lower_tail = rest.to_ascii_lowercase();
        ensure!(
            !matches!(
                lower_tail.as_str(),
                "ctrl" | "control" | "alt" | "shift" | "win" | "super" | "meta"
            ),
            "请继续按下主键，不能只包含修饰键"
        );
        let Some((key, implied_shift)) = Key::parse_token(rest, false) else {
            bail!("不支持的按键：{rest}");
        };
        mods.shift |= implied_shift;
        Ok(Self { mods, key })
    }

    pub fn to_storage(self) -> String {
        format!("{}{}", self.mods.to_storage_prefix(), self.key.storage_label())
    }

    pub fn display_tokens(self) -> Vec<&'static str> {
        let mut out = self.mods.tokens();
        out.push(self.key.display_label());
        out
    }

    pub fn to_display(self) -> String {
        self.display_tokens().join("+")
    }

    pub fn validate(self, scope: ShortcutScope) -> Result<()> {
        let m = self.mods;
        match scope {
            ShortcutScope::InApp => {
                ensure!(!m.win, "应用内快捷键不能包含 Win 键");
                ensure!(
                    m.ctrl || m.alt || matches!(self.key, Key::Function(_)),
                    "请搭配 Ctrl、Alt 或使用功能键 F1–F24"
                );
                if m.ctrl && !m.alt && !m.shift && self.key == Key::Space {
                    bail!("请避开输入法切换快捷键");
                }
                if (m.alt && !m.ctrl && !m.shift && matches!(self.key, Key::Tab | Key::Function(4) | Key::Space))
                    || (m.ctrl && m.alt && !m.shift && self.key == Key::Delete)
                {
                    bail!("该组合为系统保留快捷键");
                }
                if m.ctrl
                    && !m.alt
                    && ((!m.shift
                        && matches!(
                            self.key,
                            Key::Letter('C' | 'V' | 'X' | 'A' | 'Z' | 'Y')
                        ))
                        || (m.shift && self.key == Key::Letter('Z')))
                {
                    bail!("该组合为系统编辑保留快捷键");
                }
            }
            ShortcutScope::Global => {
                ensure!(
                    m.any(),
                    "全局快捷键至少需要一个修饰键（Ctrl、Alt、Shift 或 Win）"
                );
                if !m.ctrl && !m.alt && !m.win && m.shift && !matches!(self.key, Key::Function(_)) {
                    bail!("不能仅使用 Shift 搭配普通字符键作为全局快捷键");
                }
                if (m.alt && !m.ctrl && !m.shift && !m.win && matches!(self.key, Key::Tab | Key::Function(4)))
                    || (m.ctrl && m.alt && !m.shift && !m.win && self.key == Key::Delete)
                    || (m.win && !m.ctrl && !m.alt && !m.shift && self.key == Key::Letter('L'))
                    || (m.ctrl && !m.alt && !m.shift && !m.win && self.key == Key::Space)
                {
                    bail!("该组合为系统保留快捷键");
                }
            }
        }
        Ok(())
    }

    pub fn to_win32_hotkey(self) -> Result<(u32, u32)> {
        self.validate(ShortcutScope::Global)?;
        Ok((self.mods.to_win32(), self.key.to_vk()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutCategory {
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
    App,
}

impl ShortcutCategory {
    pub const ALL: &'static [Self] = &[
        Self::File,
        Self::Edit,
        Self::Find,
        Self::View,
        Self::Tabs,
        Self::Notes,
        Self::Text,
        Self::Markdown,
        Self::Marks,
        Self::Tools,
        Self::AI,
        Self::App,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::File => "文件",
            Self::Edit => "编辑",
            Self::Find => "查找",
            Self::View => "视图",
            Self::Tabs => "标签页",
            Self::Notes => "笔记",
            Self::Text => "文本处理",
            Self::Markdown => "Markdown",
            Self::Marks => "书签与标记",
            Self::Tools => "工具",
            Self::AI => "AI 助手",
            Self::App => "窗口与设置",
        }
    }
}

pub struct CommandMeta {
    pub id: &'static str,
    pub label: &'static str,
    pub legacy_labels: &'static [&'static str],
    pub category: ShortcutCategory,
    pub default_key: &'static str,
    pub bindable: bool,
}

const fn meta(
    id: &'static str,
    label: &'static str,
    category: ShortcutCategory,
    default_key: &'static str,
) -> CommandMeta {
    CommandMeta {
        id,
        label,
        legacy_labels: &[],
        category,
        default_key,
        bindable: true,
    }
}

const fn meta_legacy(
    id: &'static str,
    label: &'static str,
    legacy_labels: &'static [&'static str],
    category: ShortcutCategory,
    default_key: &'static str,
) -> CommandMeta {
    CommandMeta {
        id,
        label,
        legacy_labels,
        category,
        default_key,
        bindable: true,
    }
}

const fn meta_fixed(
    id: &'static str,
    label: &'static str,
    category: ShortcutCategory,
    default_key: &'static str,
) -> CommandMeta {
    CommandMeta {
        id,
        label,
        legacy_labels: &[],
        category,
        default_key,
        bindable: false,
    }
}

pub const DEFAULT_SHOW_HOTKEY: &str = "Ctrl+Alt+F";
pub const DEFAULT_QUICK_HOTKEY: &str = "Ctrl+Alt+N";

pub const COMMAND_SPECS: &[CommandMeta] = {
    use ShortcutCategory::*;
    &[
        // File
        meta("file.new", "新建笔记", File, "ctrl-n"),
        meta("file.open", "打开文件…", File, "ctrl-o"),
        meta("file.save", "保存", File, "ctrl-s"),
        meta("file.save_elevated", "以管理员身份保存", File, ""),
        meta("file.save_as", "另存为…", File, "ctrl-shift-s"),
        meta("file.save_all", "保存全部", File, "ctrl-alt-s"),
        meta("file.rename", "重命名或移动笔记", File, "f2"),
        meta("file.reload", "重新载入", File, "ctrl-r"),
        meta("file.reveal", "在文件夹中显示", File, ""),
        meta("file.copy_path", "复制文件路径", File, ""),
        meta("file.compare", "与磁盘文件比较", File, ""),
        meta("file.discard", "放弃修改", File, ""),
        meta("file.print", "打印与预览", File, "ctrl-alt-p"),
        meta("file.export_html", "导出 HTML", File, ""),
        meta("file.export_pdf", "导出 PDF", File, ""),
        meta("file.readonly", "设为只读 / 恢复编辑", File, ""),
        meta("file.autosave_external", "自动保存外部文件", File, ""),
        meta("media.export_png_1x", "导出 PNG (1x)", File, ""),
        meta("media.export_png_2x", "导出 PNG (2x)", File, ""),
        meta("media.export_png_3x", "导出 PNG (3x)", File, ""),
        // Edit
        meta_fixed("edit.undo", "撤销", Edit, ""),
        meta_fixed("edit.redo", "重做", Edit, ""),
        meta_fixed("edit.copy", "复制选区", Edit, ""),
        meta("edit.word_complete", "文内单词补全", Edit, "ctrl-alt-space"),
        meta("edit.move_up", "移动行到上方", Edit, "alt-up"),
        meta("edit.move_down", "移动行到下方", Edit, "alt-down"),
        meta("edit.duplicate_line", "复制行", Edit, "ctrl-d"),
        meta("edit.delete_line", "删除行", Edit, "ctrl-shift-k"),
        meta("edit.comment", "注释 / 取消注释", Edit, "ctrl-/"),
        meta("edit.indent", "增加缩进", Edit, "ctrl-]"),
        meta("edit.outdent", "减少缩进", Edit, "ctrl-["),
        meta("edit.insert_datetime", "插入时间和日期", Edit, "f5"),
        // Find
        meta("find.find", "查找", Find, "ctrl-f"),
        meta("find.replace", "替换", Find, "ctrl-h"),
        meta("find.next", "查找下一处", Find, "f3"),
        meta("find.prev", "查找上一处", Find, "shift-f3"),
        meta("find.filter", "只看匹配行", Find, "ctrl-alt-v"),
        meta("find.batch", "跨文件查找和替换", Find, "ctrl-shift-f"),
        meta("find.go", "跳转到行列或字节", Find, "ctrl-g"),
        // View
        meta("view.sidebar", "显示 / 隐藏侧栏", View, "ctrl-b"),
        meta("view.hex", "以 HEX 模式查看", View, ""),
        meta("view.document", "文档预览", View, ""),
        meta("view.csv_table", "切换 CSV 表格视图", View, ""),
        meta("view.wrap", "自动换行", View, "alt-z"),
        meta("view.numbers", "显示行号", View, ""),
        meta("view.spaces", "显示空白符", View, ""),
        meta("view.zen", "专注模式", View, "f11"),
        meta("view.topmost", "窗口置顶", View, "ctrl-alt-t"),
        meta("view.zoom_in", "放大", View, "ctrl-="),
        meta("view.zoom_out", "缩小", View, "ctrl--"),
        meta("view.zoom_reset", "重置字号", View, "ctrl-0"),
        meta("view.fold_all", "折叠全部", View, "ctrl-alt-["),
        meta("view.unfold_all", "展开全部", View, "ctrl-alt-]"),
        meta("media.copy_image", "复制图片", View, ""),
        meta("media.copy_svg_data_uri", "复制 SVG Data URI", View, ""),
        meta("media.svg_viewbox", "补全 viewBox", View, ""),
        meta("media.zoom_fit", "适应窗口", View, ""),
        meta("media.zoom_actual", "实际大小", View, ""),
        meta("media.rotate_cw", "顺时针旋转", View, ""),
        meta("media.rotate_ccw", "逆时针旋转", View, ""),
        meta("media.flip_h", "水平翻转", View, ""),
        meta("media.bg_cycle", "切换背景", View, ""),
        meta("media.prev_image", "上一张图片", View, ""),
        meta("media.next_image", "下一张图片", View, ""),
        // Tabs
        meta("tab.close", "关闭标签页", Tabs, "ctrl-w"),
        meta("tab.reopen", "恢复关闭的标签", Tabs, "ctrl-shift-t"),
        meta("tab.next", "切换到下一标签", Tabs, "ctrl-tab"),
        meta("tab.prev", "切换到上一标签", Tabs, "ctrl-shift-tab"),
        meta("tab.pin", "固定 / 取消固定标签", Tabs, ""),
        meta("tab.close_others", "关闭其他标签", Tabs, ""),
        meta("tab.close_all", "关闭全部未固定标签", Tabs, ""),
        meta("tab.move_left", "向左移动标签", Tabs, ""),
        meta("tab.move_right", "向右移动标签", Tabs, ""),
        meta("tab.all", "所有标签", Tabs, ""),
        // Notes
        meta("notes.quick_find", "快速查找笔记", Notes, "ctrl-p"),
        meta("notes.open_folder", "打开默认笔记目录", Notes, ""),
        meta("notes.import", "导入文件为笔记", Notes, ""),
        meta("notes.clip", "摘录或复制到笔记", Notes, "ctrl-shift-n"),
        meta("notes.history", "版本历史", Notes, "ctrl-shift-h"),
        meta("notes.clip_local", "摘录到本机，不加入同步目录", Notes, ""),
        meta("notes.clip_source", "摘录并附文件名和行号", Notes, ""),
        meta("notes.trash", "回收站", Notes, ""),
        meta("notes.sync", "立即同步", Notes, "ctrl-alt-y"),
        // Text
        meta("text.sort_asc", "排序 · 升序", Text, ""),
        meta("text.sort_desc", "排序 · 降序", Text, ""),
        meta("text.sort_natural", "自然排序", Text, ""),
        meta("text.sort_numeric", "数字排序", Text, ""),
        meta("text.sort_column", "按列排序", Text, ""),
        meta("text.unique", "去重", Text, ""),
        meta("text.trim", "清理行尾空白", Text, ""),
        meta("text.upper", "大写", Text, ""),
        meta("text.lower", "小写", Text, ""),
        meta("text.join", "拼接行", Text, ""),
        meta("text.split", "按空白拆分", Text, ""),
        meta("text.line_numbers", "插入行号", Text, ""),
        meta("text.align", "按空格对齐列", Text, ""),
        meta("text.tabify", "空格转 Tab", Text, ""),
        meta("text.untabify", "Tab 转空格", Text, ""),
        meta("text.url_encode", "URL 编码", Text, ""),
        meta("text.url_decode", "URL 解码", Text, ""),
        meta("text.base64_encode", "Base64 编码", Text, ""),
        meta("text.base64_decode", "Base64 解码", Text, ""),
        meta_legacy(
            "text.format",
            "格式化 JSON / SVG / XML",
            &["格式化 JSON", "格式化 SVG / XML"],
            Text,
            "alt-shift-f",
        ),
        meta_legacy(
            "text.minify",
            "压缩 JSON / SVG / XML",
            &["压缩 JSON", "压缩 SVG / XML"],
            Text,
            "",
        ),
        // Markdown
        meta("markdown.convert", "转为 Markdown 笔记", Markdown, ""),
        meta("markdown.preview_toggle", "切换 Markdown 预览", Markdown, "ctrl-shift-v"),
        meta("markdown.preview_only", "只看预览", Markdown, ""),
        meta("markdown.edit_only", "编辑源文", Markdown, ""),
        meta("markdown.linked_scroll", "联动滚动预览", Markdown, ""),
        meta("markdown.heading", "Markdown 标题", Markdown, ""),
        meta("markdown.bold", "Markdown 加粗", Markdown, ""),
        meta("markdown.italic", "Markdown 斜体", Markdown, ""),
        meta("markdown.link", "Markdown 链接", Markdown, ""),
        meta("markdown.strike", "Markdown 删除线", Markdown, ""),
        meta("markdown.quote", "Markdown 引用", Markdown, ""),
        meta("markdown.task", "Markdown 任务列表", Markdown, ""),
        // Marks
        meta("marks.toggle", "添加或移除书签", Marks, "ctrl-f2"),
        meta("marks.next", "下一书签", Marks, "f4"),
        meta("marks.prev", "上一书签", Marks, "shift-f4"),
        meta("marks.orange", "标记选区 · 橙色", Marks, "ctrl-1"),
        meta("marks.green", "标记选区 · 绿色", Marks, "ctrl-2"),
        meta("marks.purple", "标记选区 · 紫色", Marks, "ctrl-3"),
        meta("marks.blue", "标记选区 · 蓝色", Marks, "ctrl-4"),
        meta("marks.pink", "标记选区 · 粉色", Marks, "ctrl-5"),
        meta("marks.clear", "清除全部标记", Marks, "ctrl-shift-0"),
        meta("marks.outline", "文档大纲和书签", Marks, "ctrl-shift-o"),
        // Tools
        meta("tools.open_reference", "打开文本中的文件和行号", Tools, "ctrl-enter"),
        meta("tools.stats", "字符和行统计", Tools, "ctrl-alt-i"),
        meta("tools.language", "选择语言", Tools, "ctrl-k"),
        meta("tools.format", "编码和换行符", Tools, ""),
        meta("tools.calc_copy", "求值 · 复制结果", Tools, "ctrl-alt-c"),
        meta("tools.calc_replace", "求值 · 替换选区", Tools, "ctrl-alt-="),
        meta("tools.calc_insert", "求值 · 在后面插入结果", Tools, "ctrl-alt-enter"),
        // AI
        meta("ai.selection", "AI 处理选区", AI, "ctrl-j"),
        meta("ai.document", "AI 处理全文", AI, ""),
        // App & Settings
        meta_legacy("app.commands", "全部命令", &["命令面板"], App, "ctrl-shift-p"),
        meta("app.help", "帮助和快捷键", App, "f1"),
        meta("app.settings", "设置", App, "ctrl-,"),
        meta("app.settings_dav", "WebDAV 同步设置", App, ""),
        meta("app.settings_ai", "AI 模型设置", App, ""),
        meta("app.settings_system", "文件关联与系统集成", App, ""),
        meta("app.settings_keys", "键盘快捷键", App, ""),
        meta("app.settings_about", "关于 FlashNote", App, ""),
        meta("app.exit", "退出 FlashNote", App, "ctrl-q"),
    ]
};

pub fn command_meta(id: &str) -> Option<&'static CommandMeta> {
    COMMAND_SPECS.iter().find(|m| m.id == id)
}

pub fn default_shortcut(id: &str) -> Option<Shortcut> {
    let m = command_meta(id)?;
    (!m.default_key.is_empty())
        .then(|| Shortcut::parse(m.default_key).ok())
        .flatten()
}

pub fn default_global_shortcut(kind: HotkeyKind) -> Shortcut {
    let raw = match kind {
        HotkeyKind::ToggleWindow => DEFAULT_SHOW_HOTKEY,
        HotkeyKind::QuickNote => DEFAULT_QUICK_HOTKEY,
    };
    Shortcut::parse(raw).expect("valid default global hotkey")
}

pub fn global_label(kind: HotkeyKind) -> &'static str {
    match kind {
        HotkeyKind::ToggleWindow => "全局唤出窗口",
        HotkeyKind::QuickNote => "全局快捷速记",
    }
}

pub fn migrate_settings_keys(keys: &mut HashMap<String, String>) {
    let old = std::mem::take(keys);
    let mut migrated = HashMap::new();
    for (raw_id, raw_value) in old {
        let Some(meta) = COMMAND_SPECS.iter().find(|m| {
            m.id == raw_id
                || m.label == raw_id
                || m.legacy_labels.contains(&raw_id.as_str())
        }) else {
            continue;
        };
        if !meta.bindable {
            continue;
        }
        let trimmed = raw_value.trim();
        if trimmed.is_empty() {
            migrated.insert(meta.id.to_owned(), String::new());
            continue;
        }
        if let Ok(shortcut) = Shortcut::parse(trimmed)
            && shortcut.validate(ShortcutScope::InApp).is_ok()
        {
            let default = default_shortcut(meta.id);
            if default != Some(shortcut) {
                migrated.insert(meta.id.to_owned(), shortcut.to_storage());
            }
        }
    }
    *keys = migrated;
}

pub fn normalize_global_hotkey_string(raw: &mut String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        raw.clear();
        return;
    }
    if let Ok(sc) = Shortcut::parse(trimmed) {
        *raw = sc.to_display();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    InApp(&'static str),
    Global(HotkeyKind),
    Filter,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictOwner {
    InApp {
        id: &'static str,
        label: &'static str,
    },
    Global(HotkeyKind),
}

impl ConflictOwner {
    pub fn display_name(&self) -> String {
        match self {
            ConflictOwner::InApp { label, .. } => crate::i18n::tr(label),
            ConflictOwner::Global(kind) => crate::i18n::tr(global_label(*kind)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ShortcutCapture {
    pub target: CaptureTarget,
    pub live_modifiers: ModifiersMask,
    pub error: Option<String>,
    pub conflict: Option<(Shortcut, ConflictOwner)>,
}

impl Desk {
    pub fn is_capturing_shortcut(&self) -> bool {
        self.shortcut_capture.is_some()
    }

    pub fn effective_shortcut(&self, id: &str) -> Option<Shortcut> {
        let meta = command_meta(id)?;
        if !meta.bindable {
            return (!meta.default_key.is_empty())
                .then(|| Shortcut::parse(meta.default_key).ok())
                .flatten();
        }
        match self.cfg.keys.get(id) {
            Some(v) if v.trim().is_empty() => None,
            Some(v) => Shortcut::parse(v).ok(),
            None => default_shortcut(id),
        }
    }

    pub fn shortcut_display_for(&self, id: &str) -> String {
        self.effective_shortcut(id)
            .map(Shortcut::to_display)
            .unwrap_or_default()
    }

    pub fn tip_with_shortcut(&self, label: &'static str, id: &'static str) -> String {
        let base = crate::i18n::tr(label);
        let key = self.shortcut_display_for(id);
        if key.is_empty() {
            base
        } else {
            format!("{base} · {key}")
        }
    }

    pub fn is_shortcut_modified(&self, id: &str) -> bool {
        self.effective_shortcut(id) != default_shortcut(id)
    }

    pub fn global_shortcut(&self, kind: HotkeyKind) -> Option<Shortcut> {
        let raw = match kind {
            HotkeyKind::ToggleWindow => &self.cfg.show_hotkey,
            HotkeyKind::QuickNote => &self.cfg.quick,
        };
        if raw.trim().is_empty() {
            None
        } else {
            Shortcut::parse(raw).ok()
        }
    }

    pub fn is_global_shortcut_modified(&self, kind: HotkeyKind) -> bool {
        self.global_shortcut(kind) != Some(default_global_shortcut(kind))
    }

    pub fn modified_shortcut_count(&self) -> usize {
        let in_app = COMMAND_SPECS
            .iter()
            .filter(|m| m.bindable && self.is_shortcut_modified(m.id))
            .count();
        let global = [HotkeyKind::ToggleWindow, HotkeyKind::QuickNote]
            .into_iter()
            .filter(|&k| self.is_global_shortcut_modified(k))
            .count();
        in_app + global
    }

    pub fn rebuild_shortcut_index(&mut self) {
        let mut index = HashMap::new();
        for meta in COMMAND_SPECS {
            if !meta.bindable {
                continue;
            }
            if let Some(sc) = self.effective_shortcut(meta.id) {
                index.entry(sc).or_insert(meta.id);
            }
        }
        self.shortcut_index = index;
    }

    pub fn find_shortcut_conflict(
        &self,
        shortcut: Shortcut,
        target: &CaptureTarget,
    ) -> Option<ConflictOwner> {
        match target {
            CaptureTarget::InApp(my_id) => {
                for meta in COMMAND_SPECS {
                    if !meta.bindable || meta.id == *my_id {
                        continue;
                    }
                    if self.effective_shortcut(meta.id) == Some(shortcut) {
                        return Some(ConflictOwner::InApp {
                            id: meta.id,
                            label: meta.label,
                        });
                    }
                }
                if self.cfg.show_hot
                    && self.global_shortcut(HotkeyKind::ToggleWindow) == Some(shortcut)
                {
                    return Some(ConflictOwner::Global(HotkeyKind::ToggleWindow));
                }
                if self.cfg.hot && self.global_shortcut(HotkeyKind::QuickNote) == Some(shortcut) {
                    return Some(ConflictOwner::Global(HotkeyKind::QuickNote));
                }
                None
            }
            CaptureTarget::Global(my_kind) => {
                let other = match my_kind {
                    HotkeyKind::ToggleWindow => HotkeyKind::QuickNote,
                    HotkeyKind::QuickNote => HotkeyKind::ToggleWindow,
                };
                if self.global_shortcut(other) == Some(shortcut) {
                    return Some(ConflictOwner::Global(other));
                }
                for meta in COMMAND_SPECS {
                    if !meta.bindable {
                        continue;
                    }
                    if self.effective_shortcut(meta.id) == Some(shortcut) {
                        return Some(ConflictOwner::InApp {
                            id: meta.id,
                            label: meta.label,
                        });
                    }
                }
                None
            }
            CaptureTarget::Filter => None,
        }
    }

    pub fn start_shortcut_capture(
        &mut self,
        target: CaptureTarget,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        if let Some(hot) = &self.hot {
            hot.suspend();
        }
        self.shortcut_capture = Some(ShortcutCapture {
            target,
            live_modifiers: ModifiersMask::default(),
            error: None,
            conflict: None,
        });
        self.shortcut_recorder_focus.focus(w, c);
        c.notify();
    }

    pub fn cancel_shortcut_capture(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.shortcut_capture.take().is_some() {
            if self.cfg.hot || self.cfg.show_hot {
                self.set_hotkey();
            }
            if self.in_settings() {
                self.settings_focus.focus(w, c);
            }
            c.notify();
        }
    }

    fn current_for_target(&self, target: &CaptureTarget) -> Option<Shortcut> {
        match target {
            CaptureTarget::InApp(id) => self.effective_shortcut(id),
            CaptureTarget::Global(kind) => self.global_shortcut(*kind),
            CaptureTarget::Filter => self.shortcut_key_filter,
        }
    }

    fn set_global_field(&mut self, kind: HotkeyKind, value: String) {
        match kind {
            HotkeyKind::ToggleWindow => self.cfg.show_hotkey = value,
            HotkeyKind::QuickNote => self.cfg.quick = value,
        }
    }

    fn global_enabled(&self, kind: HotkeyKind) -> bool {
        match kind {
            HotkeyKind::ToggleWindow => self.cfg.show_hot,
            HotkeyKind::QuickNote => self.cfg.hot,
        }
    }

    fn set_global_enabled(&mut self, kind: HotkeyKind, enabled: bool) {
        match kind {
            HotkeyKind::ToggleWindow => self.cfg.show_hot = enabled,
            HotkeyKind::QuickNote => self.cfg.hot = enabled,
        }
    }

    fn set_in_app_key(&mut self, id: &'static str, shortcut: Option<Shortcut>) {
        match shortcut {
            Some(sc) => {
                if default_shortcut(id) == Some(sc) {
                    self.cfg.keys.remove(id);
                } else {
                    self.cfg.keys.insert(id.to_owned(), sc.to_storage());
                }
            }
            None => {
                if default_shortcut(id).is_none() {
                    self.cfg.keys.remove(id);
                } else {
                    self.cfg.keys.insert(id.to_owned(), String::new());
                }
            }
        }
    }

    pub fn unbind_shortcut(
        &mut self,
        target: CaptureTarget,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.shortcut_capture = None;
        match target {
            CaptureTarget::InApp(id) => {
                self.set_in_app_key(id, None);
                self.rebuild_shortcut_index();
                self.save_cfg();
                self.announce("已清除快捷键");
            }
            CaptureTarget::Global(kind) => {
                self.set_global_field(kind, String::new());
                self.set_global_enabled(kind, false);
                self.global_hotkey_errors.remove(&kind);
                self.set_hotkey();
                self.save_cfg();
                self.announce("已清除全局快捷键");
            }
            CaptureTarget::Filter => {
                self.shortcut_key_filter = None;
            }
        }
        if self.in_settings() {
            self.settings_focus.focus(w, c);
        }
        c.notify();
    }

    pub fn reset_shortcut(
        &mut self,
        target: CaptureTarget,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.shortcut_capture = None;
        match target {
            CaptureTarget::InApp(id) => {
                self.cfg.keys.remove(id);
                self.rebuild_shortcut_index();
                self.save_cfg();
                self.announce("已恢复默认快捷键");
            }
            CaptureTarget::Global(kind) => {
                let def = default_global_shortcut(kind).to_display();
                self.set_global_field(kind, def);
                self.global_hotkey_errors.remove(&kind);
                self.set_hotkey();
                self.save_cfg();
                self.announce("已恢复默认快捷键");
            }
            CaptureTarget::Filter => {
                self.shortcut_key_filter = None;
            }
        }
        if self.in_settings() {
            self.settings_focus.focus(w, c);
        }
        c.notify();
    }

    pub fn reset_all_shortcuts(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.shortcut_capture = None;
        self.cfg.keys.clear();
        self.cfg.show_hotkey = DEFAULT_SHOW_HOTKEY.to_owned();
        self.cfg.quick = DEFAULT_QUICK_HOTKEY.to_owned();
        self.global_hotkey_errors.clear();
        self.shortcut_key_filter = None;
        self.rebuild_shortcut_index();
        self.set_hotkey();
        self.save_cfg();
        self.announce("已恢复全部默认快捷键");
        if self.in_settings() {
            self.settings_focus.focus(w, c);
        }
        c.notify();
    }

    pub fn handle_shortcut_capture_key(
        &mut self,
        event: &KeystrokeEvent,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        c.stop_propagation();
        w.prevent_default();
        let Some(target) = self.shortcut_capture.as_ref().map(|cap| cap.target.clone()) else {
            return;
        };
        let k = &event.keystroke;
        let m = ModifiersMask::from_gpui(k.modifiers);
        let lower = k.key.trim().to_ascii_lowercase();

        if m.is_empty() && lower == "escape" {
            self.cancel_shortcut_capture(w, c);
            return;
        }
        if m.is_empty() && matches!(lower.as_str(), "backspace" | "delete") {
            self.unbind_shortcut(target, w, c);
            return;
        }

        let Some(shortcut) = Shortcut::from_gpui_keystroke(k) else {
            return;
        };

        if target == CaptureTarget::Filter {
            self.shortcut_key_filter = Some(shortcut);
            self.cancel_shortcut_capture(w, c);
            return;
        }

        let scope = match target {
            CaptureTarget::Global(_) => ShortcutScope::Global,
            _ => ShortcutScope::InApp,
        };
        if let Err(err) = shortcut.validate(scope) {
            if let Some(cap) = self.shortcut_capture.as_mut() {
                cap.error = Some(format!("{err:#}"));
                cap.conflict = None;
            }
            c.notify();
            return;
        }

        if self.current_for_target(&target) == Some(shortcut) {
            self.cancel_shortcut_capture(w, c);
            return;
        }

        if let Some(owner) = self.find_shortcut_conflict(shortcut, &target) {
            if let Some(cap) = self.shortcut_capture.as_mut() {
                cap.conflict = Some((shortcut, owner));
                cap.error = None;
            }
            c.notify();
            return;
        }

        self.apply_captured_shortcut(target, shortcut, None, w, c);
    }

    pub fn confirm_shortcut_conflict(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let Some(cap) = self.shortcut_capture.clone() else {
            return;
        };
        let Some((shortcut, owner)) = cap.conflict else {
            return;
        };
        self.apply_captured_shortcut(cap.target, shortcut, Some(owner), w, c);
    }

    fn apply_captured_shortcut(
        &mut self,
        target: CaptureTarget,
        shortcut: Shortcut,
        replace_owner: Option<ConflictOwner>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let replaced = replace_owner.is_some();
        match target {
            CaptureTarget::InApp(id) => {
                if let Some(owner) = replace_owner {
                    match owner {
                        ConflictOwner::InApp { id: other_id, .. } => {
                            self.set_in_app_key(other_id, None);
                        }
                        ConflictOwner::Global(kind) => {
                            self.set_global_field(kind, String::new());
                            self.set_global_enabled(kind, false);
                            self.global_hotkey_errors.remove(&kind);
                        }
                    }
                }
                self.set_in_app_key(id, Some(shortcut));
                self.rebuild_shortcut_index();
                self.shortcut_capture = None;
                if self.cfg.hot || self.cfg.show_hot {
                    self.set_hotkey();
                }
                self.save_cfg();
                self.announce(if replaced {
                    "已替换快捷键"
                } else {
                    "快捷键已更新"
                });
            }
            CaptureTarget::Global(kind) => {
                let prev_value = match kind {
                    HotkeyKind::ToggleWindow => self.cfg.show_hotkey.clone(),
                    HotkeyKind::QuickNote => self.cfg.quick.clone(),
                };
                self.set_global_field(kind, shortcut.to_display());
                // Test-register immediately if this global hotkey is currently enabled.
                if self.global_enabled(kind) {
                    let probe = self.probe_global_hotkeys();
                    if let Some((_, err)) = probe.into_iter().find(|(k, _)| *k == kind) {
                        self.set_global_field(kind, prev_value);
                        if let Some(cap) = self.shortcut_capture.as_mut() {
                            cap.error = Some(err);
                            cap.conflict = None;
                        }
                        c.notify();
                        return;
                    }
                }
                if let Some(owner) = replace_owner {
                    match owner {
                        ConflictOwner::InApp { id: other_id, .. } => {
                            self.set_in_app_key(other_id, None);
                            self.rebuild_shortcut_index();
                        }
                        ConflictOwner::Global(other_kind) => {
                            self.set_global_field(other_kind, String::new());
                            self.set_global_enabled(other_kind, false);
                            self.global_hotkey_errors.remove(&other_kind);
                        }
                    }
                }
                self.global_hotkey_errors.remove(&kind);
                self.shortcut_capture = None;
                self.set_hotkey();
                self.save_cfg();
                self.announce(if replaced {
                    "已替换快捷键"
                } else {
                    "全局快捷键已更新"
                });
            }
            CaptureTarget::Filter => {
                self.shortcut_key_filter = Some(shortcut);
                self.cancel_shortcut_capture(w, c);
                return;
            }
        }
        if self.in_settings() {
            self.settings_focus.focus(w, c);
        }
        c.notify();
    }

    fn probe_global_hotkeys(&mut self) -> Vec<(HotkeyKind, String)> {
        let mut parsed = Vec::new();
        let mut errors = Vec::new();
        for kind in [HotkeyKind::ToggleWindow, HotkeyKind::QuickNote] {
            if !self.global_enabled(kind) {
                continue;
            }
            let raw = match kind {
                HotkeyKind::ToggleWindow => self.cfg.show_hotkey.trim(),
                HotkeyKind::QuickNote => self.cfg.quick.trim(),
            };
            if raw.is_empty() {
                continue;
            }
            match parse_hotkey(raw) {
                Ok((mods, vk)) => parsed.push((kind, mods, vk)),
                Err(e) => errors.push((kind, format!("{e:#}"))),
            }
        }
        if parsed.is_empty() {
            if let Some(hot) = &self.hot {
                hot.suspend();
            }
            return errors;
        }
        if self.hot.is_none() {
            match crate::platform::Hotkey::start(self.incoming.clone()) {
                Ok(hot) => self.hot = Some(hot),
                Err(e) => {
                    errors.push((HotkeyKind::ToggleWindow, format!("热键线程启动失败：{e}")));
                    return errors;
                }
            }
        }
        if let Some(hot) = &self.hot {
            errors.extend(hot.sync(&parsed));
        }
        errors
    }
}

pub fn parse_hotkey(key: &str) -> Result<(u32, u32)> {
    Shortcut::parse(key)?.to_win32_hotkey()
}

#[cfg(test)]
pub fn validate_unique_defaults() -> Result<()> {
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_keys: HashMap<Shortcut, &'static str> = HashMap::new();
    for kind in [HotkeyKind::ToggleWindow, HotkeyKind::QuickNote] {
        let sc = default_global_shortcut(kind);
        sc.validate(ShortcutScope::Global)?;
        if let Some(prev) = seen_keys.insert(sc, global_label(kind)) {
            bail!("默认快捷键冲突：{} 与 {prev} ({})", global_label(kind), sc.to_display());
        }
    }
    for meta in COMMAND_SPECS {
        ensure!(seen_ids.insert(meta.id), "重复的命令 ID：{}", meta.id);
        if meta.default_key.is_empty() {
            continue;
        }
        let sc = Shortcut::parse(meta.default_key)?;
        sc.validate(ShortcutScope::InApp)?;
        if let Some(prev) = seen_keys.insert(sc, meta.id) {
            bail!("默认快捷键冲突：{} 与 {prev} ({})", meta.id, sc.to_display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(key: &str, ctrl: bool, alt: bool, shift: bool, platform: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control: ctrl,
                alt,
                shift,
                platform,
                function: false,
            },
            key: key.to_string(),
            key_char: None,
        }
    }

    #[test]
    fn default_command_table_is_unique_valid_and_conflict_free() {
        validate_unique_defaults().unwrap();
    }

    #[test]
    fn parses_delimiters_modifier_order_and_symbol_keys() {
        assert_eq!(Shortcut::parse("Ctrl+Alt+F").unwrap().to_storage(), "ctrl-alt-f");
        assert_eq!(Shortcut::parse("alt-ctrl-f").unwrap().to_storage(), "ctrl-alt-f");
        assert_eq!(Shortcut::parse("ctrl-shift-f12").unwrap().to_display(), "Ctrl+Shift+F12");
        assert_eq!(Shortcut::parse("ctrl--").unwrap().to_display(), "Ctrl+-");
        assert_eq!(Shortcut::parse("Ctrl+-").unwrap().to_storage(), "ctrl--");
        assert_eq!(Shortcut::parse("Ctrl+alt--").unwrap().to_storage(), "ctrl-alt--");
        assert_eq!(Shortcut::parse("Ctrl+=").unwrap().to_display(), "Ctrl+=");
        assert_eq!(Shortcut::parse("Ctrl++").unwrap().to_display(), "Ctrl+=");
        assert_eq!(Shortcut::parse("Win+`").unwrap().to_display(), "Win+`");
        assert_eq!(Shortcut::parse("shift-f3").unwrap().to_display(), "Shift+F3");
        assert!(Shortcut::parse("Ctrl+").is_err());
        assert!(Shortcut::parse("Ctrl+Shift").is_err());
        assert!(Shortcut::parse("Ctrl+UnknownKey").is_err());
        assert!(Shortcut::parse("Ctrl+Ctrl+A").is_err());
    }

    #[test]
    fn normalizes_windows_shifted_glyphs_back_to_canonical_keys() {
        let cases = [
            (")", "0"),
            ("!", "1"),
            ("@", "2"),
            ("#", "3"),
            ("$", "4"),
            ("%", "5"),
            ("^", "6"),
            ("&", "7"),
            ("*", "8"),
            ("(", "9"),
            ("~", "`"),
            ("_", "-"),
            ("+", "="),
            ("{", "["),
            ("}", "]"),
            ("|", "\\"),
            (":", ";"),
            ("\"", "'"),
            ("<", ","),
            (">", "."),
            ("?", "/"),
        ];
        for (shifted, base) in cases {
            let from_win = Shortcut::from_gpui_keystroke(&ks(shifted, true, false, false, false))
                .unwrap_or_else(|| panic!("failed shifted {shifted}"));
            let canonical = Shortcut::from_gpui_keystroke(&ks(base, true, false, true, false))
                .unwrap_or_else(|| panic!("failed base {base}"));
            assert_eq!(from_win, canonical, "{shifted} vs Shift+{base}");
        }
        assert!(Shortcut::from_gpui_keystroke(&ks("escape", false, false, false, false)).is_none());
        assert!(Shortcut::from_gpui_keystroke(&ks("control", true, false, false, false)).is_none());
    }

    #[test]
    fn validates_in_app_and_global_scopes() {
        assert!(Shortcut::parse("shift-f3").unwrap().validate(ShortcutScope::InApp).is_ok());
        assert!(Shortcut::parse("shift-f4").unwrap().validate(ShortcutScope::InApp).is_ok());
        assert!(Shortcut::parse("f1").unwrap().validate(ShortcutScope::InApp).is_ok());
        assert!(Shortcut::parse("a").unwrap().validate(ShortcutScope::InApp).is_err());
        assert!(Shortcut::parse("win-a").unwrap().validate(ShortcutScope::InApp).is_err());
        assert!(Shortcut::parse("ctrl-space").unwrap().validate(ShortcutScope::InApp).is_err());
        assert!(Shortcut::parse("alt-tab").unwrap().validate(ShortcutScope::InApp).is_err());
        assert!(Shortcut::parse("alt-f4").unwrap().validate(ShortcutScope::InApp).is_err());
        assert!(Shortcut::parse("ctrl-c").unwrap().validate(ShortcutScope::InApp).is_err());
        assert!(Shortcut::parse("ctrl-shift-z").unwrap().validate(ShortcutScope::InApp).is_err());

        assert!(Shortcut::parse("Ctrl+Alt+F").unwrap().validate(ShortcutScope::Global).is_ok());
        assert!(Shortcut::parse("Alt+Space").unwrap().validate(ShortcutScope::Global).is_ok());
        assert!(Shortcut::parse("Shift+F5").unwrap().validate(ShortcutScope::Global).is_ok());
        assert!(Shortcut::parse("Shift+A").unwrap().validate(ShortcutScope::Global).is_err());
        assert!(Shortcut::parse("F1").unwrap().validate(ShortcutScope::Global).is_err());
        assert!(Shortcut::parse("Alt+Tab").unwrap().validate(ShortcutScope::Global).is_err());
        assert!(Shortcut::parse("Alt+F4").unwrap().validate(ShortcutScope::Global).is_err());
        assert!(Shortcut::parse("Win+L").unwrap().validate(ShortcutScope::Global).is_err());
        assert!(Shortcut::parse("Ctrl+Space").unwrap().validate(ShortcutScope::Global).is_err());
    }

    #[test]
    fn migrates_legacy_chinese_keys_to_stable_ids() {
        let mut keys = HashMap::new();
        keys.insert("新建笔记".into(), "Alt+Ctrl+F9".into());
        keys.insert("命令面板".into(), "Ctrl+Shift+M".into());
        keys.insert("格式化 JSON".into(), "ctrl-alt-j".into());
        keys.insert("打开文件…".into(), "".into());
        keys.insert("保存".into(), "ctrl-s".into()); // matches default -> pruned
        keys.insert("不存在的旧命令".into(), "ctrl-alt-z".into());
        keys.insert("查找".into(), "ctrl-c".into()); // invalid editing reserved -> dropped

        migrate_settings_keys(&mut keys);

        assert_eq!(keys.get("file.new").map(String::as_str), Some("ctrl-alt-f9"));
        assert_eq!(keys.get("app.commands").map(String::as_str), Some("ctrl-shift-m"));
        assert_eq!(keys.get("text.format").map(String::as_str), Some("ctrl-alt-j"));
        assert_eq!(keys.get("file.open").map(String::as_str), Some(""));
        assert!(!keys.contains_key("file.save"));
        assert!(!keys.contains_key("不存在的旧命令"));
        assert!(!keys.contains_key("find.find"));
    }

    #[test]
    fn parse_hotkey_supports_common_keys_and_rejects_invalid_combos() {
        assert_eq!(
            parse_hotkey("Ctrl+Alt+F").unwrap(),
            (MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, b'F' as u32)
        );
        assert_eq!(
            parse_hotkey("Alt+Space").unwrap(),
            (MOD_NOREPEAT | MOD_ALT, VK_SPACE as u32)
        );
        assert_eq!(
            parse_hotkey("ctrl-shift-f12").unwrap(),
            (MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, VK_F12 as u32)
        );
        assert_eq!(
            parse_hotkey("Win+`").unwrap(),
            (MOD_NOREPEAT | MOD_WIN, VK_OEM_3 as u32)
        );
        assert_eq!(
            parse_hotkey("Ctrl+Alt+-").unwrap(),
            (MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, VK_OEM_MINUS as u32)
        );
        assert_eq!(
            parse_hotkey("Ctrl+Alt+Up").unwrap(),
            (MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, VK_UP as u32)
        );
        assert_eq!(
            parse_hotkey("Ctrl+Shift+Insert").unwrap(),
            (MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, VK_INSERT as u32)
        );
        assert!(parse_hotkey("Alt+Tab").is_err());
        assert!(parse_hotkey("F1").is_err());
        assert!(parse_hotkey("A").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Ctrl+UnknownKey").is_err());
    }
}
