use super::*;
use crate::application::host_tests::fixture;
use serde_json::{Value, json};

const LINKS: &str = "builtin.reply_links:clat:reply-links";
fn save(app: &TrustedProjectApplication, scope: &str, action: Value) -> Value {
    let revision = app.prompt_settings().unwrap().revision;
    let request =
        serde_json::from_value(json!({"scope":scope,"expectedRevision":revision,"action":action}))
            .unwrap();
    serde_json::to_value(app.save_prompts(request).unwrap()).unwrap()
}
fn check(app: &TrustedProjectApplication) -> Value {
    let view = serde_json::to_value(app.prompt_settings().unwrap()).unwrap();
    let s = &view["summary"];
    let c = app.context_snapshot().unwrap();
    let total = c.base_prompt_estimate
        + c.project_instructions_estimate
        + c.runtime_context_estimate
        + c.plan_policy_estimate
        + c.skill_catalog_estimate
        + c.invoked_skill_estimate
        + c.task_policy_estimate
        + c.goal_policy_estimate;
    assert_eq!(s["total_prompt_tokens"], total);
    assert_eq!(
        s["project_instructions_tokens"],
        c.project_instructions_estimate
    );
    assert_eq!(s["runtime_context_tokens"], c.runtime_context_estimate);
    assert_eq!(s["tool_schemas_tokens"], c.tool_schemas_estimate);
    assert_eq!(s["tool_count"], c.tool_names.len());
    assert_eq!(s["estimator"], c.estimator);
    for (key, total_key) in [("tokens", "total_prompt_tokens"), ("bytes", "total_bytes")] {
        let sum: u64 = view["segments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part[key].as_u64().unwrap())
            .sum();
        assert_eq!(s[total_key], sum);
    }
    view
}

#[test]
fn prompt_settings_two_projects_restore_inheritance_and_distinguish_savings() {
    let (root, mut host, first, second) = fixture("prompts-inheritance");
    let a = host.attach(first).unwrap();
    let b = host
        .authorize_and_attach(second, crate::ProjectAuthorization::grant())
        .unwrap();
    {
        let mut app = a.lock().unwrap();
        let other = b.lock().unwrap();
        app.set_plan_mode(true).unwrap();
        let original = check(&app);
        let before = original["summary"]["total_prompt_tokens"].as_u64().unwrap();
        assert!(matches!(
            app.dispatch_command("/prompt"),
            Ok(crate::CommandOutcome::ShowPrompts(_))
        ));
        app.dispatch_command(&format!("/prompt disable {LINKS} --user"))
            .unwrap();
        let off = check(&app);
        let after = off["summary"]["total_prompt_tokens"].as_u64().unwrap();
        assert!(after < before);
        assert_eq!(off["summary"]["saved_by_disabled_tokens"], before - after);
        app.dispatch_command(&format!("/prompt enable {LINKS} --project"))
            .unwrap();
        assert_eq!(check(&app)["summary"]["total_prompt_tokens"], before);
        assert!(
            !other
                .freeze_prompts()
                .unwrap()
                .system
                .contains("[macOS implementation]")
        );
        app.dispatch_command(&format!("/prompt reset {LINKS}"))
            .unwrap();
        assert_eq!(check(&app)["summary"]["total_prompt_tokens"], after);
        assert!(app.prompt_policy().unwrap().project.overrides.is_empty());
        assert!(app.dispatch_command("/prompt enable missing").is_err());
        assert!(
            app.dispatch_command("/prompt disable builtin.project_instructions --wrong")
                .is_err()
        );
    }
    drop((a, b));
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn prompt_settings_custom_order_witness_isolation_and_reopen() {
    let (root, mut host, first, second) = fixture("prompts-order");
    let a = host.attach(first.clone()).unwrap();
    let b = host
        .authorize_and_attach(second, crate::ProjectAuthorization::grant())
        .unwrap();
    let expected;
    {
        let app = a.lock().unwrap();
        for (scope, text) in [
            ("project", "PROJECT_ONLY"),
            ("user", "USER_1"),
            ("user", "USER_2"),
        ] {
            save(
                &app,
                scope,
                json!({"type":"upsert_custom","title":"原文","text":text,"enabled":true}),
            );
        }
        let view = check(&app);
        let rows = view["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["group"].as_str().unwrap().starts_with("custom_"))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3);
        assert!(rows[0]["id"].as_str().unwrap() < rows[1]["id"].as_str().unwrap());
        let frozen = app.freeze_prompts().unwrap();
        expected = frozen.system;
        assert!(expected.ends_with(&format!(
            "{}\n\n{}\n\nPROJECT_ONLY",
            rows[0]["preview"].as_str().unwrap(),
            rows[1]["preview"].as_str().unwrap()
        )));
        let facts = serde_json::to_value(frozen.contributors).unwrap();
        let witness = facts
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["owner"] == "custom")
            .map(|v| {
                format!(
                    "custom:{}:{}",
                    v["source"].as_str().unwrap(),
                    v["name"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            witness,
            rows.iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>()
        );
        let other = b.lock().unwrap();
        assert!(
            !other
                .freeze_prompts()
                .unwrap()
                .system
                .contains("PROJECT_ONLY")
        );
        let hidden = save(
            &other,
            "project",
            json!({"type":"set_enabled","id":rows[0]["id"],"enabled":false}),
        );
        assert!(
            hidden["summary"]["saved_by_disabled_tokens"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert_eq!(app.freeze_prompts().unwrap().system, expected);
    }
    drop((a, b));
    host.close().unwrap();
    drop(host);
    let app = crate::application::BootstrapApplication::open(first, root.join("state"))
        .unwrap()
        .authorize_and_mount(crate::ProjectAuthorization::grant())
        .unwrap();
    assert_eq!(app.freeze_prompts().unwrap().system, expected);
    app.close().unwrap();
    crate::test_support::cleanup_tree(&root);
}

#[test]
fn prompt_settings_unmounted_plugins_cannot_be_revived() {
    let (storage, root) = crate::test_support::roots("prompts-unmounted");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::write(storage.join("builtin-plugins.json"),json!({"unit":{"name":"builtin-plugins","version":1},"disabled":["builtin.reply_links","builtin.todo",PROJECT_INSTRUCTIONS]}).to_string()).unwrap();
    let app =
        crate::application::BootstrapApplication::open(crate::Project::new(&root), storage.clone())
            .unwrap()
            .authorize_and_mount(crate::ProjectAuthorization::grant())
            .unwrap();
    let view = check(&app);
    for id in [
        LINKS,
        "builtin.todo:clat:todo-workflow",
        PROJECT_INSTRUCTIONS,
    ] {
        let row = view["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap();
        assert_eq!(row["plugin_disabled"], true);
        assert_eq!(row["configurable"], false);
        assert_eq!(row["effective_enabled"], false);
        let request=serde_json::from_value(json!({"expectedRevision":view["revision"],"scope":"user","action":{"type":"set_enabled","id":id,"enabled":true}})).unwrap();
        assert_eq!(
            app.save_prompts(request).err().unwrap().presentation().key,
            "prompts.unavailable"
        );
    }
    assert!(!storage.join("prompts.json").exists());
    app.close().unwrap();
    crate::test_support::cleanup_tree(storage.parent().unwrap());
}

#[test]
fn prompt_settings_lists_every_default_section_as_configurable() {
    let (root, mut host, first, _) = fixture("prompts-default-sections");
    let project = host.attach(first).unwrap();
    {
        let app = project.lock().unwrap();
        let view = check(&app);
        for name in [
            "01-identity",
            "02-safety-boundary",
            "03-context-reporting",
            "04-craftsmanship",
            "05-scope-and-stop",
        ] {
            let id = format!("builtin.default_prompt:clat:{name}");
            let row = view["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["id"] == id)
                .unwrap_or_else(|| panic!("{id} is missing"));
            assert_eq!(row["configurable"], true, "{id}");
            assert_eq!(row["plugin_disabled"], false, "{id}");
            assert_eq!(row["effective_enabled"], true, "{id}");
        }
    }
    drop(project);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}

/// 判别 P1-8：即使根目录 AGENTS.md 已损坏（非法 UTF-8），打开提示词设置页并禁用
/// `builtin.project_instructions` 仍必须成功，绝不能被损坏指令锁死。
#[test]
fn corrupted_agents_md_does_not_lock_prompt_settings_disable_flow() {
    let (root, mut host, first, _) = fixture("prompts-corrupted-agents");
    let project = host.attach(first.clone()).unwrap();
    {
        let app = project.lock().unwrap();
        std::fs::write(first.root().join("AGENTS.md"), [0xff, 0xfe]).unwrap();
        let view = serde_json::to_value(
            app.prompt_settings()
                .expect("损坏 AGENTS.md 时打开提示词设置页不得报错"),
        )
        .unwrap();
        let id = "builtin.project_instructions";
        let request = serde_json::from_value(json!({
            "expectedRevision": view["revision"],
            "scope": "user",
            "action": {"type": "set_enabled", "id": id, "enabled": false}
        }))
        .unwrap();
        let saved = app
            .save_prompts(request)
            .expect("损坏 AGENTS.md 时仍须允许关闭项目指令开关");
        assert!(
            saved
                .entries
                .iter()
                .any(|row| row.id == id && !row.effective_enabled)
        );
    }
    drop(project);
    host.close().unwrap();
    drop(host);
    crate::test_support::cleanup_tree(&root);
}
