use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};
use wire::{MAX_OUTPUT, Stream, endpoint as completion_url};
mod edits;
mod selection;

fn chat(
    endpoint: String,
    model: String,
    key: String,
    instruction: String,
    selection: String,
    cancel: Arc<AtomicBool>,
    mut emit: impl FnMut(String),
) -> Result<()> {
    run(
        Request {
            endpoint,
            model,
            key,
            instruction,
            selection: selection.into(),
            document: Arc::default(),
            meta: DocMeta {
                scope: ContextScope::Selection,
                ..DocMeta::default()
            },
            thinking: Thinking::Auto,
            agent: false,
            writable: false,
            history: Vec::new(),
            references: Vec::new(),
            library: None,
        },
        cancel,
        |event| {
            if let Event::Delta(s) = event {
                emit(s)
            }
        },
    )?;
    Ok(())
}

fn listener(status: &'static str, body: &'static str) -> (String, thread::JoinHandle<Value>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", server.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let (mut connection, _) = server.accept().unwrap();
        let mut input = BufReader::new(&mut connection);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert!(input.read_line(&mut headers).unwrap() > 0);
        }
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
        let lower = headers.to_lowercase();
        assert!(lower.contains("authorization: bearer fake-key"));
        let n: usize = lower
            .lines()
            .find_map(|s| s.strip_prefix("content-length:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut data = vec![0; n];
        input.read_exact(&mut data).unwrap();
        let headers = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        connection.write_all(headers.as_bytes()).unwrap();
        for chunk in body.as_bytes().chunks(5) {
            if connection.write_all(chunk).is_err() {
                break;
            }
        }
        serde_json::from_slice(&data).unwrap()
    });
    (endpoint, worker)
}

#[test]
fn exact_payload_deltas_and_redirect() {
    let stream = concat!(
        ": heartbeat\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"你好 \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"🌏\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    for status in ["200 OK", "307 Temporary Redirect", "401 Unauthorized"] {
        let (endpoint, worker) = listener(status, stream);
        let mut chunks = vec![];
        let answer = chat(
            endpoint,
            "test".into(),
            "fake-key".into(),
            "翻译".into(),
            "hello".into(),
            Arc::default(),
            |s| chunks.push(s),
        );
        let payload = worker.join().unwrap();
        assert_eq!(payload["model"], "test");
        assert_eq!(payload["stream"], true);
        assert!(payload.get("tools").is_none());
        let user_msg = payload["messages"][1]["content"].as_str().unwrap();
        assert!(user_msg.contains("<<<EDITOR_SELECTION>>>\nhello\n<<<END_EDITOR_SELECTION>>>"));
        assert!(user_msg.ends_with("翻译"));
        if status.starts_with("200") {
            answer.unwrap();
            assert_eq!(chunks, ["你好 ", "🌏"]);
        } else {
            let msg = answer.unwrap_err().to_string();
            assert!(msg.contains(if status.starts_with("307") {
                "重定向"
            } else {
                "身份验证"
            }));
            assert!(!msg.contains("fake-key") && chunks.is_empty());
        }
    }
}

#[test]
fn refuse_invalid_ai_endpoints_and_incomplete_or_cancelled_streams() {
    for bad in [
        "http://example.org",
        "file:///c:/x",
        "https://user:pass@example.org",
        "https://example.org/?api_key=1",
    ] {
        assert!(completion_url(bad).is_err());
    }
    for local in [
        "http://[::1]:11434",
        "http://localhost:11434/v1/",
        "http://127.0.0.1:11434/v1/chat/completions",
    ] {
        let (url, is_local) = completion_url(local).unwrap();
        assert!(is_local);
        assert_eq!(url.path(), "/v1/chat/completions");
    }
    let stop = Arc::new(AtomicBool::new(true));
    assert!(
        chat(
            "http://localhost:11434".into(),
            "x".into(),
            String::new(),
            "指令".into(),
            "内容".into(),
            stop,
            |_| panic!()
        )
        .is_err()
    );
    let (tx, rx) = mpsc::sync_channel(1);
    let cancel = AtomicBool::new(false);
    let stream = Stream::new(&cancel, &tx, false);
    assert!(
        stream
            .read(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".as_slice(),
                &mut Reply::default()
            )
            .is_err()
    );
    assert!(matches!(rx.recv().unwrap(), Event::Delta(s) if s == "partial"));
}

