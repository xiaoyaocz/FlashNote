//! One-shot transforms have no access to the conversation. A late reply can
//! only replace the same, unchanged selection in the originating editor.
use super::*;
use crate::remote::agent::{self, Request};

pub struct QuickEdit {
    pub prompt: &'static str,
    revision: u64,
    selection: Range<usize>,
    original: Arc<str>,
    cancel: Arc<AtomicBool>,
}

impl Drop for QuickEdit {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Desk {
    pub fn can_quick_edit(&self) -> bool {
        self.tab().quick_ai.is_none()
            && self
                .tabs
                .iter()
                .filter(|t| t.quick_ai.is_some())
                .take(3)
                .count()
                < 3
    }

    pub fn quick_edit(&mut self, prompt: &'static str, c: &mut Context<Self>) -> Result<()> {
        ensure!(self.cfg.ai, "AI 未启用");
        ensure!(self.can_quick_edit(), "请先停止正在进行的生成");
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
        let t = self.tab();
        let ed = t.editor.read(c);
        ensure!(
            t.writable()
                && !t.light(c)
                && !t.viewing()
                && !t.csv.active()
                && !ed.is_composing()
                && !t.external_change,
            "请先打开可编辑的文本"
        );
        let selection = ed.selected_range();
        ensure!(
            !selection.is_empty() && ed.selections().len() == 1,
            "请先选择一段文字"
        );
        ensure!(
            selection.len() <= Assistant::MAX_SOURCE,
            "请缩小要发送的文本范围"
        );
        let original: Arc<str> = t.selection(c).into();
        ensure!(!original.trim().is_empty(), "请先选择一段文字");
        let id = Arc::<AtomicBool>::default();
        let revision = t.revision;
        self.tab_mut().quick_ai = Some(Box::new(QuickEdit {
            prompt,
            revision,
            selection,
            original: original.clone(),
            cancel: id.clone(),
        }));
        let request = Request {
            endpoint,
            model,
            key: String::new(),
            thinking: self.cfg.thinking,
            agent: false,
            writable: false,
            history: vec![],
            instruction: crate::i18n::tr(prompt),
            selection: original,
            document: Arc::default(),
            meta: agent::DocMeta::default(),
            references: Vec::new(),
            library: None,
        };
        let cancel = id.clone();
        self.work(
            move || {
                Ok(std::panic::catch_unwind(move || {
                    #[cfg(not(test))]
                    let request = Request {
                        key: api_key,
                        ..request
                    };
                    agent::transform(request, cancel)
                })
                .unwrap_or_else(|_| Err(anyhow::anyhow!("AI 请求异常，请重试"))))
            },
            move |d, res, w, c| {
                d.finish_quick(id, res, false, w, c);
            },
        );
        Ok(())
    }

    fn finish_quick(
        &mut self,
        id: Arc<AtomicBool>,
        response: Result<String>,
        backed_up: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let Some(i) = self.tabs.iter().position(|t| {
            t.quick_ai
                .as_ref()
                .is_some_and(|j| Arc::ptr_eq(&j.cancel, &id))
        }) else {
            return;
        };
        let Some(job) = self.tabs[i].quick_ai.take() else {
            return;
        };
        let t = &self.tabs[i];
        let ed = t.editor.read(c);
        if !self.cfg.ai
            || id.load(Ordering::Acquire)
            || !t.writable()
            || t.csv.active()
            || t.viewing()
            || t.external_change
            || t.revision != job.revision
            || ed.is_composing()
            || ed.selections().len() != 1
            || ed.selected_range() != job.selection
            || t.selection(c) != job.original.as_ref()
        {
            self.info("选区或原文已变化，未应用 AI 结果");
            return;
        }
        let text = match response {
            Ok(text) if !text.trim().is_empty() && !text.contains('\0') => {
                text.replace("\r\n", "\n").replace('\r', "\n")
            }
            Ok(_) => {
                self.warn("AI 未返回有效文本，原文未更改");
                return;
            }
            Err(err) => {
                self.warn(err);
                return;
            }
        };
        if text == job.original.as_ref() {
            self.info("原文无需更改");
            return;
        }
        // Archive only a successful edit. Neither the database nor the
        // original document is held while a model is running.
        if !backed_up && let Some(doc) = t.doc.clone() {
            let previous = t.text(c);
            let store = self.store.clone();
            self.tabs[i].quick_ai = Some(job);
            self.work(
                move || Ok(store.snapshot(&doc, &previous, "AI 修改前").map(|_| text)),
                move |d, res, w, c| d.finish_quick(id, res, true, w, c),
            );
            return;
        }
        let start = job.selection.start;
        let ed = t.editor.clone();
        // The normal Change listener handles dirty flags, title and autosave.
        // Do not move focus if the user is now working in another tab.
        ed.update(c, |ed, c| {
            let end = start + text.len();
            ed.replace(text, w, c);
            ed.set_selected_range(start..end, c);
        });
        if i == self.active {
            self.info("AI 已替换选区，可按 Ctrl+Z 撤销");
        }
        c.notify();
    }
}
