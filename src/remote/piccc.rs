//! Piccc AI (国内站 picccai.cn) device auto-approve authorization, account
//! balance, open text model listing, and self-revocation.
//!
//! All network calls use `RedirectPolicy::none()` so bearer tokens and device
//! payloads can never follow redirects to untrusted hosts.

use anyhow::{Context, Result, bail, ensure};
use reqwest::{blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use url::Url;

pub const WEB_ORIGIN: &str = "https://picccai.cn";
pub const API_BASE: &str = "https://api.picccai.cn/v1";
pub const DEFAULT_MODEL: &str = "deepseek-v4.1-flash";
pub const HOME_URL: &str = "https://picccai.cn/?utm_source=flashnote";
pub const PRICING_URL: &str = "https://picccai.cn/pricing?utm_source=flashnote";
pub const BILLING_URL: &str = "https://picccai.cn/billing?utm_source=flashnote";
pub const KEYS_URL: &str = "https://picccai.cn/account?tab=apikeys&utm_source=flashnote";

const CLIENT_NAME: &str = "FlashNote";
const CLIENT_ID: &str = "flashnote";
const DEVICE_SCOPES: &[&str] = &["user:read", "models:read", "chat"];
const MAX_AUTH_SECONDS: u64 = 600;
const MAX_NOTIFY_READ: usize = 4096;
const MAX_CONSECUTIVE_ERRORS: u32 = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PicccModel {
    pub id: String,
    pub display_name: String,
    pub short_label: String,
    pub badge: String,
    pub is_special_offer: bool,
    pub supports_thinking: bool,
}

impl PicccModel {
    pub fn label(&self) -> String {
        let base = if !self.display_name.trim().is_empty() {
            self.display_name.trim()
        } else if !self.short_label.trim().is_empty() {
            self.short_label.trim()
        } else {
            self.id.as_str()
        };
        if self.id.to_ascii_lowercase().contains("deepseek") {
            format!("{base} · 8 折")
        } else if !self.badge.trim().is_empty() {
            format!("{base} · {}", self.badge.trim())
        } else {
            base.to_owned()
        }
    }

    pub fn fallback_default() -> Self {
        Self {
            id: DEFAULT_MODEL.into(),
            display_name: "DeepSeek V4.1 Flash".into(),
            short_label: "DS V4.1 Flash".into(),
            badge: "8 折".into(),
            is_special_offer: true,
            supports_thinking: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PicccAccount {
    pub user_id: String,
    pub display_name: String,
    pub available_credits: f64,
    pub reserved_credits: f64,
    pub tier_name: String,
}

#[derive(Clone, Debug)]
pub struct PicccAuthInit {
    pub device_base: String,
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Clone, Debug)]
pub struct PicccLoginResult {
    pub api_key: String,
    pub key_prefix: String,
    pub account: Option<PicccAccount>,
    pub models: Vec<PicccModel>,
}

pub fn is_allowed_portal_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    let Ok(origin) = Url::parse(WEB_ORIGIN) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str() == origin.host_str()
        && url.port_or_known_default() == origin.port_or_known_default()
}

/// Validate that the device verification URI returned by the server matches
/// the expected portal origin and points strictly to `/authorize/device`.
pub fn validate_verification_uri(raw: &str, allowed_origin: &str) -> Result<Url> {
    let uri = Url::parse(raw.trim()).context("皮可 AI 授权地址无效")?;
    let origin = Url::parse(allowed_origin.trim()).context("皮可 AI 站点配置无效")?;
    ensure!(
        uri.username().is_empty() && uri.password().is_none(),
        "授权地址不能包含凭据"
    );
    let host = uri.host_str().context("授权地址缺少主机名")?;
    let local = matches!(host, "127.0.0.1" | "localhost") || host.eq_ignore_ascii_case("::1");
    ensure!(
        uri.scheme() == "https" || (local && uri.scheme() == "http" && origin.scheme() == "http"),
        "授权地址须使用 HTTPS"
    );
    ensure!(
        uri.scheme() == origin.scheme()
            && uri.host_str() == origin.host_str()
            && uri.port_or_known_default() == origin.port_or_known_default(),
        "授权地址域名与皮可 AI 不匹配"
    );
    ensure!(
        uri.path().trim_end_matches('/') == "/authorize/device",
        "授权地址路径无效"
    );
    Ok(uri)
}

pub fn key_prefix(api_key: &str) -> String {
    let trimmed = api_key.trim();
    if trimmed.chars().count() <= 12 {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(12).collect();
    format!("{prefix}…")
}

fn http_client(timeout_secs: u64) -> Result<Client> {
    Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .context("初始化皮可 AI 网络连接失败")
}

struct NotifyListener {
    listener: TcpListener,
    port: u16,
}

impl NotifyListener {
    fn try_bind() -> Option<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        listener.set_nonblocking(true).ok()?;
        Some(Self { listener, port })
    }

    fn poll_notified(&self) -> bool {
        let mut notified = false;
        while let Ok((stream, _)) = self.listener.accept() {
            if handle_notify_connection(stream) {
                notified = true;
            }
        }
        notified
    }
}

fn handle_notify_connection(mut stream: TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let mut buf = [0u8; MAX_NOTIFY_READ];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return false,
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    let first_line = head.lines().next().unwrap_or_default();
    let matched = first_line.contains("/piccc/auth/notify");
    let response = if matched {
        "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: POST, GET, OPTIONS\r\nConnection: close\r\n\r\n"
    } else {
        "HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n"
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    matched
}

fn parse_retry_after(header: Option<&str>) -> Option<u64> {
    header?.trim().parse::<u64>().ok().map(|s| s.clamp(1, 30))
}

fn device_base_candidates(api_base: &str) -> Vec<String> {
    let trimmed = api_base.trim_end_matches('/');
    let api_origin = trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let primary = format!("{api_origin}/open-api/device");
    let fallback = format!("{trimmed}/device");
    if primary == fallback {
        vec![primary]
    } else {
        vec![primary, fallback]
    }
}

pub fn start_device_auth(
    client: &Client,
    api_base: &str,
    allowed_origin: &str,
    notify_port: Option<u16>,
) -> Result<PicccAuthInit> {
    let mut body = serde_json::json!({
        "clientName": CLIENT_NAME,
        "clientId": CLIENT_ID,
        "scopes": DEVICE_SCOPES,
        "autoApprove": true,
    });
    if let Some(port) = notify_port {
        body["notifyPort"] = serde_json::json!(port);
    }
    let candidates = device_base_candidates(api_base);
    let mut last_status = 404u16;
    let mut selected = None;
    for base in candidates {
        let url = format!("{base}/authorization");
        let resp = client
            .post(&url)
            .json(&body)
            .send()
            .map_err(|_| anyhow::anyhow!("无法连接皮可 AI 授权服务，请检查网络后重试"))?;
        let status = resp.status().as_u16();
        if status == 404 {
            last_status = status;
            continue;
        }
        if status == 429 {
            bail!("发起授权过于频繁，请稍后重试");
        }
        ensure!(status == 200, "皮可 AI 授权服务返回异常 (HTTP {status})");
        selected = Some((base, resp));
        break;
    }
    let Some((device_base, resp)) = selected else {
        bail!("皮可 AI 授权服务返回异常 (HTTP {last_status})");
    };
    let json: Value = resp.json().context("皮可 AI 授权响应格式无效")?;
    let device_code = json["deviceCode"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("授权响应缺少 deviceCode")?
        .to_owned();
    let user_code = json["userCode"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("授权响应缺少 userCode")?
        .to_owned();
    let raw_uri = json["verificationUri"]
        .as_str()
        .context("授权响应缺少 verificationUri")?;
    let checked_uri = validate_verification_uri(raw_uri, allowed_origin)?;
    let expires_in = json["expiresIn"].as_u64().unwrap_or(600).clamp(30, MAX_AUTH_SECONDS);
    let interval = json["interval"].as_u64().unwrap_or(3).clamp(2, 10);
    Ok(PicccAuthInit {
        device_base,
        device_code,
        user_code,
        verification_uri: checked_uri.to_string(),
        expires_in,
        interval,
    })
}

enum PollOutcome {
    Pending,
    Backoff(u64),
    Approved(String),
    Denied,
    Expired,
}

fn poll_device_token(client: &Client, device_base: &str, device_code: &str) -> Result<PollOutcome> {
    let url = format!("{}/token", device_base.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&serde_json::json!({ "deviceCode": device_code }))
        .send()
        .map_err(|_| anyhow::anyhow!("轮询授权状态失败"))?;
    let status = resp.status().as_u16();
    if status == 429 {
        let retry = parse_retry_after(
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
        )
        .unwrap_or(5);
        return Ok(PollOutcome::Backoff(retry));
    }
    ensure!(status == 200, "查询授权状态失败 (HTTP {status})");
    let json: Value = resp.json().context("授权状态响应格式无效")?;
    match json["status"].as_str().unwrap_or_default() {
        "approved" => {
            if let Some(key) = json["apiKey"].as_str().filter(|s| !s.trim().is_empty()) {
                Ok(PollOutcome::Approved(key.trim().to_owned()))
            } else {
                Ok(PollOutcome::Expired)
            }
        }
        "denied" => Ok(PollOutcome::Denied),
        "expired" | "invalid" | "consumed" => Ok(PollOutcome::Expired),
        _ => Ok(PollOutcome::Pending),
    }
}

pub fn fetch_account(client: &Client, api_base: &str, api_key: &str) -> Result<PicccAccount> {
    let url = format!("{}/account/balance", api_base.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .bearer_auth(api_key.trim())
        .send()
        .map_err(|_| anyhow::anyhow!("无法获取皮可 AI 账户余额"))?;
    let status = resp.status().as_u16();
    if matches!(status, 401 | 403) {
        bail!("皮可 AI 授权已失效，请重新一键登录");
    }
    ensure!(status == 200, "获取皮可 AI 账户余额失败 (HTTP {status})");
    let json: Value = resp.json().context("账户余额响应格式无效")?;
    let user_id = json["user_id"].as_str().unwrap_or_default().to_owned();
    let display_name = json["profile"]["display_name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("皮可用户")
        .to_owned();
    let available_credits = json["available_credits"].as_f64().unwrap_or(0.0);
    let reserved_credits = json["reserved_credits"].as_f64().unwrap_or(0.0);
    let tier_name = json["tier"]["name"].as_str().unwrap_or_default().to_owned();
    Ok(PicccAccount {
        user_id,
        display_name,
        available_credits,
        reserved_credits,
        tier_name,
    })
}

pub fn fetch_chat_models(client: &Client, api_base: &str, api_key: &str) -> Result<Vec<PicccModel>> {
    let url = format!(
        "{}/models?category=chat&expand=capabilities&locale=zh-CN",
        api_base.trim_end_matches('/')
    );
    let resp = client
        .get(&url)
        .bearer_auth(api_key.trim())
        .send()
        .map_err(|_| anyhow::anyhow!("无法获取皮可 AI 模型列表"))?;
    let status = resp.status().as_u16();
    if matches!(status, 401 | 403) {
        bail!("皮可 AI 授权已失效，请重新一键登录");
    }
    ensure!(status == 200, "获取皮可 AI 模型列表失败 (HTTP {status})");
    let json: Value = resp.json().context("模型列表响应格式无效")?;
    let mut models = Vec::new();
    if let Some(items) = json["data"].as_array() {
        for item in items {
            let Some(id) = item["id"].as_str().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            if let Some(endpoints) = item["supported_endpoint_types"].as_array() {
                let supports_chat = endpoints.iter().any(|e| {
                    e.as_str()
                        .is_some_and(|p| p.trim_end_matches('/').ends_with("/chat/completions"))
                });
                if !endpoints.is_empty() && !supports_chat {
                    continue;
                }
            }
            let display_name = item["display_name"].as_str().unwrap_or(id).to_owned();
            let short_label = item["short_label"]
                .as_str()
                .unwrap_or(&display_name)
                .to_owned();
            let badge = item["badge"].as_str().unwrap_or_default().to_owned();
            let is_special_offer = item["is_special_offer"].as_bool().unwrap_or(false);
            let supports_thinking = item["chat_capabilities"]["supportsThinking"]
                .as_bool()
                .unwrap_or(false);
            models.push(PicccModel {
                id: id.to_owned(),
                display_name,
                short_label,
                badge,
                is_special_offer,
                supports_thinking,
            });
        }
    }
    sort_models(&mut models);
    if models.is_empty() {
        models.push(PicccModel::fallback_default());
    }
    Ok(models)
}

fn sort_models(models: &mut [PicccModel]) {
    models.sort_by_key(|m| {
        let id = m.id.to_ascii_lowercase();
        if id == DEFAULT_MODEL {
            (0, id)
        } else if id == "deepseek-v4-pro" {
            (1, id)
        } else if id.contains("deepseek") {
            (2, id)
        } else {
            (3, String::new())
        }
    });
}

#[cfg_attr(test, allow(dead_code))]
pub fn refresh_profile(
    api_base: &str,
    api_key: &str,
) -> Result<(PicccAccount, Vec<PicccModel>)> {
    let client = http_client(15)?;
    let account = fetch_account(&client, api_base, api_key)?;
    let models = fetch_chat_models(&client, api_base, api_key)
        .unwrap_or_else(|_| vec![PicccModel::fallback_default()]);
    Ok((account, models))
}

#[cfg_attr(test, allow(dead_code))]
pub fn revoke_self(api_base: &str, api_key: &str) {
    if api_key.trim().is_empty() {
        return;
    }
    if let Ok(client) = http_client(5) {
        let url = format!("{}/auth/client/revoke-self", api_base.trim_end_matches('/'));
        let _ = client.post(url).bearer_auth(api_key.trim()).send();
    }
}

pub fn run_device_login(
    api_base: &str,
    allowed_origin: &str,
    cancel: &AtomicBool,
    on_ready: impl FnOnce(PicccAuthInit),
) -> Result<PicccLoginResult> {
    run_device_login_with_step(api_base, allowed_origin, cancel, Duration::from_millis(100), on_ready)
}

fn run_device_login_with_step(
    api_base: &str,
    allowed_origin: &str,
    cancel: &AtomicBool,
    tick: Duration,
    on_ready: impl FnOnce(PicccAuthInit),
) -> Result<PicccLoginResult> {
    let client = http_client(20)?;
    let listener = NotifyListener::try_bind();
    let init = start_device_auth(
        &client,
        api_base,
        allowed_origin,
        listener.as_ref().map(|l| l.port),
    )?;
    let deadline = Instant::now() + Duration::from_secs(init.expires_in);
    let device_base = init.device_base.clone();
    let device_code = init.device_code.clone();
    let base_interval = Duration::from_secs(init.interval);
    on_ready(init);

    let mut wait = base_interval;
    let mut consecutive_errors = 0u32;

    loop {
        if cancel.load(Ordering::Acquire) {
            bail!("已取消皮可 AI 登录");
        }
        if Instant::now() >= deadline {
            bail!("授权已过期，请重新一键登录");
        }

        let until = (Instant::now() + wait).min(deadline);
        let mut notified = false;
        while Instant::now() < until {
            if cancel.load(Ordering::Acquire) {
                bail!("已取消皮可 AI 登录");
            }
            if listener.as_ref().is_some_and(NotifyListener::poll_notified) {
                notified = true;
                break;
            }
            std::thread::sleep(tick.min(until.saturating_duration_since(Instant::now())));
        }
        if cancel.load(Ordering::Acquire) {
            bail!("已取消皮可 AI 登录");
        }
        wait = base_interval;
        if notified {
            // Brief settle so the server commit is visible before token exchange.
            std::thread::sleep(Duration::from_millis(120));
        }

        match poll_device_token(&client, &device_base, &device_code) {
            Ok(PollOutcome::Pending) => {
                consecutive_errors = 0;
            }
            Ok(PollOutcome::Backoff(secs)) => {
                consecutive_errors = 0;
                wait = Duration::from_secs(secs);
            }
            Ok(PollOutcome::Approved(api_key)) => {
                let prefix = key_prefix(&api_key);
                let account = fetch_account(&client, api_base, &api_key).ok();
                let models = fetch_chat_models(&client, api_base, &api_key)
                    .unwrap_or_else(|_| vec![PicccModel::fallback_default()]);
                return Ok(PicccLoginResult {
                    api_key,
                    key_prefix: prefix,
                    account,
                    models,
                });
            }
            Ok(PollOutcome::Denied) => bail!("已取消皮可 AI 授权"),
            Ok(PollOutcome::Expired) => bail!("授权已过期，请重新一键登录"),
            Err(_) => {
                consecutive_errors += 1;
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    bail!("连接皮可 AI 授权服务失败，请稍后重试");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tiny_http::{Header, Response, Server};

    fn mock_server() -> (String, Server) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        (format!("http://{addr}"), server)
    }

    #[test]
    fn validates_verification_uri_and_portal_urls() {
        assert!(validate_verification_uri(
            "https://picccai.cn/authorize/device?user_code=PICC-1234-5678&auto=1&sig=abc",
            WEB_ORIGIN
        )
        .is_ok());
        assert!(validate_verification_uri(
            "https://evil.example/authorize/device?user_code=PICC-1234-5678",
            WEB_ORIGIN
        )
        .is_err());
        assert!(validate_verification_uri(
            "http://picccai.cn/authorize/device?user_code=PICC-1234-5678",
            WEB_ORIGIN
        )
        .is_err());
        assert!(validate_verification_uri(
            "https://picccai.cn/other/path",
            WEB_ORIGIN
        )
        .is_err());
        assert!(validate_verification_uri(
            "https://u:p@picccai.cn/authorize/device",
            WEB_ORIGIN
        )
        .is_err());
        assert!(is_allowed_portal_url(PRICING_URL));
        assert!(is_allowed_portal_url(BILLING_URL));
        assert!(!is_allowed_portal_url("https://evil.example/pricing"));
        assert!(!is_allowed_portal_url("http://picccai.cn/pricing"));
    }

    #[test]
    fn device_login_wakes_on_notify_port_and_sorts_deepseek_models() {
        let (origin, server) = mock_server();
        let api_base = format!("{origin}/v1");
        let server_origin = origin.clone();
        let notify_port = Arc::new(Mutex::new(None::<u16>));
        let port_for_srv = notify_port.clone();

        let srv_handle = std::thread::spawn(move || {
            let json_hdr = || Header::from_bytes("Content-Type", "application/json").unwrap();
            let mut req1 = server.recv().unwrap();
            assert_eq!(req1.url(), "/open-api/device/authorization");
            let mut body = String::new();
            req1.as_reader().read_to_string(&mut body).unwrap();
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["clientId"], "flashnote");
            assert_eq!(parsed["autoApprove"], true);
            let port = parsed["notifyPort"].as_u64().expect("notifyPort expected") as u16;
            *port_for_srv.lock().unwrap() = Some(port);

            let resp = serde_json::json!({
                "deviceCode": "dev_123",
                "userCode": "PICC-ABCD-EFGH",
                "verificationUri": format!("{server_origin}/authorize/device?user_code=PICC-ABCD-EFGH&auto=1"),
                "expiresIn": 60,
                "interval": 10
            });
            req1.respond(Response::from_string(resp.to_string()).with_header(json_hdr()))
                .unwrap();

            // Simulate browser waking up local notify listener before 10s poll interval expires.
            let _ = reqwest::blocking::Client::new()
                .post(format!("http://127.0.0.1:{port}/piccc/auth/notify"))
                .send();

            let req2 = server.recv().unwrap();
            assert_eq!(req2.url(), "/open-api/device/token");
            let tok = serde_json::json!({
                "status": "approved",
                "apiKey": "pk_live_1234567890abcdef"
            });
            req2.respond(Response::from_string(tok.to_string()).with_header(json_hdr()))
                .unwrap();

            let req3 = server.recv().unwrap();
            assert_eq!(req3.url(), "/v1/account/balance");
            let bal = serde_json::json!({
                "user_id": "u_1",
                "available_credits": 128.5,
                "reserved_credits": 0.0,
                "profile": { "display_name": "测试用户" },
                "tier": { "name": "标准会员" }
            });
            req3.respond(Response::from_string(bal.to_string()).with_header(json_hdr()))
                .unwrap();

            let req4 = server.recv().unwrap();
            assert!(req4.url().starts_with("/v1/models"));
            let models = serde_json::json!({
                "data": [
                    { "id": "gpt-6-luna", "display_name": "GPT-6 Luna", "supported_endpoint_types": ["/v1/chat/completions"] },
                    { "id": "deepseek-v4-pro", "display_name": "DeepSeek V4 Pro", "supported_endpoint_types": ["/v1/chat/completions"] },
                    { "id": "image-only", "display_name": "Img", "supported_endpoint_types": ["/v1/images/generations"] },
                    { "id": "deepseek-v4.1-flash", "display_name": "DeepSeek V4.1 Flash", "supported_endpoint_types": ["/v1/chat/completions"], "chat_capabilities": { "supportsThinking": true } }
                ]
            });
            req4.respond(Response::from_string(models.to_string()).with_header(json_hdr()))
                .unwrap();
        });

        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let mut seen_code = String::new();
        let res = run_device_login_with_step(
            &api_base,
            &origin,
            &cancel,
            Duration::from_millis(20),
            |init| {
                seen_code = init.user_code;
            },
        )
        .unwrap();
        srv_handle.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(3), "expected fast notify wakeup");
        assert_eq!(seen_code, "PICC-ABCD-EFGH");
        assert_eq!(res.api_key, "pk_live_1234567890abcdef");
        assert_eq!(res.key_prefix, "pk_live_1234…");
        assert!(notify_port.lock().unwrap().is_some());
        let acc = res.account.unwrap();
        assert_eq!(acc.display_name, "测试用户");
        assert!((acc.available_credits - 128.5).abs() < 0.001);
        assert_eq!(
            res.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["deepseek-v4.1-flash", "deepseek-v4-pro", "gpt-6-luna"]
        );
    }

    #[test]
    fn device_login_falls_back_to_v1_device_when_open_api_returns_404() {
        let (origin, server) = mock_server();
        let api_base = format!("{origin}/v1");
        let server_origin = origin.clone();

        let srv_handle = std::thread::spawn(move || {
            let json_hdr = || Header::from_bytes("Content-Type", "application/json").unwrap();
            let req1 = server.recv().unwrap();
            assert_eq!(req1.url(), "/open-api/device/authorization");
            req1.respond(Response::from_string("{}").with_status_code(404))
                .unwrap();

            let req2 = server.recv().unwrap();
            assert_eq!(req2.url(), "/v1/device/authorization");
            let resp = serde_json::json!({
                "deviceCode": "dev_v1",
                "userCode": "PICC-V100-0001",
                "verificationUri": format!("{server_origin}/authorize/device?user_code=PICC-V100-0001"),
                "expiresIn": 30,
                "interval": 2
            });
            req2.respond(Response::from_string(resp.to_string()).with_header(json_hdr()))
                .unwrap();

            let req3 = server.recv().unwrap();
            assert_eq!(req3.url(), "/v1/device/token");
            req3.respond(
                Response::from_string(
                    serde_json::json!({ "status": "approved", "apiKey": "pk_live_v1_fallback" })
                        .to_string(),
                )
                .with_header(json_hdr()),
            )
            .unwrap();

            if let Ok(Some(req4)) = server.recv_timeout(Duration::from_secs(2)) {
                req4.respond(Response::from_string("{}").with_status_code(500)).unwrap();
            }
            if let Ok(Some(req5)) = server.recv_timeout(Duration::from_secs(2)) {
                req5.respond(Response::from_string("{}").with_status_code(500)).unwrap();
            }
        });

        let cancel = AtomicBool::new(false);
        let res = run_device_login_with_step(
            &api_base,
            &origin,
            &cancel,
            Duration::from_millis(20),
            |init| {
                assert!(init.device_base.ends_with("/v1/device"));
            },
        )
        .unwrap();
        srv_handle.join().unwrap();
        assert_eq!(res.api_key, "pk_live_v1_fallback");
    }

    #[test]
    fn device_login_polling_fallback_handles_pending_then_approved() {
        let (origin, server) = mock_server();
        let api_base = format!("{origin}/v1");
        let server_origin = origin.clone();

        let srv_handle = std::thread::spawn(move || {
            let json_hdr = || Header::from_bytes("Content-Type", "application/json").unwrap();
            let req1 = server.recv().unwrap();
            let resp = serde_json::json!({
                "deviceCode": "dev_poll",
                "userCode": "PICC-POLL-0001",
                "verificationUri": format!("{server_origin}/authorize/device?user_code=PICC-POLL-0001"),
                "expiresIn": 30,
                "interval": 2
            });
            req1.respond(Response::from_string(resp.to_string()).with_header(json_hdr()))
                .unwrap();

            let req2 = server.recv().unwrap();
            req2.respond(
                Response::from_string(serde_json::json!({ "status": "pending" }).to_string())
                    .with_header(json_hdr()),
            )
            .unwrap();

            let req3 = server.recv().unwrap();
            req3.respond(
                Response::from_string(
                    serde_json::json!({ "status": "approved", "apiKey": "pk_live_fallback" }).to_string(),
                )
                .with_header(json_hdr()),
            )
            .unwrap();

            // account/balance & models fail -> should still succeed with fallback model
            if let Ok(Some(req4)) = server.recv_timeout(Duration::from_secs(2)) {
                req4.respond(Response::from_string("{}").with_status_code(500)).unwrap();
            }
            if let Ok(Some(req5)) = server.recv_timeout(Duration::from_secs(2)) {
                req5.respond(Response::from_string("{}").with_status_code(500)).unwrap();
            }
        });

        let cancel = AtomicBool::new(false);
        let res = run_device_login_with_step(
            &api_base,
            &origin,
            &cancel,
            Duration::from_millis(20),
            |_| {},
        )
        .unwrap();
        srv_handle.join().unwrap();
        assert_eq!(res.api_key, "pk_live_fallback");
        assert!(res.account.is_none());
        assert_eq!(res.models[0].id, DEFAULT_MODEL);
    }

    #[test]
    fn device_login_handles_denied_expired_and_cancel() {
        for (status_str, expected_msg) in [
            ("denied", "已取消皮可 AI 授权"),
            ("expired", "授权已过期"),
        ] {
            let (origin, server) = mock_server();
            let api_base = format!("{origin}/v1");
            let server_origin = origin.clone();
            let status_owned = status_str.to_owned();
            let srv = std::thread::spawn(move || {
                let json_hdr = || Header::from_bytes("Content-Type", "application/json").unwrap();
                let req1 = server.recv().unwrap();
                let resp = serde_json::json!({
                    "deviceCode": "dev_err",
                    "userCode": "PICC-ERR1-0001",
                    "verificationUri": format!("{server_origin}/authorize/device?user_code=PICC-ERR1-0001"),
                    "expiresIn": 30,
                    "interval": 2
                });
                req1.respond(Response::from_string(resp.to_string()).with_header(json_hdr()))
                    .unwrap();
                let req2 = server.recv().unwrap();
                req2.respond(
                    Response::from_string(serde_json::json!({ "status": status_owned }).to_string())
                        .with_header(json_hdr()),
                )
                .unwrap();
            });
            let cancel = AtomicBool::new(false);
            let err = run_device_login_with_step(
                &api_base,
                &origin,
                &cancel,
                Duration::from_millis(20),
                |_| {},
            )
            .unwrap_err();
            srv.join().unwrap();
            assert!(err.to_string().contains(expected_msg), "got: {err}");
        }

        // Cancel immediately after auth init
        let (origin, server) = mock_server();
        let api_base = format!("{origin}/v1");
        let server_origin = origin.clone();
        let srv = std::thread::spawn(move || {
            let json_hdr = || Header::from_bytes("Content-Type", "application/json").unwrap();
            let req1 = server.recv().unwrap();
            let resp = serde_json::json!({
                "deviceCode": "dev_cancel",
                "userCode": "PICC-CNCL-0001",
                "verificationUri": format!("{server_origin}/authorize/device?user_code=PICC-CNCL-0001"),
                "expiresIn": 30,
                "interval": 5
            });
            req1.respond(Response::from_string(resp.to_string()).with_header(json_hdr()))
                .unwrap();
        });
        let cancel = AtomicBool::new(false);
        let err = run_device_login_with_step(
            &api_base,
            &origin,
            &cancel,
            Duration::from_millis(10),
            |_| cancel.store(true, Ordering::Release),
        )
        .unwrap_err();
        srv.join().unwrap();
        assert!(err.to_string().contains("已取消"), "got: {err}");
    }
}
