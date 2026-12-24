//! Exercise the real ReAct command pipeline, diff review cards, auto-apply,
//! rebase, native note/highlight integrations, and DPAPI v2 archive.
use super::*;
use crate::remote::agent::{ContextScope, Thinking};
use crate::services::ChangeState;
use serde_json::{Value, json};
use std::{net::TcpListener, sync::atomic::Ordering};

fn answer(text: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":100,"prompt_cache_hit_tokens":72,"completion_tokens":8}});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn tool_call_reply(name: &str, args: Value) -> String {
    let call = json!({
        "id":"call-1", "type":"function",
        "function":{"name":name,"arguments":args.to_string()}
    });
    json!({"choices":[{"message":{
        "role":"assistant", "content":null, "tool_calls":[call], "reasoning_content":"step-thought"
    }, "finish_reason":"tool_calls"}]})
    .to_string()
}

fn conversation(
    cx: &mut TestAppContext,
    replies: Vec<String>,
) -> (Fixture, thread::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tiny_http::Server::from_listener(listener, None).unwrap();
    let f = Fixture::start(cx);
    cx.update(|c| {
        f.view.update(c, |d, _| {
            d.cfg.ai = true;
            d.cfg.ai_agent = true;
            d.cfg.ai_auto_apply = false;
            d.cfg.endpoint = endpoint;
            d.cfg.model = "deepseek-local".into();
        })
    });
    let worker = thread::spawn(move || {
        replies
            .into_iter()
            .map(|body| {
                let mut req = server
                    .recv_timeout(Duration::from_secs(6))
                    .unwrap()
                    .expect("the send command should issue a request");
                assert_eq!(req.url(), "/v1/chat/completions");
                let payload: Value = serde_json::from_reader(req.as_reader()).unwrap();
                req.respond(tiny_http::Response::from_string(body)).unwrap();
                payload
            })
            .collect()
    });
    (f, worker)
}

fn send(f: &Fixture, cx: &mut TestAppContext, prompt: &str) {
    f.wait_for(cx, |d| !d.assistant.loading);
    f.run(cx, Cmd::PromptAI(prompt.into()));
    f.run(cx, Cmd::SendAI);
    f.wait_for(cx, |d| !d.assistant.busy);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.field("instruction", c).is_empty());
        assert_eq!(d.assistant.instruction, prompt);
    });
}

fn wait_for_history(f: &Fixture, cx: &mut TestAppContext) {
    f.wait_for(cx, |d| !d.assistant.loading && !d.chat_io.busy());
}

const TRANSLATE: &str = "在下方追加英文翻译";
const ORIGINAL: &str = "你好\nprivate line";
const TRANSLATED: &str = "你好\nHello\nprivate line";

fn select_greeting(f: &Fixture, cx: &mut TestAppContext) {
    f.type_in(cx, ORIGINAL);
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().saving && !d.tab().dirty);
    f.key(cx, "ctrl-home");
    f.key(cx, "shift-end");
    f.run(cx, Cmd::AI(false));
    wait_for_history(f, cx);
    cx.update(|c| {
        let a = &f.view.read(c).assistant;
        assert_eq!(a.scope, ContextScope::Selection);
        assert_eq!(&*a.original, "你好");
    });
}

