//! 真实 Hub ↔ ATLink ↔ CLAT 记忆中心端到端测试宿主夹具（与 ailiao 隔离 PG 联调）。
use super::*;
use crate::im::atlink::AtlinkPolicy;
use crate::memory::MemoryScope;
use atlink_core::DetailLevel;

fn wait_for(marker: &std::path::Path, stage: &str) {
    eventually(
        || marker.with_extension(stage).exists().then_some(()),
        stage,
    );
}

#[test]
#[ignore = "paired with ailiao-hub isolated loopback fixture"]
fn memory_live_hub() {
    let marker = PathBuf::from(std::env::var_os("CLAT_TEST_FINISH").unwrap());
    let (storage, root, shared) = build_test_shared("memory-live", TestBehavior::Success);
    let other_root = std::env::temp_dir().join(format!(
        "clat-memory-live-other-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&other_root).unwrap();
    let other_mem = crate::memory::MemoryService::open(&storage, &other_root).unwrap();
    let other_proj_rec = other_mem
        .add(MemoryScope::Project, "其他项目秘密条目", None)
        .unwrap();
    drop(other_mem);

    let (user_id, secret_id) = {
        let app = shared.app.lock().unwrap();
        let u = app
            .memory_add(MemoryScope::User, "本机全局用户偏好：仅只读可见", None)
            .unwrap();
        let s = app
            .memory_add(
                MemoryScope::Project,
                &format!(
                    "含密条目 OPENAI_API_KEY=sk-live1234567890abcd 路径 {}/secret.env",
                    root.display()
                ),
                None,
            )
            .unwrap();
        app.set_atlink_policy(AtlinkPolicy {
            detail_level: DetailLevel::Summary,
            strict_zero_hub_tcb: false,
            remote_history_enabled: false,
            remote_memory_enabled: true,
        })
        .unwrap();
        (u.id, s.id)
    };
    std::fs::write(
        marker.with_extension("ids"),
        serde_json::to_vec(&json!({
            "userId": user_id,
            "secretId": secret_id,
            "otherProjectId": other_proj_rec.id,
            "hostRoot": root.to_string_lossy(),
        }))
        .unwrap(),
    )
    .unwrap();

    let dir = shared.app.lock().unwrap().atlink_state_dir();
    bind_fixture(&dir, &loopback_url());
    let locale = RemoteLocale::fixed(LocaleContext::new(Locale::Simplified));
    link::start_with_options(&shared, locale, true).unwrap();

    // 等候 Hub 跑完增改删并发、脱敏防覆盖与越权测试后关闭本机开关验证即时撤销
    wait_for(&marker, "revoke");
    {
        let app = shared.app.lock().unwrap();
        app.set_atlink_policy(AtlinkPolicy {
            detail_level: DetailLevel::Summary,
            strict_zero_hub_tcb: false,
            remote_history_enabled: false,
            remote_memory_enabled: false,
        })
        .unwrap();
    }
    std::fs::write(marker.with_extension("revoked"), b"ok").unwrap();
    wait_for(&marker, "done");

    link::stop(&shared);
    shared.shutdown_flag().store(true, Ordering::Release);
    shared.drain_workers();
    drop(shared);
    cleanup_tree(&storage);
    cleanup_tree(&root);
    cleanup_tree(&other_root);
}