#[test]
fn ai_streams_thinking_and_does_not_echo_error_payloads() {
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::sync_channel(8);
    let stream = Stream::new(&cancel, &tx, false);
    let events = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think1\",\"thought\":\"think2\",\"tool_calls\":[{\"name\":\"x\"}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"text\",\"text\":\"alpha\"},",
        "{\"type\":\"image_url\",\"text\":\"hidden\"},{\"type\":\"output_text\",\"text\":\"beta\"}]}}]}\n\n",
        "data: {\"usage\":{\"total_tokens\":17},\"choices\":[]}\n\n",
        "data: [DONE]\n\n"
    );
    stream
        .read(events.as_bytes(), &mut Reply::default())
        .unwrap();
    let got: Vec<_> = rx.try_iter().collect();
    assert!(matches!(&got[0], Event::Thinking(s) if s == "think1"));
    assert!(matches!(&got[1], Event::Thinking(s) if s == "think2"));
    assert!(matches!(&got[2], Event::Delta(s) if s == "alpha"));
    assert!(matches!(&got[3], Event::Delta(s) if s == "beta"));

    for bad in [
        r#"{"error":{"message":"private API key and note text"}}"#,
        r#"{"choices":[{"finish_reason":"content_filter","error":"private"}]}"#,
        r#"{"choices":[{"finish_reason":"length"}]}"#,
        r#"{"choices":[{"finish_reason":"tool_calls"}]}"#,
        "{private malformed json",
    ] {
        let err = Stream::new(&cancel, &tx, false)
            .read(bad.as_bytes(), &mut Reply::default())
            .err()
            .unwrap();
        assert!(!format!("{err:#}").contains("private"));
    }
    assert!(rx.try_recv().is_err());
    let too_large =
        json!({"choices":[{"delta":{"content":"x".repeat(MAX_OUTPUT + 1)}}]}).to_string();
    assert!(
        Stream::new(&cancel, &tx, false)
            .read(too_large.as_bytes(), &mut Reply::default())
            .is_err()
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn ai_rejects_oversize_and_header_injection_before_connecting() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    for (model, key, command, selection) in [
        ("m".repeat(257), "".into(), "test".into(), "".into()),
        (
            "m".into(),
            "secret\r\nbad-header: yes".into(),
            "test".into(),
            "".into(),
        ),
        (
            "m".into(),
            "k".into(),
            "x".repeat(MAX_INSTRUCTION + 1),
            "".into(),
        ),
        (
            "m".into(),
            "k".into(),
            "test".into(),
            "x".repeat(MAX_SELECTION + 1),
        ),
    ] {
        let error = chat(
            url.clone(),
            model,
            key,
            command,
            selection,
            Arc::default(),
            |_| panic!(),
        )
        .unwrap_err();
        assert!(!format!("{error:#}").contains("secret"));
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn ai_cancellation_does_not_wait_for_a_stalled_response() {
    for replacement in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (release, wait) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 1024];
            assert!(socket.read(&mut request).unwrap() > 0);
            flag.store(true, Ordering::Release);
            wait.recv_timeout(Duration::from_secs(3)).is_ok()
        });
        let e = if replacement {
            transform(agent_request(url), stop).map(|_| ())
        } else {
            chat(
                url,
                "m".into(),
                String::new(),
                "test".into(),
                "text".into(),
                stop,
                |_| panic!(),
            )
        }
        .unwrap_err();
        assert!(e.to_string().contains("取消"));
        let _ = release.send(());
        assert!(server.join().unwrap());
    }
}

fn scripted(responses: Vec<(u16, String)>) -> (String, thread::JoinHandle<Vec<Value>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", server.server_addr());
    let worker = thread::spawn(move || {
        responses
            .into_iter()
            .map(|(status, body)| {
                let mut request = server
                    .recv_timeout(Duration::from_secs(6))
                    .unwrap()
                    .expect("expected AI request");
                let data: Value = serde_json::from_reader(request.as_reader()).unwrap();
                request
                    .respond(tiny_http::Response::from_string(body).with_status_code(status))
                    .unwrap();
                data
            })
            .collect()
    });
    (url, worker)
}