#[gpui_kit::test]
fn review_first_diff_card_apply_undo_and_reapply(cx: &mut TestAppContext) {
    let (f, http) = conversation(
        cx,
        vec![
            tool_call_reply(
                "edit_selection",
                json!({"mode":"insert_below","text":"Hello"}),
            ),
            answer("已在下方追加英文翻译。"),
        ],
    );
    select_greeting(&f, cx);
    send(&f, cx, TRANSLATE);
    let requests = http.join().unwrap();
    assert!(!requests[0].to_string().contains("private line"));
    assert!(
        requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "edit_selection")
    );
    // Default review-first mode: document is untouched until the user clicks Apply.
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().text(c), ORIGINAL);
        let card = d.assistant.active_change.as_ref().unwrap();
        assert_eq!(card.state, ChangeState::Pending);
        assert_eq!(d.assistant.result, "已在下方追加英文翻译。");
        assert_eq!(d.assistant.live_thinking, "step-thought");
        assert_eq!(d.assistant.live_steps.len(), 1);
    });
    f.run(cx, Cmd::AIApplyChange);
    f.wait_for(cx, |d| {
        d.assistant
            .active_change
            .as_ref()
            .is_some_and(|c| matches!(c.state, ChangeState::Applied { .. }))
    });
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), TRANSLATED));
    f.run(cx, Cmd::AIUndo);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tab().text(c), ORIGINAL);
        assert_eq!(
            d.assistant.active_change.as_ref().unwrap().state,
            ChangeState::Reverted
        );
    });
    // Reapply from the same diff card.
    f.run(cx, Cmd::AIApplyChange);
    f.wait_for(cx, |d| {
        d.assistant
            .active_change
            .as_ref()
            .is_some_and(|c| matches!(c.state, ChangeState::Applied { .. }))
    });
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), TRANSLATED));
}

#[gpui_kit::test]
fn auto_apply_mode_writes_immediately_and_supports_undo(cx: &mut TestAppContext) {
    for inline in [true, false] {
        let (f, http) = conversation(
            cx,
            vec![
                tool_call_reply(
                    "edit_selection",
                    json!({"mode":"insert_below","text":"Hello"}),
                ),
                answer("已完成翻译。"),
            ],
        );
        cx.update(|c| f.view.update(c, |d, _| d.cfg.ai_auto_apply = true));
        select_greeting(&f, cx);
        send(&f, cx, TRANSLATE);
        f.wait_for(cx, |d| {
            d.assistant
                .active_change
                .as_ref()
                .is_some_and(|c| matches!(c.state, ChangeState::Applied { .. }))
        });
        assert_eq!(http.join().unwrap().len(), 2);
        cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), TRANSLATED));
        if inline {
            f.run(cx, Cmd::AIUndo);
        } else {
            f.run(cx, Cmd::Dismiss);
            f.key(cx, "ctrl-z");
        }
        cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), ORIGINAL));
    }
}

#[gpui_kit::test]
fn moving_cursor_does_not_fail_and_conflict_keeps_reply_and_diff_card(cx: &mut TestAppContext) {
    let (f, http) = conversation(
        cx,
        vec![
            tool_call_reply(
                "edit_selection",
                json!({"mode":"insert_below","text":"Hello"}),
            ),
            answer("已准备好翻译。"),
        ],
    );
    select_greeting(&f, cx);
    f.run(cx, Cmd::PromptAI(TRANSLATE.into()));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.run(Cmd::SendAI, w, c);
            // Move selection while the agent runs; base text is unchanged.
            d.tab().editor.clone().update(c, |e, c| {
                e.set_selected_range("你好\n".len()..ORIGINAL.len(), c)
            });
        })
    })
    .unwrap();
    f.wait_for(cx, |d| !d.assistant.busy);
    http.join().unwrap();
    // Moving cursor alone must NOT discard the reply or prevent Apply.
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.assistant.error.is_empty());
        assert_eq!(d.assistant.result, "已准备好翻译。");
        assert!(d.assistant.active_change.is_some());
    });
    f.run(cx, Cmd::AIApplyChange);
    f.wait_for(cx, |d| {
        d.assistant
            .active_change
            .as_ref()
            .is_some_and(|c| matches!(c.state, ChangeState::Applied { .. }))
    });
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), TRANSLATED));

    // Conflict scenario: user manually edits the targeted text before Apply.
    let (f2, http2) = conversation(
        cx,
        vec![
            tool_call_reply(
                "replace_snippet",
                json!({"old_text":"草稿","new_text":"终稿"}),
            ),
            answer("已将草稿改为终稿。"),
        ],
    );
    f2.type_in(cx, "这是草稿");
    f2.run(cx, Cmd::AI(true));
    wait_for_history(&f2, cx);
    send(&f2, cx, "改成终稿");
    http2.join().unwrap();
    cx.update_window(f2.window.into(), |_, w, c| {
        f2.view.update(c, |d, c| {
            d.commit(0..d.tab().text(c).len(), "完全重写的内容".into(), w, c)
                .unwrap();
        })
    })
    .unwrap();
    f2.run(cx, Cmd::AIApplyChange);
    cx.update(|c| {
        let d = f2.view.read(c);
        assert_eq!(d.tab().text(c), "完全重写的内容");
        assert_eq!(
            d.assistant.active_change.as_ref().unwrap().state,
            ChangeState::Stale
        );
        // Full answer and card remain intact!
        assert_eq!(d.assistant.result, "已将草稿改为终稿。");
    });
}

