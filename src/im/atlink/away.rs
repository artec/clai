//! A project-local, connection-bound ceiling on remote room permissions.
//! No grant is captured in a queued prompt or written to the session journal.
use crate::permission::PermissionRestriction;
use crate::tool::{ToolCall, ToolDefinition, ToolEffect};
use atlink_client::backend::{ConnectionGuard, ScheduleAuthority};
use atlink_core::wire::ext::{AwayChange, AwayProfile};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(crate) struct AwayMode(Mutex<State>);

struct State {
    revision: Uuid,
    lease: Option<Lease>,
}

struct Lease {
    profile: AwayProfile,
    until: Instant,
    until_ms: i64,
    guard: ConnectionGuard,
}

impl Default for AwayMode {
    fn default() -> Self {
        Self(Mutex::new(State {
            revision: Uuid::new_v4(),
            lease: None,
        }))
    }
}

impl State {
    fn reap(&mut self) {
        if self.lease.as_ref().is_some_and(|lease| {
            !lease.guard.connected()
                || Instant::now() >= lease.until
                || crate::scheduler::now_ms() >= lease.until_ms
        }) {
            self.lease = None;
            self.revision = Uuid::new_v4();
        }
    }

    fn profile(&self) -> AwayProfile {
        self.lease.as_ref().map_or(AwayProfile::Strict, |s| s.profile)
    }
}

impl AwayMode {
    pub(crate) fn control(
        &self,
        auth: &ScheduleAuthority,
        project: &str,
        change: Option<AwayChange>,
    ) -> Result<Value, (i64, &'static str)> {
        let mut current = self.0.lock().expect("away policy");
        current.reap();
        if !auth.live() {
            return Err((403, "away_denied"));
        }
        if let Some(c) = change {
            if !c.valid() || c.project_id != project {
                return Err((400, "invalid_away"));
            }
            if c.revision != current.revision.to_string() {
                return Err((409, "stale_revision"));
            }
            let seconds = u64::from(c.minutes) * 60;
            current.lease = (c.profile != AwayProfile::Strict).then(|| Lease {
                profile: c.profile,
                until: Instant::now() + Duration::from_secs(seconds),
                until_ms: crate::scheduler::now_ms() + seconds as i64 * 1000,
                guard: auth.connection_guard(),
            });
            current.revision = Uuid::new_v4();
        }
        Ok(json!({
            "projectId":project,
            "revision":current.revision.to_string(),
            "profile":current.profile(),
            "expiresAtMs":current.lease.as_ref().map(|s| s.until_ms),
            "nowMs":crate::scheduler::now_ms(),
        }))
    }

    pub(crate) fn restriction(&self, tool: &ToolDefinition, call: &ToolCall) -> PermissionRestriction {
        let mut current = self.0.lock().expect("away policy");
        current.reap();
        restriction(current.profile(), tool, call)
    }
}

fn restriction(profile: AwayProfile, tool: &ToolDefinition, call: &ToolCall) -> PermissionRestriction {
    use PermissionRestriction::*;
    if profile == AwayProfile::Strict {
        return match tool.effect {
            ToolEffect::Pure | ToolEffect::Read | ToolEffect::SessionWrite => Standard,
            _ => Confirm,
        };
    }
    if tool.name != call.name {
        return Deny;
    }
    let args = &call.arguments;
    let path = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let allowed = match (tool.name.as_str(), tool.effect) {
        ("list_files" | "read_file" | "search", ToolEffect::Read) => {
            path.trim() == path
                && !path.contains(['\\', ':'])
                && std::path::Path::new(path).components().all(|c| {
                    matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)
                })
        }
        ("write_file", ToolEffect::Write) if profile == AwayProfile::Reports => {
            args.get("overwrite").is_none_or(|v| v == false) && new_report(path)
        }
        _ => false,
    };
    if allowed { OnlyIfAllowed } else { Deny }
}

fn new_report(path: &str) -> bool {
    let Some(stem) = path.strip_prefix("reports/").and_then(|p| p.strip_suffix(".md")) else {
        return false;
    };
    !stem.is_empty() && stem.len() <= 160
        && stem.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}
