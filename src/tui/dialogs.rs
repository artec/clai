use super::*;
use clat_core::client_ports::host::HostClient;
use serde_json::Value;

pub(super) struct PendingPermission {
    pub(super) request: PermissionRequest,
    pub(super) decision_tx: Sender<PermissionDecision>,
    pub(super) argument_scroll: usize,
    pub(super) argument_page_size: usize,
    pub(super) argument_line_count: usize,
    /// 从首行起连续进入过视口的行数；跳到 End 不会跨过未审阅区。
    pub(super) reviewed_through: usize,
    /// 只有参数最后一页实际进入过视口，才允许批准。
    pub(super) reviewed_to_end: bool,
    /// Native Host 审批 RPC 标识（用于多审批排队去重与远端解决摘除）。
    pub(super) rpc_id: Option<String>,
    /// `Ctrl+F` 切换底部 Inline Dock（false）与全屏居中审阅（true，TUI-OC-07）。
    pub(super) fullscreen: bool,
    /// 是否支持按 `r` 输入自定义拒绝理由（Standalone/Host 为 true，DSH 为 false）。
    pub(super) allow_reject_reason: bool,
    /// 拒绝纠偏理由输入缓冲（`Some` 表示正处于理由输入态）。
    pub(super) reject_input: Option<InputBuffer>,
    /// 上次渲染参数区使用的折行宽度；布局或终端宽度变化时重置审阅进度，防止旧行数误解锁。
    pub(super) review_width: Option<usize>,
}

impl PendingPermission {
    pub(super) fn can_allow(&self) -> bool {
        self.reviewed_to_end && self.argument_page_size > 0
    }
}

/// ask-user 对话框状态：选项模式（`custom = None`，selection 游标含
/// 末尾的"自定义输入"行）或自定义输入模式（`custom = Some`）。无选项时
/// 直接进入输入模式；Esc 拒绝（Declined → isError 结果，run 继续）。
pub(super) struct PendingAskUser {
    pub(super) question: crate::interaction::AskQuestion,
    pub(super) answer_tx: AskDialogSender,
    pub(super) checked: Option<std::collections::BTreeSet<usize>>,
    pub(super) selection: usize,
    pub(super) custom: Option<InputBuffer>,
    pub(super) plan_review: Option<super::plan_review::PlanReview>,
    /// 内容区顶部滚动行；`follow_selection` 为真时渲染自动将当前选中项保持在视口内。
    pub(super) scroll: usize,
    pub(super) follow_selection: bool,
    pub(super) selected_line: Option<usize>,
    /// `Ctrl+F` 切换底部 Inline Dock 与居中大框，便于阅读长题干或长说明。
    pub(super) fullscreen: bool,
    pub(super) max_scroll: usize,
    pub(super) page_size: usize,
}

pub(super) enum AskDialogAnswer {
    Single(crate::interaction::AskAnswer),
    Multiple {
        selected: Vec<String>,
        custom: Option<String>,
    },
}

pub(super) enum AskDialogSender {
    Local(Sender<crate::interaction::AskAnswer>),
    Dsh(Sender<AskDialogAnswer>),
}

impl AskDialogSender {
    pub(super) fn send(&self, answer: AskDialogAnswer) -> bool {
        match (self, answer) {
            (Self::Dsh(sender), answer) => sender.send(answer).is_ok(),
            (Self::Local(sender), AskDialogAnswer::Single(answer)) => sender.send(answer).is_ok(),
            (Self::Local(_), AskDialogAnswer::Multiple { .. }) => false,
        }
    }
}

impl PendingAskUser {
    pub(super) fn multiple_answer(&self, custom: Option<String>) -> Option<AskDialogAnswer> {
        let selected = self
            .checked
            .as_ref()?
            .iter()
            .map(|&index| self.question.options[index].label.clone())
            .collect();
        Some(AskDialogAnswer::Multiple { selected, custom })
    }
}

/// 信息弹窗（/help、/mcp）的种类。两类共用滚动/翻页/绘制骨架；键位
/// 差异只有 /mcp 多一个 `r` 刷新。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InfoDialogKind {
    Help,
    Mcp,
    Context,
    Skills,
    Memory,
    Goal,
    SubagentStatus,
    Remote,
}

pub(super) enum ContentView {
    Remote {
        title: &'static str,
        text: clat_core::client_ports::presentation::PresentedText,
    },
    Host {
        title: &'static str,
        value: Box<Value>,
    },
    Memory(crate::application::MemoryOverviewDto),
    Goal(Box<crate::application::GoalViewDto>),
    SubagentStatus(crate::application::SubagentStatusDto),
    Notices,
}

