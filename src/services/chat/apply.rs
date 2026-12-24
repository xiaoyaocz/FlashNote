//! Changeset review, atomic single-undo editor application, rebase on concurrent
//! edits, and native FlashNote integrations (new note card / Find highlight).

use super::*;
use crate::app::Tab;
use agent::{Changeset, ContextScope, ProposedNote, minimal_patch, rebase_ops};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeState {
    Pending,
    Applied { revision: u64 },
    Reverted,
    Dismissed,
    Stale,
}

#[derive(Clone, Debug)]
pub struct Applied {
    start: usize,
    inserted: String,
    removed: String,
    old_selection: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct ChangeCard {
    pub changeset: Changeset,
    pub state: ChangeState,
    pub expanded: bool,
    pub applied: Option<Applied>,
}

#[derive(Clone, Debug)]
pub struct NoteCard {
    pub note: ProposedNote,
    pub created: bool,
}

pub(in crate::services) fn below(
    doc: &str,
    range: Range<usize>,
    text: &str,
) -> (Range<usize>, String) {
    let end = if range.end > range.start && doc[range.clone()].ends_with('\n') {
        range.end - 1
    } else {
        range.end + doc[range.end..].find('\n').unwrap_or(doc.len() - range.end)
    };
    (end..end, format!("\n{}", text.trim_matches('\n')))
}

fn above(doc: &str, range: Range<usize>, text: &str) -> (Range<usize>, String) {
    let start = doc[..range.start].rfind('\n').map_or(0, |i| i + 1);
    (start..start, format!("{}\n", text.trim_matches('\n')))
}

fn editable(t: &Tab, c: &App) -> bool {
    let ed = t.editor.read(c);
    t.writable()
        && !t.viewing()
        && !t.csv.active()
        && !t.light(c)
        && !t.external_change
        && t.quick_ai.is_none()
        && !ed.is_composing()
}

/// Compute the atomic `(replace_range, inserted_text, next_selection)` against
/// the current editor buffer, supporting clean rebase when the user edited the
/// document while the agent was running.
fn resolve_patch(doc: &str, cs: &Changeset) -> Result<(Range<usize>, String, Range<usize>)> {
    let partial = cs.supports_partial_apply() && !cs.all_hunks_accepted();
    if partial {
        let Some(selected) = cs.materialize_selected() else {
            anyhow::bail!("EMPTY_SELECTION");
        };
        match cs.scope {
            ContextScope::Document => {
                if doc != cs.base_text.as_ref() {
                    anyhow::bail!("原文已发生变化");
                }
                let Some((range, inserted)) = minimal_patch(doc, &selected) else {
                    anyhow::bail!("NO_CHANGE");
                };
                let sel = range.start..(range.start + inserted.len());
                return Ok((range, inserted, sel));
            }
            ContextScope::Selection => {
                let range = cs.base_selection.clone();
                if !doc
                    .get(range.clone())
                    .is_some_and(|s| s == cs.base_text.as_ref())
                {
                    anyhow::bail!("原文已发生变化");
                }
                let mut updated = doc.to_owned();
                updated.replace_range(range, &selected);
                let Some((r, inserted)) = minimal_patch(doc, &updated) else {
                    anyhow::bail!("NO_CHANGE");
                };
                let sel = r.start..(r.start + inserted.len());
                return Ok((r, inserted, sel));
            }
            ContextScope::None => anyhow::bail!("无关联文档"),
        }
    }
    match cs.scope {
        ContextScope::Document => {
            let target = if doc == cs.base_text.as_ref() {
                cs.new_text.clone()
            } else if let Some(rebased) = rebase_ops(doc, &cs.ops) {
                rebased
            } else {
                anyhow::bail!("原文已发生变化");
            };
            let Some((range, inserted)) = minimal_patch(doc, &target) else {
                anyhow::bail!("NO_CHANGE");
            };
            let sel = range.start..(range.start + inserted.len());
            Ok((range, inserted, sel))
        }
        ContextScope::Selection => {
            let range = cs.base_selection.clone();
            let base_matches = doc
                .get(range.clone())
                .is_some_and(|s| s == cs.base_text.as_ref());
            if !base_matches {
                if let Some(rebased) = rebase_ops(doc, &cs.ops) {
                    let Some((r, ins)) = minimal_patch(doc, &rebased) else {
                        anyhow::bail!("NO_CHANGE");
                    };
                    let sel = r.start..(r.start + ins.len());
                    return Ok((r, ins, sel));
                }
                anyhow::bail!("原文已发生变化");
            }
            let mut updated = doc.to_owned();
            // Handle insert_below / insert_above cleanly while preserving the
            // original selection lines.
            let mut new_range = range.clone();
            if cs.new_text != cs.base_text.as_ref() {
                updated.replace_range(range.clone(), &cs.new_text);
                new_range = range.start..(range.start + cs.new_text.len());
            }
            if let Some(text) = &cs.insert_below {
                let (ins_range, ins) = below(&updated, new_range.clone(), text);
                updated.replace_range(ins_range, &ins);
            }
            if let Some(text) = &cs.insert_above {
                let (ins_range, ins) = above(&updated, new_range, text);
                updated.replace_range(ins_range, &ins);
            }
            let Some((r, inserted)) = minimal_patch(doc, &updated) else {
                anyhow::bail!("NO_CHANGE");
            };
            let sel = r.start..(r.start + inserted.len());
            Ok((r, inserted, sel))
        }
        ContextScope::None => anyhow::bail!("无关联文档"),
    }
}

fn changeset_full_preview(doc: &str, cs: &Changeset) -> Option<String> {
    let selected = cs
        .materialize_selected()
        .unwrap_or_else(|| cs.new_text.clone());
    match cs.scope {
        ContextScope::Document => Some(selected),
        ContextScope::Selection => {
            if let Ok((r, ins, _)) = resolve_patch(doc, cs) {
                let mut out = doc.to_owned();
                out.replace_range(r, &ins);
                Some(out)
            } else {
                let mut out = String::new();
                if let Some(a) = &cs.insert_above {
                    out.push_str(a);
                    out.push('\n');
                }
                out.push_str(&selected);
                if let Some(b) = &cs.insert_below {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str(b);
                }
                Some(out)
            }
        }
        ContextScope::None => None,
    }
}

impl Desk {
    fn assistant_for(&mut self, id: &Arc<AtomicBool>) -> Option<&mut Assistant> {
        std::iter::once(&mut self.assistant)
            .chain(self.chats.iter_mut())
            .find(|a| a.busy && Arc::ptr_eq(&a.cancel, id))
    }

