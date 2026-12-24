use anyhow::{Result, anyhow, ensure};
use quick_xml::{Reader, events::Event};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EtagKind {
    Strong,
    Weak,
    Unquoted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DavResource {
    pub relative_path: String,
    pub is_collection: bool,
    pub etag: Option<String>,
    pub etag_kind: Option<EtagKind>,
    pub last_modified: Option<String>,
    pub content_length: Option<u64>,
}

const MAX_RESOURCES: usize = 50_000;

fn local_name(raw: &[u8]) -> &[u8] {
    match raw.iter().rposition(|&b| b == b':') {
        Some(pos) => &raw[pos + 1..],
        None => raw,
    }
}

pub fn parse_http_status(raw: &str) -> Option<u16> {
    let mut parts = raw.split_whitespace();
    let proto = parts.next()?;
    if !proto.to_ascii_uppercase().starts_with("HTTP/") {
        return None;
    }
    let code = parts.next()?.parse::<u16>().ok()?;
    (100..=599).contains(&code).then_some(code)
}

pub fn normalize_etag(raw: &str) -> Option<(String, EtagKind)> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 4096 || s.chars().any(char::is_control) {
        return None;
    }
    if let Some(rest) = s.strip_prefix("W/").or_else(|| s.strip_prefix("w/")) {
        let rest = rest.trim();
        if rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2 {
            return Some((format!("W/{rest}"), EtagKind::Weak));
        }
        return None;
    }
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        return Some((s.to_owned(), EtagKind::Strong));
    }
    Some((s.to_owned(), EtagKind::Unquoted))
}

pub fn percent_decode(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            ensure!(i + 2 < bytes.len(), "WebDAV 路径编码无效");
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .ok_or_else(|| anyhow!("WebDAV 路径编码无效"))?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .ok_or_else(|| anyhow!("WebDAV 路径编码无效"))?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| anyhow!("WebDAV 路径不是有效 UTF-8"))
}

fn relative_from_href(href: &str, base_path_decoded: &str) -> Option<Result<String>> {
    let trimmed = href.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_part = if let Some(idx) = trimmed.find("://") {
        let after = &trimmed[idx + 3..];
        let slash = after.find('/')?;
        let raw = &after[slash..];
        raw.split(['?', '#']).next().unwrap_or(raw)
    } else {
        trimmed.split(['?', '#']).next().unwrap_or(trimmed)
    };
    let decoded = match percent_decode(path_part) {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    if decoded.chars().any(char::is_control) {
        return Some(Err(anyhow!("远端路径包含控制字符")));
    }
    let norm_decoded = decoded.replace('\\', "/");
    let base_trimmed = base_path_decoded.trim_end_matches('/');
    let rel = if base_trimmed.is_empty() {
        norm_decoded.trim_start_matches('/')
    } else if let Some(rest) = norm_decoded.strip_prefix(base_trimmed) {
        if rest.is_empty() || rest == "/" {
            return None; // directory itself
        }
        match rest.strip_prefix('/') {
            Some(r) => r,
            None => return None, // sibling sharing a prefix (e.g. /dav2 vs /dav)
        }
    } else {
        return None;
    };
    let rel = rel.trim_end_matches('/');
    if rel.is_empty() {
        return None;
    }
    if rel.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return Some(Err(anyhow!("远端路径包含非法层级")));
    }
    Some(Ok(rel.to_owned()))
}

#[derive(Default)]
struct ResponseAcc {
    href: String,
    top_status: Option<u16>,
    prop_status: Option<u16>,
    cur_etag: Option<String>,
    cur_last_mod: Option<String>,
    cur_length: Option<u64>,
    cur_collection: bool,
    best_etag: Option<String>,
    best_last_mod: Option<String>,
    best_length: Option<u64>,
    best_collection: bool,
}

impl ResponseAcc {
    fn finish_propstat(&mut self) {
        let ok = self
            .prop_status
            .is_some_and(|code| (200..300).contains(&code));
        if ok {
            if self.best_etag.is_none() && self.cur_etag.is_some() {
                self.best_etag = self.cur_etag.take();
            }
            if self.best_last_mod.is_none() && self.cur_last_mod.is_some() {
                self.best_last_mod = self.cur_last_mod.take();
            }
            if self.best_length.is_none() && self.cur_length.is_some() {
                self.best_length = self.cur_length.take();
            }
            if self.cur_collection {
                self.best_collection = true;
            }
        }
        self.prop_status = None;
        self.cur_etag = None;
        self.cur_last_mod = None;
        self.cur_length = None;
        self.cur_collection = false;
    }
}

