//! Parse both OpenAI SSE and non-streaming responses. Only assistant text is
//! forwarded to the UI. Tool arguments and reasoning never reach the renderer.
use super::{Event, Reply, Result, Value, ensure, interrupted, tools::Call};
use anyhow::{Context, bail};
use reqwest::{
    blocking::{Client, Response},
    redirect::Policy,
};
use std::{
    io::{BufRead, BufReader, Read},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{atomic::AtomicBool, mpsc::SyncSender},
    time::Duration,
};
use url::Url;

#[cfg(test)]
mod tests;

pub(super) const MAX_OUTPUT: usize = 2 * 1024 * 1024;
const MAX_WIRE: u64 = 16 * 1024 * 1024;
const MAX_EVENT: usize = 3 * 1024 * 1024;
const MAX_REASONING: usize = 256 * 1024;
const MAX_CALL_INDEX: u64 = 32;

pub(super) fn endpoint(endpoint: &str) -> Result<(Url, bool)> {
    let mut url = Url::parse(endpoint.trim()).context("请填写完整的 AI 服务地址")?;
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "AI 服务地址不能含有凭据、查询参数或片段"
    );
    let host = url.host_str().context("AI 服务地址没有主机名")?;
    let local = crate::services::is_local_or_private_host(host);
    ensure!(
        url.scheme() == "https" || (local && url.scheme() == "http"),
        "公网服务须使用 HTTPS，本机和局域网可使用 HTTP"
    );
    let path = url.path().trim_end_matches('/');
    let path = if path.is_empty() {
        "/v1/chat/completions".to_owned()
    } else if path.ends_with("/chat/completions") {
        path.to_owned()
    } else {
        format!("{path}/chat/completions")
    };
    url.set_path(&path);
    Ok((url, local))
}

pub(super) fn client(local: bool) -> Result<Client> {
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(180));
    if local {
        builder = builder.no_proxy().resolve_to_addrs(
            "localhost",
            &[
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
            ],
        );
    }
    builder.build().context("初始化 AI 连接失败")
}

pub(super) enum ResponseKind {
    Answer(Response),
    NoTools,
    NoUsage,
}

// Diagnose only named fields on bounded 400/422 responses. A provider can
// echo the document in an error, including apparent service diagnostics.
fn unsupported_option(body: &str) -> Option<&'static str> {
    let body = body.trim();
    let parsed = serde_json::from_str::<Value>(body).ok();
    let mut param = None;
    let mut unsupported = false;
    let message = if let Some(value) = &parsed {
        let error = if let Some(error) = value.get("error") {
            if value
                .as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "error" | "request_id" | "id"))
            {
                return None;
            }
            error
        } else {
            value
        };
        if let Some(text) = error.as_str() {
            text
        } else {
            // Reject nested errors, filter results, permission codes and
            // other ambiguous envelopes instead of retrying with fewer fields.
            if error.as_object()?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "type" | "code" | "message" | "param" | "request_id"
                )
            }) {
                return None;
            }
            for key in ["type", "code"] {
                if error[key].is_null() {
                    continue;
                }
                match error[key].as_str()? {
                    "unsupported_parameter" | "unknown_parameter" | "unsupported_feature" => {
                        unsupported = true
                    }
                    "invalid_request_error"
                    | "bad_request_error"
                    | "invalid_request"
                    | "api_error" => {}
                    _ => return None,
                }
            }
            if !error["param"].is_null() {
                param = Some(error["param"].as_str()?);
            }
            if error["message"].is_null() {
                ""
            } else {
                error["message"].as_str()?
            }
        }
    } else {
        body
    };
    let message = message
        .trim()
        .trim_end_matches('.')
        .replace(['\'', '"', '\u{0060}'], "");
    for (option, field) in [
        ("stream_options", "stream_options"),
        ("stream_options", "stream_options.include_usage"),
        ("stream_options", "include_usage"),
        ("tools", "tools"),
        ("tools", "function calling"),
        ("reasoning_effort", "reasoning_effort"),
        ("thinking", "thinking"),
    ] {
        if param.is_some_and(|p| p != field && p != option) {
            continue;
        }
        if (unsupported && param.is_some() && message.is_empty())
            || (matches!(option, "thinking" | "reasoning_effort")
                && (message == format!("invalid {field}")
                    || message.starts_with(&format!("invalid {field} "))))
            || message == format!("{field} not supported")
            || message == format!("{field} is not supported")
            || message == format!("{field} are not supported")
            || message == format!("unsupported parameter: {field}")
            || message == format!("unknown parameter: {field}")
            || message == format!("unrecognized request argument supplied: {field}")
            || message == format!("this model does not support {field}")
            || message == format!("unsupported parameter: {field} is not supported with this model")
        {
            return Some(option);
        }
    }
    None
}

