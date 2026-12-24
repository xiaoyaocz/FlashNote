use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fs::File,
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{
    Method, StatusCode,
    blocking::{Client, RequestBuilder, Response},
    header::{AUTHORIZATION, CONTENT_TYPE, ETAG, IF_MATCH, IF_NONE_MATCH, LAST_MODIFIED, LOCATION, RETRY_AFTER, WWW_AUTHENTICATE},
    redirect::Policy,
};
use url::Url;
use uuid::Uuid;

use super::{
    auth::{DigestState, parse_digest_challenge},
    capability::{EtagSupport, ServerCapabilities},
    xml::{DavResource, EtagKind, normalize_etag, parse_multistatus},
};
use crate::{
    Config,
    model::{RemoteMeta, digest, now, relative},
};

const MAX_LIST_BYTES: u64 = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const MAX_RETRIES: usize = 3;
const MAX_TREE_DEPTH: usize = 32;
const MAX_TREE_ENTRIES: usize = 50_000;
pub const META_DIR: &str = ".flashnote";
pub const INDEX_REL: &str = ".flashnote/index.json";
const LEGACY_V1_DIR: &str = "flashnote-v1";
const PROPS_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:getetag/><d:getlastmodified/><d:getcontentlength/><d:resourcetype/></d:prop></d:propfind>"#;

#[derive(Default, Clone, Debug)]
pub struct RemoteTree {
    pub files: BTreeMap<String, RemoteMeta>,
    pub index_meta: Option<RemoteMeta>,
    pub has_legacy_v1: bool,
}

#[derive(Clone)]
pub struct RequestTemplate {
    method: Method,
    url: Url,
    headers: Vec<(&'static str, String)>,
    body: Option<Vec<u8>>,
}

pub struct Dav<'a> {
    client: Client,
    home: Url,
    base_dirs: Vec<String>,
    cfg: &'a Config,
    password: &'a str,
    cancelled: Arc<AtomicBool>,
    caps: Mutex<ServerCapabilities>,
    digest: Mutex<Option<Arc<DigestState>>>,
    ensured_dirs: Mutex<HashSet<String>>,
    throttled: AtomicBool,
}

fn is_local_or_private_host(host: &str) -> bool {
    let clean = host.trim_matches(['[', ']']);
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with(".local") || lower.ends_with(".lan") || lower.ends_with(".home.arpa") {
        return true;
    }
    match clean.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let octets = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        }
        Ok(IpAddr::V6(v6)) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(ha, hb)| ha.eq_ignore_ascii_case(hb))
        && a.port_or_known_default() == b.port_or_known_default()
}

pub fn endpoint(cfg: &Config) -> Result<(Url, Vec<String>, bool)> {
    let mut url = Url::parse(cfg.server.trim()).context("请指定 WebDAV 服务器地址")?;
    let host = url.host_str().context("服务器地址缺少主机名")?;
    let local = is_local_or_private_host(host);
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && local),
        "公网服务须使用 HTTPS，本机和局域网可使用 HTTP"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "服务器地址不能包含凭据、查询参数或片段"
    );
    ensure!(
        !cfg.username.contains(':') && !cfg.username.chars().any(char::is_control),
        "无效的 WebDAV 用户名"
    );
    ensure!(
        cfg.device.len() <= 512 && !cfg.device.chars().any(char::is_control),
        "无效的设备名称"
    );
    if !url.path().ends_with('/') {
        url.path_segments_mut().unwrap().push("");
    }
    let dir = relative(cfg.directory.trim().trim_matches(['/', '\\']).as_ref())?;
    let mut base_dirs = Vec::new();
    let mut acc = String::new();
    for part in dir.split('/') {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(part);
        base_dirs.push(acc.clone());
        url.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .push(part)
            .push("");
    }
    Ok((url, base_dirs, local))
}

pub fn identity(cfg: &Config) -> Result<String> {
    let (home, _, _) = endpoint(cfg)?;
    Ok(digest(format!("{}\n{}", home, cfg.username)))
}

fn join_rel(base: &Url, rel: &str, trailing_slash: bool) -> Result<Url> {
    let mut url = base.clone();
    {
        let mut segs = url
            .path_segments_mut()
            .map_err(|_| anyhow!("无效的 WebDAV 地址"))?;
        segs.pop_if_empty();
        if !rel.is_empty() {
            for part in rel.split('/') {
                if !part.is_empty() {
                    segs.push(part);
                }
            }
        }
        if trailing_slash {
            segs.push("");
        }
    }
    Ok(url)
}

