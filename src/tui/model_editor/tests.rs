use super::*;
#[cfg(feature = "runtime-tests")]
use crate::test_support::roots;
#[cfg(feature = "runtime-tests")]
use crate::{BootstrapApplication, Project};
#[cfg(feature = "runtime-tests")]
use std::fs;

fn editor() -> ModelEditor {
    let config = ModelConfig::default();
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[])
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn edit_popup_width_reserves_horizontal_margins() {
    let mut editor = editor();
    select(&mut editor, RowKind::Model);
    editor.handle_key(key(KeyCode::Enter));
    let bounds = |width| Rect::new(0, 0, width, 24);
    let narrow = editor.edit_rect(bounds(50)).unwrap();
    let wide = editor.edit_rect(bounds(100)).unwrap();
    let very_wide = editor.edit_rect(bounds(200)).unwrap();
    assert!(narrow.x >= crate::tui::POPUP_H_MARGIN);
    assert!(narrow.right() + crate::tui::POPUP_H_MARGIN <= 50);
    assert!(narrow.width < wide.width);
    assert_eq!(
        wide.width, very_wide.width,
        "wide terminals keep the field compact"
    );
}

fn select(editor: &mut ModelEditor, kind: RowKind) {
    editor.selected = editor
        .visible_rows()
        .iter()
        .position(|candidate| *candidate == kind)
        .expect("row kind is visible");
}

fn commit_popup(editor: &mut ModelEditor, text: &str) {
    commit_popup_on(editor, RowKind::Model, text);
}

/// 在指定行上打开编辑弹窗并提交文本；高级区行（如 ExtraBody）
/// 先自动展开 Advanced。
fn commit_popup_on(editor: &mut ModelEditor, kind: RowKind, text: &str) {
    if !editor.visible_rows().contains(&kind) {
        select(editor, RowKind::Advanced);
        editor.handle_key(key(KeyCode::Enter));
    }
    select(editor, kind);
    editor.handle_key(key(KeyCode::Enter));
    editor.handle_key(key(KeyCode::Delete));
    for ch in text.chars() {
        editor.handle_key(key(KeyCode::Char(ch)));
    }
    editor.handle_key(key(KeyCode::Enter));
}

#[test]
fn supports_openai_compatible_custom_parameters() {
    let mut editor = editor();
    editor.model = "third-party-model".into();
    editor.endpoint = "https://gateway.example/v1".into();
    editor.extra_headers = r#"{"X-Tenant":"abc"}"#.into();
    editor.extra_body = r#"{"top_p":0.9}"#.into();
    let (config, _) = editor.build().unwrap();
    assert_eq!(config.protocol, ModelProtocol::OpenAiCompatible);
    assert_eq!(config.request_path, "/chat/completions");
    assert_eq!(config.extra_headers["X-Tenant"], "abc");
    assert_eq!(config.extra_body["top_p"], 0.9);
}

#[test]
fn enter_opens_input_popup_and_commits() {
    let mut editor = editor();
    select(&mut editor, RowKind::Model);
    assert!(matches!(
        editor.handle_key(key(KeyCode::Enter)),
        EditorAction::Continue
    ));
    assert!(editor.editing.is_some());

    for ch in "deepseek-v4-flash".chars() {
        editor.handle_key(key(KeyCode::Char(ch)));
    }
    editor.handle_key(key(KeyCode::Enter));

    assert!(editor.editing.is_none());
    assert_eq!(editor.model, "deepseek-v4-flash");
}

#[test]
fn escape_cancels_input_popup_without_change() {
    let mut editor = editor();
    select(&mut editor, RowKind::Model);
    editor.handle_key(key(KeyCode::Enter));
    editor.handle_key(key(KeyCode::Char('x')));
    editor.handle_key(key(KeyCode::Esc));

    assert!(editor.editing.is_none());
    assert_eq!(editor.model, "");
}

#[test]
fn typing_directly_on_a_row_opens_the_popup() {
    let mut editor = editor();
    select(&mut editor, RowKind::Endpoint);
    editor.handle_key(key(KeyCode::Char('h')));

    assert!(editor.editing.is_some());
    editor.handle_key(key(KeyCode::Enter));
    assert_eq!(editor.endpoint, "h");
}

/// INV-E：编辑器没有思考档位行，保存必须原样带回用户已选档位。
#[test]
fn build_preserves_persisted_thinking_level() {
    let config = ModelConfig {
        model: "custom-model".into(),
        endpoint: "https://api.deepseek.com".into(),
        thinking_level: Some(ThinkingLevel::Max),
        ..ModelConfig::default()
    };
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.thinking_level, Some(ThinkingLevel::Max));
}

/// INV-E：切换预设意味着换模型，旧档位不跨模型携带——归位
/// `None`（新模型跟随预设默认），避免把 DeepSeek 档位错带给
/// GLM 或反之。
#[test]
fn cycling_preset_resets_thinking_level() {
    let config = ModelConfig {
        preset: Some("deepseek-v4-pro".into()),
        model: "deepseek-v4-pro".into(),
        endpoint: "https://api.deepseek.com".into(),
        thinking_level: Some(ThinkingLevel::Max),
        ..ModelConfig::default()
    };
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let mut editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    select(&mut editor, RowKind::Preset);
    // 从 pro 起步，依次经过 OpenAI 兼容回退预设后到 GLM 5.4
    //（Coding Plan 旗舰入口）。
    for expected in ["deepseek-flash-openai", "deepseek-v4-pro-openai", "glm-5.4"] {
        editor.handle_key(key(KeyCode::Right));
        assert_eq!(editor.preset.map(|preset| preset.id), Some(expected));
    }
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.thinking_level, None);
}

/// INV-MM2-3（MM-2 W2 红测）：编辑器保存写 typed overrides——
/// 缓冲值与 preset-managed 默认精确相等 → Inherit（不粘滞），
/// 不等 → Set；thinking 档位 Some → Set。pre-fix（无 overrides
/// 推导）编译级红。
#[test]
fn editor_build_derives_non_sticky_overrides() {
    // 生产路径：编辑器拿 model_state 的 effective 配置（preset 已
    // stamp）——缓冲显示 128K/1M。
    let mut config = ModelConfig {
        preset: Some("glm-5.3".into()),
        model: "glm-5.3".into(),
        endpoint: "https://open.bigmodel.cn/api/coding/paas/v4".into(),
        ..ModelConfig::default()
    };
    crate::presets::preset_by_id("glm-5.3")
        .unwrap()
        .apply(&mut config);
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let mut editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    // 编辑器从 effective 值构造：预设 stamp 后 output=128K、
    // 窗口=1M。原样保存 → Inherit（跟随预设，不粘滞）。
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.overrides.output_limit, crate::Override::Inherit);
    assert_eq!(built.overrides.max_context_tokens, crate::Override::Inherit);
    assert_eq!(
        built.overrides.parallel_tool_calls,
        crate::Override::Inherit
    );
    assert_eq!(built.overrides.thinking_level, crate::Override::Inherit);
    assert_eq!(built.overrides_version, Some(1));

    // 用户改 output 缓冲 → Set（预设切换后仍存活）。
    editor.output_limit = "100000".into();
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.overrides.output_limit, crate::Override::Set(100_000));
    assert_eq!(built.overrides.max_context_tokens, crate::Override::Inherit);

    // thinking 档位（Shift+Tab 隐藏字段）→ Set。
    editor.thinking_level = Some(ThinkingLevel::Max);
    let (built, _) = editor.build().unwrap();
    assert_eq!(
        built.overrides.thinking_level,
        crate::Override::Set(ThinkingLevel::Max)
    );
}

