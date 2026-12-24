//! The transcript belongs to a document. The editable attachment belongs
//! to one request. Neither credentials nor tool traces go into the archive.
use super::*;
use crate::app::Tab;
use archive::{Archive, Session, StoredStep, StoredTurn};
use std::collections::VecDeque;

const MAX_SESSIONS: usize = 6;

fn scope(t: &Tab, endpoint: &str, model: &str) -> String {
    let doc = if let Some(id) = t.doc.as_ref().and_then(|d| d.id.as_deref()) {
        format!("note:{id}")
    } else if let Some(path) = t.path() {
        format!("file:{}", dunce::simplified(path).display())
    } else {
        format!("draft:{}", t.s.key)
    };
    format!("{endpoint}\0{model}\0{doc}")
}

enum Job {
    Load(String, Arc<()>),
    Save(String, Archive),
    BindDraft(String, String),
}
#[derive(Default)]
pub struct ChatQueue {
    running: bool,
    pending: VecDeque<Job>,
}
impl ChatQueue {
    pub fn busy(&self) -> bool {
        self.running
    }
}

impl Assistant {
    pub fn session_titles(&self) -> impl Iterator<Item = (&str, usize, bool)> {
        self.saved.sessions.iter().map(|s| {
            let title = s.turns.first().map_or("", |v| v.user.as_str());
            (title, s.turns.len(), s.id == self.saved.active)
        })
    }

    fn restore(&mut self) {
        self.instruction.clear();
        self.history.clear();
        self.result.clear();
        self.error.clear();
        self.usage.clear();
        self.live_thinking.clear();
        self.live_steps.clear();
        self.live_timeline.clear();
        self.live_thinking_started = None;
        self.live_thinking_ms = 0;
        self.active_change = None;
        self.pending_notes.clear();
        self.active_highlight = None;
        self.refs.clear();
        self.thinking_open.clear();
        self.timeline_override.clear();
        self.step_open.clear();
        self.tools_fallback = false;
        self.hit_step_limit = false;
        self.stopped = false;
        self.diff = None;
        self.trimmed = false;
        self.detached = true;
        if let Some(session) = self
            .saved
            .sessions
            .iter()
            .find(|s| s.id == self.saved.active)
        {
            self.history = session
                .turns
                .iter()
                .map(|turn| {
                    let steps: Vec<crate::remote::agent::StepRecord> = turn
                        .steps
                        .iter()
                        .map(|s| crate::remote::agent::StepRecord {
                            name: s.name.clone(),
                            summary: s.summary.clone(),
                            detail: String::new(),
                            ok: s.ok,
                        })
                        .collect();
                    let timeline = steps.iter().cloned().map(TraceItem::Tool).collect();
                    Turn {
                        user: turn.user.clone(),
                        assistant: turn.assistant.clone(),
                        thinking: String::new(),
                        thinking_ms: 0,
                        steps,
                        timeline,
                        changeset_summary: turn.changeset_summary.clone(),
                        trace: Default::default(),
                    }
                })
                .collect();
            if let Some(last) = self.history.last() {
                self.instruction.clone_from(&last.user);
                self.result.clone_from(&last.assistant);
                self.live_steps = last
                    .steps
                    .iter()
                    .enumerate()
                    .map(|(i, s)| LiveStep {
                        id: format!("restored_{i}"),
                        name: s.name.clone(),
                        summary: s.summary.clone(),
                        detail: s.detail.clone(),
                        done: true,
                        ok: s.ok,
                    })
                    .collect();
                self.live_timeline = self
                    .live_steps
                    .iter()
                    .cloned()
                    .map(LiveItem::Tool)
                    .collect();
            }
        }
        if let Some(scroll) = &self.scroll {
            scroll.scroll_to_bottom();
        }
    }

