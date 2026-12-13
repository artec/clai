//! 面向 Web / Desktop Workbench 的非阻塞 ATLink 设备绑定状态机。
//!
//! 后台线程复用 `atlink_client::perform_device_bind`（严守 AL-I1：网页流恒锁定
//! `aal1_hub_hosted`、AL-I10：`qrHandle` 便利链接不含 `userCode`），前端按
//! `start -> poll -> confirm(true/false)` 步进交互，并支持随时 `cancel` 秒停。

use atlink_client::{
    BindConfirmPrompt, BindDisplayInfo, BindInteraction, BindOptions, ClientError,
    perform_device_bind,
};
use atlink_core::wire::ClientSoftwareInfo;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const START_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const CONFIRM_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

/// 绑定会话当前阶段快照（严禁包含任何私钥或 `agent_token`）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WebBindPhase {
    Starting,
    WaitingMobile {
        user_code: String,
        verification_uri: String,
        qr_convenience_url: String,
        qr_svg: String,
    },
    AwaitingSasConfirm {
        short_sas: String,
        locked_assurance_level: String,
        wire_claimed_level_mismatch: bool,
        owner_key_id: String,
    },
    Confirmed {
        agent_id: String,
        hub_url: String,
        machine_label: String,
    },
    Cancelled,
    Failed {
        error: String,
    },
}

impl WebBindPhase {
    pub(crate) fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Confirmed { .. } | Self::Cancelled | Self::Failed { .. }
        )
    }
}

struct SharedState {
    phase: Mutex<WebBindPhase>,
    changed: Condvar,
}

impl SharedState {
    fn new() -> Self {
        Self {
            phase: Mutex::new(WebBindPhase::Starting),
            changed: Condvar::new(),
        }
    }

    fn set_phase(&self, next: WebBindPhase) {
        *self.phase.lock().expect("atlink bind phase lock") = next;
        self.changed.notify_all();
    }

    fn snapshot(&self) -> WebBindPhase {
        self.phase.lock().expect("atlink bind phase lock").clone()
    }

    fn wait_while(
        &self,
        timeout: Duration,
        mut pred: impl FnMut(&WebBindPhase) -> bool,
    ) -> WebBindPhase {
        let deadline = Instant::now() + timeout;
        let mut guard = self.phase.lock().expect("atlink bind phase lock");
        while pred(&guard) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next_guard, wait_res) = self
                .changed
                .wait_timeout(guard, remaining)
                .expect("atlink bind condvar");
            guard = next_guard;
            if wait_res.timed_out() {
                break;
            }
        }
        guard.clone()
    }
}

struct ChannelBindInteraction {
    state: Arc<SharedState>,
    cancelled: Arc<AtomicBool>,
    auto_confirm: bool,
    confirm_rx: mpsc::Receiver<bool>,
}

impl BindInteraction for ChannelBindInteraction {
    fn show_device_code(&mut self, info: &BindDisplayInfo) {
        let qr_svg = crate::im::qr_svg(&info.qr_convenience_url).unwrap_or_default();
        self.state.set_phase(WebBindPhase::WaitingMobile {
            user_code: info.user_code.clone(),
            verification_uri: info.verification_uri.clone(),
            qr_convenience_url: info.qr_convenience_url.clone(),
            qr_svg,
        });
    }

    fn confirm_sas(&mut self, prompt: &BindConfirmPrompt) -> Result<bool, ClientError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ClientError::BindCancelled);
        }
        // Web/Desktop 同机一键绑定默认自动完成 aal1_hub_hosted 确认；若云端伪造信任等级仍强制人工核对
        if self.auto_confirm && !prompt.wire_claimed_level_mismatch {
            return Ok(true);
        }
        self.state.set_phase(WebBindPhase::AwaitingSasConfirm {
            short_sas: prompt.short_sas.clone(),
            locked_assurance_level: prompt.locked_assurance_level.as_str().to_owned(),
            wire_claimed_level_mismatch: prompt.wire_claimed_level_mismatch,
            owner_key_id: prompt.owner_key_id.clone(),
        });
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(ClientError::BindCancelled);
            }
            match self.confirm_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(accepted) => return Ok(accepted),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ClientError::BindCancelled);
                }
            }
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// 绑定完成后在后台线程立即执行的激活回调（记录绑定态并自动开启接收连接）。
pub(crate) type BindConfirmedHook = Box<dyn FnOnce(&str) -> Result<(), String> + Send + 'static>;