/// W2b：Clear 有独立可见入口，不能再与空缓冲/Inherit 混同。
/// Ctrl+D 在受控字段上切换 tombstone；重新编辑/循环该字段会解除
/// Clear。profile 的 Thinking 行覆盖隐藏 thinking override 的入口。
#[test]
fn editor_ctrl_d_roundtrips_clear_overrides() {
    let mut config = ModelConfig {
        preset: Some("glm-5.3".into()),
        model: "glm-5.3".into(),
        endpoint: "https://open.bigmodel.cn/api/coding/paas/v4".into(),
        ..ModelConfig::default()
    };
    crate::presets::preset_by_id("glm-5.3")
        .unwrap()
        .apply(&mut config);
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let mut editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    select(&mut editor, RowKind::Advanced);
    editor.handle_key(key(KeyCode::Enter));

    let clear = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
    for kind in [
        RowKind::OutputLimit,
        RowKind::ContextWindow,
        RowKind::Temperature,
        RowKind::Parallel,
    ] {
        select(&mut editor, kind);
        editor.handle_key(clear);
        assert!(
            editor.row_label(kind).1.contains("cleared"),
            "{kind:?} exposes the tombstone state"
        );
    }
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.overrides.output_limit, crate::Override::Clear);
    assert_eq!(built.overrides.max_context_tokens, crate::Override::Clear);
    assert_eq!(built.overrides.temperature, crate::Override::Clear);
    assert_eq!(built.overrides.parallel_tool_calls, crate::Override::Clear);

    // Editing a cleared field is an explicit replacement, not a sticky
    // tombstone. This existing editor path leaves the preset, therefore
    // the numeric value is an explicit Set.
    commit_popup_on(&mut editor, RowKind::OutputLimit, "131072");
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.overrides.output_limit, crate::Override::Set(131_072));

    let profile_config = ModelConfig {
        model: "custom-model".into(),
        endpoint: "https://api.deepseek.com".into(),
        thinking_level: Some(ThinkingLevel::High),
        output_limit: Some(32 * 1024),
        max_context_tokens: Some(128 * 1024),
        ..ModelConfig::default()
    };
    let mut profile = ModelEditor::for_profile(
        "daily",
        &profile_config,
        ProviderCredentials::for_protocol(profile_config.protocol),
        Vec::new(),
    );
    select(&mut profile, RowKind::Thinking);
    profile.handle_key(clear);
    assert!(profile.row_label(RowKind::Thinking).1.contains("cleared"));
    let (built, _) = profile.build().unwrap();
    assert_eq!(built.overrides.thinking_level, crate::Override::Clear);
}

/// TUI-L01：Extra Body 是思考参数的原始事实源。手工提交新 JSON
/// 必须废除隐藏的档位字段——否则 model_state 的二次应用会在下一
/// 次 run 静默否决用户刚保存的内容（如手工 disabled）。
#[test]
fn manual_extra_body_edit_clears_thinking_level() {
    let config = ModelConfig {
        model: "deepseek-v4-pro".into(),
        endpoint: "https://api.deepseek.com".into(),
        thinking_level: Some(ThinkingLevel::Max),
        ..ModelConfig::default()
    };
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let mut editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    commit_popup_on(
        &mut editor,
        RowKind::ExtraBody,
        r#"{"thinking":{"type":"disabled"}}"#,
    );
    let (built, _) = editor.build().unwrap();
    assert_eq!(
        built.thinking_level, None,
        "hand-committed extra body must revoke the hidden level field"
    );
    assert_eq!(built.extra_body["thinking"]["type"], "disabled");
    assert_eq!(
        built.preset, None,
        "raw extra body must also leave the preset or model_state will overwrite it"
    );
}

/// TUI-L01：预设控制字段一旦由用户手工修改，配置就必须转为
/// Custom。否则 `ModelPreset::apply` 会在下一次加载时覆盖编辑值。
#[test]
fn manual_preset_controlled_fields_mark_the_config_custom() {
    let mut preset_config = ModelConfig::default();
    preset_by_id("deepseek-v4-pro")
        .expect("preset")
        .apply(&mut preset_config);
    let credentials = ProviderCredentials::for_protocol(preset_config.protocol);

    for (row, value) in [
        (RowKind::RequestPath, "/custom/chat"),
        (RowKind::ExtraBody, r#"{"top_p":0.5}"#),
        (RowKind::OutputLimit, "1234"),
        (RowKind::Temperature, "0.4"),
    ] {
        let mut editor =
            ModelEditor::new_with_descriptors(&preset_config, credentials.clone(), Vec::new(), &[]);
        commit_popup_on(&mut editor, row, value);
        assert_eq!(
            editor.build().expect("build").0.preset,
            None,
            "editing {row:?} must leave the preset"
        );
    }

    for key_code in [KeyCode::Enter, KeyCode::Char(' ')] {
        let mut editor =
            ModelEditor::new_with_descriptors(&preset_config, credentials.clone(), Vec::new(), &[]);
        select(&mut editor, RowKind::Advanced);
        editor.handle_key(key(KeyCode::Enter));
        select(&mut editor, RowKind::Parallel);
        editor.handle_key(key(key_code));
        assert_eq!(editor.build().expect("build").0.preset, None);
    }
}

/// 跨层状态序列：预设 → 手工 Extra Body → 持久化 → application
/// 重载。修复前编辑器测试会绿，但 `model_state()` 会把 disabled
/// 静默改回预设的 enabled。
#[test]
#[cfg(feature = "runtime-tests")]
fn manual_extra_body_survives_application_model_state_reload() {
    let mut preset_config = ModelConfig::default();
    preset_by_id("deepseek-v4-pro")
        .expect("preset")
        .apply(&mut preset_config);
    preset_config.thinking_level = Some(ThinkingLevel::Max);
    let credentials = ProviderCredentials::for_protocol(preset_config.protocol);
    let mut editor =
        ModelEditor::new_with_descriptors(&preset_config, credentials, Vec::new(), &[]);
    commit_popup_on(
        &mut editor,
        RowKind::ExtraBody,
        r#"{"thinking":{"type":"disabled"},"top_p":0.5}"#,
    );
    let (edited, credentials) = editor.build().expect("build edited config");
    assert_eq!(edited.preset, None);
    assert_eq!(edited.thinking_level, None);

    let (storage_root, project_root) = roots("manual-extra-body-reload");
    fs::create_dir_all(&project_root).expect("project");
    let project = Project::new(&project_root);
    let bootstrap = BootstrapApplication::open(project, storage_root.clone()).expect("bootstrap");
    let application = bootstrap
        .authorize_and_mount(crate::ProjectAuthorization::grant())
        .expect("authorize and mount");
    application
        .save_model_state(&edited, &credentials)
        .expect("save model state");

    let (reloaded, _) = application.model_state().expect("reload model state");
    assert_eq!(reloaded.preset, None);
    assert_eq!(reloaded.extra_body["thinking"]["type"], "disabled");
    assert_eq!(reloaded.extra_body["top_p"], 0.5);

    application.close().expect("close");
    fs::remove_dir_all(storage_root).expect("remove storage");
    fs::remove_dir_all(project_root).expect("remove project");
}

/// TUI-L01：手工改 Model/Endpoint 意味着离开原模型，旧档位不得
/// 跨厂商携带（DeepSeek 的 Max 不能在改到 GLM 端点后无提示复活）。
#[test]
fn manual_model_or_endpoint_edit_clears_thinking_level() {
    let config = ModelConfig {
        preset: Some("deepseek-v4-pro".into()),
        model: "deepseek-v4-pro".into(),
        endpoint: "https://api.deepseek.com".into(),
        thinking_level: Some(ThinkingLevel::Max),
        ..ModelConfig::default()
    };
    let credentials = ProviderCredentials::for_protocol(config.protocol);

    let mut editor =
        ModelEditor::new_with_descriptors(&config.clone(), credentials.clone(), Vec::new(), &[]);
    commit_popup_on(
        &mut editor,
        RowKind::Endpoint,
        "https://open.bigmodel.cn/api/coding/paas/v4",
    );
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.thinking_level, None);
    assert_eq!(built.preset, None);

    let mut editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    commit_popup_on(&mut editor, RowKind::Model, "glm-5.3");
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.thinking_level, None);
}

