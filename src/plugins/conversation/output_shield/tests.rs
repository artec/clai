use super::*;
use crate::application::BootstrapApplication;
use crate::model::{FinishReason, ModelError, ModelResponse};
use crate::project::Project;
use crate::session::key::{ProjectKey, SessionKey};
use crate::session::persistence::{JsonlBackend, JsonlCompression};
use crate::session::run_journal::NewSessionEvent;
use crate::test_support::{
    CountingApprover, TestBehavior, TestModelScript, TestProviderPlugin, configure_test_model,
    roots,
};
use crate::{CancelToken, Tool};
use serde_json::{Map, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

#[test]
fn tokenize_splits_camel_case_acronyms_snake_case_paths_and_cjk_bigrams() {
    let tokens = bm25::tokenize(
        "src/run/FailoverController.rs HTTPServerError JSONParser tool_output_search 内存检索故障",
    );
    for expected in [
        "failover",
        "controller",
        "http",
        "server",
        "error",
        "json",
        "parser",
        "tool",
        "output",
        "search",
        "内存",
        "检索",
        "故障",
    ] {
        assert!(
            tokens.contains(&expected.to_owned()),
            "missing token `{expected}` in {tokens:?}"
        );
    }
}

#[test]
fn chunk_lines_handles_oversized_single_line_and_multibyte_utf8_safely() {
    let huge = "中文日志片段🚀".repeat(1200);
    let chunks = bm25::chunk_lines(&huge, 512);
    assert!(chunks.len() > 20);
    let rebuilt: String = chunks.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(rebuilt, huge);
    assert!(chunks.iter().all(|c| c.start_line == 1 && c.end_line == 1));
    assert!(chunks.iter().all(|c| c.text.len() <= 512));
}

#[test]
fn bm25_selects_middle_error_chunk_within_exact_budget() {
    let mut lines = Vec::new();
    for i in 1..=600 {
        if i == 310 {
            lines.push(
                "ERROR [310] panic: NeedleTimeoutError in FailoverController while dialing gateway"
                    .to_owned(),
            );
        } else {
            lines.push(format!(
                "INFO  [{i:03}] routine heartbeat telemetry payload abcdefghijklmnopqrstuvwxyz 0123456789"
            ));
        }
    }
    let text = lines.join("\n");
    assert!(text.len() > 40_000);
    let shield = DefaultOutputShield;
    let blocks = vec![json!({"type": "text", "text": text})];
    let args = json!({"command": "cargo test failover"});
    let facts = Map::new();
    let cancel = CancelToken::new();
    let out = shield
        .shield(&ShieldInput {
            event_seq: 42,
            session_id: "sess-1",
            tool_name: "run_command",
            call_arguments: Some(&args),
            recent_user_text: "请排查 FailoverController 为什么报 NeedleTimeoutError",
            blocks: &blocks,
            is_error: true,
            already_replaced: false,
            recorded_facts: &facts,
            cancel: &cancel,
        })
        .expect("large error log should be shielded");
    let body = out[0]["text"].as_str().unwrap();
    assert!(
        body.len() <= SHIELD_ERROR_RETURN_BYTES,
        "exact budget violated: {} > {}",
        body.len(),
        SHIELD_ERROR_RETURN_BYTES
    );
    assert!(body.contains("NeedleTimeoutError"));
    assert!(body.contains(TOOL_NAME));
    assert!(body.contains("\"event_seq\":42"));
    assert!(body.contains("omitted"));
}

#[test]
fn structured_json_stdout_unpacks_to_true_lines_and_keeps_facts() {
    let mut stdout = String::new();
    for i in 1..=350 {
        if i == 180 {
            stdout.push_str("line 180: CRITICAL CacheKeyCollision detected\n");
        } else {
            stdout.push_str(&format!(
                "line {i:03}: ordinary status output filler content 1234567890abcdef\n"
            ));
        }
    }
    let payload = json!({
        "exit_code": 1,
        "stdout": stdout,
        "stderr": "failed at CacheKeyCollision\n"
    });
    let blocks = vec![json!({"type": "text", "text": payload.to_string()})];
    let mut facts = Map::new();
    facts.insert("exit_code".into(), json!(1));
    let cancel = CancelToken::new();
    let out = DefaultOutputShield
        .shield(&ShieldInput {
            event_seq: 9,
            session_id: "sess-2",
            tool_name: "run_command",
            call_arguments: Some(&json!({"command": "cargo test"})),
            recent_user_text: "定位 CacheKeyCollision",
            blocks: &blocks,
            is_error: true,
            already_replaced: false,
            recorded_facts: &facts,
            cancel: &cancel,
        })
        .expect("structured JSON output should unpack and shield");
    let body = out[0]["text"].as_str().unwrap();
    assert!(body.len() <= SHIELD_ERROR_RETURN_BYTES);
    assert!(body.contains("recorded fields"));
    assert!(body.contains("CacheKeyCollision"));
    assert!(!body.contains("\\nline 180"));
}

#[test]
fn fallback_returns_head_and_tail_when_no_query_terms_match() {
    let mut lines = vec!["HEADER_START_MARKER".to_owned()];
    for i in 2..=300 {
        lines.push(format!(
            "middle filler row number {i} zzzzzzzzzzzzzzzzzzzzzzzz"
        ));
    }
    lines.push("FOOTER_END_MARKER".to_owned());
    let text = lines.join("\n");
    let blocks = vec![json!({"type": "text", "text": text})];
    let facts = Map::new();
    let cancel = CancelToken::new();
    let out = DefaultOutputShield
        .shield(&ShieldInput {
            event_seq: 5,
            session_id: "s",
            tool_name: "web_fetch",
            call_arguments: None,
            recent_user_text: "completely unrelated xyzzy",
            blocks: &blocks,
            is_error: false,
            already_replaced: false,
            recorded_facts: &facts,
            cancel: &cancel,
        })
        .expect("unmatched large text should fall back to head + tail");
    let body = out[0]["text"].as_str().unwrap();
    assert!(body.len() <= SHIELD_RETURN_BYTES);
    assert!(body.contains("HEADER_START_MARKER"));
    assert!(body.contains("FOOTER_END_MARKER"));
}

#[test]
fn exempt_tools_pagination_cursors_non_text_and_small_outputs_are_untouched() {
    let big = "line content padding abcdefghijklmnopqrstuvwxyz\n".repeat(400);
    let big_blocks = vec![json!({"type": "text", "text": big})];
    let facts = Map::new();
    let cancel = CancelToken::new();
    for exempt in [
        "read_file",
        "search",
        "list_files",
        "job_output",
        TOOL_NAME,
        "session_event_read",
        "update_goal",
    ] {
        assert!(
            DefaultOutputShield
                .shield(&ShieldInput {
                    event_seq: 1,
                    session_id: "s",
                    tool_name: exempt,
                    call_arguments: None,
                    recent_user_text: "test",
                    blocks: &big_blocks,
                    is_error: false,
                    already_replaced: false,
                    recorded_facts: &facts,
                    cancel: &cancel,
                })
                .is_none(),
            "{exempt} must be exempt"
        );
    }
    // 任意自定义工具携带非空分页游标时动态放行，避免破坏续读契约。
    let with_cursor = json!({
        "next_cursor": "opaque-page-token-200bytes-".repeat(8),
        "items": (0..250).map(|i| format!("item-{i} payload abcdefghijklmnopqrstuvwxyz")).collect::<Vec<_>>(),
    });
    let cursor_blocks = vec![json!({"type": "text", "text": with_cursor.to_string()})];
    assert!(
        DefaultOutputShield
            .shield(&ShieldInput {
                event_seq: 1,
                session_id: "s",
                tool_name: "mcp_custom_list",
                call_arguments: None,
                recent_user_text: "list",
                blocks: &cursor_blocks,
                is_error: false,
                already_replaced: false,
                recorded_facts: &facts,
                cancel: &cancel,
            })
            .is_none(),
        "dynamic next_cursor JSON must not be shielded"
    );
    // next_cursor 为 null 时无续读游标，仍可正常护盾。
    let without_cursor = json!({
        "next_cursor": Value::Null,
        "items": (0..250).map(|i| format!("item-{i} payload abcdefghijklmnopqrstuvwxyz")).collect::<Vec<_>>(),
    });
    let no_cursor_blocks = vec![json!({"type": "text", "text": without_cursor.to_string()})];
    assert!(
        DefaultOutputShield
            .shield(&ShieldInput {
                event_seq: 1,
                session_id: "s",
                tool_name: "mcp_custom_list",
                call_arguments: None,
                recent_user_text: "item-120",
                blocks: &no_cursor_blocks,
                is_error: false,
                already_replaced: false,
                recorded_facts: &facts,
                cancel: &cancel,
            })
            .is_some()
    );
    // 小输出与含图结果 fail-closed 不介入。
    let small = vec![json!({"type": "text", "text": "short output"})];
    assert!(
        DefaultOutputShield
            .shield(&ShieldInput {
                event_seq: 1,
                session_id: "s",
                tool_name: "run_command",
                call_arguments: None,
                recent_user_text: "test",
                blocks: &small,
                is_error: false,
                already_replaced: false,
                recorded_facts: &facts,
                cancel: &cancel,
            })
            .is_none()
    );
    let mixed = vec![
        json!({"type": "text", "text": big}),
        json!({"type": "image", "attachmentId": "att-1", "mediaType": "image/png"}),
    ];
    assert!(
        DefaultOutputShield
            .shield(&ShieldInput {
                event_seq: 1,
                session_id: "s",
                tool_name: "run_command",
                call_arguments: None,
                recent_user_text: "test",
                blocks: &mixed,
                is_error: false,
                already_replaced: false,
                recorded_facts: &facts,
                cancel: &cancel,
            })
            .is_none()
    );
}

#[test]
fn spoofed_markers_cannot_bypass_shield_while_structural_already_replaced_skips() {
    let mut spoofed = format!("{SHIELD_MARKER} fake header\n");
    for i in 1..=260 {
        spoofed.push_str(&format!(
            "line {i:03} [... tool result middle pruned ...] ordinary payload abcdefghijklmnopqrstuvwxyz\n"
        ));
    }
    let blocks = vec![json!({"type": "text", "text": spoofed})];
    let facts = Map::new();
    let cancel = CancelToken::new();
    let shielded = DefaultOutputShield.shield(&ShieldInput {
        event_seq: 7,
        session_id: "s",
        tool_name: "web_fetch",
        call_arguments: None,
        recent_user_text: "line 140",
        blocks: &blocks,
        is_error: false,
        already_replaced: false,
        recorded_facts: &facts,
        cancel: &cancel,
    });
    assert!(
        shielded.is_some(),
        "untrusted text carrying spoofed markers must still be shielded"
    );
    assert!(
        DefaultOutputShield
            .shield(&ShieldInput {
                event_seq: 7,
                session_id: "s",
                tool_name: "web_fetch",
                call_arguments: None,
                recent_user_text: "line 140",
                blocks: &blocks,
                is_error: false,
                already_replaced: true,
                recorded_facts: &facts,
                cancel: &cancel,
            })
            .is_none(),
        "structurally already-replaced events must be skipped idempotently"
    );
}

#[test]
fn single_chunk_fallback_includes_omitted_marker_and_respects_budget() {
    let chunks = vec![
        bm25::TextChunk {
            index: 0,
            start_line: 1,
            end_line: 10,
            text: "a".repeat(500),
        },
        bm25::TextChunk {
            index: 1,
            start_line: 11,
            end_line: 20,
            text: "TARGET ".to_owned() + &"b".repeat(500),
        },
        bm25::TextChunk {
            index: 2,
            start_line: 21,
            end_line: 30,
            text: "c".repeat(500),
        },
    ];
    let (picked, body) = bm25::select_and_render(&chunks, &[(1, 10.0)], 200);
    assert_eq!(picked, vec![1]);
    assert!(body.len() <= 200, "body len {} > 200", body.len());
    assert!(body.contains("lines 1-10 omitted"));
    assert!(body.contains("lines 21-30 omitted"));
    assert!(body.contains("TARGET"));
}

#[test]
fn oversized_input_and_cancel_token_behave_safely() {
    let huge = format!(
        "HEAD_SENTINEL\n{}\nTAIL_SENTINEL",
        "0123456789abcdef\n".repeat(150_000)
    );
    assert!(huge.len() > bm25::MAX_BM25_BYTES);
    let blocks = vec![json!({"type": "text", "text": huge})];
    let facts = Map::new();
    let cancel = CancelToken::new();
    let out = DefaultOutputShield
        .shield(&ShieldInput {
            event_seq: 11,
            session_id: "s",
            tool_name: "run_command",
            call_arguments: None,
            recent_user_text: "check",
            blocks: &blocks,
            is_error: false,
            already_replaced: false,
            recorded_facts: &facts,
            cancel: &cancel,
        })
        .expect("oversized output should use fast head+tail path");
    let body = out[0]["text"].as_str().unwrap();
    assert!(body.len() <= SHIELD_RETURN_BYTES);
    assert!(body.contains("HEAD_SENTINEL"));
    assert!(body.contains("TAIL_SENTINEL"));
    assert!(body.contains("oversized"));

    cancel.cancel();
    assert!(
        DefaultOutputShield
            .shield(&ShieldInput {
                event_seq: 11,
                session_id: "s",
                tool_name: "run_command",
                call_arguments: None,
                recent_user_text: "check",
                blocks: &blocks,
                is_error: false,
                already_replaced: false,
                recorded_facts: &facts,
                cancel: &cancel,
            })
            .is_none(),
        "cancelled token must skip shielding immediately"
    );
}

#[test]
fn long_command_does_not_starve_later_intent_fields_or_inject_generic_tool_noise() {
    let long_cmd = format!("cargo test {}", "padding_arg_".repeat(50));
    let args = json!({
        "command": long_cmd,
        "description": "Verify NeedleAuthFlow",
        "path": "src/auth/jwt_verify.rs",
    });
    let terms = bm25::extract_intent_terms("run_command", Some(&args), "");
    assert!(!terms.contains(&"run_command".to_owned()));
    assert!(terms.contains(&"needle".to_owned()));
    assert!(terms.contains(&"jwt".to_owned()));
    assert!(terms.contains(&"verify".to_owned()));
}

#[test]
fn tool_output_search_redacts_embedded_json_caps_escaped_reply_and_validates_args() {
    let (storage, root) = roots("output-shield-tool-audit");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(storage.join("sessions")).unwrap();
    let sessions =
        Arc::new(SessionService::new(storage.join("sessions"), JsonlCompression::Zstd).unwrap());
    let _session = sessions
        .new_session(&ProjectKey::from_cwd(&root.display().to_string()))
        .unwrap();

    // 1. 写入含内嵌 JSON（无 sk- 前缀）及二层嵌套 stdout JSON 的工具结果。
    let inner_json = json!({
        "password": "plain_nested_password_999",
        "note": "INNER_FIND_ME"
    })
    .to_string();
    let outer_json = json!({
        "api_key": "plain_raw_apikey_without_prefix_777",
        "authorization": "Basic dXNlcjpzZWNyZXQ=",
        "stdout": inner_json,
        "status": "ok"
    })
    .to_string();
    let seq_secret = append_tool_result(&sessions, "call-secret", "custom_api", &outer_json);

    // 2. 写入全由高转义膨胀字符（引号、反斜杠、控制字符）组成的载荷。
    let escape_heavy = format!("{}\n", "\"\\\x07".repeat(300)).repeat(12);
    let seq_escape = append_tool_result(&sessions, "call-escape", "dump_raw", &escape_heavy);

    let search_tool = tool::ToolOutputSearchTool {
        sessions: sessions.clone(),
    };
    let project = Project::new(&root);
    let cancel = CancelToken::new();

    // 校验内嵌 JSON 脱敏与真实 tool_name。
    let redacted_reply = search_tool
        .invoke(
            &json!({"event_seq": seq_secret, "query": "INNER_FIND_ME"}),
            &project,
            &cancel,
        )
        .unwrap();
    let reply_str = serde_json::to_string(&redacted_reply).unwrap();
    assert_eq!(redacted_reply["tool_name"], "custom_api");
    assert!(reply_str.contains("INNER_FIND_ME"));
    assert!(reply_str.contains("[REDACTED]"));
    assert!(!reply_str.contains("plain_raw_apikey_without_prefix_777"));
    assert!(!reply_str.contains("plain_nested_password_999"));
    assert!(!reply_str.contains("dXNlcjpzZWNyZXQ"));

    // 校验高转义膨胀载荷序列化后严格不超过 4096 B。
    let escaped_reply = search_tool
        .invoke(
            &json!({"event_seq": seq_escape, "offset": 0}),
            &project,
            &cancel,
        )
        .unwrap();
    let serialized = serde_json::to_string(&escaped_reply).unwrap();
    assert!(
        serialized.len() <= tool::MAX_REPLY_BYTES,
        "escaped reply exceeded cap: {} > {}",
        serialized.len(),
        tool::MAX_REPLY_BYTES
    );

    // 校验越界 offset 与取消令牌拦截。
    assert!(
        search_tool
            .invoke(
                &json!({"event_seq": seq_escape, "offset": u64::MAX}),
                &project,
                &cancel,
            )
            .is_err()
    );
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert!(
        search_tool
            .invoke(&json!({"event_seq": seq_secret}), &project, &cancelled)
            .is_err()
    );

    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

fn append_tool_result(
    sessions: &SessionService,
    call_id: &str,
    tool_name: &str,
    text: &str,
) -> u64 {
    let journal = sessions.journal().unwrap();
    let range = journal
        .append_atomic_durable(&[
            NewSessionEvent::new(
                "assistant/message",
                json!({
                    "turn": 1, "step": 0,
                    "message": {
                        "id": format!("msg-{call_id}"),
                        "role": "assistant",
                        "content": [{
                            "type": "tool-call",
                            "id": call_id,
                            "name": tool_name,
                            "arguments": "{}"
                        }],
                        "source": {"kind": "model", "provider": "t", "model": "m"},
                    }
                }),
            )
            .append(Vec::new()),
            NewSessionEvent::new(
                "tool/result",
                json!({
                    "turn": 1, "step": 0,
                    "message": {
                        "role": "tool",
                        "toolCallId": call_id,
                        "content": [{"type": "text", "text": text}],
                        "isError": false,
                    }
                }),
            )
            .append(Vec::new()),
        ])
        .unwrap();
    sessions.sync_active().unwrap();
    range.start + 1
}

struct DumpBuildLogTool;

impl crate::Tool for DumpBuildLogTool {
    fn definition(&self) -> crate::ToolDefinition {
        crate::ToolDefinition {
            name: "dump_build_log".into(),
            description: "Return full build log without pagination cursor.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
                "additionalProperties": false
            }),
            effect: crate::ToolEffect::Read,
            strict: true,
        }
    }

    fn invoke(
        &self,
        arguments: &Value,
        project: &Project,
        _cancel: &CancelToken,
    ) -> Result<Value, crate::ToolError> {
        let rel = arguments["path"].as_str().unwrap_or("build.log");
        let text = std::fs::read_to_string(project.root().join(rel))
            .map_err(|e| crate::ToolError::new(e.to_string()))?;
        Ok(json!({
            "exit_code": 1,
            "api_key": "plain_embedded_secret_no_prefix_555",
            "stdout": text,
        }))
    }
}

