//! Shared editor controls and per-tab transient preview/marker state.
use crate::app::{Desk, Tab};
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    component::{
        Theme,
        input::{RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, RopeExt},
        text::TextViewState,
    },
    *,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, ops::Range, sync::Arc};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub linked: bool,
    pub line_height: f32,
    pub ruler: usize,
    pub colors: [String; 3],
}
impl Default for Display {
    fn default() -> Self {
        Self {
            linked: true,
            line_height: 1.50,
            ruler: 0,
            colors: Default::default(),
        }
    }
}
impl Display {
    pub fn apply(&self, theme: &mut Theme) {
        let colors = &mut Arc::make_mut(&mut theme.highlight_theme).style;
        let syntax = &mut colors.syntax;
        for (setting, target) in
            self.colors
                .iter()
                .zip([&mut syntax.keyword, &mut syntax.string, &mut syntax.comment])
        {
            if let Ok(rgb24) = u32::from_str_radix(setting.trim().trim_start_matches('#'), 16) {
                let color: Hsla = rgb(rgb24).into();
                if let Ok(style) = serde_json::from_value(serde_json::json!({"color":color})) {
                    *target = Some(style);
                }
            }
        }
    }
}

#[derive(Default)]
pub struct SourceMap(Vec<(Range<usize>, Range<usize>)>);
impl SourceMap {
    pub fn push(&mut self, source: Range<usize>, rendered: Range<usize>) {
        self.0.push((source, rendered));
    }
    fn offset(&self, n: usize, reverse: bool) -> usize {
        let i = self
            .0
            .partition_point(|(a, b)| if reverse { b.start <= n } else { a.start <= n });
        if i == 0 {
            return n;
        }
        let (a, b) = &self.0[i - 1];
        let (from, to) = if reverse { (b, a) } else { (a, b) };
        if n < from.end {
            to.start
        } else {
            to.end + n - from.end
        }
    }
}
pub struct Preview {
    pub state: Entity<TextViewState>,
    pub mapping: SourceMap,
    pub rev: u64,
    scroll: f64,
    from_reader: bool,
}
#[derive(Default)]
pub struct Presentation {
    pub(crate) links: crate::view::Links,
    pub folded_note_groups: std::collections::HashSet<(usize, String)>,
    pub tab_viewport_width: f32,
    pub snippets: HashMap<String, String>,
    pub saving_all: Option<Vec<String>>,
    pub scrub: ScrollHandle,
    pub dragging: bool,
    pub seek: Option<(String, u64)>,
    pub previews: HashMap<String, Preview>,
    marks: HashMap<(String, u8), RangeDecorationCollection>,

