//! ATLink Host RPC 适配层（供 CLAT Web / Desktop 设置页调用，严禁返回任何密钥/令牌）。

use super::super::protocol::{RpcError, optional_str, required_str, with_app};
use super::super::remote::RemoteLocale;
use super::super::state::ServeShared;
use super::bind_flow::{WebBindPhase, WebBindSession, WebBindStartConfig};
use super::link;
use crate::im::atlink::{
    AtlinkPolicy, DEFAULT_ATLINK_HUB_URL, default_machine_label, detail_level_as_str,
    parse_detail_level, validate_hub_url, validate_machine_label,
};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(crate) fn dispatch(
    method: &str,
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Option<Result<Value, RpcError>> {
    Some(match method {
        "atlink.binding.status" => binding_status(shared),
        "atlink.binding.start" => binding_start(params, shared),
        "atlink.binding.poll" => binding_poll(shared),
        "atlink.binding.confirm" => binding_confirm(params, shared),
        "atlink.binding.cancel" => binding_cancel(shared),
        "atlink.binding.unbind" => binding_unbind(params, shared),
        "atlink.connection.set" => connection_set(params, shared),
        "atlink.policy.set" => policy_set(params, shared),
        _ => return None,
    })
}

fn binding_status(shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let status =
        with_app(shared, |app| app.atlink_status()).map_err(super::super::protocol::app_error)?;
    let binding_active = shared
        .atlink_binding
        .lock()
        .expect("atlink binding lock")
        .is_some();
    let paired_users = if status.bound {
        status.owner_key_count.max(1)
    } else {
        0
    };
    let mapped_chats = if status.bound {
        shared.atlink_mapped_chats.load(Ordering::Acquire)
    } else {
        0
    };
    Ok(json!({
        "bound": status.bound,
        "bound_at": status.bound_at,
        "agent_id": status.agent_id,
        "hub_url": status.hub_url,
        "machine_label": status.machine_label,
        "assurance_level": status.assurance_level,
        "owner_key_count": status.owner_key_count,
        "paired_users": paired_users,
        "mapped_chats": mapped_chats,
        "detail_level": detail_level_as_str(status.policy.detail_level),
        "strict_zero_hub_tcb": status.policy.strict_zero_hub_tcb,
        "remote_history_enabled": status.policy.remote_history_enabled,
        "remote_memory_enabled": status.policy.remote_memory_enabled,
        "receiving": status.receiving,
        "online": link::online(shared),
        "binding_active": binding_active,
    }))
}

fn binding_start(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let status =
        with_app(shared, |app| app.atlink_status()).map_err(super::super::protocol::app_error)?;
    let replace = params
        .get("replace")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if status.bound && !replace {
        return Err(RpcError::bad_request(
            "ATLink is already bound; set replace=true to replace it",
        ));
    }
    let auto_confirm = params
        .get("autoConfirm")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let raw_hub = optional_str(params, "hubUrl")?.unwrap_or_else(|| DEFAULT_ATLINK_HUB_URL.into());
    let hub_url = validate_hub_url(&raw_hub, false).map_err(RpcError::bad_request)?;
    let raw_label = optional_str(params, "machineLabel")?.unwrap_or_else(default_machine_label);
    let machine_label = validate_machine_label(&raw_label).map_err(RpcError::bad_request)?;
    let state_dir = with_app(shared, |app| app.atlink_state_dir());

    let mut slot = shared.atlink_binding.lock().expect("atlink binding lock");
    if slot.is_some() {
        return Err(RpcError::busy("an ATLink binding flow is already active"));
    }
    let shared_cb = Arc::clone(shared);
    let (session, phase) = WebBindSession::start(WebBindStartConfig {
        state_dir,
        hub_url,
        machine_label,
        allow_loopback: false,
        poll_interval_override_ms: None,
        auto_confirm,
        on_confirmed: Some(Box::new(move |label| {
            activate_bound_connection(&shared_cb, label)
        })),
    })
    .map_err(RpcError::internal)?;
    if !phase.is_terminal() {
        *slot = Some(session);
    }
    Ok(phase_to_json(&phase))
}

fn binding_poll(shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let mut slot = shared.atlink_binding.lock().expect("atlink binding lock");
    let Some(session) = slot.as_ref() else {
        return Err(RpcError::not_pending("no ATLink binding flow is active"));
    };
    let phase = session.poll();
    if phase.is_terminal() {
        *slot = None;
    }
    Ok(phase_to_json(&phase))
}

fn binding_confirm(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let accept = params
        .get("accept")
        .and_then(Value::as_bool)
        .ok_or_else(|| RpcError::bad_request("accept must be a boolean"))?;
    let phase = {
        let mut slot = shared.atlink_binding.lock().expect("atlink binding lock");
        let Some(session) = slot.as_mut() else {
            return Err(RpcError::not_pending("no ATLink binding flow is active"));
        };
        let phase = session.confirm(accept).map_err(RpcError::bad_request)?;
        if phase.is_terminal() {
            *slot = None;
        }
        phase
    };
    Ok(phase_to_json(&phase))
}

/// 绑定落盘后自动记录绑定状态、打开接收开关并立即拉起 ATLink 长连接。
pub(super) fn activate_bound_connection(
    shared: &Arc<ServeShared>,
    machine_label: &str,
) -> Result<(), String> {
    with_app(shared, |app| {
        app.record_atlink_bound(machine_label)?;
        app.set_atlink_receiving(true)
    })
    .map_err(|error| error.to_string())?;
    link::stop(shared);
    if let Err(error) = link::start(shared, connection_locale()) {
        let _ = with_app(shared, |app| app.set_atlink_receiving(false));
        link::stop(shared);
        return Err(error);
    }
    Ok(())
}

fn binding_cancel(shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let mut slot = shared.atlink_binding.lock().expect("atlink binding lock");
    if let Some(mut session) = slot.take() {
        session.cancel();
    }
    Ok(json!({ "state": "cancelled" }))
}

fn binding_unbind(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    if required_str(params, "confirm")? != "unbind-atlink" {
        return Err(RpcError::bad_request("confirm must equal unbind-atlink"));
    }
    if let Some(mut session) = shared
        .atlink_binding
        .lock()
        .expect("atlink binding lock")
        .take()
    {
        session.cancel();
    }
    link::stop(shared);
    with_app(shared, |app| app.revoke_atlink_binding())
        .map_err(super::super::protocol::app_error)?;
    Ok(json!({ "bound": false }))
}

fn connection_set(
    params: &Map<String, Value>,
    shared: &Arc<ServeShared>,
) -> Result<Value, RpcError> {
    let receiving = params
        .get("receiving")
        .and_then(Value::as_bool)
        .ok_or_else(|| RpcError::bad_request("receiving must be a boolean"))?;
    if !receiving {
        link::stop(shared);
        with_app(shared, |app| app.set_atlink_receiving(false))
            .map_err(super::super::protocol::app_error)?;
        return Ok(json!({ "receiving": false, "online": false }));
    }
    start_connection(shared)
}

fn start_connection(shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let status =
        with_app(shared, |app| app.atlink_status()).map_err(super::super::protocol::app_error)?;
    if !status.bound {
        return Err(RpcError::bad_request("ATLink is not configured yet"));
    }
    with_app(shared, |app| app.set_atlink_receiving(true))
        .map_err(super::super::protocol::app_error)?;
    if let Err(error) = link::start(shared, connection_locale()) {
        let _ = with_app(shared, |app| app.set_atlink_receiving(false));
        link::stop(shared);
        return Err(RpcError::internal(error));
    }
    Ok(json!({
        "receiving": true,
        "online": link::online(shared),
    }))
}

fn resume_if_receiving(shared: &Arc<ServeShared>) -> Result<(), RpcError> {
    link::stop(shared);
    let receiving = with_app(shared, |app| app.atlink_receiving())
        .map_err(super::super::protocol::app_error)?;
    if receiving {
        let _ = start_connection(shared)?;
    }
    Ok(())
}

fn policy_set(params: &Map<String, Value>, shared: &Arc<ServeShared>) -> Result<Value, RpcError> {
    let current =
        with_app(shared, |app| app.atlink_policy()).map_err(super::super::protocol::app_error)?;
    let detail_level = match optional_str(params, "detailLevel")? {
        Some(raw) => parse_detail_level(&raw).map_err(RpcError::bad_request)?,
        None => current.detail_level,
    };
    let strict_zero_hub_tcb = params
        .get("strictZeroHubTcb")
        .and_then(Value::as_bool)
        .unwrap_or(current.strict_zero_hub_tcb);
    let remote_memory_enabled = params
        .get("remoteMemoryEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(current.remote_memory_enabled);
    let remote_history_enabled = params
        .get("remoteHistoryEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(current.remote_history_enabled);
    let next = AtlinkPolicy {
        remote_history_enabled,
        detail_level,
        strict_zero_hub_tcb,
        remote_memory_enabled,
    };
    with_app(shared, |app| app.set_atlink_policy(next))
        .map_err(super::super::protocol::app_error)?;
    resume_if_receiving(shared)?;
    Ok(json!({
        "detail_level": detail_level_as_str(next.detail_level),
        "strict_zero_hub_tcb": next.strict_zero_hub_tcb,
        "remote_history_enabled": next.remote_history_enabled,
        "remote_memory_enabled": next.remote_memory_enabled,
    }))
}

fn connection_locale() -> RemoteLocale {
    RemoteLocale::terminal(None, crate::i18n::LocaleContext::default())
}

fn phase_to_json(phase: &WebBindPhase) -> Value {
    match phase {
        WebBindPhase::Starting => json!({ "state": "starting" }),
        WebBindPhase::WaitingMobile {
            user_code,
            verification_uri,
            qr_convenience_url,
            qr_svg,
        } => json!({
            "state": "waiting_mobile",
            "user_code": user_code,
            "verification_uri": verification_uri,
            "qr_convenience_url": qr_convenience_url,
            "qr_svg": qr_svg,
        }),
        WebBindPhase::AwaitingSasConfirm {
            short_sas,
            locked_assurance_level,
            wire_claimed_level_mismatch,
            owner_key_id,
        } => json!({
            "state": "awaiting_sas_confirm",
            "short_sas": short_sas,
            "locked_assurance_level": locked_assurance_level,
            "wire_claimed_level_mismatch": wire_claimed_level_mismatch,
            "owner_key_id": owner_key_id,
        }),
        WebBindPhase::Confirmed {
            agent_id,
            hub_url,
            machine_label,
        } => json!({
            "state": "confirmed",
            "agent_id": agent_id,
            "hub_url": hub_url,
            "machine_label": machine_label,
        }),
        WebBindPhase::Cancelled => json!({ "state": "cancelled" }),
        WebBindPhase::Failed { error } => json!({ "state": "failed", "error": error }),
    }
}
