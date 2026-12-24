use crate::{
    app::Desk,
    markup, platform,
    text::{self, Transform},
};
use anyhow::{Context as _, Result, bail, ensure};
use flash_store::{Encoding, Eol};
use gpui_kit::{
    component::input::{EditorState, RopeExt},
    *,
};
use std::{ops::Range, path::PathBuf, sync::atomic::Ordering};

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
pub enum Panel {
    None,
    Commands,
    EditorMenu,
    Flyout,
    Find,
    AI,
    History,
    Compare,
    Results,
    Batch,
    Language,
    Format,
    Prompt,
    Go,
    Outline,
    Tabs,
    Sync,
    Popup,
    Help,
}
impl Panel {
    pub fn is_menu(self) -> bool {
        matches!(
            self,
            Self::Popup | Self::Commands | Self::EditorMenu | Self::Flyout | Self::Tabs
        )
    }

    pub fn is_tool(self) -> bool {
        !self.is_menu() && !matches!(self, Self::None | Self::Find | Self::Prompt | Self::Go)
    }
}
pub const LIBRARY_NOTES: usize = 0;
pub const LIBRARY_RECENT: usize = 1;
pub const LIBRARY_STARRED: usize = 2;
pub const LIBRARY_TRASH: usize = 3;

#[derive(Clone, Debug)]
pub enum MediaCmd {
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ZoomActual,
    Rotate(bool),
    FlipH,
    BgCycle,
    CopyImage,
    Sibling(i8),
    ExportSvgPng(u8),
    CopySvgDataUri,
    SvgNormalizeViewBox,
    SvgSelectColor(usize, usize),
    SvgGotoError,
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Media(MediaCmd),
    New,
    Open,
    OpenPath(PathBuf),
    OpenExternal(PathBuf),
    Save,
    SaveElevated,
    SaveAll,
    SaveAs,
    Reload,
    Hex,
    Document,
    CsvTable,
    LargeEdit,
    LargeNotice(bool),
    Reopen,
    Print,
    Export(bool),
    Reveal,
    RevealPath(PathBuf),
    CopyPath,
    CopyNotePath(PathBuf),
    Import,
    CopyNote,
    ClipLocal,
    ClipSource,
    Rename,
    RenameNote(String),
    Name,
    NameNote(String),
    SaveNoteAs(String),
    Trash(String),
    Restore(String),
    Star(String),
    History,
    Version(i64),
    UseVersion(i64),
    Migrate,
    ConvertBatch(Encoding),
    DirEncoding(Option<Encoding>),
    Batch(bool),
    Encoding(Encoding, bool),
    Eol(Eol),
    Bom,
    Close(usize),
    Tab(usize),
    Pin(usize),
    NextTab(bool),
    CloseOthers,
    Left,
    Right,
    CloseAll,
    Sidebar,
    Library(usize),
    ToggleNoteGroup(String),
    QuickFind,
    Language(String),
    Panel(Panel),
    Preview(u8),
    Refresh,
    Toggle(&'static str),
    Zoom(f32),
    Theme(u8),
    Material(crate::material::Material),
    Dismiss,
    Discard,
    Edit(Transform),
    Undo,
    Redo,
    Word,
    MarkDown,
    Copy,
    Next(bool),
    Replace(bool),
    Jump,
    Filter,
    CancelSearch,
    ExportHits,
    Hit(usize),
    Page(i8),
    Tail,
    Bookmark,
    NextMark(bool),
    GotoMark(usize),
    GoLine(u32),
    Compare,
    AcceptDisk,
    KeepMine,
    Settings(u8),
    ShowSettings,
    CloseSettings,
    Apply,
    PickFolder,
    RefreshIntegration,
    OpenDefaults,
    OpenAliasSettings,
    FormatFilter(u8),
    ToggleFormat(String),
    ToggleFormatGroup(flash_windows::FormatGroup),
    AddCustomFormat,
    ApplyFormats,
    ClearFormats,
    RefreshStartup,
    SetStartup(bool),
    OpenStartupSettings,
    ShortcutStartCapture(crate::shortcuts::CaptureTarget),
    ShortcutCancelCapture,
    ShortcutUnbind(crate::shortcuts::CaptureTarget),
    ShortcutReset(crate::shortcuts::CaptureTarget),
    ShortcutResetAll,
    ShortcutConfirmConflict,
    ShortcutSetFilter(crate::shortcuts::ShortcutFilter),
    ShortcutClearKeyFilter,
    SaveAI,
    SetAiProvider(crate::app::AiProvider),
    PicccLogin,
    PicccCancelLogin,
    PicccReopenBrowser,
    PicccOpenSetup,
    PicccLogout,
    PicccRefresh,
    PicccSelectModel(String),
    DismissPicccPromo,
    OpenPicccUrl(&'static str),
    Forget(bool),
    AI(bool),
    AIQuick(&'static str),
    NewChat,
    AIHistory,
    AIResume(usize),
    AICheckDelete(Option<usize>),
    AIDelete(usize),
    AIUndo,
    AIScope(crate::remote::agent::ContextScope),
    AIApplyChange,
    AIDiscardChange,
    AIToggleDiff,
    AIToggleThinking(usize),
    AIToggleStep(usize, usize),
    AICreateNote(usize),
    AIApplyHighlight,
    AISaveChangeAsNote,
    AIContinue,
    AIRefTab(String),
    AIRefNote(String),
    AIRemoveRef(String),
    AIToggleHunk(usize),
    StopQuick,
    Think(crate::remote::agent::Thinking),
    SendAI,
    ApplyAI(bool),
    PromptAI(String),
    StopAI,
    CopyAI,
    CopyTurn(usize),
    Test,
    PreviewSync,
    Connect,
    Sync,
    CancelSync,
    Resolve(String, flash_sync::Resolution),
    CheckDeletes,
    Conflict(usize),
    ClearHistory,
    ClearRecent,
    SetFormat(&'static str),
    SetFont(String),
    SetCodeFont(String),
    SetSyncInterval(u64),
    Exit,
    SearchFlag(u8),
    PromptColumn,
    Column,
    CopyNew,
    CurrentFolder,
    Locale(&'static str),
    Calculate(u8),
    AiRegex,
    ClearMessage,
    CloseCombo,
    HitPage(i8),
    MarkGroup(u8),
    Fold(bool),
    OpenReference,
    InsertList(String),
    Stats,
    Help,
}
impl Desk {
    pub(crate) fn command_for_id(&self, id: &str) -> Option<Cmd> {
        use super::commands::Panel as P;
        use Cmd::*;
        Some(match id {
            "file.new" => New,
            "file.open" => Open,
            "file.save" => Save,
            "file.save_elevated" => SaveElevated,
            "file.save_as" => SaveAs,
            "file.save_all" => SaveAll,
            "file.rename" => Name,
            "file.reload" => Reload,
            "view.hex" => Hex,
            "view.document" => Document,
            "view.csv_table" => CsvTable,
            "tab.close" => Close(self.active),
            "tab.reopen" => Reopen,
            "tab.next" => NextTab(false),
            "tab.prev" => NextTab(true),
            "tab.pin" => Pin(self.active),
            "tab.close_others" => CloseOthers,
            "tab.close_all" => CloseAll,
            "tab.move_left" => Left,
            "tab.move_right" => Right,
            "tab.all" => Panel(P::Tabs),
            "notes.quick_find" => QuickFind,
            "app.commands" => Panel(P::Commands),
            "view.sidebar" => Sidebar,
            "file.reveal" => Reveal,
            "file.copy_path" => CopyPath,
            "notes.open_folder" => CurrentFolder,
            "notes.import" => Import,
            "notes.clip" => CopyNote,
            "markdown.convert" => MarkDown,
            "notes.history" => History,
            "notes.clip_local" => ClipLocal,
            "notes.clip_source" => ClipSource,
            "file.compare" => Compare,
            "file.discard" => Discard,
            "notes.trash" => Library(LIBRARY_TRASH),
            "file.print" => Print,
            "file.export_html" => Export(false),
            "file.export_pdf" => Export(true),
            "find.find" => Panel(P::Find),
            "find.replace" => Panel(P::Find),
            "find.next" => Next(false),
            "find.prev" => Next(true),
            "find.filter" => Filter,
            "find.batch" => Batch(false),
            "find.go" => Panel(P::Go),
            "marks.toggle" => Bookmark,
            "marks.next" => NextMark(false),
            "marks.prev" => NextMark(true),
            "marks.orange" => MarkGroup(1),
            "marks.green" => MarkGroup(2),
            "marks.purple" => MarkGroup(3),
            "marks.blue" => MarkGroup(4),
            "marks.pink" => MarkGroup(5),
            "marks.clear" => MarkGroup(0),
            "view.fold_all" => Fold(true),
            "view.unfold_all" => Fold(false),
            "tools.open_reference" => OpenReference,
            "tools.stats" => Stats,
            "marks.outline" => Panel(P::Outline),
            "tools.language" => Panel(P::Language),
            "tools.format" => Panel(P::Format),
            "markdown.preview_toggle" => Preview(3),
            "markdown.preview_only" => Preview(2),
            "markdown.edit_only" => Preview(0),
            "markdown.linked_scroll" => Toggle("linked"),
            "app.help" => Help,
            "ai.selection" => AI(false),
            "ai.document" => AI(true),
            "notes.sync" => Sync,
            "view.wrap" => Toggle("wrap"),
            "view.numbers" => Toggle("numbers"),
            "view.spaces" => Toggle("spaces"),
            "file.readonly" => Toggle("readonly"),
            "file.autosave_external" => Toggle("external"),
            "view.zen" => Toggle("zen"),
            "view.topmost" => Toggle("top"),
            "edit.word_complete" => Word,
            "edit.copy" => Copy,
            "view.zoom_in" => Zoom(1.),
            "view.zoom_out" => Zoom(-1.),
            "view.zoom_reset" => Zoom(0.),
            "edit.undo" => Undo,
            "edit.redo" => Redo,
            "edit.move_up" => Edit(Transform::Up),
            "edit.move_down" => Edit(Transform::Down),
            "edit.duplicate_line" => Edit(Transform::Duplicate),
            "edit.delete_line" => Edit(Transform::Delete),
            "edit.comment" => Edit(Transform::Comment),
            "edit.indent" => Edit(Transform::Indent),
            "edit.outdent" => Edit(Transform::Outdent),
            "text.sort_asc" => Edit(Transform::Sort),
            "text.sort_desc" => Edit(Transform::Desc),
            "text.sort_natural" => Edit(Transform::Natural),
            "text.sort_numeric" => Edit(Transform::Numeric),
            "text.sort_column" => PromptColumn,
            "text.unique" => Edit(Transform::Unique),
            "text.trim" => Edit(Transform::Trim),
            "text.upper" => Edit(Transform::Upper),
            "text.lower" => Edit(Transform::Lower),
            "text.join" => Edit(Transform::Join),
            "text.split" => Edit(Transform::Split),
            "text.line_numbers" => Edit(Transform::Number),
            "text.align" => Edit(Transform::Align),
            "text.tabify" => Edit(Transform::Tabify),
            "text.untabify" => Edit(Transform::Untabify),
            "tools.calc_copy" => Calculate(0),
            "tools.calc_replace" => Calculate(1),
            "tools.calc_insert" => Calculate(2),
            "text.url_encode" => Edit(Transform::Url),
            "text.url_decode" => Edit(Transform::Unurl),
            "text.base64_encode" => Edit(Transform::Base64),
            "text.base64_decode" => Edit(Transform::Unbase64),
            "text.format" => Edit(Transform::Pretty),
            "text.minify" => Edit(Transform::Minify),
            "media.export_png_1x" => Media(MediaCmd::ExportSvgPng(1)),
            "media.export_png_2x" => Media(MediaCmd::ExportSvgPng(2)),
            "media.export_png_3x" => Media(MediaCmd::ExportSvgPng(3)),
            "media.copy_image" => Media(MediaCmd::CopyImage),
            "media.copy_svg_data_uri" => Media(MediaCmd::CopySvgDataUri),
            "media.svg_viewbox" => Media(MediaCmd::SvgNormalizeViewBox),
            "media.zoom_fit" => Media(MediaCmd::ZoomFit),
            "media.zoom_actual" => Media(MediaCmd::ZoomActual),
            "media.rotate_cw" => Media(MediaCmd::Rotate(true)),
            "media.rotate_ccw" => Media(MediaCmd::Rotate(false)),
            "media.flip_h" => Media(MediaCmd::FlipH),
            "media.bg_cycle" => Media(MediaCmd::BgCycle),
            "media.prev_image" => Media(MediaCmd::Sibling(-1)),
            "media.next_image" => Media(MediaCmd::Sibling(1)),
            "edit.insert_datetime" => Edit(Transform::Now),
            "markdown.heading" => Edit(Transform::Heading),
            "markdown.bold" => Edit(Transform::Bold),
            "markdown.italic" => Edit(Transform::Italic),
            "markdown.link" => Edit(Transform::Link),
            "markdown.strike" => Edit(Transform::Strike),
            "markdown.quote" => Edit(Transform::Quote),
            "markdown.task" => Edit(Transform::Task),
            "app.settings" => ShowSettings,
            "app.settings_dav" => Settings(1),
            "app.settings_ai" => Settings(2),
            "app.settings_system" => Settings(3),
            "app.settings_keys" => Settings(4),
            "app.settings_about" => Settings(8),
            "app.exit" => Exit,
            _ => return None,
        })
    }
    fn catalog(&self) -> Vec<(&'static str, &'static str, Cmd)> {
        use super::commands::Panel as P;
        use Cmd::*;
        vec![
            ("file.new", "新建笔记", New),
            ("file.open", "打开文件…", Open),
            ("file.save", "保存", Save),
            ("file.save_elevated", "以管理员身份保存", SaveElevated),
            ("file.save_as", "另存为…", SaveAs),
            ("file.save_all", "保存全部", SaveAll),
            ("file.rename", "重命名或移动笔记", Name),
            ("file.reload", "重新载入", Reload),
            ("view.hex", "以 HEX 模式查看", Hex),
            ("view.document", "文档预览", Document),
            ("view.csv_table", "切换 CSV 表格视图", CsvTable),
            ("tab.close", "关闭标签页", Close(self.active)),
            ("tab.reopen", "恢复关闭的标签", Reopen),
            ("tab.next", "切换到下一标签", NextTab(false)),
            ("tab.prev", "切换到上一标签", NextTab(true)),
            ("tab.pin", "固定 / 取消固定标签", Pin(self.active)),
            ("tab.close_others", "关闭其他标签", CloseOthers),
            ("tab.close_all", "关闭全部未固定标签", CloseAll),
            ("tab.move_left", "向左移动标签", Left),
            ("tab.move_right", "向右移动标签", Right),
            ("tab.all", "所有标签", Panel(P::Tabs)),
            ("notes.quick_find", "快速查找笔记", QuickFind),
            ("app.commands", "全部命令", Panel(P::Commands)),
            ("view.sidebar", "显示 / 隐藏侧栏", Sidebar),
            ("file.reveal", "在文件夹中显示", Reveal),
            ("file.copy_path", "复制文件路径", CopyPath),
            ("notes.open_folder", "打开默认笔记目录", CurrentFolder),
            ("notes.import", "导入文件为笔记", Import),
            ("notes.clip", "摘录或复制到笔记", CopyNote),
            ("markdown.convert", "转为 Markdown 笔记", MarkDown),
            ("notes.history", "版本历史", History),
            ("notes.clip_local", "摘录到本机，不加入同步目录", ClipLocal),
            ("notes.clip_source", "摘录并附文件名和行号", ClipSource),
            ("file.compare", "与磁盘文件比较", Compare),
            ("file.discard", "放弃修改", Discard),
            ("notes.trash", "回收站", Library(LIBRARY_TRASH)),
            ("file.print", "打印与预览", Print),
            ("file.export_html", "导出 HTML", Export(false)),
            ("file.export_pdf", "导出 PDF", Export(true)),
            ("find.find", "查找", Panel(P::Find)),
            ("find.replace", "替换", Panel(P::Find)),
            ("find.next", "查找下一处", Next(false)),
            ("find.prev", "查找上一处", Next(true)),
            ("find.filter", "只看匹配行", Filter),
            ("find.batch", "跨文件查找和替换", Batch(false)),
            ("find.go", "跳转到行列或字节", Panel(P::Go)),
            ("marks.toggle", "添加或移除书签", Bookmark),
            ("marks.next", "下一书签", NextMark(false)),
            ("marks.prev", "上一书签", NextMark(true)),
            ("marks.orange", "标记选区 · 橙色", MarkGroup(1)),
            ("marks.green", "标记选区 · 绿色", MarkGroup(2)),
            ("marks.purple", "标记选区 · 紫色", MarkGroup(3)),
            ("marks.blue", "标记选区 · 蓝色", MarkGroup(4)),
            ("marks.pink", "标记选区 · 粉色", MarkGroup(5)),
            ("marks.clear", "清除全部标记", MarkGroup(0)),
            ("view.fold_all", "折叠全部", Fold(true)),
            ("view.unfold_all", "展开全部", Fold(false)),
            ("tools.open_reference", "打开文本中的文件和行号", OpenReference),
            ("tools.stats", "字符和行统计", Stats),
            ("marks.outline", "文档大纲和书签", Panel(P::Outline)),
            ("tools.language", "选择语言", Panel(P::Language)),
            ("tools.format", "编码和换行符", Panel(P::Format)),
            ("markdown.preview_toggle", "切换 Markdown 预览", Preview(3)),
            ("markdown.preview_only", "只看预览", Preview(2)),
            ("markdown.edit_only", "编辑源文", Preview(0)),
            ("markdown.linked_scroll", "联动滚动预览", Toggle("linked")),
            ("app.help", "帮助和快捷键", Help),
            ("ai.selection", "AI 处理选区", AI(false)),
            ("ai.document", "AI 处理全文", AI(true)),
            ("notes.sync", "立即同步", Sync),
            ("view.wrap", "自动换行", Toggle("wrap")),
            ("view.numbers", "显示行号", Toggle("numbers")),
            ("view.spaces", "显示空白符", Toggle("spaces")),
            ("file.readonly", "设为只读 / 恢复编辑", Toggle("readonly")),
            ("file.autosave_external", "自动保存外部文件", Toggle("external")),
            ("view.zen", "专注模式", Toggle("zen")),
            ("view.topmost", "窗口置顶", Toggle("top")),
            ("edit.word_complete", "文内单词补全", Word),
            ("edit.copy", "复制选区", Copy),
            ("view.zoom_in", "放大", Zoom(1.)),
            ("view.zoom_out", "缩小", Zoom(-1.)),
            ("view.zoom_reset", "重置字号", Zoom(0.)),
            ("edit.undo", "撤销", Undo),
            ("edit.redo", "重做", Redo),
            ("edit.move_up", "移动行到上方", Edit(Transform::Up)),
            ("edit.move_down", "移动行到下方", Edit(Transform::Down)),
            ("edit.duplicate_line", "复制行", Edit(Transform::Duplicate)),
            ("edit.delete_line", "删除行", Edit(Transform::Delete)),
            ("edit.comment", "注释 / 取消注释", Edit(Transform::Comment)),
            ("edit.indent", "增加缩进", Edit(Transform::Indent)),
            ("edit.outdent", "减少缩进", Edit(Transform::Outdent)),
            ("text.sort_asc", "排序 · 升序", Edit(Transform::Sort)),
            ("text.sort_desc", "排序 · 降序", Edit(Transform::Desc)),
            ("text.sort_natural", "自然排序", Edit(Transform::Natural)),
            ("text.sort_numeric", "数字排序", Edit(Transform::Numeric)),
            ("text.sort_column", "按列排序", PromptColumn),
            ("text.unique", "去重", Edit(Transform::Unique)),
            ("text.trim", "清理行尾空白", Edit(Transform::Trim)),
            ("text.upper", "大写", Edit(Transform::Upper)),
            ("text.lower", "小写", Edit(Transform::Lower)),
            ("text.join", "拼接行", Edit(Transform::Join)),
            ("text.split", "按空白拆分", Edit(Transform::Split)),
            ("text.line_numbers", "插入行号", Edit(Transform::Number)),
            ("text.align", "按空格对齐列", Edit(Transform::Align)),
            ("text.tabify", "空格转 Tab", Edit(Transform::Tabify)),
            ("text.untabify", "Tab 转空格", Edit(Transform::Untabify)),
            ("tools.calc_copy", "求值 · 复制结果", Calculate(0)),
            ("tools.calc_replace", "求值 · 替换选区", Calculate(1)),
            ("tools.calc_insert", "求值 · 在后面插入结果", Calculate(2)),
            ("text.url_encode", "URL 编码", Edit(Transform::Url)),
            ("text.url_decode", "URL 解码", Edit(Transform::Unurl)),
            ("text.base64_encode", "Base64 编码", Edit(Transform::Base64)),
            ("text.base64_decode", "Base64 解码", Edit(Transform::Unbase64)),
            ("text.format", "格式化 JSON", Edit(Transform::Pretty)),
            ("text.minify", "压缩 JSON", Edit(Transform::Minify)),
            ("text.format", "格式化 SVG / XML", Edit(Transform::Pretty)),
            ("text.minify", "压缩 SVG / XML", Edit(Transform::Minify)),
            ("media.export_png_1x", "导出 PNG (1x)", Media(MediaCmd::ExportSvgPng(1))),
            ("media.export_png_2x", "导出 PNG (2x)", Media(MediaCmd::ExportSvgPng(2))),
            ("media.export_png_3x", "导出 PNG (3x)", Media(MediaCmd::ExportSvgPng(3))),
            ("media.copy_image", "复制图片", Media(MediaCmd::CopyImage)),
            ("media.copy_svg_data_uri", "复制 SVG Data URI", Media(MediaCmd::CopySvgDataUri)),
            ("media.svg_viewbox", "补全 viewBox", Media(MediaCmd::SvgNormalizeViewBox)),
            ("media.zoom_fit", "适应窗口", Media(MediaCmd::ZoomFit)),
            ("media.zoom_actual", "实际大小", Media(MediaCmd::ZoomActual)),
            ("media.rotate_cw", "顺时针旋转", Media(MediaCmd::Rotate(true))),
            ("media.rotate_ccw", "逆时针旋转", Media(MediaCmd::Rotate(false))),
            ("media.flip_h", "水平翻转", Media(MediaCmd::FlipH)),
            ("media.bg_cycle", "切换背景", Media(MediaCmd::BgCycle)),
            ("media.prev_image", "上一张图片", Media(MediaCmd::Sibling(-1))),
            ("media.next_image", "下一张图片", Media(MediaCmd::Sibling(1))),
            ("edit.insert_datetime", "插入时间和日期", Edit(Transform::Now)),
            ("markdown.heading", "Markdown 标题", Edit(Transform::Heading)),
            ("markdown.bold", "Markdown 加粗", Edit(Transform::Bold)),
            ("markdown.italic", "Markdown 斜体", Edit(Transform::Italic)),
            ("markdown.link", "Markdown 链接", Edit(Transform::Link)),
            ("markdown.strike", "Markdown 删除线", Edit(Transform::Strike)),
            ("markdown.quote", "Markdown 引用", Edit(Transform::Quote)),
            ("markdown.task", "Markdown 任务列表", Edit(Transform::Task)),
            ("app.settings", "设置", ShowSettings),
            ("app.settings_dav", "WebDAV 同步设置", Settings(1)),
            ("app.settings_ai", "AI 模型设置", Settings(2)),
            ("app.settings_system", "文件关联与系统集成", Settings(3)),
            ("app.settings_keys", "键盘快捷键", Settings(4)),
            ("app.settings_about", "关于 FlashNote", Settings(8)),
            ("app.exit", "退出 FlashNote", Exit),
        ]
    }
    pub fn actions(&self, c: &App) -> Vec<(&'static str, String, Cmd)> {
        self.filtered_actions(c, |_| true)
    }
    pub(crate) fn filtered_actions(
        &self,
        c: &App,
        include: impl Fn(&Cmd) -> bool,
    ) -> Vec<(&'static str, String, Cmd)> {
        let query = if self.panel == Panel::Commands {
            self.field("command", c).to_lowercase()
        } else {
            String::new()
        };
        let shortcut_query = query.replace('+', "-");
        self.catalog()
            .into_iter()
            .filter(|(_, _, cmd)| include(cmd))
            .filter(|(_, l, cmd)| match cmd {
                Cmd::Document => self.tab().viewer.is_some(),
                Cmd::CsvTable => crate::csv_view::is_csv(&self.tab().s.lang) && !self.tab().hex(),
                Cmd::Edit(Transform::Pretty | Transform::Minify) if l.contains("SVG / XML") => {
                    matches!(self.tab().s.lang.as_str(), "svg" | "xml") && !self.tab().hex()
                }
                Cmd::Edit(Transform::Pretty | Transform::Minify) if l.contains("JSON") => {
                    !matches!(self.tab().s.lang.as_str(), "svg" | "xml")
                }
                Cmd::Media(
                    MediaCmd::ExportSvgPng(_)
                    | MediaCmd::CopySvgDataUri
                    | MediaCmd::SvgNormalizeViewBox,
                ) => self.tab().s.lang == "svg" && !self.tab().hex(),
                Cmd::Media(MediaCmd::CopyImage) => {
                    (self.tab().viewing()
                        && self.tab().viewer.as_ref().is_some_and(|v| v.is_image()))
                        || (self.tab().s.lang == "svg" && !self.tab().hex())
                }
                Cmd::Media(MediaCmd::Rotate(_) | MediaCmd::FlipH | MediaCmd::Sibling(_)) => {
                    self.tab().viewing() && self.tab().viewer.as_ref().is_some_and(|v| v.is_image())
                }
                Cmd::Media(MediaCmd::ZoomFit | MediaCmd::ZoomActual | MediaCmd::BgCycle) => {
                    (self.tab().viewing()
                        && self.tab().viewer.as_ref().is_some_and(|v| v.is_image()))
                        || (self.tab().s.lang == "svg" && self.tab().s.view != 0)
                }
                Cmd::SaveElevated => {
                    !crate::platform::is_elevated()
                        && self.tab().path().is_some()
                        && self.tab().big.is_none()
                        && !self.tab().viewing()
                }
                _ => true,
            })
            .map(|(id, l, cmd)| (l, self.shortcut_display_for(id), cmd))
            .filter(|(l, k, _)| {
                let k_lower = k.to_lowercase();
                let k_hyphen = k_lower.replace('+', "-");
                query.is_empty()
                    || l.to_lowercase().contains(&query)
                    || crate::i18n::tr(l).to_lowercase().contains(&query)
                    || k_lower.contains(&query)
                    || k_hyphen.contains(&shortcut_query)
            })
            .collect()
    }
    pub fn key(&mut self, event: &KeystrokeEvent, w: &mut Window, c: &mut Context<Self>) {
        if self.is_capturing_shortcut() {
            self.handle_shortcut_capture_key(event, w, c);
            return;
        }
        if self.tabs.is_empty() {
            return;
        }
        let k = &event.keystroke;
        let m = k.modifiers;
        if self.combo_key(k, w, c) || w.context_stack().iter().any(|k| k.contains("PopupMenu")) {
            return;
        }
        if self.panel.is_menu() {
            self.menu_key(k, w, c);
            return;
        }
        if k.key == "escape"
            && self.panel == Panel::None
            && !self.in_settings()
            && self.tab().quick_ai.is_some()
            && !self.tab().editor.read(c).is_composing()
        {
            self.run(Cmd::StopQuick, w, c);
            c.stop_propagation();
            w.prevent_default();
            return;
        }
        if matches!(self.panel, Panel::Prompt | Panel::Go) && k.key != "escape" {
            // Keep editor shortcuts from mutating a document behind a modal.
            if k.key == "tab" {
                let field = if self.panel == Panel::Go {
                    "jump"
                } else {
                    "value"
                };
                let handles = [
                    self.fields[field].read(c).focus_handle(c),
                    self.dialog_buttons[0].clone(),
                    self.dialog_buttons[1].clone(),
                ];
                let old = handles.iter().position(|h| h.is_focused(w)).unwrap_or(0);
                handles[(old + if m.shift { 2 } else { 1 }) % 3].focus(w, c);
                c.stop_propagation();
                w.prevent_default();
            }
            return;
        }
        if self.tab().editor.read(c).is_composing() || self.csv_is_composing(c) {
            return;
        }
        if self.csv_is_editing(w, c) {
            if m.control && !m.alt && !m.shift && k.key.eq_ignore_ascii_case("s") {
                let _ = self.commit_csv_edit(None, w, c);
                c.stop_propagation();
                w.prevent_default();
                self.run(Cmd::Save, w, c);
            }
            return;
        }
        if self.tab().csv.active()
            && self.tab().writable()
            && !m.control
            && !m.alt
            && !m.shift
            && k.key.eq_ignore_ascii_case("f2")
        {
            return;
        }
        let navigating = self.tab().viewing()
            && !self.in_settings()
            && self.panel == Panel::None
            && self.tool_focus.is_focused(w);
        if !m.control
            && !m.alt
            && !navigating
            && !matches!(k.key.as_str(), "escape" | "enter" | "up" | "down")
            && !is_function_key(&k.key)
        {
            return;
        }
        let key = format!(
            "{}{}{}{}",
            if m.control { "ctrl-" } else { "" },
            if m.alt { "alt-" } else { "" },
            if m.shift { "shift-" } else { "" },
            k.key.to_ascii_lowercase()
        );
        if self
            .fields
            .values()
            .any(|f| f.read(c).focus_handle(c).is_focused(w) && f.read(c).is_composing())
        {
            return;
        }
        let editor = self.tab().editor.read(c);
        if self.panel == Panel::Results
            && matches!(key.as_str(), "up" | "down")
            && !self.results.is_empty()
        {
            let n = self.results.len();
            self.presentation.chosen =
                (self.presentation.chosen + if key == "up" { n - 1 } else { 1 }) % n;
            self.presentation
                .commands
                .scroll_to_item(self.presentation.chosen + 2);
            c.stop_propagation();
            w.prevent_default();
            c.notify();
            return;
        }
        let writing = editor.focus_handle(c).is_focused(w);
        let cmd = if key == "escape" {
            Some(Cmd::Dismiss)
        } else if writing && key == "shift-f10" {
            self.popup_anchor = editor
                .cursor_layout()
                .map(|(r, _)| r.bottom_left())
                .unwrap_or_else(|| editor.input_bounds().center());
            Some(Cmd::Panel(Panel::EditorMenu))
        } else if navigating
            && self.tab().viewer.as_ref().is_some_and(|v| v.is_image())
            && matches!(key.as_str(), "left" | "right" | "r" | "shift-r" | "0" | "1")
        {
            Some(Cmd::Media(match key.as_str() {
                "left" => MediaCmd::Sibling(-1),
                "right" => MediaCmd::Sibling(1),
                "r" => MediaCmd::Rotate(true),
                "shift-r" => MediaCmd::Rotate(false),
                "0" => MediaCmd::ZoomFit,
                _ => MediaCmd::ZoomActual,
            }))
        } else if navigating
            && matches!(
                key.as_str(),
                "pageup"
                    | "pagedown"
                    | "ctrl-home"
                    | "ctrl-end"
                    | "ctrl-pageup"
                    | "ctrl-pagedown"
                    | "left"
                    | "right"
            )
        {
            Some(Cmd::Page(match key.as_str() {
                "ctrl-home" => -2,
                "ctrl-end" => 2,
                "pageup" | "ctrl-pageup" | "left" => -1,
                _ => 1,
            }))
        } else if writing
            && self.tab().big.is_some()
            && matches!(
                key.as_str(),
                "ctrl-home" | "ctrl-end" | "ctrl-pageup" | "ctrl-pagedown"
            )
        {
            Some(Cmd::Page(match key.as_str() {
                "ctrl-home" => -2,
                "ctrl-end" => 2,
                "ctrl-pageup" => -1,
                _ => 1,
            }))
        } else if key == "enter" && self.panel == Panel::Results && !self.results.is_empty() {
            Some(Cmd::Hit(
                self.presentation.chosen.min(self.results.len() - 1),
            ))
        } else if key == "ctrl-c"
            && writing
            && self.tab().big.is_some()
            && !editor.selected_range().is_empty()
        {
            Some(Cmd::Copy)
        } else if self.tab().csv.active()
            && self.tab().writable()
            && matches!(key.as_str(), "ctrl-z" | "ctrl-y" | "ctrl-shift-z")
        {
            Some(if key == "ctrl-z" {
                Cmd::Undo
            } else {
                Cmd::Redo
            })
        } else if key == "enter"
            && writing
            && self.tab().s.lang == "markdown"
            && self.tab().writable()
        {
            self.continue_markdown(c).map(Cmd::InsertList)
        } else if m.platform {
            return;
        } else if !m.control && !m.alt && !is_function_key(&k.key) {
            None
        } else {
            crate::shortcuts::Shortcut::from_gpui_keystroke(k)
                .and_then(|sc| self.shortcut_index.get(&sc).copied())
                .and_then(|id| self.command_for_id(id))
        };
        if let Some(cmd) = cmd {
            let cmd = if self.in_settings() {
                let Some(cmd) = self.settings_key(cmd) else {
                    return;
                };
                cmd
            } else {
                cmd
            };
            c.stop_propagation();
            w.prevent_default();
            self.run(cmd, w, c);
        }
    }
    fn set_sidebar(&mut self, visible: bool, w: &mut Window) {
        if visible {
            self.zen = false;
            if self.quick {
                self.quick = false;
                w.resize(size(px(1110.), px(738.)));
            }
        }
        self.sidebar = visible;
        self.drag = false;
        if self.cfg.show_sidebar != visible {
            self.cfg.show_sidebar = visible;
            self.save_cfg();
        }
    }
    pub fn dismiss(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.cancel_shortcut_capture(w, c);
        self.combo_box = None;
        self.presentation.links.clear_hover();
        self.menu_branch = Vec::new();
        self.action_menu = None;
        self.ai_drag = None;
        if self.panel.is_menu() || self.panel == Panel::AI {
            self.tab()
                .editor
                .update(c, |editor, cx| editor.set_selection_focus(None, cx));
        }
        self.clear_find(c);
        self.panel = Panel::None;
        self.pop = None;
        self.pane = None;
        self.search_stop.store(true, Ordering::Relaxed);
        if self.in_settings() {
            self.settings_focus.focus(w, c);
        } else {
            self.focus_content(w, c);
        }
        c.notify();
    }
    pub fn show_text(&mut self, value: String, w: &mut Window, c: &mut Context<Self>) {
        self.pane = Some(c.new(|c| {
            EditorState::new(w, c)
                .line_number(false)
                .soft_wrap(true)
                .default_value(value)
        }));
    }
    pub fn commit(
        &mut self,
        r: Range<usize>,
        value: String,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(self.tab().writable(), "当前文件为只读");
        let ed = self.tab().editor.clone();
        ensure!(
            r.start <= r.end && r.end <= ed.read(c).text().len(),
            "选区已发生变化"
        );
        ed.update(c, |e, c| {
            let end = r.start + value.len();
            e.set_selected_range(r, c);
            e.replace(value, w, c);
            e.set_selected_range(end..end, c);
            e.focus(w, c);
        });
        self.tab_mut().change();
        self.network.edited();
        c.notify();
        Ok(())
    }
    pub fn run(&mut self, cmd: Cmd, w: &mut Window, c: &mut Context<Self>) {
        self.combo_box = None;
        let keep_tabs = self.panel == Panel::Tabs
            && matches!(cmd, Cmd::Pin(_) | Cmd::Close(_) | Cmd::CloseSettings);
        if !matches!(cmd, Cmd::ClearMessage | Cmd::CloseCombo) {
            if self.panel.is_menu()
                && !matches!(cmd, Cmd::Panel(panel) if panel == self.panel)
                && !keep_tabs
            {
                self.dismiss(w, c);
                if matches!(cmd, Cmd::Dismiss) {
                    return;
                }
            }
            self.message.clear();
        }
        if self.in_settings()
            && matches!(
                cmd,
                Cmd::New | Cmd::Tab(_) | Cmd::QuickFind | Cmd::Library(_)
            )
        {
            self.leave_settings();
            self.focus(self.active, w, c);
        }
        let previous = self.panel;
        if let Err(err) = self.execute(cmd, w, c) {
            self.warn(format!("{err:#}"));
        }
        if keep_tabs && self.panel == Panel::Tabs {
            let len = self.tabs_matching(c).len() + usize::from(self.matches_settings(c));
            self.popup_cursor = (len > 0).then(|| self.popup_cursor.unwrap_or(0).min(len - 1));
            if !self.fields["tabs"].read(c).focus_handle(c).is_focused(w) {
                self.focus_field("tabs", w, c);
            }
        }
        // Let GPUI continue painting the editor's selection (including wrapped
        // ranges) while the popup or the chat input owns the keyboard.
        if previous != self.panel && !self.tabs.is_empty() {
            let focus = if self.panel.is_menu() {
                Some(self.popup_focus.clone())
            } else if self.panel == Panel::AI {
                Some(self.tool_focus.clone())
            } else {
                None
            };
            if focus.is_some() || previous == Panel::AI {
                self.tab()
                    .editor
                    .update(c, |editor, cx| editor.set_selection_focus(focus, cx));
            }
        }
        // A panel with no search or input of its own must not leave typing
        // directed at a potentially obscured editor.
        if previous != self.panel
            && self.panel.is_tool()
            && (self.tab().editor.read(c).focus_handle(c).is_focused(w)
                || self.settings_focus.is_focused(w))
        {
            self.tool_focus.focus(w, c);
        }
        c.notify();
    }
    fn execute(&mut self, cmd: Cmd, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        use super::commands::Panel as P;
        use Cmd::*;
        if self.tab().viewer.is_some() && matches!(cmd, Panel(P::Format)) {
            bail!("当前文件为只读");
        }
        if self.tab().csv.active() && matches!(cmd, Save | SaveAs | SaveAll | Tab(_) | Close(_)) {
            let _ = self.commit_csv_edit(None, w, c);
        }
        if self.tab().csv.active() && matches!(cmd, Undo | Redo) {
            if !self.tab().writable() {
                bail!("CSV 只读表格");
            }
            if matches!(cmd, Undo) {
                self.csv_undo(w, c)?;
            } else {
                self.csv_redo(w, c)?;
            }
            return Ok(());
        }
        if self.tab().csv.active()
            && matches!(
                cmd,
                Edit(_)
                    | Replace(_)
                    | Word
                    | Calculate(1 | 2)
                    | ApplyAI(_)
                    | AIApplyChange
                    | InsertList(_)
                    | Column
                    | UseVersion(_)
                    | MarkDown
                    | Eol(_)
                    | Bom
                    | Encoding(_, false)
            )
        {
            bail!("CSV 只读表格");
        }
        if self.tab().csv.active()
            && matches!(
                cmd,
                Panel(P::Find | P::Go | P::Outline | P::Language | P::Format)
                    | Language(_)
                    | Preview(_)
                    | Toggle("wrap")
                    | LargeEdit
                    | Hex
            )
        {
            self.toggle_csv(w, c)?;
        }
        if self.tab().viewing()
            && matches!(
                cmd,
                Panel(P::Go | P::Find | P::Format | P::Outline) | Next(_)
            )
        {
            self.document_mode(false, w, c)?;
        }
        match cmd {
            Media(mc) => self.run_media(mc, w, c)?,
            CsvTable => {
                ensure!(
                    !self.tab().hex()
                        && !self.tab().loading
                        && crate::csv_view::is_csv(&self.tab().s.lang),
                    "请先打开 CSV 或 TSV 文件"
                );
                self.dismiss(w, c);
                self.toggle_csv(w, c)?;
                self.focus_content(w, c);
            }
            Document => self.document_mode(true, w, c)?,
            Hex if self.tab().viewing() => self.document_mode(false, w, c)?,
            Page(n) if self.tab().viewing() => self.document_nav(n),
            Zoom(delta) if self.tab().viewing() => {
                if self.tab().viewer.as_ref().is_some_and(|v| v.is_image()) {
                    let mc = if delta == 0. {
                        MediaCmd::ZoomFit
                    } else if delta > 0. {
                        MediaCmd::ZoomIn
                    } else {
                        MediaCmd::ZoomOut
                    };
                    self.run_media(mc, w, c)?;
                } else if let Some(v) = self.tab_mut().viewer.as_mut() {
                    v.zoom = if delta == 0. {
                        100
                    } else {
                        (v.zoom as f32 + delta.signum() * 15.).clamp(40., 300.) as u16
                    };
                }
            }
            LargeNotice(never) => {
                if never {
                    self.cfg.large_notice = false;
                    self.save_cfg();
                }
                if let Some(r) = self.tab_mut().big.as_mut() {
                    r.notice = false;
                }
            }
            LargeEdit => {
                ensure!(
                    self.tab().big.as_ref().is_some_and(|r| r.allow_edit) && !self.tab().loading,
                    "此文件仅支持分页阅读"
                );
                self.dismiss(w, c);
                self.reload_mode(
                    self.active,
                    Some(self.tab().format.encoding),
                    false,
                    true,
                    w,
                    c,
                );
            }
            ClearMessage => self.toast = None,
            CloseCombo => (),
            HitPage(n) => {
                self.presentation.chosen = 0;
                self.turn_hits(n, c);
            }
            MarkGroup(i) => self.paint_group(i, c)?,
            Fold(collapse) => {
                self.tab().editor.update(c, |e, c| {
                    if collapse {
                        e.fold_all(c)
                    } else {
                        e.unfold_all(c)
                    }
                });
            }
            OpenReference => self.open_reference(w, c)?,
            InsertList(s) => {
                let pos = self.tab().editor.read(c).cursor();
                let start = if s.is_empty() {
                    use component::input::RopeExt;
                    let e = self.tab().editor.read(c);
                    e.text()
                        .line_start_offset(e.cursor_position().line as usize)
                } else {
                    pos
                };
                self.commit(start..pos, s, w, c)?;
            }
            Stats => {
                let tab = self.tab();
                let e = tab.editor.read(c);
                let bytes = tab
                    .big
                    .as_ref()
                    .map(|r| r.page.len)
                    .unwrap_or(e.text().len() as u64);
                self.info(format!(
                    "{} {}  ·  {} {}  ·  {} B  ·  {} {}",
                    e.text().lines_len(),
                    crate::i18n::tr("行"),
                    e.text().len_chars(),
                    crate::i18n::tr("字"),
                    bytes,
                    crate::i18n::tr("已选"),
                    e.selected_text().len_chars()
                ));
            }
            Help => {
                self.panel = P::Help;
            }
            Locale(name) => {
                self.cfg.locale = name.to_owned();
                crate::i18n::set(name);
                if name != "zh-CN" && !self.cfg.ai && self.panel == P::AI {
                    self.panel = P::None;
                }
                self.refresh_tray();
                self.theme(w, c);
                for tab in &self.tabs {
                    tab.editor.update(c, |e, c| {
                        e.set_placeholder(crate::i18n::tr("在这里开始记录…"), w, c)
                    });
                }
                self.localize_fields(w, c);
                if self.in_settings() {
                    self.settings_title(w);
                }
                self.save_cfg();
                w.refresh();
            }
            Calculate(mode) => {
                let result = self.calculation(c).context("请先选中有效的算式")?;
                let state = self.tab().editor.read(c);
                let r = state.selected_range();
                match mode {
                    1 => self.commit(r, result, w, c)?,
                    2 => {
                        let sep = if state.selected_value().trim_end().ends_with('=') {
                            " "
                        } else {
                            " = "
                        };
                        self.commit(r.end..r.end, format!("{sep}{result}"), w, c)?;
                    }
                    _ => {
                        c.write_to_clipboard(ClipboardItem::new_string(result));
                        self.info("已复制计算结果");
                    }
                }
            }
            New => {
                self.dismiss(w, c);
                self.blank(w, c);
            }
            Open => {
                let picker = rfd::AsyncFileDialog::new().set_parent(w);
                self.pick(w, c, picker.pick_files(), Self::open_selected);
            }
            OpenPath(p) => {
                self.dismiss(w, c);
                self.open(p, w, c);
            }
            OpenExternal(p) => {
                platform::open_external_image(&p)?;
            }
            Save => {
                if self.tab().big.is_some() || self.tab().readonly_file || self.tab().s.readonly {
                    self.files(SaveAs, w, c)?;
                } else {
                    self.flush(self.active, true, w, c);
                }
            }
            SaveElevated => self.save_elevated_active(w, c)?,
            SaveAll => self.flush_all(true, w, c),
            Reveal => platform::reveal(self.tab().path().context("尚未保存到磁盘")?)?,
            RevealPath(path) => {
                if path.is_dir() {
                    std::fs::create_dir_all(&path)?;
                    platform::open_folder(&path)?;
                } else {
                    platform::reveal(&path)?;
                }
            }
            CurrentFolder => {
                std::fs::create_dir_all(self.store.root())?;
                platform::open_folder(self.store.root())?;
            }
            CopyPath => {
                let path = platform::normalize_path(self.tab().path().context("空白笔记没有路径")?);
                c.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                self.info("已复制路径");
            }
            CopyNotePath(path) => {
                let path = platform::normalize_path(&path);
                c.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                self.info("已复制路径");
            }
            Close(i) => self.close(i, w, c),
            Reopen => self.reopen(w, c),
            CloseOthers | CloseAll => {
                self.close_settings(w, c);
                let key = self.tab().s.key.clone();
                for i in (0..self.tabs.len()).rev() {
                    if !self.tabs[i].s.pin
                        && (!matches!(cmd, CloseOthers) || self.tabs[i].s.key != key)
                    {
                        self.close(i, w, c);
                    }
                }
            }
            Tab(i) => {
                self.dismiss(w, c);
                self.focus(i, w, c);
            }
            Pin(i) => {
                let active = self.tab().s.key.clone();
                self.tabs[i].s.pin ^= true;
                self.tabs.sort_by_key(|t| !t.s.pin);
                self.active = self.index(&active).unwrap();
            }
            Left | Right => {
                let i = self.active;
                let j = if matches!(cmd, Left) {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(self.tabs.len() - 1)
                };
                self.tabs.swap(i, j);
                self.active = j;
            }
            NextTab(prev) => {
                let n = self.tabs.len() + usize::from(self.has_settings());
                let current = if self.in_settings() {
                    self.tabs.len()
                } else {
                    self.active
                };
                let i = (current + if prev { n - 1 } else { 1 }) % n;
                if i == self.tabs.len() {
                    self.show_settings(self.setting_page, w, c);
                } else {
                    self.leave_settings();
                    self.dismiss(w, c);
                    self.focus(i, w, c);
                }
            }
            QuickFind => {
                self.dismiss(w, c);
                self.set_sidebar(true, w);
                self.category = LIBRARY_NOTES;
                self.refresh();
                self.focus_field("library", w, c);
            }
            Library(n) => {
                self.set_sidebar(true, w);
                self.category = n;
                self.refresh();
            }
            ToggleNoteGroup(name) => {
                let groups = &mut self.presentation.folded_note_groups;
                let key = (self.category, name);
                if !groups.remove(&key) {
                    groups.insert(key);
                }
            }
            Sidebar => {
                if !matches!(self.panel, P::None | P::Find) {
                    self.dismiss(w, c);
                }
                if self.sidebar && !self.quick && !self.zen {
                    self.set_sidebar(false, w);
                    if self.in_settings() {
                        self.settings_focus.focus(w, c);
                    } else {
                        self.tab().editor.update(c, |e, c| e.focus(w, c));
                    }
                } else {
                    self.set_sidebar(true, w);
                    self.focus_field("library", w, c);
                }
            }
            Panel(p) => {
                if self.panel == p && !matches!(p, P::Find) {
                    self.dismiss(w, c);
                    return Ok(());
                }
                self.panel = p;
                match p {
                    P::Commands | P::EditorMenu | P::Popup | P::Flyout | P::Tabs => {
                        self.menu_branch.clear();
                        self.presentation.commands = ScrollHandle::new();
                        if p == P::Commands {
                            self.popup_cursor = Some(0);
                            self.put("command", "", w, c);
                            self.focus_field("command", w, c);
                        } else if p == P::Tabs {
                            let active = if self.in_settings() {
                                self.tabs.len()
                            } else {
                                self.active
                            };
                            self.popup_cursor = Some(active);
                            self.presentation.commands.scroll_to_item(active);
                            self.put("tabs", "", w, c);
                            self.focus_field("tabs", w, c);
                        } else {
                            self.popup_cursor = None;
                            self.popup_focus.focus(w, c);
                        }
                    }
                    P::Find => {
                        let e = self.tab().editor.read(c);
                        let range = e.selected_range();
                        self.scope = (!range.is_empty()).then_some(range.clone());
                        if !range.is_empty() && range.len() < 512 {
                            let v = e.selected_value();
                            if !v.contains('\n') {
                                self.put("find", v, w, c);
                            }
                        }
                        self.focus_field("find", w, c);
                    }
                    P::Go => {
                        self.put("jump", "", w, c);
                        self.focus_field("jump", w, c);
                    }
                    _ => (),
                }
            }
            Dismiss => {
                if self.panel != P::None {
                    self.dismiss(w, c);
                } else if self.in_settings() {
                    self.leave_settings();
                    self.focus(self.active, w, c);
                } else if self.zen {
                    self.zen = false;
                } else if self.quick {
                    self.dismiss_quick(w, c);
                } else if self.sidebar {
                    self.tab().editor.update(c, |e, c| e.focus(w, c));
                }
            }
            Discard => self.discard_tab(w, c)?,
            Name | NameNote(_) | PromptColumn => {
                let (value, pop) = match cmd {
                    Name => {
                        let path = self.tab().path().context("请先记录内容并保存")?;
                        (
                            platform::normalize_path(
                                path.strip_prefix(self.store.root()).unwrap_or(path),
                            )
                            .to_string_lossy()
                            .to_string(),
                            Rename,
                        )
                    }
                    NameNote(id) => {
                        let note = self
                            .library
                            .iter()
                            .find(|n| n.id == id)
                            .context("未找到笔记")?;
                        let rel = note
                            .path
                            .strip_prefix(self.store.root())
                            .unwrap_or(&note.path);
                        (
                            platform::normalize_path(rel).to_string_lossy().to_string(),
                            RenameNote(id),
                        )
                    }
                    _ => ("1".into(), Column),
                };
                self.pop = Some(pop);
                self.panel = P::Prompt;
                self.put("value", value, w, c);
                self.focus_field("value", w, c);
            }
            Column => {
                let col = self.field("value", c).parse()?;
                self.dismiss(w, c);
                self.execute(Edit(Transform::Column(col)), w, c)?;
            }
            MarkDown => {
                if let Some(path) = self.tab().path() {
                    let path = path
                        .strip_prefix(self.store.root())
                        .context("请先将外部文件复制到笔记库")?;
                    self.put(
                        "value",
                        path.with_extension("md").display().to_string(),
                        w,
                        c,
                    );
                    self.files(Rename, w, c)?;
                }
                self.execute(Language("markdown".into()), w, c)?;
            }
            Language(lang) => {
                ensure!(!self.tab().light(c), "大文件阅读模式已关闭语法高亮");
                let wrap = self.cfg.wrap_for(&lang);
                let t = self.tab_mut();
                t.s.lang = lang.clone();
                t.s.wrap = wrap;
                if !t.supports_split_preview() {
                    t.s.view = 0;
                }
                if lang != "svg"
                    && let Some(svg) = t.svg.as_mut()
                {
                    svg.release(c);
                    t.svg = None;
                }
                t.editor.update(c, |e, c| {
                    e.set_smart_indent(lang != "plain" && !crate::csv_view::is_csv(&lang), w, c);
                    e.set_auto_close(lang != "plain" && !crate::csv_view::is_csv(&lang), w, c);
                    e.set_indent_guides(!matches!(lang.as_str(), "plain" | "markdown"), w, c);
                    e.set_highlighter(lang.clone(), c);
                    e.set_line_number(t.s.numbers, w, c);
                    e.set_soft_wrap(wrap, w, c);
                });
                if lang == "svg" && self.tab().s.view != 0 {
                    self.ensure_svg(false, c);
                }
                self.dismiss(w, c);
            }
            Preview(view) => {
                ensure!(!self.tab().light(c), "大文件阅读模式已关闭实时预览");
                if self.tab().s.lang == "svg" {
                    let t = self.tab_mut();
                    t.s.view = if view == 3 {
                        if t.s.view == 0 { 1 } else { 0 }
                    } else {
                        view
                    };
                    if t.s.view == 0 {
                        if let Some(svg) = t.svg.as_mut() {
                            svg.release(c);
                        }
                    } else {
                        self.ensure_svg(false, c);
                    }
                    self.dismiss(w, c);
                    return Ok(());
                }
                let wrap = self.cfg.wrap_for("markdown");
                let t = self.tab_mut();
                if t.s.lang != "markdown" {
                    t.s.lang = "markdown".into();
                    t.s.wrap = wrap;
                    t.editor.update(c, |e, c| {
                        e.set_highlighter("markdown", c);
                        e.set_line_number(t.s.numbers, w, c);
                        e.set_soft_wrap(wrap, w, c);
                    });
                }
                t.s.view = if view == 3 {
                    if t.s.view == 0 { 1 } else { 0 }
                } else {
                    view
                };
                if t.s.view == 0 {
                    t.preview = SharedString::default();
                    t.preview_rev = None;
                } else {
                    self.preview(false, c);
                }
                self.dismiss(w, c);
            }
            Refresh => {
                if self.tab().s.lang == "svg" {
                    self.ensure_svg(true, c);
                } else {
                    self.preview(true, c);
                }
            }
            Compare => self.compare_disk(w, c),
            AcceptDisk => {
                self.files(Reload, w, c)?;
                self.dismiss(w, c);
            }
            KeepMine => self.keep_mine(w, c)?,
            Undo | Redo => {
                self.dismiss(w, c);
                if matches!(cmd, Undo) {
                    w.dispatch_action(Box::new(component::input::Undo), c)
                } else {
                    w.dispatch_action(Box::new(component::input::Redo), c)
                }
            }
            Edit(t) => {
                let tab = self.tab();
                ensure!(tab.writable(), "文档为只读");
                let selection = tab.editor.read(c).selected_range();
                let (r, repl) =
                    text::transform(&tab.text(c), selection, t, &tab.s.lang, self.cfg.indent)?;
                self.commit(r, repl, w, c)?;
            }
            Word => {
                let s = self.tab().text(c);
                let pos = self.tab().editor.read(c).cursor();
                let prefix = s[..pos]
                    .rsplit(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .next()
                    .unwrap_or("");
                let word = s
                    .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .filter(|word| word.starts_with(prefix) && word.len() > prefix.len())
                    .min_by_key(|w| w.len())
                    .context("未找到可补全的单词")?;
                self.commit(pos..pos, word[prefix.len()..].to_string(), w, c)?;
            }
            Zoom(by) => {
                if self.tab().s.lang == "svg" && self.tab().s.view == 2 {
                    let mc = if by == 0. {
                        MediaCmd::ZoomFit
                    } else if by > 0. {
                        MediaCmd::ZoomIn
                    } else {
                        MediaCmd::ZoomOut
                    };
                    self.run_media(mc, w, c)?;
                } else {
                    self.cfg.font_size = if by == 0. {
                        16.
                    } else {
                        (self.cfg.font_size + by).clamp(10., 48.)
                    };
                    self.put("font_size", self.cfg.font_size.to_string(), w, c);
                    self.theme(w, c);
                }
            }
            Theme(i) => {
                self.cfg.theme = i;
                self.theme(w, c);
                self.save_cfg();
            }
            Material(value) => {
                ensure!(
                    crate::material::Material::supports_backdrops(),
                    "其他材质需要 Windows 11 22H2 或更高版本。"
                );
                self.cfg.material = value;
                self.theme(w, c);
                self.save_cfg();
                w.refresh();
            }
            Toggle(flag) => self.toggle(flag, w, c)?,
            Settings(n) => self.show_settings(n, w, c),
            ShowSettings => self.show_settings(self.setting_page, w, c),
            CloseSettings => self.close_settings(w, c),
            Apply => self.preferences(w, c)?,
            PickFolder => {
                let picker = rfd::AsyncFileDialog::new().set_parent(w);
                self.pick(w, c, picker.pick_folder(), |d, folder, w, c| {
                    let normalized = platform::normalize_path(folder.path());
                    d.put("root", normalized.display().to_string(), w, c);
                    Ok(())
                });
            }
            SetFormat(ext) => {
                self.cfg.ext = ext.into();
                self.save_cfg();
            }
            SetFont(name) => {
                self.cfg.font = name;
                self.theme(w, c);
                self.save_cfg();
            }
            SetCodeFont(name) => {
                self.cfg.code_font = name;
                self.theme(w, c);
                self.save_cfg();
            }
            RefreshIntegration => self.refresh_integration(),
            OpenDefaults => self.run_windows_action(flash_windows::open_defaults),
            OpenAliasSettings => self.run_windows_action(flash_windows::open_alias_settings),
            FormatFilter(f) => {
                self.format_filter = f;
                c.notify();
            }
            ToggleFormat(ext) => {
                if !self.format_draft.remove(&ext) {
                    self.format_draft.insert(ext);
                }
                self.format_dirty = true;
                c.notify();
            }
            ToggleFormatGroup(group) => {
                let members: Vec<String> = if group == flash_windows::FormatGroup::Custom {
                    let mut set: std::collections::BTreeSet<String> = self
                        .integration
                        .formats
                        .iter()
                        .filter(|f| f.group == flash_windows::FormatGroup::Custom)
                        .map(|f| f.extension.clone())
                        .collect();
                    set.extend(self.format_custom_draft.iter().cloned());
                    set.into_iter().collect()
                } else {
                    flash_windows::FORMAT_CATALOG
                        .iter()
                        .filter(|s| s.group == group)
                        .map(|s| s.extension.to_owned())
                        .collect()
                };
                if members.is_empty() {
                    return Ok(());
                }
                let all_selected = members.iter().all(|ext| self.format_draft.contains(ext));
                for ext in members {
                    if all_selected {
                        self.format_draft.remove(&ext);
                    } else {
                        self.format_draft.insert(ext);
                    }
                }
                self.format_dirty = true;
                c.notify();
            }
            AddCustomFormat => {
                let raw = self.field("format_custom", c);
                let ext = flash_windows::validate_custom_extension(&raw)
                    .map_err(anyhow::Error::msg)?;
                let is_builtin = flash_windows::FORMAT_CATALOG
                    .iter()
                    .any(|s| s.extension == ext);
                if !is_builtin && !self.format_custom_draft.contains(&ext) {
                    self.format_custom_draft.push(ext.clone());
                }
                self.format_draft.insert(ext.clone());
                self.format_dirty = true;
                self.put("format_custom", "", w, c);
                self.announce(format!("已加入 {ext}，点击「应用关联设置」生效"));
                c.notify();
            }
            ApplyFormats => self.apply_portable_formats(),
            ClearFormats => self.clear_portable_formats(),
            RefreshStartup => self.refresh_startup(),
            SetStartup(enabled) => self.apply_startup(enabled),
            OpenStartupSettings => self.work(
                || flash_windows::open_startup_settings().map_err(anyhow::Error::msg),
                |_, _, _, _| {},
            ),
            ClearHistory => {
                let path = self.tab().path().context("文件尚未保存")?.to_owned();
                self.ask(
                    "清空当前文件的本机历史版本？",
                    w,
                    c,
                    move |d, _, _| {
                        d.store.clear_history(&path)?;
                        if d.tab().path().is_some_and(|p| p == path.as_path()) {
                            d.history.clear();
                        }
                        Ok(())
                    },
                );
            }
            ClearRecent => {
                self.cfg.recent_files.clear();
                self.save_cfg();
            }
            ShortcutStartCapture(target) => self.start_shortcut_capture(target, w, c),
            ShortcutCancelCapture => self.cancel_shortcut_capture(w, c),
            ShortcutUnbind(target) => self.unbind_shortcut(target, w, c),
            ShortcutReset(target) => self.reset_shortcut(target, w, c),
            ShortcutResetAll => {
                self.cancel_shortcut_capture(w, c);
                self.ask(
                    "恢复全部快捷键为默认设置？",
                    w,
                    c,
                    |d, w, c| {
                        d.reset_all_shortcuts(w, c);
                        Ok(())
                    },
                );
            }
            ShortcutConfirmConflict => self.confirm_shortcut_conflict(w, c),
            ShortcutSetFilter(filter) => {
                self.shortcut_filter = filter;
                c.notify();
            }
            ShortcutClearKeyFilter => {
                self.shortcut_key_filter = None;
                c.notify();
            }
            Print | Export(_) => {
                ensure!(self.tab().big.is_none(), "请先摘录大文件片段");
                let path = self.tab().s.path.clone();
                let root = self.store.root().to_owned();
                let value = self.tab().editor.read(c).text().clone();
                let md = self.tab().s.lang == "markdown";
                if let Export(pdf) = cmd {
                    let ext = if pdf { "pdf" } else { "html" };
                    let picker = rfd::AsyncFileDialog::new()
                        .set_parent(w)
                        .set_file_name(format!("FlashNote.{ext}"))
                        .add_filter(ext, &[ext]);
                    self.pick(w, c, picker.save_file(), move |d, file, _, _| {
                        let dest = PathBuf::from(file);
                        ensure!(path.as_ref() != Some(&dest), "请勿覆盖源文件");
                        d.work(
                            move || {
                                markup::export(&value.to_string(), path.as_deref(), &root, &dest)
                            },
                            |d, _, _, _| d.announce("导出完成"),
                        );
                        Ok(())
                    });
                } else {
                    self.work(
                        move || markup::print(&value.to_string(), path.as_deref(), &root, md),
                        |d, _, _, _| d.info("已打开打印预览"),
                    );
                }
            }
            AI(whole) => self.ai_open(whole, w, c)?,
            SaveAI => self.save_ai(w, c)?,
            SetAiProvider(provider) => self.set_ai_provider(provider, w, c),
            PicccLogin => self.piccc_start_login(w, c),
            PicccCancelLogin => self.piccc_cancel_login(),
            PicccReopenBrowser => {
                if !self.piccc.verification_uri.is_empty()
                    && let Ok(uri) = crate::remote::piccc::validate_verification_uri(
                        &self.piccc.verification_uri,
                        crate::remote::piccc::WEB_ORIGIN,
                    )
                {
                    c.open_url(uri.as_str());
                }
            }
            PicccOpenSetup => {
                if self.piccc_available() {
                    self.set_ai_provider(crate::app::AiProvider::Piccc, w, c);
                }
                self.show_settings(2, w, c);
            }
            PicccLogout => {
                self.ask(
                    "退出皮可 AI 登录并清除本机授权密钥？",
                    w,
                    c,
                    |d, _, _| {
                        d.piccc_logout();
                        Ok(())
                    },
                );
            }
            PicccRefresh => self.piccc_refresh(true),
            PicccSelectModel(model) => self.piccc_select_model(model, w, c),
            DismissPicccPromo => {
                self.cfg.dismissed_piccc_promo = true;
                self.save_cfg();
            }
            OpenPicccUrl(url) => {
                if crate::remote::piccc::is_allowed_portal_url(url) {
                    c.open_url(url);
                }
            }
            AIQuick(q) => self.quick_edit(q, c)?,
            NewChat => self.new_chat(w, c)?,
            AIHistory => {
                self.assistant.browsing ^= true;
                self.assistant.deleting = None;
                if self.assistant.browsing {
                    // Removing the focused composer also removes its focus path.
                    // Keep keyboard focus inside the pane while browsing history.
                    self.tool_focus.focus(w, c);
                } else {
                    self.focus_field("instruction", w, c);
                }
            }
            AIResume(i) => self.resume_chat(i, w, c)?,
            AICheckDelete(i) => self.assistant.deleting = i,
            AIDelete(i) => {
                self.assistant.deleting = None;
                self.delete_chat(i, w, c)?;
            }
            AIUndo => self.undo_agent(w, c)?,
            AIScope(scope) => self.ai_set_scope(scope, c)?,
            AIApplyChange => self.apply_active_change(false, w, c)?,
            AIDiscardChange => self.discard_active_change(c),
            AIToggleDiff => self.assistant.toggle_active_diff(),
            AIToggleThinking(idx) => {
                self.assistant.toggle_timeline(idx);
            }
            AIToggleStep(turn_idx, step_idx) => {
                let key = (turn_idx, step_idx);
                if !self.assistant.step_open.remove(&key) {
                    self.assistant.step_open.insert(key);
                }
            }
            AICreateNote(idx) => self.create_note_from_agent(idx, w, c)?,
            AIApplyHighlight => self.apply_agent_highlight(w, c)?,
            AISaveChangeAsNote => self.save_change_as_note(w, c)?,
            AIContinue => self.ai_continue(w, c)?,
            AIRefTab(key) => self.ai_add_ref_tab(key, c)?,
            AIRefNote(id) => self.ai_add_ref_note(id, c)?,
            AIRemoveRef(id) => self.ai_remove_ref(&id, c),
            AIToggleHunk(idx) => self.toggle_hunk(idx, c),
            SendAI => self.ai_send(w, c)?,
            StopQuick => {
                self.tab_mut().quick_ai = None;
                self.info("已取消，原文未更改");
            }
            Think(mode) => {
                self.cfg.thinking = mode;
                self.save_cfg();
            }
            PromptAI(s) => {
                self.put("instruction", s, w, c);
                self.focus_field("instruction", w, c);
            }
            StopAI => {
                self.assistant.stop();
                self.info("生成已停止");
            }
            ApplyAI(append) => self.ai_apply(append, w, c)?,
            CopyTurn(i) => {
                if let Some(turn) = self.assistant.history.get(i) {
                    c.write_to_clipboard(ClipboardItem::new_string(turn.assistant.clone()));
                    self.info("已复制");
                }
            }
            CopyAI => {
                ensure!(
                    !self.assistant.busy && !self.assistant.result.is_empty(),
                    "请等待生成内容"
                );
                c.write_to_clipboard(ClipboardItem::new_string(
                    self.assistant.copyable().to_owned(),
                ));
                self.info("已复制");
            }
            AiRegex => {
                let expr = self
                    .assistant
                    .result
                    .trim()
                    .trim_matches('`')
                    .trim()
                    .strip_prefix("regex\n")
                    .unwrap_or(self.assistant.result.trim().trim_matches('`').trim())
                    .to_owned();
                ensure!(
                    !self.assistant.busy && !expr.is_empty() && expr.len() <= 4096,
                    "请确认表达式内容"
                );
                regex::RegexBuilder::new(&expr)
                    .size_limit(2 * 1024 * 1024)
                    .build()?;
                self.search.regex = true;
                self.search.pcre = false;
                self.search.selection = false;
                self.panel = P::Find;
                self.put("find", expr, w, c);
                self.focus_field("find", w, c);
                self.find_cmd(Next(false), w, c)?;
            }
            CopyNew => {
                ensure!(
                    !self.assistant.busy && !self.assistant.result.is_empty(),
                    "请等待生成内容"
                );
                let s = self.assistant.copyable().to_owned();
                self.blank(w, c);
                self.commit(0..0, s, w, c)?;
                self.dismiss(w, c);
            }
            Forget(ai) => {
                self.ask(
                    "断开当前服务并清除本机保存的凭据？",
                    w,
                    c,
                    move |d, _, _| d.forget_secret(ai),
                );
            }
            Test => self.test_dav(w, c)?,
            PreviewSync => {
                self.save_dav(w, c)?;
                self.panel = P::Sync;
                self.sync(true, None, false, c)?;
            }
            Connect => {
                ensure!(
                    self.network.preview.as_deref() == Some(&serde_json::to_string(&self.cfg.dav)?),
                    "请先完成预览"
                );
                self.ask(
                    "确认启用 WebDAV 双向同步？本机和远端会互相更新，服务端可读取已上传内容。",
                    w,
                    c,
                    |d, _, c| {
                        d.network.preview = None;
                        d.cfg.sync = true;
                        d.cfg.paused = false;
                        d.save_cfg();
                        d.sync(false, None, false, c)
                    },
                );
            }
            Sync => {
                if self.cfg.sync {
                    self.panel = P::Sync;
                    self.sync(false, None, false, c)?;
                } else {
                    self.execute(Settings(1), w, c)?;
                }
            }
            CancelSync => self.network.cancel.store(true, Ordering::Release),
            SetSyncInterval(secs) => {
                self.cfg.dav.sync_interval_secs = secs;
                if secs > 0 {
                    self.network.due =
                        std::time::Instant::now() + std::time::Duration::from_secs(secs);
                }
                self.save_cfg();
            }
            CheckDeletes => {
                self.ask(
                    "已核对删除清单，确认传播本次批量删除？",
                    w,
                    c,
                    |d, _, c| d.sync(false, None, true, c),
                );
            }
            Resolve(id, mode) => {
                self.ask(
                    "确认按选定方式解决冲突？",
                    w,
                    c,
                    move |d, _, c| d.sync(false, Some((id, mode)), false, c),
                );
            }
            Conflict(i) => {
                let item = &self.network.report.items[i];
                let a = self
                    .store
                    .load(self.store.root().join(&item.path))
                    .map(|d| d.text)
                    .unwrap_or_default();
                let b = item
                    .conflict_path
                    .as_deref()
                    .and_then(|p| self.store.load(p).ok())
                    .map(|d| d.text)
                    .unwrap_or_default();
                self.show_text(
                    similar::TextDiff::from_lines(&a, &b)
                        .unified_diff()
                        .header("本机", "WebDAV")
                        .to_string(),
                    w,
                    c,
                );
            }
            SearchFlag(n) => match n {
                0 => self.search.case ^= true,
                1 => self.search.word ^= true,
                2 => self.search.regex ^= true,
                3 => {
                    self.search.pcre ^= true;
                    self.search.regex = true;
                }
                _ => self.search.selection ^= true,
            },
            Exit => {
                if self.shutdown(w, c) {
                    c.quit();
                }
            }
            Next(_) | Replace(_) | Jump | Filter | CancelSearch | ExportHits | Hit(_) | Page(_)
            | Tail | Bookmark | NextMark(_) | GotoMark(_) => self.find_cmd(cmd, w, c)?,
            GoLine(line) => {
                self.tab().editor.update(c, |e, c| {
                    e.set_cursor_position(component::input::Position::new(line, 0), w, c)
                });
            }
            Copy => {
                let v = self.tab().selection(c);
                if !v.is_empty() {
                    c.write_to_clipboard(ClipboardItem::new_string(v));
                }
            }
            _ => self.files(cmd, w, c)?,
        }
        Ok(())
    }
    fn run_media(&mut self, mc: MediaCmd, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        match mc {
            MediaCmd::ZoomIn | MediaCmd::ZoomOut | MediaCmd::ZoomFit | MediaCmd::ZoomActual => {
                let is_img = self.tab().viewing()
                    && self.tab().viewer.as_ref().is_some_and(|v| v.is_image());
                if is_img {
                    if let Some(iv) = self
                        .tab_mut()
                        .viewer
                        .as_mut()
                        .and_then(|v| v.image.as_mut())
                    {
                        let (cw, ch) = iv
                            .frame
                            .as_ref()
                            .map_or((1., 1.), |f| (f.width as f32, f.height as f32));
                        match mc {
                            MediaCmd::ZoomIn => iv.canvas.zoom_step(1., cw, ch, 8.0, None),
                            MediaCmd::ZoomOut => iv.canvas.zoom_step(-1., cw, ch, 8.0, None),
                            MediaCmd::ZoomFit => iv.canvas.fit(),
                            MediaCmd::ZoomActual => iv.canvas.actual(),
                            _ => {}
                        }
                    }
                } else if self.tab().s.lang == "svg"
                    && let Some(svg) = self.tab_mut().svg.as_mut()
                {
                    let (cw, ch) = svg
                        .parsed
                        .as_ref()
                        .map_or((1., 1.), |p| (p.width, p.height));
                    match mc {
                        MediaCmd::ZoomIn => svg.canvas.zoom_step(1., cw, ch, 4.0, None),
                        MediaCmd::ZoomOut => svg.canvas.zoom_step(-1., cw, ch, 4.0, None),
                        MediaCmd::ZoomFit => svg.canvas.fit(),
                        MediaCmd::ZoomActual => svg.canvas.actual(),
                        _ => {}
                    }
                }
            }
            MediaCmd::Rotate(cw) => self.image_transform(Some(cw), false, c),
            MediaCmd::FlipH => self.image_transform(None, true, c),
            MediaCmd::BgCycle => {
                if let Some(iv) = self
                    .tab_mut()
                    .viewer
                    .as_mut()
                    .filter(|v| v.is_image())
                    .and_then(|v| v.image.as_mut())
                {
                    iv.canvas.cycle_bg();
                } else if let Some(svg) = self.tab_mut().svg.as_mut() {
                    svg.canvas.cycle_bg();
                }
            }
            MediaCmd::CopyImage => self.copy_active_image(c),
            MediaCmd::Sibling(dir) => self.image_sibling(dir),
            MediaCmd::ExportSvgPng(scale) => {
                ensure!(self.tab().s.lang == "svg", "请先打开 SVG 文件");
                let source = self.tab().text(c);
                let suggested = self
                    .tab()
                    .path()
                    .and_then(|p| p.file_stem())
                    .map(|s| format!("{}.png", s.to_string_lossy()))
                    .unwrap_or_else(|| "export.png".into());
                let mut picker = rfd::AsyncFileDialog::new()
                    .set_parent(w)
                    .set_file_name(&suggested)
                    .add_filter("PNG", &["png"]);
                if let Some(dir) = self.tab().path().and_then(|p| p.parent()) {
                    picker = picker.set_directory(dir);
                }
                self.pick(w, c, picker.save_file(), move |d, file, _, _| {
                    let dest = PathBuf::from(file);
                    d.work(
                        move || {
                            let png = crate::svg::export_png(&source, scale as f32)?;
                            std::fs::write(&dest, png)?;
                            Ok(dest)
                        },
                        |d, dest, _, _| d.announce(format!("已导出 {}", dest.display())),
                    );
                    Ok(())
                });
            }
            MediaCmd::CopySvgDataUri => {
                ensure!(self.tab().s.lang == "svg", "请先打开 SVG 文件");
                let uri = crate::svg::to_data_uri(&self.tab().text(c))?;
                c.write_to_clipboard(ClipboardItem::new_string(uri));
                self.info("已复制 SVG Data URI");
            }
            MediaCmd::SvgNormalizeViewBox => {
                ensure!(self.tab().s.lang == "svg", "请先打开 SVG 文件");
                ensure!(self.tab().writable(), "当前文件为只读");
                let (range, attr) = crate::svg::normalize_viewbox(&self.tab().text(c))?;
                self.commit(range, attr, w, c)?;
                self.ensure_svg(false, c);
                self.info("已补全 viewBox");
            }
            MediaCmd::SvgSelectColor(offset, len) => {
                let ed = self.tab().editor.clone();
                let max = ed.read(c).text().len();
                if offset + len <= max {
                    if self.tab().s.view == 2 {
                        self.tab_mut().s.view = 1;
                    }
                    ed.update(c, |e, c| {
                        e.set_selected_range(offset..offset + len, c);
                        e.focus(w, c);
                    });
                }
            }
            MediaCmd::SvgGotoError => {
                let Some(line) = self
                    .tab()
                    .svg
                    .as_ref()
                    .and_then(|s| s.error.as_ref())
                    .and_then(|e| e.line)
                else {
                    return Ok(());
                };
                let col = self
                    .tab()
                    .svg
                    .as_ref()
                    .and_then(|s| s.error.as_ref())
                    .and_then(|e| e.col)
                    .unwrap_or(1);
                if self.tab().s.view == 2 {
                    self.tab_mut().s.view = 1;
                }
                self.tab().editor.update(c, |e, c| {
                    e.set_cursor_position(
                        component::input::Position::new(
                            line.saturating_sub(1),
                            col.saturating_sub(1),
                        ),
                        w,
                        c,
                    );
                    e.focus(w, c);
                });
            }
        }
        Ok(())
    }

    fn toggle(&mut self, flag: &str, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        match flag {
            "large-notice" => self.cfg.large_notice ^= true,
            "wrap" => {
                ensure!(!self.tab().hex(), "HEX 模式固定每行 16 字节");
                ensure!(!self.tab().loading, "请等待文件加载");
                if self.tab().big.is_some() {
                    self.wrap_page(w, c);
                    return Ok(());
                }
                if self.tab().light(c) && !self.tab().s.wrap {
                    ensure!(
                        !self.tab().dirty && self.tab().path().is_some() && !self.tab().saving,
                        "请先保存更改，再切换到分页换行阅读"
                    );
                    self.reload(self.active, Some(self.tab().format.encoding), false, w, c);
                    self.tab_mut().wrapping = true;
                    return Ok(());
                }
                let t = self.tab_mut();
                t.s.wrap ^= true;
                t.editor.update(c, |e, c| e.set_soft_wrap(t.s.wrap, w, c));
                let (lang, value) = (t.s.lang.clone(), (t.s.wrap, t.s.numbers));
                self.cfg.preferences.insert(lang, value);
            }
            "numbers" => {
                let enabled = !self.cfg.line_numbers;
                self.cfg.set_line_numbers(enabled);
                for t in &mut self.tabs {
                    t.s.numbers = enabled;
                    t.editor.update(c, |e, c| {
                        e.set_line_number(enabled && t.big.is_none(), w, c)
                    });
                }
            }
            "hot" => {
                self.cfg.hot ^= true;
                self.set_hotkey();
            }
            "show_hot" => {
                self.cfg.show_hot ^= true;
                self.set_hotkey();
            }
            "tray" => self.toggle_tray(w, c)?,
            "linked" => self.cfg.display.linked ^= true,
            "readonly" => {
                ensure!(!self.tab().hex(), "HEX 模式仅支持只读查看");
                ensure!(!self.tab().saving, "请等待保存结束或解除只读");
                self.tab_mut().s.readonly ^= true;
                self.flush(self.active, false, w, c);
            }
            "external" => {
                if self.tab().external() {
                    ensure!(!self.tab().saving, "请等待保存完成");
                    if self.tab().s.autosave {
                        self.tab_mut().s.autosave = false;
                    } else {
                        ensure!(self.tab().writable(), "当前文件为只读");
                        let key = self.tab().s.key.clone();
                        self.ask(
                            "启用后将自动写回此文件，是否允许？",
                            w,
                            c,
                            move |d, w, c| {
                                let Some(i) = d.index(&key) else {
                                    return Ok(());
                                };
                                ensure!(d.tabs[i].writable(), "当前文件为只读");
                                d.tabs[i].s.autosave = true;
                                d.flush(i, false, w, c);
                                Ok(())
                            },
                        );
                    }
                }
            }
            "spaces" => {
                self.cfg.spaces ^= true;
                for t in &self.tabs {
                    t.editor
                        .update(c, |e, c| e.set_show_whitespaces(self.cfg.spaces, w, c));
                }
            }
            "top" => {
                self.topmost ^= true;
                platform::topmost(w, self.topmost);
            }
            "zen" => self.zen ^= true,
            "diff" => self.assistant.toggle_diff(),
            "agent" => {
                self.cfg.ai_agent ^= true;
            }
            "ai_auto_apply" => {
                self.cfg.ai_auto_apply ^= true;
            }
            "ai_library_search" => {
                self.cfg.ai_library_search ^= true;
            }
            "paused" => {
                self.cfg.paused ^= true;
                if self.cfg.paused {
                    self.network.cancel.store(true, Ordering::Release);
                } else {
                    self.network.wake();
                }
            }
            "recent" => self.cfg.recent ^= true,
            "recovery" => self.cfg.recovery ^= true,
            "ai" => {
                self.cfg.ai ^= true;
                if !self.cfg.ai {
                    self.reset_ai();
                }
            }
            _ => bail!("未知设置"),
        }
        self.save_cfg();
        Ok(())
    }
}
impl Desk {
    pub fn calculation(&self, c: &App) -> Option<String> {
        if self.tab().hex() {
            return None;
        }
        let e = self.tab().editor.read(c);
        let r = e.selected_range();
        if r.is_empty() || r.len() > 4096 || e.is_composing() || e.selections().len() != 1 {
            return None;
        }
        crate::eval::evaluate(&e.selected_value())
    }
}
fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|s| s.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}