impl ContentView {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Remote { title, .. } | Self::Host { title, .. } => title,
            Self::Memory(_) => "/local-memory",
            Self::Goal(_) => "/goal",
            Self::SubagentStatus(_) => "/sub",
            Self::Notices => "/licenses",
        }
    }

    pub(super) fn lines(&self, width: usize, locale: LocaleContext) -> Vec<Line<'static>> {
        let text = match self {
            Self::Remote { text, .. } => text.render(locale),
            Self::Host { value, .. } => {
                HostClient::info_dialog_text_localized(value, locale).unwrap_or_else(|e| e)
            }
            Self::Memory(view) => view.localized_text(locale),
            Self::Goal(view) => view.localized_text(locale),
            Self::SubagentStatus(view) => view.localized_text(locale),
            // The notice dialog pages the embedded text itself.
            Self::Notices => String::new(),
        };
        text.lines()
            .enumerate()
            .flat_map(|(index, line)| {
                let style = if index == 0 {
                    theme::style(theme::Role::Bold)
                } else {
                    Style::default()
                };
                wrap_text(line, width)
                    .into_iter()
                    .map(move |text| Line::from(Span::styled(text, style)))
            })
            .collect()
    }
}

/// 打开中的信息弹窗：种类 + 当前滚动位（绘制期钳制在
/// `App::info_scroll_max`）。
pub(super) struct InfoDialog {
    pub(super) kind: InfoDialogKind,
    pub(super) offset: usize,
}

impl InfoDialog {
    pub(super) fn new(kind: InfoDialogKind) -> Self {
        Self { kind, offset: 0 }
    }
}

/// `/rename` 弹框：内嵌完整 `InputBuffer`（真实光标编辑，比 model
/// editor 的追加式 `EditPopup` 强一档），预填当前标题。Enter 提交
/// （空文本 flash 拒绝、不关框）、Esc 取消。门槛（2026-08-19 放宽）：
/// 有活动会话即可——不再要求 LLM 已起名。
pub(super) struct RenameDialog {
    pub(super) buffer: InputBuffer,
}

impl RenameDialog {
    pub(super) fn new(prefill: &str) -> Self {
        let mut buffer = InputBuffer::new(Vec::new());
        buffer.insert_str(prefill);
        Self { buffer }
    }
}

/// /help 弹窗内容：命令、Composer、键位三节，逐条 `命令 — 说明`，按
/// 弹窗内宽折行（wrap_text）。节标题 Bold，条目默认色。命令节从
/// `core.commands` 目录派生（INV-C4：`ShowHelp` 载荷，INV-SC-1 折叠序）；
/// Composer 节与键位节保持前端本地（INV-SC-3：附件草稿是 TUI 状态，
/// 不进 core `CommandRegistry`——命令真实存在于 attachments.rs 的
/// 本地拦截，不列死条目）。Composer 条目主名在前、别名随后（CP-2
/// A5/A6）；键位节按任务域四组排布（CP-2 A4：输入与提交 /
/// 运行控制 / 浏览与显示 / 选择与复制，组序即行序——与命令节七组
/// 的"组序即序"设计语言统一），Ctrl+V 归位 Keys 节；Think 披露新增
/// Ctrl+R 后为十二行；2026-09-16 增加 Alt+S 手动建议入口。
pub(super) fn help_dialog_lines(
    width: usize,
    commands: &[CommandInfo],
    locale: LocaleContext,
    dsh: bool,
    bindings: &keymap::Bindings,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (title, entries) in [
        (
            locale.text("tui.commands"),
            command_help_entries(commands, locale, dsh),
        ),
        (locale.text("tui.composer"), composer_help_entries(locale)),
        (locale.text("tui.keys"), help_key_entries(locale, bindings)),
    ] {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            title,
            theme::style(theme::Role::Bold),
        )));
        for entry in entries {
            lines.extend(wrap_text(&entry, width).into_iter().map(Line::from));
        }
    }
    lines
}

