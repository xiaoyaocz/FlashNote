use super::*;

fn tool_reply(calls: Vec<Value>, finish: &str) -> String {
    json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":calls},"finish_reason":finish}]}).to_string()
}

fn text_reply(content: &str) -> String {
    json!({"choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}]})
        .to_string()
}

#[test]
fn natural_language_without_keywords_exposes_all_write_tools() {
    let (url, server) = scripted(vec![
        (
            200,
            tool_reply(
                vec![json!({
                    "id":"e1","type":"function",
                    "function":{"name":"replace_snippet","arguments":{"old_text":"啰嗦","new_text":"精炼"}}
                })],
                "stop", // compat: providers returning "stop" with tool_calls
            ),
        ),
        (200, text_reply("已润色措辞。")),
    ]);
    let mut req = doc_request(url, "这段话太啰嗦了，不要改坏意思。", true);
    req.instruction = "润色一下，不要改坏原意".into();
    let reply = run(req, Arc::default(), |_| {}).unwrap();
    assert_eq!(reply.answer, "已润色措辞。");
    let cs = reply.changeset.expect("should produce a changeset");
    assert_eq!(cs.new_text, "这段话太精炼了，不要改坏意思。");
    let sent = server.join().unwrap();
    let tools = sent[0]["tools"].as_array().unwrap();
    let names: Vec<_> = tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"replace_snippet"));
    assert!(names.contains(&"edit_lines"));
    assert!(names.contains(&"edit_selection"));
    assert!(names.contains(&"get_document_info"));
    assert!(names.contains(&"create_note"));
    assert!(names.contains(&"highlight_matches"));
}

