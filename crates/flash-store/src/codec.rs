use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, fmt, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
    Gbk,
    Gb18030,
    Big5,
    ShiftJis,
    Windows1252,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Eol {
    Lf,
    #[default]
    CrLf,
    Cr,
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Format {
    pub encoding: Encoding,
    pub bom: bool,
    pub eol: Eol,
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Gbk => "GBK",
            Self::Gb18030 => "GB18030",
            Self::Big5 => "Big5",
            Self::ShiftJis => "Shift_JIS",
            Self::Windows1252 => "Windows-1252",
        })
    }
}

impl fmt::Display for Eol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
            Self::Cr => "CR",
            Self::Mixed => "混合",
        })
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{} · {}",
            self.encoding,
            if self.bom { " BOM" } else { "" },
            self.eol
        )
    }
}

impl Encoding {
    pub const ALL: [Self; 8] = [
        Self::Utf8,
        Self::Utf16Le,
        Self::Utf16Be,
        Self::Gbk,
        Self::Gb18030,
        Self::Big5,
        Self::ShiftJis,
        Self::Windows1252,
    ];

    pub fn marker(self) -> &'static [u8] {
        match self {
            Self::Utf8 => b"\xef\xbb\xbf",
            Self::Utf16Le => b"\xff\xfe",
            Self::Utf16Be => b"\xfe\xff",
            _ => &[],
        }
    }

    pub fn codec(self) -> &'static encoding_rs::Encoding {
        match self {
            Self::Utf8 => encoding_rs::UTF_8,
            Self::Utf16Le => encoding_rs::UTF_16LE,
            Self::Utf16Be => encoding_rs::UTF_16BE,
            Self::Gbk => encoding_rs::GBK,
            Self::Gb18030 => encoding_rs::GB18030,
            Self::Big5 => encoding_rs::BIG5,
            Self::ShiftJis => encoding_rs::SHIFT_JIS,
            Self::Windows1252 => encoding_rs::WINDOWS_1252,
        }
    }

    /// Best effort guess for BOM-less text. An explicit user selection always wins.
    pub fn detect(bytes: &[u8]) -> Self {
        if let Some(enc) = bom(bytes) {
            return enc;
        }
        if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
            let sample = &bytes[..bytes.len().min(16384)];
            let mut zeros = [0; 2];
            for (i, b) in sample.iter().enumerate() {
                if *b == 0 {
                    zeros[i % 2] += 1;
                }
            }
            if zeros[1] * 4 >= sample.len() && zeros[0] == 0 {
                return Self::Utf16Le;
            }
            if zeros[0] * 4 >= sample.len() && zeros[1] == 0 {
                return Self::Utf16Be;
            }
        }
        if std::str::from_utf8(bytes).is_ok() {
            return Self::Utf8;
        }

        let mut detector = chardetng::EncodingDetector::new();
        let n = bytes.len().min(65536);
        detector.feed(&bytes[..n], n == bytes.len());
        let guess = detector.guess(Some(b"cn"), false);
        let decode_ok = |e: Self| {
            e.codec()
                .decode_without_bom_handling_and_without_replacement(bytes)
                .is_some()
        };
        let four = bytes[..n]
            .windows(4)
            .any(|s| matches!(s, [0x81..=0xfe, b'0'..=b'9', 0x81..=0xfe, b'0'..=b'9']));
        if four && decode_ok(Self::Gb18030) {
            return Self::Gb18030;
        }
        for e in [Self::Big5, Self::ShiftJis, Self::Windows1252] {
            if guess == e.codec() && decode_ok(e) {
                return e;
            }
        }
        // Encoding guesses for short CJK snippets are inherently ambiguous.
        if decode_ok(Self::Gbk) {
            return Self::Gbk;
        }
        Self::Windows1252
    }
}

pub(crate) fn bom(bytes: &[u8]) -> Option<Encoding> {
    [Encoding::Utf8, Encoding::Utf16Le, Encoding::Utf16Be]
        .into_iter()
        .find(|e| bytes.starts_with(e.marker()))
}

/// Lets callers distinguish an unreadable byte sequence from a filesystem error.
#[derive(Debug)]
pub struct DecodeError(Encoding);
impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} 解码失败，请手选正确编码重新打开", self.0)
    }
}

pub(crate) fn raw_text(data: &[u8], format: Format) -> Result<Cow<'_, str>> {
    let body = if format.bom {
        data.strip_prefix(format.encoding.marker())
            .context("文件标记与所选编码不符")?
    } else {
        data
    };
    format
        .encoding
        .codec()
        .decode_without_bom_handling_and_without_replacement(body)
        .with_context(|| DecodeError(format.encoding))
}

fn ends(data: &str) -> impl Iterator<Item = Eol> + '_ {
    let mut iter = data.as_bytes().iter().copied().peekable();
    std::iter::from_fn(move || {
        while let Some(b) = iter.next() {
            match b {
                b'\r' if iter.next_if_eq(&b'\n').is_some() => return Some(Eol::CrLf),
                b'\r' => return Some(Eol::Cr),
                b'\n' => return Some(Eol::Lf),
                _ => {}
            }
        }
        None
    })
}