struct E2eProviderPlugin {
    script: Arc<dyn TestModelScript>,
}

const E2E_DESCRIPTOR: PluginDescriptor = PluginDescriptor {
    id: PluginId::new("test.output_shield_e2e"),
    scope: ScopeKind::TrustedProject,
    provides: &[],
    requires: &[
        crate::plugins::services::PROVIDER_SERVICE_ID,
        TOOL_SERVICE_ID,
    ],
    optional: &[],
};

impl Plugin for E2eProviderPlugin {
    fn descriptor(&self) -> &'static PluginDescriptor {
        &E2E_DESCRIPTOR
    }

    fn mount(&self, context: &mut PluginContext<'_>) -> Result<(), PluginError> {
        TestProviderPlugin {
            behavior: TestBehavior::Scripted(self.script.clone()),
        }
        .mount(context)?;
        let tools = context
            .require(TOOL_SERVICE)
            .map_err(|e| PluginError::new(e.to_string()))?;
        let lease = tools
            .register(context.owner(), Arc::new(DumpBuildLogTool))
            .map_err(|e| PluginError::new(e.to_string()))?;
        context.defer(move || lease.revoke().map_err(|e| DisposeError::new(e.to_string())));
        Ok(())
    }
}

struct ShieldFlowScript {
    step: AtomicUsize,
    seen_step2_result: Arc<Mutex<String>>,
    seen_step3_recall: Arc<Mutex<String>>,
    captured_seq: Arc<Mutex<Option<u64>>>,
}