#[gpui_kit::test]
fn no_selection_defaults_to_document_and_scope_chips_switch_cleanly(cx: &mut TestAppContext) {
    let (f, http) = conversation(cx, vec![answer("文档分析完成")]);
    f.type_in(cx, "# 标题\n正文内容");
    f.key(cx, "ctrl-end");
    f.key(cx, "ctrl-j");
    wait_for_history(&f, cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.assistant.scope, ContextScope::Document);
        assert_eq!(&*d.assistant.original, "# 标题\n正文内容");
    });
    // Switch to Free Chat -> no tools, no document body sent.
    f.run(cx, Cmd::AIScope(ContextScope::None));
    send(&f, cx, "你好");
    let requests = http.join().unwrap();
    assert!(requests[0].get("tools").is_none());
    assert!(!requests[0].to_string().contains("正文内容"));
}

#[gpui_kit::test]
fn create_note_and_highlight_matches_integrate_with_editor(cx: &mut TestAppContext) {
    let (f, http) = conversation(
        cx,
        vec![
            tool_call_reply(
                "create_note",
                json!({"title":"排查摘要","ext":"md","content":"- 检查端口\n- 重启服务"}),
            ),
            tool_call_reply(
                "highlight_matches",
                json!({"pattern":"ERROR","regex":false,"description":"错误行"}),
            ),
            answer("已生成摘要卡片并准备好高亮。"),
        ],
    );
    f.type_in(cx, "INFO ok\nERROR timeout\n");
    f.run(cx, Cmd::AI(true));
    wait_for_history(&f, cx);
    send(&f, cx, "总结错误并高亮");
    http.join().unwrap();
    f.run(cx, Cmd::AIApplyHighlight);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::Find);
        assert_eq!(d.field("find", c), "ERROR");
        assert!(!d.search.regex);
    });
    f.run(cx, Cmd::AICreateNote(0));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.len(), 2);
        assert_eq!(d.tab().s.lang, "markdown");
        assert_eq!(d.tab().text(c), "- 检查端口\n- 重启服务");
    });
}

fn reload_history(f: &Fixture, cx: &mut TestAppContext) {
    wait_for_history(f, cx);
    f.run(cx, Cmd::Dismiss);
    cx.update(|c| f.view.update(c, |d, _| d.reset_ai()));
    cx.update(|c| assert!(f.view.read(c).assistant.history.is_empty()));
    f.run(cx, Cmd::AI(false));
    wait_for_history(f, cx);
}

#[gpui_kit::test]
fn history_and_step_summaries_survive_disk_reload(cx: &mut TestAppContext) {
    let (f, http) = conversation(
        cx,
        vec![
            tool_call_reply(
                "edit_selection",
                json!({"mode":"insert_below","text":"Hello"}),
            ),
            answer("已准备好英文翻译。"),
            answer("A greeting"),
        ],
    );
    select_greeting(&f, cx);
    send(&f, cx, TRANSLATE);
    wait_for_history(&f, cx);
    reload_history(&f, cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.assistant.history.len(), 1);
        assert_eq!(d.assistant.history[0].steps.len(), 1);
        assert!(d.assistant.history[0].changeset_summary.is_some());
        assert!(d.assistant.active_change.is_none());
    });
    send(&f, cx, "说明用词");
    let requests = http.join().unwrap();
    let messages = requests[2]["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "已准备好英文翻译。")
    );
    assert!(messages.iter().all(|m| m["role"] != "tool"
        && m.get("tool_calls").is_none()
        && m.get("reasoning_content").is_none()));
    f.run(cx, Cmd::AIDelete(0));
    reload_history(&f, cx);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.assistant.history.is_empty());
        assert_eq!(d.assistant.session_titles().count(), 0);
    });
}