    pub(super) fn finish_agent(
        &mut self,
        id: Arc<AtomicBool>,
        response: Result<Reply>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        if id.load(Ordering::Acquire) {
            return;
        }
        let Some(a) = self.assistant_for(&id) else {
            return;
        };
        let key = a.key.clone();
        match response {
            Ok(mut reply) => {
                let changeset = reply.changeset.clone();
                let notes = std::mem::take(&mut reply.proposed_notes);
                let highlight = reply.highlight.take();
                a.finish(reply);
                a.pending_notes = notes
                    .into_iter()
                    .map(|note| NoteCard {
                        note,
                        created: false,
                    })
                    .collect();
                a.active_highlight = highlight;
                if let Some(cs) = changeset {
                    let expanded = cs.diff.lines().count() <= 40;
                    a.active_change = Some(ChangeCard {
                        changeset: cs,
                        state: ChangeState::Pending,
                        expanded,
                        applied: None,
                    });
                }
                self.persist_chat(&key);

                // In auto-apply mode, apply immediately on the active tab when possible.
                if self.cfg.ai_auto_apply
                    && self.assistant.key == key
                    && self.assistant.active_change.is_some()
                    && let Err(err) = self.apply_active_change(false, w, c)
                {
                    if let Some(card) = &mut self.assistant.active_change {
                        card.state = ChangeState::Stale;
                    }
                    self.warn(err);
                }
            }
            Err(err) => {
                a.busy = false;
                a.stream = None;
                // Keep any partial streamed text/steps visible on failure so the user
                // does not lose progress; only clear if nothing usable arrived.
                a.error = crate::i18n::message(&err.to_string());
            }
        }
        c.notify();
    }