pub(super) fn send(client: &Client, url: &Url, key: &str, payload: &Value) -> Result<ResponseKind> {
    let mut req = client.post(url.clone()).json(payload);
    if !key.trim().is_empty() {
        req = req.bearer_auth(key.trim());
    }
    let response = req.send().map_err(|e| {
        if e.is_timeout() {
            anyhow::anyhow!("AI 服务请求超时")
        } else {
            anyhow::anyhow!("无法连接 AI 服务，请检查服务地址、网络与证书")
        }
    })?;
    let status = response.status().as_u16();
    match status {
        200 => return Ok(ResponseKind::Answer(response)),
        206 => bail!("AI 数据流提前结束，未确认回复完整"),
        300..=399 => bail!("为避免将内容发送到其他地址，已阻止 AI 服务重定向"),
        401 | 403 => bail!("AI 身份验证失败，请检查密钥和模型权限"),
        402 => bail!("AI 账户余额不足，请充值后重试"),
        404 => bail!("找不到 AI 服务或模型，请核对地址和模型名称"),
        429 => bail!("AI 服务限流或配额不足，请稍后重试"),
        400 | 422 => {
            // Compatibility retries are restricted to rejected optional fields.
            // Never display a server's body, which can contain a prompt or key.
            let mut error = String::new();
            ensure!(
                response.take(8193).read_to_string(&mut error).is_ok() && error.len() <= 8192,
                "AI 服务请求失败 (HTTP {status})"
            );
            error.make_ascii_lowercase();
            match unsupported_option(&error) {
                Some("stream_options") if payload.get("stream_options").is_some() => {
                    return Ok(ResponseKind::NoUsage);
                }
                Some("tools") if payload.get("tools").is_some() => {
                    return Ok(ResponseKind::NoTools);
                }
                Some(field @ ("thinking" | "reasoning_effort")) if payload.get(field).is_some() => {
                    bail!("模型不支持当前思考模式，请改用自动");
                }
                _ => {}
            }
        }
        _ => {}
    }
    bail!("AI 服务请求失败 (HTTP {status})")
}

#[derive(Default)]
pub(super) struct Generation {
    pub content: String,
    pub reasoning: String,
    pub calls: Vec<Call>,
}

pub(super) struct Stream<'a> {
    cancel: &'a AtomicBool,
    // A replacement has no UI channel. In that mode require an explicit
    // success signal, text only, and a clean transport EOF.
    emit: Option<&'a SyncSender<Event>>,
    tools: bool,
    output: Generation,
    finished: bool,
    done: bool,
    prompt: u64,
    cached: u64,
    cache_reported: bool,
    completion: u64,
    thinking_started: Option<std::time::Instant>,
    thinking_ms: u64,
}

// Only protocol metadata carries moderation signals. Never search the
// selection, model text, tool arguments or an echoed document for phrases.
fn refused(marker: &str) -> bool {
    matches!(
        marker,
        "refusal"
            | "refused"
            | "blocked"
            | "safety"
            | "content_filter"
            | "content_filtered"
            | "content_policy_violation"
            | "response.refusal.delta"
            | "response.refusal.done"
    )
}

