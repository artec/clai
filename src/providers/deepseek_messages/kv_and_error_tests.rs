//! PR-11：DeepSeek Messages 离线 SSE 故障注入矩阵与 KV Cache 前缀稳定性回归测试。
//!
//! 全离线（`127.0.0.1:0` 临时本地 HTTP/SSE 桩 + 纯内存构建），无需真实网络与 API Key。

use super::*;
use crate::model::{
    ModelCapabilities, ModelOptions, ModelProtocol, SystemPromptUpdateMode, ToolUpdateMode,
};
use crate::plugins::services::RuntimePrefixTracker;
use crate::providers::{RetryPolicy, retry_model_with};
use crate::session::adapter::surface_to_model_items_for_capabilities;
use crate::session::event::{SessionEvent, payloads};
use crate::session::surface::Surface;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

struct ScriptedSseServer {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl ScriptedSseServer {
    fn spawn(responses: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind scripted sse server");
        let port = listener.local_addr().expect("local addr").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let mut queue: VecDeque<String> = responses.into();
        let handle = std::thread::spawn(move || {
            while let Some(raw_response) = queue.pop_front() {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let req = read_http_request(&mut stream);
                captured.lock().expect("captured").push(req);
                let _ = stream.write_all(raw_response.as_bytes());
                let _ = stream.flush();
            }
        });
        Self {
            port,
            requests,
            handle: Some(handle),
        }
    }

