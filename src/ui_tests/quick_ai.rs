//! Use a real loopback HTTP endpoint. Delayed UI delivery is exercised by
//! dispatching a second command before the queued completion is processed.
use super::*;
use serde_json::{Value, json};

const PROMPT: &str = "翻译成英语，保留段落和格式，只输出译文";
fn selected(cx: &mut TestAppContext, finish: &'static str) -> (Fixture, thread::JoinHandle<Value>) {
    let f = Fixture::start(cx);
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", server.server_addr());
    cx.update(|c| {
        f.view.update(c, |d, _| {
            d.cfg.ai = true;
            d.cfg.model = "deepseek-local".into();
            d.cfg.endpoint = endpoint;
        })
    });
    let handle = thread::spawn(move || {
        let mut req = server
            .recv_timeout(Duration::from_secs(8))
            .unwrap()
            .expect("quick edit request");
        assert_eq!(req.url(), "/v1/chat/completions");
        let body: Value = serde_json::from_reader(req.as_reader()).unwrap();
        let reply = json!({"choices":[{"message":{"role":"assistant","content":"Spring 🌿"},"finish_reason":finish}]});
        req.respond(
            tiny_http::Response::from_string(reply.to_string()).with_header(
                tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
            ),
        )
        .unwrap();
        body
    });
    f.type_in(cx, "春天\nprivate text");
    f.key(cx, "ctrl-home");
    f.key(cx, "shift-end");
    (f, handle)
}

#[gpui_kit::test]
fn isolated_transform_is_one_undoable_edit(cx: &mut TestAppContext) {
    let (f, server) = selected(cx, "stop");
    f.run(cx, Cmd::AI(false));
    f.run(cx, Cmd::PromptAI("draft not sent".into()));
    f.run(cx, Cmd::Dismiss);
    f.run(cx, Cmd::AIQuick(PROMPT));
    f.wait_for(cx, |d| d.tabs.iter().all(|t| t.quick_ai.is_none()));
    let body = server.join().unwrap();
    let data: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(data, json!({"source":"editor","selected_text":"春天"}));
    assert_eq!(body["stream"], false);
    assert!(body.get("tools").is_none());
    assert!(!body.to_string().contains("draft not sent"));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::None);
        assert_eq!(d.tab().text(c), "Spring 🌿\nprivate text");
        assert_eq!(d.tab().selection(c), "Spring 🌿");
        assert!(d.assistant.history.is_empty());
        assert_eq!(d.field("instruction", c), "draft not sent");
    });
    f.key(cx, "ctrl-z");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "春天\nprivate text"));
    f.key(cx, "ctrl-y");
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), "Spring 🌿\nprivate text"));
}

#[gpui_kit::test]
fn quick_edit_rechecks_evolving_text_and_cancellation(cx: &mut TestAppContext) {
    for state in ["stop", "edit", "move", "cancel", "truncate", "disable"] {
        let (f, server) = selected(
            cx,
            if state == "truncate" {
                "length"
            } else {
                "stop"
            },
        );
        cx.update_window(f.window.into(), |_, w, c| {
            f.view.update(c, |d, c| {
                d.run(Cmd::AIQuick(PROMPT), w, c);
                assert!(d.tab().quick_ai.is_some());
                match state {
                    "cancel" => d.run(Cmd::StopQuick, w, c),
                    "disable" => d.run(Cmd::Toggle("ai"), w, c),
                    "edit" => d.commit(0..0, "新".into(), w, c).unwrap(),
                    "move" => d
                        .tab()
                        .editor
                        .clone()
                        .update(c, |e, c| e.set_selected_range(0..0, c)),
                    "stop" => d.run(Cmd::New, w, c),
                    _ => {}
                }
            })
        })
        .unwrap();
        f.wait_for(cx, |d| d.tabs.iter().all(|t| t.quick_ai.is_none()));
        server.join().unwrap();
        cx.update(|c| {
            let d = f.view.read(c);
            if state == "stop" {
                assert_eq!(d.tab().text(c), "");
                assert_eq!(d.tabs[0].text(c), "Spring 🌿\nprivate text");
            } else {
                assert_eq!(
                    d.tab().text(c),
                    if state == "edit" {
                        "新春天\nprivate text"
                    } else {
                        "春天\nprivate text"
                    },
                    "{state}"
                );
            }
        });
    }
}

#[gpui_kit::test]
fn quick_edit_rejects_invalid_targets_without_egress(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update(|c| {
        f.view.update(c, |d, c| {
            d.cfg.ai = true;
            assert!(d.quick_edit(PROMPT, c).is_err());
            assert!(d.tabs.iter().all(|t| t.quick_ai.is_none()));
        })
    });
    f.type_in(cx, "文档");
    f.key(cx, "ctrl-a");
    cx.update(|c| {
        f.view.update(c, |d, c| {
            d.tab_mut().s.readonly = true;
            assert!(d.quick_edit(PROMPT, c).is_err());
            d.cfg.ai = false;
            d.tab_mut().s.readonly = false;
            assert!(d.quick_edit(PROMPT, c).is_err());
            assert!(d.tabs.iter().all(|t| t.quick_ai.is_none()));
        })
    });
}

#[gpui_kit::test]
fn quick_edit_on_another_tab_can_be_canceled_independently(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", server.server_addr());
    let worker = thread::spawn(move || {
        for content in ["one", "two"] {
            let req = server
                .recv_timeout(Duration::from_secs(8))
                .unwrap()
                .unwrap();
            let reply = json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]});
            req.respond(
                tiny_http::Response::from_string(reply.to_string()).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                ),
            )
            .unwrap();
        }
    });
    for text in ["甲", "乙"] {
        if text == "乙" {
            f.run(cx, Cmd::New);
        }
        f.type_in(cx, text);
        f.key(cx, "ctrl-a");
    }
    f.run(cx, Cmd::Tab(0));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.cfg.ai = true;
            d.cfg.model = "test".into();
            d.cfg.endpoint = endpoint;
            d.quick_edit(PROMPT, c).unwrap();
            d.run(Cmd::Tab(1), w, c);
            d.quick_edit(PROMPT, c).unwrap();
            d.run(Cmd::StopQuick, w, c);
            assert!(d.tabs[0].quick_ai.is_some());
            assert!(d.tabs[1].quick_ai.is_none());
        })
    })
    .unwrap();
    f.wait_for(cx, |d| d.tabs.iter().all(|t| t.quick_ai.is_none()));
    worker.join().unwrap();
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.active, 1);
        assert_eq!(d.tabs[0].text(c), "one");
        assert_eq!(d.tab().text(c), "乙");
    });
}