fn help_key_entries(locale: LocaleContext, bindings: &keymap::Bindings) -> Vec<String> {
    // CP-2 A4（2026-09-02 负责人拍板的权威顺序表）：行 1-4 输入与提交，
    // 5-6 运行控制，7-9 浏览与显示，10-12 选择与复制。
    let keys: &[(&str, &str)] = &[
        ("Enter", locale.text("tui.key_submit")),
        (
            "Shift+Enter, Alt+Enter, Ctrl+J",
            locale.text("tui.key_newline"),
        ),
        ("Ctrl+V", locale.text("tui.key_paste")),
        ("Ctrl+Shift+L", locale.text("tui.language_keys")),
        ("Up / Down", locale.text("tui.key_history")),
        ("Esc", locale.text("tui.key_cancel")),
        ("Shift+Tab", locale.text("tui.key_think")),
        (
            locale.text("tui.scroll_shortcut"),
            locale.text("tui.key_scroll"),
        ),
        (
            locale.text("tui.drag_shortcut"),
            locale.text("tui.key_drag"),
        ),
        ("Ctrl+C", locale.text("tui.key_quit")),
        (
            locale.text("tui.shift_drag_shortcut"),
            locale.text("tui.key_terminal"),
        ),
    ];
    keys.iter()
        .map(|(name, description)| format!("  {name} — {description}"))
        .chain(
            [
                (keymap::Action::Resume, "tui.shortcut_resume"),
                (keymap::Action::NewSession, "tui.shortcut_new"),
                (keymap::Action::Stash, "tui.shortcut_stash"),
                (keymap::Action::Suggestion, "tui.key_suggest"),
                (keymap::Action::Help, "tui.shortcuts_help"),
                (keymap::Action::ToolCards, "tui.key_cards"),
                (keymap::Action::Reasoning, "tui.key_details"),
            ]
            .into_iter()
            .flat_map(|(action, description)| {
                bindings.keys(action).iter().map(move |binding| {
                    format!("  {} — {}", binding.label(), locale.text(description))
                })
            }),
        )
        .collect()
}

fn composer_help_entries(locale: LocaleContext) -> Vec<String> {
    let composer: &[(&str, &str)] = &[
        ("/attach PATH…", locale.text("tui.attach_help")),
        ("/pi, /paste-image", locale.text("tui.paste_help")),
        ("/ac, /attach-clear", locale.text("tui.clear_help")),
        ("/plan", locale.text("tui.plan_help")),
        ("/goal", locale.text("tui.goal_help")),
        ("/resume", locale.text("tui.resume_help")),
        (
            "/share-session [N]",
            locale.text("input.share_command_hint"),
        ),
    ];
    composer
        .iter()
        .map(|(name, description)| format!("  {name} — {description}"))
        .collect()
}

/// 命令节的折行前条目：`  /name, /alias — description`（主名+别名全部
/// 展示——目录派生后别名不再藏在分发器里）。
fn command_help_entries(commands: &[CommandInfo], locale: LocaleContext, dsh: bool) -> Vec<String> {
    commands
        .iter()
        .chain(clat_core::client_ports::presentation::client_commands().iter())
        .map(|info| {
            let mut names = format!("/{}", info.name);
            for alias in &info.aliases {
                names.push_str(&format!(", /{alias}"));
            }
            format!(
                "  {names} — {}",
                if dsh && info.name != "language" && info.name != "licenses" {
                    Some(UiMessage::new(&format!("tui.dsh_command_{}", info.name)))
                } else {
                    clat_core::client_ports::presentation::command_presentation(
                        &info.name,
                        &info.description,
                    )
                }
                .map(|m| locale.render(&m))
                .unwrap_or_else(|| info.description.clone())
            )
        })
        .collect()
}