fn validate_envelope(value: &Value) -> Result<()> {
    ensure!(
        value["error"].is_null()
            && (value["errors"].is_null() || value["errors"].as_array().is_some_and(Vec::is_empty))
            && value["incomplete_details"].is_null()
            && value["truncated"] != true
            && !matches!(
                value["status"]
                    .as_str()
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("failed" | "incomplete" | "cancelled" | "canceled" | "error")
            )
            && !matches!(
                value["type"].as_str(),
                Some("error" | "response.failed" | "response.incomplete")
            ),
        "AI 服务返回错误，请检查模型、权限或配额"
    );
    ensure!(
        (value["refusal"].is_null()
            || value["refusal"] == false
            || value["refusal"].as_str() == Some(""))
            && !["type", "status", "code"].iter().any(|&key| value[key]
                .as_str()
                .is_some_and(|s| refused(&s.to_ascii_lowercase()))),
        "模型拒绝了请求，未返回可用正文"
    );
    let blocked = |v: &Value| {
        let filters = &v["content_filter_results"];
        filters["filtered"] == true
            || filters
                .as_object()
                .is_some_and(|r| r.values().any(|v| v["filtered"] == true))
    };
    ensure!(
        value["blocked"] != true
            && value["filtered"] != true
            && !blocked(value)
            && !value["prompt_filter_results"]
                .as_array()
                .is_some_and(|a| a.iter().any(blocked)),
        "服务已停止生成此内容"
    );
    Ok(())
}

impl<'a> Stream<'a> {
    pub(super) fn new(cancel: &'a AtomicBool, emit: &'a SyncSender<Event>, tools: bool) -> Self {
        Self {
            emit: Some(emit),
            tools,
            ..Self::replacement(cancel)
        }
    }

    pub(super) fn replacement(cancel: &'a AtomicBool) -> Self {
        Self {
            cancel,
            emit: None,
            tools: false,
            output: Generation::default(),
            finished: false,
            done: false,
            prompt: 0,
            cached: 0,
            cache_reported: false,
            completion: 0,
            thinking_started: None,
            thinking_ms: 0,
        }
    }

    fn send_thinking(&mut self, delta: &str) -> Result<()> {
        interrupted(self.cancel)?;
        if delta.is_empty() || self.emit.is_none() {
            return Ok(());
        }
        ensure!(
            self.output.reasoning.len() + delta.len() <= MAX_REASONING,
            "模型思考内容过长，请降低思考强度"
        );
        self.thinking_started
            .get_or_insert_with(std::time::Instant::now);
        self.output.reasoning.push_str(delta);
        if let Some(tx) = self.emit {
            tx.send(Event::Thinking(delta.to_owned()))
                .map_err(|_| anyhow::anyhow!("AI 操作已取消"))?;
        }
        Ok(())
    }

    fn send(&mut self, delta: &str) -> Result<()> {
        interrupted(self.cancel)?;
        if delta.is_empty() {
            return Ok(());
        }
        if let Some(start) = self.thinking_started.take() {
            self.thinking_ms = self
                .thinking_ms
                .saturating_add(start.elapsed().as_millis() as u64);
        }
        ensure!(
            !self.finished && !delta.contains('\0'),
            "模型未正常完成文本生成"
        );
        ensure!(
            self.output.content.len() + delta.len() <= MAX_OUTPUT,
            "AI 返回内容超过 2 MiB，已停止接收"
        );
        self.output.content.push_str(delta);
        if let Some(tx) = self.emit {
            tx.send(Event::Delta(delta.to_owned()))
                .map_err(|_| anyhow::anyhow!("AI 操作已取消"))?;
        }
        Ok(())
    }

    fn usage(&mut self, v: &Value) {
        let hit = v["prompt_cache_hit_tokens"]
            .as_u64()
            .or_else(|| v["prompt_tokens_details"]["cached_tokens"].as_u64())
            .or_else(|| v["input_tokens_details"]["cached_tokens"].as_u64());
        self.cache_reported |= hit.is_some();
        let hit = hit.unwrap_or_default();
        let total = v["prompt_tokens"]
            .as_u64()
            .or_else(|| v["input_tokens"].as_u64())
            .unwrap_or_else(|| {
                hit.saturating_add(v["prompt_cache_miss_tokens"].as_u64().unwrap_or_default())
            });
        // Some servers include the cumulative counts on every chunk.
        self.prompt = self.prompt.max(total);
        self.cached = self.cached.max(hit.min(total));
        self.completion = self.completion.max(
            v["completion_tokens"]
                .as_u64()
                .or_else(|| v["output_tokens"].as_u64())
                .unwrap_or_default(),
        );
    }