pub fn checked(resp: Response) -> Result<Response> {
    let status = resp.status();
    if !status.is_success() || status == StatusCode::ACCEPTED {
        let reason = match status.as_u16() {
            301..=399 => "地址发生重定向，请使用最终的 WebDAV 地址",
            401 => "认证失败，请检查用户名、密码或应用专用密码",
            403 => "无读写权限，请检查远端目录权限",
            404 => "找不到 WebDAV 资源，请检查服务地址或稍后重试",
            405 | 501 => "服务不支持所需的 WebDAV 方法",
            409 => "远端目录缺失或冲突",
            412 => "其他设备已更新远端版本，将重新比较",
            413 => "已保存到本机，文件过大，暂停同步",
            423 => "远端文件被锁定，请稍后重试",
            429 => "服务请求太频繁，请稍后重试",
            507 => "WebDAV 存储空间不足",
            _ => "WebDAV 操作未完成，请重试",
        };
        bail!("{reason} (HTTP {})", status.as_u16());
    }
    Ok(resp)
}

pub fn read_bounded(resp: Response, max: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    resp.take(max.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|_| anyhow!("读取 WebDAV 响应失败"))?;
    ensure!(data.len() as u64 <= max, "WebDAV 响应超出限制");
    Ok(data)
}

pub fn meta_from_response(resp: &Response) -> RemoteMeta {
    let etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .and_then(normalize_etag)
        .map(|(v, _)| v);
    let last_modified = resp
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let size = resp.content_length();
    RemoteMeta {
        etag,
        last_modified,
        size,
    }
}

fn etag_kind_from_response(resp: &Response) -> Option<EtagKind> {
    resp.headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .and_then(normalize_etag)
        .map(|(_, k)| k)
}

fn parse_retry_after(resp: &Response) -> Option<Duration> {
    let val = resp.headers().get(RETRY_AFTER)?.to_str().ok()?.trim();
    let secs = val.parse::<u64>().ok()?;
    Some(Duration::from_secs(secs.clamp(1, 30)))
}

fn transmit(req: RequestBuilder) -> Result<Response> {
    req.send().map_err(|e| {
        if e.is_timeout() {
            anyhow!("WebDAV 连接超时，保留本地修改")
        } else if e.is_connect() {
            anyhow!("WebDAV 连接失败，请检查网络、服务地址和 HTTPS 证书")
        } else {
            anyhow!("WebDAV 请求失败，保留本地修改")
        }
    })
}