fn agent_request(endpoint: String) -> Request {
    Request {
        endpoint,
        model: "deepseek-flash".into(),
        key: "fake-key".into(),
        thinking: Thinking::High,
        agent: true,
        writable: false,
        history: Vec::new(),
        instruction: "Find a fruit".into(),
        selection: "cat\n梨\npear".into(),
        document: Arc::default(),
        meta: DocMeta {
            title: "fruits.txt".into(),
            lang: "plain".into(),
            writable: false,
            scope: ContextScope::Selection,
            selection_range: 0..10,
            selection_start_line: 1,
            paged_notice: None,
            ..DocMeta::default()
        },
        references: Vec::new(),
        library: None,
    }
}

fn doc_request(endpoint: String, text: &str, writable: bool) -> Request {
    Request {
        endpoint,
        model: "deepseek-flash".into(),
        key: "fake-key".into(),
        thinking: Thinking::High,
        agent: true,
        writable,
        history: Vec::new(),
        instruction: "Edit document".into(),
        selection: Arc::default(),
        document: text.into(),
        meta: DocMeta {
            title: "note.md".into(),
            lang: "markdown".into(),
            writable,
            scope: ContextScope::Document,
            selection_range: 0..0,
            selection_start_line: 1,
            paged_notice: None,
            ..DocMeta::default()
        },
        references: Vec::new(),
        library: None,
    }
}

fn sse(chunks: &[Value]) -> String {
    chunks
        .iter()
        .map(|v| format!("data: {v}\n\n"))
        .collect::<String>()
        + "data: [DONE]\n\n"
}

const DONE: &str =
    r#"{"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]}"#;

#[test]
fn streamed_tools_cache_usage_and_prior_turn_replay() {
    let first = sse(&[
        json!({"choices":[{"delta":{"reasoning_content":"trace1"}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"search_in_","arguments":"{\"q"}},{"index":1,"id":"b","type":"function","function":{"name":"get_document_info","arguments":"{}"}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"document","arguments":"uery\":\"梨\"}"}}]},"finish_reason":"tool_calls"}]}),
        json!({"choices":[],"usage":{"prompt_cache_hit_tokens":40,"prompt_cache_miss_tokens":110,"completion_tokens":9}}),
    ]);
    let second = sse(&[
        json!({"choices":[{"delta":{"reasoning_content":"trace2"}}]}),
        json!({"choices":[{"delta":{"content":"梨"},"finish_reason":"stop"}],"usage":{"prompt_tokens":300,"completion_tokens":7}}),
        json!({"choices":[],"usage":{"prompt_tokens":300,"prompt_tokens_details":{"cached_tokens":130},"completion_tokens":7}}),
    ]);
    let (url, worker) = scripted(vec![(200, first), (200, second), (200, DONE.into())]);
    let mut events = Vec::new();
    let reply = run(agent_request(url.clone()), Arc::default(), |e| match e {
        Event::ToolDone { name, .. } => events.push(format!("tool:{name}")),
        Event::Delta(s) => events.push(s),
        _ => {}
    })
    .unwrap();
    assert_eq!(
        events,
        ["tool:search_in_document", "tool:get_document_info", "梨"]
    );
    assert_eq!(reply.thinking, "trace1\n\ntrace2");
    assert_eq!(reply.answer, "梨");
    assert_eq!(reply.steps.len(), 2);
    assert!(reply.cache_reported);
    assert_eq!(
        (
            reply.prompt_tokens,
            reply.cached_tokens,
            reply.completion_tokens
        ),
        (450, 170, 16)
    );
    let mut next = agent_request(url);
    next.history.push(Turn {
        user: next.instruction.clone(),
        assistant: reply.answer,
        thinking: reply.thinking,
        thinking_ms: reply.thinking_ms,
        steps: reply.steps,
        timeline: reply.timeline,
        changeset_summary: None,
        trace: reply.trace,
    });
    next.instruction = "Another fruit?".into();
    let reply = run(next, Arc::default(), |_| {}).unwrap();
    assert_eq!(reply.answer, "OK");
    assert!(!reply.cache_reported);
    let sent = worker.join().unwrap();
    let messages = |i: usize| sent[i]["messages"].as_array().unwrap();
    assert_eq!(sent[0]["thinking"]["type"], "enabled");
    assert_eq!(sent[0]["reasoning_effort"], "high");
    assert_eq!(sent[0]["tools"], sent[2]["tools"]);
    assert_eq!(&messages(1)[..2], messages(0).as_slice());
    assert_eq!(messages(1)[2]["reasoning_content"], "trace1");
    assert_eq!(
        messages(1)[2]["tool_calls"][0]["function"]["name"],
        "search_in_document"
    );
    let found: Value = serde_json::from_str(messages(1)[3]["content"].as_str().unwrap()).unwrap();
    assert_eq!(found["ok"], true);
    assert_eq!(found["data"]["matches"][0]["line"], 2);
    assert_eq!(found["data"]["source"], "editor");
    let info: Value = serde_json::from_str(messages(1)[4]["content"].as_str().unwrap()).unwrap();
    assert_eq!(info["info"]["characters"], 10);
    assert!(
        messages(2)[6]["content"]
            .as_str()
            .unwrap()
            .contains("status=\"unchanged\"")
    );
    assert!(!sent[2].to_string().contains("fake-key"));
}

