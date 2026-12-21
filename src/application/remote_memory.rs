//! 远程记忆中心控制实现：严格复用 `clat/src/memory.rs` 共享存储、原子提交与版本校验。
//!
//! 安全边界：
//! - 仅当主人在本机显式开放 `remote_memory_enabled` 且未启用仅独立审批钥匙模式时放行；
//! - 严禁透传 `projectKey`、`source`、`sourceDigest`、本机绝对路径与凭据；
//! - 列表仅默认返回当前项目级记忆；用户级记忆须经显式二次确认且只读；
//! - 仅允许项目级增改删；已脱敏或截断的预览严禁直接覆盖原记录。

use super::TrustedProjectApplication;
use crate::memory::{MemoryHit, MemoryRecord, MemoryScope, RemoteMemoryWriteError};
use atlink_client::backend::ScheduleAuthority;
use atlink_core::OutboundScrubber;
use atlink_core::wire::ext::*;
use serde_json::{Value, json};

type RemoteError = (i64, &'static str);

const REMOTE_MEMORY_MAX_ENTRIES: usize = 64;
const REMOTE_MEMORY_PREVIEW_BYTES: usize = 1024;
const DENIED: RemoteError = (403, "memory_denied");
const INVALID: RemoteError = (400, "invalid_memory");
const POSIX_SENSITIVE_ROOTS: &[&str] = &[
    "/Users/",
    "/home/",
    "/etc/",
    "/var/",
    "/tmp/",
    "/opt/",
    "/private/",
    "/root/",
    "/mnt/",
    "/srv/",
];

impl TrustedProjectApplication {
    /// 处理单条来自 ATLink 控制通道的记忆中心请求（须已完成受信项目路由）。
    pub(crate) fn remote_memory(
        &self,
        auth: &ScheduleAuthority,
        project_id: &str,
        method: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        self.apply_remote_memory(
            &|| self.atlink_memory_allowed(auth),
            project_id,
            method,
            params,
            scrub,
        )
    }

    fn apply_remote_memory(
        &self,
        live: &dyn Fn() -> bool,
        project_id: &str,
        method: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        if !live() {
            return Err(DENIED);
        }
        match method {
            MEMORY_LIST => self.remote_memory_list(project_id, params, scrub),
            MEMORY_GET => self.remote_memory_get(project_id, params, scrub),
            MEMORY_CREATE => self.remote_memory_create(live, project_id, params, scrub),
            MEMORY_UPDATE => self.remote_memory_update(live, project_id, params, scrub),
            MEMORY_DELETE => self.remote_memory_delete(live, project_id, params),
            _ => Err((-32601, "unsupported_capability")),
        }
    }

    fn remote_memory_list(
        &self,
        project_id: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        let req: MemoryListRequest = serde_json::from_value(params).map_err(|_| INVALID)?;
        if !req.valid() || req.project_id.as_deref() != Some(project_id) {
            return Err(INVALID);
        }
        if req.include_user && !req.confirm_user_read {
            return Err((403, "user_memory_confirmation_required"));
        }
        let service = self
            .memory_service()
            .map_err(|_| (503, "memory_unavailable"))?;
        let project_hits = service
            .list(Some(MemoryScope::Project))
            .map_err(|_| (503, "memory_unavailable"))?;
        let user_hits = service
            .list(Some(MemoryScope::User))
            .map_err(|_| (503, "memory_unavailable"))?;
        let (project_entries, project_omitted) = project_hits_to_wire(project_hits, false, scrub);
        let user_entry_count = user_hits.len();
        let (user_entries, user_omitted) = if req.include_user {
            project_hits_to_wire(user_hits, false, scrub)
        } else {
            (Vec::new(), 0)
        };
        let project_name = virtual_project_name(project_id, scrub);
        Ok(json!({
            "projectId": project_id,
            "projectName": project_name,
            "projectEntries": project_entries,
            "projectOmitted": project_omitted,
            "userMemoryConfirmed": req.include_user,
            "userEntryCount": user_entry_count,
            "userEntries": user_entries,
            "userOmitted": user_omitted,
        }))
    }

    fn remote_memory_get(
        &self,
        project_id: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        let req: MemoryGetRequest = serde_json::from_value(params).map_err(|_| INVALID)?;
        if !req.valid() || req.project_id != project_id {
            return Err(INVALID);
        }
        let service = self
            .memory_service()
            .map_err(|_| (503, "memory_unavailable"))?;
        let Some(hit) = service.get(&req.id).ok().flatten() else {
            return Err((404, "memory_not_found"));
        };
        if hit.record.scope == MemoryScope::User && !req.confirm_user_read {
            return Err((403, "user_memory_confirmation_required"));
        }
        let entry = hit_to_wire(hit, true, scrub);
        Ok(json!({ "projectId": project_id, "entry": entry }))
    }

    fn remote_memory_create(
        &self,
        live: &dyn Fn() -> bool,
        project_id: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        let req: MemoryCreateRequest = serde_json::from_value(params).map_err(|_| INVALID)?;
        if !req.valid() || req.project_id != project_id {
            return Err(INVALID);
        }
        let service = self
            .memory_service()
            .map_err(|_| (503, "memory_unavailable"))?;
        let record = service
            .add_project_checked(&req.content, live)
            .map_err(map_write_error)?;
        let entry = record_to_wire(record, false, true, scrub);
        Ok(json!({ "projectId": project_id, "entry": entry }))
    }

    fn remote_memory_update(
        &self,
        live: &dyn Fn() -> bool,
        project_id: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        let req: MemoryUpdateRequest = serde_json::from_value(params).map_err(|_| INVALID)?;
        if !req.valid() || req.project_id != project_id {
            return Err(INVALID);
        }
        let service = self
            .memory_service()
            .map_err(|_| (503, "memory_unavailable"))?;
        let record = service
            .update_project_checked(
                &req.id,
                req.expected_revision,
                &req.content,
                live,
                |existing, incoming| is_readonly_for_remote_edit(existing, incoming, scrub),
            )
            .map_err(map_write_error)?;
        let entry = record_to_wire(record, false, true, scrub);
        Ok(json!({ "projectId": project_id, "entry": entry }))
    }

    fn remote_memory_delete(
        &self,
        live: &dyn Fn() -> bool,
        project_id: &str,
        params: Value,
    ) -> Result<Value, RemoteError> {
        let req: MemoryDeleteRequest = serde_json::from_value(params).map_err(|_| INVALID)?;
        if !req.valid() || req.project_id != project_id {
            return Err(INVALID);
        }
        let service = self
            .memory_service()
            .map_err(|_| (503, "memory_unavailable"))?;
        let deleted = service
            .delete_project_checked(&req.id, req.expected_revision, live)
            .map_err(map_write_error)?;
        Ok(json!({
            "projectId": project_id,
            "deletedId": deleted.id,
            "deletedRevision": deleted.revision,
        }))
    }
}

fn map_write_error(err: RemoteMemoryWriteError) -> RemoteError {
    match err {
        RemoteMemoryWriteError::Denied => DENIED,
        RemoteMemoryWriteError::Invalid => INVALID,
        RemoteMemoryWriteError::ScopeDenied => (403, "memory_scope_denied"),
        RemoteMemoryWriteError::NotFound => (404, "memory_not_found"),
        RemoteMemoryWriteError::StaleRevision => (409, "stale_revision"),
        RemoteMemoryWriteError::RedactedReadOnly => (409, "memory_redacted_readonly"),
        RemoteMemoryWriteError::Capacity => (429, "memory_capacity"),
        RemoteMemoryWriteError::Storage => (503, "memory_unavailable"),
    }
}

fn virtual_project_name(project_id: &str, scrub: &OutboundScrubber) -> String {
    scrub
        .path_mapper()
        .list_virtual_projects()
        .into_iter()
        .find(|p| p.project_id == project_id)
        .map(|p| p.name)
        .unwrap_or_else(|| project_id.to_owned())
}

fn project_hits_to_wire(
    hits: Vec<MemoryHit>,
    detail: bool,
    scrub: &OutboundScrubber,
) -> (Vec<RemoteMemoryEntry>, usize) {
    let omitted = hits.len().saturating_sub(REMOTE_MEMORY_MAX_ENTRIES);
    let entries = hits
        .into_iter()
        .take(REMOTE_MEMORY_MAX_ENTRIES)
        .map(|hit| hit_to_wire(hit, detail, scrub))
        .collect();
    (entries, omitted)
}

fn hit_to_wire(hit: MemoryHit, detail: bool, scrub: &OutboundScrubber) -> RemoteMemoryEntry {
    record_to_wire(hit.record, hit.stale, detail, scrub)
}

fn record_to_wire(
    record: MemoryRecord,
    stale: bool,
    detail: bool,
    scrub: &OutboundScrubber,
) -> RemoteMemoryEntry {
    let (mut content, content_redacted) = scrub_memory_content(&record.content, scrub);
    let content_truncated = !detail && content.len() > REMOTE_MEMORY_PREVIEW_BYTES;
    if content_truncated {
        content = truncate_utf8_preview(&content);
    }
    let scope = match record.scope {
        MemoryScope::Project => RemoteMemoryScope::Project,
        MemoryScope::User => RemoteMemoryScope::User,
    };
    let editable = record.scope == MemoryScope::Project && !content_truncated && !content_redacted;
    RemoteMemoryEntry {
        id: record.id,
        scope,
        revision: record.revision,
        stale,
        created_at: record.created_at,
        updated_at: record.updated_at,
        content,
        content_truncated,
        content_redacted,
        editable,
    }
}

/// 保护原记录不被脱敏副本或截断预览回写覆盖。
fn is_readonly_for_remote_edit(
    existing_raw: &str,
    incoming_trimmed: &str,
    scrub: &OutboundScrubber,
) -> bool {
    let (_, redacted) = scrub_memory_content(existing_raw, scrub);
    if redacted {
        return true;
    }
    existing_raw.len() > REMOTE_MEMORY_PREVIEW_BYTES
        && incoming_trimmed == truncate_utf8_preview(existing_raw)
}

fn truncate_utf8_preview(text: &str) -> String {
    let mut end = REMOTE_MEMORY_PREVIEW_BYTES.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// 组合凭据脱敏、虚拟路径擦除与残留宿主机绝对路径兜底替换。
pub(crate) fn scrub_memory_content(raw: &str, scrub: &OutboundScrubber) -> (String, bool) {
    let redacted = crate::redact::redact_secrets(raw);
    let path_scrubbed = scrub.scrub_text(&redacted);
    let fully_scrubbed = scrub_remaining_host_paths(&path_scrubbed);
    let changed = fully_scrubbed != raw;
    (fully_scrubbed, changed)
}

fn scrub_remaining_host_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut idx = 0;
    let bytes = text.as_bytes();
    while idx < bytes.len() {
        if let Some(end) = match_host_path_at(text, idx) {
            out.push_str("<PATH>");
            idx = end;
            continue;
        }
        let ch = text[idx..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn match_host_path_at(text: &str, start: usize) -> Option<usize> {
    if start > 0 {
        let prev = text[..start].chars().next_back()?;
        if prev.is_ascii_alphanumeric() || matches!(prev, '_' | ':' | '/') {
            return None;
        }
    }
    let rest = &text[start..];
    if rest.starts_with(atlink_core::VIRTUAL_PROJECT_PREFIX) {
        return None;
    }
    let is_windows_drive = rest.len() >= 3
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest.as_bytes()[1] == b':'
        && matches!(rest.as_bytes()[2], b'\\' | b'/');
    let is_posix_root = POSIX_SENSITIVE_ROOTS
        .iter()
        .any(|prefix| rest.starts_with(prefix));
    if !is_windows_drive && !is_posix_root {
        return None;
    }
    let span = rest
        .bytes()
        .take_while(|b| {
            !b.is_ascii_whitespace()
                && !matches!(b, b'"' | b'\'' | b'`' | b')' | b']' | b'>' | b',' | b';')
        })
        .count();
    (span >= 4).then_some(start + span)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BootstrapApplication;
    use crate::im::atlink::{AtlinkPolicy, seed_bound_identity};
    use crate::project::Project;
    use atlink_client::{BoundIdentity, LocalLedger};
    use atlink_core::{DetailLevel, HostOs, VirtualPathMapper};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "clat-remote-memory-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setup_app(
        label: &str,
    ) -> (
        PathBuf,
        PathBuf,
        PathBuf,
        TrustedProjectApplication,
        crate::memory::MemoryService,
        OutboundScrubber,
    ) {
        let storage = temp_dir(&format!("{label}-storage"));
        let root_a = temp_dir(&format!("{label}-proj-a"));
        let root_b = temp_dir(&format!("{label}-proj-b"));
        let app_a = BootstrapApplication::open(Project::new(&root_a), storage.clone())
            .unwrap()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .unwrap();
        let other_mem = crate::memory::MemoryService::open(&storage, &root_b).unwrap();
        let state_dir = app_a.atlink_state_dir();
        let mut identity = seed_bound_identity(&state_dir, "http://127.0.0.1:9999");
        identity.agent_id = "ag_mem_test".into();
        identity.ledger_id = "led_mem".into();
        identity.save_to_dir(&state_dir).unwrap();
        let mut ledger = LocalLedger::open(&state_dir, "led_mem").unwrap();
        ledger.commit_lease_epoch(7).unwrap();

        let mut mapper = VirtualPathMapper::new(HostOs::Posix, Some("/Users/tester")).unwrap();
        // The scrubber in this test is a POSIX map so `/Users/tester` is
        // redacted on every CI host. Real temp directories are Windows paths
        // and cannot be registered on that map.
        mapper
            .register_project_with_name("proj_a", "/Users/tester/proj-a", Some("ProjA".into()))
            .unwrap();
        mapper
            .register_project_with_name("proj_b", "/Users/tester/proj-b", Some("ProjB".into()))
            .unwrap();
        let scrub = OutboundScrubber::new(DetailLevel::Summary, mapper);
        (storage, root_a, root_b, app_a, other_mem, scrub)
    }

    fn policy_live(app: &TrustedProjectApplication) -> bool {
        let dir = app.atlink_state_dir();
        app.atlink_policy()
            .is_ok_and(|p| p.remote_memory_enabled && !p.strict_zero_hub_tcb)
            && app.builtin_available("builtin.memory")
            && BoundIdentity::load_from_dir(&dir)
                .is_ok_and(|b| b.agent_id == "ag_mem_test" && b.require_agent_token().is_ok())
            && LocalLedger::open(&dir, "led_mem")
                .and_then(|l| l.last_committed_lease_epoch())
                .ok()
                == Some(7)
    }

    fn call(
        app: &TrustedProjectApplication,
        project_id: &str,
        method: &str,
        params: Value,
        scrub: &OutboundScrubber,
    ) -> Result<Value, RemoteError> {
        app.apply_remote_memory(&|| policy_live(app), project_id, method, params, scrub)
    }

    #[test]
    fn remote_memory_requires_explicit_opt_in_and_enforces_scope_version_and_redaction() {
        let (storage, root_a, root_b, app_a, other_mem, scrub) = setup_app("guards");

        // 1. 默认关闭时拒绝读取和写入
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_LIST,
                json!({"projectId": "proj_a"}),
                &scrub
            ),
            Err((403, "memory_denied"))
        );

        // 2. 开启本机授权后可读可写项目级
        app_a
            .set_atlink_policy(AtlinkPolicy {
                detail_level: DetailLevel::Summary,
                strict_zero_hub_tcb: false,
                remote_history_enabled: false,
                remote_memory_enabled: true,
            })
            .unwrap();

        let user_rec = app_a
            .memory_add(MemoryScope::User, "全局偏好：用中文回答", None)
            .unwrap();
        let other_proj_rec = other_mem
            .add(MemoryScope::Project, "项目B秘密说明", None)
            .unwrap();
        let redacted_rec = app_a
            .memory_add(
                MemoryScope::Project,
                "生产密钥 OPENAI_API_KEY=sk-1234567890abcdef 位于 /Users/tester/.env",
                None,
            )
            .unwrap();
        let long_raw = "甲".repeat(600); // 1800 bytes > 1024 preview limit
        let long_rec = app_a
            .memory_add(MemoryScope::Project, &long_raw, None)
            .unwrap();

        // 3. 列表默认不含用户记忆且不泄露 projectKey/source/sourceDigest/本机路径/凭据
        let listed = call(
            &app_a,
            "proj_a",
            MEMORY_LIST,
            json!({"projectId": "proj_a"}),
            &scrub,
        )
        .unwrap();
        let listed_json = listed.to_string();
        assert!(!listed_json.contains("sk-1234567890abcdef"));
        assert!(!listed_json.contains("/Users/tester"));
        assert!(!listed_json.contains("projectKey"));
        assert!(!listed_json.contains("sourceDigest"));
        assert!(!listed_json.contains("项目B秘密说明"));
        assert_eq!(listed["userMemoryConfirmed"], false);
        assert_eq!(listed["userEntryCount"], 1);
        assert_eq!(listed["userEntries"].as_array().unwrap().len(), 0);

        // 脱敏条目与截断预览均不可直接编辑
        let entries = listed["projectEntries"].as_array().unwrap();
        let red_entry = entries.iter().find(|e| e["id"] == redacted_rec.id).unwrap();
        assert_eq!(red_entry["contentRedacted"], true);
        assert_eq!(red_entry["editable"], false);
        let long_entry = entries.iter().find(|e| e["id"] == long_rec.id).unwrap();
        assert_eq!(long_entry["contentTruncated"], true);
        assert_eq!(long_entry["editable"], false);

        // 详情接口拉取长条目后完整且可编辑，而脱敏条目即便详情也只读
        let long_detail = call(
            &app_a,
            "proj_a",
            MEMORY_GET,
            json!({"projectId": "proj_a", "id": long_rec.id}),
            &scrub,
        )
        .unwrap();
        assert_eq!(long_detail["entry"]["contentTruncated"], false);
        assert_eq!(long_detail["entry"]["editable"], true);
        assert_eq!(long_detail["entry"]["content"], long_raw);

        // 禁止直接覆盖脱敏条目或回写截断预览
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_UPDATE,
                json!({
                    "projectId": "proj_a",
                    "id": redacted_rec.id,
                    "expectedRevision": 1,
                    "content": "试图覆盖脱敏记录"
                }),
                &scrub,
            ),
            Err((409, "memory_redacted_readonly"))
        );
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_UPDATE,
                json!({
                    "projectId": "proj_a",
                    "id": long_rec.id,
                    "expectedRevision": 1,
                    "content": long_entry["content"]
                }),
                &scrub,
            ),
            Err((409, "memory_redacted_readonly"))
        );

        // 4. 用户级记忆未确认拒读，确认后只读且拒写/拒删
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_LIST,
                json!({"projectId": "proj_a", "includeUser": true, "confirmUserRead": false}),
                &scrub,
            ),
            Err((403, "user_memory_confirmation_required"))
        );
        let with_user = call(
            &app_a,
            "proj_a",
            MEMORY_LIST,
            json!({"projectId": "proj_a", "includeUser": true, "confirmUserRead": true}),
            &scrub,
        )
        .unwrap();
        assert_eq!(with_user["userEntries"][0]["id"], user_rec.id);
        assert_eq!(with_user["userEntries"][0]["editable"], false);
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_UPDATE,
                json!({
                    "projectId": "proj_a",
                    "id": user_rec.id,
                    "expectedRevision": 1,
                    "content": "企图改写用户记忆"
                }),
                &scrub,
            ),
            Err((403, "memory_scope_denied"))
        );
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_DELETE,
                json!({"projectId": "proj_a", "id": user_rec.id, "expectedRevision": 1}),
                &scrub,
            ),
            Err((403, "memory_scope_denied"))
        );

        // 5. 跨项目 ID 读写均按 not_found 拒绝且不暴露存在性
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_GET,
                json!({"projectId": "proj_a", "id": other_proj_rec.id}),
                &scrub,
            ),
            Err((404, "memory_not_found"))
        );
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_UPDATE,
                json!({
                    "projectId": "proj_a",
                    "id": other_proj_rec.id,
                    "expectedRevision": 1,
                    "content": "跨项目篡改"
                }),
                &scrub,
            ),
            Err((404, "memory_not_found"))
        );

        // 6. 正常新增、同版并发修改仅一次成功、旧版删除失败、新版删除成功
        let created = call(
            &app_a,
            "proj_a",
            MEMORY_CREATE,
            json!({"projectId": "proj_a", "content": "初始项目约定"}),
            &scrub,
        )
        .unwrap();
        let created_id = created["entry"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["entry"]["revision"], 1);

        let app_arc = Arc::new(std::sync::Mutex::new(app_a));
        let (r1, r2) = std::thread::scope(|s| {
            let a1 = Arc::clone(&app_arc);
            let a2 = Arc::clone(&app_arc);
            let id1 = created_id.clone();
            let id2 = created_id.clone();
            let scrub1 = scrub.clone();
            let scrub2 = scrub.clone();
            let t1 = s.spawn(move || {
                let guard = a1.lock().unwrap();
                call(
                    &guard,
                    "proj_a",
                    MEMORY_UPDATE,
                    json!({"projectId": "proj_a", "id": id1, "expectedRevision": 1, "content": "并发版本A"}),
                    &scrub1,
                )
            });
            let t2 = s.spawn(move || {
                let guard = a2.lock().unwrap();
                call(
                    &guard,
                    "proj_a",
                    MEMORY_UPDATE,
                    json!({"projectId": "proj_a", "id": id2, "expectedRevision": 1, "content": "并发版本B"}),
                    &scrub2,
                )
            });
            (t1.join().unwrap(), t2.join().unwrap())
        });
        assert_eq!(
            [r1.is_ok(), r2.is_ok()]
                .into_iter()
                .filter(|ok| *ok)
                .count(),
            1,
            "同版并发编辑仅允许一次成功"
        );
        assert!(
            r1 == Err((409, "stale_revision")) || r2 == Err((409, "stale_revision")),
            "另一路并发编辑必须返回 409 stale_revision"
        );

        let app_a = Arc::try_unwrap(app_arc).ok().unwrap().into_inner().unwrap();
        // 旧版本删除失败
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_DELETE,
                json!({"projectId": "proj_a", "id": created_id, "expectedRevision": 1}),
                &scrub,
            ),
            Err((409, "stale_revision"))
        );
        // 正确版本删除成功
        let deleted = call(
            &app_a,
            "proj_a",
            MEMORY_DELETE,
            json!({"projectId": "proj_a", "id": created_id, "expectedRevision": 2}),
            &scrub,
        )
        .unwrap();
        assert_eq!(deleted["deletedId"], created_id);
        assert_eq!(deleted["deletedRevision"], 2);

        // 7. 切到 strict_zero_hub_tcb 或关闭开关后立即拒绝
        app_a
            .set_atlink_policy(AtlinkPolicy {
                detail_level: DetailLevel::Summary,
                strict_zero_hub_tcb: true,
                remote_history_enabled: false,
                remote_memory_enabled: true,
            })
            .unwrap();
        assert_eq!(
            call(
                &app_a,
                "proj_a",
                MEMORY_LIST,
                json!({"projectId": "proj_a"}),
                &scrub
            ),
            Err((403, "memory_denied"))
        );

        let _ = app_a.close();
        drop(other_mem);
        let _ = std::fs::remove_dir_all(&storage);
        let _ = std::fs::remove_dir_all(&root_a);
        let _ = std::fs::remove_dir_all(&root_b);
    }
}