    pub(super) fn archive_turn(
        &mut self,
        steps: &[crate::remote::agent::StepRecord],
        changeset_summary: Option<String>,
    ) {
        let saved = &mut self.saved;
        if saved.active.is_empty() {
            saved.active = uuid::Uuid::new_v4().to_string();
        }
        let mut session = saved
            .sessions
            .iter()
            .position(|s| s.id == saved.active)
            .map(|i| saved.sessions.remove(i))
            .unwrap_or_else(|| Session {
                id: saved.active.clone(),
                turns: Vec::new(),
            });
        let stored_steps: Vec<StoredStep> = steps
            .iter()
            .take(32)
            .map(|s| StoredStep {
                name: s.name.clone(),
                summary: if s.summary.len() > 256 {
                    s.summary[..s.summary.floor_char_boundary(256)].to_owned()
                } else {
                    s.summary.clone()
                },
                ok: s.ok,
            })
            .collect();
        let meta_bytes: usize = stored_steps
            .iter()
            .map(|s| s.name.len() + s.summary.len())
            .sum::<usize>()
            + changeset_summary.as_ref().map_or(0, String::len);
        let budget = HISTORY_BYTES.saturating_sub(self.instruction.len() + meta_bytes);
        let reply = if self.result.len() > budget {
            let end = self.result.floor_char_boundary(budget.saturating_sub(3));
            format!("{}…", &self.result[..end])
        } else {
            self.result.clone()
        };
        session.turns.push(StoredTurn {
            user: self.instruction.clone(),
            assistant: reply,
            steps: stored_steps,
            changeset_summary,
        });
        while session.turns.len() > HISTORY_TURNS
            || session.turns.iter().map(StoredTurn::bytes).sum::<usize>() > HISTORY_BYTES
        {
            session.turns.remove(0);
        }
        saved.sessions.insert(0, session);
        saved.sessions.truncate(MAX_SESSIONS);
    }
}

impl Desk {
    // Serialize reads with writes, including close → immediately reopen. No
    // extra worker or disk access at startup, even with many restored tabs.
    fn next_chat_job(&mut self) {
        if self.chat_io.running {
            return;
        }
        let Some(job) = self.chat_io.pending.pop_front() else {
            return;
        };
        self.chat_io.running = true;
        let dir = self.store.data_dir().to_owned();
        self.work(
            move || {
                // Keep I/O errors in the completion so the queue also advances
                // if Windows cannot decrypt or the directory is read-only.
                let result = match job {
                    Job::Load(scope, token) => (Some(token), archive::load(&dir, &scope).map(Some)),
                    Job::Save(scope, data) => {
                        (None, archive::save(&dir, &scope, &data).map(|_| None))
                    }
                    Job::BindDraft(old, new) => {
                        (None, migrate_draft(&dir, &old, &new).map(|_| None))
                    }
                };
                Ok(result)
            },
            |d, (token, result), w, c| {
                d.chat_io.running = false;
                if let Some(token) = token {
                    if let Some(a) = std::iter::once(&mut d.assistant)
                        .chain(d.chats.iter_mut())
                        .find(|a| Arc::ptr_eq(&a.instance, &token))
                    {
                        a.loading = false;
                        match result {
                            Ok(Some(data)) => {
                                a.saved = data;
                                if !a.saved.active.is_empty() {
                                    a.restore();
                                }
                            }
                            Ok(None) => {}
                            Err(_) => {
                                a.archive_error = true;
                                d.warn("对话记录无法读取，本次仅保留在内存中");
                            }
                        }
                    }
                } else if result.is_err() {
                    d.warn("无法保存对话记录");
                }
                d.next_chat_job();
                d.finish_quit(w, c);
                c.notify();
            },
        );
    }

    pub(super) fn load_chat(&mut self) {
        let (endpoint, model, _) = self.active_ai_target();
        let name = scope(self.tab(), &endpoint, &model);
        let a = &mut self.assistant;
        a.scope_key = name.clone();
        a.loading = true;
        self.chat_io
            .pending
            .push_back(Job::Load(name, a.instance.clone()));
        self.next_chat_job();
    }