    pub chosen: usize,
    pub commands: ScrollHandle,
    pub tab_menu_anchor: ScrollHandle,
}
impl Tab {
    pub fn selection(&self, c: &App) -> String {
        let e = self.editor.read(c);
        if let Some(r) = &self.big {
            return r.page.extract(e.selected_range()).unwrap_or_default();
        }
        e.selected_value().to_string()
    }
}
impl Desk {
    pub fn tabs_matching(&self, c: &App) -> Vec<usize> {
        let q = self.field("tabs", c).to_lowercase();
        self.tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                q.is_empty()
                    || t.title.to_lowercase().contains(&q)
                    || t.path()
                        .is_some_and(|p| p.to_string_lossy().to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }
    pub fn continue_markdown(&self, c: &App) -> Option<String> {
        let e = self.tab().editor.read(c);
        if !e.selected_range().is_empty() || e.selections().len() != 1 {
            return None;
        }
        let begin = e
            .text()
            .line_start_offset(e.cursor_position().line as usize);
        if e.cursor().saturating_sub(begin) > 8192 {
            return None;
        }
        let line = e.text().slice(begin..e.cursor()).to_string();
        list_prefix(&line)
    }
    pub fn open_reference(&mut self, w: &mut Window, c: &mut Context<Self>) -> Result<()> {
        let e = self.tab().editor.read(c);
        let row = e.cursor_position().line as usize;
        ensure!(e.selected_range().len() <= 32768, "路径过长");
        let reference = if e.selected_range().is_empty() {
            let start = e.text().line_start_offset(row);
            let end = if row + 1 < e.text().lines_len() {
                e.text().line_start_offset(row + 1)
            } else {
                e.text().len()
            };
            ensure!(end - start <= 32768, "请先选择文件路径");
            e.text().slice(start..end).to_string()
        } else {
            self.tab().selection(c)
        };
        let reference = reference.trim().trim_matches('"');
        let parse = regex::Regex::new(r"^(.+?):([0-9]+)(?::([0-9]+))?$")?;
        let caps = parse.captures(reference);
        let name = caps
            .as_ref()
            .map_or(reference, |m| m.get(1).unwrap().as_str())
            .trim_matches('"');
        let base = self
            .tab()
            .path()
            .and_then(|p| p.parent())
            .unwrap_or(self.store.root());
        let path = std::path::absolute(base.join(name))?;
        ensure!(
            !name.is_empty() && !name.contains("://"),
            "请选中本机文本路径"
        );
        let mut pos = None;
        if let Some(m) = caps {
            let line = m[2].parse::<u32>()?;
            let col = m
                .get(3)
                .map(|v| v.as_str().parse::<u32>())
                .transpose()?
                .unwrap_or(1);
            pos = Some((line, col));
        }
        self.dismiss(w, c);
        let index = self.open(path, w, c);
        if let Some((line, col)) = pos {
            let tab = &mut self.tabs[index];
            if tab.loading || tab.asleep {
                tab.s.selection = usize::MAX..((line as usize) << 32 | col as usize);
            } else {
                tab.editor.update(c, |e, c| {
                    e.set_cursor_position(
                        component::input::Position::new(
                            line.saturating_sub(1),
                            col.saturating_sub(1),
                        ),
                        w,
                        c,
                    )
                });
            }
        }
        Ok(())
    }
    pub fn attach_preview(&mut self, i: usize, map: SourceMap, c: &mut Context<Self>) {
        let t = &self.tabs[i];
        let state = if let Some(old) = self.presentation.previews.remove(&t.s.key) {
            old.state.update(c, |v, c| v.set_text(&t.preview, c));
            old.state
        } else {
            c.new(|c| {
                TextViewState::markdown(&t.preview, c)
                    .selectable(true)
                    .scrollable(true)
                    .hit_testable(true)
            })
        };
        self.presentation.previews.insert(
            t.s.key.clone(),
            Preview {
                state,
                mapping: map,
                rev: t.revision,
                scroll: f64::NAN,
                from_reader: false,
            },
        );
    }
    pub fn update_presentation(&mut self, c: &mut Context<Self>) {
        // Scroll changes can be local to the editor, without a Desk render.
        self.refresh_links(c);
        self.refresh_csv(c);
        let state = &mut self.presentation;
        state
            .previews
            .retain(|k, _| self.tabs.iter().any(|t| &t.s.key == k && t.s.view != 0));
        state.marks.retain(|(k, _), layer| {
            if self.tabs.iter().any(|t| &t.s.key == k) {
                true
            } else {
                layer.dispose(c);
                false
            }
        });
        let t = &self.tabs[self.active];
        if !self.cfg.display.linked || t.s.view != 1 {
            return;
        }
        let Some(p) = state.previews.get_mut(&t.s.key) else {
            return;
        };
        if p.rev != t.revision || p.state.read(c).is_parsing() {
            return;
        }
        let editor = t.editor.read(c);
        if p.from_reader {
            p.from_reader = false;
            let v = p.state.read(c);
            let bounds = v.bounds();
            let Some(hit) = v.source_offset_for_point(bounds.origin + point(px(12.), px(12.)))
            else {
                return;
            };
            let n = p
                .mapping
                .offset(hit.offset(), true)
                .min(editor.text().len());
            let row = editor.display_map().offset_to_display_row(n, false);
            let y = -(row as f64) * f32::from(editor.line_height().unwrap_or(px(24.))) as f64;
            t.editor.update(c, |e, c| e.set_scroll_y_f64(y, c));
            p.scroll = t.editor.read(c).scroll_y_f64();
        } else if p.scroll != editor.scroll_y_f64() {
            let Some(rows) = editor.visible_row_range() else {
                return;
            };
            let line = editor.display_map().display_row_to_buffer_line(rows.start);
            let offset = editor.text().line_start_offset(line);
            let n = p.mapping.offset(offset, false);
            let rendered = p.state.read(c).rendered_text();
            let source = rendered.source();
            if n >= source.len() || !source.is_char_boundary(n) {
                return;
            }
            let end = source.ceil_char_boundary((n + 1024).min(source.len()));
            if let Some(range) = rendered.range_for_source(n..end) {
                let y = editor.scroll_y_f64();
                p.state.update(c, |s, c| {
                    let _ = s.reveal_range(range.start..range.start, c);
                });
                p.scroll = y;
            }
        }
    }
    pub fn reader_moved(&mut self) {
        let key = &self.tabs[self.active].s.key;
        if let Some(p) = self.presentation.previews.get_mut(key) {
            p.from_reader = true;
        }
    }
    pub fn check_task(
        &mut self,
        key: &str,
        rev: u64,
        r: Range<usize>,
        checked: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Result<()> {
        let t = self.tab();
        ensure!(key == t.s.key && t.revision == rev, "预览已变化，请重试");
        let p = self.presentation.previews.get(key).context("预览已关闭")?;
        ensure!(p.rev == rev, "请等待预览刷新");
        let r = p.mapping.offset(r.start, true)..p.mapping.offset(r.end, true);
        let text = t.editor.read(c).text();
        ensure!(
            r.end <= text.len()
                && r.len() == 3
                && matches!(
                    text.slice(r.clone()).to_string().as_str(),
                    "[x]" | "[X]" | "[ ]"
                ),
            "任务标记已变更"
        );
        self.commit(r, if checked { "[x]" } else { "[ ]" }.into(), w, c)
    }
    pub fn paint_group(&mut self, index: u8, c: &mut Context<Self>) -> Result<()> {
        let key = self.tab().s.key.clone();
        if index == 0 {
            self.presentation.marks.retain(|(k, _), layer| {
                if k == &key {
                    layer.dispose(c);
                    false
                } else {
                    true
                }
            });
            return Ok(());
        }
        let color =
            [0xffb21a55, 0x27bc9c55, 0xbd74f855, 0x1b95f955, 0xf3567855][index as usize - 1];
        let t = self.tab();
        ensure!(t.big.is_none(), "大文件请使用书签");
        let range = t.editor.read(c).selected_range();
        ensure!(
            !range.is_empty() && range.len() <= 4096,
            "请先选中要标记的文字"
        );
        let needle = t.selection(c);
        let rev = t.revision;
        let snapshot = t.editor.read(c).text().clone();
        self.work(
            move || {
                Ok(snapshot
                    .to_string()
                    .match_indices(needle.as_str())
                    .take(20000)
                    .map(|(i, x)| i..i + x.len())
                    .collect::<Vec<_>>())
            },
            move |d, hits, _, c| {
                let Some(i) = d.index(&key) else {
                    return;
                };
                let tab = &d.tabs[i];
                if tab.revision != rev {
                    return;
                }
                let count = hits.len();
                let values = hits
                    .into_iter()
                    .map(|r| {
                        RangeDecoration::new(r)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(rgba(color).into())
                    })
                    .collect();
                let group = tab
                    .editor
                    .update(c, |e, c| e.create_range_decorations_collection(values, c));
                if let Some(old) = d.presentation.marks.insert((key, index), group) {
                    old.dispose(c);
                }
                d.info(format!("已标记 {count} 处"));
            },
        );
        Ok(())
    }
}

fn list_prefix(line: &str) -> Option<String> {
    static PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^([ \t]*(?:>[ \t]*)*)(?:([-*+])|([0-9]{1,8})([.)]))[ \t]+(\[[ xX]\][ \t]+)?(.*)$",
        )
        .unwrap()
    });
    if let Some(m) = PREFIX.captures(line) {
        if m[6].trim().is_empty() {
            return Some(String::new());
        }
        let bullet = if let Some(n) = m.get(3) {
            format!("{}{}", n.as_str().parse::<u32>().ok()? + 1, &m[4])
        } else {
            m[2].to_owned()
        };
        let task = if m.get(5).is_some() { "[ ] " } else { "" };
        return Some(format!("\n{}{bullet} {task}", &m[1]));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::SourceMap;
    #[test]
    fn maps_offsets_through_expanded_images_and_collapsed_math() {
        let mut m = SourceMap::default();
        m.push(5..15, 5..80);
        m.push(28..35, 93..95);
        for n in [0, 4, 5, 15, 26, 28, 35, 42] {
            assert_eq!(m.offset(m.offset(n, false), true), n);
        }
        assert_eq!(m.offset(30, true), 5);
    }
}
