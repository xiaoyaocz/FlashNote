//! Built-in catalogs. Match complete UI labels only. Never use a replacement
//! pass over editor contents, paths, AI replies, or user-entered text.
use std::{
    collections::HashMap,
    sync::{
        LazyLock,
        atomic::{AtomicU8, Ordering},
    },
};

const ZH_CN: u8 = 0;
const ZH_TW: u8 = 1;
const EN: u8 = 2;
static ACTIVE: AtomicU8 = AtomicU8::new(ZH_CN);

pub fn set(locale: &str) -> &'static str {
    let (lang, name) = match locale {
        "zh-TW" => (ZH_TW, "zh-TW"),
        "en" => (EN, "en"),
        _ => (ZH_CN, "zh-CN"),
    };
    ACTIVE.store(lang, Ordering::Relaxed);
    name
}

static LABELS: LazyLock<HashMap<String, [String; 2]>> = LazyLock::new(|| {
    include_str!("../../../src/locales.tsv")
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t').map(|s| s.replace("\\n", "\n"));
            Some((fields.next()?, [fields.next()?, fields.next()?]))
        })
        .collect()
});

pub fn tr(text: &str) -> String {
    lookup(text, ACTIVE.load(Ordering::Relaxed))
        .unwrap_or(text)
        .to_owned()
}

fn lookup(text: &str, language: u8) -> Option<&'static str> {
    if language == ZH_CN {
        return None;
    }
    LABELS
        .get(text)
        .map(|values| values[usize::from(language - 1)].as_str())
}

struct Template {
    source: Vec<&'static str>,
    localized: [Vec<&'static str>; 2],
}

// This catalog stores format strings with placeholders in source order. Only
// their literal parts are translated. Captured values (notably filenames,
// preview excerpts, AI instructions and replacement text) are opaque.
static TEMPLATES: LazyLock<Vec<Template>> = LazyLock::new(|| {
    let variable = regex::Regex::new(r"\{[^{}\n]*\}").expect("format variable");
    let mut items = Vec::new();
    for (source, localized) in LABELS.iter() {
        if !variable.is_match(source) {
            continue;
        }
        let source: Vec<_> = variable.split(source).collect();
        if source[1..source.len() - 1].iter().any(|s| s.is_empty()) {
            continue;
        }
        let localized = localized
            .each_ref()
            .map(|v| variable.split(v).collect::<Vec<_>>());
        if localized.iter().all(|v| v.len() == source.len()) {
            items.push(Template { source, localized });
        }
    }
    items
        .sort_by_cached_key(|t| std::cmp::Reverse(t.source.iter().map(|s| s.len()).sum::<usize>()));
    items
});

impl Template {
    fn render(&self, text: &str, language: u8) -> Option<String> {
        let last = self.source.len() - 1;
        let mut rest = text
            .strip_prefix(self.source[0])?
            .strip_suffix(self.source[last])?;
        let parts = &self.localized[usize::from(language - 1)];
        let mut out = String::with_capacity(text.len());
        out.push_str(parts[0]);
        for (index, separator) in self.source.iter().enumerate().take(last).skip(1) {
            let (value, tail) = rest.split_once(*separator)?;
            out.push_str(value);
            out.push_str(parts[index]);
            rest = tail;
        }
        out.push_str(rest);
        out.push_str(parts[last]);
        Some(out)
    }
}

fn render(text: &str, language: u8) -> String {
    if language == ZH_CN || text.is_ascii() {
        return text.to_owned();
    }
    if let Some(label) = lookup(text, language) {
        return label.to_owned();
    }
    if let Some(message) = TEMPLATES
        .iter()
        .find_map(|template| template.render(text, language))
    {
        return message;
    }
    if let Some((head, tail)) = text.split_once(" · ") {
        let left = lookup(head, language);
        let right = lookup(tail, language);
        if left.is_some() || right.is_some() {
            return format!("{} · {}", left.unwrap_or(head), right.unwrap_or(tail));
        }
    }
    text.to_owned()
}

/// Only for messages composed by FlashNote. Use tr for standalone UI labels.
pub fn message(text: &str) -> String {
    render(text, ACTIVE.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_is_complete_and_parameters_are_preserved() {
        let variable = regex::Regex::new(r"\{[^{}\n]*\}").unwrap();
        let placeholders = |s: &str| {
            variable
                .find_iter(s)
                .map(|v| v.as_str().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            LABELS.len(),
            include_str!("../../../src/locales.tsv").lines().count()
        );
        for (key, texts) in LABELS.iter() {
            assert!(!key.is_empty());
            for value in texts {
                assert!(!value.is_empty(), "{key}");
                assert_eq!(placeholders(key), placeholders(value), "{key}");
            }
        }
    }
    #[test]
    fn locale_messages_keep_user_text_and_paths() {
        assert_eq!(render("设置", ZH_TW), "設定");
        assert_eq!(render("设置", EN), "Settings");
        assert_eq!(render("设置", ZH_CN), "设置");
        assert_eq!(
            render(r"已另存为 F:\笔记\设置.txt", EN),
            r"Saved as F:\笔记\设置.txt"
        );
        assert_eq!(
            render(
                "如何处理“保存”中的修改？\n保留的本机草稿将在下次打开时恢复。",
                EN
            ),
            "What should happen to changes in “保存”?\nLocal drafts will be restored the next time you open the file."
        );
        assert_eq!(render("工作笔记与设置", ZH_TW), "工作笔记与设置");
    }
}

/// Standalone helpers may run before the first editor launch.
pub fn init_helper() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: No pointers or parameters. The API returns the current user's LANGID.
    set(language_for(unsafe { GetUserDefaultUILanguage() }));
}
fn language_for(id: u16) -> &'static str {
    match id {
        0x0404 | 0x0c04 | 0x1404 | 0x7c04 => "zh-TW",
        n if n & 0x3ff == 4 => "zh-CN",
        _ => "en",
    }
}
#[test]
fn helper_languages() {
    assert_eq!(language_for(0x0804), "zh-CN");
    assert_eq!(language_for(0x1004), "zh-CN");
    assert_eq!(language_for(0x0404), "zh-TW");
    assert_eq!(language_for(0x0c04), "zh-TW");
    assert_eq!(language_for(0x0409), "en");
    assert_eq!(language_for(0x0411), "en");
}