    pub(crate) fn bind_chat(&mut self, i: usize) {
        let (endpoint, model, _) = self.active_ai_target();
        let t = &self.tabs[i];
        if let Some(a) = std::iter::once(&mut self.assistant)
            .chain(self.chats.iter_mut())
            .find(|a| a.key == t.s.key)
        {
            let new = scope(t, &endpoint, &model);
            if a.scope_key != new && !a.archive_error {
                let old = std::mem::replace(&mut a.scope_key, new.clone());
                self.chat_io.pending.push_back(Job::BindDraft(old, new));
                self.next_chat_job();
            }
        }
    }

    pub(super) fn persist_chat(&mut self, key: &str) {
        let Some(a) = std::iter::once(&self.assistant)
            .chain(self.chats.iter())
            .find(|a| a.key == key)
        else {
            return;
        };
        if a.archive_error || a.loading {
            return;
        }
        if let Some(Job::Save(name, prev)) = self.chat_io.pending.back_mut()
            && name == &a.scope_key
        {
            prev.clone_from(&a.saved);
            return;
        }
        self.chat_io
            .pending
            .push_back(Job::Save(a.scope_key.clone(), a.saved.clone()));
        self.next_chat_job();
    }

    pub fn new_chat(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.select_chat(None, w, c)
    }
    pub fn resume_chat(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        self.select_chat(Some(i), w, c)
    }
    fn select_chat(
        &mut self,
        selected: Option<usize>,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let a = &mut self.assistant;
        ensure!(!a.loading && !a.busy, "请先停止正在进行的生成");
        let id = if let Some(i) = selected {
            let Some(s) = a.saved.sessions.get(i) else {
                return Ok(());
            };
            s.id.clone()
        } else {
            String::new()
        };
        a.browsing = false;
        if a.saved.active != id || selected.is_none() {
            a.saved.active = id;
            a.restore();
            let key = a.key.clone();
            self.put("instruction", "", w, c);
            self.persist_chat(&key);
        }
        self.ai_open(false, w, c)
    }

    pub fn delete_chat(&mut self, i: usize, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let a = &mut self.assistant;
        ensure!(!a.loading && !a.busy, "请先停止正在进行的生成");
        if i >= a.saved.sessions.len() {
            return Ok(());
        }
        if a.saved.sessions.remove(i).id == a.saved.active {
            a.saved.active.clear();
            a.restore();
            self.put("instruction", "", w, c);
        }
        self.persist_chat(&self.assistant.key.clone());
        Ok(())
    }
}

// This job follows every pending write to the temporary draft. A successful
// first save gives it a persistent note ID. Re-encrypt with that ID before
// removing the draft copy so deleting a chat leaves no orphaned history.
fn migrate_draft(dir: &std::path::Path, old: &str, new: &str) -> Result<()> {
    let data = archive::load(dir, old)?;
    if !data.sessions.is_empty() {
        ensure!(
            archive::load(dir, new)?.sessions.is_empty(),
            "无法保存对话记录"
        );
        archive::save(dir, new, &data)?;
        archive::save(dir, old, &Archive::default())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Archive, Session, StoredTurn, archive, migrate_draft};

    #[test]
    fn binding_a_draft_rekeys_history_without_leaving_a_second_copy() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let session = Session {
            id: "first".into(),
            turns: vec![StoredTurn {
                user: "提问".into(),
                assistant: "答复".into(),
                ..Default::default()
            }],
        };
        let archive = Archive {
            active: session.id.clone(),
            sessions: vec![session],
        };
        archive::save(dir, "draft", &archive).unwrap();
        migrate_draft(dir, "draft", "note").unwrap();
        assert!(archive::load(dir, "draft").unwrap().sessions.is_empty());
        assert_eq!(
            archive::load(dir, "note").unwrap().sessions[0].turns[0].assistant,
            "答复"
        );
        archive::save(dir, "note", &Archive::default()).unwrap();
        assert_eq!(dir.join("chat").read_dir().unwrap().count(), 0);
    }
}
