//! Commands are pure text edits. Only the view commits an edit into the undo stack.
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::{cmp::Ordering, collections::HashSet, ops::Range};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub use crate::syntax::{LANGUAGES, language};

pub fn title(s: &str) -> String {
    let first = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    first
        .trim_start_matches('#')
        .trim()
        .chars()
        .take(42)
        .collect()
}

pub fn line_region(s: &str, mut r: Range<usize>) -> Range<usize> {
    if !r.is_empty() && s[..r.end].ends_with('\n') {
        r.end -= 1;
    }
    let start = s[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let end = s[r.end..].find('\n').map_or(s.len(), |i| r.end + i);
    start..end
}

fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while !a.is_empty() && !b.is_empty() {
        if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
            let (x, y) = (
                a.iter().take_while(|b| b.is_ascii_digit()).count(),
                b.iter().take_while(|b| b.is_ascii_digit()).count(),
            );
            let (mut p, mut q) = (&a[..x], &b[..y]);
            while p.first() == Some(&b'0') {
                p = &p[1..];
            }
            while q.first() == Some(&b'0') {
                q = &q[1..];
            }
            let ord = p.len().cmp(&q.len()).then_with(|| p.cmp(q));
            if !ord.is_eq() {
                return ord;
            }
            a = &a[x..];
            b = &b[y..];
        } else {
            let ord = a[0].cmp(&b[0]);
            if !ord.is_eq() {
                return ord;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    Up,
    Down,
    Duplicate,
    Delete,
    Indent,
    Outdent,
    Comment,
    Sort,
    Desc,
    Natural,
    Numeric,
    Column(usize),
    Unique,
    Trim,
    Upper,
    Lower,
    Join,
    Split,
    Number,
    Align,
    Tabify,
    Untabify,
    Url,
    Unurl,
    Base64,
    Unbase64,
    Pretty,
    Minify,
    Now,
    Bold,
    Italic,
    Heading,
    Quote,
    Task,
    Strike,
    Link,
}
fn tab_stops(s: &str, range: Range<usize>, size: usize, expand: bool) -> String {
    let before = s[..range.start].rsplit('\n').next().unwrap_or_default();
    let mut column = before.chars().fold(0usize, |col, ch| {
        col + if ch == '\t' {
            size - col % size
        } else {
            ch.width().unwrap_or(0)
        }
    });
    let mut out = String::with_capacity(range.len());
    let mut spaces = 0;
    for ch in s[range].chars() {
        if !expand && ch == ' ' {
            spaces += 1;
            column += 1;
            if column.is_multiple_of(size) {
                out.push(if spaces > 1 { '\t' } else { ' ' });
                spaces = 0;
            }
            continue;
        }
        out.extend(std::iter::repeat_n(' ', spaces));
        spaces = 0;
        match ch {
            '\t' => {
                let gap = size - column % size;
                if expand {
                    out.extend(std::iter::repeat_n(' ', gap))
                } else {
                    out.push('\t')
                }
                column += gap;
            }
            '\n' => {
                out.push(ch);
                column = 0;
            }
            _ => {
                out.push(ch);
                column += ch.width().unwrap_or(0);
            }
        }
    }
    out.extend(std::iter::repeat_n(' ', spaces));
    out
}
pub fn transform(
    s: &str,
    selection: Range<usize>,
    t: Transform,
    lang: &str,
    width: usize,
) -> Result<(Range<usize>, String)> {
    use Transform::*;
    let width = width.clamp(1, 16);
    let pad = " ".repeat(width);
    let mut range = match t {
        Up | Down | Duplicate | Delete | Indent | Outdent | Comment | Heading | Quote | Task
        | Number => line_region(s, selection),
        Now | Bold | Italic | Strike | Link => selection,
        _ if selection.is_empty() => 0..s.len(),
        _ => selection,
    };
    let v = &s[range.clone()];
    let mut lines: Vec<_> = v.split('\n').collect();
    let keep = v.ends_with('\n');
    if keep {
        lines.pop();
    }
    let prefix = match lang {
        "python" | "toml" | "yaml" | "bash" | "powershell" => "#",
        "sql" | "lua" => "--",
        "reg" | "ini" => ";",
        "bat" => "REM",
        _ => "//",
    };
    let map = |f: &dyn Fn(&str) -> String| {
        lines.iter().map(|l| f(l)).collect::<Vec<_>>().join("\n") + if keep { "\n" } else { "" }
    };
    let result = match t {
        Up if range.start != 0 => {
            let p = range.start - 1;
            range.start = s[..p].rfind('\n').map_or(0, |i| i + 1);
            format!("{v}\n{}", &s[range.start..p])
        }
        Down if range.end != s.len() => {
            let q = range.end + 1;
            range.end = s[q..].find('\n').map_or(s.len(), |i| q + i);
            format!("{}\n{v}", &s[q..range.end])
        }
        Up | Down => v.to_string(),
        Duplicate => format!("{v}\n{v}"),
        Delete => {
            if range.end < s.len() {
                range.end += 1;
            } else if range.start > 0 {
                range.start -= 1;
            }
            String::new()
        }
        Indent => map(&|s| format!("{pad}{s}")),
        Outdent => map(&|s| {
            if let Some(s) = s.strip_prefix('\t') {
                s.to_owned()
            } else {
                s[s.bytes().take(width).take_while(|c| *c == 32).count()..].into()
            }
        }),
        Comment => {
            let remove = lines
                .iter()
                .all(|s| s.trim().is_empty() || s.trim_start().starts_with(prefix));
            map(&|s| {
                if s.trim().is_empty() {
                    return s.into();
                }
                let r = s.trim_start();
                let space = &s[..s.len() - r.len()];
                if remove {
                    let r = r.strip_prefix(prefix).unwrap_or(r);
                    format!("{}{}", space, r.strip_prefix(' ').unwrap_or(r))
                } else {
                    format!("{space}{prefix} {r}")
                }
            })
        }
        Align => {
            let mut sizes = Vec::new();
            for l in &lines {
                for (i, v) in l.split_whitespace().enumerate() {
                    if i == sizes.len() {
                        sizes.push(0);
                    }
                    sizes[i] = sizes[i].max(v.width());
                }
            }
            map(&|s| {
                s.split_whitespace()
                    .enumerate()
                    .map(|(i, v)| format!("{v}{}", " ".repeat(sizes[i] - v.width())))
                    .collect::<Vec<_>>()
                    .join("  ")
                    .trim_end()
                    .to_string()
            })
        }
        Sort | Desc | Natural | Numeric | Column(_) | Unique => {
            match t {
                Sort => lines.sort(),
                Desc => lines.sort_by(|a, b| b.cmp(a)),
                Natural => lines.sort_by(|a, b| natural(a, b)),
                Numeric => lines.sort_by(|a, b| {
                    a.trim()
                        .parse::<f64>()
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b.trim().parse().unwrap_or(f64::INFINITY))
                }),
                Column(col) => lines.sort_by_cached_key(|l| {
                    l.chars().skip(col.saturating_sub(1)).collect::<String>()
                }),
                Unique => {
                    let mut seen = HashSet::new();
                    lines.retain(|s| seen.insert(*s));
                }
                _ => unreachable!(),
            }
            lines.join("\n") + if keep { "\n" } else { "" }
        }
        Trim => map(&|s| s.trim_end().into()),
        Upper => v.to_uppercase(),
        Lower => v.to_lowercase(),
        Join => {
            lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ")
                + if keep { "\n" } else { "" }
        }
        Split => v.split_whitespace().collect::<Vec<_>>().join("\n"),
        Number => {
            lines
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{}. {l}", i + 1))
                .collect::<Vec<_>>()
                .join("\n")
                + if keep { "\n" } else { "" }
        }
        Tabify | Untabify => tab_stops(s, range.clone(), width, t == Untabify),
        Url => utf8_percent_encode(v, NON_ALPHANUMERIC).to_string(),
        Unurl => percent_decode_str(v).decode_utf8()?.into_owned(),
        Base64 => STANDARD.encode(v),
        Unbase64 => String::from_utf8(STANDARD.decode(v.trim())?)?,
        Pretty => {
            if matches!(lang, "svg" | "xml") {
                crate::svg::format_xml(v, width, false)?
            } else {
                serde_json::to_string_pretty(&serde_json::from_str::<serde_json::Value>(v)?)?
            }
        }
        Minify => {
            if matches!(lang, "svg" | "xml") {
                crate::svg::format_xml(v, width, true)?
            } else {
                serde_json::to_string(&serde_json::from_str::<serde_json::Value>(v)?)?
            }
        }
        Now => chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        Bold => format!("**{v}**"),
        Italic => format!("*{v}*"),
        Strike => format!("~~{v}~~"),
        Link => format!("[{v}](https://)"),
        Heading => map(&|s| format!("## {s}")),
        Quote => map(&|s| format!("> {s}")),
        Task => map(&|s| format!("- [ ] {s}")),
    };
    Ok((range, result))
}

#[derive(Default, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Options {
    pub case: bool,
    pub regex: bool,
    pub word: bool,
    pub pcre: bool,
    pub selection: bool,
}
pub struct Pattern {
    pub(crate) std: Option<Regex>,
    pub(crate) pcre: Option<pcre2::bytes::Regex>,
    pub(crate) literal: bool,
}
impl Pattern {
    pub fn new(q: &str, opts: Options) -> Result<Self> {
        if q.is_empty() {
            bail!("请输入查找内容");
        }
        let mut source = if opts.regex {
            q.to_owned()
        } else {
            regex::escape(q)
        };
        if opts.word {
            source = format!(r"\b(?:{source})\b");
        }
        if opts.pcre && opts.regex {
            let pat = pcre2::bytes::RegexBuilder::new()
                .utf(true)
                .ucp(true)
                .multi_line(true)
                .caseless(!opts.case)
                .build(&format!("(*LIMIT_MATCH=500000)(*LIMIT_DEPTH=500){source}"))?;
            Ok(Self {
                std: None,
                pcre: Some(pat),
                literal: false,
            })
        } else {
            let pat = RegexBuilder::new(&source)
                .multi_line(true)
                .case_insensitive(!opts.case)
                .build()
                .context("表达式无效，环视或反向引用请启用 PCRE2")?;
            Ok(Self {
                std: Some(pat),
                pcre: None,
                literal: !opts.regex,
            })
        }
    }
    pub fn hits(&self, s: &str, limit: usize) -> Result<Vec<Range<usize>>> {
        if let Some(re) = &self.std {
            return Ok(re.find_iter(s).take(limit).map(|m| m.range()).collect());
        }
        self.pcre
            .as_ref()
            .unwrap()
            .find_iter(s.as_bytes())
            .take(limit)
            .map(|m| {
                let m = m?;
                let r = m.start()..m.end();
                if s.get(r.clone()).is_none() {
                    bail!("匹配切断了字符");
                }
                Ok(r)
            })
            .collect()
    }
    pub fn replace(&self, s: &str, replacement: &str, limit: usize) -> Result<String> {
        if let Some(re) = &self.std {
            return Ok(if self.literal {
                re.replacen(s, limit, regex::NoExpand(replacement))
            } else {
                re.replacen(s, limit, replacement)
            }
            .into_owned());
        }
        let mut result = String::new();
        let mut last = 0;
        let references = Regex::new(r"\$(?:\{(\w+)\}|(\d+)|(\$))")?;
        for cap in self
            .pcre
            .as_ref()
            .unwrap()
            .captures_iter(s.as_bytes())
            .take(if limit == 0 { usize::MAX } else { limit })
        {
            let cap = cap?;
            let m = cap.get(0).unwrap();
            result.push_str(s.get(last..m.start()).context("匹配切断字符")?);
            result.push_str(
                &references.replace_all(replacement, |r: &regex::Captures<'_>| {
                    if r.get(3).is_some() {
                        return "$".to_owned();
                    }
                    let name = r.get(1).or(r.get(2)).unwrap().as_str();
                    name.parse::<usize>()
                        .map_or_else(|_| cap.name(name), |i| cap.get(i))
                        .map_or_else(String::new, |v| {
                            String::from_utf8_lossy(v.as_bytes()).into_owned()
                        })
                }),
            );
            last = m.end();
        }
        result.push_str(s.get(last..).context("匹配切断字符")?);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tools_preserve_unicode_and_align_columns() {
        use Transform::*;
        let apply = |s: &str, t| transform(s, 0..s.len(), t, "plain", 4).unwrap().1;
        assert_eq!(apply("汉语 1\nabc 22", Align), "汉语  1\nabc   22");
        let spaced = "A   B\n中  文\n1234    56";
        let tabs = "A\tB\n中\t文\n1234\t56";
        assert_eq!(apply(tabs, Untabify), spaced);
        assert_eq!(apply(spaced, Tabify), tabs);
        assert_eq!(
            transform("测\tX", 3..4, Untabify, "plain", 4).unwrap().1,
            "  "
        );
        for (forward, back) in [(Url, Unurl), (Base64, Unbase64)] {
            assert_eq!(
                apply(&apply("汉语/💡 + ?\n", forward), back),
                "汉语/💡 + ?\n"
            );
        }
        assert_eq!(apply("9\n10\n-2\n", Numeric), "-2\n9\n10\n");
        assert_eq!(apply("A3\nC1\nB2", Column(2)), "C1\nB2\nA3");
        assert_eq!(apply("甲\n乙\n甲\n", Unique), "甲\n乙\n");
        assert_eq!(apply(" A \n B \n", Trim), " A\n B\n");
        assert_eq!(apply("甲\n乙", Number), "1. 甲\n2. 乙");
        assert_eq!(apply(" a b c", Split), "a\nb\nc");
        assert_eq!(apply("a\n  b\nc", Join), "a b c");
        assert_eq!(apply(" aB\n", Upper), " AB\n");
        assert_eq!(apply(" aB\n", Lower), " ab\n");
        assert_eq!(apply(&apply("{\"键\":1}", Pretty), Minify), "{\"键\":1}");
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><rect width=\"5\" height=\"5\"/></svg>";
        let (r, pretty_svg) = transform(svg, 0..svg.len(), Pretty, "svg", 2).unwrap();
        assert_eq!(r, 0..svg.len());
        assert!(pretty_svg.contains("\n  <rect"));
        let (_, mini_svg) = transform(&pretty_svg, 0..pretty_svg.len(), Minify, "svg", 2).unwrap();
        assert!(!mini_svg.contains('\n'));
    }
    #[test]
    fn edits() {
        let edit = |s: &str, r, t| {
            let (r, repl) = transform(s, r, t, "rust", 4).unwrap();
            let mut s = s.to_owned();
            s.replace_range(r, &repl);
            s
        };
        assert_eq!(edit("你\n好\n吗", 4..4, Transform::Up), "好\n你\n吗");
        assert_eq!(
            edit("a10\na2\na100\n", 0..0, Transform::Natural),
            "a2\na10\na100\n"
        );
        assert_eq!(
            edit("你好\n世界", 0..7, Transform::Comment),
            "// 你好\n世界"
        );
        assert_eq!(edit("abc\n你", 4..4, Transform::Delete), "abc");
    }
    #[test]
    fn captures() {
        let opts = Options {
            pcre: true,
            regex: true,
            ..Default::default()
        };
        let p = Pattern::new(r"(?<=甲)(.)\1", opts).unwrap();
        assert_eq!(p.hits("甲乙乙", 10).unwrap(), vec![3..9]);
        assert_eq!(p.replace("甲乙乙", "[$1]", 0).unwrap(), "甲[乙]");
        let p = Pattern::new("a", Options::default()).unwrap();
        assert_eq!(p.replace("A", "$1", 0).unwrap(), "$1");
    }
}