#[test]
fn cycling_preset_applies_official_deepseek_parameters() {
    let mut editor = editor();
    select(&mut editor, RowKind::Preset);
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("deepseek-flash")
    );

    let (config, _) = editor.build().unwrap();
    assert_eq!(config.preset.as_deref(), Some("deepseek-flash"));
    assert_eq!(config.model, "deepseek-flash");
    assert_eq!(config.endpoint, "https://api.deepseek.com/anthropic");
    assert_eq!(config.protocol, ModelProtocol::DeepSeekMessages);
    assert_eq!(config.request_path, "/v1/messages");
    assert_eq!(config.output_limit, Some(384 * 1024));
    assert_eq!(config.temperature, None);
    assert_eq!(config.extra_body["reasoning_effort"], "max");
    assert_eq!(config.extra_body["thinking"]["type"], "enabled");

    // Next step lands on Pro (Messages), then the OpenAI-compatible
    // fallback presets, then GLM 5.4 / 5.3 / Flash, then
    // Qwen, Kimi, Kimi utility, Tencent Hy4, Hy3, then Custom.
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("deepseek-v4-pro")
    );
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("deepseek-flash-openai")
    );
    let (compat_config, _) = editor.build().unwrap();
    assert_eq!(compat_config.protocol, ModelProtocol::OpenAiCompatible);
    assert_eq!(compat_config.model, "deepseek-flash");
    assert_eq!(compat_config.endpoint, "https://api.deepseek.com");
    assert_eq!(compat_config.request_path, "/chat/completions");
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("deepseek-v4-pro-openai")
    );
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.preset.map(|preset| preset.id), Some("glm-5.4"));
    let (config, _) = editor.build().unwrap();
    assert_eq!(
        config.endpoint,
        "https://open.bigmodel.cn/api/coding/paas/v4"
    );
    assert_eq!(config.extra_body["thinking"]["clear_thinking"], false);
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.preset.map(|preset| preset.id), Some("glm-5.3"));
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.preset.map(|preset| preset.id), Some("glm-5.3-flash"));
    editor.handle_key(key(KeyCode::Right));
    // 2026-11-28 厂商顺序调整：Kimi 块紧随 GLM（K3.1 Pro 旗舰 → Pro
    // 门槛 Highspeed → 全档 K3 → utility；2026-11-03 旗舰原地升级，
    // 预设 id 跟随模型 id）。
    assert_eq!(editor.preset.map(|preset| preset.id), Some("k3.1-pro"));
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("k3.1-pro-highspeed")
    );
    let (config, _) = editor.build().unwrap();
    assert_eq!(config.model, "k3.1-pro-highspeed");
    assert_eq!(config.endpoint, "https://api.kimi.com/coding/v1");
    assert_eq!(config.extra_body["reasoning_effort"], "max");
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.preset.map(|preset| preset.id), Some("k3.2-flash"));
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("kimi-for-coding")
    );
    // Kimi 之后是 MiniMax M Plan（2026-12-03 排位令：紧随 Kimi；双
    // 入口缺省国内腿、effort 默认最高档 max、无 thinking 对象；2026-12-16
    // 负责人令加三方 DeepSeek-Flash——预设 id 撞直连 → minimax- 前缀）。
    for expected in ["minimax-m4", "minimax-m3.1-flash", "minimax-deepseek-flash"] {
        editor.handle_key(key(KeyCode::Right));
        assert_eq!(editor.preset.map(|preset| preset.id), Some(expected));
    }
    let (config, _) = editor.build().unwrap();
    assert_eq!(config.endpoint, "https://api.minimax.cn/v1");
    assert_eq!(config.extra_body["reasoning_effort"], "max");
    assert!(config.extra_body.get("thinking").is_none());
    assert_eq!(config.model, "DeepSeek-Flash");
    editor.handle_key(key(KeyCode::Right));
    // MiniMax 之后是 Qwen Token Plan（六模型，2026-11-28 扩容）。
    assert_eq!(editor.preset.map(|preset| preset.id), Some("qwen4-max"));
    editor.handle_key(key(KeyCode::Right));
    // 前旗舰回柜：参数与 qwen4-max 同形（升级注记钉值）。
    assert_eq!(editor.preset.map(|preset| preset.id), Some("qwen3.8-max"));
    editor.handle_key(key(KeyCode::Right));
    // VP-2B：Qwen3.8 Flash 连续排布。
    assert_eq!(editor.preset.map(|preset| preset.id), Some("qwen3.8-flash"));
    editor.handle_key(key(KeyCode::Right));
    // Token Plan 托管 DeepSeek 快照（同 vendor 同 key 槽）——端点同
    // Token Plan、effort 默认最高档 max（DeepSeek 拼写档位，见 thinking.rs
    // 按模型分支）、开图（官方 Text+Image）。
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("deepseek-v4.1-flash-1214")
    );
    let (config, _) = editor.build().unwrap();
    assert_eq!(
        config.endpoint,
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"
    );
    assert_eq!(config.extra_body["reasoning_effort"], "max");
    assert!(config.capabilities.accepts_image_input());
    editor.handle_key(key(KeyCode::Right));
    // 托管 V4 Pro 快照 0813：显示名不带日期（负责人令），纯文本。
    assert_eq!(
        editor.preset.map(|preset| preset.id),
        Some("deepseek-v4-pro-0813")
    );
    let (config, _) = editor.build().unwrap();
    assert_eq!(config.model, "deepseek-v4-pro-0813");
    assert_eq!(config.extra_body["reasoning_effort"], "max");
    editor.handle_key(key(KeyCode::Right));
    // 托管 GLM-5.3：qwen- 前缀防撞名（直连 glm-5.3 各归各家）。
    assert_eq!(editor.preset.map(|preset| preset.id), Some("qwen-glm-5.3"));
    let (config, _) = editor.build().unwrap();
    assert_eq!(config.model, "glm-5.3");
    editor.handle_key(key(KeyCode::Right));
    // 2026-11-07：Tencent 旗舰由 hy4-preview 原地升级为 GA hy4（id 跟
    // 随模型 id），端点随官方文档换 tokenhub.tencentmaas.com 拼写。
    assert_eq!(editor.preset.map(|preset| preset.id), Some("hy4"));
    // TC-1：循环经过 Tencent 预设——endpoint 为 Hy Token Plan 专用
    // 端点、extra_body 干净（探针实证不发无效果参数）。
    let (config, _) = editor.build().unwrap();
    assert_eq!(config.endpoint, "https://tokenhub.tencentmaas.com/plan/v3");
    assert_eq!(config.extra_body, serde_json::json!({}));
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.preset.map(|preset| preset.id), Some("hy4-flash"));
    // Hy Token Plan 通用套餐八预设（2026-11-28，presets/hy_plan.rs）：
    // 无档位信息的编辑器不过滤，走表全量（id 带 hy- 前缀防撞名，
    // kimi-k3 退役 id 不复活）。
    for expected in [
        "hy-deepseek-v4.1-flash-1214",
        "hy-glm-5.4",
        "hy-glm-5.3",
        "hy-glm-5.3-flash",
        "hy-k3.1-pro",
        "hy-k3",
        "hy-minimax-m4",
        "hy-minimax-m3.1-flash",
        // 2026-12-09 负责人令：M3 原位替换为 M4，新增 Step 5。
        "hy-step-5",
    ] {
        editor.handle_key(key(KeyCode::Right));
        assert_eq!(editor.preset.map(|preset| preset.id), Some(expected));
    }
    let (config, _) = editor.build().unwrap();
    // 端点级钉值：plan/v3 上零思考参数（TC-0，hy4 先例）。
    assert_eq!(config.endpoint, "https://tokenhub.tencentmaas.com/plan/v3");
    assert_eq!(config.extra_body, serde_json::json!({}));
    // VA Token Plan（2026-12-03，presets/va_plan.rs；同日二次令裁掉
    // economy 与 v4-flash 后八条）：2026-12-07 负责人排位令升至
    // OpenCode Go 前，腾讯预设之后接连排布。
    for expected in [
        "va-doubao-seed-2.1-pro",
        "va-doubao-seed-2.1-lite",
        "va-glm-5.3",
        "va-glm-5.3-flash",
        "va-deepseek-v4.1-flash",
        "va-deepseek-v4-pro",
        "va-kimi-k3.1-pro",
        "va-kimi-k3.2-flash",
        // 2026-12-09 负责人令：MiniMax M4 上架（仅 Agent Plan 表）。
        "va-minimax-m4",
    ] {
        editor.handle_key(key(KeyCode::Right));
        assert_eq!(editor.preset.map(|preset| preset.id), Some(expected));
    }
    let (config, _) = editor.build().unwrap();
    // 循环经过 va-minimax-m4（VA 块末条，2026-12-09 上架）：端点钉
    // coding 腿、effort 默认最高档 max、流式 usage 开关（k28 的零思考钉值
    // 在 presets 测试）。
    assert_eq!(
        config.endpoint,
        "https://ark.cn-beijing.volces.com/api/coding/v3"
    );
    assert_eq!(config.extra_body["reasoning_effort"], "max");
    assert_eq!(config.extra_body["stream_options"]["include_usage"], true);
    // OC-Go（2026-11-18）殿后（2026-12-07 负责人排位令保持末位）：
    // VA 之后接连排布 OpenCode Go 网关预设（presets/opencode.rs 钉值；
    // 2026-11-19 追加四海外闭源模型；2026-12-09 升级令：Qwen3.8 Flash
    // 与 M4/M3.1 Flash 进开源系、M3 原位替换、Step 5 置于开源系之下
    // 闭源之上），最后回落 Custom（None）。
    for expected in [
        "opencode-deepseek-v4-pro",
        "opencode-deepseek-v4.1-flash",
        "opencode-kimi-k3.1-pro",
        "opencode-kimi-k3.2-flash",
        "opencode-glm-5.3",
        "opencode-glm-5.3-flash",
        "opencode-qwen4-max",
        "opencode-qwen3.8-flash",
        "opencode-minimax-m4",
        "opencode-minimax-m3.1-flash",
        "opencode-step-5",
        "opencode-claude-haiku-5-5",
        "opencode-gpt-6-luna",
        "opencode-gemini-4-argon",
        "opencode-grok-4.7",
    ] {
        editor.handle_key(key(KeyCode::Right));
        assert_eq!(editor.preset.map(|preset| preset.id), Some(expected));
    }
    // OC-Go 之后回落 Custom（None）——MiniMax 已随排位令前移至 Kimi 块后。
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.preset, None);
}