    fn event(&mut self, data: &str) -> Result<()> {
        ensure!(!self.done, "AI 数据流中断");
        if data.trim() == "[DONE]" {
            // [DONE] closes the stream, but it cannot establish *why*
            // generation ended. A direct edit needs a successful finish.
            self.done = true;
            return Ok(());
        }
        let response: Value =
            serde_json::from_str(data).map_err(|_| anyhow::anyhow!("AI 返回了无效的 JSON"))?;
        validate_envelope(&response)?;
        if let Some(v) = response.get("usage") {
            self.usage(v);
        }
        let choices = response["choices"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let Some(choice) = choices.first() else {
            ensure!(
                response.get("usage").is_some() || response.get("prompt_filter_results").is_some(),
                "AI 服务未返回可用结果"
            );
            let finished = self.finish(&response)?;
            self.finished |= finished;
            return Ok(());
        };
        ensure!(
            choices.len() == 1
                && choice.get("index").is_none_or(|i| i == 0)
                && (choice["delta"].is_null() || choice["message"].is_null()),
            "AI 服务未返回可用结果"
        );
        let delta = choice
            .get("delta")
            .filter(|v| !v.is_null())
            .or_else(|| choice.get("message"))
            .unwrap_or(choice);
        validate_envelope(choice)?;
        validate_envelope(delta)?;
        if self.emit.is_none() {
            ensure!(
                delta
                    .get("role")
                    .is_none_or(|r| r.is_null() || r == "assistant")
                    && delta["function_call"].is_null()
                    && (delta["tool_calls"].is_null()
                        || delta["tool_calls"].as_array().is_some_and(Vec::is_empty)),
                "模型未正常完成文本生成"
            );
        }
        if self.emit.is_some() {
            for field in ["reasoning_content", "reasoning", "thought"] {
                if let Some(s) = delta[field].as_str() {
                    self.send_thinking(s)?;
                }
            }
        }
        if self.tools {
            ensure!(
                delta
                    .get("role")
                    .is_none_or(|role| role.is_null() || role == "assistant"),
                "AI 返回了无效的工具调用"
            );
            if let Some(calls) = delta["tool_calls"].as_array() {
                for (i, part) in calls.iter().enumerate() {
                    validate_envelope(part)?;
                    let index = part["index"].as_u64().unwrap_or(i as u64);
                    ensure!(index < MAX_CALL_INDEX, "AI 工具调用次数已达上限");
                    let index = index as usize;
                    if index >= self.output.calls.len() {
                        self.output.calls.resize_with(index + 1, Call::default);
                    }
                    self.output.calls[index].push(part)?;
                }
            }
        }
        // Check the whole chunk before forwarding any text from it. A
        // provider may attach a filter result to its final content delta.
        let mut finished = false;
        for source in [choice, delta, &response] {
            finished |= self.finish(source)?;
        }
        let content = delta.get("content").or_else(|| choice.get("text"));
        if let Some(parts) = content.and_then(Value::as_array) {
            parts.iter().try_for_each(validate_envelope)?;
            for part in parts {
                if matches!(part["type"].as_str(), Some("text" | "output_text"))
                    && let Some(s) = part["text"].as_str()
                {
                    self.send(s)?;
                } else if self.emit.is_some()
                    && matches!(part["type"].as_str(), Some("thinking" | "reasoning"))
                    && let Some(s) = part["text"].as_str().or_else(|| part["thinking"].as_str())
                {
                    self.send_thinking(s)?;
                } else if self.emit.is_none()
                    && !matches!(part["type"].as_str(), Some("thinking" | "reasoning"))
                {
                    bail!("AI 未返回可直接替换的纯文本");
                }
            }
        } else if let Some(s) = content.and_then(Value::as_str) {
            self.send(s)?;
        } else if self.emit.is_none() && content.is_some_and(|v| !v.is_null()) {
            bail!("AI 未返回可直接替换的纯文本");
        }
        self.finished |= finished;
        Ok(())
    }

    fn finish(&self, entry: &Value) -> Result<bool> {
        let mut finished = false;
        for key in [
            "finish_reason",
            "finishReason",
            "stop_reason",
            "native_finish_reason",
        ] {
            let Some(reason) = entry.get(key).filter(|v| !v.is_null()) else {
                continue;
            };
            if key == "stop_reason" && reason.is_number() {
                continue;
            }
            let Some(reason) = reason.as_str() else {
                bail!("模型未正常完成文本生成")
            };
            match reason.to_ascii_lowercase().as_str() {
                "stop" | "end_turn" | "stop_sequence" => finished = true,
                "tool_calls" if self.tools && !self.output.calls.is_empty() => finished = true,
                "length" | "max_tokens" | "max_output_tokens" | "model_context_window_exceeded" => {
                    bail!("AI 回复达到模型长度限制，结果不完整")
                }
                marker if refused(marker) => bail!("服务已停止生成此内容"),
                "error" | "failed" | "incomplete" | "cancelled" | "canceled" | "tool_calls"
                | "function_call" => bail!("模型未正常完成文本生成"),
                _ if key == "native_finish_reason" || key == "stop_reason" => {}
                _ => bail!("模型未正常完成文本生成"),
            }
        }
        Ok(finished)
    }

    pub(super) fn read(mut self, source: impl Read, reply: &mut Reply) -> Result<Generation> {
        let mut input = BufReader::new(source.take(MAX_WIRE + 1));
        let mut bytes = 0u64;
        let mut line = String::new();
        let mut data = String::new();
        let mut plain_json = false;
        loop {
            interrupted(self.cancel)?;
            line.clear();
            let n = (&mut input)
                .take((MAX_EVENT + 1) as u64)
                .read_line(&mut line)
                .map_err(|_| anyhow::anyhow!("AI 数据流中断"))?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            ensure!(bytes <= MAX_WIRE && n <= MAX_EVENT, "AI 数据流超过限制");
            let line = line
                .trim_end_matches(['\r', '\n'])
                .trim_start_matches('\u{feff}');
            if plain_json || (data.is_empty() && line.trim_start().starts_with('{')) {
                plain_json = true;
                data.push_str(line);
                data.push('\n');
            } else if let Some(fragment) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(fragment.strip_prefix(' ').unwrap_or(fragment));
            } else if line.is_empty() && !data.is_empty() {
                self.event(&data)?;
                data.clear();
                if self.done && self.emit.is_some() && self.output.calls.is_empty() {
                    break;
                }
            } else if let Some(event) = line.strip_prefix("event:") {
                ensure!(
                    !refused(event.trim())
                        && !matches!(
                            event.trim(),
                            "error" | "response.failed" | "response.incomplete"
                        ),
                    "AI 服务返回错误，请检查模型、权限或配额"
                );
            } else if self.emit.is_none()
                && !line.is_empty()
                && !line.starts_with(':')
                && !line.starts_with("id:")
                && !line.starts_with("retry:")
            {
                bail!("AI 数据流中断");
            }
            ensure!(data.len() <= MAX_EVENT, "AI 数据流超过限制");
        }
        if !data.trim().is_empty() {
            self.event(&data)?;
        }
        interrupted(self.cancel)?;
        self.output.calls.retain(|c| !c.name.is_empty());
        for (i, call) in self.output.calls.iter_mut().enumerate() {
            call.ensure_id(i);
        }
        ensure!(
            !self.output.content.trim().is_empty() || !self.output.calls.is_empty(),
            "模型没有返回文字"
        );
        ensure!(
            self.finished
                || (self.emit.is_some()
                    && (self.output.calls.is_empty() || self.tools)
                    && (self.done || plain_json)),
            "AI 数据流提前结束，未确认回复完整"
        );
        if self.emit.is_none() {
            let text = self.output.content.trim_start();
            ensure!(
                !text.starts_with("<think>") && !text.contains("</think>"),
                "AI 未返回可直接替换的纯文本"
            );
        }
        if let Some(start) = self.thinking_started.take() {
            self.thinking_ms = self
                .thinking_ms
                .saturating_add(start.elapsed().as_millis() as u64);
        }
        reply.thinking_ms = reply.thinking_ms.saturating_add(self.thinking_ms);
        reply.prompt_tokens = reply.prompt_tokens.saturating_add(self.prompt);
        reply.cached_tokens = reply.cached_tokens.saturating_add(self.cached);
        reply.cache_reported |= self.cache_reported;
        reply.completion_tokens = reply.completion_tokens.saturating_add(self.completion);
        Ok(self.output)
    }
}
