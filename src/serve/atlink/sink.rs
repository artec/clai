//! 双面事件扇出 Sink：将核心 `RunEvent` 同步推送至本机 SSE 前端与 ATLink 远端通道。

use super::super::remote::RemoteLocale;
use super::super::state::ServeShared;
use crate::event::{EventSink, RunEvent};
use crate::i18n::{UiMessage, tool_action};
use crate::model::ModelEvent;
use crate::redact::redact_secrets;
use atlink_client::{BackendPermissionRequest, ClientError, TurnStreamEvent};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

/// 桥接消息：将 CLAT 运行线程产生的流式事件与权限请求转发至 `run_prompt` 栈帧。
pub(crate) enum BridgeEvent {
    Stream(TurnStreamEvent),
    Permission {
        request: BackendPermissionRequest,
        reply_tx: mpsc::SyncSender<Result<String, ClientError>>,
    },
}

/// 同步服务本地前端（SSE）与 ATLink 远端（WS 草稿 + FinalText 累积）的事件接收器。
pub(crate) struct AtlinkDualSink {
    shared: Arc<ServeShared>,
    session_id: String,
    locale: RemoteLocale,
    bridge_tx: mpsc::Sender<BridgeEvent>,
    streamed_text: Arc<AtomicBool>,
}

impl AtlinkDualSink {
    pub(crate) fn new(
        shared: Arc<ServeShared>,
        session_id: String,
        locale: RemoteLocale,
        bridge_tx: mpsc::Sender<BridgeEvent>,
    ) -> Self {
        Self {
            shared,
            session_id,
            locale,
            bridge_tx,
            streamed_text: Arc::new(AtomicBool::new(false)),
        }
    }

    fn emit_stream(&self, event: TurnStreamEvent) {
        let _ = self.bridge_tx.send(BridgeEvent::Stream(event));
    }

    fn emit_text_delta(&self, raw_delta: &str) {
        let clean = redact_secrets(raw_delta);
        if clean.is_empty() {
            return;
        }
        self.streamed_text.store(true, Ordering::Release);
        self.emit_stream(TurnStreamEvent::TextDelta(clean.clone()));
        self.emit_stream(TurnStreamEvent::SessionUpdate(json!({
            "sessionId": self.session_id,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": clean },
            }
        })));
    }

    fn emit_progress_step(&self, label: String) {
        let clean = redact_secrets(&label);
        if clean.is_empty() {
            return;
        }
        self.emit_stream(TurnStreamEvent::ProgressStep(clean.clone()));
        self.emit_stream(TurnStreamEvent::SessionUpdate(json!({
            "sessionId": self.session_id,
            "update": {
                "sessionUpdate": "tool_call",
                "title": clean,
            }
        })));
    }
}

impl EventSink for AtlinkDualSink {
    fn emit(&mut self, event: RunEvent) {
        // 第一优先：原样扇出给电脑端 CLAT Web / Desktop / `clat attach` TUI（INV-S2）。
        self.shared.fanout_run_event(&event);
        match &event {
            RunEvent::ModelStream {
                event: ModelEvent::TextDelta { delta },
                ..
            } => self.emit_text_delta(delta),
            RunEvent::ToolStarted { tool, .. } => {
                // 使用三语人类可读工具标签，绝不泄露原始 snake_case 或内部插件名。
                let msg =
                    UiMessage::new("remote.tool_running").arg_message("action", tool_action(tool));
                let rendered = self.locale.current().render(&msg);
                self.emit_progress_step(rendered);
            }
            // 非流式模型或测试桩可能仅在 RunCompleted 产出全文，确保终态正文完整。
            RunEvent::RunCompleted { output, .. }
                if !self.streamed_text.load(Ordering::Acquire) && !output.is_empty() =>
            {
                self.emit_text_delta(output);
            }
            _ => {}
        }
    }
}