#[test]
fn editing_model_or_endpoint_marks_preset_as_custom() {
    let mut editor = editor();
    select(&mut editor, RowKind::Preset);
    editor.handle_key(key(KeyCode::Right));
    assert!(editor.preset.is_some());

    commit_popup(&mut editor, "my-custom-model");
    assert_eq!(editor.model, "my-custom-model");
    assert_eq!(editor.preset, None);
    assert_eq!(editor.build().unwrap().0.preset, None);
}

#[test]
fn advanced_rows_are_hidden_until_toggled() {
    let mut editor = editor();
    assert!(!editor.visible_rows().contains(&RowKind::Protocol));
    assert!(!editor.visible_rows().contains(&RowKind::Temperature));

    select(&mut editor, RowKind::Advanced);
    editor.handle_key(key(KeyCode::Enter));

    assert!(editor.visible_rows().contains(&RowKind::Protocol));
    assert!(editor.visible_rows().contains(&RowKind::Temperature));

    // The selection stays on the Advanced row; toggling off from there
    // keeps it in bounds.
    editor.handle_key(key(KeyCode::Enter));
    assert!(!editor.visible_rows().contains(&RowKind::Protocol));
    assert!(editor.selected < editor.row_count());
    assert_eq!(editor.row_count(), 7);
}

#[test]
fn basic_layout_keeps_the_form_short() {
    let editor = editor();
    // Preset, Model, Endpoint, API Key, Advanced, Save, Cancel.
    assert_eq!(editor.row_count(), 7);
}

fn new_picker() -> ModelPicker {
    ModelPicker::new(&ModelConfig::default(), Vec::new(), &[])
}

fn profile_summary(name: &str) -> ProfileSummary {
    ProfileSummary {
        name: name.to_owned(),
        endpoint: "https://api.example.com/v1".into(),
        model: "model-x".into(),
        active: false,
        image_input: false,
    }
}

fn picker_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn picker_lists_vendors_then_models_in_two_levels() {
    let mut picker = new_picker();
    // 一级：八个厂商 + Custom（2026-12-03 VA Token Plan 与 MiniMax
    // M Plan 相继接入）= 9 行。
    assert_eq!(picker.row_count(), 9);

    // Enter 进入 DeepSeek 二级（V4.1 Flash / Pro，以及 PR-07c 的
    // DeepSeek Messages 并行预设，共 4 条）。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Enter)),
        PickerAction::Continue
    ));
    assert_eq!(picker.row_count(), 4);

    // 确认第一个模型。
    let action = picker.handle_key(picker_key(KeyCode::Enter));
    let PickerAction::SelectPreset(preset) = action else {
        panic!("expected SelectPreset, got {action:?}");
    };
    assert_eq!(preset.id, "deepseek-flash");
}

