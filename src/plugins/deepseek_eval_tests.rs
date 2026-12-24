//! Offline DeepSeek evaluation & regression suite (PR-13 + PR-14).
//!
//! Verifies:
//! 1. L2 (`builtin.deepseek`) activation across official + third-party hosted +
//!    custom DeepSeek routes vs strict zero-pollution on non-DeepSeek routes
//!    (INV-DSF1, INV-DSF9).
//! 2. L2 vs L3 orthogonality: third-party DeepSeek routes receive L2
//!    `latest-reminder` and DeepSeek prompt/tool guidance without falsely
//!    unlocking L3 `DeepSeekMessages` protocol or official-only capabilities.
//! 3. KV Cache prefix invariance (INV-DSF4): `working_directory`, `time_context`,
//!    and `latest_reminder` live strictly in `request_tail`, leaving
//!    `request_prefix` and `clatRuntimeContext` witness JSON byte-identical.
//! 4. Multilingual DSH `latest-reminder` format parity (`zh`, `en`, `ja`, `es`,
//!    `fr`, `de`, `ru`, `pt` + fallback).
//! 5. Compact token budget impact (< 250 tokens combined for all PR-13/PR-14
//!    additions).

use super::*;
use crate::model::{ModelConfig, ModelFamily, ModelProtocol, estimate_request_tokens};
use crate::permission::PermissionMode;
use crate::plugins::context::runtime_packs::{time_context_for, working_directory_context};
use crate::plugins::services::{
    RuntimeContext, RuntimePrefixTracker, ServingModel, validate_runtime_header,
};
use crate::presets::preset_by_id;
use serde_json::json;
use std::path::Path;
use std::sync::{Arc, RwLock};

fn preset_config(id: &str) -> ModelConfig {
    let mut config = ModelConfig::default();
    preset_by_id(id)
        .unwrap_or_else(|| panic!("missing preset `{id}`"))
        .apply(&mut config);
    config
}

#[test]
fn l2_activates_for_official_third_party_and_custom_deepseek_while_l3_stays_orthogonal() {
    let service = DeepSeekFamilyService;
    let now: jiff::Zoned = "2026-12-24T09:15:00+08:00[Asia/Shanghai]".parse().unwrap();

    // Official DeepSeek default Messages routes: L2 active + L3 DeepSeekMessages
    for id in ["deepseek-v4-pro", "deepseek-flash"] {
        let cfg = preset_config(id);
        assert!(service.is_active_for(&cfg), "{id}");
        assert_eq!(cfg.protocol, ModelProtocol::DeepSeekMessages);
        assert!(service.latest_reminder_for(&cfg, &now, "zh-Hans").is_some());
        assert!(service.prompt_guidance(&cfg).is_some());
    }

    // Official OpenAI-compatible fallback + third-party hosted DeepSeek routes:
    // L2 active, L3 stays OpenAiCompatible
    for id in [
        "deepseek-flash-openai",
        "deepseek-v4-pro-openai",
        "deepseek-v4.1-flash-1214",
        "deepseek-v4-pro-0813",
        "hy-deepseek-v4.1-flash-1214",
        "va-deepseek-v4.1-flash",
        "va-deepseek-v4-pro",
        "minimax-deepseek-flash",
        "opencode-deepseek-v4-pro",
        "opencode-deepseek-v4.1-flash",
    ] {
        let cfg = preset_config(id);
        assert!(service.is_active_for(&cfg), "L2 must activate for `{id}`");
        assert_eq!(
            cfg.protocol,
            ModelProtocol::OpenAiCompatible,
            "third-party `{id}` must keep OpenAiCompatible L3 protocol"
        );
        let reminder = service
            .latest_reminder_for(&cfg, &now, "zh-Hans")
            .expect("third-party DeepSeek gets L2 latest-reminder");
        assert!(reminder.contains("2026-12-24,星期四,,Web,中文"));
        assert!(service.prompt_guidance(&cfg).is_some());
    }

    // Custom route explicitly tagged as DeepSeek family: L2 active
    let custom_ds = ModelConfig {
        model: "my-private-vllm-endpoint".into(),
        model_family: Some(ModelFamily::DeepSeek),
        ..ModelConfig::default()
    };
    assert!(service.is_active_for(&custom_ds));
    assert!(service.prompt_guidance(&custom_ds).is_some());
    assert!(
        service
            .latest_reminder_for(&custom_ds, &now, "en-US")
            .is_some()
    );
}

