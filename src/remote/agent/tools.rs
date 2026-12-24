//! Tool schemas and execution against an in-memory `WorkspaceBuffer`.
//! Errors are returned as structured JSON tool results so the model can
//! self-correct instead of aborting the whole conversation.

use super::{
    Event, Result, StepRecord, Value, ensure, json,
    workspace::{ContextScope, EditLinesMode, SelectionEditMode, WorkspaceBuffer, truncate_utf8},
};
use std::sync::{atomic::AtomicBool, mpsc::SyncSender};

const MAX_CALL_ARGS: usize = 512 * 1024;
const MAX_STEP_DETAIL: usize = 1024;
const INVALID: &str = "AI 返回了无效的工具调用";

pub(super) fn is_write_tool(name: &str) -> bool {
    matches!(name, "replace_snippet" | "edit_lines" | "edit_selection")
}

pub(super) fn schema(
    scope: ContextScope,
    writable: bool,
    has_references: bool,
    has_library: bool,
) -> Value {
    let mut tools = Vec::new();
    if scope != ContextScope::None {
        tools.extend([
        json!({"type":"function","function":{
            "name":"get_document_info",
            "description":"Get metadata about the current editor context: title, language, scope (document or selection), writable flag, line/char/byte counts, current selection line range, and Markdown heading outline.",
            "parameters":{"type":"object","properties":{},"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"read_lines",
            "description":"Read numbered lines from the current editor document/selection (1-based). Returns up to 200 lines / 16 KiB per call. Follow `next` to continue reading.",
            "parameters":{"type":"object","properties":{
                "start_line":{"type":"integer","description":"1-based first line to read."},
                "end_line":{"type":"integer","description":"1-based inclusive last line to read. Defaults to start_line + 79."},
                "offset":{"type":"integer","description":"UTF-8 byte offset within start_line, default 0."}
            },"required":["start_line"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"search_in_document",
            "description":"Search the current editor document/selection for literal text or regex. Returns matching line numbers, excerpts, and optional context lines.",
            "parameters":{"type":"object","properties":{
                "query":{"type":"string","description":"Search text or regular expression (1..=1024 UTF-8 bytes)."},
                "regex":{"type":"boolean","description":"Interpret query as a regex. Default false."},
                "case_sensitive":{"type":"boolean","description":"Case-sensitive match. Default false."},
                "start_line":{"type":"integer","description":"1-based first line to search. Default 1."},
                "context_lines":{"type":"integer","description":"Number of surrounding lines (0..=5). Default 1."},
                "max_results":{"type":"integer","description":"Maximum matches to return (1..=50). Default 20."}
            },"required":["query"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"highlight_matches",
            "description":"Highlight literal or regex matches in the FlashNote Find panel for the user to inspect. Validates the pattern and reports match count and sample lines.",
            "parameters":{"type":"object","properties":{
                "pattern":{"type":"string","description":"Literal string or Rust regex pattern."},
                "regex":{"type":"boolean","description":"True if pattern is a regex. Default true."},
                "case_sensitive":{"type":"boolean","description":"Case-sensitive match. Default false."},
                "description":{"type":"string","description":"Short label explaining what the pattern matches."}
            },"required":["pattern"],"additionalProperties":false}
        }}),
        json!({"type":"function","function":{
            "name":"create_note",
            "description":"Queue a new FlashNote note card (e.g. summary, TODO list, translation, or report) for the user to open in a new tab with one click.",
            "parameters":{"type":"object","properties":{
                "title":{"type":"string","description":"Suggested note title."},
                "ext":{"type":"string","description":"File extension such as md or txt. Default md."},
                "content":{"type":"string","description":"Complete note content."}
            },"required":["content"],"additionalProperties":false}
        }}),
        ]);
    }

    if scope != ContextScope::None && writable {
        tools.extend([
            json!({"type":"function","function":{
                "name":"replace_snippet",
                "description":"Precisely replace or delete a text snippet in the working copy. Set new_text=\"\" to delete. Prefer this over rewriting large sections. Call read_lines first if unsure of exact text.",
                "parameters":{"type":"object","properties":{
                    "old_text":{"type":"string","description":"Exact text to find (include enough context to be unique)."},
                    "new_text":{"type":"string","description":"Replacement text. Empty string deletes old_text."},
                    "near_line":{"type":"integer","description":"Optional 1-based line number to disambiguate multiple matches."},
                    "replace_all":{"type":"boolean","description":"Replace every occurrence. Default false."}
                },"required":["old_text","new_text"],"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"edit_lines",
                "description":"Edit the working copy by 1-based line range: replace lines (new_text=\"\" deletes them), insert_before start_line, or insert_after end_line.",
                "parameters":{"type":"object","properties":{
                    "start_line":{"type":"integer","description":"1-based first line."},
                    "end_line":{"type":"integer","description":"1-based inclusive last line (defaults to start_line)."},
                    "mode":{"type":"string","enum":["replace","insert_before","insert_after"],"description":"Operation mode. Default replace."},
                    "new_text":{"type":"string","description":"New text for the target lines. Do not include an extra leading newline for insert_before/insert_after (line breaks are added automatically). Empty string deletes when mode=replace."}
                },"required":["start_line","new_text"],"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"edit_selection",
                "description":"Edit or insert around the current editor selection/cursor.",
                "parameters":{"type":"object","properties":{
                    "mode":{"type":"string","enum":["replace","insert_above","insert_below","prepend","append","insert_at_cursor","delete"],"description":"How to modify the selection."},
                    "text":{"type":"string","description":"Text to insert or replace with (ignored when mode=delete)."}
                },"required":["mode"],"additionalProperties":false}
            }}),
        ]);
    }

    if has_references {
        tools.extend([
            json!({"type":"function","function":{
                "name":"list_references",
                "description":"List all user-attached @ reference tabs and notes with their ref_id, title, language, line count, and outline.",
                "parameters":{"type":"object","properties":{},"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"read_reference",
                "description":"Read numbered lines from an attached @ reference document by ref_id (or title). Read-only.",
                "parameters":{"type":"object","properties":{
                    "ref_id":{"type":"string","description":"Reference ID from <attached_references> or list_references."},
                    "start_line":{"type":"integer","description":"1-based first line. Default 1."},
                    "end_line":{"type":"integer","description":"1-based inclusive last line."},
                    "offset":{"type":"integer","description":"UTF-8 byte offset within start_line. Default 0."}
                },"required":["ref_id"],"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"search_references",
                "description":"Search across attached @ reference documents for literal text or regex.",
                "parameters":{"type":"object","properties":{
                    "query":{"type":"string","description":"Search text or regex."},
                    "ref_id":{"type":"string","description":"Optional ref_id to restrict search to one reference."},
                    "regex":{"type":"boolean","description":"Interpret query as regex. Default false."},
                    "case_sensitive":{"type":"boolean","description":"Case-sensitive match. Default false."},
                    "max_results":{"type":"integer","description":"Max matches per reference. Default 10."}
                },"required":["query"],"additionalProperties":false}
            }}),
        ]);
    }

    if has_library {
        tools.extend([
            json!({"type":"function","function":{
                "name":"search_notes",
                "description":"Search the user's managed FlashNote library (excluding trash and external files). Empty query lists recent notes.",
                "parameters":{"type":"object","properties":{
                    "query":{"type":"string","description":"Keywords to search. Empty string lists recent notes."},
                    "limit":{"type":"integer","description":"Max notes to return (1..=20). Default 10."}
                },"required":["query"],"additionalProperties":false}
            }}),
            json!({"type":"function","function":{
                "name":"read_note",
                "description":"Read numbered lines from a managed note returned by search_notes using its note_id. Read-only.",
                "parameters":{"type":"object","properties":{
                    "note_id":{"type":"string","description":"Note ID returned by search_notes."},
                    "start_line":{"type":"integer","description":"1-based first line. Default 1."},
                    "end_line":{"type":"integer","description":"1-based inclusive last line."},
                    "offset":{"type":"integer","description":"UTF-8 byte offset within start_line. Default 0."}
                },"required":["note_id"],"additionalProperties":false}
            }}),
        ]);
    }

    Value::Array(tools)
}

#[derive(Default, Debug, Clone)]
pub(super) struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl Call {
    pub(super) fn push(&mut self, fragment: &Value) -> Result<()> {
        ensure!(
            fragment
                .get("type")
                .is_none_or(|t| t.is_null() || t == "function"),
            INVALID
        );
        if let Some(id) = fragment.get("id").filter(|v| !v.is_null()) {
            let Some(s) = id.as_str() else {
                anyhow::bail!(INVALID);
            };
            ensure!(self.id.len() + s.len() <= 192, INVALID);
            self.id.push_str(s);
        }
        if let Some(name) = fragment.pointer("/function/name").filter(|v| !v.is_null()) {
            let Some(s) = name.as_str() else {
                anyhow::bail!(INVALID);
            };
            ensure!(self.name.len() + s.len() <= 128, INVALID);
            self.name.push_str(s);
        }
        if let Some(args) = fragment
            .pointer("/function/arguments")
            .filter(|v| !v.is_null())
        {
            if let Some(s) = args.as_str() {
                ensure!(self.arguments.len() + s.len() <= MAX_CALL_ARGS, INVALID);
                self.arguments.push_str(s);
            } else if args.is_object() {
                let s = serde_json::to_string(args).map_err(|_| anyhow::anyhow!(INVALID))?;
                ensure!(self.arguments.len() + s.len() <= MAX_CALL_ARGS, INVALID);
                self.arguments.push_str(&s);
            } else {
                anyhow::bail!(INVALID);
            }
        }
        Ok(())
    }

    pub(super) fn ensure_id(&mut self, fallback_index: usize) {
        if self.id.is_empty() || self.id.chars().any(char::is_control) {
            self.id = format!("call_{fallback_index}");
        }
    }

    pub(super) fn message(&self) -> Result<Value> {
        ensure!(!self.name.is_empty() && !self.id.is_empty(), INVALID);
        let args = if self.arguments.trim().is_empty() {
            "{}"
        } else {
            &self.arguments
        };
        Ok(json!({
            "type": "function",
            "id": self.id,
            "function": {
                "name": self.name,
                "arguments": args,
            }
        }))
    }

    pub(super) fn execute(
        &self,
        ws: &mut WorkspaceBuffer,
        cancel: &AtomicBool,
        events: &SyncSender<Event>,
    ) -> Result<(Value, StepRecord, bool)> {
        let start_summary = starting_label(&self.name).to_owned();
        events
            .send(Event::ToolStart {
                id: self.id.clone(),
                name: self.name.clone(),
                summary: start_summary,
            })
            .map_err(|_| anyhow::anyhow!("AI 操作已取消"))?;

        let (ok, summary, payload) = run_tool(&self.name, &self.arguments, ws, cancel);
        let detail = build_detail(&self.arguments, &payload);
        events
            .send(Event::ToolDone {
                id: self.id.clone(),
                name: self.name.clone(),
                ok,
                summary: summary.clone(),
                detail: detail.clone(),
            })
            .map_err(|_| anyhow::anyhow!("AI 操作已取消"))?;

        let record = StepRecord {
            name: self.name.clone(),
            summary,
            detail,
            ok,
        };
        let message = json!({
            "role": "tool",
            "tool_call_id": self.id,
            "content": payload.to_string(),
        });
        Ok((message, record, ok))
    }
}

fn starting_label(name: &str) -> &'static str {
    match name {
        "get_document_info" => "正在查看文档结构…",
        "read_lines" => "正在读取文档内容…",
        "search_in_document" => "正在搜索文档…",
        "replace_snippet" => "正在修改文本片段…",
        "edit_lines" => "正在编辑指定行…",
        "edit_selection" => "正在编辑选区…",
        "create_note" => "正在生成新笔记…",
        "highlight_matches" => "正在校验高亮规则…",
        "list_references" => "正在查看引用文档…",
        "read_reference" => "正在读取引用内容…",
        "search_references" => "正在检索引用文档…",
        "search_notes" => "正在检索笔记库…",
        "read_note" => "正在读取笔记…",
        _ => "正在调用工具…",
    }
}

fn build_detail(args: &str, payload: &Value) -> String {
    let args_short = truncate_utf8(args.trim(), 360);
    let out_str = payload.to_string();
    let out_short = truncate_utf8(
        &out_str,
        MAX_STEP_DETAIL.saturating_sub(args_short.len() + 32),
    );
    if args_short.is_empty() || args_short == "{}" {
        out_short.to_owned()
    } else {
        format!("参数: {args_short}\n结果: {out_short}")
    }
}

fn run_tool(
    name: &str,
    raw_args: &str,
    ws: &mut WorkspaceBuffer,
    cancel: &AtomicBool,
) -> (bool, String, Value) {
    if is_write_tool(name) && !ws.meta.writable {
        return (
            false,
            format!("{name} 跳过（文档只读）"),
            json!({"ok": false, "error": "Document is read-only; writing tools are unavailable. Propose changes in chat or use create_note instead."}),
        );
    }

    let args = if raw_args.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(raw_args) {
            Ok(v) if v.is_object() => v,
            Ok(_) => {
                return (
                    false,
                    format!("{name} 参数无效"),
                    json!({"ok": false, "error": "Arguments must be a JSON object."}),
                );
            }
            Err(e) => {
                return (
                    false,
                    format!("{name} JSON 解析失败"),
                    json!({"ok": false, "error": format!("Invalid JSON arguments: {e}")}),
                );
            }
        }
    };

    let get_usize = |keys: &[&str], default: Option<usize>| -> Result<usize, String> {
        for key in keys {
            if let Some(v) = args.get(*key).filter(|v| !v.is_null()) {
                return v
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| format!("Field `{key}` must be a non-negative integer."));
            }
        }
        default.ok_or_else(|| format!("Missing required integer field `{}`.", keys[0]))
    };

    let get_opt_usize = |key: &str| -> Result<Option<usize>, String> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| format!("Field `{key}` must be a non-negative integer.")),
        }
    };

    let get_bool = |key: &str, default: bool| -> bool {
        args.get(key).and_then(Value::as_bool).unwrap_or(default)
    };

    let get_str = |key: &str| -> Result<String, String> {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("Missing required string field `{key}`."))
    };

    let get_opt_str =
        |key: &str| -> Option<String> { args.get(key).and_then(Value::as_str).map(str::to_owned) };

    match name {
        "get_document_info" => {
            let info = ws.info_json();
            let lines = info["lines"].as_u64().unwrap_or(0);
            let headings = info["outline"].as_array().map_or(0, Vec::len);
            let summary = if headings > 0 {
                format!("查看文档结构 · {lines} 行 · {headings} 个标题")
            } else {
                format!("查看文档结构 · {lines} 行")
            };
            (true, summary, json!({"ok": true, "info": info}))
        }
        "read_lines" => {
            let start = match get_usize(&["start_line", "start"], Some(1)) {
                Ok(n) => n,
                Err(e) => return err_result("读取失败", e),
            };
            let end = if args.get("end_line").is_some_and(|v| !v.is_null()) {
                match get_usize(&["end_line"], None) {
                    Ok(n) => n,
                    Err(e) => return err_result("读取失败", e),
                }
            } else if let Some(count) = args.get("count").and_then(Value::as_u64) {
                start.saturating_add(usize::try_from(count).unwrap_or(80).clamp(1, 200) - 1)
            } else {
                start.saturating_add(79)
            };
            let offset = match get_usize(&["offset"], Some(0)) {
                Ok(n) => n,
                Err(e) => return err_result("读取失败", e),
            };
            match ws.read_lines(start, end, offset) {
                Ok(data) => {
                    let s = data["start_line"].as_u64().unwrap_or(start as u64);
                    let e = data["end_line"].as_u64().unwrap_or(s);
                    let summary = if e < s {
                        "读取文档 · 内容为空".to_owned()
                    } else if s == e {
                        format!("读取第 {s} 行")
                    } else {
                        format!("读取第 {s}–{e} 行")
                    };
                    (true, summary, json!({"ok": true, "data": data}))
                }
                Err(e) => err_result("读取失败", e),
            }
        }
        "search_in_document" => {
            let query = match get_str("query") {
                Ok(q) => q,
                Err(e) => return err_result("搜索失败", e),
            };
            let is_regex = get_bool("regex", false);
            let case_sensitive = get_bool("case_sensitive", false);
            let start_line = match get_usize(&["start_line", "start"], Some(1)) {
                Ok(n) => n,
                Err(e) => return err_result("搜索失败", e),
            };
            let context_lines = match get_usize(&["context_lines"], Some(1)) {
                Ok(n) => n,
                Err(e) => return err_result("搜索失败", e),
            };
            let max_results = match get_usize(&["max_results"], Some(20)) {
                Ok(n) => n,
                Err(e) => return err_result("搜索失败", e),
            };
            match ws.search_in_document(
                &query,
                is_regex,
                case_sensitive,
                start_line,
                context_lines,
                max_results,
            ) {
                Ok(data) => {
                    let count = data["total_matches"].as_u64().unwrap_or(0);
                    let q_short = truncate_utf8(&query, 28);
                    let summary = format!("搜索 \"{q_short}\" · 命中 {count} 处");
                    (true, summary, json!({"ok": true, "data": data}))
                }
                Err(e) => err_result("搜索失败", e),
            }
        }
        "replace_snippet" => {
            let old_text = match get_str("old_text") {
                Ok(s) => s,
                Err(e) => return err_result("修改失败", e),
            };
            let new_text = match get_str("new_text") {
                Ok(s) => s,
                Err(e) => return err_result("修改失败", e),
            };
            let near_line = match get_opt_usize("near_line") {
                Ok(v) => v,
                Err(e) => return err_result("修改失败", e),
            };
            let replace_all = get_bool("replace_all", false);
            match ws.replace_snippet(&old_text, &new_text, near_line, replace_all) {
                Ok((summary, info)) => (true, summary, json!({"ok": true, "result": info})),
                Err(e) => err_result("修改未匹配", e),
            }
        }
        "edit_lines" => {
            let start_line = match get_usize(&["start_line"], None) {
                Ok(n) => n,
                Err(e) => return err_result("行编辑失败", e),
            };
            let end_line = match get_opt_usize("end_line") {
                Ok(Some(n)) => n,
                Ok(None) => start_line,
                Err(e) => return err_result("行编辑失败", e),
            };
            let mode = match get_opt_str("mode").as_deref().unwrap_or("replace") {
                "replace" => EditLinesMode::Replace,
                "insert_before" => EditLinesMode::InsertBefore,
                "insert_after" => EditLinesMode::InsertAfter,
                other => {
                    return err_result(
                        "行编辑失败",
                        format!(
                            "Unknown mode `{other}`. Use replace, insert_before, or insert_after."
                        ),
                    );
                }
            };
            let new_text = match get_str("new_text") {
                Ok(s) => s,
                Err(e) => return err_result("行编辑失败", e),
            };
            match ws.edit_lines(start_line, end_line, mode, &new_text) {
                Ok((summary, info)) => (true, summary, json!({"ok": true, "result": info})),
                Err(e) => err_result("行编辑失败", e),
            }
        }
        "edit_selection" => {
            let mode_str = match get_str("mode") {
                Ok(s) => s,
                Err(e) => return err_result("选区编辑失败", e),
            };
            let mode = match mode_str.as_str() {
                "replace" => SelectionEditMode::Replace,
                "insert_above" => SelectionEditMode::InsertAbove,
                "insert_below" => SelectionEditMode::InsertBelow,
                "prepend" => SelectionEditMode::Prepend,
                "append" => SelectionEditMode::Append,
                "insert_at_cursor" => SelectionEditMode::InsertAtCursor,
                "delete" => SelectionEditMode::Delete,
                other => {
                    return err_result(
                        "选区编辑失败",
                        format!(
                            "Unknown mode `{other}`. Use replace, insert_above, insert_below, prepend, append, insert_at_cursor, or delete."
                        ),
                    );
                }
            };
            let text = get_opt_str("text").unwrap_or_default();
            match ws.edit_selection(mode, &text) {
                Ok((summary, info)) => (true, summary, json!({"ok": true, "result": info})),
                Err(e) => err_result("选区编辑失败", e),
            }
        }
        "create_note" => {
            let content = match get_str("content") {
                Ok(s) => s,
                Err(e) => return err_result("新建笔记失败", e),
            };
            let title = get_opt_str("title");
            let ext = get_opt_str("ext");
            match ws.create_note(title, ext, &content) {
                Ok((summary, info)) => (true, summary, json!({"ok": true, "result": info})),
                Err(e) => err_result("新建笔记失败", e),
            }
        }
        "highlight_matches" => {
            let pattern = match get_str("pattern") {
                Ok(s) => s,
                Err(e) => return err_result("高亮校验失败", e),
            };
            let is_regex = get_bool("regex", true);
            let case_sensitive = get_bool("case_sensitive", false);
            let description = get_opt_str("description");
            match ws.highlight_matches(&pattern, is_regex, case_sensitive, description) {
                Ok((summary, info)) => (true, summary, json!({"ok": true, "result": info})),
                Err(e) => err_result("高亮校验失败", e),
            }
        }
        "list_references" => {
            let data = ws.list_references();
            let count = data["references"].as_array().map_or(0, Vec::len);
            (
                true,
                format!("查看引用清单 · {count} 份"),
                json!({"ok": true, "data": data}),
            )
        }
        "read_reference" => {
            let ref_id = match get_str("ref_id") {
                Ok(s) => s,
                Err(e) => return err_result("读取引用失败", e),
            };
            let start = match get_usize(&["start_line", "start"], Some(1)) {
                Ok(n) => n,
                Err(e) => return err_result("读取引用失败", e),
            };
            let end = match get_opt_usize("end_line") {
                Ok(Some(n)) => n,
                Ok(None) => start.saturating_add(79),
                Err(e) => return err_result("读取引用失败", e),
            };
            let offset = match get_usize(&["offset"], Some(0)) {
                Ok(n) => n,
                Err(e) => return err_result("读取引用失败", e),
            };
            match ws.read_reference(&ref_id, start, end, offset) {
                Ok((summary, data)) => (true, summary, json!({"ok": true, "data": data})),
                Err(e) => err_result("读取引用失败", e),
            }
        }
        "search_references" => {
            let query = match get_str("query") {
                Ok(q) => q,
                Err(e) => return err_result("检索引用失败", e),
            };
            let ref_id = get_opt_str("ref_id");
            let is_regex = get_bool("regex", false);
            let case_sensitive = get_bool("case_sensitive", false);
            let max_results = match get_usize(&["max_results"], Some(10)) {
                Ok(n) => n,
                Err(e) => return err_result("检索引用失败", e),
            };
            match ws.search_references(
                &query,
                ref_id.as_deref(),
                is_regex,
                case_sensitive,
                max_results,
            ) {
                Ok((summary, data)) => (true, summary, json!({"ok": true, "data": data})),
                Err(e) => err_result("检索引用失败", e),
            }
        }
        "search_notes" => {
            let query = get_opt_str("query").unwrap_or_default();
            let limit = match get_usize(&["limit"], Some(10)) {
                Ok(n) => n,
                Err(e) => return err_result("检索笔记库失败", e),
            };
            match ws.search_notes(&query, limit, cancel) {
                Ok((summary, data)) => (true, summary, json!({"ok": true, "data": data})),
                Err(e) => err_result("检索笔记库失败", e),
            }
        }
        "read_note" => {
            let note_id = match get_str("note_id") {
                Ok(s) => s,
                Err(e) => return err_result("读取笔记失败", e),
            };
            let start = match get_usize(&["start_line", "start"], Some(1)) {
                Ok(n) => n,
                Err(e) => return err_result("读取笔记失败", e),
            };
            let end = match get_opt_usize("end_line") {
                Ok(Some(n)) => n,
                Ok(None) => start.saturating_add(79),
                Err(e) => return err_result("读取笔记失败", e),
            };
            let offset = match get_usize(&["offset"], Some(0)) {
                Ok(n) => n,
                Err(e) => return err_result("读取笔记失败", e),
            };
            match ws.read_note(&note_id, start, end, offset) {
                Ok((summary, data)) => (true, summary, json!({"ok": true, "data": data})),
                Err(e) => err_result("读取笔记失败", e),
            }
        }
        other => {
            let mut avail = Vec::new();
            if ws.meta.scope != ContextScope::None {
                avail.extend([
                    "get_document_info",
                    "read_lines",
                    "search_in_document",
                    "highlight_matches",
                    "create_note",
                ]);
                if ws.meta.writable {
                    avail.extend(["replace_snippet", "edit_lines", "edit_selection"]);
                }
            }
            if ws.has_references() {
                avail.extend(["list_references", "read_reference", "search_references"]);
            }
            if ws.has_library() {
                avail.extend(["search_notes", "read_note"]);
            }
            err_result(
                &format!("未知工具 {other}"),
                format!(
                    "Unknown tool `{other}`. Available tools: {}.",
                    avail.join(", ")
                ),
            )
        }
    }
}

fn err_result(summary: &str, error: String) -> (bool, String, Value) {
    (
        false,
        summary.to_owned(),
        json!({"ok": false, "error": error}),
    )
}