/// /mcp 弹窗内容行。结构：概览行（`connected/configured`）→ 空行 →
/// 每服务器一行 `● name  transport · protocol · v版本 · N tools`
///（名称默认色，其余 dim；这些字段短，保持单行不折）→ 空行 →
/// `Failures` 节（失败消息按内宽折行，dim——含挂载失败时的 stderr
/// 尾部，是排查的主要正文）。
pub(super) fn mcp_dialog_lines(
    view: &McpStatusDto,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    // connecting（后台启动中的 server）非零时追加以 "· N connecting"
    // 段——启动落定前 /mcp 是三态视图（INV-M4）。
    let overview = if view.connecting > 0 {
        locale.render(
            &UiMessage::new("tui.message_mcp_servers_value_value_connected_value_connecting")
                .arg("value1", (view.connected).to_string())
                .arg("value2", (view.configured).to_string())
                .arg("value3", (view.connecting).to_string()),
        )
    } else {
        locale.render(
            &UiMessage::new("tui.message_mcp_servers_value_value_connected")
                .arg("value1", (view.connected).to_string())
                .arg("value2", (view.configured).to_string()),
        )
    };
    let mut lines = vec![Line::from(vec![Span::styled(
        overview,
        theme::style(theme::Role::Bold),
    )])];
    if !view.servers.is_empty() {
        lines.push(Line::from(""));
        for server in &view.servers {
            let tools = match server.tools {
                1 => "1 tool".to_owned(),
                count => locale.render(
                    &UiMessage::new("tui.message_value_tools").arg("count", (count).to_string()),
                ),
            };
            lines.push(Line::from(vec![
                Span::raw("● "),
                Span::raw(server.name.clone()),
                Span::styled(
                    format!(
                        "  {} · {} · v{} · {}",
                        server.transport, server.protocol_version, server.server_version, tools
                    ),
                    theme::style(theme::Role::Dim),
                ),
            ]));
        }
    }
    if !view.failures.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            locale.text("tui.failures"),
            theme::style(theme::Role::Bold),
        )));
        for failure in &view.failures {
            for wrapped in wrap_text(&format!("  {failure}"), width) {
                lines.push(Line::from(Span::styled(
                    wrapped,
                    theme::style(theme::Role::Dim),
                )));
            }
        }
    }
    lines
}

pub(super) fn context_dialog_lines(
    view: &ContextEstimateSnapshot,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        locale.render(
            &UiMessage::new("tui.message_context_estimate_value")
                .arg("value1", (view.unit).to_string()),
        ),
        theme::style(theme::Role::Bold),
    ))];
    let rows = context_rows(view, locale);
    lines.push(Line::from(""));
    for (label, value) in rows {
        lines.push(Line::from(vec![
            Span::raw(format!("{label}: ")),
            Span::styled(value.to_string(), theme::style(theme::Role::Dim)),
        ]));
    }
    lines.push(Line::from(vec![
        Span::raw(locale.text("tui.visual_safety_label")),
        Span::styled(
            format!("{}.0x", view.image_token_safety_factor),
            theme::style(theme::Role::Dim),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::raw(locale.text("tui.memory_injection_label")),
        Span::styled(
            locale.render(
                &UiMessage::new("tui.bytes_ratio")
                    .arg("value", view.memory_estimate)
                    .arg("budget", view.memory_budget_bytes),
            ),
            theme::style(theme::Role::Dim),
        ),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        locale.render(
            &UiMessage::new("tui.message_estimator_value")
                .arg("value1", (view.estimator).to_string()),
        ),
        theme::style(theme::Role::Faint),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        locale.text("tui.tools"),
        theme::style(theme::Role::Bold),
    )));
    for wrapped in wrap_text(&format!("  {}", view.tool_names.join(", ")), width) {
        lines.push(Line::from(wrapped));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        locale.text("tui.skills"),
        theme::style(theme::Role::Bold),
    )));
    for wrapped in wrap_text(&format!("  {}", view.skill_names.join(", ")), width) {
        lines.push(Line::from(wrapped));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        locale.text("tui.skill_diagnostics"),
        theme::style(theme::Role::Bold),
    )));
    if view.skill_diagnostics.is_empty() {
        lines.push(Line::from(Span::styled(
            "  none",
            theme::style(theme::Role::Dim),
        )));
    } else {
        for diagnostic in &view.skill_diagnostics {
            let name = diagnostic.name.as_deref().unwrap_or("-");
            let text = format!(
                "  {} / {} / {}: {}",
                diagnostic.source, name, diagnostic.kind, diagnostic.message
            );
            for wrapped in wrap_text(&text, width) {
                lines.push(Line::from(Span::styled(
                    wrapped,
                    theme::style(theme::Role::Dim),
                )));
            }
        }
    }
    lines
}