#[gpui_kit::test]
fn ctrl_j_sends_once_and_preserves_selection_prefix(cx: &mut TestAppContext) {
    let (f, http) = conversation(cx, vec![answer("春天"), answer("春日")]);
    f.type_in(cx, "春暖花开\nprivate remainder");
    f.key(cx, "ctrl-home");
    f.key(cx, "shift-end");
    f.key(cx, "ctrl-j");
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::AI);
        assert_eq!(d.assistant.scope, ContextScope::Selection);
        assert_eq!(&*d.assistant.original, "春暖花开");
    });
    f.run(cx, Cmd::Think(Thinking::High));
    cx.update(|c| {
        let d = f.view.read(c);
        let cfg = Settings::load(d.store.data_dir(), d.cfg.root.clone()).unwrap();
        assert_eq!(cfg.thinking, Thinking::High);
    });
    send(&f, cx, "压缩为两个字");
    cx.update(|c| {
        let a = &f.view.read(c).assistant;
        assert_eq!(a.result, "春天");
        assert!(a.usage.contains("72/100"));
    });
    send(&f, cx, "再来一个");
    let requests = http.join().unwrap();
    for req in &requests {
        assert_eq!(req["thinking"]["type"], "enabled");
        assert_eq!(req["reasoning_effort"], "high");
        assert!(!req.to_string().contains("private remainder"));
    }
    let first_user = requests[0]["messages"][1]["content"].as_str().unwrap();
    assert!(first_user.contains("<<<EDITOR_SELECTION>>>") && first_user.contains("春暖花开"));
    let second_user_total: usize = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap().matches("春暖花开").count())
        .sum();
    assert_eq!(second_user_total, 1);
    let follow = requests[1]["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(follow.contains("status=\"unchanged\"") && follow.ends_with("再来一个"));
    f.run(cx, Cmd::NewChat);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.panel, Panel::AI);
        assert!(d.assistant.history.is_empty() && d.assistant.result.is_empty());
        assert!(d.assistant.usage.is_empty() && d.field("instruction", c).is_empty());
    });
}

#[gpui_kit::test]
fn shift_enter_adds_a_line_and_enter_sends_the_whole_prompt(cx: &mut TestAppContext) {
    let (f, http) = conversation(cx, vec![answer("收到")]);
    f.type_in(cx, "editor text");
    f.key(cx, "ctrl-j");
    f.type_in(cx, "第一行");
    f.key(cx, "shift-enter");
    f.type_in(cx, "第二行");
    let prompt = "第一行\n第二行";
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.field("instruction", c), prompt);
        assert!(d.assistant.history.is_empty() && !d.assistant.busy);
    });
    f.key(cx, "enter");
    f.wait_for(cx, |d| !d.assistant.busy);
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.field("instruction", c).is_empty());
        assert_eq!(d.assistant.history.len(), 1);
        assert_eq!(d.assistant.history[0].user, prompt);
        assert_eq!(d.assistant.result, "收到");
    });
    let requests = http.join().unwrap();
    assert!(
        requests[0]["messages"][1]["content"]
            .as_str()
            .unwrap()
            .ends_with(prompt)
    );
}