#[test]
fn non_deepseek_and_untagged_routes_incur_zero_l2_injection() {
    let service = DeepSeekFamilyService;
    let now: jiff::Zoned = "2026-12-24T09:15:00+08:00[Asia/Shanghai]".parse().unwrap();

    for id in ["glm-5.4", "k3.1-pro", "qwen4-max", "minimax-m4"] {
        let cfg = preset_config(id);
        assert!(!service.is_active_for(&cfg), "{id}");
        assert!(service.latest_reminder_for(&cfg, &now, "zh-Hans").is_none());
        assert!(service.prompt_guidance(&cfg).is_none());
    }

    // INV-DSF9: never guess DeepSeek family from model name string alone.
    let spoofed = ModelConfig {
        model: "deepseek-v4-pro-spoofed".into(),
        model_family: None,
        ..ModelConfig::default()
    };
    assert!(!service.is_active_for(&spoofed));
    assert!(
        service
            .latest_reminder_for(&spoofed, &now, "zh-Hans")
            .is_none()
    );
    assert!(service.prompt_guidance(&spoofed).is_none());
}

#[test]
fn latest_reminder_matches_dsh_multilingual_format_exactly() {
    // 2026-12-24 is Thursday.
    let now: jiff::Zoned = "2026-12-24T14:00:00+08:00[Asia/Shanghai]".parse().unwrap();
    let cases = [
        ("zh-Hans", "2026-12-24,星期四,,Web,中文"),
        ("zh_CN.UTF-8", "2026-12-24,星期四,,Web,中文"),
        ("en-US", "2026-12-24,Thursday,,Web,English"),
        ("ja-JP", "2026-12-24,木曜日,,Web,日本語"),
        ("es-ES", "2026-12-24,Jueves,,Web,español"),
        ("fr-FR", "2026-12-24,Jeudi,,Web,français"),
        ("de-DE", "2026-12-24,Donnerstag,,Web,Deutsch"),
        ("ru-RU", "2026-12-24,Четверг,,Web,русский"),
        ("pt-BR", "2026-12-24,Quinta-feira,,Web,português"),
        ("ko-KR", "2026-12-24,Thursday,,Web,English"),
        ("", "2026-12-24,Thursday,,Web,English"),
    ];
    for (locale, expected) in cases {
        let line = render_reminder_line(&now, ReminderLanguage::from_locale(locale));
        assert_eq!(line, expected, "locale `{locale}` mismatch");
    }
}