#[test]
fn fallback_to_plain_chat_on_unsupported_fields_only() {
    let (url, worker) = scripted(vec![
        (422, "stream_options not supported".into()),
        (400, "tools not supported".into()),
        (200, DONE.into()),
        (400, "invalid reasoning_effort private".into()),
    ]);
    let mut r = agent_request(url.clone());
    let (endpoint, _) = completion_url(&url).unwrap();
    r.history.push(Turn {
        user: "one".into(),
        assistant: "two".into(),
        trace: Trace::capture(&r.scope_id(&endpoint), &[], "trace"),
        ..Default::default()
    });
    let mut saw_notice = false;
    let reply = run(r, Arc::default(), |e| {
        if matches!(e, Event::Notice) {
            saw_notice = true;
        }
    })
    .unwrap();
    assert!(reply.tools_fallback && saw_notice);
    assert_eq!(reply.answer, "OK");
    let error = run(agent_request(url), Arc::default(), |_| {})
        .unwrap_err()
        .to_string();
    assert!(error.contains("思考模式") && !error.contains("private"));
    let sent = worker.join().unwrap();
    assert!(sent[0].get("stream_options").is_some());
    assert!(sent[1].get("stream_options").is_none());
    assert!(sent[1].get("tools").is_some());
    assert!(sent[2].get("stream_options").is_none());
    assert!(sent[2].get("tools").is_none());
    assert_eq!(
        sent[2]["messages"][2],
        json!({"role":"assistant","content":"two"})
    );
}