#[test]
fn picker_esc_backtracks_one_level_then_cancels() {
    let mut picker = new_picker();
    picker.handle_key(picker_key(KeyCode::Down));
    picker.handle_key(picker_key(KeyCode::Enter));
    // GLM Coding Plan：5.4 / 5.3 / 5.3 Flash。
    assert_eq!(picker.row_count(), 3);

    // 二级 Esc 返回一级。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Esc)),
        PickerAction::Continue
    ));
    // 2026-12-03：VA Token Plan + MiniMax M Plan 接入后一级 = 八厂商
    // + Custom = 9 行。
    assert_eq!(picker.row_count(), 9);
    // 一级 Esc 关闭。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Esc)),
        PickerAction::Cancel
    ));
}

/// U1（INV-U1 原位返回，用户反馈 2026-08-22）：从一级第 i 行进入
/// 二级厂商列表，Esc 返回一级时光标必须停在第 i 行（进入时的行），
/// 不重置到首行。删除 home_row 记忆（Esc 恢复 selected=0）→ 红。
#[test]
fn vendor_escape_restores_the_entered_row() {
    let mut picker = new_picker();
    for _ in 0..4 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    // 2026-12-03 排位令：第 5 行 = Qwen Token Plan（MiniMax 插到 Kimi
    // 之后，Qwen 顺延）。
    picker.handle_key(picker_key(KeyCode::Enter)); // 进入第 5 行 Qwen
    // VP-2B：Qwen Token Plan 两模型（max + flash）；2026-11-28 扩容
    // 后为六模型（3.8-max 回柜 + 托管 DeepSeek 双快照 + GLM-5.3）。
    assert_eq!(picker.row_count(), 6);
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Esc)),
        PickerAction::Continue
    ));
    // 2026-12-03：八厂商 + Custom = 9 行。
    assert_eq!(picker.row_count(), 9, "Esc backtracks to level 1");
    assert_eq!(
        picker.selected_index(),
        4,
        "Esc restores the row we entered from"
    );
}

