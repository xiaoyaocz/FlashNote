//! End-to-end multi-dialect WebDAV test fixture. Binds only to a random
//! loopback port with fixed disposable credentials. No external service is used.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use flash_sync::Config;
use tiny_http::{Header, Response, Server};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub(crate) enum Dialect {
    /// Strict RFC 4918: strong ETags, If-Match / If-None-Match, MOVE, Depth: 1.
    #[default]
    StrictRfc,
    /// Jianguoyun-like: weak ETags, ignores conditional headers, Depth: 1 only,
    /// no MOVE, and optional 429 Retry-After throttling.
    Jianguoyun,
    /// Nextcloud / HTTP2-like: HTTP/2 200 status lines, multi-propstat with 404
    /// properties, mixed XML prefixes, same-origin 301 redirect without trailing slash.
    NextcloudHttp2,
    /// Nginx / simple NAS-like: no ETag (uses Last-Modified + Content-Length),
    /// Digest Auth, MKCOL returns 405 on existing dirs.
    NginxNoEtagDigest,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) dialect: Dialect,
    pub(crate) dirs: BTreeSet<String>,
    pub(crate) data: BTreeMap<String, (String, String, Vec<u8>)>, // path -> (etag, last_modified, body)
    version: u64,
    pub(crate) weak: bool,
    pub(crate) ignore_if_none: bool,
    pub(crate) ignore_if_match: bool,
    pub(crate) offline: bool,
    pub(crate) expire_commit: bool,
    pub(crate) corrupt: bool,
    pub(crate) rate_limit_once: usize,
    pub(crate) puts: usize,
    pub(crate) probes: usize,
}

fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

