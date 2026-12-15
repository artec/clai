//! 双面首答即赢权限审批器（AL-I4）：
//!
//! 当手机/网页发起的 CLAT 回合触发需审批工具调用时，同时在：
//! 1. 本机 `ServeShared.pending`（CLAT Web / Desktop / `clat attach` TUI 弹窗）；
//! 2. 远端 `atlink-client`（`session/request_permission`，含宿主机签名、剥离 `allow_always`）
//!    发起审批。任一端先作出裁决立即生效并自动撤销另一端弹窗；取消/超时/断连全部 fail-closed 拒绝。

use super::super::remote::RemoteLocale;
use super::super::state::{PendingApproval, ServeShared, SseFrame};
use super::sink::BridgeEvent;
use crate::i18n::{UiMessage, tool_action, tool_effect};
use crate::model::CancelToken;
use crate::permission::{PermissionApprover, PermissionDecision, PermissionRequest};
use crate::redact::redact_secrets;
use atlink_client::{BackendPermissionRequest, LocalPermissionCommand};
use atlink_core::{LocalDecisionSource, PermissionOption, PermissionOptionKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

/// 远端审批 TTL（毫秒），对齐 CLAT 本地审批 10 分钟窗口。
const ATLINK_APPROVAL_TTL_MS: u64 = 10 * 60 * 1_000;
const LOCAL_POLL_STEP: Duration = Duration::from_millis(25);
const LOCAL_RESEND_STEP: Duration = Duration::from_millis(25);

/// 供 `ClatAtlinkBackend` 注入的本机+远端双面单飞审批器。
pub(crate) struct AtlinkDualApprover {
    shared: Arc<ServeShared>,
    session_id: String,
    locale: RemoteLocale,
    bridge_tx: mpsc::Sender<BridgeEvent>,
    local_perm_tx: mpsc::Sender<LocalPermissionCommand>,
}

impl AtlinkDualApprover {
    pub(crate) fn new(
        shared: Arc<ServeShared>,
        session_id: String,
        locale: RemoteLocale,
        bridge_tx: mpsc::Sender<BridgeEvent>,
        local_perm_tx: mpsc::Sender<LocalPermissionCommand>,
    ) -> Self {
        Self {
            shared,
            session_id,
            locale,
            bridge_tx,
            local_perm_tx,
        }
    }

    fn current_answer(&self, decision: PermissionDecision) -> PermissionDecision {
        if decision == PermissionDecision::Allow && !self.shared.atlink_away.interactive() {
            return PermissionDecision::Deny {
                reason: "permission profile changed during authorization".into(),
            };
        }
        decision
    }

    fn publish_local_pending(
        &self,
        perm_id: &str,
        request: &PermissionRequest,
    ) -> mpsc::Receiver<PermissionDecision> {
        let (decision_tx, decision_rx) = mpsc::channel();
        let ctl = self
            .shared
            .scope_interaction(super::super::shapes::approval_requested_ctl(
                perm_id, request,
            ));
        let data = super::super::shapes::ctl_data(&ctl);
        let mut pending = self.shared.pending.lock().expect("serve pending lock");
        pending.insert(
            perm_id.to_owned(),
            PendingApproval {
                decision_tx,
                requested_data: data.clone(),
            },
        );
        self.shared.publish_notification("approval", Some(perm_id));
        self.shared.broadcast(SseFrame {
            event: "approval.requested",
            data,
        });
        decision_rx
    }

    fn clear_local_pending(&self, perm_id: &str) {
        let mut pending = self.shared.pending.lock().expect("serve pending lock");
        pending.remove(perm_id);
        self.shared.broadcast(SseFrame {
            event: "notice",
            data: super::super::shapes::ctl_data(&serde_json::json!({
                "kind": "approval_resolved",
                "payload": { "rpc_id": perm_id },
            })),
        });
    }

    fn build_remote_request(
        &self,
        perm_id: &str,
        request: &PermissionRequest,
    ) -> BackendPermissionRequest {
        let locale = self.locale.current();
        let summary = format_permission_summary(request, locale);
        let options = vec![
            PermissionOption {
                option_id: "allow_once".to_owned(),
                name: locale.text("atlink.perm_allow_once").to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                option_id: "reject_once".to_owned(),
                name: locale.text("atlink.perm_reject_once").to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ];
        BackendPermissionRequest {
            perm_request_id: Some(perm_id.to_owned()),
            session_id: self.session_id.clone(),
            tool_call_id: request.call_id.clone(),
            summary_text: summary,
            options,
            ttl_ms: ATLINK_APPROVAL_TTL_MS,
        }
    }
}

impl PermissionApprover for AtlinkDualApprover {
    fn restriction(
        &self,
        tool: &crate::ToolDefinition,
        call: &crate::ToolCall,
    ) -> crate::permission::PermissionRestriction {
        self.shared.atlink_away.restriction(tool, call)
    }

    fn decide(&self, request: PermissionRequest, cancel: &CancelToken) -> PermissionDecision {
        // Direct approver users (e.g. nested plugin requests) must not
        // reopen an interactive permission path while the owner is away.
        if !self.shared.atlink_away.interactive() {
            return PermissionDecision::Deny {
                reason: "remote permission profile does not permit approvals".into(),
            };
        }
        if cancel.is_cancelled() {
            return PermissionDecision::Deny {
                reason: "run cancelled".into(),
            };
        }
        let perm_id = format!("perm-{}", uuid::Uuid::new_v4().simple());
        let local_rx = self.publish_local_pending(&perm_id, &request);
        if let Ok(local_decision) = local_rx.try_recv() {
            self.clear_local_pending(&perm_id);
            return self.current_answer(local_decision);
        }

        let done = Arc::new(AtomicBool::new(false));
        let local_winner: Arc<Mutex<Option<PermissionDecision>>> = Arc::new(Mutex::new(None));
        let watcher = spawn_local_winner_watcher(
            perm_id.clone(),
            local_rx,
            cancel.clone(),
            Arc::clone(&done),
            Arc::clone(&local_winner),
            self.local_perm_tx.clone(),
        );

        let remote_req = self.build_remote_request(&perm_id, &request);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let remote_outcome = if self
            .bridge_tx
            .send(BridgeEvent::Permission {
                request: remote_req,
                reply_tx,
            })
            .is_ok()
        {
            reply_rx.recv().ok()
        } else {
            None
        };

        done.store(true, Ordering::Release);
        self.clear_local_pending(&perm_id);
        let _ = watcher.join();

        self.current_answer(resolve_final_decision(local_winner, remote_outcome, cancel))
    }
}

fn spawn_local_winner_watcher(
    perm_id: String,
    local_rx: mpsc::Receiver<PermissionDecision>,
    cancel: CancelToken,
    done: Arc<AtomicBool>,
    local_winner: Arc<Mutex<Option<PermissionDecision>>>,
    local_perm_tx: mpsc::Sender<LocalPermissionCommand>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !done.load(Ordering::Acquire) {
            if cancel.is_cancelled() {
                relay_local_command(&perm_id, "reject_once", &done, &local_perm_tx);
                return;
            }
            match local_rx.recv_timeout(LOCAL_POLL_STEP) {
                Ok(decision) => {
                    let option_id = match &decision {
                        PermissionDecision::Allow => "allow_once",
                        PermissionDecision::Deny { .. }
                        | PermissionDecision::Ask { .. }
                        | PermissionDecision::Unavailable { .. } => "reject_once",
                    };
                    *local_winner.lock().expect("local winner lock") = Some(decision);
                    relay_local_command(&perm_id, option_id, &done, &local_perm_tx);
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    })
}

/// 幂等投递 `LocalPermissionCommand` 直到 `request_permission` 封口返回，彻底消除注册前微秒级竞态。
fn relay_local_command(
    perm_id: &str,
    option_id: &str,
    done: &AtomicBool,
    local_perm_tx: &mpsc::Sender<LocalPermissionCommand>,
) {
    while !done.load(Ordering::Acquire) {
        let cmd = LocalPermissionCommand {
            perm_request_id: perm_id.to_owned(),
            option_id: option_id.to_owned(),
            source: LocalDecisionSource::LocalWorkbench,
        };
        if local_perm_tx.send(cmd).is_err() {
            return;
        }
        thread::sleep(LOCAL_RESEND_STEP);
    }
}

fn resolve_final_decision(
    local_winner: Arc<Mutex<Option<PermissionDecision>>>,
    remote_outcome: Option<Result<String, atlink_client::ClientError>>,
    cancel: &CancelToken,
) -> PermissionDecision {
    if cancel.is_cancelled() {
        return PermissionDecision::Deny {
            reason: "run cancelled".into(),
        };
    }
    if let Some(decision) = local_winner.lock().expect("local winner lock").take() {
        return decision;
    }
    match remote_outcome {
        Some(Ok(option_id)) if option_id == "allow_once" => PermissionDecision::Allow,
        Some(Ok(_)) => PermissionDecision::Deny {
            reason: "denied from ATLink remote owner".into(),
        },
        Some(Err(_)) | None => PermissionDecision::Deny {
            reason: "ATLink permission approval unavailable".into(),
        },
    }
}

fn format_permission_summary(
    request: &PermissionRequest,
    locale: crate::i18n::LocaleContext,
) -> String {
    let reason = redact_secrets(&request.reason);
    let mut clipped: String = reason.chars().take(240).collect();
    if reason.chars().count() > 240 {
        clipped.push('…');
    }
    let msg = UiMessage::new("atlink.perm_summary")
        .arg_message("action", tool_action(&request.tool))
        .arg_message("effect", tool_effect(request.effect))
        .arg("reason", clipped);
    locale.render(&msg)
}