/// 订阅档位可见性（2026-11-28）：Kimi Plus 档二级列表隐藏 Pro 门槛
/// 预设（k3.1-pro-highspeed，行 3 → 3 模型），Pro 档全量 4 个；Hy
/// 档（hy）只显示混元两条，通用（common）档全量 10 条；档位表未
/// 收录（DSH/旧 Host）不过滤。单一规则 hidden_by_plan_tier——删
/// picker 的 visible_presets_by_vendor 过滤此测试红。
#[test]
fn plus_tier_hides_the_pro_gated_preset_and_pro_restores_it() {
    let open_vendor = |tiers: &[(&'static str, String)], digit: char| {
        let mut picker = ModelPicker::new(&ModelConfig::default(), Vec::new(), tiers);
        assert!(matches!(
            picker.handle_key(picker_key(KeyCode::Char(digit))),
            PickerAction::Continue
        ));
        picker
    };
    let kimi = |tiers: &[(&'static str, String)]| open_vendor(tiers, '3');
    let hy = |tiers: &[(&'static str, String)]| open_vendor(tiers, '6');

    let plus = kimi(&[("Kimi Coding Plan", "plus".into())]);
    assert_eq!(plus.row_count(), 3, "Plus hides k3.1-pro-highspeed");
    let mut pro = kimi(&[("Kimi Coding Plan", "pro".into())]);
    assert_eq!(pro.row_count(), 4, "Pro sees the full Kimi family");
    // Pro 档数字快选 2 = k3.1-pro-highspeed（表中紧随旗舰）。
    let PickerAction::SelectPreset(preset) = pro.handle_key(picker_key(KeyCode::Char('2'))) else {
        panic!("expected SelectPreset");
    };
    assert_eq!(preset.id, "k3.1-pro-highspeed");
    let unknown = kimi(&[]);
    assert_eq!(unknown.row_count(), 4, "unknown tier does not filter");

    // Hy 套餐：hy 档仅混元两条；通用（common）档全量 11 条（混元 +
    // 第三方九模型——2026-12-09 令 M3 原位换 M4、新增 Step 5）。
    let hy_only = hy(&[("Hy Token Plan", "hy".into())]);
    assert_eq!(hy_only.row_count(), 2, "Hy plan shows the Hunyuan pair");
    let common = hy(&[("Hy Token Plan", "common".into())]);
    assert_eq!(common.row_count(), 11, "Common plan shows the full roster");
}

/// 编辑器 Preset 循环跳过当前档位不可见的预设（2026-11-28）：Plus
/// 档从 k3.1-pro 右循环直达 k3；Hy 档从 hy4 右循环直达 Custom（通用
/// 套餐预设全跳）；无档位信息走全量表。删 cycle_preset 的过滤此测
/// 试红。
#[test]
fn preset_cycle_skips_plan_gated_presets_on_plus() {
    let config = ModelConfig::default();
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let k3_pro = preset_by_id("k3.1-pro").expect("preset");
    let mut plus = ModelEditor::new_with_descriptors(
        &config,
        credentials.clone(),
        Vec::new(),
        &[("Kimi Coding Plan", "plus".into())],
    );
    plus.apply_preset_and_focus_key(k3_pro);
    select(&mut plus, RowKind::Preset);
    plus.handle_key(key(KeyCode::Right));
    assert_eq!(
        plus.preset.map(|preset| preset.id),
        Some("k3.2-flash"),
        "highspeed is skipped on Plus"
    );

    let mut no_tier =
        ModelEditor::new_with_descriptors(&config, credentials.clone(), Vec::new(), &[]);
    no_tier.apply_preset_and_focus_key(k3_pro);
    select(&mut no_tier, RowKind::Preset);
    no_tier.handle_key(key(KeyCode::Right));
    assert_eq!(
        no_tier.preset.map(|preset| preset.id),
        Some("k3.1-pro-highspeed")
    );

    // Hy 套餐（hy 档）：hy4 → hy4-flash（两条都在 Hy 名单）→ 跳过
    // 通用八预设直落下一厂商（2026-12-07 排位令后是 VA，再下一家 OC）。
    let hy4 = preset_by_id("hy4").expect("preset");
    let mut hy = ModelEditor::new_with_descriptors(
        &config,
        credentials,
        Vec::new(),
        &[("Hy Token Plan", "hy".into())],
    );
    hy.apply_preset_and_focus_key(hy4);
    select(&mut hy, RowKind::Preset);
    hy.handle_key(key(KeyCode::Right));
    assert_eq!(
        hy.preset.map(|preset| preset.id),
        Some("hy4-flash"),
        "the Hunyuan pair stays visible on the Hy tier"
    );
    hy.handle_key(key(KeyCode::Right));
    assert_eq!(
        hy.preset.map(|preset| preset.id),
        Some("va-doubao-seed-2.1-pro"),
        "common-plan presets are skipped on the Hy tier"
    );
    // VA 九预设（2026-12-09 追加 M4）之后是殿后的 OC 网关（无门槛）。
    for expected in [
        "va-doubao-seed-2.1-lite",
        "va-glm-5.3",
        "va-glm-5.3-flash",
        "va-deepseek-v4.1-flash",
        "va-deepseek-v4-pro",
        "va-kimi-k3.1-pro",
        "va-kimi-k3.2-flash",
        "va-minimax-m4",
        "opencode-deepseek-v4-pro",
    ] {
        hy.handle_key(key(KeyCode::Right));
        assert_eq!(hy.preset.map(|preset| preset.id), Some(expected));
    }
}

/// U1（INV-U1 原位返回）：Custom 档案列表 Esc 返回一级时，光标
/// 停在 Custom 行（进入档案列表前的位置）。删除 home_row → 红。
#[test]
fn custom_list_escape_restores_the_custom_row() {
    let profiles = vec![profile_summary("work"), profile_summary("personal")];
    let mut picker = ModelPicker::new(&ModelConfig::default(), profiles, &[]);
    // 2026-12-03：VA + MiniMax 接入后 Custom 行在索引 8（八厂商之后）。
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    picker.handle_key(picker_key(KeyCode::Enter)); // Custom 行 → 档案列表
    assert_eq!(picker.row_count(), 3);
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Esc)),
        PickerAction::Continue
    ));
    assert_eq!(picker.row_count(), 9, "Esc backtracks to level 1");
    assert_eq!(picker.selected_index(), 8, "Esc restores the Custom row");
}

/// U1（INV-U1 原位返回）：快照往返——从 Custom 档案列表进入编辑器
/// 后取消，重建的 picker 必须回到档案列表内原光标行（而非一级）。
/// 删除 restore_snapshot 恢复逻辑 → 红。
#[test]
fn snapshot_restore_roundtrips_level_and_cursor() {
    let profiles = vec![profile_summary("work"), profile_summary("personal")];
    let mut picker = ModelPicker::new(&ModelConfig::default(), profiles, &[]);
    // 2026-12-03：Custom 行在索引 8（八厂商 + Custom = 9 行）。
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    picker.handle_key(picker_key(KeyCode::Enter)); // Custom → 档案列表
    picker.handle_key(picker_key(KeyCode::Down)); // 光标落第二个档案
    let snapshot = picker.snapshot();

    // App 侧重建路径：新实例 + 快照恢复（编辑器取消时同款）。
    let mut restored = ModelPicker::new(
        &ModelConfig::default(),
        vec![profile_summary("work"), profile_summary("personal")],
        &[],
    );
    restored.restore_snapshot(snapshot);
    assert_eq!(restored.row_count(), 3, "back inside the custom list");
    assert_eq!(
        restored.selected_index(),
        1,
        "cursor back on the 2nd profile"
    );
}

/// U3（排序约定，用户反馈 2026-08-22）：枚举档位从小到大——缺省位
/// 在序中不抢首位，Off 殿后。回退为「缺省优先」旧序（32K/8K/128K
/// 或 10M/1M/50M）→ 红。
#[test]
fn profile_enum_choices_are_sorted_small_to_large() {
    assert!(
        CONTEXT_CHOICES.windows(2).all(|pair| pair[0] < pair[1]),
        "context choices ascend: {CONTEXT_CHOICES:?}"
    );
    assert!(
        OUTPUT_CHOICES.windows(2).all(|pair| pair[0] < pair[1]),
        "output choices ascend: {OUTPUT_CHOICES:?}"
    );
    let numeric: Vec<u64> = BUDGET_CHOICES
        .iter()
        .filter_map(|choice| choice.filter(|budget| *budget > 0))
        .collect();
    assert!(
        numeric.windows(2).all(|pair| pair[0] < pair[1]),
        "budget choices ascend: {numeric:?}"
    );
    // 特殊位殿后：off 是最后一个档；缺省位落 32K / 系统缺省。
    assert_eq!(BUDGET_CHOICES.last(), Some(&Some(0)), "off trails");
    assert_eq!(OUTPUT_CHOICES[OUTPUT_DEFAULT], 32 * 1024);
    assert_eq!(BUDGET_CHOICES[BUDGET_DEFAULT], None);
    let template = ModelEditor::new_profile_template(Vec::new());
    assert_eq!(template.output_choice, OUTPUT_DEFAULT);
    assert_eq!(template.budget_choice, BUDGET_DEFAULT);
}

#[test]
fn picker_digits_quick_select_models_and_custom() {
    let mut picker = new_picker();
    // 数字 2 直接进入第二个厂商（GLM Coding Plan）。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('2'))),
        PickerAction::Continue
    ));
    // GLM Coding Plan：5.4 / 5.3 / 5.3 Flash。
    assert_eq!(picker.row_count(), 3);
    // 数字 1 确认第一个模型（5.4）；5.3 / Flash 为 2 / 3。
    let PickerAction::SelectPreset(preset) = picker.handle_key(picker_key(KeyCode::Char('1')))
    else {
        panic!("expected SelectPreset");
    };
    assert_eq!(preset.id, "glm-5.4");

    // 一级数字 3 进入 Kimi Coding Plan（2026-11-28 厂商顺序调整后
    // 紧随 GLM；四模型）；2026-12-03 排位令后数字 4 进入 MiniMax M
    // Plan（两模型）、数字 5 进入 Qwen Token Plan（六模型）。
    let mut picker = new_picker();
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('3'))),
        PickerAction::Continue
    ));
    assert_eq!(picker.row_count(), 4);
    let PickerAction::SelectPreset(preset) = picker.handle_key(picker_key(KeyCode::Char('1')))
    else {
        panic!("expected SelectPreset");
    };
    assert_eq!(preset.id, "k3.1-pro");

    let mut picker = new_picker();
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('4'))),
        PickerAction::Continue
    ));
    // MiniMax M Plan 组：M4 / M3.1 Flash / DeepSeek-Flash（2026-12-16
    // 负责人令 +1）。
    assert_eq!(picker.row_count(), 3);
    let PickerAction::SelectPreset(preset) = picker.handle_key(picker_key(KeyCode::Char('1')))
    else {
        panic!("expected SelectPreset");
    };
    assert_eq!(preset.id, "minimax-m4");

    let mut picker = new_picker();
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('5'))),
        PickerAction::Continue
    ));
    assert_eq!(picker.row_count(), 6);
    let PickerAction::SelectPreset(preset) = picker.handle_key(picker_key(KeyCode::Char('1')))
    else {
        panic!("expected SelectPreset");
    };
    assert_eq!(preset.id, "qwen4-max");

    // B9：零档案时数字 9（第 9 行 Custom）直进新建页（2026-12-03
    // VA + MiniMax 接入后一级为八厂商 + Custom = 9 行）。
    let mut picker = new_picker();
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('9'))),
        PickerAction::OpenProfileEditor { edit: None }
    ));
}

// ---- B9：档案模板与 picker 三态（验收①②⑤⑦⑧）。

/// 验收⑦（防雷回归）：档案编辑器没有 Preset 循环行——覆写地雷在
/// 自定义入口不存在（INV-M5）。删除档案模式分支（行集回落预设
/// 形态）→ 本测试红。
#[test]
fn profile_editor_has_no_preset_row() {
    let editor = ModelEditor::new_profile_template(Vec::new());
    let labels: Vec<String> = editor.rows().into_iter().map(|(label, _)| label).collect();
    assert!(
        !labels.iter().any(|label| label == "Preset"),
        "the profile editor never shows the Preset cycle row: {labels:?}"
    );
    // Name/Model/Endpoint/ApiKey/Context/Output/Budget/Thinking/
    // Advanced/Save/Cancel = 11 行（U2：+Thinking 枚举行）。
    assert_eq!(editor.row_count(), 11);
}