fn decode_url_path(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn ensure_parent_dirs(dirs: &mut BTreeSet<String>, path: &str) {
    let trimmed = path.trim_end_matches('/');
    let mut acc = String::new();
    let parts: Vec<_> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    for p in &parts[..parts.len().saturating_sub(1)] {
        acc.push('/');
        acc.push_str(p);
        dirs.insert(format!("{acc}/"));
    }
}

impl State {
    #[allow(dead_code)]
    pub(crate) fn put_external(&mut self, dir: &str, rel: &str, content: &[u8]) {
        let base = format!("/webdav/{}/", dir.trim_matches('/'));
        let full = format!("{base}{}", rel.trim_start_matches('/'));
        ensure_parent_dirs(&mut self.dirs, &full);
        self.version += 1;
        let etag = format!("\"ext-{}\"", self.version);
        let lm = format!("Thu, 24 Dec 2026 08:00:{:02} GMT", self.version % 60);
        self.data.insert(full, (etag, lm, content.to_vec()));
    }

    #[allow(dead_code)]
    pub(crate) fn delete_external(&mut self, dir: &str, rel: &str) {
        let full = format!(
            "/webdav/{}/{}",
            dir.trim_matches('/'),
            rel.trim_start_matches('/')
        );
        self.data.remove(&full);
    }

    fn handle(
        &mut self,
        request: &mut tiny_http::Request,
    ) -> (u16, Vec<u8>, Vec<(&'static str, String)>) {
        if self.offline {
            return (503, vec![], vec![]);
        }
        if self.rate_limit_once > 0 {
            self.rate_limit_once -= 1;
            return (429, vec![], vec![("Retry-After", "1".to_owned())]);
        }
        let mut body = Vec::new();
        let _ = request.as_reader().read_to_end(&mut body);
        let header = |name: &'static str| {
            request
                .headers()
                .iter()
                .find(|h| h.field.equiv(name))
                .map(|h| h.value.as_str().to_owned())
        };

        // Auth check
        if self.dialect == Dialect::NginxNoEtagDigest {
            let auth = header("Authorization").unwrap_or_default();
            if !auth.starts_with("Digest ") || !auth.contains("username=\"u\"") {
                return (
                    401,
                    vec![],
                    vec![(
                        "WWW-Authenticate",
                        r#"Digest realm="FlashNote", qop="auth", nonce="test-nonce", opaque="op1", algorithm=MD5"#.to_owned(),
                    )],
                );
            }
        } else if header("Authorization").as_deref() != Some("Basic dTpw") {
            return (401, vec![], vec![]);
        }

        let raw_url = request.url().to_owned();
        let path = decode_url_path(&raw_url);
        let method = request.method().as_str().to_owned();

        // NextcloudHttp2: redirect PROPFIND without trailing slash on known dirs.
        if self.dialect == Dialect::NextcloudHttp2
            && method == "PROPFIND"
            && !path.ends_with('/')
            && self.dirs.contains(&format!("{path}/"))
        {
            return (
                301,
                vec![],
                vec![("Location", format!("{raw_url}/"))],
            );
        }

        let use_weak = self.weak || self.dialect == Dialect::Jianguoyun;
        let skip_etag = self.dialect == Dialect::NginxNoEtagDigest;
        let ignore_inm = self.ignore_if_none || self.dialect == Dialect::Jianguoyun;
        let ignore_im = self.ignore_if_match || self.dialect == Dialect::Jianguoyun;

        let make_etag = |raw: &str| {
            if use_weak {
                format!("W/{raw}")
            } else {
                raw.to_owned()
            }
        };

        match method.as_str() {
            "MKCOL" => {
                let dir_path = if path.ends_with('/') {
                    path
                } else {
                    format!("{path}/")
                };
                if self.dirs.contains(&dir_path) {
                    return (405, vec![], vec![]);
                }
                ensure_parent_dirs(&mut self.dirs, &dir_path);
                self.dirs.insert(dir_path);
                (201, vec![], vec![])
            }
            "PROPFIND" => {
                let dir_path = if path.ends_with('/') {
                    path.clone()
                } else {
                    format!("{path}/")
                };
                let is_dir = self.dirs.contains(&dir_path);
                let is_file = self.data.get(&path);
                if !is_dir && is_file.is_none() {
                    return (404, vec![], vec![]);
                }
                let depth = header("Depth").unwrap_or_else(|| "1".into());
                if depth == "infinity" && self.dialect == Dialect::Jianguoyun {
                    return (403, vec![], vec![]);
                }
                let status_line = if self.dialect == Dialect::NextcloudHttp2 {
                    "HTTP/2 200"
                } else {
                    "HTTP/1.1 200 OK"
                };
                let status_404 = if self.dialect == Dialect::NextcloudHttp2 {
                    "HTTP/2 404"
                } else {
                    "HTTP/1.1 404 Not Found"
                };
                let mut xml = String::from(
                    r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:x="http://example.org/x">"#,
                );
                if let Some((tag, lm, content)) = is_file {
                    let href = percent_encode_path(&path);
                    let etag_xml = if skip_etag {
                        String::new()
                    } else {
                        let escaped = make_etag(tag).replace('"', "&quot;");
                        format!("<d:getetag>{escaped}</d:getetag>")
                    };
                    xml.push_str(&format!(
                        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{etag_xml}<d:getlastmodified>{lm}</d:getlastmodified><d:getcontentlength>{}</d:getcontentlength></d:prop><d:status>{status_line}</d:status></d:propstat></d:response>",
                        content.len()
                    ));
                } else {
                    let href = percent_encode_path(&dir_path);
                    xml.push_str(&format!(
                        "<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>{status_line}</d:status></d:propstat></d:response>"
                    ));
                    if depth == "1" || depth == "infinity" {
                        for d in &self.dirs {
                            if let Some(suffix) = d.strip_prefix(&dir_path)
                                && !suffix.is_empty()
                                && (depth == "infinity"
                                    || suffix.trim_end_matches('/').find('/').is_none())
                            {
                                let h = percent_encode_path(d);
                                xml.push_str(&format!(
                                    "<d:response><d:href>{h}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>{status_line}</d:status></d:propstat></d:response>"
                                ));
                            }
                        }
                        for (p, (tag, lm, content)) in &self.data {
                            if let Some(suffix) = p.strip_prefix(&dir_path)
                                && (depth == "infinity" || !suffix.contains('/'))
                            {
                                let h = percent_encode_path(p);
                                let etag_xml = if skip_etag {
                                    String::new()
                                } else {
                                    let escaped = make_etag(tag).replace('"', "&quot;");
                                    format!("<d:getetag>{escaped}</d:getetag>")
                                };
                                let extra = if self.dialect == Dialect::NextcloudHttp2 {
                                    format!("<d:propstat><d:prop><x:unused/></d:prop><d:status>{status_404}</d:status></d:propstat>")
                                } else {
                                    String::new()
                                };
                                xml.push_str(&format!(
                                    "<d:response><d:href>{h}</d:href><d:propstat><d:prop>{etag_xml}<d:getlastmodified>{lm}</d:getlastmodified><d:getcontentlength>{}</d:getcontentlength></d:prop><d:status>{status_line}</d:status></d:propstat>{extra}</d:response>",
                                    content.len()
                                ));
                            }
                        }
                    }
                }
                xml.push_str("</d:multistatus>");
                (
                    207,
                    xml.into_bytes(),
                    vec![("Content-Type", "application/xml; charset=utf-8".into())],
                )
            }
            "HEAD" | "GET" => {
                if let Some((tag, lm, content)) = self.data.get(&path) {
                    let mut out = if method == "HEAD" {
                        vec![]
                    } else {
                        content.clone()
                    };
                    if method == "GET" && self.corrupt && !path.contains("/.flashnote/") && !out.is_empty() {
                        out[0] ^= 1;
                    }
                    let mut hdrs = vec![
                        ("Last-Modified", lm.clone()),
                        ("Content-Length", content.len().to_string()),
                    ];
                    if !skip_etag {
                        hdrs.push(("ETag", make_etag(tag)));
                    }
                    return (200, out, hdrs);
                }
                (404, vec![], vec![])
            }
            "MOVE" => {
                if self.dialect == Dialect::Jianguoyun {
                    return (405, vec![], vec![]);
                }
                let Some(dest_url) = header("Destination") else {
                    return (400, vec![], vec![]);
                };
                let dest_path = if let Some(idx) = dest_url.find("://") {
                    let after = &dest_url[idx + 3..];
                    after
                        .find('/')
                        .map(|s| decode_url_path(&after[s..]))
                        .unwrap_or_default()
                } else {
                    decode_url_path(&dest_url)
                };
                let Some(val) = self.data.remove(&path) else {
                    return (404, vec![], vec![]);
                };
                ensure_parent_dirs(&mut self.dirs, &dest_path);
                self.data.insert(dest_path, val);
                (201, vec![], vec![])
            }
            "PUT" | "DELETE" => {
                let old = self.data.get(&path).map(|(tag, _, _)| tag.as_str());
                if !skip_etag {
                    if !ignore_inm && header("If-None-Match").as_deref() == Some("*") && old.is_some()
                    {
                        return (412, vec![], vec![]);
                    }
                    if !ignore_im
                        && let Some(im) = header("If-Match")
                        && old.map(make_etag).as_deref() != Some(im.as_str())
                        && old != Some(im.as_str())
                    {
                        return (412, vec![], vec![]);
                    }
                }
                if method == "DELETE" {
                    if self.data.remove(&path).is_some() {
                        (204, vec![], vec![])
                    } else {
                        (404, vec![], vec![])
                    }
                } else {
                    if self.expire_commit && path.ends_with(".md") || (self.expire_commit && !path.contains("/.flashnote/")) {
                        self.expire_commit = false;
                        return (412, vec![], vec![]);
                    }
                    if path.contains("/.flashnote/probe-") {
                        self.probes += 1;
                    } else if !path.contains("/.flashnote/") {
                        self.puts += 1;
                    }
                    ensure_parent_dirs(&mut self.dirs, &path);
                    self.version += 1;
                    let tag = format!("\"v{}\"", self.version);
                    let lm = format!("Thu, 24 Dec 2026 08:{:02}:{:02} GMT", (self.version / 60) % 60, self.version % 60);
                    self.data.insert(path, (tag.clone(), lm.clone(), body));
                    let mut hdrs = vec![("Last-Modified", lm)];
                    if !skip_etag {
                        hdrs.push(("ETag", make_etag(&tag)));
                    }
                    (201, vec![], hdrs)
                }
            }
            _ => (405, vec![], vec![]),
        }
    }
}

pub(crate) struct Dav {
    url: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Dav {
    pub(crate) fn start() -> Self {
        Self::start_with(Dialect::StrictRfc)
    }

    #[allow(dead_code)]
    pub(crate) fn start_with(dialect: Dialect) -> Self {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/webdav/", server.server_addr());
        let mut init = State::default();
        init.dialect = dialect;
        init.dirs.insert("/webdav/".to_owned());
        let state = Arc::new(Mutex::new(init));
        let stop = Arc::new(AtomicBool::new(false));
        let state_clone = state.clone();
        let signal = stop.clone();
        let worker = thread::spawn(move || {
            while !signal.load(Ordering::Relaxed) {
                if let Some(mut req) = server.recv_timeout(Duration::from_millis(50)).unwrap() {
                    let (code, body, hdrs) = state_clone.lock().unwrap().handle(&mut req);
                    let mut res = Response::from_data(body).with_status_code(code);
                    for (k, v) in hdrs {
                        res = res.with_header(Header::from_bytes(k, v).unwrap());
                    }
                    let _ = req.respond(res);
                }
            }
        });
        Self {
            url,
            state,
            stop,
            worker: Some(worker),
        }
    }

    pub(crate) fn config(&self, device: &str) -> Config {
        Config {
            server: self.url.clone(),
            directory: "/记事本/FlashNote/".into(),
            username: "u".into(),
            device: device.into(),
            ..Config::default()
        }
    }

    pub(crate) fn check(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().unwrap());
    }
}

impl Drop for Dav {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}