impl<'a> Dav<'a> {
    pub fn new(
        cfg: &'a Config,
        pass: &'a str,
        cancelled: Arc<AtomicBool>,
        cached_caps: Option<ServerCapabilities>,
    ) -> Result<Self> {
        let (home, base_dirs, local) = endpoint(cfg)?;
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(90))
            .user_agent("FlashNote/2 WebDAV");
        if local {
            builder = builder.no_proxy().resolve_to_addrs(
                "localhost",
                &[
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
                ],
            );
        }
        let client = builder.build().context("初始化 WebDAV 失败")?;
        Ok(Self {
            client,
            home,
            base_dirs,
            cfg,
            password: pass,
            cancelled,
            caps: Mutex::new(cached_caps.unwrap_or_default()),
            digest: Mutex::new(None),
            ensured_dirs: Mutex::new(HashSet::new()),
            throttled: AtomicBool::new(false),
        })
    }

    pub fn capabilities(&self) -> ServerCapabilities {
        self.caps.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn is_throttled(&self) -> bool {
        self.throttled.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Relaxed), "同步已暂停");
        Ok(())
    }

    fn sleep_cancellable(&self, duration: Duration) -> Result<()> {
        let mut left = duration;
        while !left.is_zero() {
            self.check()?;
            let step = left.min(Duration::from_millis(100));
            thread::sleep(step);
            left = left.saturating_sub(step);
        }
        Ok(())
    }

    fn build_request(&self, tpl: &RequestTemplate, url: &Url, use_digest: bool) -> RequestBuilder {
        let mut req = self.client.request(tpl.method.clone(), url.clone());
        for (k, v) in &tpl.headers {
            req = req.header(*k, v.as_str());
        }
        if !self.cfg.username.is_empty() {
            if use_digest
                && let Some(state) = self.digest.lock().ok().and_then(|g| g.clone())
            {
                let uri = match url.query() {
                    Some(q) => format!("{}?{q}", url.path()),
                    None => url.path().to_owned(),
                };
                let auth = state.authorization(
                    &self.cfg.username,
                    self.password,
                    tpl.method.as_str(),
                    &uri,
                );
                req = req.header(AUTHORIZATION, auth);
            } else {
                req = req.basic_auth(&self.cfg.username, Some(self.password));
            }
        }
        if let Some(body) = &tpl.body {
            req = req.body(body.clone());
        }
        req
    }

    fn execute(&self, mut tpl: RequestTemplate) -> Result<Response> {
        let mut attempt = 0usize;
        let mut redirects = 0usize;
        let mut tried_digest = false;
        let mut url = tpl.url.clone();

        loop {
            self.check()?;
            let use_digest = self.digest.lock().ok().is_some_and(|g| g.is_some());
            let req = self.build_request(&tpl, &url, use_digest);
            let resp = match transmit(req) {
                Ok(r) => r,
                Err(e) if attempt < MAX_RETRIES => {
                    attempt += 1;
                    let delay = Duration::from_millis(500 * (1u64 << (attempt - 1)));
                    let _ = e;
                    self.sleep_cancellable(delay)?;
                    continue;
                }
                Err(e) => return Err(e),
            };

            let status = resp.status();
            // Same-origin redirect handling (e.g., /dav -> /dav/).
            if matches!(status.as_u16(), 301 | 302 | 307 | 308)
                && redirects < MAX_REDIRECTS
                && let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
            {
                let target = url.join(loc.trim()).context("无效的 WebDAV 重定向地址")?;
                if !same_origin(&url, &target) {
                    bail!("地址发生跨源重定向，已拒绝发送凭据 (HTTP {})", status.as_u16());
                }
                redirects += 1;
                url = target.clone();
                tpl.url = target;
                continue;
            }

            // Automatic Basic -> Digest upgrade on first 401 with Digest challenge.
            if status == StatusCode::UNAUTHORIZED && !tried_digest && !self.cfg.username.is_empty()
            {
                if let Some(challenge) = resp
                    .headers()
                    .get_all(WWW_AUTHENTICATE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .find_map(parse_digest_challenge)
                {
                    tried_digest = true;
                    if let Ok(mut guard) = self.digest.lock() {
                        *guard = Some(Arc::new(DigestState::new(challenge)));
                    }
                    if let Ok(mut c) = self.caps.lock() {
                        c.digest_auth = true;
                    }
                    continue;
                }
            }

            // Retry transient 429 / 502 / 503 / 504 responses.
            if matches!(status.as_u16(), 429 | 502 | 503 | 504) && attempt < MAX_RETRIES {
                attempt += 1;
                let delay = if status == StatusCode::TOO_MANY_REQUESTS {
                    self.throttled.store(true, Ordering::Release);
                    parse_retry_after(&resp)
                        .unwrap_or_else(|| Duration::from_secs(attempt as u64 * 2))
                } else {
                    Duration::from_millis(500 * (1u64 << (attempt - 1)))
                };
                self.sleep_cancellable(delay)?;
                continue;
            }
            return Ok(resp);
        }
    }

    fn propfind(&self, url: Url, depth: &str) -> Result<Response> {
        self.execute(RequestTemplate {
            method: Method::from_bytes(b"PROPFIND")?,
            url,
            headers: vec![
                ("Depth", depth.to_owned()),
                (CONTENT_TYPE.as_str(), "application/xml; charset=utf-8".to_owned()),
            ],
            body: Some(PROPS_BODY.as_bytes().to_vec()),
        })
    }

    fn root_base_url(&self) -> Result<Url> {
        let mut base = self.home.clone();
        // Walk up by the number of segments in cfg.directory.
        let mut segs = base.path_segments_mut().map_err(|_| anyhow!("无效地址"))?;
        segs.pop_if_empty();
        for _ in 0..self.base_dirs.len() {
            segs.pop();
        }
        segs.push("");
        drop(segs);
        Ok(base)
    }

    pub fn prepare(&self) -> Result<()> {
        // Ensure each segment of the configured remote directory exists.
        let root_url = self.root_base_url()?;
        for dir in &self.base_dirs {
            let url = join_rel(&root_url, dir, true)?;
            self.ensure_url_dir(&url)?;
        }
        self.ensure_dir(META_DIR)?;
        Ok(())
    }

    fn ensure_url_dir(&self, url: &Url) -> Result<()> {
        let resp = self.propfind(url.clone(), "0")?;
        if resp.status() == StatusCode::NOT_FOUND {
            let made = self.execute(RequestTemplate {
                method: Method::from_bytes(b"MKCOL")?,
                url: url.clone(),
                headers: vec![],
                body: None,
            })?;
            // 405 Method Not Allowed commonly means "already exists" on Apache/Nginx/NAS.
            if !matches!(
                made.status(),
                StatusCode::CREATED
                    | StatusCode::OK
                    | StatusCode::NO_CONTENT
                    | StatusCode::METHOD_NOT_ALLOWED
            ) {
                checked(made)?;
            }
            let check = checked(self.propfind(url.clone(), "0")?)?;
            ensure!(
                check.status() == StatusCode::MULTI_STATUS,
                "服务器没有返回 WebDAV 目录信息"
            );
            return Ok(());
        }
        let ok = checked(resp)?;
        ensure!(
            ok.status() == StatusCode::MULTI_STATUS,
            "服务器没有返回 WebDAV 目录信息"
        );
        Ok(())
    }

    pub fn ensure_dir(&self, rel_dir: &str) -> Result<()> {
        let clean = rel_dir.trim_matches('/');
        if clean.is_empty() {
            return Ok(());
        }
        let mut acc = String::new();
        for part in clean.split('/') {
            if part.is_empty() {
                continue;
            }
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            if self
                .ensured_dirs
                .lock()
                .map(|g| g.contains(&acc))
                .unwrap_or(false)
            {
                continue;
            }
            let url = join_rel(&self.home, &acc, true)?;
            let made = self.execute(RequestTemplate {
                method: Method::from_bytes(b"MKCOL")?,
                url: url.clone(),
                headers: vec![],
                body: None,
            })?;
            let status = made.status();
            if status == StatusCode::CREATED
                || status == StatusCode::OK
                || status == StatusCode::NO_CONTENT
                || status == StatusCode::METHOD_NOT_ALLOWED
            {
                if let Ok(mut g) = self.ensured_dirs.lock() {
                    g.insert(acc.clone());
                }
                continue;
            }
            if status == StatusCode::NOT_FOUND || status == StatusCode::CONFLICT {
                // Retry once after PROPFIND verification.
                self.ensure_url_dir(&url)?;
                if let Ok(mut g) = self.ensured_dirs.lock() {
                    g.insert(acc.clone());
                }
                continue;
            }
            checked(made)?;
        }
        Ok(())
    }

    pub fn probe(&self) -> Result<ServerCapabilities> {
        self.prepare()?;
        let probe_rel = format!("{META_DIR}/probe-{}.tmp", Uuid::new_v4());
        let probe_url = join_rel(&self.home, &probe_rel, false)?;
        let first = Uuid::new_v4().to_string();
        let second = format!("{}-v2", Uuid::new_v4());

        // Step 1: PUT + GET round-trip verification.
        checked(self.execute(RequestTemplate {
            method: Method::PUT,
            url: probe_url.clone(),
            headers: vec![(CONTENT_TYPE.as_str(), "text/plain; charset=utf-8".to_owned())],
            body: Some(first.as_bytes().to_vec()),
        })?)?;

        let probed = (|| -> Result<ServerCapabilities> {
            let get_resp = checked(self.execute(RequestTemplate {
                method: Method::GET,
                url: probe_url.clone(),
                headers: vec![],
                body: None,
            })?)?;
            let kind = etag_kind_from_response(&get_resp);
            let orig_etag = get_resp
                .headers()
                .get(ETAG)
                .and_then(|v| v.to_str().ok())
                .and_then(normalize_etag)
                .map(|(v, _)| v);
            let data = read_bounded(get_resp, 256)?;
            ensure!(data == first.as_bytes(), "测试文件回读错误");

            let etag_support = match kind {
                Some(EtagKind::Strong) => EtagSupport::Strong,
                Some(EtagKind::Weak) => EtagSupport::Weak,
                _ => EtagSupport::None,
            };

            let mut if_none_match = false;
            let mut if_match = false;
            if etag_support == EtagSupport::Strong {
                let inm = self.execute(RequestTemplate {
                    method: Method::PUT,
                    url: probe_url.clone(),
                    headers: vec![(IF_NONE_MATCH.as_str(), "*".to_owned())],
                    body: Some(second.as_bytes().to_vec()),
                })?;
                if inm.status() == StatusCode::PRECONDITION_FAILED {
                    if_none_match = true;
                } else {
                    checked(inm)?;
                }

                let im = self.execute(RequestTemplate {
                    method: Method::PUT,
                    url: probe_url.clone(),
                    headers: vec![(IF_MATCH.as_str(), "\"flashnote-invalid-etag\"".to_owned())],
                    body: Some(second.as_bytes().to_vec()),
                })?;
                if im.status() == StatusCode::PRECONDITION_FAILED {
                    if_match = true;
                } else {
                    checked(im)?;
                }

                if if_match && let Some(ref et) = orig_etag {
                    let _ = self.execute(RequestTemplate {
                        method: Method::PUT,
                        url: probe_url.clone(),
                        headers: vec![(IF_MATCH.as_str(), et.clone())],
                        body: Some(second.as_bytes().to_vec()),
                    });
                }
            }

            // Probe Depth: 1 (mandatory) and Depth: infinity (optional).
            let d1 = checked(self.propfind(self.home.clone(), "1")?)?;
            ensure!(
                d1.status() == StatusCode::MULTI_STATUS,
                "WebDAV 列表响应无效"
            );
            let _ = parse_multistatus(&read_bounded(d1, MAX_LIST_BYTES)?, &self.home)?;

            let depth_infinity = self
                .propfind(self.home.clone(), "infinity")
                .ok()
                .filter(|r| r.status() == StatusCode::MULTI_STATUS)
                .and_then(|r| read_bounded(r, MAX_LIST_BYTES).ok())
                .and_then(|bytes| parse_multistatus(&bytes, &self.home).ok())
                .is_some();

            let digest_auth = self.caps.lock().map(|c| c.digest_auth).unwrap_or(false);
            Ok(ServerCapabilities {
                etag: etag_support,
                if_match,
                if_none_match,
                depth_infinity,
                move_method: true,
                digest_auth,
                probed_at: now(),
            })
        })();

        // Always best-effort delete the disposable probe file.
        let _ = transmit(self.build_request(
            &RequestTemplate {
                method: Method::DELETE,
                url: probe_url,
                headers: vec![],
                body: None,
            },
            &join_rel(&self.home, &probe_rel, false)?,
            self.digest.lock().ok().is_some_and(|g| g.is_some()),
        ));

        let caps = probed?;
        if let Ok(mut g) = self.caps.lock() {
            *g = caps.clone();
        }
        Ok(caps)
    }

    pub fn list_tree(&self) -> Result<RemoteTree> {
        let caps = self.capabilities();
        let mut tree = RemoteTree::default();
        if caps.depth_infinity {
            if let Ok(resp) = self.propfind(self.home.clone(), "infinity")
                && resp.status() == StatusCode::MULTI_STATUS
                && let Ok(bytes) = read_bounded(resp, MAX_LIST_BYTES)
                && let Ok(items) = parse_multistatus(&bytes, &self.home)
            {
                ingest_resources(items, &mut tree);
                return Ok(tree);
            }
        }
        // BFS with Depth: 1.
        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        queue.push_back((String::new(), 0usize));
        visited.insert(String::new());
        let mut seen_entries = 0usize;
        while let Some((dir, depth)) = queue.pop_front() {
            self.check()?;
            ensure!(depth <= MAX_TREE_DEPTH, "远端目录层级过深");
            let url = join_rel(&self.home, &dir, true)?;
            let resp = checked(self.propfind(url.clone(), "1")?)?;
            ensure!(
                resp.status() == StatusCode::MULTI_STATUS,
                "WebDAV 列表响应无效"
            );
            let bytes = read_bounded(resp, MAX_LIST_BYTES)?;
            let items = parse_multistatus(&bytes, &self.home)?;
            for res in items {
                seen_entries += 1;
                ensure!(seen_entries <= MAX_TREE_ENTRIES, "远端文件数量超出上限");
                let rel = &res.relative_path;
                let top = rel.split('/').next().unwrap_or(rel);
                if top.eq_ignore_ascii_case(LEGACY_V1_DIR) {
                    tree.has_legacy_v1 = true;
                    continue;
                }
                if res.is_collection {
                    if top.eq_ignore_ascii_case(META_DIR) && rel != META_DIR {
                        continue;
                    }
                    let key = rel.to_lowercase();
                    if visited.insert(key) {
                        queue.push_back((rel.clone(), depth + 1));
                    }
                } else if rel.eq_ignore_ascii_case(INDEX_REL) {
                    tree.index_meta = Some(to_meta(&res));
                } else if top.eq_ignore_ascii_case(META_DIR) {
                    continue;
                } else {
                    tree.files.insert(rel.clone(), to_meta(&res));
                }
            }
        }
        Ok(tree)
    }

    pub fn get_file(&self, rel: &str) -> Result<Option<Response>> {
        let url = join_rel(&self.home, rel, false)?;
        let resp = self.execute(RequestTemplate {
            method: Method::GET,
            url,
            headers: vec![],
            body: None,
        })?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(checked(resp)?))
    }

    pub fn get_bytes(&self, rel: &str, max: u64) -> Result<Option<(Vec<u8>, RemoteMeta)>> {
        let Some(resp) = self.get_file(rel)? else {
            return Ok(None);
        };
        let mut meta = meta_from_response(&resp);
        let data = read_bounded(resp, max)?;
        if meta.size.is_none() {
            meta.size = Some(data.len() as u64);
        }
        Ok(Some((data, meta)))
    }

    pub fn put_bytes(
        &self,
        rel: &str,
        data: Vec<u8>,
        content_type: &str,
        expected_etag: Option<&str>,
        create_only: bool,
    ) -> Result<RemoteMeta> {
        if let Some((parent, _)) = rel.rsplit_once('/') {
            self.ensure_dir(parent)?;
        }
        let url = join_rel(&self.home, rel, false)?;
        let caps = self.capabilities();
        let mut headers = vec![(CONTENT_TYPE.as_str(), content_type.to_owned())];
        if caps.etag == EtagSupport::Strong {
            if create_only && caps.if_none_match {
                headers.push((IF_NONE_MATCH.as_str(), "*".to_owned()));
            } else if let Some(tag) = expected_etag
                && caps.if_match
                && normalize_etag(tag).is_some_and(|(_, k)| k == EtagKind::Strong)
            {
                headers.push((IF_MATCH.as_str(), tag.to_owned()));
            }
        }
        let payload_len = data.len() as u64;
        let resp = checked(self.execute(RequestTemplate {
            method: Method::PUT,
            url: url.clone(),
            headers,
            body: Some(data),
        })?)?;
        let mut meta = meta_from_response(&resp);
        meta.size = Some(payload_len);
        if meta.etag.is_some() || meta.last_modified.is_some() {
            return Ok(meta);
        }
        // Fallback HEAD/PROPFIND when PUT omits ETag (common on Nginx/NAS).
        if let Ok(prop) = self.propfind(url.clone(), "0")
            && prop.status() == StatusCode::MULTI_STATUS
            && let Ok(bytes) = read_bounded(prop, 64 * 1024)
            && let Ok(list) = parse_multistatus(&bytes, &self.home)
            && let Some(item) = list.into_iter().find(|r| r.relative_path == rel)
        {
            let mut m = to_meta(&item);
            if m.size.is_none() {
                m.size = Some(payload_len);
            }
            return Ok(m);
        }
        Ok(meta)
    }

    pub fn put_file(
        &self,
        rel: &str,
        file: File,
        content_type: &str,
        expected_etag: Option<&str>,
        create_only: bool,
    ) -> Result<RemoteMeta> {
        let mut buf = Vec::new();
        file.take(self.cfg.max_bytes.saturating_add(1))
            .read_to_end(&mut buf)?;
        ensure!(buf.len() as u64 <= self.cfg.max_bytes, "文件过大，暂停同步");
        self.put_bytes(rel, buf, content_type, expected_etag, create_only)
    }

    pub fn delete_file(&self, rel: &str, expected_etag: Option<&str>) -> Result<()> {
        let url = join_rel(&self.home, rel, false)?;
        let caps = self.capabilities();
        let mut headers = Vec::new();
        if caps.etag == EtagSupport::Strong
            && caps.if_match
            && let Some(tag) = expected_etag
            && normalize_etag(tag).is_some_and(|(_, k)| k == EtagKind::Strong)
        {
            headers.push((IF_MATCH.as_str(), tag.to_owned()));
        }
        let resp = self.execute(RequestTemplate {
            method: Method::DELETE,
            url,
            headers,
            body: None,
        })?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        checked(resp)?;
        Ok(())
    }

    pub fn move_file(&self, from_rel: &str, to_rel: &str) -> Result<bool> {
        if !self.capabilities().move_method {
            return Ok(false);
        }
        if let Some((parent, _)) = to_rel.rsplit_once('/') {
            self.ensure_dir(parent)?;
        }
        let src = join_rel(&self.home, from_rel, false)?;
        let dst = join_rel(&self.home, to_rel, false)?;
        let resp = self.execute(RequestTemplate {
            method: Method::from_bytes(b"MOVE")?,
            url: src,
            headers: vec![
                ("Destination", dst.to_string()),
                ("Overwrite", "F".to_owned()),
            ],
            body: None,
        })?;
        if matches!(
            resp.status(),
            StatusCode::CREATED | StatusCode::NO_CONTENT | StatusCode::OK
        ) {
            return Ok(true);
        }
        if matches!(
            resp.status(),
            StatusCode::METHOD_NOT_ALLOWED
                | StatusCode::NOT_IMPLEMENTED
                | StatusCode::FORBIDDEN
                | StatusCode::BAD_GATEWAY
        ) {
            if let Ok(mut g) = self.caps.lock() {
                g.move_method = false;
            }
            return Ok(false);
        }
        Ok(false)
    }

    pub fn head_meta(&self, rel: &str) -> Result<Option<RemoteMeta>> {
        let url = join_rel(&self.home, rel, false)?;
        // Prefer PROPFIND Depth: 0 because WebDAV servers reliably report
        // `<d:getcontentlength>` there without HEAD Content-Length quirks.
        let prop = self.propfind(url.clone(), "0")?;
        if prop.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if prop.status() == StatusCode::MULTI_STATUS {
            let bytes = read_bounded(prop, 64 * 1024)?;
            let list = parse_multistatus(&bytes, &self.home)?;
            return Ok(list
                .into_iter()
                .find(|r| r.relative_path == rel)
                .map(|r| to_meta(&r)));
        }
        // Fallback HEAD if server rejects PROPFIND Depth: 0.
        let resp = self.execute(RequestTemplate {
            method: Method::HEAD,
            url,
            headers: vec![],
            body: None,
        })?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(meta_from_response(&checked(resp)?)))
    }
}