    pub fn apply_active_change(
        &mut self,
        backed_up: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let a_key = self.assistant.key.clone();
        let Some(card) = self.assistant.active_change.as_ref() else {
            return Ok(());
        };
        ensure!(
            matches!(card.state, ChangeState::Pending | ChangeState::Reverted),
            "当前修改已处理"
        );
        let Some(i) = self.index(&a_key) else {
            anyhow::bail!("目标文档已关闭");
        };
        let t = &self.tabs[i];
        ensure!(editable(t, c), "当前文件不可编辑，请先另存为新笔记");
        let doc = t.text(c);
        let cs = card.changeset.clone();
        let (range, inserted, new_selection) = match resolve_patch(&doc, &cs) {
            Ok(p) => p,
            Err(e) if e.to_string() == "EMPTY_SELECTION" => {
                self.info("请至少勾选一处修改");
                return Ok(());
            }
            Err(e) if e.to_string() == "NO_CHANGE" => {
                if let Some(card) = &mut self.assistant.active_change {
                    card.state = ChangeState::Dismissed;
                }
                self.info("原文无需更改");
                return Ok(());
            }
            Err(_) => {
                if let Some(card) = &mut self.assistant.active_change {
                    card.state = ChangeState::Stale;
                }
                anyhow::bail!("原文已发生变化，请查看差异或另存为新笔记");
            }
        };

        if !backed_up && let Some(meta_doc) = t.doc.clone() {
            let store = self.store.clone();
            let snapshot_text = doc.clone();
            self.work(
                move || Ok(store.snapshot(&meta_doc, &snapshot_text, "AI Agent 修改前")),
                move |d, res, w, c| {
                    if let Err(err) = res {
                        d.warn(err);
                        return;
                    }
                    if let Err(err) = d.apply_active_change(true, w, c) {
                        d.warn(err);
                    }
                },
            );
            return Ok(());
        }

        let editor = t.editor.clone();
        let previous_sel = editor.read(c).selected_range();
        let removed = doc[range.clone()].to_owned();
        let start = range.start;
        let expected_rev = t.revision + 1;
        editor.update(c, |ed, c| {
            ed.set_selected_range(range, c);
            ed.replace(inserted.clone(), w, c);
            ed.set_selected_range(new_selection, c);
        });
        // `ed.replace` fires a queued `InputEvent::Change` that bumps `t.revision`
        // by 1 and schedules ordinary autosave. Sync our metadata right away.
        let t_rev = self.tabs[i].revision;
        let actual_rev = if t_rev == expected_rev {
            t_rev
        } else {
            expected_rev
        };
        let a = &mut self.assistant;
        a.rev = actual_rev;
        a.detached = true;
        if let Some(card) = &mut a.active_change {
            card.state = ChangeState::Applied {
                revision: actual_rev,
            };
            card.applied = Some(Applied {
                start,
                inserted,
                removed,
                old_selection: previous_sel,
            });
        }
        self.info("已应用 AI 修改，可按 Ctrl+Z 或点击撤销");
        c.notify();
        Ok(())
    }

    pub fn toggle_hunk(&mut self, idx: usize, c: &mut Context<Self>) {
        if let Some(card) = &mut self.assistant.active_change
            && matches!(card.state, ChangeState::Pending | ChangeState::Reverted)
            && let Some(hunk) = card.changeset.hunks.get_mut(idx)
        {
            hunk.accepted = !hunk.accepted;
            c.notify();
        }
    }

    pub fn discard_active_change(&mut self, c: &mut Context<Self>) {
        if let Some(card) = &mut self.assistant.active_change {
            card.state = ChangeState::Dismissed;
            card.expanded = false;
            c.notify();
        }
    }

    pub fn save_change_as_note(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let Some(card) = self.assistant.active_change.as_ref() else {
            return Ok(());
        };
        let doc = self
            .index(&self.assistant.key)
            .map(|i| self.tabs[i].text(c))
            .unwrap_or_default();
        let Some(content) = changeset_full_preview(&doc, &card.changeset) else {
            anyhow::bail!("没有可导出的修改内容");
        };
        let lang = self.assistant.doc_lang.clone();
        self.blank(w, c);
        if !lang.is_empty() && lang != "plain" {
            self.tab_mut().s.lang = lang;
        }
        self.commit(0..0, content, w, c)?;
        self.info("已将修改内容存为新标签");
        Ok(())
    }