/// Classify line endings while copying CR-delimited spans into the editor.
/// The common LF-only case retains the original allocation, including text
/// that was decoded from another encoding.
fn normalize_lines(text: Cow<'_, str>) -> (Cow<'_, str>, Eol) {
    let mut parts = text.split('\r');
    let first = parts.next().unwrap_or_default();
    let mut lf = first.contains('\n');
    if first.len() == text.len() {
        return (text, if lf { Eol::Lf } else { Eol::default() });
    }
    let mut output = String::with_capacity(text.len());
    output.push_str(first);
    let mut crlf = false;
    let mut cr = false;
    for part in parts {
        output.push('\n');
        let body = if let Some(rest) = part.strip_prefix('\n') {
            crlf = true;
            rest
        } else {
            cr = true;
            part
        };
        lf = lf || body.contains('\n');
        output.push_str(body);
    }
    let eol = match (crlf, cr, lf) {
        (true, false, false) => Eol::CrLf,
        (false, true, false) => Eol::Cr,
        _ => Eol::Mixed,
    };
    (Cow::Owned(output), eol)
}

pub fn normalize(text: &str) -> Cow<'_, str> {
    normalize_lines(Cow::Borrowed(text)).0
}

/// Decode to the editor's LF-only representation without replacement characters.
pub fn decode(bytes: &[u8], hint: Option<Encoding>) -> Result<(String, Format)> {
    let encoding = hint.unwrap_or_else(|| Encoding::detect(bytes));
    let mut format = Format {
        encoding,
        bom: bom(bytes) == Some(encoding),
        ..Default::default()
    };
    let (text, eol) = normalize_lines(raw_text(bytes, format)?);
    format.eol = eol;
    Ok((text.into_owned(), format))
}

fn mixed(normalized: &str, old_raw: &str) -> String {
    let old = normalize(old_raw);
    if normalized == old {
        return old_raw.to_owned();
    }
    let markers = ends(old_raw).collect::<Vec<_>>();
    let mut counts = [0usize; 3];
    for &end in &markers {
        counts[end as usize] += 1;
    }
    let prevailing = [Eol::Lf, Eol::CrLf, Eol::Cr]
        .into_iter()
        .max_by_key(|e| counts[*e as usize])
        .unwrap_or_default();
    let n = normalized.bytes().filter(|&b| b == b'\n').count();
    let mut out_end = vec![prevailing; n];

    // Keep separators attached to surviving lines, even after insertions and deletions.
    // Also pair corresponding changed lines within each replacement block.
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(100))
        .diff_lines(old.as_ref(), normalized);
    for op in diff.ops() {
        for (before, after) in op.old_range().zip(op.new_range()) {
            if let (Some(&was), Some(now)) = (markers.get(before), out_end.get_mut(after)) {
                *now = was;
            }
        }
    }
    let mut result = String::with_capacity(normalized.len() + n);
    let mut lines = normalized.split('\n');
    result.push_str(lines.next().unwrap_or_default());
    for (line, end) in lines.zip(out_end) {
        result.push_str(match end {
            Eol::Lf => "\n",
            Eol::Cr => "\r",
            _ => "\r\n",
        });
        result.push_str(line);
    }
    result
}

fn encode_raw(text: &str, format: Format) -> Result<Vec<u8>> {
    let enc = format.encoding;
    ensure!(
        !format.bom || !enc.marker().is_empty(),
        "{} 不支持 BOM，请关闭 BOM 后重试",
        enc
    );
    let mut output = Vec::with_capacity(text.len() + 4);
    if format.bom {
        output.extend_from_slice(enc.marker());
    }
    match enc {
        Encoding::Utf8 => output.extend_from_slice(text.as_bytes()),
        Encoding::Utf16Le => output.extend(text.encode_utf16().flat_map(u16::to_le_bytes)),
        Encoding::Utf16Be => output.extend(text.encode_utf16().flat_map(u16::to_be_bytes)),
        _ => {
            let (bytes, _, errors) = enc.codec().encode(text);
            ensure!(
                !errors,
                "当前内容包含 {} 无法表示的字符，请改用 UTF-8 保存",
                enc
            );
            ensure!(
                enc.codec()
                    .decode_without_bom_handling_and_without_replacement(&bytes)
                    .as_deref()
                    == Some(text),
                "{} 转换会改变字符，请改用 UTF-8 保存",
                enc
            );
            output.extend_from_slice(&bytes);
        }
    }
    Ok(output)
}

pub fn encode(text: &str, format: Format) -> Result<Vec<u8>> {
    with_source(text, format, None)
}

pub(crate) fn with_source(
    text: &str,
    format: Format,
    source: Option<(&[u8], Format)>,
) -> Result<Vec<u8>> {
    let input = normalize(text);
    match format.eol {
        Eol::CrLf => encode_raw(&input.replace('\n', "\r\n"), format),
        Eol::Lf => encode_raw(&input, format),
        Eol::Cr => encode_raw(&input.replace('\n', "\r"), format),
        Eol::Mixed if text.contains('\r') => encode_raw(text, format),
        Eol::Mixed => match source {
            Some((bytes, old)) => encode_raw(&mixed(&input, &raw_text(bytes, old)?), format),
            None => encode_raw(text, format),
        },
    }
}