fn to_meta(res: &DavResource) -> RemoteMeta {
    RemoteMeta {
        etag: res.etag.clone(),
        last_modified: res.last_modified.clone(),
        size: res.content_length,
    }
}

fn ingest_resources(items: Vec<DavResource>, tree: &mut RemoteTree) {
    for res in items {
        let rel = &res.relative_path;
        let top = rel.split('/').next().unwrap_or(rel);
        if top.eq_ignore_ascii_case(LEGACY_V1_DIR) {
            tree.has_legacy_v1 = true;
            continue;
        }
        if res.is_collection {
            continue;
        }
        if rel.eq_ignore_ascii_case(INDEX_REL) {
            tree.index_meta = Some(to_meta(&res));
        } else if top.eq_ignore_ascii_case(META_DIR) {
            continue;
        } else {
            tree.files.insert(rel.clone(), to_meta(&res));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_allows_local_and_private_http_but_requires_https_for_public() {
        for ok in [
            "http://192.168.31.200:5005",
            "http://10.0.0.5:5005/dav",
            "http://172.16.1.2:8080",
            "http://100.64.0.1:5005",
            "http://nas.local:5005",
            "http://box.lan:5005",
            "http://server.home.arpa:5005",
            "http://[fd00::1]:5005",
            "http://[fe80::1]:5005",
            "http://127.0.0.1:5005",
            "http://localhost:5005",
            "https://dav.example.org/user/",
        ] {
            let cfg = Config {
                server: ok.into(),
                ..Default::default()
            };
            let (_, _, local) =
                endpoint(&cfg).unwrap_or_else(|e| panic!("expected ok for {ok}: {e:#}"));
            if ok.starts_with("http://") {
                assert!(local, "expected local/private bypass proxy for {ok}");
            }
        }
        for bad in [
            "http://example.org",
            "http://8.8.8.8:5005",
            "http://100.128.0.1:5005",
            "https://u:p@example.org/",
            "https://example.org/?secret=abc",
        ] {
            let cfg = Config {
                server: bad.into(),
                ..Default::default()
            };
            assert!(endpoint(&cfg).is_err(), "expected err for {bad}");
        }
    }
}