/// 启动非阻塞 Web/Desktop ATLink 绑定会话的配置。
pub(crate) struct WebBindStartConfig {
    pub(crate) state_dir: PathBuf,
    pub(crate) hub_url: String,
    pub(crate) machine_label: String,
    pub(crate) allow_loopback: bool,
    pub(crate) poll_interval_override_ms: Option<u64>,
    pub(crate) auto_confirm: bool,
    pub(crate) on_confirmed: Option<BindConfirmedHook>,
}

/// 进程内活跃的 Web/Desktop ATLink 设备绑定句柄。
pub(crate) struct WebBindSession {
    state: Arc<SharedState>,
    cancelled: Arc<AtomicBool>,
    confirm_tx: Option<mpsc::SyncSender<bool>>,
    worker: Option<JoinHandle<()>>,
}

impl WebBindSession {
    pub(crate) fn start(cfg: WebBindStartConfig) -> Result<(Self, WebBindPhase), String> {
        let state = Arc::new(SharedState::new());
        let cancelled = Arc::new(AtomicBool::new(false));
        let (confirm_tx, confirm_rx) = mpsc::sync_channel(1);
        let opts = BindOptions {
            hub_url: cfg.hub_url,
            state_dir: cfg.state_dir,
            machine_label: cfg.machine_label.clone(),
            software: ClientSoftwareInfo {
                name: "clat".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            allow_loopback: cfg.allow_loopback,
            max_poll_attempts: 180,
            poll_interval_override_ms: cfg.poll_interval_override_ms,
        };
        let state_bg = Arc::clone(&state);
        let cancelled_bg = Arc::clone(&cancelled);
        let machine_label = cfg.machine_label;
        let auto_confirm = cfg.auto_confirm;
        let on_confirmed = cfg.on_confirmed;
        let worker = std::thread::Builder::new()
            .name("clat-atlink-bind".to_owned())
            .spawn(move || {
                let mut ui = ChannelBindInteraction {
                    state: Arc::clone(&state_bg),
                    cancelled: Arc::clone(&cancelled_bg),
                    auto_confirm,
                    confirm_rx,
                };
                finish_bind_worker(
                    &state_bg,
                    perform_device_bind(&opts, &mut ui),
                    machine_label,
                    on_confirmed,
                );
            })
            .map_err(|error| format!("could not spawn ATLink binding worker: {error}"))?;

        let initial = state.wait_while(START_WAIT_TIMEOUT, |phase| {
            matches!(phase, WebBindPhase::Starting)
        });
        let session = Self {
            state,
            cancelled,
            confirm_tx: Some(confirm_tx),
            worker: Some(worker),
        };
        Ok((session, initial))
    }

    pub(crate) fn poll(&self) -> WebBindPhase {
        self.state.snapshot()
    }

    pub(crate) fn confirm(&mut self, accept: bool) -> Result<WebBindPhase, String> {
        let current = self.state.snapshot();
        if !matches!(current, WebBindPhase::AwaitingSasConfirm { .. }) {
            return Err("no pending SAS confirmation for ATLink binding".to_owned());
        }
        if let Some(tx) = self.confirm_tx.take() {
            let _ = tx.send(accept);
        }
        let finished = self
            .state
            .wait_while(CONFIRM_WAIT_TIMEOUT, |phase| !phase.is_terminal());
        if finished.is_terminal() {
            self.join_worker();
        }
        Ok(finished)
    }

    pub(crate) fn cancel(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(tx) = self.confirm_tx.take() {
            let _ = tx.try_send(false);
        }
        self.join_worker();
    }

    fn join_worker(&mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = crate::application::join_with_grace(
                handle,
                Duration::from_secs(3),
                "atlink bind worker",
            );
        }
    }
}

impl Drop for WebBindSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn finish_bind_worker(
    state: &SharedState,
    result: Result<atlink_client::BoundIdentity, ClientError>,
    machine_label: String,
    on_confirmed: Option<BindConfirmedHook>,
) {
    match result {
        Ok(identity) => {
            if let Some(hook) = on_confirmed
                && let Err(error) = hook(&machine_label)
            {
                state.set_phase(WebBindPhase::Failed {
                    error: crate::redact::redact_secrets(&error),
                });
                return;
            }
            state.set_phase(WebBindPhase::Confirmed {
                agent_id: identity.agent_id,
                hub_url: identity.hub_url,
                machine_label,
            });
        }
        Err(ClientError::BindCancelled) => state.set_phase(WebBindPhase::Cancelled),
        Err(error) => state.set_phase(WebBindPhase::Failed {
            error: crate::redact::redact_secrets(&error.to_string()),
        }),
    }
}
