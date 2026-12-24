//! In-memory working copy of the active document or selection. Tools mutate
//! only this buffer and return structured feedback for self-correction.
//! The UI receives a single atomic Changeset with a unified diff.

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

pub const MAX_DOCUMENT: usize = 2 * 1024 * 1024;
pub const MAX_READ_BYTES: usize = 16 * 1024;
pub const MAX_PROPOSED_NOTES: usize = 3;
pub const MAX_REFERENCES: usize = 5;
pub const MAX_REF_BYTES: usize = 512 * 1024;
const MAX_NOTE_BYTES: usize = 256 * 1024;
const MAX_READ_LINES: usize = 200;
const MAX_SEARCH_RESULTS: usize = 50;
const MAX_OUTLINE_ITEMS: usize = 60;
const MAX_REGEX_SIZE: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceKind {
    Tab,
    Note,
}

impl ReferenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::Note => "note",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReferenceDoc {
    pub id: String,
    pub title: String,
    pub lang: String,
    pub kind: ReferenceKind,
    pub text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunk {
    pub header: String,
    pub old_lines: Range<usize>,
    pub new_lines: Range<usize>,
    pub replacement_lines: Vec<String>,
    pub preview_lines: Vec<String>,
    pub added: usize,
    pub removed: usize,
    pub accepted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextScope {
    #[default]
    Selection,
    Document,
    None,
}

impl ContextScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Selection => "selection",
            Self::Document => "document",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DocMeta {
    pub title: String,
    pub lang: String,
    pub writable: bool,
    pub scope: ContextScope,
    pub selection_range: Range<usize>,
    pub selection_start_line: usize,
    pub sel_at_line_start: bool,
    pub sel_at_line_end: bool,
    pub paged_notice: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionEditMode {
    Replace,
    InsertAbove,
    InsertBelow,
    Prepend,
    Append,
    InsertAtCursor,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditLinesMode {
    Replace,
    InsertBefore,
    InsertAfter,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOp {
    ReplaceSnippet {
        old_text: String,
        new_text: String,
        near_line: Option<usize>,
        replace_all: bool,
    },
    EditLines {
        start_line: usize,
        end_line: usize,
        mode: EditLinesMode,
        new_text: String,
    },
    EditSelection {
        mode: SelectionEditMode,
        text: String,
    },
}

#[derive(Clone, Debug)]
pub struct Changeset {
    pub scope: ContextScope,
    pub base_text: Arc<str>,
    pub new_text: String,
    pub base_selection: Range<usize>,
    pub insert_above: Option<String>,
    pub insert_below: Option<String>,
    pub ops: Vec<EditOp>,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub diff: String,
    pub hunks: Vec<DiffHunk>,
    pub summary: String,
}

impl Changeset {
    pub fn supports_partial_apply(&self) -> bool {
        self.hunks.len() >= 2 && self.insert_above.is_none() && self.insert_below.is_none()
    }

    pub fn all_hunks_accepted(&self) -> bool {
        self.hunks.iter().all(|h| h.accepted)
    }

    /// Returns `(accepted_hunks, total_hunks, accepted_added, accepted_removed)`.
    pub fn selected_counts(&self) -> (usize, usize, usize, usize) {
        let mut accepted = 0usize;
        let mut added = 0usize;
        let mut removed = 0usize;
        for h in &self.hunks {
            if h.accepted {
                accepted += 1;
                added += h.added;
                removed += h.removed;
            }
        }
        (accepted, self.hunks.len(), added, removed)
    }

    /// Materialize the document text incorporating only the accepted hunks.
    /// Returns `None` if no hunk is accepted.
    pub fn materialize_selected(&self) -> Option<String> {
        if self.hunks.is_empty() {
            return Some(self.new_text.clone());
        }
        if !self.hunks.iter().any(|h| h.accepted) {
            return None;
        }
        if self.all_hunks_accepted() || !self.supports_partial_apply() {
            return Some(self.new_text.clone());
        }
        let diff = similar::TextDiff::from_lines(self.base_text.as_ref(), &self.new_text);
        let old_slices = diff.old_slices();
        let mut out = String::with_capacity(self.base_text.len().max(self.new_text.len()));
        let mut cursor = 0usize;
        for hunk in &self.hunks {
            if !hunk.accepted {
                continue;
            }
            let start = hunk.old_lines.start.min(old_slices.len());
            let end = hunk.old_lines.end.min(old_slices.len());
            if cursor < start {
                for slice in &old_slices[cursor..start] {
                    out.push_str(slice);
                }
            }
            for line in &hunk.replacement_lines {
                out.push_str(line);
            }
            cursor = end;
        }
        if cursor < old_slices.len() {
            for slice in &old_slices[cursor..] {
                out.push_str(slice);
            }
        }
        Some(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposedNote {
    pub title: String,
    pub ext: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightProposal {
    pub pattern: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub description: String,
    pub matches: usize,
    pub sample_lines: Vec<usize>,
}

/// Normalize CRLF/CR to LF.
pub fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_owned()
    }
}

/// Validate text written by an AI tool. Allows empty string when deletions are permitted.
fn validate_text(text: &str, allow_empty: bool, max_bytes: usize) -> Result<String, String> {
    if text.contains('\0') {
        return Err("Text contains forbidden NUL byte.".into());
    }
    if text.len() > max_bytes {
        return Err(format!("Text exceeds limit of {max_bytes} bytes."));
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("<think>") || text.contains("</think>") {
        return Err("Text must not contain <think> reasoning tags.".into());
    }
    if !allow_empty && text.trim().is_empty() {
        return Err("Text cannot be empty for this operation.".into());
    }
    Ok(normalize_newlines(text))
}

/// Split text into `(line_start_byte, line_end_byte_without_newline)` spans.
/// An empty string returns an empty Vec. A trailing `\n` does not create a phantom empty line.
fn line_spans(text: &str) -> Vec<(usize, usize)> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut start = 0;
    for pos in memchr::memchr_iter(b'\n', bytes) {
        spans.push((start, pos));
        start = pos + 1;
    }
    if start < text.len() {
        spans.push((start, text.len()));
    }
    spans
}

/// 1-based line number for a byte offset. Returns 1 for empty text or offset 0.
pub fn line_at_offset(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    memchr::memchr_iter(b'\n', &text.as_bytes()[..clamped]).count() + 1
}

/// Minimal single-span UTF-8-safe replacement transforming `old` into `new`.
pub fn minimal_patch(old: &str, new: &str) -> Option<(Range<usize>, String)> {
    if old == new {
        return None;
    }
    let ob = old.as_bytes();
    let nb = new.as_bytes();
    let max_prefix = ob.len().min(nb.len());
    let mut prefix = 0;
    while prefix < max_prefix && ob[prefix] == nb[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let max_suffix = max_prefix - prefix;
    let mut suffix = 0;
    while suffix < max_suffix && ob[ob.len() - 1 - suffix] == nb[nb.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0
        && (!old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix))
    {
        suffix -= 1;
    }

    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    Some((prefix..old_end, new[prefix..new_end].to_owned()))
}

/// Apply a sequence of `ReplaceSnippet` ops to a newer document revision when
/// every op matches unambiguously. Returns `None` if any op is not a snippet
/// replace or encounters a missing/ambiguous match.
pub fn rebase_ops(current: &str, ops: &[EditOp]) -> Option<String> {
    if ops.is_empty() {
        return None;
    }
    let mut text = normalize_newlines(current);
    for op in ops {
        let EditOp::ReplaceSnippet {
            old_text,
            new_text,
            near_line,
            replace_all,
        } = op
        else {
            return None;
        };
        let (next, _) =
            apply_replace_snippet(&text, old_text, new_text, *near_line, *replace_all).ok()?;
        text = next;
    }
    Some(text)
}

fn apply_replace_snippet(
    text: &str,
    old_text: &str,
    new_text: &str,
    near_line: Option<usize>,
    replace_all: bool,
) -> Result<(String, Value), String> {
    if old_text.is_empty() {
        return Err("old_text must be non-empty.".into());
    }
    let hits: Vec<usize> = text.match_indices(old_text).map(|(idx, _)| idx).collect();
    if hits.is_empty() {
        return Err(
            "old_text was not found in the current text. Call read_lines or search_in_document to inspect the exact wording and whitespace, then retry."
                .into(),
        );
    }
    if replace_all {
        let count = hits.len();
        let next = text.replace(old_text, new_text);
        if next.len() > MAX_DOCUMENT {
            return Err(format!("Result exceeds {MAX_DOCUMENT} bytes."));
        }
        let lines: Vec<usize> = hits
            .iter()
            .take(10)
            .map(|&i| line_at_offset(text, i))
            .collect();
        return Ok((
            next,
            json!({
                "replaced": count,
                "lines": lines,
            }),
        ));
    }
    let chosen = if hits.len() == 1 {
        hits[0]
    } else if let Some(target_line) = near_line {
        let mut ranked: Vec<(usize, usize)> = hits
            .iter()
            .map(|&idx| (line_at_offset(text, idx).abs_diff(target_line), idx))
            .collect();
        ranked.sort_by_key(|&(dist, _)| dist);
        if ranked.len() >= 2 && ranked[0].0 == ranked[1].0 {
            let lines: Vec<usize> = hits
                .iter()
                .take(12)
                .map(|&i| line_at_offset(text, i))
                .collect();
            return Err(format!(
                "old_text matched {} places and near_line={target_line} is tied. Matching lines: {lines:?}. Include more surrounding context or pass a more specific near_line.",
                hits.len()
            ));
        }
        ranked[0].1
    } else {
        let lines: Vec<usize> = hits
            .iter()
            .take(12)
            .map(|&i| line_at_offset(text, i))
            .collect();
        return Err(format!(
            "old_text matched {} places at lines {lines:?}. Include more surrounding lines to make it unique, pass near_line to disambiguate, or set replace_all=true.",
            hits.len()
        ));
    };
    let line = line_at_offset(text, chosen);
    let mut next = String::with_capacity(text.len() - old_text.len() + new_text.len());
    next.push_str(&text[..chosen]);
    next.push_str(new_text);
    next.push_str(&text[chosen + old_text.len()..]);
    if next.len() > MAX_DOCUMENT {
        return Err(format!("Result exceeds {MAX_DOCUMENT} bytes."));
    }
    Ok((
        next,
        json!({
            "replaced": 1,
            "line": line,
        }),
    ))
}

fn diff_stats(old: &str, new: &str) -> (usize, usize, String) {
    let (added, removed, unified, _) = diff_with_hunks(old, new);
    (added, removed, unified)
}

fn diff_with_hunks(old: &str, new: &str) -> (usize, usize, String, Vec<DiffHunk>) {
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(50))
        .diff_lines(old, new);
    let old_slices = diff.old_slices();
    let new_slices = diff.new_slices();
    let mut added = 0usize;
    let mut removed = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Insert => added += 1,
            similar::ChangeTag::Delete => removed += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(3) {
        let Some(first) = group.first() else {
            continue;
        };
        let last = group.last().unwrap_or(first);
        let old_start = first.old_range().start;
        let old_end = last.old_range().end;
        let new_start = first.new_range().start;
        let new_end = last.new_range().end;
        let mut h_added = 0usize;
        let mut h_removed = 0usize;
        let mut preview_lines = Vec::new();
        for op in &group {
            for change in diff.iter_changes(op) {
                let prefix = match change.tag() {
                    similar::ChangeTag::Insert => {
                        h_added += 1;
                        '+'
                    }
                    similar::ChangeTag::Delete => {
                        h_removed += 1;
                        '-'
                    }
                    similar::ChangeTag::Equal => ' ',
                };
                let body = change.value().strip_suffix('\n').unwrap_or(change.value());
                preview_lines.push(format!("{prefix}{body}"));
            }
        }
        let replacement_lines = new_slices
            .get(new_start..new_end)
            .unwrap_or(&[])
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let old_disp = if old_end == old_start {
            old_start
        } else {
            old_start + 1
        };
        let new_disp = if new_end == new_start {
            new_start
        } else {
            new_start + 1
        };
        let header = format!(
            "@@ -{old_disp},{} +{new_disp},{} @@",
            old_end.saturating_sub(old_start),
            new_end.saturating_sub(new_start)
        );
        if old_end <= old_slices.len() && new_end <= new_slices.len() {
            hunks.push(DiffHunk {
                header,
                old_lines: old_start..old_end,
                new_lines: new_start..new_end,
                replacement_lines,
                preview_lines,
                added: h_added,
                removed: h_removed,
                accepted: true,
            });
        }
    }
    let unified = diff
        .unified_diff()
        .context_radius(3)
        .header("原文", "修改后")
        .to_string();
    (added, removed, unified, hunks)
}

pub(super) fn outline_from(text: &str, lang: &str, max_items: usize) -> Vec<Value> {
    let mut items = Vec::new();
    let mut in_fence = false;
    let is_md = matches!(lang, "markdown" | "md" | "" | "plain");
    for (idx, line) in text.split('\n').enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if is_md && trimmed.starts_with('#') {
            let level = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&level) {
                let rest = &trimmed[level..];
                if rest.starts_with([' ', '\t']) {
                    let heading = rest.trim();
                    if !heading.is_empty() {
                        items.push(json!({
                            "line": idx + 1,
                            "level": level,
                            "text": truncate_utf8(heading, 120),
                        }));
                        if items.len() >= max_items {
                            break;
                        }
                    }
                }
            }
        }
    }
    items
}

fn read_lines_from(
    source: &str,
    text: &str,
    start_line: usize,
    end_line: usize,
    offset: usize,
) -> Result<Value, String> {
    if start_line == 0 {
        return Err("start_line must be >= 1.".into());
    }
    let spans = line_spans(text);
    if spans.is_empty() {
        return Ok(json!({
            "source": source,
            "total_lines": 0,
            "start_line": 1,
            "end_line": 0,
            "text": "",
            "truncated": false,
        }));
    }
    if start_line > spans.len() {
        return Err(format!(
            "start_line {start_line} is out of range (document has {} lines).",
            spans.len()
        ));
    }
    let requested_end = end_line.max(start_line).min(spans.len());
    let max_end = (start_line + MAX_READ_LINES - 1).min(requested_end);
    let mut out = String::new();
    let mut last_line = start_line - 1;
    let mut truncated = max_end < spans.len() && max_end < end_line;
    let mut next = Value::Null;

    for line_no in start_line..=max_end {
        let (s, e) = spans[line_no - 1];
        let raw = &text[s..e];
        let line_offset = if line_no == start_line { offset } else { 0 };
        if line_offset > raw.len() || !raw.is_char_boundary(line_offset) {
            return Err(format!(
                "Invalid UTF-8 byte offset {line_offset} on line {line_no} (length {}).",
                raw.len()
            ));
        }
        let slice = &raw[line_offset..];
        let prefix = if line_offset > 0 {
            format!("{line_no} (+{line_offset}) | ")
        } else {
            format!("{line_no} | ")
        };
        if !out.is_empty() {
            out.push('\n');
        }
        if out.len() + prefix.len() >= MAX_READ_BYTES {
            truncated = true;
            next = json!({"start_line": line_no, "offset": line_offset});
            break;
        }
        out.push_str(&prefix);
        let avail = MAX_READ_BYTES - out.len();
        let take = slice.floor_char_boundary(avail.min(slice.len()));
        out.push_str(&slice[..take]);
        last_line = line_no;
        if take < slice.len() {
            truncated = true;
            next = json!({"start_line": line_no, "offset": line_offset + take});
            break;
        }
    }
    if next.is_null() && max_end < requested_end {
        truncated = true;
        next = json!({"start_line": max_end + 1, "offset": 0});
    }
    let mut result = json!({
        "source": source,
        "total_lines": spans.len(),
        "start_line": start_line,
        "end_line": last_line,
        "text": out,
        "truncated": truncated,
    });
    if !next.is_null() {
        result["next"] = next;
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn search_in_text(
    source: &str,
    text: &str,
    query: &str,
    is_regex: bool,
    case_sensitive: bool,
    start_line: usize,
    context_lines: usize,
    max_results: usize,
) -> Result<Value, String> {
    if query.is_empty() || query.len() > 1024 {
        return Err("query must be 1..=1024 UTF-8 bytes.".into());
    }
    if start_line == 0 {
        return Err("start_line must be >= 1.".into());
    }
    let spans = line_spans(text);
    if spans.is_empty() {
        return Ok(json!({
            "source": source,
            "total_matches": 0,
            "matches": [],
            "truncated": false,
        }));
    }
    let max_results = max_results.clamp(1, MAX_SEARCH_RESULTS);
    let ctx = context_lines.min(5);
    let pattern = if is_regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .size_limit(MAX_REGEX_SIZE)
        .build()
        .map_err(|e| format!("Invalid search pattern: {e}"))?;

    let mut matches = Vec::new();
    let mut total_matches = 0usize;
    let mut truncated = false;

    for (idx, &(s, e)) in spans.iter().enumerate().skip(start_line - 1) {
        let line = &text[s..e];
        let Some(m) = re.find(line) else {
            continue;
        };
        total_matches += 1;
        if matches.len() < max_results {
            let lo = line.ceil_char_boundary(m.start().saturating_sub(80));
            let hi = line.floor_char_boundary((m.end() + 80).min(line.len()));
            let mut item = json!({
                "line": idx + 1,
                "column": line[..m.start()].chars().count() + 1,
                "excerpt": &line[lo..hi],
            });
            if ctx > 0 {
                let from = idx.saturating_sub(ctx);
                let to = (idx + ctx + 1).min(spans.len());
                let snippet = (from..to)
                    .map(|j| {
                        let (ls, le) = spans[j];
                        format!("{} | {}", j + 1, truncate_utf8(&text[ls..le], 240))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                item["context"] = Value::String(snippet);
            }
            matches.push(item);
        } else {
            truncated = true;
        }
    }
    Ok(json!({
        "source": source,
        "total_matches": total_matches,
        "matches": matches,
        "truncated": truncated,
    }))
}

pub(super) struct WorkspaceBuffer {
    pub meta: DocMeta,
    base_text: Arc<str>,
    pub text: String,
    pub selection: Range<usize>,
    base_selection: Range<usize>,
    insert_above: Option<String>,
    insert_below: Option<String>,
    pub ops: Vec<EditOp>,
    pub proposed_notes: Vec<ProposedNote>,
    pub highlight: Option<HighlightProposal>,
    references: Vec<ReferenceDoc>,
    library: Option<flash_store::Store>,
    note_cache: HashMap<String, (String, String)>,
}

impl WorkspaceBuffer {
    pub(super) fn new(meta: DocMeta, initial_text: Arc<str>) -> Self {
        let normalized = normalize_newlines(&initial_text);
        let base_selection = meta.selection_range.clone();
        let selection = if meta.scope == ContextScope::Selection {
            0..normalized.len()
        } else {
            let start = base_selection.start.min(normalized.len());
            let end = base_selection.end.min(normalized.len()).max(start);
            normalized.floor_char_boundary(start)..normalized.floor_char_boundary(end)
        };
        Self {
            meta,
            base_text: Arc::from(normalized.as_str()),
            text: normalized,
            selection,
            base_selection,
            insert_above: None,
            insert_below: None,
            ops: Vec::new(),
            proposed_notes: Vec::new(),
            highlight: None,
            references: Vec::new(),
            library: None,
            note_cache: HashMap::new(),
        }
    }

    pub(super) fn with_context(
        mut self,
        references: Vec<ReferenceDoc>,
        library: Option<flash_store::Store>,
    ) -> Self {
        self.references = references;
        self.library = library;
        self
    }

    pub(super) fn has_references(&self) -> bool {
        !self.references.is_empty()
    }

    pub(super) fn has_library(&self) -> bool {
        self.library.is_some()
    }

    pub(super) fn total_lines(&self) -> usize {
        line_spans(&self.text).len()
    }

    pub(super) fn outline(&self, max_items: usize) -> Vec<Value> {
        outline_from(&self.text, &self.meta.lang, max_items)
    }

    pub(super) fn info_json(&self) -> Value {
        let spans = line_spans(&self.text);
        let sel_start = if self.meta.scope == ContextScope::Selection {
            self.meta.selection_start_line.max(1)
        } else {
            line_at_offset(&self.text, self.selection.start)
        };
        let sel_end = if self.selection.is_empty() {
            sel_start
        } else {
            line_at_offset(&self.text, self.selection.end.saturating_sub(1))
        };
        let mut info = json!({
            "source": "editor",
            "title": self.meta.title,
            "language": if self.meta.lang.is_empty() { "plain" } else { &self.meta.lang },
            "scope": self.meta.scope.as_str(),
            "writable": self.meta.writable,
            "lines": spans.len(),
            "characters": self.text.chars().count(),
            "bytes": self.text.len(),
            "selection": {
                "start_line": sel_start,
                "end_line": sel_end,
                "bytes": self.selection.len(),
                "empty": self.selection.is_empty(),
            },
            "outline": self.outline(MAX_OUTLINE_ITEMS),
        });
        if let Some(notice) = &self.meta.paged_notice {
            info["paged_notice"] = Value::String(notice.clone());
        }
        if let Some(above) = &self.insert_above {
            info["pending_insert_above"] = Value::String(above.clone());
        }
        if let Some(below) = &self.insert_below {
            info["pending_insert_below"] = Value::String(below.clone());
        }
        info
    }

    pub(super) fn read_lines(
        &self,
        start_line: usize,
        end_line: usize,
        offset: usize,
    ) -> Result<Value, String> {
        let mut res = read_lines_from("editor", &self.text, start_line, end_line, offset)?;
        if let Some(above) = &self.insert_above {
            res["pending_insert_above"] = Value::String(above.clone());
        }
        if let Some(below) = &self.insert_below {
            res["pending_insert_below"] = Value::String(below.clone());
        }
        Ok(res)
    }

    pub(super) fn search_in_document(
        &self,
        query: &str,
        is_regex: bool,
        case_sensitive: bool,
        start_line: usize,
        context_lines: usize,
        max_results: usize,
    ) -> Result<Value, String> {
        search_in_text(
            "editor",
            &self.text,
            query,
            is_regex,
            case_sensitive,
            start_line,
            context_lines,
            max_results,
        )
    }

    pub(super) fn list_references(&self) -> Value {
        let items: Vec<Value> = self
            .references
            .iter()
            .map(|r| {
                let norm = normalize_newlines(&r.text);
                json!({
                    "ref_id": r.id,
                    "title": r.title,
                    "kind": r.kind.as_str(),
                    "language": if r.lang.is_empty() { "plain" } else { &r.lang },
                    "lines": line_spans(&norm).len(),
                    "bytes": r.text.len(),
                    "outline": outline_from(&norm, &r.lang, 20),
                })
            })
            .collect();
        json!({"source": "reference", "references": items})
    }

    fn find_reference(&self, ref_id: &str) -> Option<&ReferenceDoc> {
        self.references
            .iter()
            .find(|r| r.id == ref_id)
            .or_else(|| self.references.iter().find(|r| r.title == ref_id))
    }

    pub(super) fn read_reference(
        &self,
        ref_id: &str,
        start_line: usize,
        end_line: usize,
        offset: usize,
    ) -> Result<(String, Value), String> {
        let Some(r) = self.find_reference(ref_id) else {
            let names: Vec<_> = self.references.iter().map(|d| d.id.as_str()).collect();
            return Err(format!(
                "Reference `{ref_id}` not found. Available refs: {names:?}. Call list_references first."
            ));
        };
        let norm = normalize_newlines(&r.text);
        let mut data = read_lines_from("reference", &norm, start_line, end_line, offset)?;
        data["ref_id"] = Value::String(r.id.clone());
        data["title"] = Value::String(r.title.clone());
        let s = data["start_line"].as_u64().unwrap_or(start_line as u64);
        let e = data["end_line"].as_u64().unwrap_or(s);
        let summary = format!("读取引用 · {} (第 {s}–{e} 行)", r.title);
        Ok((summary, data))
    }

    pub(super) fn search_references(
        &self,
        query: &str,
        ref_id: Option<&str>,
        is_regex: bool,
        case_sensitive: bool,
        max_results: usize,
    ) -> Result<(String, Value), String> {
        let targets: Vec<&ReferenceDoc> = if let Some(id) = ref_id {
            let Some(r) = self.find_reference(id) else {
                return Err(format!("Reference `{id}` not found."));
            };
            vec![r]
        } else {
            self.references.iter().collect()
        };
        let mut results = Vec::new();
        let mut total = 0usize;
        for r in targets {
            let norm = normalize_newlines(&r.text);
            let res = search_in_text(
                "reference",
                &norm,
                query,
                is_regex,
                case_sensitive,
                1,
                1,
                max_results,
            )?;
            let count = res["total_matches"].as_u64().unwrap_or(0) as usize;
            if count > 0 {
                total += count;
                results.push(json!({
                    "ref_id": r.id,
                    "title": r.title,
                    "total_matches": count,
                    "matches": res["matches"],
                }));
            }
        }
        let q_short = truncate_utf8(query, 24);
        let summary = format!("检索引用 \"{q_short}\" · 命中 {total} 处");
        Ok((
            summary,
            json!({"source": "reference", "total_matches": total, "results": results}),
        ))
    }

    pub(super) fn search_notes(
        &self,
        query: &str,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<(String, Value), String> {
        let Some(store) = &self.library else {
            return Err("Library search is disabled. Ask the user to enable it in settings or the Agent toolbar.".into());
        };
        let trimmed = query.trim();
        if trimmed.len() > 256 {
            return Err("query must be <= 256 UTF-8 bytes.".into());
        }
        let hits = store
            .search_hits(trimmed, limit.clamp(1, 20), cancel)
            .map_err(|e| format!("Library search failed: {e}"))?;
        let root = store.root();
        let matches: Vec<Value> = hits
            .into_iter()
            .map(|h| {
                let rel = h
                    .note
                    .path
                    .strip_prefix(root)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| {
                        h.note
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    });
                json!({
                    "note_id": h.note.id,
                    "title": h.note.title,
                    "relative_path": rel,
                    "snippet": h.snippet,
                    "pinned": h.note.pinned,
                    "archived": h.note.archived,
                })
            })
            .collect();
        let count = matches.len();
        let q_short = truncate_utf8(trimmed, 24);
        let summary = if trimmed.is_empty() {
            format!("列出笔记库 · {count} 篇")
        } else {
            format!("检索笔记库 \"{q_short}\" · 命中 {count} 篇")
        };
        Ok((
            summary,
            json!({
                "source": "library",
                "total_matches": count,
                "matches": matches,
            }),
        ))
    }

    pub(super) fn read_note(
        &mut self,
        note_id: &str,
        start_line: usize,
        end_line: usize,
        offset: usize,
    ) -> Result<(String, Value), String> {
        let Some(store) = self.library.clone() else {
            return Err("Library search is disabled.".into());
        };
        if note_id.trim().is_empty() {
            return Err("note_id cannot be empty.".into());
        }
        let (title, body) = if let Some(cached) = self.note_cache.get(note_id) {
            cached.clone()
        } else {
            let notes = store
                .notes()
                .map_err(|e| format!("Failed to list notes: {e}"))?;
            let Some(note) = notes.into_iter().find(|n| n.id == note_id) else {
                return Err(format!(
                    "Note `{note_id}` was not found in the active library."
                ));
            };
            let meta =
                std::fs::metadata(&note.path).map_err(|e| format!("Unable to access note: {e}"))?;
            if meta.len() > MAX_REF_BYTES as u64 {
                return Err(format!(
                    "Note exceeds {MAX_REF_BYTES} bytes limit ({} bytes).",
                    meta.len()
                ));
            }
            let doc = store
                .load(&note.path)
                .map_err(|e| format!("Failed to read note: {e}"))?;
            let norm = normalize_newlines(&doc.text);
            let pair = (note.title, norm);
            self.note_cache.insert(note_id.to_owned(), pair.clone());
            pair
        };
        let mut data = read_lines_from("library", &body, start_line, end_line, offset)?;
        data["note_id"] = Value::String(note_id.to_owned());
        data["title"] = Value::String(title.clone());
        if start_line == 1 {
            data["outline"] = Value::Array(outline_from(&body, "markdown", 30));
        }
        let s = data["start_line"].as_u64().unwrap_or(start_line as u64);
        let e = data["end_line"].as_u64().unwrap_or(s);
        let summary = format!("读取笔记 · {title} (第 {s}–{e} 行)");
        Ok((summary, data))
    }

    pub(super) fn replace_snippet(
        &mut self,
        old_text: &str,
        new_text: &str,
        near_line: Option<usize>,
        replace_all: bool,
    ) -> Result<(String, Value), String> {
        let old_norm = normalize_newlines(old_text);
        if old_norm.is_empty() {
            return Err("old_text cannot be empty.".into());
        }
        let new_norm = validate_text(new_text, true, MAX_DOCUMENT)?;
        let (next, mut info) =
            apply_replace_snippet(&self.text, &old_norm, &new_norm, near_line, replace_all)?;
        let (added, removed, _) = diff_stats(&self.text, &next);
        self.text = next;
        self.ops.push(EditOp::ReplaceSnippet {
            old_text: old_norm,
            new_text: new_norm,
            near_line,
            replace_all,
        });
        info["added_lines"] = json!(added);
        info["removed_lines"] = json!(removed);
        let summary = if replace_all {
            let count = info["replaced"].as_u64().unwrap_or(0);
            format!("批量替换 {count} 处 · +{added}/-{removed} 行")
        } else {
            let line = info["line"].as_u64().unwrap_or(1);
            format!("修改片段 · 第 {line} 行 (+{added}/-{removed})")
        };
        Ok((summary, info))
    }

    pub(super) fn edit_lines(
        &mut self,
        start_line: usize,
        end_line: usize,
        mode: EditLinesMode,
        new_text: &str,
    ) -> Result<(String, Value), String> {
        if start_line == 0 {
            return Err("start_line must be >= 1.".into());
        }
        let new_norm = validate_text(new_text, true, MAX_DOCUMENT)?;
        let spans = line_spans(&self.text);
        let total = spans.len();
        let had_trailing_nl = self.text.ends_with('\n');

        let next = if total == 0 {
            if start_line != 1 {
                return Err("Document is empty; use start_line=1.".into());
            }
            new_norm.clone()
        } else {
            if start_line > total {
                return Err(format!(
                    "start_line {start_line} is out of range (document has {total} lines)."
                ));
            }
            let effective_end = end_line.max(start_line);
            if effective_end > total {
                return Err(format!(
                    "end_line {effective_end} is out of range (document has {total} lines)."
                ));
            }
            let mut lines: Vec<&str> = spans.iter().map(|&(s, e)| &self.text[s..e]).collect();
            let replacement: Vec<&str> = if new_norm.is_empty() {
                Vec::new()
            } else {
                new_norm
                    .strip_suffix('\n')
                    .unwrap_or(&new_norm)
                    .split('\n')
                    .collect()
            };
            match mode {
                EditLinesMode::Replace => {
                    lines.splice((start_line - 1)..effective_end, replacement);
                }
                EditLinesMode::InsertBefore => {
                    lines.splice((start_line - 1)..(start_line - 1), replacement);
                }
                EditLinesMode::InsertAfter => {
                    lines.splice(effective_end..effective_end, replacement);
                }
            }
            let mut joined = lines.join("\n");
            if had_trailing_nl && !joined.is_empty() {
                joined.push('\n');
            }
            joined
        };

        if next.len() > MAX_DOCUMENT {
            return Err(format!("Result exceeds {MAX_DOCUMENT} bytes."));
        }
        let (added, removed, _) = diff_stats(&self.text, &next);
        self.text = next;
        let effective_end = end_line.max(start_line);
        self.ops.push(EditOp::EditLines {
            start_line,
            end_line: effective_end,
            mode,
            new_text: new_norm,
        });
        let label = match mode {
            EditLinesMode::Replace if new_text.is_empty() => "删除",
            EditLinesMode::Replace => "修改",
            EditLinesMode::InsertBefore => "前插",
            EditLinesMode::InsertAfter => "后插",
        };
        let range_label = if start_line == effective_end || mode != EditLinesMode::Replace {
            format!("第 {start_line} 行")
        } else {
            format!("第 {start_line}–{effective_end} 行")
        };
        let summary = format!("{label}{range_label} · +{added}/-{removed} 行");
        Ok((
            summary,
            json!({
                "mode": label,
                "start_line": start_line,
                "end_line": effective_end,
                "added_lines": added,
                "removed_lines": removed,
                "total_lines": self.total_lines(),
            }),
        ))
    }

    pub(super) fn edit_selection(
        &mut self,
        mode: SelectionEditMode,
        text: &str,
    ) -> Result<(String, Value), String> {
        let allow_empty = matches!(mode, SelectionEditMode::Delete);
        let text_norm = if mode == SelectionEditMode::Delete {
            String::new()
        } else {
            validate_text(text, allow_empty, MAX_DOCUMENT)?
        };
        let prev = self.text.clone();
        let mut queued_only = false;
        let mut queued_added_lines = 0usize;
        let summary = if self.meta.scope == ContextScope::Selection {
            match mode {
                SelectionEditMode::Replace | SelectionEditMode::InsertAtCursor => {
                    self.text = text_norm.clone();
                    self.selection = 0..self.text.len();
                    "替换选区".to_owned()
                }
                SelectionEditMode::Delete => {
                    self.text.clear();
                    self.selection = 0..0;
                    "删除选区".to_owned()
                }
                SelectionEditMode::Prepend => {
                    self.text.insert_str(0, &text_norm);
                    self.selection = 0..self.text.len();
                    "选区前插入".to_owned()
                }
                SelectionEditMode::Append => {
                    self.text.push_str(&text_norm);
                    self.selection = 0..self.text.len();
                    "选区后追加".to_owned()
                }
                SelectionEditMode::InsertAbove => {
                    let trimmed = text_norm.trim_matches('\n');
                    if !self.text.is_empty() && self.meta.sel_at_line_start {
                        self.text.insert_str(0, &format!("{trimmed}\n"));
                        self.selection = 0..self.text.len();
                    } else {
                        match &mut self.insert_above {
                            Some(existing) if !existing.is_empty() => {
                                let merged = format!("{trimmed}\n{existing}");
                                *existing = merged;
                            }
                            slot => *slot = Some(trimmed.to_owned()),
                        }
                        queued_only = true;
                        queued_added_lines = line_spans(trimmed).len().max(1);
                    }
                    "选区上方插入新行".to_owned()
                }
                SelectionEditMode::InsertBelow => {
                    let trimmed = text_norm.trim_matches('\n');
                    if !self.text.is_empty() && self.meta.sel_at_line_end {
                        if self.text.ends_with('\n') {
                            let pos = self.text.len() - 1;
                            self.text.insert_str(pos, &format!("\n{trimmed}"));
                        } else {
                            self.text.push('\n');
                            self.text.push_str(trimmed);
                        }
                        self.selection = 0..self.text.len();
                    } else {
                        match &mut self.insert_below {
                            Some(existing) if !existing.is_empty() => {
                                existing.push('\n');
                                existing.push_str(trimmed);
                            }
                            slot => *slot = Some(trimmed.to_owned()),
                        }
                        queued_only = true;
                        queued_added_lines = line_spans(trimmed).len().max(1);
                    }
                    "选区下方插入新行".to_owned()
                }
            }
        } else {
            let range = self.selection.clone();
            match mode {
                SelectionEditMode::Replace | SelectionEditMode::InsertAtCursor => {
                    let end = range.start + text_norm.len();
                    self.text.replace_range(range.clone(), &text_norm);
                    self.selection = range.start..end;
                    if range.is_empty() {
                        "光标处插入".to_owned()
                    } else {
                        "替换选区".to_owned()
                    }
                }
                SelectionEditMode::Delete => {
                    self.text.replace_range(range.clone(), "");
                    self.selection = range.start..range.start;
                    "删除选区".to_owned()
                }
                SelectionEditMode::Prepend => {
                    self.text.insert_str(range.start, &text_norm);
                    self.selection = range.start..(range.end + text_norm.len());
                    "选区前插入".to_owned()
                }
                SelectionEditMode::Append => {
                    self.text.insert_str(range.end, &text_norm);
                    self.selection = range.start..(range.end + text_norm.len());
                    "选区后追加".to_owned()
                }
                SelectionEditMode::InsertAbove => {
                    let start = self.text[..range.start].rfind('\n').map_or(0, |i| i + 1);
                    let ins = format!("{}\n", text_norm.trim_matches('\n'));
                    self.text.insert_str(start, &ins);
                    self.selection = (range.start + ins.len())..(range.end + ins.len());
                    "选区上方插入新行".to_owned()
                }
                SelectionEditMode::InsertBelow => {
                    let end = if range.end > range.start && self.text[range.clone()].ends_with('\n')
                    {
                        range.end - 1
                    } else {
                        range.end
                            + self.text[range.end..]
                                .find('\n')
                                .unwrap_or(self.text.len() - range.end)
                    };
                    let ins = format!("\n{}", text_norm.trim_matches('\n'));
                    self.text.insert_str(end, &ins);
                    "选区下方插入新行".to_owned()
                }
            }
        };
        if self.text.len() > MAX_DOCUMENT {
            self.text = prev;
            return Err(format!("Result exceeds {MAX_DOCUMENT} bytes."));
        }
        self.ops.push(EditOp::EditSelection {
            mode,
            text: text_norm,
        });
        let (added, removed) = if queued_only {
            (queued_added_lines, 0)
        } else {
            let (a, r, _) = diff_stats(&prev, &self.text);
            (a, r)
        };
        let detail = if added == 0 && removed == 0 {
            summary.clone()
        } else {
            format!("{summary} · +{added}/-{removed} 行")
        };
        let mut info = json!({
            "applied_to_buffer": true,
            "action": summary,
            "added_lines": added,
            "removed_lines": removed,
            "total_lines": self.total_lines(),
        });
        if queued_only {
            info["queued_outside_selection"] = Value::Bool(true);
            info["note"] = Value::String(
                "Queued to insert on the adjacent line when applied (kept separate from the mid-line selection buffer). Do not repeat with edit_lines.".into(),
            );
        }
        Ok((detail, info))
    }

    pub(super) fn create_note(
        &mut self,
        title: Option<String>,
        ext: Option<String>,
        content: &str,
    ) -> Result<(String, Value), String> {
        if self.proposed_notes.len() >= MAX_PROPOSED_NOTES {
            return Err(format!(
                "Maximum {MAX_PROPOSED_NOTES} proposed notes per turn."
            ));
        }
        let body = validate_text(content, false, MAX_NOTE_BYTES)?;
        let ext = ext
            .unwrap_or_else(|| "md".into())
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let ext = if ext.is_empty()
            || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
            || ext.len() > 16
        {
            "md".to_owned()
        } else {
            ext
        };
        let title = title
            .map(|t| t.trim().replace(['\r', '\n', '/', '\\'], " "))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                body.lines()
                    .map(|l| l.trim().trim_start_matches('#').trim())
                    .find(|l| !l.is_empty())
                    .map(|l| truncate_utf8(l, 48).to_owned())
                    .unwrap_or_else(|| "AI 笔记".into())
            });
        let note = ProposedNote {
            title: title.clone(),
            ext: ext.clone(),
            content: body,
        };
        self.proposed_notes.push(note);
        let summary = format!("建议新建笔记 · {title}.{ext}");
        Ok((
            summary,
            json!({
                "queued": true,
                "title": title,
                "ext": ext,
                "index": self.proposed_notes.len() - 1,
            }),
        ))
    }

    pub(super) fn highlight_matches(
        &mut self,
        pattern: &str,
        is_regex: bool,
        case_sensitive: bool,
        description: Option<String>,
    ) -> Result<(String, Value), String> {
        if pattern.is_empty() || pattern.len() > 4096 {
            return Err("pattern must be 1..=4096 UTF-8 bytes.".into());
        }
        let expr = if is_regex {
            pattern.to_owned()
        } else {
            regex::escape(pattern)
        };
        let re = RegexBuilder::new(&expr)
            .case_insensitive(!case_sensitive)
            .size_limit(MAX_REGEX_SIZE)
            .build()
            .map_err(|e| format!("Invalid regex pattern: {e}"))?;
        let mut count = 0usize;
        let mut sample_lines = Vec::new();
        for (idx, line) in self.text.split('\n').enumerate() {
            let found = re.find_iter(line).count();
            if found > 0 {
                count += found;
                if sample_lines.len() < 10 {
                    sample_lines.push(idx + 1);
                }
            }
        }
        let desc = description
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| pattern.to_owned());
        self.highlight = Some(HighlightProposal {
            pattern: pattern.to_owned(),
            regex: is_regex,
            case_sensitive,
            description: desc.clone(),
            matches: count,
            sample_lines: sample_lines.clone(),
        });
        let summary = format!("高亮匹配 · {count} 处");
        Ok((
            summary,
            json!({
                "ready": true,
                "pattern": pattern,
                "regex": is_regex,
                "case_sensitive": case_sensitive,
                "matches": count,
                "sample_lines": sample_lines,
                "description": desc,
            }),
        ))
    }

    pub(super) fn changeset(&self) -> Option<Changeset> {
        let changed = self.text != self.base_text.as_ref()
            || self.insert_above.is_some()
            || self.insert_below.is_some();
        if !changed {
            return None;
        }
        let preview_new = if self.meta.scope == ContextScope::Selection
            && (self.insert_above.is_some() || self.insert_below.is_some())
        {
            let mut combined = String::new();
            if let Some(above) = &self.insert_above {
                combined.push_str(above);
                combined.push('\n');
            }
            combined.push_str(&self.text);
            if let Some(below) = &self.insert_below {
                if !combined.ends_with('\n') && !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(below);
            }
            combined
        } else {
            self.text.clone()
        };
        let (added_lines, removed_lines, diff, hunks) =
            diff_with_hunks(self.base_text.as_ref(), &preview_new);
        let op_count = self.ops.len().max(1);
        let summary = format!("{op_count} 处修改 · +{added_lines} / -{removed_lines} 行");
        Some(Changeset {
            scope: self.meta.scope,
            base_text: self.base_text.clone(),
            new_text: self.text.clone(),
            base_selection: self.base_selection.clone(),
            insert_above: self.insert_above.clone(),
            insert_below: self.insert_below.clone(),
            ops: self.ops.clone(),
            added_lines,
            removed_lines,
            diff,
            hunks,
            summary,
        })
    }
}

pub(super) fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        s
    } else {
        &s[..s.floor_char_boundary(max_bytes)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(text: &str, scope: ContextScope, writable: bool) -> WorkspaceBuffer {
        WorkspaceBuffer::new(
            DocMeta {
                title: "demo.md".into(),
                lang: "markdown".into(),
                writable,
                scope,
                selection_range: 0..0,
                selection_start_line: 1,
                sel_at_line_start: false,
                sel_at_line_end: false,
                paged_notice: None,
            },
            text.into(),
        )
    }

    #[test]
    fn outline_skips_fenced_code_and_reads_utf8_safely() {
        let doc = "# 标题一\n```md\n# 注释\n```\n## 二级标题\n内容梨子\n";
        let buf = ws(doc, ContextScope::Document, true);
        let info = buf.info_json();
        let outline = info["outline"].as_array().unwrap();
        assert_eq!(outline.len(), 2);
        assert_eq!(outline[0]["text"], "标题一");
        assert_eq!(outline[1]["line"], 5);
        let read = buf.read_lines(1, 3, 0).unwrap();
        assert!(read["text"].as_str().unwrap().contains("1 | # 标题一"));
        assert!(buf.read_lines(0, 1, 0).is_err());
        assert!(buf.read_lines(99, 100, 0).is_err());
        assert!(buf.read_lines(6, 6, 1).is_err());
    }

    #[test]
    fn replace_snippet_supports_delete_disambiguation_and_rebase() {
        let mut buf = ws("alpha\nbeta\nalpha\ngamma\n", ContextScope::Document, true);
        assert!(buf.replace_snippet("missing", "x", None, false).is_err());
        assert!(buf.replace_snippet("alpha", "x", None, false).is_err());
        buf.replace_snippet("alpha", "ALPHA", Some(3), false)
            .unwrap();
        assert_eq!(buf.text, "alpha\nbeta\nALPHA\ngamma\n");
        buf.replace_snippet("beta\n", "", None, false).unwrap();
        assert_eq!(buf.text, "alpha\nALPHA\ngamma\n");
        let rebased = rebase_ops("alpha\nbeta\nalpha\ngamma\nFOOTER\n", &buf.ops).unwrap();
        assert_eq!(rebased, "alpha\nALPHA\ngamma\nFOOTER\n");
        // Inserting 1 line at top puts `alpha` at lines 2 and 4, which ties near_line=3.
        assert!(rebase_ops("HEAD\nalpha\nbeta\nalpha\ngamma\n", &buf.ops).is_none());
    }

    #[test]
    fn minimal_patch_handles_utf8_boundaries() {
        let old = "你好，世界！";
        let new = "你好，Rust世界！";
        let (range, inserted) = minimal_patch(old, new).unwrap();
        let mut out = old.to_owned();
        out.replace_range(range, &inserted);
        assert_eq!(out, new);
    }

    #[test]
    fn diff_hunks_support_partial_cherry_pick_and_preserve_newlines() {
        let mut lines: Vec<String> = (1..=20).map(|i| format!("line {i}")).collect();
        let original = format!("{}\n", lines.join("\n"));
        lines[1] = "LINE TWO".into();
        lines[17] = "LINE EIGHTEEN".into();
        let mut buf = ws(&original, ContextScope::Document, true);
        buf.replace_snippet("line 2\n", "LINE TWO\n", None, false)
            .unwrap();
        buf.replace_snippet("line 18", "LINE EIGHTEEN", None, false)
            .unwrap();
        let mut cs = buf.changeset().unwrap();
        assert_eq!(cs.hunks.len(), 2);
        assert!(cs.supports_partial_apply());
        // Accept all
        assert_eq!(cs.materialize_selected().unwrap(), cs.new_text);
        // Only hunk 2
        cs.hunks[0].accepted = false;
        let only_second = cs.materialize_selected().unwrap();
        assert!(only_second.contains("line 2\n"));
        assert!(only_second.contains("LINE EIGHTEEN\n"));
        // Only hunk 1
        cs.hunks[0].accepted = true;
        cs.hunks[1].accepted = false;
        let only_first = cs.materialize_selected().unwrap();
        assert!(only_first.contains("LINE TWO\n"));
        assert!(only_first.contains("line 18\n"));
        // None
        cs.hunks[0].accepted = false;
        assert!(cs.materialize_selected().is_none());
    }

    #[test]
    fn references_and_library_tools_respect_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            flash_store::Store::open(dir.path().join("data"), dir.path().join("notes")).unwrap();
        let kept = store
            .create_named("# 架构设计\n离线同步使用 WebDAV\n", "md", "docs", "arch")
            .unwrap();
        let trashed = store
            .create_named("# 废弃草稿\n离线同步旧方案\n", "md", "", "old")
            .unwrap();
        let kept_id = kept.id.unwrap();
        let trashed_id = trashed.id.unwrap();
        store.delete(&trashed_id).unwrap();

        let reference = ReferenceDoc {
            id: "tab:r1".into(),
            title: "spec.md".into(),
            lang: "markdown".into(),
            kind: ReferenceKind::Tab,
            text: "# Spec\nAPI_VERSION = 2\n".into(),
        };
        let mut buf =
            ws("current", ContextScope::Document, true).with_context(vec![reference], Some(store));

        assert_eq!(
            buf.list_references()["references"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let (_, rdata) = buf.read_reference("tab:r1", 1, 10, 0).unwrap();
        assert!(rdata["text"].as_str().unwrap().contains("API_VERSION = 2"));
        let (_, sdata) = buf
            .search_references("API_VERSION", None, false, false, 10)
            .unwrap();
        assert_eq!(sdata["total_matches"], 1);

        let cancel = AtomicBool::new(false);
        let (_, hits) = buf.search_notes("离线同步", 10, &cancel).unwrap();
        let list = hits["matches"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["note_id"], kept_id);
        let rel = list[0]["relative_path"].as_str().unwrap();
        assert!(!rel.contains(':'));
        assert!(rel.ends_with("arch.md"));

        let (_, ndata) = buf.read_note(&kept_id, 1, 10, 0).unwrap();
        assert!(ndata["text"].as_str().unwrap().contains("WebDAV"));
        assert!(buf.read_note(&trashed_id, 1, 10, 0).is_err());
        assert!(buf.read_note("nonexistent-id", 1, 10, 0).is_err());
    }

    #[test]
    fn selection_insert_below_and_above_mutate_line_boundary_buffer_directly() {
        let mut buf = WorkspaceBuffer::new(
            DocMeta {
                title: "demo.txt".into(),
                lang: "plain".into(),
                writable: true,
                scope: ContextScope::Selection,
                selection_range: 0..24,
                selection_start_line: 1,
                sel_at_line_start: true,
                sel_at_line_end: true,
                paged_notice: None,
            },
            "这是一条测试消息".into(),
        );
        let (_, info) = buf
            .edit_selection(
                SelectionEditMode::InsertBelow,
                "English: This is a test message.\n日本語: これはテストメッセージです。\n繁體中文: 這是一則測試訊息。",
            )
            .unwrap();
        // `similar::TextDiff::from_lines` counts adding `\n` to the previously
        // unterminated line 1 as -1/+4 lines (net +3 lines, 4 total lines).
        assert_eq!(info["added_lines"], 4);
        assert_eq!(info["removed_lines"], 1);
        assert_eq!(info["total_lines"], 4);
        assert!(buf.insert_below.is_none());
        let read = buf.read_lines(1, 10, 0).unwrap();
        assert_eq!(read["total_lines"], 4);
        assert!(read["text"].as_str().unwrap().contains("4 | 繁體中文"));
        assert_eq!(buf.info_json()["lines"], 4);
        assert!(buf.info_json().get("pending_insert_below").is_none());

        buf.replace_snippet("This is a test message.", "Test message.", None, false)
            .unwrap();
        let cs = buf.changeset().unwrap();
        assert!(cs.insert_below.is_none());
        assert_eq!(line_spans(&cs.new_text).len(), 4);
        assert_eq!(cs.new_text.matches("日本語:").count(), 1);

        // Trailing newline selection inserts cleanly before final '\n'.
        let mut trailing = WorkspaceBuffer::new(
            DocMeta {
                writable: true,
                scope: ContextScope::Selection,
                selection_range: 0..6,
                selection_start_line: 1,
                sel_at_line_start: true,
                sel_at_line_end: true,
                ..DocMeta::default()
            },
            "line1\n".into(),
        );
        trailing
            .edit_selection(SelectionEditMode::InsertBelow, "Hello")
            .unwrap();
        assert_eq!(trailing.text, "line1\nHello\n");
        trailing
            .edit_selection(SelectionEditMode::InsertAbove, "Top")
            .unwrap();
        assert_eq!(trailing.text, "Top\nline1\nHello\n");
        assert!(trailing.insert_above.is_none());
        assert!(trailing.insert_below.is_none());
    }

    #[test]
    fn midline_selection_queues_insert_below_and_surfaces_pending_state() {
        let mut buf = WorkspaceBuffer::new(
            DocMeta {
                writable: true,
                scope: ContextScope::Selection,
                selection_range: 2..8,
                selection_start_line: 1,
                sel_at_line_start: false,
                sel_at_line_end: false,
                ..DocMeta::default()
            },
            "middle".into(),
        );
        let (_, info) = buf
            .edit_selection(SelectionEditMode::InsertBelow, "lineA\nlineB")
            .unwrap();
        assert_eq!(info["added_lines"], 2);
        assert_eq!(info["queued_outside_selection"], true);
        assert!(info["note"].as_str().unwrap().contains("edit_lines"));
        assert_eq!(buf.info_json()["pending_insert_below"], "lineA\nlineB");
        assert_eq!(
            buf.read_lines(1, 5, 0).unwrap()["pending_insert_below"],
            "lineA\nlineB"
        );
        // Second insert_below appends instead of overwriting.
        buf.edit_selection(SelectionEditMode::InsertBelow, "lineC")
            .unwrap();
        let cs = buf.changeset().unwrap();
        assert_eq!(cs.insert_below.as_deref(), Some("lineA\nlineB\nlineC"));
    }
}