    pub fn create_note_from_agent(
        &mut self,
        idx: usize,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let Some(card) = self.assistant.pending_notes.get(idx) else {
            return Ok(());
        };
        let content = card.note.content.clone();
        let is_md = card.note.ext.eq_ignore_ascii_case("md")
            || card.note.ext.eq_ignore_ascii_case("markdown");
        self.blank(w, c);
        if is_md {
            let ed = self.tab().editor.clone();
            self.tab_mut().s.lang = "markdown".into();
            ed.update(c, |e, c| e.set_highlighter("markdown".to_owned(), c));
        }
        self.commit(0..0, content, w, c)?;
        if let Some(card) = self.assistant.pending_notes.get_mut(idx) {
            card.created = true;
        }
        self.info("已在新建标签中打开建议笔记");
        c.notify();
        Ok(())
    }

    pub fn apply_agent_highlight(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let Some(hl) = self.assistant.active_highlight.clone() else {
            return Ok(());
        };
        ensure!(
            !hl.pattern.is_empty() && hl.pattern.len() <= 4096,
            "请确认表达式内容"
        );
        if hl.regex {
            regex::RegexBuilder::new(&hl.pattern)
                .size_limit(2 * 1024 * 1024)
                .build()?;
        }
        self.search.regex = hl.regex;
        self.search.pcre = false;
        self.search.case = hl.case_sensitive;
        self.search.selection = false;
        self.panel = Panel::Find;
        self.put("find", hl.pattern, w, c);
        self.focus_field("find", w, c);
        self.find_cmd(Cmd::Next(false), w, c)?;
        Ok(())
    }

    pub fn undo_agent(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let a = &self.assistant;
        let Some(card) = a.active_change.as_ref() else {
            return Ok(());
        };
        let Some(change) = card.applied.as_ref() else {
            return Ok(());
        };
        let t = self.tab();
        let r = change.start..change.start + change.inserted.len();
        ensure!(
            !a.busy
                && t.s.key == a.key
                && editable(t, c)
                && t.text(c).get(r.clone()) == Some(&*change.inserted),
            "原文已发生变化，无法撤销此操作"
        );
        let editor = t.editor.clone();
        let removed = change.removed.clone();
        let old_sel = change.old_selection.clone();
        editor.update(c, |ed, c| {
            ed.set_selected_range(r, c);
            ed.replace(removed, w, c);
            ed.set_selected_range(old_sel, c);
        });
        if let Some(card) = &mut self.assistant.active_change {
            card.state = ChangeState::Reverted;
            card.applied = None;
        }
        self.info("已撤销 AI 修改");
        c.notify();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Changeset, ContextScope, below, resolve_patch};
    use crate::remote::agent::EditOp;

    #[test]
    fn selection_insert_below_and_above_respect_line_boundaries() {
        let doc = "甲乙\n第三行\n";
        let (r, v) = below(doc, 0..3, "A");
        let mut out = doc.to_owned();
        out.replace_range(r, &v);
        assert_eq!(out, "甲乙\nA\n第三行\n");

        let cs = Changeset {
            scope: ContextScope::Selection,
            base_text: "甲乙".into(),
            new_text: "甲乙".into(),
            base_selection: 0..6,
            insert_above: None,
            insert_below: Some("翻译".into()),
            ops: vec![],
            added_lines: 1,
            removed_lines: 0,
            diff: String::new(),
            hunks: vec![],
            summary: String::new(),
        };
        let (patch_r, inserted, _) = resolve_patch(doc, &cs).unwrap();
        let mut applied = doc.to_owned();
        applied.replace_range(patch_r, &inserted);
        assert_eq!(applied, "甲乙\n翻译\n第三行\n");
    }

    #[test]
    fn document_changeset_rebases_cleanly_on_non_overlapping_edit() {
        let cs = Changeset {
            scope: ContextScope::Document,
            base_text: "line1\ntarget\nline3\n".into(),
            new_text: "line1\nupdated\nline3\n".into(),
            base_selection: 0..0,
            insert_above: None,
            insert_below: None,
            ops: vec![EditOp::ReplaceSnippet {
                old_text: "target".into(),
                new_text: "updated".into(),
                near_line: Some(2),
                replace_all: false,
            }],
            added_lines: 1,
            removed_lines: 1,
            diff: String::new(),
            hunks: vec![],
            summary: String::new(),
        };
        let newer = "HEADER\nline1\ntarget\nline3\n";
        let (r, ins, _) = resolve_patch(newer, &cs).unwrap();
        let mut out = newer.to_owned();
        out.replace_range(r, &ins);
        assert_eq!(out, "HEADER\nline1\nupdated\nline3\n");
    }
}
