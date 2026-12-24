use super::menus::{QUICK_ACTIONS, TRANSLATIONS};
use super::*;
use crate::remote::agent::{ContextScope, StepRecord, Thinking, TraceItem};
use crate::services::{ChangeCard, ChangeState, LiveItem, LiveStep};
use crate::view::links;
use gpui_kit::base::{ElementExt as _, SelectableText};
use gpui_kit::component::{
    spinner::Spinner,
    text::{MarkdownExtensions, TextView},
};

const MAX_DIFF_PREVIEW_LINES: usize = 80;
const MAX_THINKING_SEGMENT_BYTES: usize = 4096;

fn excerpt(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_owned();
    }
    format!("{}…", &s[..s.floor_char_boundary(limit)])
}

fn tail_excerpt(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_owned();
    }
    let start = s.ceil_char_boundary(s.len().saturating_sub(limit));
    format!("…{}", &s[start..])
}

fn tool_icon(name: &str) -> &'static str {
    match name {
        "search_in_document" | "search_references" | "search_notes" | "highlight_matches" => {
            "search"
        }
        "replace_snippet" | "edit_lines" | "edit_selection" => "pencil-line",
        "create_note" => "file-plus",
        "get_document_info" | "read_lines" | "list_references" | "read_reference" | "read_note" => {
            "file-text"
        }
        _ => "circle-check",
    }
}

fn timeline_from_turn(thinking: &str, steps: &[StepRecord], raw: &[TraceItem]) -> Vec<LiveItem> {
    if !raw.is_empty() {
        return raw
            .iter()
            .enumerate()
            .map(|(i, item)| match item {
                TraceItem::Thinking(t) => LiveItem::Thinking(t.clone()),
                TraceItem::Tool(s) => LiveItem::Tool(LiveStep {
                    id: format!("hist_{i}"),
                    name: s.name.clone(),
                    summary: s.summary.clone(),
                    detail: s.detail.clone(),
                    done: true,
                    ok: s.ok,
                }),
            })
            .collect();
    }
    let mut items = Vec::new();
    if !thinking.trim().is_empty() {
        items.push(LiveItem::Thinking(thinking.to_owned()));
    }
    for (i, s) in steps.iter().enumerate() {
        items.push(LiveItem::Tool(LiveStep {
            id: format!("hist_{i}"),
            name: s.name.clone(),
            summary: s.summary.clone(),
            detail: s.detail.clone(),
            done: true,
            ok: s.ok,
        }));
    }
    items
}

fn timeline_from_live(thinking: &str, steps: &[LiveStep], raw: &[LiveItem]) -> Vec<LiveItem> {
    if !raw.is_empty() {
        return raw.to_vec();
    }
    let mut items = Vec::new();
    if !thinking.trim().is_empty() {
        items.push(LiveItem::Thinking(thinking.to_owned()));
    }
    for step in steps {
        items.push(LiveItem::Tool(step.clone()));
    }
    items
}

fn user_bubble(c: &Cx, id: impl Into<ElementId>, text: String) -> Div {
    let p = colors(c);
    row().justify_end().flex_shrink_0().pl(px(36.)).child(
        div()
            .min_w_0()
            .max_w_full()
            .whitespace_normal()
            .text_size(px(14.))
            .line_height(px(22.))
            .text_color(p.ink)
            .rounded(px(16.))
            .rounded_br(px(4.))
            .px(px(13.))
            .py(px(8.))
            .bg(p.wash)
            .child(SelectableText::new(id, SharedString::from(text))),
    )
}