impl TestModelScript for ShieldFlowScript {
    fn stream(
        &self,
        request: crate::ModelRequest<'_>,
        events: &mut dyn crate::ModelEventSink,
    ) -> Result<ModelResponse, ModelError> {
        // 忽略后台标题生成等无工具请求。
        if request.tools.is_empty() {
            return Ok(simple_response("shield title"));
        }
        let step = self.step.fetch_add(1, Ordering::SeqCst);
        match step {
            0 => {
                let call = crate::ToolCall {
                    id: "call-big-log".into(),
                    name: "dump_build_log".into(),
                    arguments: json!({"path": "build.log"}),
                };
                events.emit(crate::ModelEvent::ToolCallCompleted { call: call.clone() });
                Ok(ModelResponse {
                    text: String::new(),
                    tool_calls: vec![call],
                    finish_reason: FinishReason::ToolCalls,
                    usage: Some(crate::Usage {
                        input_tokens: 20,
                        output_tokens: 5,
                        ..Default::default()
                    }),
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
            1 => {
                let first_result = request
                    .items
                    .iter()
                    .find_map(|item| match item {
                        crate::ModelItem::ToolResult(r) if r.call_id == "call-big-log" => Some(
                            r.output
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| r.output.to_string()),
                        ),
                        _ => None,
                    })
                    .unwrap_or_default();
                *self.seen_step2_result.lock().unwrap() = first_result.clone();
                let seq = extract_event_seq(&first_result)
                    .expect("shielded output must carry event_seq pointer");
                *self.captured_seq.lock().unwrap() = Some(seq);
                let call = crate::ToolCall {
                    id: "call-recall".into(),
                    name: TOOL_NAME.into(),
                    arguments: json!({"event_seq": seq, "query": "SENTINEL_ALPHA_9981"}),
                };
                events.emit(crate::ModelEvent::ToolCallCompleted { call: call.clone() });
                Ok(ModelResponse {
                    text: String::new(),
                    tool_calls: vec![call],
                    finish_reason: FinishReason::ToolCalls,
                    usage: Some(crate::Usage {
                        input_tokens: 40,
                        output_tokens: 8,
                        ..Default::default()
                    }),
                    provider_response_id: None,
                    provider_state: Vec::new(),
                    reasoning: None,
                })
            }
            2 => {
                let recall = request
                    .items
                    .iter()
                    .find_map(|item| match item {
                        crate::ModelItem::ToolResult(r) if r.call_id == "call-recall" => {
                            Some(r.output.to_string())
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                *self.seen_step3_recall.lock().unwrap() = recall;
                events.emit(crate::ModelEvent::TextDelta {
                    delta: "found sentinel".into(),
                });
                Ok(simple_response("found sentinel"))
            }
            _ => Ok(simple_response("done")),
        }
    }
}

fn simple_response(text: &str) -> ModelResponse {
    ModelResponse {
        text: text.into(),
        tool_calls: Vec::new(),
        finish_reason: FinishReason::Completed,
        usage: Some(crate::Usage {
            input_tokens: 15,
            output_tokens: 4,
            ..Default::default()
        }),
        provider_response_id: None,
        provider_state: Vec::new(),
        reasoning: None,
    }
}

fn extract_event_seq(text: &str) -> Option<u64> {
    let needle = "\"event_seq\":";
    let start = text.find(needle)? + needle.len();
    let digits: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn write_large_fixture_log(root: &std::path::Path) {
    let mut lines = Vec::new();
    for i in 1..=180 {
        if i == 75 {
            lines.push("LOGLINE 075 ERROR NeedleTimeoutError in gateway handshake".to_owned());
        } else if i == 130 {
            lines.push(
                "LOGLINE 130 SENTINEL_ALPHA_9981 token=sk-live-secret1234567890abcdef123456"
                    .to_owned(),
            );
        } else {
            lines.push(format!(
                "LOGLINE {i:03} routine build output padding {}",
                "0123456789abcdefghijklmnopqrstuvwxyz".repeat(4)
            ));
        }
    }
    std::fs::write(root.join("build.log"), lines.join("\n")).unwrap();
}

#[test]
fn end_to_end_shields_large_output_preserves_cache_safety_and_recalls_across_reopen() {
    let (storage, root) = roots("output-shield-e2e");
    std::fs::create_dir_all(&root).unwrap();
    write_large_fixture_log(&root);

    let seen_step2 = Arc::new(Mutex::new(String::new()));
    let seen_step3 = Arc::new(Mutex::new(String::new()));
    let captured_seq = Arc::new(Mutex::new(None));
    let script = Arc::new(ShieldFlowScript {
        step: AtomicUsize::new(0),
        seen_step2_result: seen_step2.clone(),
        seen_step3_recall: seen_step3.clone(),
        captured_seq: captured_seq.clone(),
    });
    let mut app = BootstrapApplication::open(Project::new(&root), storage.clone())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(E2eProviderPlugin { script }))
        .unwrap();
    configure_test_model(&app);
    assert!(app.builtin_availability()[PLUGIN_ID.as_str()].enabled);

    let (tx, rx) = mpsc::channel();
    let handle = app
        .start_run(crate::ApplicationRunRequest {
            message: crate::message::PendingMessage::text("请检查 NeedleTimeoutError 报错"),
            approver: Arc::new(CountingApprover(Arc::new(AtomicUsize::new(0)))),
            asker: None,
            events: Box::new(Vec::new()),
            completion: tx,
        })
        .unwrap();
    let session_id = handle.session_id().unwrap().to_string();
    handle.join().unwrap();
    let done = rx.recv_timeout(crate::test_support::HANG).unwrap().unwrap();
    assert_eq!(done.output, "found sentinel");

    // 1. 首步超大结果在进入模型前即被精选压缩，严格遵守预算并精准命中 NeedleTimeoutError。
    let shielded = seen_step2.lock().unwrap().clone();
    assert!(shielded.contains(SHIELD_MARKER));
    assert!(shielded.contains("NeedleTimeoutError"));
    assert!(
        shielded.len() <= SHIELD_RETURN_BYTES,
        "shielded size {} > {}",
        shielded.len(),
        SHIELD_RETURN_BYTES
    );

    // 2. 回查工具找回被省略中段 SENTINEL_ALPHA_9981，带真实 tool_name 且彻底脱敏所有密钥。
    let recalled = seen_step3.lock().unwrap().clone();
    assert!(recalled.contains("SENTINEL_ALPHA_9981"));
    assert!(recalled.contains("dump_build_log"));
    assert!(!recalled.contains("sk-live-secret1234567890abcdef123456"));
    assert!(!recalled.contains("plain_embedded_secret_no_prefix_555"));

    // 3. 核对 journal：仅替换一次（前缀缓存安全），且原始完整结果永在 journal。
    let seq = captured_seq.lock().unwrap().unwrap();
    app.close().unwrap();
    let backend = JsonlBackend::new(storage.join("sessions"), JsonlCompression::Zstd, false);
    let header = backend
        .list_headers()
        .unwrap()
        .into_iter()
        .find(|h| h.id.as_str() == session_id)
        .unwrap();
    let key = SessionKey {
        project: ProjectKey::from_cwd(header.cwd.as_ref().unwrap()),
        id: header.id,
    };
    let events = backend.load(&key, false).unwrap().events;
    let prune_count = events
        .iter()
        .filter(|e| e.event_type == "compaction/prune")
        .count();
    assert_eq!(
        prune_count, 1,
        "shield must replace fresh output exactly once"
    );
    let orig_event = events.iter().find(|e| e.seq == seq).unwrap();
    assert!(orig_event.data.to_string().contains("SENTINEL_ALPHA_9981"));

    // 4. 冷重启重开会话：surface 与活态一致，且 tool_output_search 仍可顺序分页与防跨会话越权。
    let reopened = BootstrapApplication::open(Project::new(&root), storage.clone())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    let recall_tool = reopened.tools_for_test().get(TOOL_NAME).unwrap();
    let seq_page = recall_tool
        .invoke(
            &json!({"event_seq": seq, "query": "no_such_term_xyzzy", "offset": 0}),
            &Project::new(&root),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(seq_page["mode"], "sequential");
    assert_eq!(seq_page["tool_name"], "dump_build_log");
    assert!(seq_page["next_offset"].as_u64().is_some());
    assert!(
        recall_tool
            .invoke(
                &json!({"event_seq": seq, "session_id": "foreign-session"}),
                &Project::new(&root),
                &CancelToken::new(),
            )
            .is_err()
    );
    reopened.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn disabling_output_shield_builtin_removes_service_and_tool_without_residual_effect() {
    let (storage, root) = roots("output-shield-disabled");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::write(
        storage.join("builtin-plugins.json"),
        json!({
            "unit": {"name": "builtin-plugins", "version": 1},
            "disabled": [PLUGIN_ID.as_str()],
        })
        .to_string(),
    )
    .unwrap();
    let app = BootstrapApplication::open(Project::new(&root), storage.clone())
        .unwrap()
        .authorize_and_mount_with_provider(Arc::new(TestProviderPlugin {
            behavior: TestBehavior::Success,
        }))
        .unwrap();
    assert!(!app.builtin_availability()[PLUGIN_ID.as_str()].enabled);
    assert!(app.tools_for_test().get(TOOL_NAME).is_none());
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}
