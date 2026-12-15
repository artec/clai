//! 共享 Host 托管的 ATLink 反向拨号连接槽位（与 `feishu_link` / `telegram_link` 同级）。
//!
//! 开启持久化开关 `atlink_receiving` 或传入 `--im atlink` 后，由本模块托管
//! `atlink_client::ReverseDialRunner` 后台线程生命周期与 `4001 token_revoked` 自动收口。

use super::super::im_link;
use super::super::remote::RemoteLocale;
use super::super::state::{ServeShared, SseFrame};
use super::backend::ClatAtlinkBackend;
use crate::im::atlink::AtlinkPolicy;
use atlink_client::{ClientError, ReverseDialConfig, ReverseDialRunner};
use atlink_core::wire::ClientSoftwareInfo;
use atlink_core::{
    ConflictPolicy, ErrorDisposition, HostOs, OutboundScrubber, PermissionPolicy, VirtualPathMapper,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

#[cfg(test)]
pub(crate) use super::super::im_link::Probe as AtlinkProbe;

pub(crate) fn active(shared: &ServeShared) -> bool {
    shared.atlink.active()
}

pub(crate) fn online(shared: &ServeShared) -> bool {
    shared.atlink.online()
}

pub(crate) fn trip(shared: &ServeShared) {
    shared.atlink.trip();
}

pub(crate) fn stop(shared: &ServeShared) {
    shared.atlink.stop();
    shared.atlink_mapped_chats.store(0, Ordering::Release);
}

pub(crate) fn start(shared: &Arc<ServeShared>, locale: RemoteLocale) -> Result<(), String> {
    start_with_options(shared, locale, false)
}

pub(crate) fn start_with_options(
    shared: &Arc<ServeShared>,
    locale: RemoteLocale,
    allow_loopback: bool,
) -> Result<(), String> {
    let (state_dir, policy) = {
        let app = shared.app.lock().expect("application lock");
        let status = app.atlink_status().map_err(|error| error.to_string())?;
        if !status.bound {
            return Err("ATLink is not configured yet".to_owned());
        }
        (app.atlink_state_dir(), status.policy)
    };
    shared.atlink.start(|stop, online| {
        launch(
            shared,
            state_dir,
            policy,
            allow_loopback,
            stop,
            online,
            locale,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn launch(
    shared: &Arc<ServeShared>,
    state_dir: PathBuf,
    policy: AtlinkPolicy,
    allow_loopback: bool,
    stop: &Arc<AtomicBool>,
    online: &Arc<AtomicBool>,
    locale: RemoteLocale,
) -> Result<Vec<JoinHandle<()>>, String> {
    #[cfg(test)]
    if let Some(probe) = shared.atlink_probe.lock().expect("atlink probe").clone() {
        return Ok(vec![im_link::spawn_probe(
            probe,
            Arc::clone(stop),
            Arc::clone(online),
        )]);
    }
    launch_runner(
        shared,
        state_dir,
        policy,
        allow_loopback,
        stop,
        online,
        locale,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_runner(
    shared: &Arc<ServeShared>,
    state_dir: PathBuf,
    policy: AtlinkPolicy,
    allow_loopback: bool,
    stop: &Arc<AtomicBool>,
    online: &Arc<AtomicBool>,
    locale: RemoteLocale,
) -> Result<Vec<JoinHandle<()>>, String> {
    let watcher =
        im_link::spawn_shutdown_watch("clat-atlink-stop", process_flag(shared), Arc::clone(stop))?;
    let scrubber = build_scrubber(shared, policy)?;
    let mut cfg = ReverseDialConfig::new(state_dir, software_info(), scrubber);
    cfg.conflict_policy = ConflictPolicy::Reject;
    cfg.permission_policy = PermissionPolicy {
        strict_zero_hub_tcb: policy.strict_zero_hub_tcb,
    };
    cfg.allow_loopback = allow_loopback;

    let (local_perm_tx, local_perm_rx) = mpsc::channel();
    let backend = ClatAtlinkBackend::new(Arc::clone(shared), locale, local_perm_tx);
    let shared_runner = Arc::clone(shared);
    let stop_runner = Arc::clone(stop);
    let online_runner = Arc::clone(online);

    match std::thread::Builder::new()
        .name("clat-atlink-runner".to_owned())
        .spawn(move || {
            let mut runner = ReverseDialRunner::new(cfg, stop_runner)
                .with_online_flag(online_runner)
                .with_local_permission_rx(local_perm_rx);
            let outcome = runner.run(Box::new(backend));
            handle_runner_exit(&shared_runner, outcome);
        }) {
        Ok(worker) => Ok(vec![watcher, worker]),
        Err(error) => Err(im_link::abandon(
            stop,
            vec![watcher],
            format!("could not spawn ATLink runner: {error}"),
        )),
    }
}

pub(super) fn handle_runner_exit(shared: &ServeShared, outcome: Result<(), ClientError>) {
    let revoked = matches!(
        outcome,
        Err(ClientError::HttpStatus {
            disposition: ErrorDisposition::FailClosedRevoked,
            ..
        }) | Err(ClientError::WebSocketClosed {
            disposition: ErrorDisposition::FailClosedRevoked,
            ..
        }) | Err(ClientError::MissingCredentials(_))
    );
    if revoked {
        shared.atlink_mapped_chats.store(0, Ordering::Release);
        if let Ok(app) = shared.app.lock() {
            let _ = app.set_atlink_receiving(false);
        }
        shared.broadcast(SseFrame {
            event: "notice",
            data: super::super::shapes::ctl_data(&serde_json::json!({
                "kind": "atlink_revoked",
                "payload": {},
            })),
        });
    }
}

pub(in crate::serve) fn build_scrubber(
    shared: &ServeShared,
    policy: AtlinkPolicy,
) -> Result<OutboundScrubber, String> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    let host_os = if cfg!(windows) {
        HostOs::Windows
    } else {
        HostOs::Posix
    };
    let mut mapper =
        VirtualPathMapper::new(host_os, home.as_deref()).map_err(|error| error.to_string())?;
    if let Some(host) = shared.host.lock().expect("host link").upgrade() {
        for (project_id, root, display_name) in host.trusted_workspace_entries() {
            if let Some(root_str) = root.to_str() {
                let _ =
                    mapper.register_project_with_name(&project_id, root_str, Some(display_name));
            }
        }
        if mapper.has_projects() {
            return Ok(OutboundScrubber::new(policy.detail_level, mapper));
        }
    }
    let default_root = shared
        .app
        .lock()
        .expect("application lock")
        .project()
        .root()
        .to_path_buf();
    if let Some(root_str) = default_root.to_str() {
        let name = default_root
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned);
        mapper
            .register_project_with_name("default", root_str, name)
            .map_err(|error| error.to_string())?;
    }
    Ok(OutboundScrubber::new(policy.detail_level, mapper))
}

fn software_info() -> ClientSoftwareInfo {
    ClientSoftwareInfo {
        name: "clat".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

fn process_flag(shared: &ServeShared) -> Arc<AtomicBool> {
    shared
        .host
        .lock()
        .expect("host link")
        .upgrade()
        .map(|host| host.shutdown_flag())
        .unwrap_or_else(|| shared.shutdown_flag())
}