#[test]
fn unknown_tools_return_error_feedback_for_self_correction_and_loop_is_bounded() {
    let call = |name: &str| {
        json!({"choices":[{"message":{"tool_calls":[{"id":"1","function":{"name":name,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]}).to_string()
    };
    let mut replies = vec![(200, call("other_operation")), (200, DONE.into())];
    replies.extend(vec![(200, call("get_document_info")); MAX_ROUNDS + 1]);
    let (url, worker) = scripted(replies);

    // Self-correction: unknown tool does not crash; next round finishes cleanly.
    let reply = run(agent_request(url.clone()), Arc::default(), |_| {}).unwrap();
    assert_eq!(reply.answer, "OK");
    assert_eq!(reply.steps.len(), 1);
    assert!(!reply.steps[0].ok);

    // Exceeding MAX_ROUNDS with no edits/answer errors cleanly.
    let err = run(agent_request(url), Arc::default(), |_| {}).unwrap_err();
    assert!(err.to_string().contains("上限"));

    let sent = worker.join().unwrap();
    let tool_msg: Value =
        serde_json::from_str(sent[1]["messages"][3]["content"].as_str().unwrap()).unwrap();
    assert_eq!(tool_msg["ok"], false);
    assert!(tool_msg["error"].as_str().unwrap().contains("Unknown tool"));
}

#[test]
fn scope_isolated_and_history_bounded_by_complete_turns() {
    let (url, _) = completion_url("https://example.invalid").unwrap();
    let mut r = agent_request(url.to_string());
    r.selection = ("甲".repeat(12000) + "tail").into();
    let scope = r.scope_id(&url);
    let entry = Trace::capture(&scope, &[], "sensitive");
    r.history = (0..20)
        .map(|i| Turn {
            user: format!("q{i}"),
            assistant: format!("a{i}"),
            trace: entry.clone(),
            ..Default::default()
        })
        .collect();
    let p = r.payload(&url, &scope, None);
    assert!(!p.to_string().contains("tail"));
    // History compaction retains all 20 turns (up to MAX_REPLAY_TURNS = 24),
    // keeping recent 4 turns full and compacting older 16 turns.
    let msgs = p["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1 + 20 * 2 + 1);
    assert!(
        msgs[2]["content"]
            .as_str()
            .unwrap()
            .starts_with("[历史轮次摘要]")
    );
    assert!(msgs[2].get("reasoning_content").is_none());
    let recent_idx = 1 + (20 - FULL_RECENT_TURNS) * 2 + 1;
    assert_eq!(msgs[recent_idx]["content"], "a16");
    assert_eq!(msgs[recent_idx]["reasoning_content"], "sensitive");
    r.model = "different".into();
    let changed = r.payload(&url, &r.scope_id(&url), None);
    assert!(
        changed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m.get("reasoning_content").is_none())
    );
    let too_long = Trace::capture(
        &scope,
        &[json!({"role":"tool","content":"x".repeat(MAX_TRACE)})],
        "sensitive",
    );
    assert!(too_long.protocol.is_empty());
    r.meta.scope = ContextScope::None;
    assert!(
        r.payload(&url, &r.scope_id(&url), None)
            .get("tools")
            .is_none()
    );
    r.history.last_mut().unwrap().assistant = "x".repeat(128 * 1024);
    assert_eq!(
        r.payload(&url, &r.scope_id(&url), None)["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn thinking_options_and_explicit_zero_hits() {
    for (mode, deepseek, effort, other) in [
        (Thinking::Auto, None, None, None),
        (Thinking::Off, Some("disabled"), None, Some("none")),
        (Thinking::On, Some("enabled"), None, Some("medium")),
        (Thinking::High, Some("enabled"), Some("high"), Some("high")),
        (Thinking::Max, Some("enabled"), Some("max"), Some("xhigh")),
    ] {
        let mut d = json!({});
        mode.apply(&mut d, true);
        assert_eq!(d["thinking"]["type"].as_str(), deepseek);
        assert_eq!(d["reasoning_effort"].as_str(), effort);
        let mut o = json!({});
        mode.apply(&mut o, false);
        assert!(o.get("thinking").is_none());
        assert_eq!(o["reasoning_effort"].as_str(), other);
    }
    let (emit, _rx) = mpsc::sync_channel(1);
    let mut reply = Reply::default();
    let data = json!({"choices":[{"message":{"content":"OK"}}],"usage":{"prompt_tokens":22,"prompt_cache_hit_tokens":0}});
    Stream::new(&AtomicBool::new(false), &emit, false)
        .read(data.to_string().as_bytes(), &mut reply)
        .unwrap();
    assert!(reply.cache_reported);
    assert_eq!((reply.prompt_tokens, reply.cached_tokens), (22, 0));
}

#[test]
fn transform_is_independent_and_returns_only_the_complete_body() {
    let s = sse(&[
        json!({"choices":[{"delta":{"role":"assistant","reasoning_content":"private"}}]}),
        json!({"choices":[{"delta":{"content":"  水果\n"}}]}),
        json!({"choices":[{"delta":{"content":"梨  "},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":42}}),
    ]);
    let body = json!({"choices":[{"message":{"role":"assistant","reasoning_content":"private","content":[
        {"type":"thinking","text":"hidden"},
        {"type":"text","text":"  水果\n"},
        {"type":"output_text","text":"梨  "}
    ]},"finish_reason":"end_turn"}]});
    let (url, worker) = scripted(vec![(200, body.to_string()), (200, s)]);
    for _ in 0..2 {
        let mut request = agent_request(url.clone());
        request.history.push(Turn {
            user: "old-question".into(),
            assistant: "old-answer".into(),
            ..Default::default()
        });
        request.selection = ("x".repeat(40000) + "distinct-tail").into();
        let answer = transform(request, Arc::default()).unwrap();
        assert_eq!(answer, "  水果\n梨  ");
    }
    for data in worker.join().unwrap() {
        assert_eq!(data["messages"].as_array().unwrap().len(), 2);
        assert_eq!(data["messages"][0]["role"], "system");
        assert!(
            data["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("Find a fruit")
        );
        assert_eq!(data["messages"][1]["role"], "user");
        let parsed: Value =
            serde_json::from_str(data["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed,
            json!({"source":"editor","selected_text":"x".repeat(40000) + "distinct-tail"})
        );
        assert_eq!(data["stream"], false);
        assert_eq!(data["reasoning_effort"], "high");
        assert!(data.get("tools").is_none() && data.get("stream_options").is_none());
        assert!(!data.to_string().contains("old-"));
    }
}

#[test]
fn transform_never_accepts_partial_refused_or_ambiguous_responses() {
    let partial = json!({"choices":[{"delta":{"content":"partial"}}]});
    let stop = json!({"choices":[{"delta":{},"finish_reason":"stop"}]});
    let mut cases = vec![
        (206, DONE.to_string()),
        (500, DONE.to_string()),
        (
            200,
            sse(&[
                partial.clone(),
                stop.clone(),
                json!({"choices":[],"usage":{},"finish_reason":"length"}),
            ]),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"<think>private</think>partial"},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"stop"}],"errors":{"message":"private"}}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial","truncated":true},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":null}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"}}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial","refusal":"private"},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial","tool_calls":[{}]},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"stop","native_finish_reason":"max_tokens"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"stop","error":{"message":"private"}}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"stop","content_filter_results":{"hate":{"filtered":true}}}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"  \n "},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial\u0000"},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":[{"type":"text","text":"partial"},{"type":"refusal","text":"private"}]},"finish_reason":"stop"}]}"#.into(),
        ),
        (
            200,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"stop"}],"status":"incomplete"}"#.into(),
        ),
        (200, format!("data: {partial}\n\n")),
        (200, sse(std::slice::from_ref(&partial))),
        (
            200,
            format!("data: {partial}\n\nevent: error\n\ndata: {stop}\n\n"),
        ),
        (200, format!("data: {partial}\n\ndata: {stop}\n\ndata: {{")),
        (
            200,
            sse(&[
                partial.clone(),
                stop.clone(),
                json!({"error":{"message":"private"}}),
            ]),
        ),
        (200, sse(&[partial.clone(), stop.clone(), partial.clone()])),
        (
            200,
            format!(
                "data: {partial}\n\ndata: {stop}\n\ndata: [DONE]\n\ndata: {{\"error\":\"private\"}}\n\n"
            ),
        ),
    ];
    for reason in [
        "length",
        "content_filter",
        "error",
        "max_tokens",
        "tool_calls",
        "CANCELLED",
        "unknown",
    ] {
        cases.push((
            200,
            sse(&[
                partial.clone(),
                json!({"choices":[{"delta":{},"finish_reason":reason}]}),
            ]),
        ));
    }
    let count = cases.len();
    let (url, worker) = scripted(cases);
    for i in 0..count {
        let outcome = transform(agent_request(url.clone()), Arc::default());
        assert!(
            outcome.is_err(),
            "malformed reply {i} must not replace text"
        );
        assert!(!format!("{:#}", outcome.unwrap_err()).contains("private"));
    }
    assert_eq!(worker.join().unwrap().len(), count);
}

#[test]
fn transform_checks_transport_eof_and_cancellation() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::UnexpectedEof.into())
        }
    }
    let valid = format!("data: {DONE}\n\ndata: [DONE]\n\n");
    let body = valid.as_bytes().chain(Broken);
    let cancel = AtomicBool::new(false);
    assert!(
        Stream::replacement(&cancel)
            .read(body, &mut Reply::default())
            .is_err()
    );
    let mut request = agent_request("http://localhost:1".into());
    request.selection = "".into();
    assert!(
        transform(request, Arc::default())
            .unwrap_err()
            .to_string()
            .contains("选择")
    );
    let request = agent_request("http://localhost:1".into());
    assert!(
        transform(request, Arc::new(AtomicBool::new(true)))
            .unwrap_err()
            .to_string()
            .contains("取消")
    );
}