#[gpui_kit::test]
fn switching_tabs_keeps_history_and_unsent_prompts_separate(cx: &mut TestAppContext) {
    let (f, http) = conversation(cx, vec![answer("reply A"), answer("reply B")]);
    f.type_in(cx, "source A");
    f.key(cx, "ctrl-a");
    f.run(cx, Cmd::AI(false));
    send(&f, cx, "first prompt");
    f.run(cx, Cmd::PromptAI("draft A".into()));
    f.run(cx, Cmd::New);
    cx.update(|c| assert_eq!(f.view.read(c).panel, Panel::None));
    f.type_in(cx, "source B");
    f.run(cx, Cmd::AI(true));
    send(&f, cx, "second prompt");
    let requests = http.join().unwrap();
    let body = requests[1].to_string();
    assert!(body.contains("source B"));
    for private in ["source A", "reply A", "first prompt", "draft A"] {
        assert!(!body.contains(private));
    }
    f.run(cx, Cmd::Tab(0));
    f.run(cx, Cmd::AI(false));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.assistant.result, "reply A");
        assert_eq!(d.assistant.history.len(), 1);
        assert_eq!(d.field("instruction", c), "draft A");
    });
    f.run(cx, Cmd::Tab(1));
    f.run(cx, Cmd::AI(true));
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.assistant.result, "reply B");
        assert!(d.field("instruction", c).is_empty());
    });
}

#[gpui_kit::test]
fn closing_a_tab_cancels_the_queued_reply(cx: &mut TestAppContext) {
    let (f, http) = conversation(cx, vec![answer("late answer")]);
    f.type_in(cx, "keep me");
    f.run(cx, Cmd::New);
    f.run(cx, Cmd::AI(false));
    f.run(cx, Cmd::PromptAI("reply later".into()));
    cx.update_window(f.window.into(), |_, w, c| {
        f.view.update(c, |d, c| {
            d.run(Cmd::SendAI, w, c);
            assert!(d.assistant.busy);
            let cancel = d.assistant.cancel.clone();
            d.run(Cmd::Close(d.active), w, c);
            assert!(cancel.load(Ordering::Acquire));
        })
    })
    .unwrap();
    f.frame(cx);
    assert_eq!(http.join().unwrap().len(), 1);
    cx.update(|c| {
        let d = f.view.read(c);
        assert_eq!(d.tabs.len(), 1);
        assert_eq!(d.tab().text(c), "keep me");
        assert_eq!(d.panel, Panel::None);
        assert!(d.chats.is_empty() && d.assistant.key.is_empty());
        assert!(!d.assistant.busy && d.assistant.result.is_empty());
    });
}

#[gpui_kit::test]
fn actual_filter_or_refusal_rejects_even_a_valid_tool_call_without_retry(cx: &mut TestAppContext) {
    let notice = "内容未通过审核，可能涉及违规或侵权";
    for (finish, refusal) in [
        ("content_filter", None),
        ("refusal", None),
        ("tool_calls", Some("provider refusal")),
    ] {
        let bad = {
            let call = json!({"id":"t","type":"function","function":{"name":"edit_selection","arguments":json!({"mode":"insert_below","text":"x"}).to_string()}});
            json!({"choices":[{"finish_reason":finish,"message":{"role":"assistant","content":null,"tool_calls":[call],"refusal":refusal}}]}).to_string()
        };
        let (f, http) = conversation(cx, vec![bad, answer("OK")]);
        f.type_in(cx, &format!("{notice}\nprivate-line"));
        f.key(cx, "ctrl-home");
        f.key(cx, "shift-end");
        f.run(cx, Cmd::AI(false));
        wait_for_history(&f, cx);
        send(&f, cx, "在下方追加英文翻译");
        cx.update(|c| {
            let d = f.view.read(c);
            assert_eq!(d.tab().text(c), format!("{notice}\nprivate-line"));
            assert!(!d.assistant.error.is_empty(), "{finish}");
            assert!(d.assistant.active_change.is_none());
            assert!(d.assistant.history.is_empty());
        });
        f.run(cx, Cmd::New);
        f.run(cx, Cmd::AI(false));
        send(&f, cx, "independent question");
        let requests = http.join().unwrap();
        assert!(!requests[0].to_string().contains("private-line"));
        assert!(!requests[1].to_string().contains(notice));
    }
}

