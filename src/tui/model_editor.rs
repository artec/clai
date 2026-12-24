use super::popup::{
    DialogSections, DialogSize, dialog_sections, paint_dialog, selected_window_start,
};
use crate::presets::{MODEL_PRESETS, ModelPreset, preset_by_id, preset_vendors, presets_by_vendor};
use crate::{
    ImageRequestPolicy, ModelCapabilities, ModelConfig, ModelFamily, ModelProtocol,
    ProviderCredentials, ProviderDescriptor, ThinkingLevel,
};
use clat_core::client_ports::presentation::{LocaleContext, PresentedText, UiMessage};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) enum EditorAction {
    Continue,
    Save(Box<(ModelConfig, ProviderCredentials)>),
    /// B9：档案模式保存——携档案名与原名（改名 = 存新删旧）。
    SaveProfile(Box<ProfileSave>),
    SaveRemoteProfile(Value),
    SaveRemotePreset(Value),
    Cancel,
}

/// B9 档案保存载荷（INV-M1/M3）。
pub(crate) struct ProfileSave {
    pub name: String,
    /// 编辑既有档案时的原名；None = 新建。改名 = 存新名 + 删旧名。
    pub original_name: Option<String>,
    pub config: ModelConfig,
    pub credentials: ProviderCredentials,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RowKind {
    Name,
    Preset,
    Model,
    Endpoint,
    ApiKey,
    Advanced,
    Protocol,
    ModelFamily,
    RequestPath,
    AuthHeader,
    AuthPrefix,
    ExtraHeaders,
    ExtraBody,
    OutputLimit,
    ContextWindow,
    SpendBudget,
    /// U2（INV-M6）：档案编辑器的思考档位枚举行（Low/High/Max/Off）。
    /// 仅档案模式可见；预设态维持 Shift+Tab 一等字段路径（INV-E）。
    Thinking,
    Temperature,
    Parallel,
    Save,
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EditTarget {
    Name,
    Model,
    Endpoint,
    ApiKey,
    RequestPath,
    AuthHeader,
    AuthPrefix,
    ExtraHeaders,
    ExtraBody,
    OutputLimit,
    ContextWindow,
    SpendBudget,
    Temperature,
}

struct EditPopup {
    target: EditTarget,
    buffer: String,
}

/// B9 档案编辑上下文：None = 现状预设编辑器（Preset 循环行保留）；
/// Some = 自定义档案模板（INV-M5：无 Preset 行；INV-M4：数值参数以
/// 枚举呈现，自由输入仅经 Custom… 位）。
struct ProfileContext {
    /// 编辑既有档案的原名；None = 新建（空白保守模板）。
    original_name: Option<String>,
    name: String,
}

fn clear_only<T>(value: crate::Override<T>) -> crate::Override<T> {
    if matches!(value, crate::Override::Clear) {
        crate::Override::Clear
    } else {
        crate::Override::Inherit
    }
}

fn clear_only_overrides(overrides: crate::ModelOverrides) -> crate::ModelOverrides {
    crate::ModelOverrides {
        output_limit: clear_only(overrides.output_limit),
        temperature: clear_only(overrides.temperature),
        parallel_tool_calls: clear_only(overrides.parallel_tool_calls),
        thinking_level: clear_only(overrides.thinking_level),
        max_context_tokens: clear_only(overrides.max_context_tokens),
    }
}

fn override_or_clear<T>(
    clear_marker: crate::Override<T>,
    derived: crate::Override<T>,
) -> crate::Override<T> {
    if matches!(clear_marker, crate::Override::Clear) {
        crate::Override::Clear
    } else {
        derived
    }
}

/// 枚举档位（INV-M4）。usize::MAX = Custom… 位（自由数字输入）。
/// 排序约定（用户反馈 2026-08-22）：数值从小到大；缺省位在序中不抢
/// 首位；Off/Custom… 等特殊位殿后。
const CONTEXT_CHOICES: [u32; 3] = [128 * 1024, 256 * 1024, 1024 * 1024];
const OUTPUT_CHOICES: [u32; 3] = [8 * 1024, 32 * 1024, 128 * 1024];
/// None = 无累计硬顶（BUDGET-1 缺省，2026-10-15 裁定）；Some 值即
/// run_token_budget；Some(0) = 显式 off（与缺省等效，但保留用户意图）。
const BUDGET_CHOICES: [Option<u64>; 4] = [Some(1_000_000), None, Some(50_000_000), Some(0)];
/// 各枚举的缺省位（模板缺省，见 new_profile_template）。
const OUTPUT_DEFAULT: usize = 1;
const BUDGET_DEFAULT: usize = 1;
const CHOICE_CUSTOM: usize = usize::MAX;

pub(crate) struct ModelEditor {
    pub(crate) locale: clat_core::client_ports::presentation::LocaleContext,
    /// 订阅档位表（厂商词 → 档位原词；2026-11-28）：Preset 循环跳过
    /// 当前档位不可见的预设（单一规则
    /// [`ModelPreset::hidden_by_plan_tier`]，与 Host 视图/picker 同
    /// 源）。缺省厂商（DSH / 旧 Host / 其余厂商）不过滤。
    plan_tiers: Vec<(&'static str, String)>,
    remote: bool,
    remote_key_edited: bool,
    remote_family_edited: bool,
    remote_limits: bool,
    remote_tuning: Option<Value>,
    remote_auth: Option<Value>,
    remote_headers: Option<bool>,
    remote_body: Option<bool>,
    remote_revision: u64,
    protocol: ModelProtocol,
    model: String,
    endpoint: String,
    request_path: String,
    auth_header: String,
    auth_prefix: String,
    extra_headers: String,
    extra_body: String,
    output_limit: String,
    temperature: String,
    /// 编辑缓冲（字符串）；保存时解析为 Option<u32>。CB1-14：自动压缩
    /// 的配置入口。
    context_window: String,
    spend_budget: String,
    /// INV-E：编辑器不提供思考档位行（Shift+Tab 是唯一 UI），但保存
    /// 必须原样带回用户已选档位；切换预设时归位 `None`（新模型跟随
    /// 预设默认）。
    thinking_level: Option<ThinkingLevel>,
    /// INV-MM2-1：能力快照与图片策略不设编辑行（W2 的 text/image/auto
    /// 选择 UI 归下一切片）——跟随来源配置原样带回；选预设时随
    /// preset-managed 默认切换（model_state 加载时 apply 再 stamp，
    /// 这里带回只为 custom 配置不失持久值）。
    model_family: Option<ModelFamily>,
    capabilities: ModelCapabilities,
    image_policy: ImageRequestPolicy,
    compaction: crate::CompactionOverrides,
    retry_max_attempts: Option<usize>,
    parallel_tool_calls: bool,
    /// W2b tombstones are UI state in their own right. Buffers continue to
    /// show the last/effective value, while Ctrl+D marks a managed field as
    /// Clear so save suppresses it rather than conflating empty with Inherit.
    clear_overrides: crate::ModelOverrides,
    credentials: ProviderCredentials,
    provider_descriptors: Vec<ProviderDescriptor>,
    preset: Option<&'static ModelPreset>,
    /// B9：Some = 档案模式（行集/枚举行/保存路径走档案分支）。
    profile: Option<ProfileContext>,
    /// 枚举档位下标（仅档案模式使用；CHOICE_CUSTOM = Custom…）。
    context_choice: usize,
    output_choice: usize,
    budget_choice: usize,
    show_advanced: bool,
    selected: usize,
    editing: Option<EditPopup>,
    error: Option<PresentedText>,
}

impl ModelEditor {
    pub fn new_with_descriptors(
        config: &ModelConfig,
        credentials: ProviderCredentials,
        provider_descriptors: Vec<ProviderDescriptor>,
        plan_tiers: &[(&'static str, String)],
    ) -> Self {
        Self {
            locale: clat_core::client_ports::presentation::LocaleContext::default(),
            plan_tiers: plan_tiers.to_vec(),
            remote: false,
            remote_key_edited: false,
            remote_family_edited: false,
            remote_limits: false,
            remote_tuning: None,
            remote_auth: None,
            remote_headers: None,
            remote_body: None,
            remote_revision: 0,
            protocol: config.protocol,
            model: config.model.clone(),
            endpoint: config.endpoint.clone(),
            request_path: config.request_path.clone(),
            auth_header: config.auth_header.clone(),
            auth_prefix: config.auth_prefix.clone(),
            extra_headers: json_text(&config.extra_headers),
            extra_body: json_text(&config.extra_body),
            output_limit: config
                .output_limit
                .map(|value| value.to_string())
                .unwrap_or_default(),
            temperature: config
                .temperature
                .map(|value| value.to_string())
                .unwrap_or_default(),
            context_window: config
                .max_context_tokens
                .map(|value| value.to_string())
                .unwrap_or_default(),
            spend_budget: config
                .run_token_budget
                .map(|value| value.to_string())
                .unwrap_or_default(),
            thinking_level: config.thinking_level,
            model_family: config.model_family,
            capabilities: config.capabilities.clone(),
            image_policy: config.image_policy.clone(),
            compaction: config.compaction,
            retry_max_attempts: config.retry_max_attempts,
            parallel_tool_calls: config.parallel_tool_calls,
            clear_overrides: clear_only_overrides(config.overrides),
            credentials,
            provider_descriptors,
            preset: config.preset.as_deref().and_then(preset_by_id),
            profile: None,
            context_choice: CHOICE_CUSTOM,
            output_choice: CHOICE_CUSTOM,
            budget_choice: 0,
            show_advanced: false,
            selected: 0,
            editing: None,
            error: None,
        }
    }

    /// B9（INV-M4/M5）：新建档案的空白模板——除四个必填文本（Name/
    /// Endpoint/Model/ApiKey 可空）外，每个数值参数都落在保守缺省的
    /// 枚举位上，永不出现空的必填数值；无 Preset 循环行（覆写地雷
    /// 不存在于档案编辑器）。
    pub fn new_profile_template(provider_descriptors: Vec<ProviderDescriptor>) -> Self {
        let mut editor = Self::new_with_descriptors(
            &ModelConfig::default(),
            ProviderCredentials::for_protocol(ModelProtocol::OpenAiCompatible),
            provider_descriptors,
            &[],
        );
        editor.profile = Some(ProfileContext {
            original_name: None,
            name: String::new(),
        });
        // 保守缺省：context 128K / output 32K / budget 无累计硬顶。
        editor.context_choice = 0;
        editor.output_choice = OUTPUT_DEFAULT;
        editor.budget_choice = BUDGET_DEFAULT;
        editor.context_window = String::new();
        editor.output_limit = String::new();
        editor.spend_budget = String::new();
        // INV-M6：思考档位缺省最高档 Max——与内置预设默认最高档口径对齐。
        editor.thinking_level = Some(ThinkingLevel::Max);
        editor
    }

    /// B9：编辑既有档案——带入档案值（枚举位按值反查，非枚举值落
    /// Custom… 位并预填数字）。
    pub fn for_profile(
        name: &str,
        config: &ModelConfig,
        credentials: ProviderCredentials,
        provider_descriptors: Vec<ProviderDescriptor>,
    ) -> Self {
        let mut editor = Self::new_with_descriptors(config, credentials, provider_descriptors, &[]);
        editor.profile = Some(ProfileContext {
            original_name: Some(name.to_owned()),
            name: name.to_owned(),
        });
        editor.context_choice = config
            .max_context_tokens
            .and_then(|tokens| CONTEXT_CHOICES.iter().position(|choice| *choice == tokens))
            .unwrap_or(CHOICE_CUSTOM);
        if editor.context_choice == CHOICE_CUSTOM {
            editor.context_window = config
                .max_context_tokens
                .map(|tokens| tokens.to_string())
                .unwrap_or_default();
        }
        editor.output_choice = config
            .output_limit
            .and_then(|tokens| OUTPUT_CHOICES.iter().position(|choice| *choice == tokens))
            .unwrap_or(CHOICE_CUSTOM);
        if editor.output_choice == CHOICE_CUSTOM {
            editor.output_limit = config
                .output_limit
                .map(|tokens| tokens.to_string())
                .unwrap_or_default();
        }
        editor.budget_choice = BUDGET_CHOICES
            .iter()
            .position(|choice| *choice == config.run_token_budget)
            .unwrap_or(CHOICE_CUSTOM);
        if editor.budget_choice == CHOICE_CUSTOM {
            editor.spend_budget = config
                .run_token_budget
                .map(|budget| budget.to_string())
                .unwrap_or_default();
        }
        editor
    }

    pub fn row_count(&self) -> usize {
        self.visible_rows().len()
    }

    /// 测试探针：当前错误文案（校验失败提示）。
    #[cfg(test)]
    fn error_text(&self) -> String {
        self.error
            .as_ref()
            .map(|e| e.render(self.locale))
            .unwrap_or_default()
    }

    pub(super) fn shortcut_hints(&self) -> Vec<super::shortcuts_bar::Hint> {
        use super::shortcuts_bar::hints;
        if self.editing.is_some() {
            return hints(&[
                ("Enter", "tui.shortcuts_save"),
                ("Esc", "tui.shortcuts_back"),
            ]);
        }
        hints(&[
            ("Ctrl+S", "tui.shortcuts_save"),
            ("Enter", "tui.shortcuts_open"),
            ("Tab/↑/↓", "tui.shortcuts_select"),
            ("Esc", "tui.shortcuts_close"),
        ])
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> EditorAction {
        self.remote_revision += 1;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            if self.remote && self.editing.is_some() {
                return EditorAction::Continue;
            }
            return self.save_action();
        }
        if self.editing.is_some() {
            return self.handle_edit_key(key);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('d') {
            self.toggle_selected_clear();
            return EditorAction::Continue;
        }
        match key.code {
            KeyCode::Esc => EditorAction::Cancel,
            KeyCode::Tab | KeyCode::Down => {
                self.selected = (self.selected + 1) % self.row_count();
                EditorAction::Continue
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.selected = (self.selected + self.row_count() - 1) % self.row_count();
                EditorAction::Continue
            }
            KeyCode::Left => {
                self.shift_row(-1);
                EditorAction::Continue
            }
            KeyCode::Right => {
                self.shift_row(1);
                EditorAction::Continue
            }
            KeyCode::Enter => self.enter_selected(),
            KeyCode::Backspace => {
                self.open_popup_for_selected();
                if let Some(popup) = &mut self.editing {
                    popup.buffer.pop();
                }
                EditorAction::Continue
            }
            KeyCode::Delete => {
                self.open_popup_for_selected();
                if let Some(popup) = &mut self.editing {
                    popup.buffer.clear();
                }
                EditorAction::Continue
            }
            KeyCode::Char(' ') => self.space_selected(),
            KeyCode::Char(ch) => {
                self.open_popup_for_selected();
                if let Some(popup) = &mut self.editing {
                    popup.buffer.push(ch);
                }
                EditorAction::Continue
            }
            _ => EditorAction::Continue,
        }
    }

    pub fn handle_paste(&mut self, text: &str) {
        self.remote_revision += 1;
        self.open_popup_for_selected();
        if let Some(popup) = &mut self.editing {
            popup.buffer.push_str(text);
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, area: Rect) -> EditorAction {
        self.remote_revision += 1;
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return EditorAction::Continue;
        }
        if self.editing.is_some() || !area.contains((mouse.column, mouse.row).into()) {
            return EditorAction::Continue;
        }
        let first =
            selected_window_start(self.selected, self.row_count(), usize::from(area.height));
        let row = first + usize::from(mouse.row - area.y);
        if row >= self.row_count() {
            return EditorAction::Continue;
        }
        self.selected = row;
        self.enter_selected()
    }

    fn footer_lines(&self, width: usize) -> Vec<Line<'static>> {
        let (message, role) = self.error.as_ref().map_or_else(
            || (self.editor_footer().to_owned(), super::theme::Role::Dim),
            |error| (error.render(self.locale), super::theme::Role::Error),
        );
        let style = super::theme::style(role);
        super::wrap_text(&message, width.max(1))
            .into_iter()
            .map(|line| Line::styled(line, style))
            .collect()
    }

    pub(super) fn dialog_rect(&self, area: Rect) -> Rect {
        let size = DialogSize::Detail;
        let footer = self.footer_lines(size.inner_width(area));
        size.layout(area, 0, self.row_count(), footer.len()).outer
    }

    pub(super) fn edit_rect(&self, area: Rect) -> Option<Rect> {
        self.editing
            .as_ref()
            .map(|_| DialogSize::Small.layout(area, 0, 1, 1).outer)
    }

    fn editor_sections(&self, area: Rect) -> (DialogSections, Vec<Line<'static>>) {
        let footer = self.footer_lines(usize::from(super::popup_block("").inner(area).width));
        (
            dialog_sections(area, 0, self.row_count(), footer.len()),
            footer,
        )
    }

    pub(super) fn body_rect(&self, area: Rect) -> Rect {
        self.editor_sections(area).0.body
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect) {
        let (layout, footer) = self.editor_sections(area);
        paint_dialog(frame, area, &self.editor_title(), false);
        let visible = usize::from(layout.body.height);
        let first = selected_window_start(self.selected, self.row_count(), visible);
        let width = usize::from(layout.body.width);
        let rows = self
            .rows()
            .into_iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(index, (label, value))| {
                let style = if index == self.selected {
                    super::theme::current().selection()
                } else {
                    Style::default()
                };
                Line::styled(
                    truncate_to_width(&format!("{label:<21}{value}"), width),
                    style,
                )
            })
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(rows), layout.body);
        frame.render_widget(Paragraph::new(footer), layout.footer);
        if let Some(popup) = &self.editing {
            self.draw_edit_popup(frame, popup);
        }
    }

    fn rows(&self) -> Vec<(String, String)> {
        self.visible_rows()
            .into_iter()
            .map(|kind| self.row_label(kind))
            .collect()
    }

    fn profile_name_row(&self) -> (String, String) {
        let name = self
            .profile
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_default();
        (
            self.locale.text("tui.name").into(),
            display_placeholder(&name),
        )
    }

    fn row_label(&self, kind: RowKind) -> (String, String) {
        use RowKind::*;
        match kind {
            Name => self.profile_name_row(),
            Preset => (
                self.locale.text("tui.preset").into(),
                format!(
                    "{}  ←/→",
                    self.preset
                        .map(|preset| preset.name)
                        .unwrap_or(self.locale.text("tui.custom"))
                ),
            ),
            Model => (
                self.locale.text("web.model").into(),
                display_placeholder(&self.model),
            ),
            Endpoint => (
                self.locale.text("web.endpoint").into(),
                display_placeholder(&self.endpoint),
            ),
            ApiKey => (self.credential_label(0), self.key_summary()),
            Advanced => (
                self.locale.text("tui.advanced").into(),
                if self.show_advanced {
                    self.locale.text("tui.shown").into()
                } else {
                    self.locale.text("tui.hidden").into()
                },
            ),
            Protocol => (
                self.locale.text("web.protocol").into(),
                format!("{}  ←/→", self.protocol),
            ),
            ModelFamily => (
                self.locale.text("tui.model_family").into(),
                self.model_family_row_value(),
            ),
            RequestPath => (
                self.locale.text("tui.request_path").into(),
                self.request_path.clone(),
            ),
            AuthHeader => self.auth_row_label(false),
            AuthPrefix => self.auth_row_label(true),
            ExtraHeaders => self.json_row_label(false),
            ExtraBody => self.json_row_label(true),
            OutputLimit => (
                self.locale.text("tui.max_output_tokens").into(),
                self.override_row_value(OutputLimit, self.output_row_value()),
            ),
            ContextWindow => (
                self.locale.text("tui.context_window").into(),
                self.override_row_value(ContextWindow, self.context_row_value()),
            ),
            SpendBudget => (
                self.locale.text("tui.spend_budget").into(),
                self.budget_row_value(),
            ),
            Thinking => (
                self.locale.text("tui.thinking").into(),
                self.override_row_value(Thinking, self.thinking_row_value()),
            ),
            Temperature => (
                self.locale.text("tui.temperature").into(),
                self.override_row_value(Temperature, self.temperature.clone()),
            ),
            Parallel => (
                self.locale.text("tui.parallel_tool_calls").into(),
                self.parallel_row_value(),
            ),
            Save => (self.locale.text("tui.save").into(), "Ctrl+S".into()),
            Cancel => (self.locale.text("tui.cancel").into(), "Esc".into()),
        }
    }

    fn override_row_value(&self, kind: RowKind, value: String) -> String {
        if self.override_is_clear(kind) {
            self.locale.text("tui.cleared_field_omitted").into()
        } else {
            value
        }
    }

    fn override_is_clear(&self, kind: RowKind) -> bool {
        match kind {
            RowKind::OutputLimit => {
                matches!(self.clear_overrides.output_limit, crate::Override::Clear)
            }
            RowKind::ContextWindow => matches!(
                self.clear_overrides.max_context_tokens,
                crate::Override::Clear
            ),
            RowKind::Temperature => {
                matches!(self.clear_overrides.temperature, crate::Override::Clear)
            }
            RowKind::Parallel => matches!(
                self.clear_overrides.parallel_tool_calls,
                crate::Override::Clear
            ),
            RowKind::Thinking => {
                matches!(self.clear_overrides.thinking_level, crate::Override::Clear)
            }
            _ => false,
        }
    }

    fn set_override_clear(&mut self, kind: RowKind, clear: bool) -> bool {
        match kind {
            RowKind::OutputLimit => {
                self.clear_overrides.output_limit = if clear {
                    crate::Override::Clear
                } else {
                    crate::Override::Inherit
                }
            }
            RowKind::ContextWindow => {
                self.clear_overrides.max_context_tokens = if clear {
                    crate::Override::Clear
                } else {
                    crate::Override::Inherit
                }
            }
            RowKind::Temperature => {
                self.clear_overrides.temperature = if clear {
                    crate::Override::Clear
                } else {
                    crate::Override::Inherit
                }
            }
            RowKind::Parallel => {
                self.clear_overrides.parallel_tool_calls = if clear {
                    crate::Override::Clear
                } else {
                    crate::Override::Inherit
                }
            }
            RowKind::Thinking => {
                self.clear_overrides.thinking_level = if clear {
                    crate::Override::Clear
                } else {
                    crate::Override::Inherit
                }
            }
            _ => return false,
        }
        true
    }

    fn toggle_selected_clear(&mut self) {
        let kind = self.selected_row();
        let clear = !self.override_is_clear(kind);
        if self.set_override_clear(kind, clear) {
            self.error = None;
        }
    }

    /// B9 枚举行显示（INV-M4）：枚举位显示人话；Custom… 位显示
    /// `custom: <n>`。预设编辑模式维持自由数字原样显示。
    fn context_row_value(&self) -> String {
        if self.profile.is_none() {
            return self.context_window.clone();
        }
        match self.context_choice {
            CHOICE_CUSTOM => self
                .locale
                .render(&UiMessage::new("tui.message_custom_value").arg(
                    "value1",
                    (custom_or(&self.context_window, self.locale)).to_string(),
                )),
            index => format!("{}  ←/→", human_tokens(u64::from(CONTEXT_CHOICES[index]))),
        }
    }

    fn output_row_value(&self) -> String {
        if self.profile.is_none() {
            return self.output_limit.clone();
        }
        match self.output_choice {
            CHOICE_CUSTOM => self
                .locale
                .render(&UiMessage::new("tui.message_custom_value").arg(
                    "value1",
                    (custom_or(&self.output_limit, self.locale)).to_string(),
                )),
            index => format!("{}  ←/→", human_tokens(u64::from(OUTPUT_CHOICES[index]))),
        }
    }

    fn budget_row_value(&self) -> String {
        if self.profile.is_none() {
            return self.spend_budget.clone();
        }
        match self.budget_choice {
            CHOICE_CUSTOM => self
                .locale
                .render(&UiMessage::new("tui.message_custom_value").arg(
                    "value1",
                    (custom_or(&self.spend_budget, self.locale)).to_string(),
                )),
            index => match BUDGET_CHOICES[index] {
                None => self.locale.text("tui.no_cap_default").into(),
                Some(0) => self.locale.text("tui.off").into(),
                Some(budget) => format!("{}  ←/→", human_tokens(budget)),
            },
        }
    }

    /// U2（INV-M6）：思考档位枚举显示——Off 位 = None = 不注入 =
    /// 跟随厂商缺省。生效口径：四家域名端点由 `model_state()` 二次
    /// 应用注入；Other 端点存而不发（严格网关保护，Extra Body 是
    /// 那里的原始通道——见 model-editor.md）。
    fn thinking_row_value(&self) -> String {
        match self.thinking_level {
            Some(ThinkingLevel::Low) => self.locale.text("tui.low").into(),
            Some(ThinkingLevel::High) => self.locale.text("tui.high").into(),
            Some(ThinkingLevel::Max) => self.locale.text("tui.max").into(),
            None => self.locale.text("tui.off_vendor_default").into(),
        }
    }

    fn model_family_row_value(&self) -> String {
        let name = match self.model_family {
            Some(ModelFamily::DeepSeek) => "DeepSeek",
            None => self.locale.text("tui.model_family_none"),
        };
        format!("{name}  ←/→")
    }

    fn parallel_row_value(&self) -> String {
        if self.override_is_clear(RowKind::Parallel) {
            self.locale.text("tui.cleared_field_omitted").into()
        } else if self.parallel_tool_calls {
            "on".into()
        } else {
            "off".into()
        }
    }

    fn credential_label(&self, index: usize) -> String {
        self.provider_descriptors
            .iter()
            .find(|descriptor| descriptor.protocol == self.protocol)
            .and_then(|descriptor| descriptor.fields.get(index))
            .map(|field| field.label.clone())
            .unwrap_or_else(|| self.locale.text("tui.api_key").into())
    }

    fn visible_rows(&self) -> Vec<RowKind> {
        use RowKind::*;
        if self.remote {
            return self.remote_rows();
        }
        if self.profile.is_some() {
            // INV-M5：档案编辑器无 Preset 循环行；INV-M4：三个数值
            // 参数以枚举行出现在基本区；INV-M6：思考档位枚举行。
            let mut rows = vec![
                Name,
                Model,
                Endpoint,
                ApiKey,
                ContextWindow,
                OutputLimit,
                SpendBudget,
                Thinking,
                Advanced,
            ];
            if self.show_advanced {
                rows.extend([
                    Protocol,
                    ModelFamily,
                    RequestPath,
                    AuthHeader,
                    AuthPrefix,
                    ExtraHeaders,
                    ExtraBody,
                    Temperature,
                    Parallel,
                ]);
            }
            rows.extend([Save, Cancel]);
            return rows;
        }
        let mut rows = vec![Preset, Model, Endpoint, ApiKey, Advanced];
        if self.show_advanced {
            rows.extend([
                Protocol,
                ModelFamily,
                RequestPath,
                AuthHeader,
                AuthPrefix,
                ExtraHeaders,
                ExtraBody,
                OutputLimit,
                ContextWindow,
                SpendBudget,
                Temperature,
                Parallel,
            ]);
        }
        rows.extend([Save, Cancel]);
        rows
    }

    fn selected_row(&self) -> RowKind {
        self.visible_rows()[self.selected]
    }

    fn handle_edit_key(&mut self, key: KeyEvent) -> EditorAction {
        match key.code {
            KeyCode::Esc => self.editing = None,
            KeyCode::Enter => {
                if let Some(popup) = self.editing.take() {
                    self.commit_edit(popup.target, popup.buffer);
                }
            }
            KeyCode::Backspace => {
                if let Some(popup) = &mut self.editing {
                    popup.buffer.pop();
                }
            }
            KeyCode::Delete => {
                if let Some(popup) = &mut self.editing {
                    popup.buffer.clear();
                }
            }
            KeyCode::Char(ch) => {
                if let Some(popup) = &mut self.editing {
                    popup.buffer.push(ch);
                }
            }
            _ => {}
        }
        EditorAction::Continue
    }

    fn commit_edit(&mut self, target: EditTarget, buffer: String) {
        self.record_remote_auth_edit(target, &buffer);
        let override_row = match target {
            EditTarget::OutputLimit => Some(RowKind::OutputLimit),
            EditTarget::ContextWindow => Some(RowKind::ContextWindow),
            EditTarget::Temperature => Some(RowKind::Temperature),
            _ => None,
        };
        if let Some(kind) = override_row {
            self.set_override_clear(kind, false);
        }
        match target {
            EditTarget::Name => {
                if let Some(profile) = &mut self.profile {
                    profile.name = buffer;
                }
            }
            EditTarget::Model => {
                self.model = buffer;
                self.preset = None;
                // TUI-L01：手工改模型即离开原模型，隐藏档位字段不跨
                // 模型携带。档案模式豁免（INV-M6）：档位是可见枚举行
                // 的用户选择，不随字段编辑静默清零。
                if self.profile.is_none() {
                    self.thinking_level = None;
                }
            }
            EditTarget::Endpoint => {
                self.endpoint = buffer;
                self.preset = None;
                if self.profile.is_none() {
                    self.thinking_level = None;
                }
            }
            EditTarget::ApiKey => {
                self.remote_key_edited = true;
                self.credentials.set_value(0, buffer);
            }
            EditTarget::RequestPath => {
                self.request_path = buffer;
                self.preset = None;
            }
            EditTarget::AuthHeader => self.auth_header = buffer,
            EditTarget::AuthPrefix => self.auth_prefix = buffer,
            EditTarget::ExtraHeaders => {
                if let Some(edited) = &mut self.remote_headers {
                    *edited = true;
                }
                self.extra_headers = buffer;
            }
            EditTarget::ExtraBody => {
                if let Some(edited) = &mut self.remote_body {
                    *edited = true;
                }
                self.extra_body = buffer;
                // Extra Body 也是预设整体控制的字段；仅清档位还不够，
                // preset.apply 会在下次 model_state() 把原始 JSON 整体
                // 写回预设值。
                self.preset = None;
                // TUI-L01：Extra Body 是思考参数的原始事实源，手工提交
                // 即废除档位——否则 model_state 的二次应用会在下一次
                // run 静默否决用户刚保存的内容。档案模式同律（INV-M6）：
                // 可见 Thinking 行翻到 off 是反馈而非静默丢失。
                self.thinking_level = None;
            }
            EditTarget::OutputLimit => {
                self.output_limit = buffer;
                self.preset = None;
            }
            EditTarget::ContextWindow => self.context_window = buffer,
            EditTarget::SpendBudget => self.spend_budget = buffer,
            EditTarget::Temperature => {
                self.temperature = buffer;
                self.preset = None;
            }
        }
        self.error = None;
    }

    fn open_popup_for_selected(&mut self) {
        let Some(target) = self.edit_target_for(self.selected_row()) else {
            return;
        };
        let buffer = self.current_value(target);
        self.editing = Some(EditPopup { target, buffer });
    }

    fn edit_target_for(&self, kind: RowKind) -> Option<EditTarget> {
        match kind {
            RowKind::Name if self.profile.is_some() => Some(EditTarget::Name),
            RowKind::Model => Some(EditTarget::Model),
            RowKind::Endpoint => Some(EditTarget::Endpoint),
            RowKind::ApiKey => Some(EditTarget::ApiKey),
            RowKind::RequestPath => Some(EditTarget::RequestPath),
            RowKind::AuthHeader => Some(EditTarget::AuthHeader),
            RowKind::AuthPrefix => Some(EditTarget::AuthPrefix),
            RowKind::ExtraHeaders => Some(EditTarget::ExtraHeaders),
            RowKind::ExtraBody => Some(EditTarget::ExtraBody),
            RowKind::OutputLimit => Some(EditTarget::OutputLimit),
            RowKind::ContextWindow => Some(EditTarget::ContextWindow),
            RowKind::SpendBudget => Some(EditTarget::SpendBudget),
            RowKind::Temperature => Some(EditTarget::Temperature),
            _ => None,
        }
    }

    fn current_value(&self, target: EditTarget) -> String {
        match target {
            EditTarget::Name => self
                .profile
                .as_ref()
                .map(|profile| profile.name.clone())
                .unwrap_or_default(),
            EditTarget::Model => self.model.clone(),
            EditTarget::Endpoint => self.endpoint.clone(),
            EditTarget::ApiKey => self.credentials.value(0).unwrap_or_default().to_owned(),
            EditTarget::RequestPath => self.request_path.clone(),
            EditTarget::AuthHeader => self.auth_header.clone(),
            EditTarget::AuthPrefix => self.auth_prefix.clone(),
            EditTarget::ExtraHeaders => self.extra_headers.clone(),
            EditTarget::ExtraBody => self.extra_body.clone(),
            EditTarget::OutputLimit => self.output_limit.clone(),
            EditTarget::ContextWindow => self.context_window.clone(),
            EditTarget::SpendBudget => self.spend_budget.clone(),
            EditTarget::Temperature => self.temperature.clone(),
        }
    }

    fn edit_target_label(&self, target: EditTarget) -> &'static str {
        match target {
            EditTarget::Name => self.locale.text("tui.profile_name"),
            EditTarget::Model => self.locale.text("web.model"),
            EditTarget::Endpoint => self.locale.text("web.endpoint"),
            EditTarget::ApiKey => self.locale.text("tui.api_key"),
            EditTarget::RequestPath => self.locale.text("tui.request_path"),
            EditTarget::AuthHeader => self.locale.text("tui.auth_header"),
            EditTarget::AuthPrefix => self.locale.text("tui.auth_prefix"),
            EditTarget::ExtraHeaders => self.locale.text("tui.extra_headers_json"),
            EditTarget::ExtraBody => self.locale.text("tui.extra_body_json"),
            EditTarget::OutputLimit => self.locale.text("tui.max_output_tokens"),
            EditTarget::SpendBudget => self.locale.text("tui.spend_budget_tokens_run_0_off"),
            EditTarget::ContextWindow => self.locale.text("tui.context_window_tokens_empty_off"),
            EditTarget::Temperature => self.locale.text("tui.temperature"),
        }
    }

    fn draw_edit_popup(&self, frame: &mut Frame, popup: &EditPopup) {
        let Some(area) = self.edit_rect(frame.area()) else {
            return;
        };
        let layout = dialog_sections(area, 0, 1, 1);
        let inner = usize::from(layout.body.width);
        paint_dialog(frame, area, self.edit_target_label(popup.target), false);
        let masked;
        let text = if self.remote
            && matches!(
                popup.target,
                EditTarget::ApiKey
                    | EditTarget::AuthPrefix
                    | EditTarget::ExtraHeaders
                    | EditTarget::ExtraBody
            ) {
            masked = "*".repeat(popup.buffer.chars().count());
            &masked
        } else {
            &popup.buffer
        };
        let (shown, shown_width) = tail_window(text, inner.saturating_sub(1));
        frame.render_widget(Paragraph::new(shown), layout.body);
        frame.render_widget(
            super::popup::shortcut_footer(self.locale.text("tui.enter_confirm_esc_cancel")),
            layout.footer,
        );
        if !layout.body.is_empty() {
            let x = layout.body.x + shown_width;
            let y = layout.body.y;
            frame.set_cursor_position((x, y));
            super::draw_pipeline::note_cursor(x, y);
        }
    }

    fn enter_selected(&mut self) -> EditorAction {
        // B9：档案模式的枚举行——Enter/←/→ 一律循环档位；Custom… 位
        // 的自由数字输入由「直接打字」触发（handle_key 的字符/退格
        // 分支打开数字弹窗，缓冲预填当前值），循环本身不开弹窗
        //（INV-M4：自由数值输入仅经 Custom… 进入）。
        if self.profile.is_some() {
            match self.selected_row() {
                RowKind::ContextWindow => {
                    self.cycle_context_choice(1);
                    return EditorAction::Continue;
                }
                RowKind::OutputLimit => {
                    self.cycle_output_choice(1);
                    return EditorAction::Continue;
                }
                RowKind::SpendBudget => {
                    self.cycle_budget_choice(1);
                    return EditorAction::Continue;
                }
                RowKind::Thinking => {
                    self.cycle_thinking_choice(1);
                    return EditorAction::Continue;
                }
                _ => {}
            }
        }
        match self.selected_row() {
            RowKind::Preset => {
                self.cycle_preset(1);
                EditorAction::Continue
            }
            RowKind::Protocol => {
                self.set_protocol(self.protocol.next());
                EditorAction::Continue
            }
            RowKind::ModelFamily => {
                self.cycle_model_family();
                EditorAction::Continue
            }
            RowKind::Advanced => {
                self.toggle_advanced();
                EditorAction::Continue
            }
            RowKind::Parallel => {
                self.set_override_clear(RowKind::Parallel, false);
                self.parallel_tool_calls = !self.parallel_tool_calls;
                self.preset = None;
                EditorAction::Continue
            }
            RowKind::Save => self.save_action(),
            RowKind::Cancel => EditorAction::Cancel,
            _ => {
                self.open_popup_for_selected();
                EditorAction::Continue
            }
        }
    }

    fn space_selected(&mut self) -> EditorAction {
        match self.selected_row() {
            RowKind::Advanced => self.toggle_advanced(),
            RowKind::Parallel => {
                self.set_override_clear(RowKind::Parallel, false);
                self.parallel_tool_calls = !self.parallel_tool_calls;
                self.preset = None;
            }
            _ => {
                self.open_popup_for_selected();
                if let Some(popup) = &mut self.editing {
                    popup.buffer.push(' ');
                }
            }
        }
        EditorAction::Continue
    }

    fn toggle_advanced(&mut self) {
        self.show_advanced = !self.show_advanced;
        self.selected = self.selected.min(self.row_count().saturating_sub(1));
    }

    fn shift_row(&mut self, direction: i8) {
        if self.profile.is_some() {
            match self.selected_row() {
                RowKind::ContextWindow => self.cycle_context_choice(direction),
                RowKind::OutputLimit => self.cycle_output_choice(direction),
                RowKind::SpendBudget => self.cycle_budget_choice(direction),
                RowKind::Thinking => self.cycle_thinking_choice(direction),
                RowKind::Protocol => {
                    let protocol = if direction > 0 {
                        self.protocol.next()
                    } else {
                        self.protocol.previous()
                    };
                    self.set_protocol(protocol);
                }
                RowKind::ModelFamily => self.cycle_model_family(),
                _ => {}
            }
            return;
        }
        match self.selected_row() {
            RowKind::Preset => self.cycle_preset(direction),
            RowKind::Protocol => {
                let protocol = if direction > 0 {
                    self.protocol.next()
                } else {
                    self.protocol.previous()
                };
                self.set_protocol(protocol);
            }
            RowKind::ModelFamily => self.cycle_model_family(),
            _ => {}
        }
    }

    fn cycle_model_family(&mut self) {
        self.model_family = match self.model_family {
            None => Some(ModelFamily::DeepSeek),
            Some(ModelFamily::DeepSeek) => None,
        };
        self.preset = None;
        self.remote_family_edited = true;
        self.error = None;
    }

    /// B9：枚举档位循环（档案模式）。循环只换档位不开弹窗；停在
    /// Custom… 位后直接打字才打开数字弹窗（缓冲预填当前值）。
    fn cycle_context_choice(&mut self, direction: i8) {
        self.set_override_clear(RowKind::ContextWindow, false);
        let len = CONTEXT_CHOICES.len() + 1;
        let current = if self.context_choice == CHOICE_CUSTOM {
            len - 1
        } else {
            self.context_choice
        };
        let next = ((current as isize + direction as isize).rem_euclid(len as isize)) as usize;
        self.context_choice = if next == len - 1 { CHOICE_CUSTOM } else { next };
        if self.context_choice != CHOICE_CUSTOM {
            self.context_window = CONTEXT_CHOICES[self.context_choice].to_string();
            self.editing = None;
        }
        self.error = None;
    }

    fn cycle_output_choice(&mut self, direction: i8) {
        self.set_override_clear(RowKind::OutputLimit, false);
        let len = OUTPUT_CHOICES.len() + 1;
        let current = if self.output_choice == CHOICE_CUSTOM {
            len - 1
        } else {
            self.output_choice
        };
        let next = ((current as isize + direction as isize).rem_euclid(len as isize)) as usize;
        self.output_choice = if next == len - 1 { CHOICE_CUSTOM } else { next };
        if self.output_choice != CHOICE_CUSTOM {
            self.output_limit = OUTPUT_CHOICES[self.output_choice].to_string();
            self.editing = None;
        }
        self.error = None;
    }

    fn cycle_budget_choice(&mut self, direction: i8) {
        let len = BUDGET_CHOICES.len() + 1;
        let current = if self.budget_choice == CHOICE_CUSTOM {
            len - 1
        } else {
            self.budget_choice
        };
        let next = ((current as isize + direction as isize).rem_euclid(len as isize)) as usize;
        self.budget_choice = if next == len - 1 { CHOICE_CUSTOM } else { next };
        if self.budget_choice != CHOICE_CUSTOM {
            self.spend_budget = BUDGET_CHOICES[self.budget_choice]
                .map(|budget| budget.to_string())
                .unwrap_or_default();
            self.editing = None;
        }
        self.error = None;
    }

    /// U2（INV-M6）：思考档位四档循环 Low → High → Max → Off → Low。
    /// Off = None = 不注入 = 跟随厂商缺省。
    fn cycle_thinking_choice(&mut self, direction: i8) {
        self.set_override_clear(RowKind::Thinking, false);
        let current = match self.thinking_level {
            Some(ThinkingLevel::Low) => 0,
            Some(ThinkingLevel::High) => 1,
            Some(ThinkingLevel::Max) => 2,
            None => 3,
        };
        let next = ((current as isize + direction as isize).rem_euclid(4)) as usize;
        self.thinking_level = match next {
            0 => Some(ThinkingLevel::Low),
            1 => Some(ThinkingLevel::High),
            2 => Some(ThinkingLevel::Max),
            _ => None,
        };
        self.error = None;
    }

    /// Cycles through Custom → first preset → … → last preset → Custom.
    /// Selecting a preset fills the editor with its official parameters;
    /// selecting Custom leaves the current values untouched. 订阅档位
    /// 门槛预设（2026-11-28）在当前档位不可见时被跳过（厂商不在档位
    /// 表时不过滤；当前预设恰为不可见预设时从 Custom 起步）。
    fn cycle_preset(&mut self, direction: i8) {
        let presets: Vec<&ModelPreset> = MODEL_PRESETS
            .iter()
            .filter(|preset| {
                let tier = self
                    .plan_tiers
                    .iter()
                    .find(|(vendor, _)| *vendor == preset.vendor)
                    .map(|(_, tier)| tier.as_str());
                match tier {
                    Some(tier) => !preset.hidden_by_plan_tier(tier),
                    None => true,
                }
            })
            .collect();
        let count = presets.len() + 1;
        let current = match self.preset {
            Some(preset) => presets
                .iter()
                .position(|candidate| candidate.id == preset.id)
                .map(|index| index + 1)
                .unwrap_or(0),
            None => 0,
        };
        let next = ((current as isize + direction as isize).rem_euclid(count as isize)) as usize;
        self.preset = if next == 0 {
            None
        } else {
            Some(presets[next - 1])
        };
        if let Some(preset) = self.preset {
            self.apply_preset_fields(preset);
        }
    }

    fn apply_preset_fields(&mut self, preset: &ModelPreset) {
        self.protocol = preset.protocol;
        self.model = preset.model.into();
        if !crate::presets::preset_accepts_endpoint(preset, &self.endpoint) {
            self.endpoint = preset.endpoint.into();
        }
        self.request_path = preset.request_path.into();
        self.output_limit = preset.output_limit.to_string();
        self.temperature = String::new();
        self.parallel_tool_calls = true;
        self.clear_overrides = crate::ModelOverrides::default();
        // 换模型不携带旧档位：归位 None，新模型跟随预设默认
        // （extra_body 已被下一行整体替换为预设官方参数）。
        self.thinking_level = None;
        // INV-MM2-1 / INV-DSF9：家族与能力跟随预设矩阵切换。
        self.model_family = preset.model_family;
        self.capabilities = preset.owned_capabilities();
        self.image_policy = preset.owned_image_policy();
        // 与 presets::apply 共用同一构造，避免两处字段漂移。
        self.extra_body = json_text(&preset.extra_body());
        self.error = None;
    }

    fn set_protocol(&mut self, protocol: ModelProtocol) {
        let old_default = self.protocol.default_request_path();
        if self.request_path.trim().is_empty() || self.request_path == old_default {
            self.request_path = protocol.default_request_path().into();
        }
        self.protocol = protocol;
        // A manually chosen protocol no longer matches the preset.
        self.preset = None;
        // TUI-L01：协议是预设控制字段，手工选择同样废除隐藏档位。
        // 档案模式豁免（INV-M6，同上）。
        if self.profile.is_none() {
            self.thinking_level = None;
        }
        self.error = None;
    }

    /// 应用预设并聚焦到 API Key 行：二级选择器确认预设但缺少该厂商
    /// 密钥时使用，用户补完密钥 Ctrl+S 即可。
    pub fn apply_preset_and_focus_key(&mut self, preset: &'static ModelPreset) {
        self.preset = Some(preset);
        self.apply_preset_fields(preset);
        self.credentials.set_value(0, String::new());
        self.selected = self
            .visible_rows()
            .iter()
            .position(|candidate| *candidate == RowKind::ApiKey)
            .unwrap_or(0);
    }

    fn save_action(&mut self) -> EditorAction {
        if self.remote {
            return self.remote_save_action();
        }
        match self.build() {
            Ok((config, runtime)) => {
                if let Some(profile) = &self.profile {
                    EditorAction::SaveProfile(Box::new(ProfileSave {
                        name: profile.name.trim().to_owned(),
                        original_name: profile.original_name.clone(),
                        config,
                        credentials: runtime,
                    }))
                } else {
                    EditorAction::Save(Box::new((config, runtime)))
                }
            }
            Err(error) => {
                self.error = Some(error);
                EditorAction::Continue
            }
        }
    }

    fn build(&self) -> Result<(ModelConfig, ProviderCredentials), PresentedText> {
        if self.profile.is_some()
            && self
                .profile
                .as_ref()
                .is_some_and(|profile| profile.name.trim().is_empty())
        {
            return Err(UiMessage::new("tui.profile_name_is_required").into());
        }
        if self.model.trim().is_empty() {
            return Err(UiMessage::new("tui.model_is_required").into());
        }
        if self.endpoint.trim().is_empty() {
            return Err(UiMessage::new("tui.endpoint_is_required").into());
        }
        if self.request_path.trim().is_empty() {
            return Err(UiMessage::new("tui.request_path_is_required").into());
        }
        let extra_headers = parse_object(&self.extra_headers, "tui.extra_headers_json")?;
        let extra_body = parse_object(&self.extra_body, "tui.extra_body_json")?;
        let (output_limit, max_context_tokens, run_token_budget) = if self.profile.is_some() {
            self.profile_limits()?
        } else {
            self.custom_limits()?
        };
        let temperature = parse_optional_f64(&self.temperature, "tui.temperature")?;
        if temperature.is_some_and(|value| !value.is_finite() || value < 0.0) {
            return Err(
                UiMessage::new("tui.temperature_must_be_a_finite_non_negative_number").into(),
            );
        }
        // INV-MM2-3/W2b：缓冲值与 preset-managed 默认精确相等 →
        // Inherit，不等 → Set；Ctrl+D 的独立 tombstone 状态优先生成
        // Clear。空缓冲仍是 Inherit，绝不再把“空”偷当 Clear。
        let numeric_override = |managed: Option<u32>, buffer: Option<u32>| match buffer {
            Some(value) if Some(value) != managed => crate::Override::Set(value),
            _ => crate::Override::Inherit,
        };
        let temperature_override = |buffer: Option<f64>| match buffer {
            Some(value) => crate::Override::Set(value),
            None => crate::Override::Inherit,
        };
        let preset_ref = self.preset;
        let bool_override = |managed: Option<bool>, buffer: bool| match Some(buffer) {
            value if value != managed => crate::Override::Set(buffer),
            _ => crate::Override::Inherit,
        };
        let overrides = crate::ModelOverrides {
            output_limit: override_or_clear(
                self.clear_overrides.output_limit,
                numeric_override(preset_ref.map(|preset| preset.output_limit), output_limit),
            ),
            temperature: override_or_clear(
                self.clear_overrides.temperature,
                temperature_override(temperature),
            ),
            parallel_tool_calls: override_or_clear(
                self.clear_overrides.parallel_tool_calls,
                bool_override(
                    preset_ref
                        .map(|preset| preset.parallel_managed_default())
                        .or(Some(true)),
                    self.parallel_tool_calls,
                ),
            ),
            thinking_level: override_or_clear(
                self.clear_overrides.thinking_level,
                self.thinking_level
                    .map_or(crate::Override::Inherit, crate::Override::Set),
            ),
            max_context_tokens: override_or_clear(
                self.clear_overrides.max_context_tokens,
                numeric_override(
                    preset_ref.map(|preset| preset.context_window),
                    max_context_tokens,
                ),
            ),
        };
        Ok((
            ModelConfig {
                run_token_budget,
                preset: if self.profile.is_some() {
                    None
                } else {
                    self.preset.map(|preset| preset.id.to_owned())
                },
                model_family: self.model_family,
                protocol: self.protocol,
                model: self.model.trim().into(),
                endpoint: self.endpoint.trim().trim_end_matches('/').into(),
                request_path: normalize_path(&self.request_path),
                auth_header: self.auth_header.trim().into(),
                auth_prefix: self.auth_prefix.clone(),
                extra_headers,
                extra_body,
                output_limit,
                temperature,
                parallel_tool_calls: self.parallel_tool_calls,
                max_context_tokens,
                // INV-M6：档案携带思考档位（枚举行的持久事实源）；预设
                // 态维持既有语义（隐藏一等字段，TUI-L01 纪律照旧）。
                thinking_level: self.thinking_level,
                // INV-MM2-1：能力快照原样带回（无编辑行；预设态在
                // model_state 加载时被 apply 再 stamp，custom 态保留
                // 持久值）。
                capabilities: self.capabilities.clone(),
                image_policy: self.image_policy.clone(),
                // INV-MM2-3：typed overrides + 迁移版本（编辑器产物
                // 即已迁移态）。
                overrides,
                overrides_version: Some(1),
                compaction: self.compaction,
                retry_max_attempts: self.retry_max_attempts,
            },
            self.credentials.clone(),
        ))
    }
}

type NumericLimits = (Option<u32>, Option<u32>, Option<u64>);
impl ModelEditor {
    fn profile_limits(&self) -> Result<NumericLimits, PresentedText> {
        let output_limit = if self.output_choice == CHOICE_CUSTOM {
            let parsed = parse_optional_u32(&self.output_limit, "tui.max_output_tokens")?;
            if parsed.is_none() {
                return Err(UiMessage::new(
                    "tui.max_output_tokens_enter_a_number_or_pick_a_preset_size",
                )
                .into());
            }
            parsed
        } else {
            Some(OUTPUT_CHOICES[self.output_choice])
        };
        let max_context_tokens = if self.context_choice == CHOICE_CUSTOM {
            let parsed = parse_optional_u32(&self.context_window, "tui.context_window")?;
            if parsed.is_none() {
                return Err(UiMessage::new(
                    "tui.context_window_enter_a_number_or_pick_a_preset_size",
                )
                .into());
            }
            parsed
        } else {
            Some(CONTEXT_CHOICES[self.context_choice])
        };
        let run_token_budget = if self.budget_choice == CHOICE_CUSTOM {
            parse_optional_u64(&self.spend_budget, "tui.spend_budget")?
        } else {
            BUDGET_CHOICES[self.budget_choice]
        };
        Ok((output_limit, max_context_tokens, run_token_budget))
    }
    fn custom_limits(&self) -> Result<NumericLimits, PresentedText> {
        let output_limit = parse_optional_u32(&self.output_limit, "tui.max_output_tokens")?;
        if output_limit == Some(0) {
            return Err(UiMessage::new("tui.max_output_tokens_must_be_greater_than_zero").into());
        }
        let max_context_tokens = parse_optional_u32(&self.context_window, "tui.context_window")?;
        if max_context_tokens.is_some_and(|tokens| tokens < 4_096) {
            return Err(UiMessage::new("tui.context_window_must_be_at_least_4096_tokens").into());
        }
        let run_token_budget = parse_optional_u64(&self.spend_budget, "tui.spend_budget")?;
        Ok((output_limit, max_context_tokens, run_token_budget))
    }
}

mod picker;
mod remote;
mod remote_auth;
mod remote_json;
mod remote_tuning;
pub(crate) use picker::{
    ModelPicker, PickerAction, PickerSnapshot, ProfileSummary, dsh_model_data_from,
};

/// 行内编辑弹窗的目标宽度：上限 68 列，且任何终端下都为
/// [`crate::tui::POPUP_H_MARGIN`] 的左右边距留出空间（此前只减 2，
/// 窄分屏里弹窗几乎贴住屏幕左右墙）。
fn tail_window(text: &str, width: usize) -> (String, u16) {
    let chars: Vec<char> = text.chars().collect();
    let mut used = 0usize;
    let mut start = chars.len();
    for (index, ch) in chars.iter().enumerate().rev() {
        let ch_width = UnicodeWidthChar::width(*ch).unwrap_or(0);
        if used + ch_width > width {
            break;
        }
        used += ch_width;
        start = index;
    }
    (chars[start..].iter().collect(), used as u16)
}

/// 列表行超宽截断（含省略号，宽度按显示列计）：行数即内容高度的
/// 前提——自动换行会让钉底说明行与内容之间的空行被吃掉
///（2026-08-22 用户反馈的几何契约）。
fn truncate_to_width(text: &str, max: usize) -> String {
    if max == 0 || UnicodeWidthStr::width(text) <= max {
        return text.to_owned();
    }
    let mut used = 0usize;
    let mut out = String::new();
    let content_width = max.saturating_sub(1);
    for ch in text.chars() {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + ch_width > content_width {
            break;
        }
        out.push(ch);
        used += ch_width;
    }
    out.push('…');
    out
}

/// B9：token 数值的人话形态（1024 基，对齐预设口径）。
fn human_tokens(tokens: u64) -> String {
    match tokens {
        value if value >= 1024 * 1024 && value % (1024 * 1024) == 0 => {
            format!("{}M", value / (1024 * 1024))
        }
        value if value >= 1024 && value % 1024 == 0 => format!("{}K", value / 1024),
        value => value.to_string(),
    }
}

/// B9：Custom… 位的数字占位（空 = 提示输入数字）。
fn custom_or(value: &str, locale: LocaleContext) -> String {
    if value.trim().is_empty() {
        locale.text("tui.enter_number").into()
    } else {
        value.trim().to_owned()
    }
}

fn display_placeholder(value: &str) -> String {
    if value.trim().is_empty() {
        "—".into()
    } else {
        value.to_owned()
    }
}

fn parse_object(text: &str, label: &str) -> Result<Value, PresentedText> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let value: Value = serde_json::from_str(text).map_err(|error| {
        UiMessage::new("tui.validation_json")
            .arg_message("label", UiMessage::new(label))
            .arg("error", error.to_string())
    })?;
    if !value.is_object() {
        return Err(UiMessage::new("tui.validation_object")
            .arg_message("label", UiMessage::new(label))
            .into());
    }
    Ok(value)
}
fn parse_optional_u32(text: &str, label: &str) -> Result<Option<u32>, PresentedText> {
    if text.trim().is_empty() {
        Ok(None)
    } else {
        text.trim().parse::<u32>().map(Some).map_err(|_| {
            UiMessage::new("tui.validation_integer")
                .arg_message("label", UiMessage::new(label))
                .into()
        })
    }
}
fn parse_optional_u64(text: &str, label: &str) -> Result<Option<u64>, PresentedText> {
    if text.trim().is_empty() {
        Ok(None)
    } else {
        text.trim().parse::<u64>().map(Some).map_err(|_| {
            UiMessage::new("tui.validation_nonnegative")
                .arg_message("label", UiMessage::new(label))
                .into()
        })
    }
}
fn parse_optional_f64(text: &str, label: &str) -> Result<Option<f64>, PresentedText> {
    if text.trim().is_empty() {
        Ok(None)
    } else {
        text.trim().parse::<f64>().map(Some).map_err(|_| {
            UiMessage::new("tui.validation_number")
                .arg_message("label", UiMessage::new(label))
                .into()
        })
    }
}

fn normalize_path(path: &str) -> String {
    let path = path.trim();
    if path.starts_with('/') {
        path.into()
    } else {
        format!("/{path}")
    }
}

fn json_text(value: &Value) -> String {
    if value.as_object().is_some_and(|object| object.is_empty()) {
        "{}".into()
    } else {
        serde_json::to_string(value).unwrap_or_else(|_| "{}".into())
    }
}

fn display_spaces(value: &str) -> String {
    value.replace(' ', "·")
}

#[cfg(test)]
mod tests;