#[test]
fn pr13_context_packs_preserve_kv_cache_prefix_and_witness_validity() {
    let service = DeepSeekFamilyService;
    let ds_cfg = preset_config("deepseek-v4-pro");
    let t1: jiff::Zoned = "2026-12-24T09:00:00+08:00[Asia/Shanghai]".parse().unwrap();
    let t2: jiff::Zoned = "2026-12-24T09:15:00+08:00[Asia/Shanghai]".parse().unwrap();
    let mode = Arc::new(RwLock::new(PermissionMode::FullAccess));

    let base = RuntimeContext {
        permission: Some(Arc::clone(&mode)),
        model: Some(ServingModel {
            vendor: Some("DeepSeek".into()),
            name: "DeepSeek V4.0 Pro".into(),
            id: "deepseek-v4-pro".into(),
        }),
        enabled: true,
        ..Default::default()
    };
    let turn1 = RuntimeContext {
        working_directory: Some(working_directory_context(Path::new("/workspace/clat"))),
        time_context: Some(time_context_for(&t1, None)),
        latest_reminder: service.latest_reminder_for(&ds_cfg, &t1, "zh-Hans"),
        ..base.clone()
    };
    let turn2 = RuntimeContext {
        working_directory: Some(working_directory_context(Path::new("/workspace/clat"))),
        time_context: Some(time_context_for(&t2, None)),
        latest_reminder: service.latest_reminder_for(&ds_cfg, &t2, "en-US"),
        ..base.clone()
    };

    let s_base = base.snapshot(None);
    let s1 = turn1.snapshot(None);
    let s2 = turn2.snapshot(None);

    // KV Cache prefix invariance: prefix is byte-for-byte identical across turns.
    assert_eq!(s_base.request_prefix(), s1.request_prefix());
    assert_eq!(s1.request_prefix(), s2.request_prefix());

    // Prefix never contains volatile cwd, timestamp, or latest-reminder.
    let prefix = s1.request_prefix().unwrap();
    assert!(!prefix.contains("/workspace/clat"));
    assert!(!prefix.contains("Current local time:"));
    assert!(!prefix.contains("<latest-reminder>"));

    // Ephemeral tail carries cwd, time, and latest-reminder.
    let tail1 = s1.request_tail(None).unwrap();
    assert!(tail1.contains(r#"Current working directory: "/workspace/clat"."#));
    assert!(tail1.contains("Current local time: 2026-12-24T09:00:00+08:00[Asia/Shanghai]."));
    assert!(tail1.contains("<latest-reminder>\n2026-12-24,星期四,,Web,中文\n</latest-reminder>"));

    let tail2 = s2.request_tail(None).unwrap();
    assert!(tail2.contains("Current local time: 2026-12-24T09:15:00+08:00[Asia/Shanghai]."));
    assert!(
        tail2.contains("<latest-reminder>\n2026-12-24,Thursday,,Web,English\n</latest-reminder>")
    );

    // V4 request/header witness remains strictly valid.
    let mut header = json!({});
    assert!(s1.apply(&mut header));
    assert!(validate_runtime_header(header.as_object().unwrap()).is_ok());

    // Combined with PR-09 RuntimePrefixTracker (InHistory mode): prefix stays frozen.
    let mut tracker = RuntimePrefixTracker::default();
    let r1 = tracker.reconcile(s1.request_prefix(), 1, true);
    let r2 = tracker.reconcile(s2.request_prefix(), 3, true);
    assert_eq!(r1, r2);
    assert!(r2.runtime_updates.is_empty());
}

#[test]
fn messages_presets_align_in_history_capabilities_with_dsh_models_catalog() {
    let flash = preset_config("deepseek-flash");
    assert_eq!(flash.protocol, ModelProtocol::DeepSeekMessages);
    assert!(flash.capabilities.supports_in_history_system_updates());
    assert!(flash.capabilities.supports_addition_only_tools());

    // 对齐 DSH models.ts：deepseek-v4-pro 未声明 in-history 与 addition-only。
    let pro = preset_config("deepseek-v4-pro");
    assert_eq!(pro.protocol, ModelProtocol::DeepSeekMessages);
    assert!(!pro.capabilities.supports_in_history_system_updates());
    assert!(!pro.capabilities.supports_addition_only_tools());
    assert_eq!(pro.model_family, Some(ModelFamily::DeepSeek));

    // OpenAI 兼容回退预设保持 Head + Full，同时保留 L2 model_family。
    for id in ["deepseek-flash-openai", "deepseek-v4-pro-openai"] {
        let fallback = preset_config(id);
        assert_eq!(fallback.protocol, ModelProtocol::OpenAiCompatible);
        assert!(!fallback.capabilities.supports_in_history_system_updates());
        assert!(!fallback.capabilities.supports_addition_only_tools());
        assert_eq!(fallback.model_family, Some(ModelFamily::DeepSeek));
    }
}

#[test]
fn reminder_language_from_locales_preserves_all_eight_languages() {
    assert_eq!(
        ReminderLanguage::from_locales(["ko-KR".into(), "ja-JP".into()]),
        ReminderLanguage::Ja
    );
    assert_eq!(
        ReminderLanguage::from_locales(["de-DE".into(), "en-US".into()]),
        ReminderLanguage::De
    );
    assert_eq!(
        ReminderLanguage::from_locales(["ko-KR".into()]),
        ReminderLanguage::En
    );
}

#[test]
fn pr13_and_pr14_token_overhead_stays_compact() {
    let service = DeepSeekFamilyService;
    let ds_cfg = preset_config("deepseek-v4-pro");
    let now: jiff::Zoned = "2026-12-24T09:00:00+08:00[Asia/Shanghai]".parse().unwrap();

    let cwd = working_directory_context(Path::new("/Users/dev/Documents/GitHub/clat"));
    let time = time_context_for(&now, None);
    let reminder = service
        .latest_reminder_for(&ds_cfg, &now, "zh-Hans")
        .unwrap();
    let guidance = service.prompt_guidance(&ds_cfg).unwrap();

    let combined = format!("{cwd}\n\n{time}\n\n{reminder}\n\n{guidance}");
    let tokens = estimate_request_tokens(Some(&combined), &[], &[]);
    assert!(
        tokens < 250,
        "PR-13 + PR-14 combined overhead must stay lean (<250 tokens), got {tokens}"
    );
}