impl Desk {
    fn rich_answer(&self, c: &Cx, id: impl Into<ElementId>, text: &str, diff: bool) -> AnyElement {
        let p = colors(c);
        let content: SharedString = if diff {
            format!("```diff\n{text}\n```").into()
        } else {
            text.to_owned().into()
        };
        let tx = self.sender.clone();
        let copy_label = tr("复制代码");
        let copied_msg = tr("已复制代码");
        div()
            .w_full()
            .min_w_0()
            .text_size(px(13.5))
            .line_height(px(21.))
            .text_color(p.ink)
            .child(
                TextView::markdown(id, content)
                    .scrollable(false)
                    .selectable(true)
                    .markdown_extensions(MarkdownExtensions::default().raw_html(false))
                    .on_link_click(|url, _, _, c| {
                        if let Some(target) = links::web_target(url) {
                            c.open_url(target.as_str());
                        }
                    })
                    .code_block_actions(move |block, _, _| {
                        let code = block.code().to_string();
                        let tx = tx.clone();
                        let tip: SharedString = copy_label.clone().into();
                        let done = copied_msg.clone();
                        div()
                            .id(("ai-code-copy", block.span.map_or(0, |s| s.start)))
                            .role(Role::Button)
                            .aria_label(tip.clone())
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .text_size(px(11.))
                            .text_color(p.muted)
                            .bg(p.surface.opacity(0.85))
                            .border_1()
                            .border_color(p.line)
                            .hover(move |b| b.text_color(p.ink).bg(p.hover))
                            .child(ico("copy", 11.))
                            .child(tip)
                            .on_mouse_down(MouseButton::Left, |_, w, c| {
                                w.prevent_default();
                                c.stop_propagation();
                            })
                            .on_click(move |_, _, c| {
                                c.stop_propagation();
                                c.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                                let done = done.clone();
                                tx.post(move |d, _, _| d.info(done));
                            })
                    })
                    .w_full()
                    .min_w_0(),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn process_timeline(
        &self,
        c: &Cx,
        turn_idx: usize,
        items: &[LiveItem],
        thinking_ms: u64,
        streaming: bool,
        has_answer: bool,
        stopped: bool,
    ) -> Stateful<Div> {
        let p = colors(c);
        let open = self.assistant.timeline_open(turn_idx);
        let has_thinking = items
            .iter()
            .any(|it| matches!(it, LiveItem::Thinking(t) if !t.trim().is_empty()));
        let tool_count = items
            .iter()
            .filter(|it| matches!(it, LiveItem::Tool(_)))
            .count();

        let title = if streaming && !has_answer {
            if let Some(LiveItem::Tool(step)) = items.last()
                && !step.done
            {
                step.summary.clone()
            } else if thinking_ms >= 1000 {
                crate::i18n::message(&format!("正在思考 · {} 秒", thinking_ms / 1000))
            } else {
                tr("正在思考…")
            }
        } else if stopped && !has_answer {
            tr("思考已停止")
        } else if has_thinking {
            let secs = (thinking_ms.saturating_add(500) / 1000).max(1);
            if tool_count > 0 && thinking_ms > 0 {
                crate::i18n::message(&format!("已深度思考（用时 {secs} 秒 · {tool_count} 步）"))
            } else if thinking_ms > 0 {
                crate::i18n::message(&format!("已深度思考（用时 {secs} 秒）"))
            } else {
                tr("已深度思考")
            }
        } else {
            crate::i18n::message(&format!("已执行 {tool_count} 步操作"))
        };

        let title_active = streaming && !has_answer;
        let header = button(c, "", C::AIToggleThinking(turn_idx))
            .id(SharedString::from(format!("ai-think-btn-{turn_idx}")))
            .h(px(30.))
            .px(px(6.))
            .gap(px(6.))
            .rounded(px(8.))
            .text_size(px(13.))
            .text_color(if title_active { p.ink } else { p.muted })
            .child(if title_active {
                Spinner::new().color(p.accent).into_any_element()
            } else if stopped && !has_answer {
                ico("sparkles", 14.).text_color(p.hint).into_any_element()
            } else {
                ico("sparkles", 14.).text_color(p.accent).into_any_element()
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                ico(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    12.,
                )
                .text_color(p.hint),
            );

        let last_idx = items.len().saturating_sub(1);
        let mut rail = col().pl(px(4.)).pt(px(4.)).pb(px(2.));
        if open {
            for (item_idx, item) in items.iter().enumerate() {
                let is_last = item_idx == last_idx;
                match item {
                    LiveItem::Thinking(text) => {
                        if text.trim().is_empty() {
                            continue;
                        }
                        let active_dot = streaming && is_last && !has_answer;
                        let display = if streaming && is_last {
                            tail_excerpt(text.trim(), MAX_THINKING_SEGMENT_BYTES)
                        } else {
                            excerpt(text.trim(), MAX_THINKING_SEGMENT_BYTES)
                        };
                        let gutter = col()
                            .w(px(16.))
                            .flex_shrink_0()
                            .items_center()
                            .child(div().h(px(6.)).flex_shrink_0())
                            .child(div().size(px(5.)).flex_shrink_0().rounded_full().bg(
                                if active_dot {
                                    p.accent
                                } else {
                                    p.hint.opacity(0.65)
                                },
                            ))
                            .when(!is_last, |b| {
                                b.child(div().w(px(1.)).flex_1().mt(px(4.)).bg(p.line))
                            });
                        let content = div()
                            .flex_1()
                            .min_w_0()
                            .pb(px(if is_last { 2. } else { 8. }))
                            .text_size(px(12.5))
                            .line_height(px(19.))
                            .text_color(p.muted)
                            .whitespace_normal()
                            .child(display);
                        rail = rail.child(
                            div()
                                .flex()
                                .items_stretch()
                                .gap(px(8.))
                                .min_w_0()
                                .child(gutter)
                                .child(content),
                        );
                    }
                    LiveItem::Tool(step) => {
                        let expanded = self.assistant.step_open.contains(&(turn_idx, item_idx));
                        let has_detail = !step.detail.is_empty();
                        let gutter = col()
                            .w(px(16.))
                            .flex_shrink_0()
                            .items_center()
                            .child(div().h(px(5.)).flex_shrink_0())
                            .child(if !step.done {
                                Spinner::new().color(p.accent).into_any_element()
                            } else if !step.ok {
                                ico("circle-alert", 13.)
                                    .text_color(p.warn)
                                    .into_any_element()
                            } else {
                                ico(tool_icon(&step.name), 13.)
                                    .text_color(p.muted)
                                    .into_any_element()
                            })
                            .when(!is_last, |b| {
                                b.child(div().w(px(1.)).flex_1().mt(px(4.)).bg(p.line))
                            });
                        let row_btn = button(c, "", C::AIToggleStep(turn_idx, item_idx))
                            .id(SharedString::from(format!("ai-step-{turn_idx}-{item_idx}")))
                            .h(px(24.))
                            .w_full()
                            .justify_start()
                            .px(px(6.))
                            .gap(px(5.))
                            .rounded(px(6.))
                            .text_size(px(12.5))
                            .text_color(if step.ok { p.muted } else { p.warn })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(step.summary.clone()),
                            )
                            .when(has_detail, |b| {
                                b.child(
                                    ico(
                                        if expanded {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        10.,
                                    )
                                    .text_color(p.hint),
                                )
                            });
                        let content = col()
                            .flex_1()
                            .min_w_0()
                            .pb(px(if is_last { 2. } else { 4. }))
                            .child(row_btn)
                            .when(expanded && has_detail, |b| {
                                b.child(
                                    div()
                                        .mt(px(3.))
                                        .px(px(9.))
                                        .py(px(6.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(p.line)
                                        .bg(p.card)
                                        .text_size(px(11.5))
                                        .line_height(px(16.))
                                        .font_family(self.cfg.code_font.clone())
                                        .text_color(p.muted)
                                        .whitespace_normal()
                                        .child(excerpt(&step.detail, 1024)),
                                )
                            });
                        rail = rail.child(
                            div()
                                .flex()
                                .items_stretch()
                                .gap(px(8.))
                                .min_w_0()
                                .child(gutter)
                                .child(content),
                        );
                    }
                }
            }
        }

        col()
            .id(SharedString::from(format!("ai-think-{turn_idx}")))
            .flex_shrink_0()
            .min_w_0()
            .child(row().min_w_0().child(header))
            .when(open, |b| b.child(rail))
    }

    fn change_card_view(&self, c: &Cx, card: &ChangeCard) -> Stateful<Div> {
        let p = colors(c);
        let (title, accent_color) = match card.state {
            ChangeState::Pending => ("待审阅修改", p.accent),
            ChangeState::Applied { .. } => ("已应用修改", p.accent),
            ChangeState::Reverted => ("已撤销修改", p.muted),
            ChangeState::Dismissed => ("已放弃修改", p.muted),
            ChangeState::Stale => ("原文已变更", p.warn),
        };
        let status_icon = match card.state {
            ChangeState::Applied { .. } => "circle-check",
            ChangeState::Stale => "circle-alert",
            ChangeState::Pending => "file-pen",
            ChangeState::Reverted | ChangeState::Dismissed => "circle-dashed",
        };
        let can_undo = matches!(card.state, ChangeState::Applied { revision } if self.tab().revision == revision)
            && card.applied.is_some();
        let can_apply = matches!(card.state, ChangeState::Pending | ChangeState::Reverted);
        let partial_mode = can_apply && card.changeset.supports_partial_apply();
        let (accepted_hunks, total_hunks, disp_added, disp_removed) = if partial_mode {
            card.changeset.selected_counts()
        } else {
            (
                card.changeset.hunks.len(),
                card.changeset.hunks.len(),
                card.changeset.added_lines,
                card.changeset.removed_lines,
            )
        };
        let code_font = self.cfg.code_font.clone();
        let mut diff_lines_view = col().w_full().py(px(6.)).gap(px(2.));
        if card.expanded {
            if partial_mode {
                let mut rendered = 0usize;
                for (hi, hunk) in card.changeset.hunks.iter().enumerate() {
                    if rendered >= MAX_DIFF_PREVIEW_LINES + 20 {
                        diff_lines_view =
                            diff_lines_view.child(div().px(px(10.)).pt(px(4.)).child(caption(
                                c,
                                format!("… 还有 {} 处修改块", total_hunks - hi),
                            )));
                        break;
                    }
                    let mut hunk_box = col().w_full().when(!hunk.accepted, |b| b.opacity(0.45));
                    hunk_box =
                        hunk_box.child(
                            button(c, "", C::AIToggleHunk(hi))
                                .id(SharedString::from(format!("ai-hunk-{hi}")))
                                .h(px(24.))
                                .w_full()
                                .justify_start()
                                .px(px(8.))
                                .gap(px(6.))
                                .bg(p.wash.opacity(0.45))
                                .text_size(px(11.5))
                                .text_color(if hunk.accepted { p.ink } else { p.muted })
                                .child(
                                    ico(
                                        if hunk.accepted {
                                            "square-check"
                                        } else {
                                            "square"
                                        },
                                        12.,
                                    )
                                    .text_color(if hunk.accepted { p.accent } else { p.muted }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(code_font.clone())
                                        .child(hunk.header.clone()),
                                )
                                .child(caption(c, format!("+{} / -{}", hunk.added, hunk.removed))),
                        );
                    for line in &hunk.preview_lines {
                        if rendered >= MAX_DIFF_PREVIEW_LINES + 20 {
                            break;
                        }
                        rendered += 1;
                        let (fg, bg) = if line.starts_with('+') {
                            (p.accent, p.wash.opacity(0.65))
                        } else if line.starts_with('-') {
                            (p.warn, p.warn.opacity(0.08))
                        } else {
                            (p.ink.opacity(0.88), transparent_black())
                        };
                        hunk_box = hunk_box.child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .bg(bg)
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .font_family(code_font.clone())
                                .text_color(fg)
                                .whitespace_normal()
                                .child(line.clone()),
                        );
                    }
                    diff_lines_view = diff_lines_view.child(hunk_box);
                }
            } else {
                let mut count = 0usize;
                let total = card.changeset.diff.lines().count();
                for line in card.changeset.diff.lines().take(MAX_DIFF_PREVIEW_LINES) {
                    count += 1;
                    let (fg, bg) = if line.starts_with('+') && !line.starts_with("+++") {
                        (p.accent, p.wash.opacity(0.65))
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        (p.warn, p.warn.opacity(0.08))
                    } else if line.starts_with("@@") {
                        (p.muted, p.wash.opacity(0.35))
                    } else {
                        (p.ink.opacity(0.88), transparent_black())
                    };
                    diff_lines_view = diff_lines_view.child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .bg(bg)
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .font_family(code_font.clone())
                            .text_color(fg)
                            .whitespace_normal()
                            .child(line.to_owned()),
                    );
                }
                if total > count {
                    diff_lines_view = diff_lines_view.child(
                        div()
                            .px(px(10.))
                            .pt(px(4.))
                            .child(caption(c, format!("… 还有 {} 行差异", total - count))),
                    );
                }
            }
        }

        col()
            .id("ai-change-card")
            .debug_selector(|| "ai-change-card".into())
            .flex_shrink_0()
            .rounded(px(10.))
            .border_1()
            .border_color(if matches!(card.state, ChangeState::Pending) {
                p.accent.opacity(0.6)
            } else {
                p.line
            })
            .bg(p.card)
            .overflow_hidden()
            .child(
                row()
                    .px(px(11.))
                    .gap(px(7.))
                    .h(px(40.))
                    .border_b_1()
                    .border_color(p.line)
                    .child(ico(status_icon, 15.).text_color(accent_color))
                    .child(label(c, title).font_weight(FontWeight::MEDIUM))
                    .child(caption(c, format!("+{disp_added} / -{disp_removed}")))
                    .child(gap())
                    .child(
                        button(
                            c,
                            if card.expanded {
                                "收起差异"
                            } else {
                                "展开差异"
                            },
                            C::AIToggleDiff,
                        )
                        .h(px(26.))
                        .px(px(7.))
                        .text_size(px(12.))
                        .text_color(p.muted),
                    ),
            )
            .when(card.expanded, |b| {
                b.child(
                    div()
                        .border_b_1()
                        .border_color(p.line)
                        .bg(p.surface)
                        .child(diff_lines_view),
                )
            })
            .child(
                row()
                    .px(px(10.))
                    .py(px(7.))
                    .gap(px(6.))
                    .flex_wrap()
                    .when(can_apply, |b| {
                        let apply_label = if partial_mode && accepted_hunks < total_hunks {
                            format!("{} ({}/{})", tr("应用已选"), accepted_hunks, total_hunks)
                        } else if card.state == ChangeState::Reverted {
                            tr("重新应用")
                        } else {
                            tr("应用修改")
                        };
                        b.child(
                            solid(c, apply_label, C::AIApplyChange)
                                .debug_selector(|| "ai-apply-change".into())
                                .h(px(28.))
                                .rounded(px(7.))
                                .text_size(px(12.5)),
                        )
                        .when(card.state == ChangeState::Pending, |b| {
                            b.child(
                                button(c, "放弃", C::AIDiscardChange)
                                    .h(px(28.))
                                    .px(px(9.))
                                    .rounded(px(7.))
                                    .text_size(px(12.5))
                                    .text_color(p.muted),
                            )
                        })
                    })
                    .when(can_undo, |b| {
                        b.child(
                            secondary(c, "撤销修改", C::AIUndo)
                                .h(px(28.))
                                .rounded(px(7.))
                                .text_size(px(12.5))
                                .text_color(p.accent),
                        )
                    })
                    .child(
                        button(c, "存为新笔记", C::AISaveChangeAsNote)
                            .h(px(28.))
                            .px(px(9.))
                            .rounded(px(7.))
                            .text_size(px(12.5))
                            .text_color(p.muted),
                    ),
            )
    }

    fn note_and_highlight_cards(&self, c: &Cx) -> Vec<Stateful<Div>> {
        let p = colors(c);
        let mut cards = Vec::new();
        for (i, card) in self.assistant.pending_notes.iter().enumerate() {
            cards.push(
                row()
                    .id(SharedString::from(format!("ai-note-card-{i}")))
                    .flex_shrink_0()
                    .px(px(11.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.card)
                    .child(ico("file-plus", 15.).text_color(p.accent))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!("{}.{}", card.note.title, card.note.ext)),
                            )
                            .child(caption(
                                c,
                                excerpt(&card.note.content.replace('\n', " "), 64),
                            )),
                    )
                    .child(if card.created {
                        caption(c, "已打开").into_any_element()
                    } else {
                        button(c, "在新标签打开", C::AICreateNote(i))
                            .h(px(26.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .bg(p.wash)
                            .text_size(px(12.))
                            .text_color(p.accent)
                            .into_any_element()
                    }),
            );
        }
        if let Some(hl) = &self.assistant.active_highlight {
            cards.push(
                row()
                    .id("ai-highlight-card")
                    .flex_shrink_0()
                    .px(px(11.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(p.line)
                    .bg(p.card)
                    .child(ico("search", 15.).text_color(p.accent))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!(
                                        "{} · {} {}",
                                        tr("匹配高亮"),
                                        hl.matches,
                                        tr("处")
                                    )),
                            )
                            .child(caption(c, excerpt(&hl.pattern, 80))),
                    )
                    .child(
                        button(c, "在查找中高亮", C::AIApplyHighlight)
                            .h(px(26.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .bg(p.wash)
                            .text_size(px(12.))
                            .text_color(p.accent),
                    ),
            );
        }
        cards
    }

    pub(super) fn quick_progress(&self, c: &Cx, job: &crate::services::QuickEdit) -> Stateful<Div> {
        let p = colors(c);
        let title = QUICK_ACTIONS
            .iter()
            .find(|i| i.2 == job.prompt)
            .map(|i| tr(i.1))
            .or_else(|| {
                TRANSLATIONS
                    .iter()
                    .find(|i| i.1 == job.prompt)
                    .map(|i| format!("{} {}", tr("翻译为"), tr(i.0)))
            })
            .unwrap_or_else(|| tr("处理选区"));
        row()
            .id("ai-running")
            .debug_selector(|| "ai-running".into())
            .role(Role::Status)
            .absolute()
            .occlude()
            .gap(px(10.))
            .h(px(46.))
            .pl(px(14.))
            .pr(px(6.))
            .bg(p.main)
            .border_1()
            .border_color(p.control_edge())
            .rounded(px(12.))
            .shadow_md()
            .child(Spinner::new().color(p.accent))
            .child(label(c, format!("{}…", title)).font_weight(FontWeight::MEDIUM))
            .child(action(c, "x", "取消 · Esc", C::StopQuick))
    }

    pub(super) fn thinking_choice(&self, c: &Cx, id: &'static str) -> Stateful<Div> {
        use Thinking::*;
        let levels = [
            (Auto, "自动"),
            (Off, "关闭"),
            (On, "开启"),
            (High, "高"),
            (Max, "最高"),
        ];
        let selected = levels
            .iter()
            .position(|(t, _)| *t == self.cfg.thinking)
            .unwrap_or(0);
        let caption = if id == "chat-thinking" {
            let text = if self.cfg.thinking == Auto {
                format!("{} · {}", tr("思考"), tr(levels[selected].1))
            } else if self.cfg.thinking == Off {
                format!("{} · {}", tr("思考"), tr("关闭"))
            } else {
                format!("{} · {}", tr("深度思考"), tr(levels[selected].1))
            };
            Some(text.into())
        } else {
            None
        };
        self.combo_button(
            c,
            id,
            Some(selected),
            caption,
            levels
                .into_iter()
                .map(|(mode, name)| (tr(name).into(), C::Think(mode)))
                .collect(),
        )
        .aria_description(tr("思考模式"))
    }

    fn welcome(&self, c: &Cx) -> Div {
        let p = colors(c);
        let scope = self.assistant.scope;
        let is_big = self.tab().big.is_some();
        let writable = self.cfg.ai_agent && self.tab().writable() && !self.tab().external_change;
        let examples = if is_big {
            [
                (
                    "search",
                    "排查异常与错误",
                    "检索当前页面中的错误、警告或异常信息，总结原因和核查建议",
                ),
                (
                    "list-checks",
                    "提取关键事件时间线",
                    "按时间顺序整理当前页面的关键事件和状态变化",
                ),
                (
                    "regex",
                    "生成匹配正则",
                    "根据当前内容生成一个高亮错误行的正则表达式",
                ),
            ]
        } else if scope == ContextScope::Selection && writable {
            [
                (
                    "languages",
                    "在下方追加英文翻译",
                    "在选区下方另起一行追加英文翻译，保留原文",
                ),
                (
                    "pencil-line",
                    "润色选中文字",
                    "帮我润色这段文字，保留原意和格式，去掉啰嗦表达",
                ),
                (
                    "list-checks",
                    "提取待办清单",
                    "提取其中的待办事项为 Markdown 清单，未给出的日期与负责人不要猜测",
                ),
            ]
        } else if scope == ContextScope::Document && writable {
            [
                (
                    "list-checks",
                    "检查并整理文档结构",
                    "通读当前文档，整理结构与标题层级，修正明显错别字",
                ),
                (
                    "list",
                    "生成摘要新笔记",
                    "总结这篇文档的核心要点，并生成一个独立的摘要笔记卡片",
                ),
                (
                    "search",
                    "查找重复或待办项",
                    "搜索文档中的 TODO、重复内容或需要确认的事项并列出位置",
                ),
            ]
        } else {
            [
                ("pencil-line", "起草一封邮件", "帮我起草一封邮件，主题是"),
                (
                    "list-checks",
                    "制定行动计划",
                    "请列出实现以下目标的具体步骤和注意事项",
                ),
                (
                    "file-code",
                    "生成正则表达式",
                    "根据描述生成 Rust regex 兼容的表达式，只输出正则",
                ),
            ]
        };
        let subtitle = if is_big {
            "大文件只读模式：可检索当前页内容并生成排查建议。"
        } else if writable {
            if self.cfg.ai_auto_apply {
                "Agent 可直接读取并修改文档，每次修改支持一步撤销。"
            } else {
                "Agent 可多步分析并生成差异卡片，确认后才写入文档。"
            }
        } else {
            "直接提问，或选择一条指令。"
        };
        col()
            .justify_center()
            .flex_1()
            .min_h(px(249.))
            .px(px(12.))
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr(match scope {
                        ContextScope::Selection => "从选区开始",
                        ContextScope::Document => "协作编辑当前文档",
                        ContextScope::None => "今天想写点什么？",
                    })),
            )
            .child(label(c, subtitle).text_color(p.muted).mb(px(10.)))
            .children(examples.map(|(icon, title, prompt)| {
                button(c, "", C::PromptAI(tr(prompt)))
                    .px(px(13.))
                    .gap(px(11.))
                    .h(px(44.))
                    .justify_start()
                    .border_1()
                    .border_color(p.line)
                    .bg(p.card)
                    .rounded(px(10.))
                    .child(ico(icon, 16.).text_color(p.accent))
                    .child(div().min_w_0().flex_1().truncate().child(tr(title)))
                    .aria_label(tr(title))
                    .child(ico("arrow-up-right", 13.).text_color(p.hint))
            }))
            .when(
                self.piccc_available() && !self.using_piccc() && !self.cfg.dismissed_piccc_promo,
                |b| {
                    b.child(
                        row()
                            .debug_selector(|| "piccc-welcome-promo".into())
                            .mt(px(8.))
                            .px(px(10.))
                            .py(px(7.))
                            .gap(px(6.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(p.accent.opacity(0.28))
                            .bg(p.wash.opacity(0.55))
                            .child(ico("sparkles", 13.).text_color(p.accent))
                            .child(
                                caption(c, "接入皮可 AI，即享 DeepSeek 8 折优惠")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(p.ink.opacity(0.88)),
                            )
                            .child(
                                button(c, "去接入", C::PicccOpenSetup)
                                    .h(px(22.))
                                    .px(px(6.))
                                    .text_size(px(11.5))
                                    .text_color(p.accent),
                            )
                            .child(
                                action(c, "x", "不再提示", C::DismissPicccPromo)
                                    .size(px(22.))
                                    .text_color(p.hint),
                            ),
                    )
                },
            )
    }

    fn piccc_onboarding(&self, c: &Cx) -> Div {
        use crate::remote::piccc;
        let p = colors(c);
        let mut card = col()
            .debug_selector(|| "piccc-onboarding-card".into())
            .gap(px(12.))
            .p(px(16.))
            .rounded(px(12.))
            .border_1()
            .border_color(p.accent.opacity(0.35))
            .bg(p.wash.opacity(0.6))
            .child(
                row()
                    .gap(px(8.))
                    .items_center()
                    .child(ico("sparkles", 18.).text_color(p.accent))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.ink)
                            .child("皮可 AI"),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(p.accent.opacity(0.14))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.accent)
                            .child("DeepSeek 8 折"),
                    ),
            )
            .child(
                label(
                    c,
                    "接入皮可 AI，即享 DeepSeek 8 折优惠。浏览器一键授权即可启用，无需手动复制服务地址或密钥，按量计费即开即用。",
                )
                .line_height(px(21.))
                .text_color(p.ink.opacity(0.9)),
            );
        if self.piccc.signing_in {
            card = card
                .child(
                    row()
                        .gap(px(8.))
                        .items_center()
                        .child(Spinner::new().color(p.accent))
                        .child(label(c, "正在浏览器中完成授权…")),
                )
                .when(!self.piccc.user_code.is_empty(), |b| {
                    b.child(caption(c, format!("授权码：{}", self.piccc.user_code)))
                })
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(!self.piccc.verification_uri.is_empty(), |b| {
                            b.child(secondary(c, "重新打开授权页", C::PicccReopenBrowser))
                        })
                        .child(button(c, "取消", C::PicccCancelLogin)),
                );
        } else {
            card = card.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        solid(c, "一键登录皮可 AI", C::PicccLogin)
                            .flex_1()
                            .debug_selector(|| "piccc-onboarding-login".into()),
                    )
                    .child(secondary(
                        c,
                        "查看定价",
                        C::OpenPicccUrl(piccc::PRICING_URL),
                    )),
            );
        }
        if !self.piccc.auth_error.is_empty() {
            card = card.child(caption(c, self.piccc.auth_error.clone()).text_color(p.warn));
        }
        col()
            .flex_1()
            .justify_center()
            .px(px(18.))
            .py(px(16.))
            .gap(px(14.))
            .child(
                col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.ink)
                            .child("启用 AI 助手"),
                    )
                    .child(
                        caption(
                            c,
                            "润色改写、12 语种翻译、Agent 阅读检索与差异审阅编辑，对话按文档加密保存在本机。",
                        )
                        .line_height(px(19.)),
                    ),
            )
            .child(card)
            .child(
                row().justify_center().child(
                    button(c, "手动配置 OpenAI 兼容服务 / 本机 Ollama →", C::Settings(2))
                        .debug_selector(|| "piccc-onboarding-manual".into())
                        .text_color(p.muted),
                ),
            )
    }

    fn chat_history(&self, c: &Cx) -> Div {
        let p = colors(c);
        let a = &self.assistant;
        let sessions = a.session_titles();
        let empty = a.session_titles().next().is_none();
        col().flex_1().child(
            scroll("ai-history")
                .px(px(14.))
                .gap(px(6.))
                .child(caption(c, "仅保存在本机 · 当前文档最近 6 个对话").mb(px(6.)))
                .when(empty, |b| {
                    b.child(
                        col()
                            .flex_1()
                            .justify_center()
                            .items_center()
                            .gap(px(12.))
                            .child(ico("rotate-ccw-clock", 26.).text_color(p.muted))
                            .child(label(c, "还没有对话记录").text_color(p.muted)),
                    )
                })
                .children(sessions.enumerate().map(|(i, (title, count, active))| {
                    let title = excerpt(title, 192).replace(['\r', '\n'], " ");
                    row()
                        .flex_shrink_0()
                        .p(px(3.))
                        .rounded(px(9.))
                        .bg(if active { p.wash } else { p.card })
                        .border_1()
                        .border_color(p.line)
                        .child(
                            button(c, "", C::AIResume(i))
                                .justify_start()
                                .rounded(px(7.))
                                .gap(px(10.))
                                .h(px(54.))
                                .min_w_0()
                                .flex_1()
                                .flex_shrink(1.)
                                .aria_label(title.clone())
                                .child(ico("message-circle", 16.).text_color(if active {
                                    p.accent
                                } else {
                                    p.muted
                                }))
                                .child(
                                    col()
                                        .flex_1()
                                        .gap(px(3.))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(title),
                                        )
                                        .child(caption(
                                            c,
                                            format!(
                                                "{} {}{}",
                                                count,
                                                tr("轮对话"),
                                                if active {
                                                    format!("  ·  {}", tr("当前对话"))
                                                } else {
                                                    String::new()
                                                }
                                            ),
                                        )),
                                ),
                        )
                        .when(!a.busy, |b| {
                            if a.deleting == Some(i) {
                                b.child(button(c, "取消", C::AICheckDelete(None)))
                                    .child(button(c, "删除", C::AIDelete(i)).text_color(p.warn))
                            } else {
                                b.child(
                                    action(c, "trash", "删除对话", C::AICheckDelete(Some(i)))
                                        .rounded(px(7.))
                                        .text_color(p.muted),
                                )
                            }
                        })
                }))
                .overflow_y_scrollbar()
                .id("ai-history-scroll"),
        )
    }

    fn answer_controls(&self, c: &Cx) -> Div {
        let a = &self.assistant;
        let p = colors(c);
        let has_change = a.active_change.is_some();
        let writable = !has_change
            && !a.detached
            && a.error.is_empty()
            && !a.stopped
            && a.scope != ContextScope::None
            && self.tab().writable()
            && !self.tab().light(c)
            && self.tab().revision == a.rev
            && self.tab().s.key == a.key;
        col()
            .gap(px(6.))
            .flex_shrink_0()
            .child(
                row()
                    .flex_wrap()
                    .gap(px(3.))
                    .when(writable, |b| {
                        b.child(
                            button(
                                c,
                                if a.entire {
                                    "替换全文"
                                } else if a.selection.is_empty() {
                                    "插入光标处"
                                } else {
                                    "替换选区"
                                },
                                C::ApplyAI(false),
                            )
                            .text_color(p.accent)
                            .bg(p.wash)
                            .rounded(px(8.)),
                        )
                        .when(!a.selection.is_empty(), |b| {
                            b.child(button(c, "插入下方", C::ApplyAI(true)))
                        })
                    })
                    .child(action(c, "copy", "复制", C::CopyAI))
                    .child(action(c, "file-plus", "存为笔记", C::CopyNew))
                    .when(
                        !has_change
                            && !a.detached
                            && !a.original.is_empty()
                            && a.result.len() + a.original.len() <= 32768,
                        |b| {
                            b.child(
                                action(c, "columns-2", "比较差异", C::Toggle("diff"))
                                    .when(a.diff.is_some(), |b| b.bg(p.wash).text_color(p.accent)),
                            )
                        },
                    )
                    .when(a.active_highlight.is_none(), |b| {
                        b.child(action(c, "regex", "预览正则匹配", C::AiRegex))
                    }),
            )
            .when(!a.usage.is_empty(), |b| {
                b.child(caption(c, a.usage.clone()))
            })
            .when(a.tools_fallback, |b| {
                b.child(caption(c, tr("当前模型不支持工具调用，已切换为普通对话")))
            })
            .when(a.stopped, |b| {
                b.child(caption(c, tr("已手动停止，保留已完成内容")))
            })
            .when(a.hit_step_limit, |b| {
                b.child(
                    row()
                        .gap(px(8.))
                        .child(caption(c, tr("已达单轮步数上限")))
                        .child(
                            button(c, "继续执行", C::AIContinue)
                                .h(px(26.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .bg(p.wash)
                                .text_size(px(12.))
                                .text_color(p.accent),
                        ),
                )
            })
    }

    fn scope_bar(&self, c: &Cx) -> Stateful<Div> {
        let a = &self.assistant;
        let p = colors(c);
        let t = self.tab();
        let has_sel = {
            let ed = t.editor.read(c);
            ed.selections().len() == 1 && !ed.selected_range().is_empty()
        };
        let chip = |scope: ContextScope, text: String, icon: &'static str| {
            let active = a.scope == scope;
            button(c, "", C::AIScope(scope))
                .id(SharedString::from(format!("scope-chip-{}", scope.as_str())))
                .h(px(24.))
                .px(px(8.))
                .gap(px(4.))
                .rounded(px(6.))
                .text_size(px(11.5))
                .when(active, |b| b.bg(p.wash).text_color(p.accent))
                .when(!active, |b| b.text_color(p.muted))
                .child(ico(icon, 12.))
                .child(text)
        };
        let doc_label = if t.big.is_some() {
            tr("当前页 · 只读")
        } else if a.scope == ContextScope::Document && a.doc_lines > 0 {
            format!("{} · {} {}", tr("当前文档"), a.doc_lines, tr("行"))
        } else {
            tr("当前文档")
        };
        let sel_label = if a.scope == ContextScope::Selection && a.source_chars > 0 {
            format!("{} · {} {}", tr("选区"), a.source_chars, tr("字"))
        } else {
            tr("选区")
        };
        let mut ref_items: Vec<(SharedString, C)> = Vec::new();
        for tab in &self.tabs {
            if tab.s.key == a.key || tab.hex() || tab.viewing() || tab.csv.active() || tab.asleep {
                continue;
            }
            let id = format!("tab:{}", tab.s.key);
            if a.refs.iter().any(|r| r.id == id) {
                continue;
            }
            let name = if let Some(n) = tab.path().and_then(|p| p.file_name()) {
                n.to_string_lossy().into_owned()
            } else if !tab.title.is_empty() {
                tab.title.clone()
            } else {
                tr("未命名")
            };
            ref_items.push((
                format!("[{}] {}", tr("标签"), excerpt(&name, 32)).into(),
                C::AIRefTab(tab.s.key.clone()),
            ));
        }
        for note in self.library.iter().take(12) {
            let id = format!("note:{}", note.id);
            if a.refs.iter().any(|r| r.id == id) {
                continue;
            }
            ref_items.push((
                format!("[{}] {}", tr("笔记"), excerpt(&note.title, 32)).into(),
                C::AIRefNote(note.id.clone()),
            ));
        }
        row()
            .id("chat-scope")
            .debug_selector(|| "chat-scope".into())
            .w_full()
            .items_center()
            .gap(px(4.))
            .flex_shrink_0()
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(3.))
                    .when(has_sel || a.scope == ContextScope::Selection, |b| {
                        b.child(chip(ContextScope::Selection, sel_label, "file-text"))
                    })
                    .child(chip(ContextScope::Document, doc_label, "file-code"))
                    .child(chip(ContextScope::None, tr("自由对话"), "message-circle")),
            )
            .when(
                !ref_items.is_empty() && a.refs.len() < crate::remote::agent::MAX_REFERENCES,
                |b| {
                    b.child(
                        self.combo_button(
                            c,
                            "chat-refs",
                            None,
                            Some(tr("@ 引用").into()),
                            ref_items,
                        )
                        .flex_shrink_0()
                        .h(px(24.))
                        .w(px(68.))
                        .px(px(6.))
                        .gap(px(3.))
                        .text_size(px(11.5))
                        .text_color(p.muted)
                        .rounded(px(6.))
                        .bg(transparent_black())
                        .border_0(),
                    )
                },
            )
    }

    fn refs_row(&self, c: &Cx) -> Div {
        let p = colors(c);
        row().gap(px(4.)).flex_shrink_0().flex_wrap().children(
            self.assistant.refs.iter().enumerate().map(|(i, r)| {
                let id = SharedString::from(format!("chat-ref-chip-{i}"));
                button(c, "", C::AIRemoveRef(r.id.clone()))
                    .id(id)
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .rounded(px(5.))
                    .bg(p.wash.opacity(0.75))
                    .text_size(px(11.))
                    .text_color(p.accent)
                    .child(format!("@ {}", excerpt(&r.title, 20)))
                    .child(ico("x", 10.).text_color(p.muted))
                    .tooltip(|w, c| Tooltip::new(tr("点击移除引用")).build(w, c))
            }),
        )
    }

    fn composer(&self, c: &Cx) -> Div {
        let a = &self.assistant;
        let p = colors(c);
        let tasks = QUICK_ACTIONS
            .iter()
            .map(|&(_, name, prompt)| (tr(name).into(), C::PromptAI(tr(prompt))))
            .chain(TRANSLATIONS.iter().map(|&(name, prompt)| {
                (
                    format!("{} · {}", tr("翻译为"), tr(name)).into(),
                    C::PromptAI(tr(prompt)),
                )
            }))
            .collect();
        let has_prompt = !self.field("instruction", c).trim().is_empty();
        let send = if a.busy {
            solid(c, "", C::StopAI)
                .aria_label(tr("停止生成"))
                .child(ico("square", 12.))
                .tooltip(|w, c| Tooltip::new(tr("停止生成")).build(w, c))
        } else {
            solid(c, "", C::SendAI)
                .when(!has_prompt, |b| b.opacity(0.45))
                .aria_label(tr("发送"))
                .child(ico("arrow-up", 15.))
                .tooltip(|w, c| Tooltip::new(tr("发送")).build(w, c))
        };
        let input = a.input.as_ref().map(|input| {
            gpui_kit::component::input::Textarea::new(input)
                .appearance(false)
                .bordered(false)
                .text_size(px(14.))
                .px(px(4.))
                .py(px(3.))
        });
        let pill_toggle = |active: bool, b: Stateful<Div>| {
            b.h(px(28.))
                .rounded_full()
                .px(px(9.))
                .gap(px(4.))
                .border_1()
                .text_size(px(12.))
                .when(active, |b| {
                    b.bg(p.wash)
                        .border_color(p.accent.opacity(0.35))
                        .text_color(p.accent)
                })
                .when(!active, |b| b.border_color(p.line).text_color(p.muted))
        };
        let thinking_active = matches!(
            self.cfg.thinking,
            Thinking::On | Thinking::High | Thinking::Max
        );
        col()
            .flex_shrink_0()
            .px(px(12.))
            .pb(px(12.))
            .pt(px(6.))
            .child(
                col()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(16.))
                    .border_1()
                    .border_color(if a.busy { p.line } else { p.control_edge() })
                    .bg(p.main)
                    .shadow_sm()
                    .child(self.scope_bar(c))
                    .when(!a.refs.is_empty(), |b| b.child(self.refs_row(c)))
                    .child(div().h(px(1.)).w_full().bg(p.line.opacity(0.65)))
                    .children(input)
                    .child(
                        row()
                            .w_full()
                            .items_end()
                            .gap(px(6.))
                            .pt(px(2.))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_wrap()
                                    .gap(px(4.))
                                    .child(pill_toggle(
                                        self.cfg.ai_agent,
                                        button(c, "", C::Toggle("agent"))
                                            .aria_label(tr("切换 Agent 模式"))
                                            .child(ico(
                                                if self.cfg.ai_agent {
                                                    "zap"
                                                } else {
                                                    "message-circle"
                                                },
                                                12.,
                                            ))
                                            .child(tr(if self.cfg.ai_agent {
                                                "Agent"
                                            } else {
                                                "对话"
                                            }))
                                            .tooltip(|w, c| {
                                                Tooltip::new(tr("切换 Agent 模式")).build(w, c)
                                            }),
                                    ))
                                    .when(self.cfg.ai_agent, |b| {
                                        b.child(
                                            pill_toggle(
                                                self.cfg.ai_auto_apply,
                                                button(c, "", C::Toggle("ai_auto_apply"))
                                                    .child(tr(if self.cfg.ai_auto_apply {
                                                        "自动"
                                                    } else {
                                                        "审阅"
                                                    }))
                                                    .tooltip(|w, c| {
                                                        Tooltip::new(tr(
                                                            "切换审阅后应用 / 自动应用修改",
                                                        ))
                                                        .build(w, c)
                                                    }),
                                            )
                                            .id("toggle-auto-apply"),
                                        )
                                        .child(
                                            pill_toggle(
                                                self.cfg.ai_library_search,
                                                button(c, "", C::Toggle("ai_library_search"))
                                                    .child(tr("笔记库"))
                                                    .tooltip(|w, c| {
                                                        Tooltip::new(tr(
                                                            "允许/禁止 Agent 检索整个笔记库",
                                                        ))
                                                        .build(w, c)
                                                    }),
                                            )
                                            .id("toggle-library-search"),
                                        )
                                    })
                                    .child(
                                        self.thinking_choice(c, "chat-thinking")
                                            .h(px(28.))
                                            .w(px(86.))
                                            .px(px(8.))
                                            .gap(px(3.))
                                            .rounded_full()
                                            .text_size(px(12.))
                                            .border_1()
                                            .when(thinking_active, |b| {
                                                b.bg(p.wash)
                                                    .border_color(p.accent.opacity(0.35))
                                                    .text_color(p.accent)
                                            })
                                            .when(!thinking_active, |b| {
                                                b.bg(transparent_black())
                                                    .border_color(p.line)
                                                    .text_color(p.muted)
                                            }),
                                    ),
                            )
                            .child(
                                row()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(self.combo_icon_button(
                                        c,
                                        "chat-quick",
                                        "list-checks",
                                        tr("快捷指令"),
                                        tasks,
                                    ))
                                    .child(
                                        send.px_0()
                                            .debug_selector(|| "chat-send".into())
                                            .size(px(30.))
                                            .rounded_full(),
                                    ),
                            ),
                    ),
            )
    }

    pub(super) fn chat_pane(&self, c: &Cx) -> Div {
        let a = &self.assistant;
        let p = colors(c);
        let onboarding = !self.cfg.ai && self.piccc_available();
        let header = row()
            .flex_shrink_0()
            .h(px(53.))
            .pl(px(16.))
            .pr(px(9.))
            .gap(px(3.))
            .border_b_1()
            .border_color(p.line)
            .when(a.browsing, |b| {
                b.child(action(c, "chevron-left", "返回对话", C::AIHistory))
                    .child(
                        label(c, "对话记录")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.)),
                    )
            })
            .when(!a.browsing, |b| {
                b.child(ico("sparkles", 17.).text_color(p.accent))
                    .child(
                        div()
                            .ml(px(6.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_nowrap()
                            .flex_shrink_0()
                            .child(tr("AI 助手")),
                    )
                    .when(!onboarding, |b| {
                        let model_label = self.active_ai_display_model();
                        if self.using_piccc() {
                            let active_id = self.active_ai_target().1;
                            let mut items: Vec<(SharedString, C)> = if self.piccc.models.is_empty() {
                                vec![(
                                    crate::remote::piccc::PicccModel::fallback_default()
                                        .label()
                                        .into(),
                                    C::PicccSelectModel(
                                        crate::remote::piccc::DEFAULT_MODEL.to_owned(),
                                    ),
                                )]
                            } else {
                                self.piccc
                                    .models
                                    .iter()
                                    .map(|m| (m.label().into(), C::PicccSelectModel(m.id.clone())))
                                    .collect()
                            };
                            let selected = self
                                .piccc
                                .models
                                .iter()
                                .position(|m| m.id == active_id);
                            if self.piccc_available() {
                                let recharge = if let Some(acc) = &self.piccc.account {
                                    format!("前往充值（余额 {:.2}）", acc.available_credits)
                                } else {
                                    "前往充值".to_owned()
                                };
                                items.push((
                                    recharge.into(),
                                    C::OpenPicccUrl(crate::remote::piccc::BILLING_URL),
                                ));
                            }
                            items.push((tr("AI 模型设置…").into(), C::Settings(2)));
                            b.child(rule(c)).child(
                                self.combo_button(
                                    c,
                                    "chat-piccc-model",
                                    selected,
                                    Some(model_label.into()),
                                    items,
                                )
                                .aria_description(tr("AI 模型设置"))
                                .min_w_0()
                                .flex_shrink(1.)
                                .px(px(6.))
                                .h(px(26.))
                                .rounded(px(7.))
                                .text_size(px(12.))
                                .text_color(p.muted)
                                .bg(transparent_black())
                                .border_0(),
                            )
                        } else {
                            b.child(rule(c)).child(
                                button(c, "", C::Settings(2))
                                    .min_w_0()
                                    .flex_shrink(1.)
                                    .px(px(6.))
                                    .rounded(px(7.))
                                    .aria_label(tr("AI 模型设置"))
                                    .child(
                                        div()
                                            .truncate()
                                            .min_w_0()
                                            .text_size(px(12.))
                                            .text_color(p.muted)
                                            .child(model_label),
                                    )
                                    .child(ico("chevron-down", 10.).text_color(p.hint))
                                    .tooltip(|w, c| Tooltip::new(tr("AI 模型设置")).build(w, c)),
                            )
                        }
                    })
            })
            .child(gap())
            .when(!a.browsing && !onboarding, |b| {
                b.child(
                    action(c, "rotate-ccw-clock", "对话记录", C::AIHistory)
                        .debug_selector(|| "chat-history".into()),
                )
            })
            .when(!onboarding, |b| {
                b.child(action(c, "plus", "新对话", C::NewChat))
            })
            .child(action(c, "x", "关闭 · Esc", C::Dismiss));
        let pane = col().size_full().bg(p.surface).child(header);
        if onboarding {
            return pane.child(self.piccc_onboarding(c));
        }
        if a.browsing {
            return pane.child(self.chat_history(c));
        }
        let mut sheet = scroll("ai-sheet")
            .min_h_0()
            .gap(px(14.))
            .pt(px(17.))
            .px(px(18.));
        if let Some(handle) = &a.scroll {
            sheet = sheet.track_scroll(handle);
        }
        if a.loading {
            sheet = sheet.child(
                row()
                    .justify_center()
                    .flex_1()
                    .gap(px(10.))
                    .child(Spinner::new().color(p.accent))
                    .child(label(c, "正在读取对话记录…")),
            );
        } else if a.instruction.is_empty() {
            sheet = sheet.child(self.welcome(c));
        }
        if a.trimmed {
            sheet = sheet.child(caption(c, "较早的消息已移出上下文。"));
        }
        let active_turn_idx = a.active_turn_idx();
        for (i, turn) in a.history.iter().take(active_turn_idx).enumerate() {
            let items = timeline_from_turn(&turn.thinking, &turn.steps, &turn.timeline);
            sheet = sheet
                .child(user_bubble(c, ("ai-turn-user", i), turn.user.clone()))
                .child(
                    col()
                        .flex_shrink_0()
                        .w_full()
                        .min_w_0()
                        .gap(px(8.))
                        .when(!items.is_empty(), |b| {
                            b.child(self.process_timeline(
                                c,
                                i,
                                &items,
                                turn.thinking_ms,
                                false,
                                !turn.assistant.is_empty(),
                                false,
                            ))
                        })
                        .when_some(turn.changeset_summary.as_ref(), |b, sum| {
                            b.child(caption(c, format!("{} · {}", tr("文档修改"), sum)))
                        })
                        .child(self.rich_answer(c, ("ai-turn-answer", i), &turn.assistant, false))
                        .when(!turn.assistant.is_empty(), |b| {
                            b.child(row().flex_shrink_0().child(command(
                                c,
                                "copy",
                                "复制回答",
                                "复制回答",
                                C::CopyTurn(i),
                            )))
                        }),
                );
        }
        if !a.instruction.is_empty() {
            sheet = sheet.child(user_bubble(
                c,
                ("ai-active-user", active_turn_idx),
                a.instruction.clone(),
            ));
            let active_items =
                timeline_from_live(&a.live_thinking, &a.live_steps, &a.live_timeline);
            let mut body = col().flex_shrink_0().w_full().min_w_0().gap(px(8.));
            if !active_items.is_empty() {
                body = body.child(self.process_timeline(
                    c,
                    active_turn_idx,
                    &active_items,
                    a.live_thinking_ms,
                    a.busy,
                    !a.result.is_empty(),
                    a.stopped,
                ));
            }
            if !a.result.is_empty() {
                body = body.child(self.rich_answer(
                    c,
                    ("ai-active-answer", active_turn_idx),
                    a.visible_answer(),
                    a.diff.is_some(),
                ));
            }
            if a.busy && a.result.is_empty() && active_items.is_empty() {
                body = body.child(
                    row()
                        .gap(px(8.))
                        .flex_shrink_0()
                        .child(Spinner::new().color(p.accent))
                        .child(label(c, "正在思考…").text_color(p.muted)),
                );
            }
            if !a.error.is_empty() {
                body = body.child(
                    col()
                        .gap(px(7.))
                        .flex_shrink_0()
                        .p(px(12.))
                        .rounded(px(9.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.card)
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(p.warn)
                                .child(a.error.clone()),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(secondary(
                                    c,
                                    "重新填写",
                                    C::PromptAI(a.instruction.clone()),
                                ))
                                .when(
                                    self.using_piccc()
                                        && self.piccc_available()
                                        && a.error.contains("余额不足"),
                                    |b| {
                                        b.child(secondary(
                                            c,
                                            "前往充值",
                                            C::OpenPicccUrl(crate::remote::piccc::BILLING_URL),
                                        ))
                                    },
                                )
                                .when(
                                    self.using_piccc()
                                        && self.piccc_available()
                                        && (a.error.contains("身份验证")
                                            || a.error.contains("密钥")),
                                    |b| b.child(secondary(c, "重新一键登录", C::PicccLogin)),
                                )
                                .when(
                                    !self.using_piccc()
                                        && self.piccc_available()
                                        && !self.cfg.dismissed_piccc_promo
                                        && (a.error.contains("身份验证")
                                            || a.error.contains("限流")
                                            || a.error.contains("无法连接")
                                            || a.error.contains("超时")
                                            || a.error.contains("配额")),
                                    |b| {
                                        b.child(button(
                                            c,
                                            "试试皮可 AI（DeepSeek 8 折）",
                                            C::PicccOpenSetup,
                                        )
                                        .text_color(p.accent))
                                    },
                                ),
                        ),
                );
            }
            if let Some(card) = &a.active_change {
                body = body.child(self.change_card_view(c, card));
            }
            for card in self.note_and_highlight_cards(c) {
                body = body.child(card);
            }
            if !a.busy && (!a.result.is_empty() || a.active_change.is_some()) {
                body = body.child(self.answer_controls(c));
            }
            sheet = sheet.child(body);
        }
        pane.child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(sheet.overflow_y_scrollbar().id("ai-scroll"))
                .contain_text_selection("ai-chat-selection"),
        )
        .child(self.composer(c))
    }
}