#[gpui_kit::test]
fn interrupted_stream_does_not_pollute_history_and_allows_retry(cx: &mut TestAppContext) {
    let partial = json!({"choices":[{"delta":{"content":"incomplete reply"}}]});
    let (f, http) = conversation(cx, vec![format!("data: {partial}\n\n"), answer("complete")]);
    f.type_in(cx, "unchanged");
    f.run(cx, Cmd::AI(true));
    send(&f, cx, "failed turn");
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(!d.assistant.error.is_empty());
        assert!(d.assistant.history.is_empty());
        assert_eq!(d.tab().text(c), "unchanged");
    });
    send(&f, cx, "retry");
    let requests = http.join().unwrap();
    assert!(!requests[1].to_string().contains("failed turn"));
    assert!(!requests[1].to_string().contains("incomplete reply"));
    cx.update(|c| {
        let d = f.view.read(c);
        assert!(d.assistant.error.is_empty());
        assert_eq!(d.assistant.history.len(), 1);
        assert_eq!(d.assistant.result, "complete");
        assert_eq!(d.tab().text(c), "unchanged");
    });
}

#[gpui_kit::test]
fn stop_ai_preserves_partial_streamed_output_and_steps(cx: &mut TestAppContext) {
    let f = Fixture::start(cx);
    cx.update(|c| {
        f.view.update(c, |d, _| {
            let a = &mut d.assistant;
            a.busy = true;
            a.instruction = "分析日志".into();
            a.live_thinking = "正在定位错误…".into();
            a.result = "目前发现了 2 条异常".into();
            a.live_steps.push(crate::services::LiveStep {
                id: "s1".into(),
                name: "search_in_document".into(),
                summary: "搜索 \"ERROR\" · 命中 2 处".into(),
                detail: String::new(),
                done: true,
                ok: true,
            });
            a.stop();
        });
    });
    cx.update(|c| {
        let a = &f.view.read(c).assistant;
        assert!(!a.busy && a.stopped);
        assert_eq!(a.result, "目前发现了 2 条异常");
        assert_eq!(a.live_thinking, "正在定位错误…");
        assert_eq!(a.live_steps.len(), 1);
        assert!(a.error.is_empty());
    });
}

#[gpui_kit::test]
fn reference_tabs_and_remove_ref_control_context_egress(cx: &mut TestAppContext) {
    let (f, http) = conversation(cx, vec![answer("已参考"), answer("无参考")]);
    f.type_in(cx, "参考标题\n引用文档内容-SECRET");
    let ref_key = cx.update(|c| f.view.read(c).tab().s.key.clone());
    f.run(cx, Cmd::New);
    f.type_in(cx, "当前草稿");
    f.run(cx, Cmd::AI(true));
    wait_for_history(&f, cx);
    f.run(cx, Cmd::AIRefTab(ref_key.clone()));
    send(&f, cx, "结合引用分析");
    f.run(cx, Cmd::AIRemoveRef(format!("tab:{ref_key}")));
    send(&f, cx, "不再引用");
    let requests = http.join().unwrap();
    let tools0 = requests[0]["tools"].to_string();
    assert!(tools0.contains("list_references"));
    assert!(tools0.contains("read_reference"));
    let user0 = requests[0]["messages"][1]["content"].as_str().unwrap();
    assert!(user0.contains("<attached_references"));
    assert!(!requests[0].to_string().contains("引用文档内容-SECRET"));
    // Removed ref must not appear in subsequent turn's tools or manifest.
    let tools1 = requests[1]["tools"].to_string();
    assert!(!tools1.contains("list_references"));
}