#[test]
fn multi_step_react_loop_reads_edits_deletes_and_self_corrects() {
    let (url, server) = scripted(vec![
        (
            200,
            tool_reply(
                vec![
                    json!({"function":{"name":"get_document_info","arguments":"{}"}}),
                    json!({"function":{"name":"replace_snippet","arguments":json!({"old_text":"不存在的词","new_text":"x"}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (
            200,
            tool_reply(
                vec![
                    json!({"id":"r1","function":{"name":"read_lines","arguments":json!({"start_line":1,"end_line":10}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (
            200,
            tool_reply(
                vec![
                    json!({"id":"w1","function":{"name":"replace_snippet","arguments":json!({"old_text":"草稿","new_text":"正式版"}).to_string()}}),
                    json!({"id":"w2","function":{"name":"edit_lines","arguments":json!({"start_line":3,"end_line":3,"mode":"replace","new_text":""}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (200, text_reply("已更新标题并删除多余空行。")),
    ]);
    let req = doc_request(url, "# 草稿\n正文\n废弃行\n结尾\n", true);
    let reply = run(req, Arc::default(), |_| {}).unwrap();
    assert_eq!(reply.steps.len(), 5);
    assert!(!reply.steps[1].ok); // first replace failed, model self-corrected
    assert!(reply.steps[2].ok && reply.steps[3].ok && reply.steps[4].ok);
    let cs = reply.changeset.unwrap();
    assert_eq!(cs.new_text, "# 正式版\n正文\n结尾\n");
    assert_eq!(reply.answer, "已更新标题并删除多余空行。");
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn create_note_and_highlight_matches_tools_work() {
    let (url, server) = scripted(vec![
        (
            200,
            tool_reply(
                vec![
                    json!({"id":"n1","function":{"name":"create_note","arguments":json!({"title":"错误摘要","ext":"md","content":"- line 2"}).to_string()}}),
                    json!({"id":"h1","function":{"name":"highlight_matches","arguments":json!({"pattern":"ERROR","regex":false}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (200, text_reply("已生成摘要卡片并准备好高亮规则。")),
    ]);
    let req = doc_request(url, "INFO ok\nERROR boom\nINFO done\n", false);
    let reply = run(req, Arc::default(), |_| {}).unwrap();
    assert!(reply.changeset.is_none());
    assert_eq!(reply.proposed_notes.len(), 1);
    assert_eq!(reply.proposed_notes[0].title, "错误摘要");
    let hl = reply.highlight.unwrap();
    assert_eq!(hl.matches, 1);
    assert_eq!(hl.sample_lines, [2]);
    let sent = server.join().unwrap();
    // Read-only document must not advertise write tools.
    let tools = sent[0]["tools"].to_string();
    assert!(!tools.contains("replace_snippet"));
    assert!(!tools.contains("edit_lines"));
}

#[test]
fn read_only_write_attempt_returns_tool_error_instead_of_aborting() {
    let (url, _server) = scripted(vec![
        (
            200,
            tool_reply(
                vec![
                    json!({"id":"w1","function":{"name":"replace_snippet","arguments":json!({"old_text":"a","new_text":"b"}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (200, text_reply("文档只读，建议手动改为 b。")),
    ]);
    let req = doc_request(url, "a", false);
    let reply = run(req, Arc::default(), |_| {}).unwrap();
    assert!(reply.changeset.is_none());
    assert!(!reply.steps[0].ok);
    assert_eq!(reply.answer, "文档只读，建议手动改为 b。");
}

#[test]
fn hitting_max_rounds_preserves_completed_changeset() {
    let mut responses = vec![(
        200,
        tool_reply(
            vec![
                json!({"id":"e1","function":{"name":"replace_snippet","arguments":json!({"old_text":"old","new_text":"new"}).to_string()}}),
            ],
            "tool_calls",
        ),
    )];
    responses.extend(vec![
        (
            200,
            tool_reply(
                vec![json!({"id":"i","function":{"name":"get_document_info","arguments":"{}"}})],
                "tool_calls",
            ),
        );
        MAX_ROUNDS + 1
    ]);
    let (url, _server) = scripted(responses);
    let reply = run(doc_request(url, "old line", true), Arc::default(), |_| {}).unwrap();
    assert!(reply.hit_step_limit);
    assert_eq!(reply.changeset.unwrap().new_text, "new line");
}

#[test]
fn cross_doc_references_and_library_search_work_in_react_loop() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        flash_store::Store::open(dir.path().join("data"), dir.path().join("notes")).unwrap();
    let note = store
        .create_named("# 项目术语\n代号：北极星\n", "md", "", "glossary")
        .unwrap();
    let note_id = note.id.unwrap();

    let (url, server) = scripted(vec![
        (
            200,
            tool_reply(
                vec![
                    json!({"id":"r1","function":{"name":"list_references","arguments":"{}"}}),
                    json!({"id":"r2","function":{"name":"read_reference","arguments":json!({"ref_id":"tab:ref1","start_line":1}).to_string()}}),
                    json!({"id":"l1","function":{"name":"search_notes","arguments":json!({"query":"北极星"}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (
            200,
            tool_reply(
                vec![
                    json!({"id":"l2","function":{"name":"read_note","arguments":json!({"note_id":note_id,"start_line":1}).to_string()}}),
                    json!({"id":"w1","function":{"name":"replace_snippet","arguments":json!({"old_text":"TBD","new_text":"北极星"}).to_string()}}),
                ],
                "tool_calls",
            ),
        ),
        (200, text_reply("已引用术语表并更新文档。")),
    ]);

    let mut req = doc_request(url, "项目名称：TBD\n", true);
    req.references = vec![ReferenceDoc {
        id: "tab:ref1".into(),
        title: "brief.md".into(),
        lang: "markdown".into(),
        kind: ReferenceKind::Tab,
        text: "请统一使用术语表中的代号。\n".into(),
    }];
    req.library = Some(store);

    let reply = run(req, Arc::default(), |_| {}).unwrap();
    assert_eq!(reply.steps.len(), 5);
    assert!(reply.steps.iter().all(|s| s.ok));
    assert_eq!(reply.changeset.unwrap().new_text, "项目名称：北极星\n");
    let sent = server.join().unwrap();
    let first_user = sent[0]["messages"][1]["content"].as_str().unwrap();
    assert!(first_user.contains("<attached_references"));
    assert!(first_user.contains("brief.md"));
}

#[test]
fn history_compaction_keeps_step_summaries_for_older_turns() {
    let (url, _) = completion_url("https://example.invalid").unwrap();
    let mut r = doc_request(url.to_string(), "doc", true);
    for i in 0..18 {
        r.history.push(Turn {
            user: format!("问题 {i} {}", "详".repeat(300)),
            assistant: format!("回答 {i} {}", "细".repeat(300)),
            thinking: String::new(),
            steps: vec![StepRecord {
                name: "replace_snippet".into(),
                summary: format!("修改第 {i} 处"),
                detail: String::new(),
                ok: true,
            }],
            changeset_summary: Some(format!("1 处修改 #{i}")),
            trace: Trace::default(),
            ..Default::default()
        });
    }
    let payload = r.payload(&url, &r.scope_id(&url), None);
    let msgs = payload["messages"].as_array().unwrap();
    // 1 system + 18*2 history + 1 current user
    assert_eq!(msgs.len(), 1 + 36 + 1);
    let old_assistant = msgs[2]["content"].as_str().unwrap();
    assert!(old_assistant.contains("[历史轮次摘要]"));
    assert!(old_assistant.contains("修改第 0 处"));
    assert!(old_assistant.contains("1 处修改 #0"));
    assert!(old_assistant.len() < 800);
    // Recent 4 turns stay full
    let recent_assistant = msgs[1 + 17 * 2 + 1]["content"].as_str().unwrap();
    assert!(!recent_assistant.contains("[历史轮次摘要]"));
    assert!(recent_assistant.starts_with("回答 17"));
}

#[test]
fn reply_timeline_preserves_interleaved_chronological_order() {
    let (url, _server) = scripted(vec![
        (
            200,
            json!({"choices":[{"message":{
                "role":"assistant",
                "content":null,
                "reasoning_content":"thought-round-1",
                "tool_calls":[{"id":"t1","type":"function","function":{"name":"get_document_info","arguments":"{}"}}]
            },"finish_reason":"tool_calls"}]})
            .to_string(),
        ),
        (
            200,
            json!({"choices":[{"message":{
                "role":"assistant",
                "content":null,
                "reasoning_content":"thought-round-2",
                "tool_calls":[{"id":"t2","type":"function","function":{"name":"read_lines","arguments":json!({"start_line":1}).to_string()}}]
            },"finish_reason":"tool_calls"}]})
            .to_string(),
        ),
        (
            200,
            json!({"choices":[{"message":{
                "role":"assistant",
                "content":"done",
                "reasoning_content":"thought-round-3"
            },"finish_reason":"stop"}]})
            .to_string(),
        ),
    ]);
    let reply = run(doc_request(url, "hello", true), Arc::default(), |_| {}).unwrap();
    assert_eq!(reply.timeline.len(), 5);
    assert!(matches!(&reply.timeline[0], TraceItem::Thinking(t) if t == "thought-round-1"));
    assert!(matches!(&reply.timeline[1], TraceItem::Tool(s) if s.name == "get_document_info"));
    assert!(matches!(&reply.timeline[2], TraceItem::Thinking(t) if t == "thought-round-2"));
    assert!(matches!(&reply.timeline[3], TraceItem::Tool(s) if s.name == "read_lines"));
    assert!(matches!(&reply.timeline[4], TraceItem::Thinking(t) if t == "thought-round-3"));
    assert_eq!(reply.answer, "done");
}