/// /skill 弹窗内容行（SC-2）：概览行 → 每技能一行
/// `● name  source · [requires-execution] — description`（描述按内宽折
/// 行）→ `Diagnostics` 节（发现诊断，dim——同 /context 的呈现纪律）。
pub(super) fn skills_dialog_lines(
    view: &SkillsOverviewDto,
    width: usize,
    locale: LocaleContext,
) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        locale.render(
            &UiMessage::new("tui.message_skills_value")
                .arg("value1", (view.entries.len()).to_string()),
        ),
        theme::style(theme::Role::Bold),
    ))];
    if !view.entries.is_empty() {
        lines.push(Line::from(""));
    }
    for entry in &view.entries {
        let mut meta =
            locale.render(&UiMessage::new("tui.skill_layer").arg("source", entry.source.clone()));
        if entry.requires_execution {
            meta.push_str(locale.text("tui.skill_execution"));
        }
        lines.push(Line::from(vec![
            Span::raw("● "),
            Span::raw(entry.name.clone()),
            Span::styled(format!("  {meta}"), theme::style(theme::Role::Dim)),
        ]));
        for wrapped in wrap_text(&format!("  {}", entry.description), width) {
            lines.push(Line::from(Span::styled(
                wrapped,
                theme::style(theme::Role::Dim),
            )));
        }
    }
    if !view.diagnostics.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            locale.text("tui.diagnostics"),
            theme::style(theme::Role::Bold),
        )));
        for diagnostic in &view.diagnostics {
            let name = diagnostic.name.as_deref().unwrap_or("-");
            let text = format!(
                "  {} / {} / {}: {}",
                diagnostic.source, name, diagnostic.kind, diagnostic.message
            );
            for wrapped in wrap_text(&text, width) {
                lines.push(Line::from(Span::styled(
                    wrapped,
                    theme::style(theme::Role::Dim),
                )));
            }
        }
    }
    lines
}

pub(super) fn render_trust_dialog(
    frame: &mut Frame,
    area: Rect,
    root: &Path,
    locale: LocaleContext,
    offset: usize,
) -> usize {
    let size = DialogSize::Small;
    let width = size.inner_width(area).max(1);
    let mut lines = Vec::new();
    for text in [
        locale.text("tui.trust_this_project"),
        locale.text("tui.clat_reads_and_modifies_files_and_runs_tools_inside"),
        &root.display().to_string(),
        locale.text("tui.trusting_is_remembered_per_directory_review_the_project_e_g_its"),
        locale.text("tui.readme_and_configs_before_granting_an_agent_access_to_it"),
    ] {
        lines.extend(wrap_text(text, width).into_iter().map(Line::from));
    }
    let controls = locale.text("tui.enter_y_trust_this_project_esc_n_exit_clat");
    let mut footer = wrap_text(controls, width);
    let provisional = size.layout(area, 0, lines.len(), footer.len());
    if lines.len() > usize::from(provisional.body.height) {
        footer = wrap_text(locale.text("tui.trust_scroll_controls"), width);
    }
    let layout = size.layout(area, 0, lines.len(), footer.len());
    let visible = usize::from(layout.body.height);
    let max = lines.len().saturating_sub(visible);
    popup::paint_panel(frame, layout.outer, locale.text("tui.trust_title"));
    let page: Vec<_> = lines
        .into_iter()
        .skip(offset.min(max))
        .take(visible)
        .collect();
    frame.render_widget(Paragraph::new(page), layout.body);
    let footer: Vec<_> = footer.iter().map(|line| shortcut_footer(line)).collect();
    frame.render_widget(Paragraph::new(footer), layout.footer);
    max
}

fn context_rows(
    view: &ContextEstimateSnapshot,
    locale: LocaleContext,
) -> [(&'static str, u64); 18] {
    [
        (locale.text("web.base_prompt"), view.base_prompt_estimate),
        (
            locale.text("web.project_instructions"),
            view.project_instructions_estimate,
        ),
        (
            locale.text("context.runtime_context"),
            view.runtime_context_estimate,
        ),
        (locale.text("web.plan_policy"), view.plan_policy_estimate),
        (
            locale.text("web.skill_catalog"),
            view.skill_catalog_estimate,
        ),
        (
            locale.text("tui.invoked_skill"),
            view.invoked_skill_estimate,
        ),
        (
            locale.text("context.task_policy"),
            view.task_policy_estimate,
        ),
        (locale.text("web.goal_policy"), view.goal_policy_estimate),
        (locale.text("web.tool_schemas"), view.tool_schemas_estimate),
        (
            locale.text("web.history_compaction_view"),
            view.history_estimate,
        ),
        (locale.text("tui.images"), view.image_count),
        (
            locale.text("tui.images_before_projection"),
            view.image_original_count,
        ),
        (
            locale.text("tui.older_images_omitted"),
            view.image_offloaded_count,
        ),
        (locale.text("tui.image_bytes"), view.image_bytes),
        (
            locale.text("web.visual_token_estimate"),
            view.image_token_estimate,
        ),
        (
            locale.text("web.output_reserve"),
            view.output_reserve_estimate,
        ),
        (locale.text("web.input_estimate"), view.input_estimate),
        (locale.text("web.total_estimate"), view.total_estimate),
    ]
}