/// 验收②（INV-M4）：只填四个必填文本即可保存——持久化值为保守
/// 缺省集（context 128K / output 32K / budget 无累计硬顶（None）/
/// request_path 与 auth 默认 / parallel on / protocol compatible）。
#[test]
fn profile_template_saves_with_only_required_fields_filled() {
    let mut editor = ModelEditor::new_profile_template(Vec::new());
    commit_popup_on(&mut editor, RowKind::Name, "work");
    commit_popup_on(&mut editor, RowKind::Model, "my-model");
    commit_popup_on(&mut editor, RowKind::Endpoint, "https://api.example.com/v1");
    commit_popup_on(&mut editor, RowKind::ApiKey, "sk-work");
    let EditorAction::SaveProfile(saved) =
        editor.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
    else {
        panic!("profile save action");
    };
    let ProfileSave {
        name,
        original_name,
        config,
        credentials,
    } = *saved;
    assert_eq!(name, "work");
    assert_eq!(original_name, None);
    assert_eq!(config.preset, None);
    assert_eq!(config.protocol, ModelProtocol::OpenAiCompatible);
    assert_eq!(config.model, "my-model");
    assert_eq!(config.endpoint, "https://api.example.com/v1");
    assert_eq!(config.request_path, "/chat/completions");
    assert_eq!(config.output_limit, Some(32 * 1024));
    assert_eq!(config.max_context_tokens, Some(128 * 1024));
    assert_eq!(config.run_token_budget, None, "no-cap default = None");
    assert!(config.parallel_tool_calls);
    assert_eq!(credentials.value(0), Some("sk-work"));
}

/// 验收②延伸：必填缺失（Name 空）拒绝保存并提示。
#[test]
fn profile_template_requires_a_name() {
    let mut editor = ModelEditor::new_profile_template(Vec::new());
    commit_popup_on(&mut editor, RowKind::Model, "my-model");
    commit_popup_on(&mut editor, RowKind::Endpoint, "https://api.example.com/v1");
    let EditorAction::Continue =
        editor.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
    else {
        panic!("missing name must not save");
    };
    // 行为契约（2026-10-26 文案不入 CI）：缺名保存被拒且给出错误提示；
    // 具体措辞（tui.profile_name_is_required）可自由调整。
    assert!(!editor.error_text().is_empty());
}

/// U2（INV-M6，负责人拍板 2026-08-22；后续改为默认最高档）：档案模板
/// 缺省思考档位 **Max**——与内置预设默认最高档口径对齐。删除模板
/// 缺省或 build() 的档位携带 → 红。
#[test]
fn profile_template_defaults_thinking_to_max() {
    let mut editor = ModelEditor::new_profile_template(Vec::new());
    assert_eq!(editor.thinking_level, Some(ThinkingLevel::Max));
    commit_popup_on(&mut editor, RowKind::Name, "work");
    commit_popup_on(&mut editor, RowKind::Model, "my-model");
    commit_popup_on(&mut editor, RowKind::Endpoint, "https://api.example.com/v1");
    let EditorAction::SaveProfile(saved) =
        editor.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
    else {
        panic!("profile save action");
    };
    assert_eq!(
        saved.config.thinking_level,
        Some(ThinkingLevel::Max),
        "the profile row carries the default highest thinking level"
    );
}

/// U2（INV-M6）：档位随档案往返——带入 Max 保存仍 Max；循环到
/// off 保存为 None（= 不注入 = 跟随厂商缺省）。删除 build() 档案
/// 分支的 thinking_level 携带 → 红。
#[test]
fn profile_thinking_enum_roundtrip_off_and_max() {
    // 真实档案形态（模板创建的保守缺省集）+ 思考档位 Max。
    let config = ModelConfig {
        model: "my-model".into(),
        endpoint: "https://api.example.com/v1".into(),
        max_context_tokens: Some(128 * 1024),
        output_limit: Some(32 * 1024),
        run_token_budget: None,
        thinking_level: Some(ThinkingLevel::Max),
        ..ModelConfig::default()
    };
    let mut editor = ModelEditor::for_profile(
        "work",
        &config,
        ProviderCredentials::for_protocol(config.protocol),
        Vec::new(),
    );
    let EditorAction::SaveProfile(saved) =
        editor.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
    else {
        panic!("profile save action");
    };
    assert_eq!(saved.config.thinking_level, Some(ThinkingLevel::Max));

    // Max 位 → 一步 = off（None）。循环序：Low → High → Max → Off。
    select(&mut editor, RowKind::Thinking);
    editor.handle_key(key(KeyCode::Right));
    assert_eq!(editor.thinking_level, None);
    let EditorAction::SaveProfile(saved) =
        editor.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
    else {
        panic!("profile save action");
    };
    assert_eq!(saved.config.thinking_level, None);
}

/// U2（INV-M6 × TUI-L01 定向豁免）：档案模式下行可见——改
/// Endpoint 不再静默清档位；手工提交 Extra Body 仍清（raw 参数是
/// 事实源，行显示 off 是可见反馈）。删除豁免 → 红。
#[test]
fn profile_extra_body_edit_clears_thinking_but_endpoint_edit_keeps_it() {
    let mut editor = ModelEditor::new_profile_template(Vec::new());
    assert_eq!(editor.thinking_level, Some(ThinkingLevel::Max));

    commit_popup_on(&mut editor, RowKind::Endpoint, "https://api.example.com/v1");
    assert_eq!(
        editor.thinking_level,
        Some(ThinkingLevel::Max),
        "editing the endpoint keeps the visible Thinking row"
    );

    commit_popup_on(
        &mut editor,
        RowKind::ExtraBody,
        "{\"reasoning_effort\": \"xhigh\"}",
    );
    assert_eq!(
        editor.thinking_level, None,
        "hand-written Extra Body wins; the visible row flips to off"
    );
}

/// 验收①⑧：零档案 → Custom Enter 直进新建页；≥1 档案 → 档案
/// 列表（档案行 + New… 底行）。
#[test]
fn custom_entry_three_states() {
    // 零档案：Enter 直进新建页（2026-12-03：Custom 行在索引 8——
    // VA + MiniMax 接入后一级为八厂商 + Custom = 9 行）。
    let mut picker = ModelPicker::new(&ModelConfig::default(), Vec::new(), &[]);
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Enter)),
        PickerAction::OpenProfileEditor { edit: None }
    ));

    // 一个档案：Custom 行 Enter → 列表（1 档案行 + New… = 2 行）。
    let profiles = vec![profile_summary("work")];
    let mut picker = ModelPicker::new(&ModelConfig::default(), profiles, &[]);
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Enter)),
        PickerAction::Continue
    ));
    assert_eq!(picker.row_count(), 2, "profile row + New…");

    // Enter 档案行 = 切换；New… 行 = 新建模板。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Enter)),
        PickerAction::SwitchProfile(name) if name == "work"
    ));
    let mut picker = ModelPicker::new(&ModelConfig::default(), vec![profile_summary("work")], &[]);
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    picker.handle_key(picker_key(KeyCode::Enter));
    picker.handle_key(picker_key(KeyCode::Down));
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Enter)),
        PickerAction::OpenProfileEditor { edit: None }
    ));

    // `e` = 编辑既有档案。
    let mut picker = ModelPicker::new(&ModelConfig::default(), vec![profile_summary("work")], &[]);
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    picker.handle_key(picker_key(KeyCode::Enter));
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('e'))),
        PickerAction::OpenProfileEditor { edit: Some(name) } if name == "work"
    ));
}