#[gpui_kit::test]
fn library_search_switch_gates_tools_and_queries_real_store(cx: &mut TestAppContext) {
    let (f, http) = conversation(
        cx,
        vec![
            answer("未开启检索"),
            tool_call_reply("search_notes", json!({"query":"发布清单"})),
            answer("找到发布清单笔记。"),
        ],
    );
    cx.update(|c| {
        let store = f.view.read(c).store.clone();
        store
            .create_named("# 发布清单\n检查版本号与签名\n", "md", "", "release")
            .unwrap();
    });
    f.type_in(cx, "当前笔记");
    f.run(cx, Cmd::AI(true));
    wait_for_history(&f, cx);
    send(&f, cx, "查一下发布清单");
    // Enable library search toggle
    f.run(cx, Cmd::Toggle("ai_library_search"));
    send(&f, cx, "再查一下发布清单");
    let requests = http.join().unwrap();
    assert!(!requests[0]["tools"].to_string().contains("search_notes"));
    assert!(requests[1]["tools"].to_string().contains("search_notes"));
    assert!(requests[2]["messages"].to_string().contains("release.md"));
}

#[gpui_kit::test]
fn per_hunk_diff_review_applies_only_selected_hunk_and_undoes(cx: &mut TestAppContext) {
    let mut lines: Vec<String> = (1..=20).map(|i| format!("row-{i}")).collect();
    let doc = format!("{}\n", lines.join("\n"));
    lines[1] = "ROW-TWO".into();
    lines[17] = "ROW-EIGHTEEN".into();

    let (f, http) = conversation(
        cx,
        vec![
            tool_call_reply(
                "replace_snippet",
                json!({"old_text":"row-2\n","new_text":"ROW-TWO\n"}),
            ),
            tool_call_reply(
                "replace_snippet",
                json!({"old_text":"row-18","new_text":"ROW-EIGHTEEN"}),
            ),
            answer("已修改第 2 行和第 18 行。"),
        ],
    );
    f.type_in(cx, &doc);
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().saving && !d.tab().dirty);
    f.run(cx, Cmd::AI(true));
    wait_for_history(&f, cx);
    send(&f, cx, "修改两处");
    http.join().unwrap();

    cx.update(|c| {
        let card = f.view.read(c).assistant.active_change.as_ref().unwrap();
        assert_eq!(card.changeset.hunks.len(), 2);
        assert!(card.changeset.supports_partial_apply());
    });
    // Uncheck first hunk, keep second hunk checked
    f.run(cx, Cmd::AIToggleHunk(0));
    f.run(cx, Cmd::AIApplyChange);
    f.wait_for(cx, |d| {
        d.assistant
            .active_change
            .as_ref()
            .is_some_and(|c| matches!(c.state, ChangeState::Applied { .. }))
    });
    cx.update(|c| {
        let text = f.view.read(c).tab().text(c);
        assert!(text.contains("row-2\n"));
        assert!(text.contains("ROW-EIGHTEEN\n"));
    });
    f.run(cx, Cmd::AIUndo);
    cx.update(|c| assert_eq!(f.view.read(c).tab().text(c), doc));
}