pub fn parse_multistatus(xml: &[u8], request_url: &Url) -> Result<Vec<DavResource>> {
    let base_decoded = percent_decode(request_url.path())?;
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut in_response = false;
    let mut in_propstat = false;
    let mut in_prop = false;
    let mut in_resourcetype = false;
    let mut cur_field: u8 = 0; // 1=href, 2=status, 3=getetag, 4=getlastmodified, 5=getcontentlength
    let mut text_acc = String::new();
    let mut acc = ResponseAcc::default();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name.eq_ignore_ascii_case(b"response") {
                    in_response = true;
                    acc = ResponseAcc::default();
                } else if in_response && name.eq_ignore_ascii_case(b"propstat") {
                    in_propstat = true;
                    acc.prop_status = None;
                } else if in_propstat && name.eq_ignore_ascii_case(b"prop") {
                    in_prop = true;
                } else if in_prop && name.eq_ignore_ascii_case(b"resourcetype") {
                    in_resourcetype = true;
                } else if in_resourcetype && name.eq_ignore_ascii_case(b"collection") {
                    acc.cur_collection = true;
                } else if in_response && !in_propstat && name.eq_ignore_ascii_case(b"href") {
                    cur_field = 1;
                    text_acc.clear();
                } else if in_response && !in_prop && name.eq_ignore_ascii_case(b"status") {
                    cur_field = 2;
                    text_acc.clear();
                } else if in_prop && name.eq_ignore_ascii_case(b"getetag") {
                    cur_field = 3;
                    text_acc.clear();
                } else if in_prop && name.eq_ignore_ascii_case(b"getlastmodified") {
                    cur_field = 4;
                    text_acc.clear();
                } else if in_prop && name.eq_ignore_ascii_case(b"getcontentlength") {
                    cur_field = 5;
                    text_acc.clear();
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if in_resourcetype && name.eq_ignore_ascii_case(b"collection") {
                    acc.cur_collection = true;
                }
            }
            Ok(Event::Text(e)) => {
                if cur_field != 0 {
                    let s = e.decode().map_err(|_| anyhow!("WebDAV XML 编码无效"))?;
                    text_acc.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if cur_field != 0 {
                    if let Some(ch) = e.resolve_char_ref().ok().flatten() {
                        text_acc.push(ch);
                    } else {
                        match e.as_ref() {
                            b"amp" => text_acc.push('&'),
                            b"lt" => text_acc.push('<'),
                            b"gt" => text_acc.push('>'),
                            b"quot" => text_acc.push('"'),
                            b"apos" => text_acc.push('\''),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if cur_field != 0 {
                    let s = e.decode().map_err(|_| anyhow!("WebDAV XML 编码无效"))?;
                    text_acc.push_str(&s);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if cur_field != 0 {
                    match cur_field {
                        1 if name.eq_ignore_ascii_case(b"href") => {
                            acc.href = std::mem::take(&mut text_acc);
                            cur_field = 0;
                        }
                        2 if name.eq_ignore_ascii_case(b"status") => {
                            let code = parse_http_status(&text_acc);
                            if in_propstat {
                                acc.prop_status = code;
                            } else {
                                acc.top_status = code;
                            }
                            text_acc.clear();
                            cur_field = 0;
                        }
                        3 if name.eq_ignore_ascii_case(b"getetag") => {
                            let val = text_acc.trim();
                            if !val.is_empty() {
                                acc.cur_etag = Some(val.to_owned());
                            }
                            text_acc.clear();
                            cur_field = 0;
                        }
                        4 if name.eq_ignore_ascii_case(b"getlastmodified") => {
                            let val = text_acc.trim();
                            if !val.is_empty() {
                                acc.cur_last_mod = Some(val.to_owned());
                            }
                            text_acc.clear();
                            cur_field = 0;
                        }
                        5 if name.eq_ignore_ascii_case(b"getcontentlength") => {
                            acc.cur_length = text_acc.trim().parse::<u64>().ok();
                            text_acc.clear();
                            cur_field = 0;
                        }
                        _ => {}
                    }
                }
                if name.eq_ignore_ascii_case(b"resourcetype") {
                    in_resourcetype = false;
                } else if name.eq_ignore_ascii_case(b"prop") {
                    in_prop = false;
                } else if name.eq_ignore_ascii_case(b"propstat") {
                    acc.finish_propstat();
                    in_propstat = false;
                } else if name.eq_ignore_ascii_case(b"response") {
                    in_response = false;
                    let top_ok = acc
                        .top_status
                        .is_none_or(|code| (200..300).contains(&code));
                    if top_ok && let Some(rel) = relative_from_href(&acc.href, &base_decoded) {
                        let rel = rel?;
                        let is_collection =
                            acc.best_collection || acc.href.trim_end().ends_with('/');
                        let (etag, etag_kind) = acc
                            .best_etag
                            .as_deref()
                            .and_then(normalize_etag)
                            .map(|(v, k)| (Some(v), Some(k)))
                            .unwrap_or((None, None));
                        out.push(DavResource {
                            relative_path: rel,
                            is_collection,
                            etag,
                            etag_kind,
                            last_modified: acc.best_last_mod.take(),
                            content_length: acc.best_length.take(),
                        });
                        ensure!(out.len() <= MAX_RESOURCES, "远端文件数量超出上限");
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return Err(anyhow!("WebDAV 目录格式错误")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http1_and_http2_status_lines() {
        assert_eq!(parse_http_status("HTTP/1.1 200 OK"), Some(200));
        assert_eq!(parse_http_status("HTTP/2 200"), Some(200));
        assert_eq!(parse_http_status("HTTP/2 404"), Some(404));
        assert_eq!(parse_http_status("HTTP/1.0 207 Multi-Status"), Some(207));
        assert_eq!(parse_http_status("invalid"), None);
    }

    #[test]
    fn parses_multistatus_across_dialects_namespaces_and_encodings() {
        let base = Url::parse("https://dav.example.org/dav/FlashNote/").unwrap();
        let xml = br#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:lp1="http://example.org/ns">
  <d:response>
    <d:href>/dav/FlashNote/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
      <d:status>HTTP/2 200</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/FlashNote/%E5%91%A8%E6%8A%A5.md</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>&quot;abc123&quot;</d:getetag>
        <d:getlastmodified>Thu, 24 Dec 2026 08:00:00 GMT</d:getlastmodified>
        <d:getcontentlength>42</d:getcontentlength>
      </d:prop>
      <d:status>HTTP/2 200</d:status>
    </d:propstat>
    <d:propstat>
      <d:prop><lp1:missing/></d:prop>
      <d:status>HTTP/2 404</d:status>
    </d:propstat>
  </d:response>
  <response xmlns="DAV:">
    <href>https://dav.example.org/dav/FlashNote/assets/pic%201.bmp</href>
    <propstat>
      <prop>
        <getetag>W/"weak-tag"</getetag>
        <getcontentlength>1024</getcontentlength>
      </prop>
      <status>HTTP/1.1 200 OK</status>
    </propstat>
  </response>
  <D:response xmlns:D="DAV:">
    <D:href>/dav/FlashNote/subdir</D:href>
    <D:propstat>
      <D:prop><D:resourcetype><D:collection></D:collection></D:resourcetype></D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <d:response>
    <d:href>/dav/FlashNote2/should-ignore.md</d:href>
    <d:propstat>
      <d:prop><d:getetag>"nope"</d:getetag></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

        let items = parse_multistatus(xml, &base).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].relative_path, "周报.md");
        assert!(!items[0].is_collection);
        assert_eq!(items[0].etag.as_deref(), Some("\"abc123\""));
        assert_eq!(items[0].etag_kind, Some(EtagKind::Strong));
        assert_eq!(items[0].content_length, Some(42));
        assert_eq!(items[1].relative_path, "assets/pic 1.bmp");
        assert_eq!(items[1].etag.as_deref(), Some("W/\"weak-tag\""));
        assert_eq!(items[1].etag_kind, Some(EtagKind::Weak));
        assert_eq!(items[2].relative_path, "subdir");
        assert!(items[2].is_collection);
    }

    #[test]
    fn rejects_parent_traversal_and_malformed_xml() {
        let base = Url::parse("https://dav.example.org/dav/").unwrap();
        let bad = br#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/../secret.txt</d:href></d:response></d:multistatus>"#;
        assert!(parse_multistatus(bad, &base).is_err());
        assert!(parse_multistatus(b"<broken", &base).is_err());
    }
}