/// 验收⑤（picker 腿）：删除两步确认——首按 d 只布防、再按 d 执行、
/// 其余键取消；New… 行不可删。
#[test]
fn profile_delete_requires_double_confirmation() {
    let profiles = vec![profile_summary("work"), profile_summary("personal")];
    let mut picker = ModelPicker::new(&ModelConfig::default(), profiles, &[]);
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    picker.handle_key(picker_key(KeyCode::Enter));

    // 首按 d：布防，不执行。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('d'))),
        PickerAction::Continue
    ));
    // 非 d 键取消布防（选择不移动——取消键被确认态吞掉）。
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Down)),
        PickerAction::Continue
    ));
    // 重新布防 → 第二次 d 执行删除当前行档案。
    picker.handle_key(picker_key(KeyCode::Char('d')));
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('d'))),
        PickerAction::DeleteProfile(name) if name == "work"
    ));

    // New… 行按 d 无操作。
    let mut picker = ModelPicker::new(&ModelConfig::default(), vec![profile_summary("work")], &[]);
    for _ in 0..8 {
        picker.handle_key(picker_key(KeyCode::Down));
    }
    picker.handle_key(picker_key(KeyCode::Enter));
    picker.handle_key(picker_key(KeyCode::Down));
    assert!(matches!(
        picker.handle_key(picker_key(KeyCode::Char('d'))),
        PickerAction::Continue
    ));
}

/// 档位接入（2026-08-23）判别：dsh picker 二级在模型行上
/// Shift+Tab 循环宿主 efforts 表——从当前档位的下一档起步、回绕，
/// pending 只属于高亮行（换行/退级即弃），Enter 随行提交；数字快选
/// 他行不带档位；无档位模型不可循环。删掉循环/pending 即红。
#[test]
fn dsh_picker_cycles_efforts_and_carries_them_on_enter() {
    let data = dsh_model_data_from(
        &serde_json::json!({
            "groups": [{"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "deepseek-chat", "name": "DeepSeek Chat",
                 "reasoning": {"efforts": [
                     {"id": "off", "name": "Off"},
                     {"id": "low", "name": "Low"},
                     {"id": "high", "name": "High"},
                     {"id": "max", "name": "Max"}
                 ]}},
                {"id": "deepseek-coder", "name": "DeepSeek Coder"}
            ]}],
            "failures": [],
            "default": {"provider": "deepseek", "model": "deepseek-coder"}
        }),
        Some(&serde_json::json!({
            "provider": "deepseek", "model": "deepseek-chat", "reasoningEffort": "low"
        })),
    )
    .expect("catalog parses");
    assert_eq!(data.current_effort.as_deref(), Some("low"));
    let mut picker = ModelPicker::new_dsh(data);
    // 进第一组二级。
    picker.handle_key(picker_key(KeyCode::Enter));
    // 当前档位 low → 首个 Shift+Tab 到 high；再按到 max、回绕 off
    //（Enter 确认携带 pending；单元里 picker 不被关闭，连续验证）。
    picker.handle_key(picker_key(KeyCode::BackTab));
    for expected in ["high", "max", "off"] {
        match picker.handle_key(picker_key(KeyCode::Enter)) {
            PickerAction::SelectDshModel { effort, .. } => {
                assert_eq!(effort.as_deref(), Some(expected));
            }
            other => panic!("enter confirms with the pending effort: {other:?}"),
        }
        picker.handle_key(picker_key(KeyCode::BackTab));
    }
    // 数字快选他行（deepseek-coder，无档位）：不带档位。
    let data = dsh_model_data_from(
        &serde_json::json!({
            "groups": [{"id": "deepseek", "name": "DeepSeek", "models": [
                {"id": "deepseek-chat", "name": "DeepSeek Chat",
                 "reasoning": {"efforts": [{"id": "low", "name": "Low"}]}},
                {"id": "deepseek-coder", "name": "DeepSeek Coder"}
            ]}],
            "default": {"provider": "deepseek", "model": "deepseek-chat"}
        }),
        None,
    )
    .expect("catalog parses");
    assert!(
        data.current.is_none(),
        "the deployment default is not the session selection"
    );
    let mut picker = ModelPicker::new_dsh(data);
    picker.handle_key(picker_key(KeyCode::Enter));
    picker.handle_key(picker_key(KeyCode::BackTab));
    match picker.handle_key(picker_key(KeyCode::Char('2'))) {
        PickerAction::SelectDshModel { model, effort, .. } => {
            assert_eq!(model, "deepseek-coder");
            assert_eq!(
                effort, None,
                "digit quick-pick of another row carries no effort"
            );
        }
        other => panic!("digit activates the model row: {other:?}"),
    }
}

#[test]
fn editor_prefills_preset_and_focuses_the_api_key_row() {
    let config = ModelConfig::default();
    let credentials = ProviderCredentials::for_protocol(config.protocol);
    let mut editor = ModelEditor::new_with_descriptors(&config, credentials, Vec::new(), &[]);
    editor.credentials.set_value(0, "old-vendor-key".into());

    let preset = preset_by_id("glm-5.3").expect("preset");
    editor.apply_preset_and_focus_key(preset);

    // 预设参数就位，旧厂商密钥被清空，焦点落在 API Key 行。
    assert_eq!(editor.model, "glm-5.3");
    assert_eq!(editor.credentials.value(0), Some(""));
    assert_eq!(editor.visible_rows()[editor.selected], RowKind::ApiKey);
}

#[test]
fn retained_validation_error_rerenders_without_retrying_or_changing_model_input() {
    use clat_core::client_ports::presentation::{Locale, LocaleContext};
    let mut editor = editor();
    editor.model.clear();
    assert!(matches!(editor.save_action(), EditorAction::Continue));
    let raw = editor.error.as_ref().unwrap().raw.clone();
    for locale in [Locale::Simplified, Locale::Traditional, Locale::English] {
        editor.locale = LocaleContext::new(locale);
        let shown = editor.error_text();
        assert!(!shown.contains("[missing translation]"));
        assert_eq!(shown == raw, locale == Locale::English);
        assert!(editor.model.is_empty());
        assert!(editor.credentials.value(0).unwrap_or_default().is_empty());
    }
}

#[test]
fn model_family_row_cycles_and_persists_in_profile_and_custom_editor() {
    let mut editor = ModelEditor::new_profile_template(Vec::new());
    commit_popup_on(&mut editor, RowKind::Name, "custom-ds");
    commit_popup_on(&mut editor, RowKind::Model, "private-vllm-ds");
    commit_popup_on(
        &mut editor,
        RowKind::Endpoint,
        "https://vllm.example.invalid/v1",
    );
    select(&mut editor, RowKind::Advanced);
    editor.handle_key(key(KeyCode::Enter));
    select(&mut editor, RowKind::ModelFamily);
    editor.handle_key(key(KeyCode::Right));
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.model_family, Some(ModelFamily::DeepSeek));

    editor.handle_key(key(KeyCode::Enter));
    let (built, _) = editor.build().unwrap();
    assert_eq!(built.model_family, None);
}
