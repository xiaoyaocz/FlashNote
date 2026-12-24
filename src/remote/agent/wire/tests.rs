use super::*;
use serde_json::json;
use std::{sync::mpsc, thread};

const NOTE: &str = "内容未通过审核，可能涉及违规或侵权，请修改提示词或参考素材后重试";

#[test]
fn ordinary_content_is_never_a_moderation_flag() {
    let cancel = AtomicBool::new(false);
    for text in [
        NOTE,
        r#"{"error":{"code":"content_filter"},"refusal":"blocked"}"#,
        "tools not supported",
    ] {
        let response =
            json!({"choices":[{"message":{"content":text,"refusal":null},"finish_reason":"stop"}]})
                .to_string();
        let result = Stream::replacement(&cancel)
            .read(response.as_bytes(), &mut Reply::default())
            .unwrap();
        assert_eq!(result.content, text);
        let (tx, rx) = mpsc::sync_channel(2);
        let packet = json!({"choices":[{"delta":{"content":[{"type":"text","text":text}]},"finish_reason":"stop"}]});
        let stream = format!("data: {packet}\n\ndata: [DONE]\n\n");
        let result = Stream::new(&cancel, &tx, true)
            .read(stream.as_bytes(), &mut Reply::default())
            .unwrap();
        assert_eq!(result.content, text);
        assert!(matches!(rx.try_recv(),Ok(Event::Delta(s)) if s==text));
    }
}

#[test]
fn refusal_metadata_blocks_the_whole_chunk_before_display() {
    let cancel = AtomicBool::new(false);
    for choice in [
        json!({"delta":{"content":NOTE},"finish_reason":"content_filter"}),
        json!({"delta":{"content":NOTE,"refusal":"blocked"},"finish_reason":"stop"}),
        json!({"delta":{"content":NOTE},"finish_reason":"stop","native_finish_reason":"content_filtered"}),
        json!({"delta":{"content":NOTE},"content_filter_results":{"hate":{"filtered":true}}}),
        json!({"message":{"content":[{"type":"text","text":NOTE},{"type":"refusal"}]}}),
        json!({"message":{"content":NOTE},"status":"refused"}),
    ] {
        let (tx, rx) = mpsc::sync_channel(2);
        let data = json!({"choices":[choice]}).to_string();
        let err = Stream::new(&cancel, &tx, true)
            .read(data.as_bytes(), &mut Reply::default())
            .err()
            .unwrap();
        assert!(!format!("{err:#}").contains(NOTE));
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn permission_or_filter_errors_cannot_trigger_compatibility_retries() {
    let responses = [
        (401u16,"tools not supported".into()),
        (403,"stream_options not supported".into()),
        (400,json!({"error":{"message":"tools not supported","code":"content_filter"}}).to_string()),
        (422,json!({"error":{"type":"permission_denied","message":"stream_options not supported"}}).to_string()),
        (400,json!({"error":{"param":"tools","code":"unsupported_parameter","message":"tools not supported","innererror":{"code":"ResponsibleAIPolicyViolation"}}}).to_string()),
        (400, format!("{NOTE} (tools / stream_options)")),
        (400,format!("tools not supported{}"," ".repeat(8192))),
    ];
    let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!(
        "http://{}/v1/chat/completions",
        http.server_addr()
    ))
    .unwrap();
    let count = responses.len();
    let server = thread::spawn(move || {
        for (status, body) in responses {
            let req = http.recv_timeout(Duration::from_secs(6)).unwrap().unwrap();
            req.respond(tiny_http::Response::from_string(body).with_status_code(status))
                .unwrap();
        }
    });
    let client = client(true).unwrap();
    let payload = json!({"tools":[{}],"stream_options":{"include_usage":true},"messages":[{"role":"user","content":NOTE}]});
    for _ in 0..count {
        let error = send(&client, &url, "", &payload)
            .err()
            .expect("must not retry");
        assert!(!format!("{error:#}").contains(NOTE));
    }
    server.join().unwrap();
    assert_eq!(unsupported_option("tools not supported"), Some("tools"));
    assert_eq!(
        unsupported_option("invalid document: thinking not supported"),
        None
    );
    assert_eq!(
        unsupported_option(
            r#"{"error":{"code":"content_filter","message":"invalid thinking setting"}}"#
        ),
        None
    );
    assert_eq!(
        unsupported_option(
            r#"{"error":{"type":"invalid_request_error","code":"unsupported_parameter","param":"stream_options"}}"#
        ),
        Some("stream_options")
    );
}

#[test]
fn http_402_reports_insufficient_balance() {
    let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!(
        "http://{}/v1/chat/completions",
        http.server_addr()
    ))
    .unwrap();
    let server = thread::spawn(move || {
        let req = http.recv_timeout(Duration::from_secs(6)).unwrap().unwrap();
        req.respond(tiny_http::Response::from_string("{}").with_status_code(402))
            .unwrap();
    });
    let client = client(true).unwrap();
    let payload = json!({"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"hi"}]});
    let err = send(&client, &url, "pk_test", &payload).err().unwrap();
    server.join().unwrap();
    assert!(format!("{err:#}").contains("余额不足"), "got: {err:#}");
}
