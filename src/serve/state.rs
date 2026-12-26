//! serve 共享状态：订阅者注册表、run 缓冲、pending 审批表、
//! fanout sink、settler 与 ApplicationEvent 转发线程
//!（docs/todo/serve-rpc.md §7/§8.2）。
//!
//! 锁纪律（死锁防线）：持 `inner` 锁期间绝不调用门面方法——fanout
//! 的 `try_send` 非阻塞；`prompt.send` 先占 run 槽（`try_claim_run`）
//! 再锁应用，失败回滚，busy 判定与缓冲累积之间没有窗口。
//! run worker 上的 `EventSink::emit` 经 `fanout_run_event` 快进快出，
//! 永不阻塞（INV-S7）。

use crate::application::join_with_grace;
use crate::event::RunEvent;
use crate::host_client::HostNotification;
use crate::permission::PermissionDecision;
use crate::{
    ApplicationEvent, ApplicationRunDone, ApplicationRunFailure, TrustedProjectApplication,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 每 SSE 连接的有界帧队列（INV-S7：满即断连，慢消费者走「重连=重建」）。
pub(crate) const SUBSCRIBER_QUEUE_FRAMES: usize = 1024;

fn push_quit_fact(items: &mut Vec<Value>, kind: &str, running: bool) {
    items.push(json!({"kind": kind, "name": "", "running": running}));
}

fn services_running(app: &TrustedProjectApplication) -> bool {
    app.has_development_work()
        || app.has_background_jobs()
        || app.has_automatic_work()
        || app.has_active_acp()
}

/// SSE 空闲心跳间隔（§5.1）。
pub(crate) const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
pub(crate) const MAX_CONCURRENT_UPLOADS: usize = 4;
/// 图片读取与普通连接分别计数：慢读者至多占住四条传输，不能耗尽全部
/// 64 个本地 serve 连接槽。
pub(crate) const MAX_CONCURRENT_ATTACHMENT_DOWNLOADS: usize = 4;
pub(crate) const MAX_ACTIVE_CONNECTIONS: usize = 64;

/// 一条下行帧：`event` 是 SSE frame-type，`data` 是单行 JSON 载荷。
#[derive(Clone)]
pub(crate) struct SseFrame {
    pub event: &'static str,
    pub data: String,
}

struct Subscriber {
    id: u64,
    tx: SyncSender<SseFrame>,
}

/// active run 的服务侧账目：受理 id、起点与**全量 RunEvent 帧缓冲**
///（§7.2-5 订阅重发源；run 终态即随 active_run 清空释放，内存由
/// B1 花费护栏间接封顶——§7.3 的显式权衡）。
pub(crate) struct ActiveRun {
    model: Option<crate::RunModelSnapshot>,
    pub(super) automatic: bool,
    pub rpc_id: String,
    pub started_ms: i64,
    pub(super) started_at: Instant,
    round: u64,
    buffer: Vec<SseFrame>,
    replay_before_seq: Option<u64>,
    pub(super) session_id: Option<String>,
    pub(super) notifications: Vec<HostNotification>,
}

impl ActiveRun {
    fn turn_target(&self) -> String {
        format!("{}:{}", self.rpc_id, self.round)
    }
}

pub(crate) struct RunReplayPrefix {
    pub frames: Vec<SseFrame>,
    pub before_seq: Option<u64>,
}

pub(super) struct ServeInner {
    subscribers: Vec<Subscriber>,
    pub(super) active_run: Option<ActiveRun>,
}

/// 短命 steering 受理账本：只填补「队列 Accepted 但 HTTP 应答在浏览器
/// 收到前丢失」的空隙。durable claim 后改由 session projection 的
/// committed receipt 回答。带图片的记录还持有 raw upload reservation：
/// claim 后才删除源文件，终态前未 claim 则释放 reservation 供原草稿重试。
#[derive(Clone)]
pub(crate) struct PendingSteeringReceipt {
    pub(crate) request_digest: String,
    pub(crate) receipt: crate::message::AdmissionReceipt,
    scope_id: Option<String>,
    upload_ids: Vec<String>,
}

pub(crate) struct PendingApproval {
    pub decision_tx: std::sync::mpsc::Sender<PermissionDecision>,
    pub requested_data: String,
}

pub(crate) struct ServeShared {
    pub(crate) rpc_mutations: Mutex<()>,
    pub(crate) host: Mutex<std::sync::Weak<super::workspaces::WorkspaceHost>>,
    pub app: Arc<Mutex<TrustedProjectApplication>>,
    pub(crate) drafts: crate::application::DraftImages,
    pub token: String,
    pub port: u16,
    /// 每订阅者队列容量（生产 = [`SUBSCRIBER_QUEUE_FRAMES`]；测试可
    /// 调小以确定性触发 INV-S7 的溢出摘除——内核发送缓冲会吸收可观
    /// 流量，容量 1024 在网络层难以确定性打满）。
    pub(crate) queue_frames: usize,
    pub(super) inner: Mutex<ServeInner>,
    pub(super) notification_scope: Mutex<String>,
    pub(super) notification_root: std::path::PathBuf,
    pending_steering: Mutex<HashMap<String, PendingSteeringReceipt>>,
    pub pending: Mutex<HashMap<String, PendingApproval>>,
    pub(super) questions: super::questions::Questions,
    /// Process-local QR state. The core state machine owns all protocol
    /// semantics; serve only serializes access for its authenticated clients.
    pub(crate) wechat_binding: Mutex<Option<crate::im::BindingSession>>,
    pub(crate) atlink_binding: Mutex<Option<super::atlink::bind_flow::WebBindSession>>,
    /// Serializes credential replacement/revocation with outbound iLink
    /// requests. An acknowledged unbind cannot be followed by a queued send
    /// using the revoked credential.
    pub(crate) wechat_outbound: Mutex<()>,
    pub(crate) feishu: super::im_link::Slot,
    pub(crate) telegram: super::im_link::Slot,
    pub(crate) atlink: super::im_link::Slot,
    pub(crate) atlink_away: crate::im::atlink::away::AwayMode,
    pub(crate) atlink_mapped_chats: AtomicUsize,
    shutting_down: Arc<AtomicBool>,
    /// settler / notice 转发（关停时统一有界 join）。
    workers: Mutex<Vec<JoinHandle<()>>>,
    connections: Mutex<Vec<JoinHandle<()>>>,
    next_subscriber_id: AtomicU64,
    selection_generation: AtomicU64,
    last_access: AtomicU64,
    token_generation: u64,
    active_uploads: AtomicUsize,
    active_attachment_downloads: AtomicUsize,
    active_connections: AtomicUsize,
    #[cfg(test)]
    pub(crate) feishu_probe: Mutex<Option<Arc<super::feishu_link::FeishuProbe>>>,
    #[cfg(test)]
    pub(crate) telegram_probe: Mutex<Option<Arc<super::telegram_link::TelegramProbe>>>,
    #[cfg(test)]
    pub(crate) atlink_probe: Mutex<Option<Arc<super::atlink::link::AtlinkProbe>>>,
    #[cfg(test)]
    prompt_pre_admission_barriers:
        Mutex<Option<(Arc<std::sync::Barrier>, Arc<std::sync::Barrier>)>>,
    #[cfg(test)]
    prompt_pre_admission_channels:
        Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

impl ServeShared {
    pub(crate) fn new(
        app: Arc<Mutex<TrustedProjectApplication>>,
        token: String,
        port: u16,
    ) -> Self {
        let drafts = app.lock().expect("application lock").image_runtime();
        let notification_root = app
            .lock()
            .expect("application lock")
            .project()
            .root()
            .to_path_buf();
        Self {
            rpc_mutations: Mutex::new(()),
            notification_scope: Mutex::new("default".into()),
            notification_root,
            app,
            host: Mutex::new(std::sync::Weak::new()),
            drafts,
            token,
            port,
            queue_frames: SUBSCRIBER_QUEUE_FRAMES,
            inner: Mutex::new(ServeInner {
                subscribers: Vec::new(),
                active_run: None,
            }),
            pending_steering: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            questions: super::questions::Questions::default(),
            wechat_binding: Mutex::new(None),
            atlink_binding: Mutex::new(None),
            wechat_outbound: Mutex::new(()),
            feishu: super::im_link::Slot::new("feishu"),
            telegram: super::im_link::Slot::new("telegram"),
            atlink: super::im_link::Slot::new("atlink"),
            atlink_away: Default::default(),
            atlink_mapped_chats: AtomicUsize::new(0),
            shutting_down: Arc::new(AtomicBool::new(false)),
            workers: Mutex::new(Vec::new()),
            connections: Mutex::new(Vec::new()),
            next_subscriber_id: AtomicU64::new(1),
            selection_generation: AtomicU64::new(1),
            last_access: AtomicU64::new(now_ms() as u64),
            token_generation: uuid::Uuid::new_v4().as_u128() as u64,
            active_uploads: AtomicUsize::new(0),
            active_attachment_downloads: AtomicUsize::new(0),
            active_connections: AtomicUsize::new(0),
            #[cfg(test)]
            feishu_probe: Mutex::new(None),
            #[cfg(test)]
            telegram_probe: Mutex::new(None),
            #[cfg(test)]
            atlink_probe: Mutex::new(None),
            #[cfg(test)]
            prompt_pre_admission_barriers: Mutex::new(None),
            #[cfg(test)]
            prompt_pre_admission_channels: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn install_feishu_probe(&self, probe: Arc<super::feishu_link::FeishuProbe>) {
        *self.feishu_probe.lock().expect("feishu probe") = Some(probe);
    }

    #[cfg(test)]
    pub(crate) fn install_telegram_probe(&self, probe: Arc<super::telegram_link::TelegramProbe>) {
        *self.telegram_probe.lock().expect("telegram probe") = Some(probe);
    }

    #[cfg(test)]
    pub(crate) fn install_atlink_probe(&self, probe: Arc<super::atlink::link::AtlinkProbe>) {
        *self.atlink_probe.lock().expect("atlink probe") = Some(probe);
    }

    #[cfg(test)]
    pub(crate) fn inject_prompt_pre_admission_barriers(
        &self,
        reached: Arc<std::sync::Barrier>,
        release: Arc<std::sync::Barrier>,
    ) {
        *self.prompt_pre_admission_barriers.lock().unwrap() = Some((reached, release));
    }

    #[cfg(test)]
    pub(crate) fn wait_at_prompt_pre_admission_barrier(&self) {
        let barriers = self.prompt_pre_admission_barriers.lock().unwrap().take();
        if let Some((reached, release)) = barriers {
            reached.wait();
            release.wait();
        }
        let channels = self.prompt_pre_admission_channels.lock().unwrap().take();
        if let Some((reached, release)) = channels {
            reached.send(()).unwrap();
            release.recv_timeout(crate::test_support::HANG).unwrap();
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_prompt_pre_admission_channels(
        &self,
        reached: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        *self.prompt_pre_admission_channels.lock().unwrap() = Some((reached, release));
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    pub(crate) fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutting_down)
    }

    fn project_work_idle(&self) -> bool {
        let app = self.app.lock().expect("application lock");
        app.pending_inputs().items.is_empty() && !services_running(&app)
    }

    pub(crate) fn has_running_work(&self) -> bool {
        let running = self
            .inner
            .lock()
            .expect("serve inner lock")
            .active_run
            .is_some();
        running
            || !self.active_compaction_info().is_null()
            || self.active_uploads.load(Ordering::Acquire) != 0
            || self.active_attachment_downloads.load(Ordering::Acquire) != 0
            || services_running(&self.app.lock().expect("application lock"))
    }

    /// Structured facts for the quit dialog. Kinds stay identifiers; the desktop renders them.
    pub(crate) fn quit_facts(&self) -> Value {
        let mut items = Vec::new();
        self.push_run_items(&mut items);
        self.push_transfer_items(&mut items);
        let app = self.app.lock().expect("application lock");
        let project = app.workspace_directory_entry().title;
        for activity in app.host_activities() {
            items.push(activity.json());
        }
        drop(app);
        self.push_hold_items(&mut items);
        json!({"project": project, "items": items})
    }

    fn push_run_items(&self, items: &mut Vec<Value>) {
        let kind = {
            let inner = self.inner.lock().expect("serve inner lock");
            inner.active_run.as_ref().map(|run| {
                if run.automatic {
                    "automatic"
                } else {
                    "conversation"
                }
            })
        };
        if let Some(kind) = kind {
            push_quit_fact(items, kind, true);
        }
        if !self.active_compaction_info().is_null() {
            push_quit_fact(items, "compaction", true);
        }
    }

    fn push_transfer_items(&self, items: &mut Vec<Value>) {
        if self.active_uploads.load(Ordering::Acquire) != 0 {
            push_quit_fact(items, "upload", true);
        }
        if self.active_attachment_downloads.load(Ordering::Acquire) != 0 {
            push_quit_fact(items, "download", true);
        }
    }

    fn push_hold_items(&self, items: &mut Vec<Value>) {
        if !self.pending.lock().expect("approvals").is_empty() {
            push_quit_fact(items, "approval", false);
        }
        if !self.questions.0.lock().expect("questions").is_empty() {
            push_quit_fact(items, "question", false);
        }
        if !self
            .pending_steering
            .lock()
            .expect("steering receipts")
            .is_empty()
        {
            push_quit_fact(items, "steering", false);
        }
        if self.wechat_binding.lock().expect("binding").is_some()
            || self
                .atlink_binding
                .lock()
                .expect("atlink binding")
                .is_some()
        {
            push_quit_fact(items, "binding", false);
        }
        if self.drafts.has_live_drafts() {
            push_quit_fact(items, "draft", false);
        }
    }
    pub(crate) fn is_idle_for_reclaim(&self) -> bool {
        let inner = self.inner.lock().expect("serve inner lock");
        let idle = inner.active_run.is_none() && inner.subscribers.is_empty();
        drop(inner);
        idle && !self.app.lock().expect("application lock").has_active_acp()
            && Arc::strong_count(&self.app) == 2
            && self.active_compaction_info().is_null()
            && self.pending.lock().expect("approvals").is_empty()
            && self.questions.0.lock().expect("questions").is_empty()
            && self
                .pending_steering
                .lock()
                .expect("steering receipts")
                .is_empty()
            && self.wechat_binding.lock().expect("binding").is_none()
            && self
                .atlink_binding
                .lock()
                .expect("atlink binding")
                .is_none()
            // 飞书、Telegram 或 ATLink 连接挂在本路由上时不能当空闲项目卸掉。接管仍算空闲，
            // 新 Host 会按保存的开关自己重连。
            && !super::feishu_link::active(self)
            && !super::telegram_link::active(self)
            && !super::atlink::link::active(self)
            && self.active_connections.load(Ordering::Acquire) == 0
            && self.active_uploads.load(Ordering::Acquire) == 0
            && self.active_attachment_downloads.load(Ordering::Acquire) == 0
            && !self.drafts.has_live_drafts()
            && self.project_work_idle()
            && self
                .app
                .lock()
                .expect("application lock")
                .schedules()
                .is_ok_and(|r| r.is_empty())
    }

    pub(crate) fn is_idle_for_takeover(&self) -> bool {
        let inner = self.inner.lock().expect("serve inner lock");
        let idle = inner.active_run.is_none();
        drop(inner);
        idle && self.active_compaction_info().is_null()
            && self.pending.lock().expect("approvals").is_empty()
            && self.questions.0.lock().expect("questions").is_empty()
            && self
                .pending_steering
                .lock()
                .expect("steering receipts")
                .is_empty()
            && self.wechat_binding.lock().expect("binding").is_none()
            && self
                .atlink_binding
                .lock()
                .expect("atlink binding")
                .is_none()
            && self.active_uploads.load(Ordering::Acquire) == 0
            && self.active_attachment_downloads.load(Ordering::Acquire) == 0
            && !self.drafts.has_live_drafts()
            && self.project_work_idle()
    }

    pub(crate) fn selection_generation(&self) -> u64 {
        self.selection_generation.load(Ordering::Acquire)
    }

    pub(crate) fn touch(&self) {
        self.last_access.store(now_ms() as u64, Ordering::Release);
    }

    pub(crate) fn last_access(&self) -> u64 {
        self.last_access.load(Ordering::Acquire)
    }

    pub(crate) fn advance_selection_generation(&self) -> u64 {
        self.rollback_pending_steering();
        let generation = self.selection_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.broadcast(SseFrame {
            event: "notice",
            data: super::shapes::ctl_data(
                &serde_json::json!({"kind":"selection", "payload":{"generation":generation}}),
            ),
        });
        generation
    }

    pub(crate) fn token_generation(&self) -> u64 {
        self.token_generation
    }

    pub(crate) fn try_upload_permit(self: &Arc<Self>) -> Option<UploadPermit> {
        if self.is_shutting_down() {
            return None;
        }
        let mut current = self.active_uploads.load(Ordering::Acquire);
        loop {
            if current >= MAX_CONCURRENT_UPLOADS {
                return None;
            }
            match self.active_uploads.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if self.is_shutting_down() {
                        self.active_uploads.fetch_sub(1, Ordering::AcqRel);
                        return None;
                    }
                    return Some(UploadPermit {
                        shared: Arc::clone(self),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }

    pub(crate) fn try_connection_permit(self: &Arc<Self>) -> Option<ConnectionPermit> {
        acquire_permit(
            self,
            &self.active_connections,
            MAX_ACTIVE_CONNECTIONS,
            |shared| ConnectionPermit { shared },
        )
    }

    pub(crate) fn try_attachment_download_permit(
        self: &Arc<Self>,
    ) -> Option<AttachmentDownloadPermit> {
        acquire_permit(
            self,
            &self.active_attachment_downloads,
            MAX_CONCURRENT_ATTACHMENT_DOWNLOADS,
            |shared| AttachmentDownloadPermit { shared },
        )
    }

    // —— 订阅与 fanout ——————————————————————————————————————————————

    /// 注册订阅并在同一锁内取得独立 run 前缀。队列从快照尾接续；
    /// 后续 run 结束或替换都不能改变已返回的前缀。
    #[cfg(test)]
    pub(crate) fn register_subscriber(&self) -> (u64, Receiver<SseFrame>, Option<Vec<String>>) {
        let (id, queue, prefix) = self.register_replay_subscriber();
        (
            id,
            queue,
            prefix.map(|prefix| prefix.frames.into_iter().map(|frame| frame.data).collect()),
        )
    }

    pub(crate) fn register_replay_subscriber(
        &self,
    ) -> (u64, Receiver<SseFrame>, Option<RunReplayPrefix>) {
        let (tx, rx) = sync_channel(self.queue_frames);
        // Same pending → inner lock order as approval publication. A late
        // subscriber gets each unresolved request before any resolution.
        let pending = self.pending.lock().expect("serve pending lock");
        let questions = self.questions.0.lock().expect("questions lock");
        let mut inner = self.inner.lock().expect("serve inner lock");
        let id = self.next_subscriber_id.fetch_add(1, Ordering::Relaxed);
        let prefix = inner
            .active_run
            .as_ref()
            .filter(|run| !run.automatic)
            .map(|run| RunReplayPrefix {
                frames: run.buffer.clone(),
                before_seq: run.replay_before_seq,
            });
        for approval in pending.values() {
            if tx
                .try_send(SseFrame {
                    event: "approval.requested",
                    data: approval.requested_data.clone(),
                })
                .is_err()
            {
                // Capacity failure closes the stream; never attach with a
                // silently incomplete pending-interaction snapshot.
                return (id, rx, prefix);
            }
        }
        for (question_id, question) in questions.iter() {
            if tx.try_send(question.frame(question_id)).is_err() {
                return (id, rx, prefix);
            }
        }
        inner.subscribers.push(Subscriber { id, tx });
        (id, rx, prefix)
    }

    /// Called before releasing Application after successful admission, before
    /// a settler can release this claim. All prompt entry points share it.
    pub(crate) fn publish_run_boundary(&self, handle: &crate::RunHandle) {
        let (session_id, pending) = {
            let mut inner = self.inner.lock().expect("serve inner lock");
            let Some(run) = inner.active_run.as_mut() else {
                return;
            };
            run.replay_before_seq = handle.replay_before_seq();
            run.model = Some(handle.model_snapshot().clone());
            run.session_id = handle.session_id().map(|id| id.as_str().to_owned());
            let Some(session_id) = run.session_id.clone() else {
                return;
            };
            (session_id, std::mem::take(&mut run.notifications))
        };
        for mut notice in pending {
            notice.session_id = Some(session_id.clone());
            self.emit_notification(notice);
        }
    }

    pub(crate) fn remove_subscriber(&self, id: u64) {
        self.inner
            .lock()
            .expect("serve inner lock")
            .subscribers
            .retain(|subscriber| subscriber.id != id);
    }

    /// 关停时清空订阅者（发送端落空 → 各 SSE 泵的 recv 变 Disconnected，
    /// 连接线程随即收尾）。
    pub(crate) fn clear_subscribers(&self) {
        self.inner
            .lock()
            .expect("serve inner lock")
            .subscribers
            .clear();
    }

    pub(crate) fn subscriber_count(&self) -> usize {
        let project = self
            .inner
            .lock()
            .expect("serve inner lock")
            .subscribers
            .len();
        let desktop = self
            .host
            .lock()
            .expect("host link")
            .upgrade()
            .is_some_and(|host| host.notifications.has_subscribers());
        project + usize::from(desktop)
    }

    /// 控制帧广播（approval.requested / prompt.settled / notice / …）：
    /// 不进 run 缓冲——控制面是活流，不落 durable（§6.1）。
    pub(crate) fn notify_queue_changed(&self) {
        self.broadcast(SseFrame {
            event: "notice",
            data: super::shapes::ctl_data(&json!({"kind":"pending_inputs_changed","payload":{}})),
        });
    }

    pub(crate) fn broadcast(&self, frame: SseFrame) {
        let mut inner = self.inner.lock().expect("serve inner lock");
        Self::deliver(&mut inner, frame);
    }

    /// 实时族（INV-S2 零转译）：`envelope_line` 去掉行尾换行的原文，
    /// 同一锁内追加 run 缓冲 + 广播。
    pub(crate) fn fanout_run_event(&self, event: &RunEvent) {
        self.publish_run_completion(event);
        if let RunEvent::SteeringApplied {
            client_message_id: Some(client_message_id),
            ..
        } = event
        {
            // `SteeringApplied` is emitted only after SessionRecorder append
            // + flush; subsequent retries consult the durable projection. The
            // browser raw upload is intentionally retained until this point:
            // an unclaimed queue item must remain retryable after cancellation.
            self.commit_pending_steering(client_message_id);
        }
        let frame = SseFrame {
            event: "event",
            data: super::shapes::realtime_data(event),
        };
        let mut inner = self.inner.lock().expect("serve inner lock");
        if let Some(run) = inner.active_run.as_mut()
            && matches!(event, RunEvent::RunStarted { .. })
        {
            run.round += 1;
            let boundary = SseFrame {
                event: "notice",
                data: super::shapes::ctl_data(&json!({
                    "kind": "run_turn_target",
                    "payload": { "turn_target": run.turn_target(), "prompt_rpc_id": run.rpc_id },
                })),
            };
            run.buffer.push(boundary.clone());
            Self::deliver(&mut inner, boundary);
        }
        if let Some(run) = inner.active_run.as_mut() {
            run.buffer.push(frame.clone());
        }
        Self::deliver(&mut inner, frame);
        drop(inner);
        self.publish_live_outline(event);
    }

    /// The admitted question is already durable when the run starts. Publish
    /// that outline immediately. The first on-screen reply and the final
    /// answer stay with the client and the settlement frame.
    fn publish_live_outline(&self, event: &RunEvent) {
        if !matches!(event, RunEvent::RunStarted { .. }) {
            return;
        }
        let Ok(outline) = self
            .app
            .lock()
            .expect("application lock")
            .session_message_outline()
        else {
            return;
        };
        let notice = json!({
            "kind": "message_outline",
            "payload": { "entries": super::shapes::message_outline_json(&outline) },
        });
        self.broadcast(SseFrame {
            event: "notice",
            data: super::shapes::ctl_data(&notice),
        });
    }

    /// 有界投递：**非阻塞** `try_send`——满/断即摘除该订阅者（INV-S7
    /// 慢消费者政策）。注意不能用 `send`：那是阻塞语义，队列满时
    /// run worker 会持 `inner` 锁卡死，整个 fanout 被最慢消费者拖住。
    fn deliver(inner: &mut ServeInner, frame: SseFrame) {
        inner.subscribers.retain(|subscriber| {
            subscriber
                .tx
                .try_send(SseFrame {
                    event: frame.event,
                    data: frame.data.clone(),
                })
                .is_ok()
        });
    }

    // —— run 账目 ————————————————————————————————————————————————————

    /// `prompt.send` 受理前占位（busy 判定 + 缓冲归属）。已占用 → false。
    pub(crate) fn try_claim_run(&self, rpc_id: &str, started_ms: i64) -> bool {
        let mut inner = self.inner.lock().expect("serve inner lock");
        if inner.active_run.is_some() {
            return false;
        }
        inner.active_run = Some(ActiveRun {
            model: None,
            automatic: false,
            rpc_id: rpc_id.to_owned(),
            started_ms,
            started_at: Instant::now(),
            round: 0,
            buffer: Vec::new(),
            replay_before_seq: None,
            session_id: None,
            notifications: Vec::new(),
        });
        true
    }

    /// `start_run` 失败时回滚占位。
    pub(crate) fn release_run_claim(&self) {
        self.inner.lock().expect("serve inner lock").active_run = None;
        self.rollback_pending_steering();
    }

    pub(crate) fn pending_steering_retry(
        &self,
        client_message_id: &str,
        request_digest: &str,
    ) -> Result<Option<crate::message::AdmissionReceipt>, crate::message::AdmissionReceipt> {
        let pending = self.pending_steering.lock().expect("pending steering lock");
        let Some(record) = pending.get(client_message_id) else {
            return Ok(None);
        };
        if record.request_digest == request_digest {
            Ok(Some(record.receipt.clone()))
        } else {
            Err(record
                .receipt
                .clone()
                .with_failure_phase("idempotency-conflict"))
        }
    }

    pub(crate) fn remember_pending_steering(
        &self,
        client_message_id: String,
        request_digest: String,
        receipt: crate::message::AdmissionReceipt,
        scope_id: Option<String>,
        upload_ids: Vec<String>,
    ) {
        let correlation_id = client_message_id.clone();
        let digest_for_race = request_digest.clone();
        let mut pending = self.pending_steering.lock().expect("pending steering lock");
        // The UI has one active draft per message. Bound this emergency
        // receipt cache anyway: it is process-local recovery state, never a
        // durable history index.
        let evicted = if pending.len() >= 256 && !pending.contains_key(&client_message_id) {
            pending
                .keys()
                .next()
                .cloned()
                .and_then(|key| pending.remove(&key))
        } else {
            None
        };
        pending.insert(
            client_message_id,
            PendingSteeringReceipt {
                request_digest,
                receipt,
                scope_id,
                upload_ids,
            },
        );
        drop(pending);
        if let Some(PendingSteeringReceipt {
            scope_id: Some(scope_id),
            upload_ids,
            ..
        }) = evicted
        {
            // The cache is intentionally bounded. Eviction must not turn a
            // still-visible browser draft into a permanently reserved upload.
            self.drafts.rollback_uploads(&scope_id, &upload_ids);
        }
        // The run worker may claim and flush a very short steering message
        // before its HTTP handler returns and registers this transient record.
        // `fanout_run_event` cannot remove a record that does not yet exist;
        // reconcile against the durable receipt after insertion so raw staging
        // is still deleted at claim time rather than retained to TTL expiry.
        let already_committed = self
            .app
            .lock()
            .expect("application lock")
            .committed_admission(&correlation_id)
            .is_some_and(|record| {
                record.request_digest.as_deref() == Some(digest_for_race.as_str())
            });
        if already_committed {
            self.commit_pending_steering(&correlation_id);
        }
    }

    fn commit_pending_steering(&self, client_message_id: &str) {
        let record = self
            .pending_steering
            .lock()
            .expect("pending steering lock")
            .remove(client_message_id);
        if let Some(PendingSteeringReceipt {
            scope_id: Some(scope_id),
            upload_ids,
            ..
        }) = record
        {
            self.drafts.commit_uploads(&scope_id, &upload_ids);
        }
    }

    fn rollback_pending_steering(&self) {
        let records: Vec<_> = self
            .pending_steering
            .lock()
            .expect("pending steering lock")
            .drain()
            .collect();
        for (_, record) in records {
            if let Some(scope_id) = record.scope_id {
                self.drafts.rollback_uploads(&scope_id, &record.upload_ids);
            }
        }
    }

    /// `session.info` 的 active_run 字段。
    pub(crate) fn active_run_info(&self) -> Value {
        let inner = self.inner.lock().expect("serve inner lock");
        match &inner.active_run {
            Some(run) if run.automatic => json!({
                "prompt_rpc_id": run.rpc_id, "started": run.started_ms,
                "automatic": true, "session_id": run.session_id,
                "model": run.model,
            }),
            Some(run) => json!({
                "prompt_rpc_id": run.rpc_id,
                "started": run.started_ms,
                "model": run.model,
                "turn_target": (run.round != 0).then(|| run.turn_target()),
                "replay_before_seq": run.replay_before_seq,
            }),
            None => Value::Null,
        }
    }

    pub(super) fn matching_input_round(&self, target: &str) -> Option<u64> {
        let inner = self.inner.lock().expect("serve inner lock");
        let run = inner.active_run.as_ref()?;
        (!run.automatic && run.round != 0 && run.turn_target() == target).then_some(run.round)
    }

    pub(crate) fn active_compaction_info(&self) -> Value {
        self.app
            .lock()
            .expect("application lock")
            .compaction_started_at()
            .map_or(Value::Null, |started| json!({ "started": started }))
    }

    pub(crate) fn cancel_compaction(&self) -> bool {
        self.app
            .lock()
            .expect("application lock")
            .cancel_compaction()
    }

    /// settler 收尾：同一锁内广播 settled 帧（恰一）并释放 run 账目
    ///（INV-S6）。broadcast 之后再清——晚到的订阅者看到 journal 重放
    /// 而非半截 run，不会拿到 settled 却没有前文。
    fn finish_run(&self, mut settled: Value) {
        super::workflow::apply_model_request(self);
        if self.completion_sound_suppressed() {
            settled["sound_suppressed"] = Value::Bool(true);
        }
        self.finish_frame("prompt.settled", super::shapes::ctl_data(&settled));
    }
    pub(super) fn finish_automatic_notice(&self, data: String) {
        self.finish_frame("notice", data);
    }
    fn finish_frame(&self, event: &'static str, settled_data: String) {
        // A queued steering item that was never claimed has no durable user
        // message. Restore its raw upload *before* the browser receives the
        // terminal frame, so its still-visible draft can be sent as the next
        // ordinary prompt without a re-upload.
        self.rollback_pending_steering();
        let mut inner = self.inner.lock().expect("serve inner lock");
        Self::deliver(
            &mut inner,
            SseFrame {
                event,
                data: settled_data,
            },
        );
        inner.active_run = None;
    }

    // —— 后台线程 ————————————————————————————————————————————————————

    pub(crate) fn register_worker(&self, handle: JoinHandle<()>) {
        let mut workers = self.workers.lock().expect("serve workers lock");
        workers.retain(|worker| !worker.is_finished());
        workers.push(handle);
    }

    pub(crate) fn register_connection(&self, handle: JoinHandle<()>) {
        self.connections
            .lock()
            .expect("serve connections lock")
            .retain(|handle| !handle.is_finished());
        self.connections
            .lock()
            .expect("serve connections lock")
            .push(handle);
    }

    /// ApplicationEvent → notice 帧转发（§5.3）。订阅 sender 由
    /// application.close 释放，通道断开即线程退出。
    pub(crate) fn spawn_notice_forwarder(self: &Arc<Self>) {
        let (tx, rx) = channel::<ApplicationEvent>();
        {
            let app = self.app.lock().expect("application lock");
            app.subscribe(tx);
        }
        let shared = Arc::downgrade(self);
        let shutdown = self.shutting_down.clone();
        let handle = std::thread::Builder::new()
            .name("clat-serve-notice".into())
            .spawn(move || {
                loop {
                    // 双退出条件：通道断开（应用 close 释放订阅 sender）
                    // 或关停旗。后者是硬保证——monitor 等后台线程若在
                    // close 宽限后被放弃，其 sender 克隆仍存活，仅靠通道
                    // 断开判断会永久挂起。
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(event) => {
                            let Some(shared) = shared.upgrade() else {
                                return;
                            };
                            if let ApplicationEvent::BackgroundJobChanged { job } = &event {
                                shared.publish_job_notification(job);
                            }
                            let queue_changed = matches!(
                                &event,
                                ApplicationEvent::SteerReception(reception)
                                    if reception.withdrawn || reception.interrupted
                            );
                            let ctl = super::shapes::notice_ctl(&event);
                            shared.broadcast(SseFrame {
                                event: "notice",
                                data: super::shapes::ctl_data(&ctl),
                            });
                            if queue_changed {
                                shared.notify_queue_changed();
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if shutdown.load(Ordering::SeqCst) {
                                return;
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
            })
            .expect("spawn notice forwarder");
        self.register_worker(handle);
    }

    /// settler（§5.5）：completion 通道到达即广播恰一 `prompt.settled`
    ///（core 保证该时点在持久化与 run-scope 清理之后），随后 join
    /// run worker 观察崩溃。
    pub(crate) fn spawn_settler(
        self: &Arc<Self>,
        rpc_id: String,
        completion: Receiver<Result<ApplicationRunDone, ApplicationRunFailure>>,
        handle: crate::RunHandle,
    ) {
        let shared = Arc::clone(self);
        let worker = std::thread::Builder::new()
            .name("clat-serve-settle".into())
            .spawn(move || {
                shared.settle_run_result(&rpc_id, handle, completion.recv().ok());
            })
            .expect("spawn settler");
        self.register_worker(worker);
    }

    /// 同步完成一次回合收尾：广播恰一 `prompt.settled`、join worker 并驱动后续队列。
    pub(crate) fn settle_run_result(
        self: &Arc<Self>,
        rpc_id: &str,
        handle: crate::RunHandle,
        result: Option<Result<ApplicationRunDone, ApplicationRunFailure>>,
    ) {
        // M-03（审查 2026-08-27）：settled 帧携带 committed 回执
        //（完成/取消/失败三态同源——MM-I11：跨过 commit point 的
        // 任何终态都证明消息已耐久；无客户端键的 run 不加字段）。
        let (receipt, settled) = match result {
            Some(Ok(done)) if done.cancelled => (
                done.receipt.clone(),
                super::shapes::settled_cancelled(done.turns, &done.usage),
            ),
            Some(Ok(done)) => (
                done.receipt.clone(),
                super::shapes::settled_completed(&done.output, done.turns, &done.usage),
            ),
            Some(Err(failure)) => (
                failure.receipt.clone(),
                // GFB：失败 settled 帧携带定向提示码（呈现层据此选文案）。
                super::shapes::settled_failed_with_hint(&failure.error, failure.hint),
            ),
            None => (
                None,
                super::shapes::settled_failed("run worker exited without a result"),
            ),
        };
        let settled = super::shapes::with_prompt_rpc_id(settled, rpc_id);
        let settled = super::shapes::with_admission_receipt(settled, receipt.as_deref());
        let settled = super::shapes::with_stopped_prompt(settled, &handle);
        let settled = match self
            .app
            .lock()
            .expect("application lock")
            .session_message_outline()
        {
            Ok(outline) => super::shapes::with_message_outline(settled, &outline),
            Err(_) => settled,
        };
        let completed = settled["outcome"]["type"] == "completed";
        self.app
            .lock()
            .expect("application")
            .register_followup_run(rpc_id, completed);
        self.finish_run(settled);
        let _ = handle.join();
        self.app
            .lock()
            .expect("application")
            .workflow_input_settled(completed);
        super::workflow::dispatch_ready(self);
        super::inputs::settled(self);
    }

    // —— 关停 ————————————————————————————————————————————————————————

    pub(crate) fn mark_shutting_down(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        super::feishu_link::trip(self);
        super::telegram_link::trip(self);
        super::atlink::link::trip(self);
    }

    pub(crate) fn cancel_active_run(&self) {
        let app = self.app.lock().expect("application lock");
        app.cancel_active_run();
    }

    /// 有界 join 全部连接线程（复用 core 的退出宽限纪律）。
    pub(crate) fn drain_connections(&self) {
        let mut handles = self
            .connections
            .lock()
            .expect("serve connections lock")
            .drain(..)
            .collect::<Vec<_>>();
        // stable sort 无意义，逐个有界等待即可。
        for handle in handles.drain(..) {
            let _ = join_with_grace(handle, Duration::from_secs(2), "serve connection");
        }
    }

    pub(crate) fn drain_workers(&self) {
        self.app
            .lock()
            .expect("application lock")
            .shutdown_model_activation();
        super::feishu_link::stop(self);
        super::telegram_link::stop(self);
        super::atlink::link::stop(self);
        let mut handles = self
            .workers
            .lock()
            .expect("serve workers lock")
            .drain(..)
            .collect::<Vec<_>>();
        for handle in handles.drain(..) {
            let _ = join_with_grace(handle, Duration::from_secs(5), "serve background worker");
        }
    }
}

pub(crate) struct UploadPermit {
    shared: Arc<ServeShared>,
}

pub(crate) struct ConnectionPermit {
    shared: Arc<ServeShared>,
}

pub(crate) struct AttachmentDownloadPermit {
    shared: Arc<ServeShared>,
}

impl Drop for UploadPermit {
    fn drop(&mut self) {
        self.shared.active_uploads.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        self.shared
            .active_connections
            .fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for AttachmentDownloadPermit {
    fn drop(&mut self) {
        self.shared
            .active_attachment_downloads
            .fetch_sub(1, Ordering::AcqRel);
    }
}

fn acquire_permit<T>(
    shared: &Arc<ServeShared>,
    counter: &AtomicUsize,
    limit: usize,
    build: impl FnOnce(Arc<ServeShared>) -> T,
) -> Option<T> {
    if shared.is_shutting_down() {
        return None;
    }
    let mut current = counter.load(Ordering::Acquire);
    loop {
        if current >= limit {
            return None;
        }
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                if shared.is_shutting_down() {
                    counter.fetch_sub(1, Ordering::AcqRel);
                    return None;
                }
                return Some(build(Arc::clone(shared)));
            }
            Err(observed) => current = observed,
        }
    }
}