    fn captured_requests(&self) -> Vec<String> {
        self.requests.lock().expect("captured").clone()
    }
}

impl Drop for ScriptedSseServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) | Err(_) => return String::from_utf8_lossy(&buf).into_owned(),
            Ok(_) => buf.push(byte[0]),
        }
        if buf.len() > 64 * 1024 {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let content_length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    if content_length > 0 && content_length <= 1024 * 1024 {
        let mut body = vec![0u8; content_length];
        let _ = stream.read_exact(&mut body);
        buf.extend_from_slice(&body);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn http_json(status: &str, extra_headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn http_sse(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn ok_sse(text: &str) -> String {
    http_sse(&format!(
        "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_ok\",\"usage\":{{\"input_tokens\":10,\"cache_read_input_tokens\":80,\"output_tokens\":0}}}}}}\n\n\
         data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"text\",\"text\":\"\"}}}}\n\n\
         data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{text}\"}}}}\n\n\
         data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n\
         data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":4}}}}\n\n\
         data: {{\"type\":\"message_stop\"}}\n\n"
    ))
}

fn messages_config(port: u16, addition_only: bool) -> ModelConfig {
    let mut config = ModelConfig {
        protocol: ModelProtocol::DeepSeekMessages,
        model: "deepseek-chat".into(),
        endpoint: format!("http://127.0.0.1:{port}"),
        request_path: "/v1/messages".into(),
        ..ModelConfig::default()
    };
    if addition_only {
        config.capabilities.system_prompt_update = SystemPromptUpdateMode::InHistory;
        config.capabilities.tool_update = ToolUpdateMode::AdditionOnly;
    }
    config
}

fn fast_retry_policy(max_attempts: usize) -> RetryPolicy {
    RetryPolicy {
        max_attempts,
        backoff: vec![Duration::from_millis(1)],
        jitter_ratio: 0.0,
        ..RetryPolicy::default()
    }
}

fn sample_tool() -> ToolDefinition {
    ToolDefinition {
        name: "read_file".into(),
        description: "Read a file".into(),
        input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        effect: crate::tool::ToolEffect::Read,
        strict: false,
    }
}

#[test]
fn http_429_and_500_retry_and_recover_with_beta_header() {
    let server = ScriptedSseServer::spawn(vec![
        http_json(
            "429 Too Many Requests",
            "Retry-After: 0\r\nx-deepseek-request-id: ds-429-req\r\n",
            r#"{"error":{"type":"rate_limit_error","message":"too many requests"}}"#,
        ),
        http_json(
            "500 Internal Server Error",
            "request-id: ds-500-req\r\n",
            r#"{"error":{"type":"overloaded_error","message":"server busy"}}"#,
        ),
        ok_sse("recovered"),
    ]);
    let config = messages_config(server.port, true);
    let mut model = retry_model_with(
        "deepseek-messages",
        "deepseek-chat",
        Box::new(move || {
            Ok(Box::new(
                DeepSeekMessagesModel::from_runtime_fields(vec!["k".into()], &config)
                    .expect("model"),
            ))
        }),
        fast_retry_policy(4),
    );
    let items = [ModelItem::user_text("ping")];
    let tools = [sample_tool()];
    let options = ModelOptions::default();
    let cancel = CancelToken::new();
    let mut events = Vec::new();
    let resp = model
        .stream(
            ModelRequest {
                instructions: Some("sys"),
                items: &items,
                tools: &tools,
                options: &options,
                cancel: &cancel,
                session_id: None,
            },
            &mut events,
        )
        .expect("429 + 500 should retry and recover");

    assert_eq!(resp.text, "recovered");
    assert_eq!(resp.finish_reason, FinishReason::Completed);
    let reqs = server.captured_requests();
    assert_eq!(reqs.len(), 3);
    // 对齐 DSH adapter.ts：默认使用 x-api-key 认证头，且在无 tool_addition/tool_removal 块时不发送多余 anthropic-beta 头。
    assert!(
        reqs.iter()
            .all(|raw| raw.to_ascii_lowercase().contains("x-api-key: k")
                && !raw.to_ascii_lowercase().contains("authorization:")),
        "default DeepSeek Messages auth must send x-api-key without Bearer authorization"
    );
    assert!(
        reqs.iter().all(|raw| !raw
            .to_ascii_lowercase()
            .contains(MID_CONVERSATION_TOOLS_BETA)),
        "ordinary request without tool_addition/tool_removal blocks must not send anthropic-beta"
    );
    assert!(body_has_mid_conversation_tool_changes(&json!({
        "messages": [{"role": "system", "content": [{"type": "tool_addition", "tool": {"type": "tool_reference", "name": "web_search"}}]}]
    })));
    let retries: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            ModelEvent::RetryScheduled { failure, .. } => Some(failure.message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(retries.len(), 2);
    assert!(retries[0].contains("ds-429-req"), "{}", retries[0]);
    assert!(retries[1].contains("ds-500-req"), "{}", retries[1]);
}

#[test]
fn non_retryable_401_402_and_refusal_fail_fast_with_diagnostics() {
    // 401 Authentication
    let s401 = ScriptedSseServer::spawn(vec![http_json(
        "401 Unauthorized",
        "request-id: ds-auth-1\r\n",
        r#"{"error":{"type":"authentication_error","message":"invalid key"}}"#,
    )]);
    let cfg = messages_config(s401.port, false);
    let mut m401 = retry_model_with(
        "deepseek-messages",
        "deepseek-chat",
        Box::new(move || {
            Ok(Box::new(
                DeepSeekMessagesModel::from_runtime_fields(vec!["bad".into()], &cfg)
                    .expect("model"),
            ))
        }),
        fast_retry_policy(4),
    );
    let items = [ModelItem::user_text("hi")];
    let options = ModelOptions::default();
    let cancel = CancelToken::new();
    let err = m401
        .stream(
            ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &cancel,
                session_id: None,
            },
            &mut Vec::new(),
        )
        .expect_err("401 must fail");
    assert_eq!(err.kind(), ModelErrorKind::Authentication);
    assert_eq!(err.provider_request_id(), Some("ds-auth-1"));
    assert_eq!(s401.captured_requests().len(), 1);

    // 402 QuotaExhausted
    let s402 = ScriptedSseServer::spawn(vec![http_json(
        "402 Payment Required",
        "x-deepseek-request-id: ds-quota-2\r\n",
        r#"{"error":{"type":"invalid_request_error","code":"insufficient_balance","message":"no balance"}}"#,
    )]);
    let cfg = messages_config(s402.port, false);
    let mut m402 = retry_model_with(
        "deepseek-messages",
        "deepseek-chat",
        Box::new(move || {
            Ok(Box::new(
                DeepSeekMessagesModel::from_runtime_fields(vec!["k".into()], &cfg).expect("model"),
            ))
        }),
        fast_retry_policy(4),
    );
    let err = m402
        .stream(
            ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &cancel,
                session_id: None,
            },
            &mut Vec::new(),
        )
        .expect_err("402 must fail");
    assert_eq!(err.kind(), ModelErrorKind::QuotaExhausted);
    assert_eq!(err.model_hint(), Some(ModelErrorHint::QuotaExhausted));
    assert_eq!(err.provider_request_id(), Some("ds-quota-2"));
    assert_eq!(s402.captured_requests().len(), 1);

    // 200 SSE Refusal
    let s_refusal = ScriptedSseServer::spawn(vec![http_sse(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_ref\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\",\"stop_details\":{\"explanation\":\"safety\"}},\"usage\":{\"output_tokens\":1}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ))]);
    let cfg = messages_config(s_refusal.port, false);
    let mut m_ref = retry_model_with(
        "deepseek-messages",
        "deepseek-chat",
        Box::new(move || {
            Ok(Box::new(
                DeepSeekMessagesModel::from_runtime_fields(vec!["k".into()], &cfg).expect("model"),
            ))
        }),
        fast_retry_policy(4),
    );
    let err = m_ref
        .stream(
            ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &cancel,
                session_id: None,
            },
            &mut Vec::new(),
        )
        .expect_err("refusal must fail without retry");
    assert_eq!(err.kind(), ModelErrorKind::ContentRefused);
    assert_eq!(err.model_hint(), Some(ModelErrorHint::ContentRefused));
    assert_eq!(s_refusal.captured_requests().len(), 1);
}

#[test]
fn sse_anomalies_retry_before_visible_output_and_never_retry_after_visible_truncation() {
    let empty_sse = http_sse(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_e\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":0}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ));
    let invalid_tool_sse = http_sse(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_t\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"[1,2]\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ));
    let mid_stream_overloaded = http_sse(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_o\"}}\n\n",
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n"
    ));
    let server = ScriptedSseServer::spawn(vec![
        empty_sse,
        invalid_tool_sse,
        mid_stream_overloaded,
        ok_sse("final-ok"),
    ]);
    let cfg = messages_config(server.port, false);
    let mut model = retry_model_with(
        "deepseek-messages",
        "deepseek-chat",
        Box::new(move || {
            Ok(Box::new(
                DeepSeekMessagesModel::from_runtime_fields(vec!["k".into()], &cfg).expect("model"),
            ))
        }),
        fast_retry_policy(4),
    );
    let items = [ModelItem::user_text("run")];
    let options = ModelOptions::default();
    let cancel = CancelToken::new();
    let resp = model
        .stream(
            ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &cancel,
                session_id: None,
            },
            &mut Vec::new(),
        )
        .expect("empty + invalid_tool + overloaded should recover on 4th attempt");
    assert_eq!(resp.text, "final-ok");
    assert_eq!(server.captured_requests().len(), 4);

    // 可见文本发出后流被截断：INV-R1 禁止重试，必须返回 StreamClosed。
    let truncated_after_text = http_sse(concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_tr\"}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n"
    ));
    let s_trunc = ScriptedSseServer::spawn(vec![truncated_after_text]);
    let cfg_t = messages_config(s_trunc.port, false);
    let mut m_trunc = retry_model_with(
        "deepseek-messages",
        "deepseek-chat",
        Box::new(move || {
            Ok(Box::new(
                DeepSeekMessagesModel::from_runtime_fields(vec!["k".into()], &cfg_t)
                    .expect("model"),
            ))
        }),
        fast_retry_policy(4),
    );
    let err = m_trunc
        .stream(
            ModelRequest {
                instructions: None,
                items: &items,
                tools: &[],
                options: &options,
                cancel: &cancel,
                session_id: None,
            },
            &mut Vec::new(),
        )
        .expect_err("truncated stream after visible output must fail without retry");
    assert_eq!(err.kind(), ModelErrorKind::StreamClosed);
    assert_eq!(s_trunc.captured_requests().len(), 1);
}

#[test]
fn kv_cache_prefix_remains_byte_identical_across_turns_with_in_history_updates() {
    let caps = ModelCapabilities {
        system_prompt_update: SystemPromptUpdateMode::InHistory,
        tool_update: ToolUpdateMode::AdditionOnly,
        ..ModelCapabilities::default()
    };
    let mut config = ModelConfig {
        protocol: ModelProtocol::DeepSeekMessages,
        model: "deepseek-chat".into(),
        capabilities: caps.clone(),
        ..ModelConfig::default()
    };
    config.output_limit = Some(4096);

    // Turn 1：首条 system + 用户消息 + 助手回复。
    let mut events = vec![
        SessionEvent::new(
            "system/message",
            0,
            1,
            json!({
                "turn": 1, "step": 0,
                "message": { "id": "s0", "role": "system", "content": [{ "type": "text", "text": "BASE_SYSTEM_V1" }] }
            }),
        )
        .append(Vec::new()),
        SessionEvent::new("user/message", 1, 2, payloads::user_message("turn 1 question"))
            .append(Vec::new()),
        SessionEvent::new(
            "assistant/message",
            2,
            3,
            json!({
                "turn": 1, "step": 0,
                "message": {
                    "id": "a1", "role": "assistant",
                    "content": [{ "type": "text", "text": "turn 1 answer" }],
                    "source": { "kind": "model", "provider": "deepseek-messages", "model": "deepseek-chat" }
                }
            }),
        )
        .append(Vec::new()),
    ];
    let mut surface1 = Surface::default();
    for event in &events {
        surface1
            .apply_public(event, &events[..event.seq as usize])
            .expect("apply turn 1");
    }
    let proj1 = surface_to_model_items_for_capabilities(&events, &surface1, &caps).expect("proj1");
    let items1: Vec<ModelItem> = proj1.items.iter().map(|(_, item)| item.clone()).collect();

    let mut tracker = RuntimePrefixTracker::default();
    let rec1 = tracker.reconcile(Some("RUNTIME_PREFIX_V1".into()), items1.len(), true);
    let opts1 = ModelOptions {
        request_prefix: rec1.request_prefix,
        runtime_updates: rec1.runtime_updates,
        ..ModelOptions::default()
    };
    let cancel = CancelToken::new();
    let body1 = build_request_body(
        &config,
        &ModelRequest {
            instructions: proj1.protected_system_head.as_deref(),
            items: &items1,
            tools: &[],
            options: &opts1,
            cancel: &cancel,
            session_id: None,
        },
    )
    .expect("body1");

    // Turn 2：系统提示变更 + 工具增量激活 + 运行时前缀变更 + 新用户消息。
    events.push(
        SessionEvent::new(
            "system/message",
            3,
            4,
            json!({
                "turn": 2, "step": 0,
                "message": { "id": "s1", "role": "system", "content": [{ "type": "text", "text": "SYSTEM_RULE_V2" }] }
            }),
        )
        .append(Vec::new()),
    );
    events.push(
        SessionEvent::new(
            "developer/message",
            4,
            5,
            json!({
                "turn": 2, "step": 0,
                "message": {
                    "id": "d1", "role": "developer",
                    "content": [{ "type": "tool-addition", "toolName": "web_search" }],
                    "source": { "kind": "host" }
                }
            }),
        )
        .append(Vec::new()),
    );
    events.push(
        SessionEvent::new(
            "user/message",
            5,
            6,
            payloads::user_message("turn 2 question"),
        )
        .append(Vec::new()),
    );
    let mut surface2 = Surface::default();
    for event in &events {
        surface2
            .apply_public(event, &events[..event.seq as usize])
            .expect("apply turn 2");
    }
    let proj2 = surface_to_model_items_for_capabilities(&events, &surface2, &caps).expect("proj2");
    let items2: Vec<ModelItem> = proj2.items.iter().map(|(_, item)| item.clone()).collect();

    let rec2 = tracker.reconcile(Some("RUNTIME_PREFIX_V2".into()), items2.len(), true);
    let opts2 = ModelOptions {
        request_prefix: rec2.request_prefix,
        runtime_updates: rec2.runtime_updates,
        ..ModelOptions::default()
    };
    let body2 = build_request_body(
        &config,
        &ModelRequest {
            instructions: proj2.protected_system_head.as_deref(),
            items: &items2,
            tools: &[],
            options: &opts2,
            cancel: &cancel,
            session_id: None,
        },
    )
    .expect("body2");

    // 1. 顶层 system 完全冻结，逐字节一致。
    assert_eq!(body1["system"], json!("BASE_SYSTEM_V1"));
    assert_eq!(body2["system"], body1["system"]);

    // 2. Turn 1 已发送的所有 messages 前缀在 Turn 2 逐字节一致（保护 KV Cache 前缀命中）。
    let msgs1 = body1["messages"].as_array().expect("msgs1");
    let msgs2 = body2["messages"].as_array().expect("msgs2");
    assert!(msgs2.len() > msgs1.len());
    assert_eq!(
        &msgs2[..msgs1.len()],
        msgs1.as_slice(),
        "KV Cache prefix messages must remain byte-for-byte identical across turns"
    );

    // 3. Turn 2 变更仅追加在历史末尾，且 InHistory 模式下运行时更新作为 role=system 历史更新。
    let tail_json = serde_json::to_string(&msgs2[msgs1.len()..]).expect("tail json");
    assert!(tail_json.contains("SYSTEM_RULE_V2"));
    assert!(tail_json.contains("web_search"));
    assert!(tail_json.contains("RUNTIME_PREFIX_V2"));
    assert_eq!(msgs2.last().unwrap()["role"], json!("system"));

    // 4. Turn 3（回归判别：不锚定必红）：Turn 2 回复与 Turn 3 用户消息追加后，
    //    Turn 2 产生的 RUNTIME_PREFIX_V2 必须钉死在 Turn 2 原位，不得漂移到 Turn 3 尾部破坏前缀！
    events.push(
        SessionEvent::new(
            "assistant/message",
            6,
            7,
            json!({
                "turn": 2, "step": 0,
                "message": {
                    "id": "a2", "role": "assistant",
                    "content": [{ "type": "text", "text": "turn 2 answer" }],
                    "source": { "kind": "model", "provider": "deepseek-messages", "model": "deepseek-chat" }
                }
            }),
        )
        .append(Vec::new()),
    );
    events.push(
        SessionEvent::new(
            "user/message",
            7,
            8,
            payloads::user_message("turn 3 question"),
        )
        .append(Vec::new()),
    );
    let mut surface3 = Surface::default();
    for event in &events {
        surface3
            .apply_public(event, &events[..event.seq as usize])
            .expect("apply turn 3");
    }
    let proj3 = surface_to_model_items_for_capabilities(&events, &surface3, &caps).expect("proj3");
    let items3: Vec<ModelItem> = proj3.items.iter().map(|(_, item)| item.clone()).collect();
    let rec3 = tracker.reconcile(Some("RUNTIME_PREFIX_V2".into()), items3.len(), true);
    let opts3 = ModelOptions {
        request_prefix: rec3.request_prefix,
        runtime_updates: rec3.runtime_updates,
        ..ModelOptions::default()
    };
    let body3 = build_request_body(
        &config,
        &ModelRequest {
            instructions: proj3.protected_system_head.as_deref(),
            items: &items3,
            tools: &[],
            options: &opts3,
            cancel: &cancel,
            session_id: None,
        },
    )
    .expect("body3");
    let msgs3 = body3["messages"].as_array().expect("msgs3");
    assert!(msgs3.len() > msgs2.len());
    assert_eq!(
        &msgs3[..msgs2.len()],
        msgs2.as_slice(),
        "Turn 2 anchored runtime update must stay pinned in Turn 3 without drifting"
    );
}

#[test]
fn head_mode_rewrites_runtime_prefix_in_place_without_in_history_updates() {
    let mut tracker = RuntimePrefixTracker::default();
    let rec1 = tracker.reconcile(Some("PREFIX_V1".into()), 1, false);
    assert_eq!(rec1.request_prefix.as_deref(), Some("PREFIX_V1"));
    assert!(rec1.runtime_updates.is_empty());

    let rec2 = tracker.reconcile(Some("PREFIX_V2".into()), 3, false);
    assert_eq!(rec2.request_prefix.as_deref(), Some("PREFIX_V2"));
    assert!(rec2.runtime_updates.is_empty());
}