#[gpui_kit::test]
fn selection_insert_below_followed_by_read_lines_never_duplicates_and_timeline_collapses(
    cx: &mut TestAppContext,
) {
    let source = "这是一条测试消息";
    let translations = "English: This is a test message.\n日本語: これはテストメッセージです。\n繁體中文: 這是一則測試訊息。";
    let (f, http) = conversation(
        cx,
        vec![
            tool_call_reply(
                "edit_selection",
                json!({"mode":"insert_below","text":translations}),
            ),
            tool_call_reply("read_lines", json!({"start_line":1})),
            tool_call_reply("get_document_info", json!({})),
            answer("已在下方插入三种语言翻译。"),
        ],
    );
    f.type_in(cx, source);
    f.run(cx, Cmd::Save);
    f.wait_for(cx, |d| !d.tab().saving && !d.tab().dirty);
    f.key(cx, "ctrl-home");
    f.key(cx, "shift-end");
    f.run(cx, Cmd::AI(false));
    wait_for_history(&f, cx);
    cx.update(|c| f.view.update(c, |d, _| d.cfg.ai_auto_apply = true));
    send(&f, cx, "在下方插入英、日、繁体中文翻译");
    f.wait_for(cx, |d| {
        d.assistant
            .active_change
            .as_ref()
            .is_some_and(|c| matches!(c.state, ChangeState::Applied { .. }))
    });
    let requests = http.join().unwrap();
    // Round 3's request contains the read_lines tool response from round 2.
    let read_lines_payload = requests[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|m| m["role"] == "tool")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    let parsed_read: Value = serde_json::from_str(read_lines_payload).unwrap();
    assert_eq!(parsed_read["data"]["total_lines"], 4);
    assert!(
        parsed_read["data"]["text"]
            .as_str()
            .unwrap()
            .contains("4 | 繁體中文")
    );
    // Final editor text has the translations EXACTLY once (4 lines total).
    cx.update(|c| {
        let d = f.view.read(c);
        let text = d.tab().text(c);
        assert_eq!(text, format!("{source}\n{translations}"));
        assert_eq!(text.lines().count(), 4);
        assert_eq!(text.matches("English:").count(), 1);
        assert_eq!(text.matches("日本語:").count(), 1);
        assert_eq!(text.matches("繁體中文:").count(), 1);

        // Interleaved timeline preserved & auto-collapsed after final answer arrives.
        let a = &d.assistant;
        assert_eq!(a.live_timeline.len(), 6);
        assert!(matches!(
            &a.live_timeline[0],
            crate::services::LiveItem::Thinking(t) if t == "step-thought"
        ));
        assert!(matches!(
            &a.live_timeline[1],
            crate::services::LiveItem::Tool(s) if s.name == "edit_selection"
        ));
        assert!(matches!(
            &a.live_timeline[2],
            crate::services::LiveItem::Thinking(t) if t == "step-thought"
        ));
        assert!(matches!(
            &a.live_timeline[3],
            crate::services::LiveItem::Tool(s) if s.name == "read_lines"
        ));
        let idx = a.active_turn_idx();
        assert!(!a.timeline_open(idx));
    });
    // Manual toggle opens and closes the timeline.
    f.run(cx, Cmd::AIToggleThinking(0));
    cx.update(|c| assert!(f.view.read(c).assistant.timeline_open(0)));
    f.run(cx, Cmd::AIToggleThinking(0));
    cx.update(|c| assert!(!f.view.read(c).assistant.timeline_open(0)));
}

#[gpui_kit::test]
fn ai_assistant_renders_long_markdown_without_pagination_and_copies_full_reply(
    cx: &mut TestAppContext,
) {
    let mut long_md = String::from(
        "# 报告标题\n\n| 列A | 列B |\n| --- | --- |\n| 1 | 2 |\n\n- [x] 已完成\n- [ ] 待办\n\n```rust\nfn main() { println!(\"hello\"); }\n```\n\n",
    );
    while long_md.len() < 9000 {
        long_md.push_str("这是一段用于验证完整 Markdown 渲染和不分页显示的较长测试正文。\n\n");
    }
    let long_md = long_md.trim_end().to_owned();
    let (f, http) = conversation(cx, vec![answer(&long_md), answer("第二轮简短回复")]);
    f.type_in(cx, "hello");
    f.run(cx, Cmd::AI(true));
    wait_for_history(&f, cx);
    send(&f, cx, "请输出长 Markdown");
    f.frame(cx);
    cx.update(|c| {
        let a = &f.view.read(c).assistant;
        assert_eq!(a.visible_answer(), long_md);
        assert!(a.visible_answer().len() > 8192);
    });
    f.run(cx, Cmd::CopyAI);
    cx.update(|c| {
        assert_eq!(
            c.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some(long_md.as_str())
        );
    });
    send(&f, cx, "继续");
    f.frame(cx);
    f.run(cx, Cmd::CopyTurn(0));
    http.join().unwrap();
    cx.update(|c| {
        assert_eq!(
            c.read_from_clipboard().and_then(|i| i.text()).as_deref(),
            Some(long_md.as_str())
        );
    });
}
