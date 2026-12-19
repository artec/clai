use super::*;
use crate::application::{context, run_context::RunContextSnapshot};
use crate::model::estimate_request_tokens;
use crate::plugins::services::InstructionSnapshot;
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct PromptSettingsViewDto {
    pub revision: String,
    project_label: String,
    pub summary: Summary,
    segments: Vec<Segment>,
    pub entries: Vec<Entry>,
}
#[derive(Serialize)]
pub(crate) struct Summary {
    pub total_prompt_tokens: u64,
    static_prompt_tokens: u64,
    project_instructions_tokens: u64,
    workflow_and_guidance_tokens: u64,
    runtime_context_tokens: u64,
    tool_schemas_tokens: u64,
    tool_count: usize,
    saved_by_disabled_tokens: u64,
    total_bytes: usize,
    total_chars: usize,
    enabled_configurable_count: usize,
    disabled_configurable_count: usize,
    context_window_tokens: Option<u64>,
    prompt_share_percent: Option<f64>,
    estimator: String,
    memory_budget_bytes: usize,
}
#[derive(Serialize)]
struct Segment {
    category: &'static str,
    tokens: u64,
    bytes: usize,
    share_percent: f64,
}
#[derive(Serialize, Default)]
pub(crate) struct Entry {
    pub id: String,
    pub group: &'static str,
    pub title_key: Option<String>,
    summary_key: Option<String>,
    pub title: Option<String>,
    configurable: bool,
    pub plugin_disabled: bool,
    pub user_enabled: Option<bool>,
    pub project_override: Option<bool>,
    pub effective_enabled: bool,
    source: &'static str,
    source_details: Vec<String>,
    pub tokens: u64,
    bytes: usize,
    chars: usize,
    share_percent: f64,
    preview: String,
    preview_truncated: bool,
}
fn tokens(text: &str) -> u64 {
    estimate_request_tokens((!text.is_empty()).then_some(text), &[], &[])
}
fn percent(value: u64, total: u64) -> f64 {
    100.0 * value as f64 / total.max(1) as f64
}
impl Entry {
    fn named(id: &str, group: &'static str, key: &str, source: &'static str) -> Self {
        Self {
            id: id.into(),
            group,
            title_key: Some(format!("prompts.{key}")),
            summary_key: Some(format!("prompts.{key}_hint")),
            source,
            ..Default::default()
        }
    }
    fn configure(&mut self, policy: &Policy, mounted: bool) {
        self.plugin_disabled = !mounted;
        self.configurable = mounted;
        if self.group != "custom_project" {
            self.user_enabled = Some(policy.user_enabled(&self.id));
            self.project_override = policy.project.overrides.get(&self.id).copied();
        }
        self.effective_enabled = mounted && !policy.disabled.contains(&self.id);
    }
    fn measure(&mut self, text: &str) {
        self.tokens = tokens(text);
        self.bytes = text.len();
        self.chars = text.chars().count();
        self.preview_truncated = text.len() > 65536;
        self.preview = text[..text.floor_char_boundary(65536)].into();
    }
}

const BUILTINS: [(&str, &str, &str); 7] = [
    (
        "builtin.default_prompt:clat:01-identity",
        "builtin_base",
        "identity",
    ),
    (
        "builtin.default_prompt:clat:02-safety-boundary",
        "builtin_base",
        "safety",
    ),
    (
        "builtin.default_prompt:clat:03-context-reporting",
        "builtin_base",
        "reporting",
    ),
    (
        "builtin.default_prompt:clat:04-craftsmanship",
        "builtin_base",
        "craft",
    ),
    (
        "builtin.default_prompt:clat:05-scope-and-stop",
        "builtin_base",
        "scope",
    ),
    (
        "builtin.reply_links:clat:reply-links",
        "builtin_format",
        "links",
    ),
    (
        "builtin.todo:clat:todo-workflow",
        "builtin_workflow",
        "todo",
    ),
];

fn configurable(
    policy: &Policy,
    items: &[PromptEntry],
    mounted: bool,
    project: Option<&InstructionSnapshot>,
) -> Vec<Entry> {
    let mut rows = Vec::new();
    for (id, group, key) in BUILTINS {
        let mut row = Entry::named(id, group, key, "builtin");
        let item = items.iter().find(|i| i.id() == id);
        row.configure(policy, item.is_some());
        if let Some(item) = item {
            row.measure(&item.system);
        }
        rows.push(row);
    }
    let mut row = Entry::named(
        PROJECT_INSTRUCTIONS,
        "project_instructions",
        "instructions",
        "project_file",
    );
    row.configure(policy, mounted);
    if let Some(snapshot) = project {
        row.measure(&snapshot.text);
        row.source_details = snapshot.sources.iter().map(|s| s.path.clone()).collect();
    }
    rows.push(row);
    for item in items {
        let (group, source) = match item.order {
            PromptOrder::UserCustom => ("custom_user", "user_custom"),
            PromptOrder::ProjectCustom => ("custom_project", "project_custom"),
            PromptOrder::Wasm => ("extension", "wasm"),
            PromptOrder::McpManifest | PromptOrder::Mcp => ("extension", "mcp"),
            _ => continue,
        };
        let id = item.id();
        let mut row = Entry {
            group,
            source,
            title: Some(
                policy
                    .custom_item(&id)
                    .map_or_else(|| item.name.clone(), |c| c.title.clone()),
            ),
            id,
            ..Default::default()
        };
        if group == "extension" {
            row.source_details = vec![item.owner.clone(), item.source.clone()];
        }
        row.configure(policy, true);
        row.measure(
            &[item.system.as_str(), item.context.as_str()]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
        rows.push(row);
    }
    rows
}

fn added<'a>(before: &str, after: &'a str) -> &'a str {
    after
        .strip_prefix(before)
        .unwrap_or(after)
        .trim_start_matches('\n')
}
fn dynamic(rows: &mut Vec<Entry>, run: &RunContextSnapshot, base: &str, prefix: &str, tail: &str) {
    let layers = &run.instructions;
    let (intro, json) = prefix.split_once("\n\n").unwrap_or_default();
    let body: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let field = |name: &str| {
        if body[name].is_null() {
            String::new()
        } else {
            body[name].to_string()
        }
    };
    let goal_text = crate::plan_mode::compose_workflow_instructions(
        added(&run.before_goal, &layers.with_goal).to_owned(),
        run.goal_tail.as_deref(),
    );
    for (name, text) in [
        ("guidance", added(base, &layers.base)),
        ("plan", added(&layers.base, &layers.with_plan)),
        ("skills", added(&layers.with_plan, &layers.with_skills)),
        ("invoked", added(&layers.with_skills, &layers.with_invoked)),
        ("task", run.task_tail.as_deref().unwrap_or("")),
        ("goal", goal_text.as_str()),
        ("runtime", intro),
        ("permission", &field("permission")),
        ("model", &field("model")),
        ("memory", &run.runtime_context.memory),
        ("live_todo", tail),
    ] {
        let mut row = Entry::named(name, "readonly_dynamic", name, "runtime");
        row.measure(text);
        row.effective_enabled = !text.is_empty();
        rows.push(row);
    }
}

impl TrustedProjectApplication {
    pub(crate) fn prompt_settings(&self) -> Result<PromptSettingsViewDto, ApplicationError> {
        self.prompt_view(self.prompt_policy()?)
    }
    pub(super) fn prompt_view(
        &self,
        policy: Policy,
    ) -> Result<PromptSettingsViewDto, ApplicationError> {
        let (config, _) = self.model_state()?;
        let mut items = self.prompts.entries();
        items.extend_from_slice(&policy.custom);
        items.sort_unstable();
        let frozen = PromptRegistry::assemble(&items, &policy.disabled);
        if !frozen.fits_header() {
            return Err(error("prompts.limit"));
        }
        // 损坏或超限的 AGENTS.md 不得锁死设置页；若开关已禁用则保留可读快照用于展示节省估算。
        let project = self.dynamic_instructions.snapshot().ok().flatten();
        let active = project.as_ref().filter(|_| frozen.project_instructions);
        let raw_base = frozen.system.clone();
        let (run, _) = self.inspect_context(&config, frozen)?;
        let base =
            super::super::run_context::strip_todo_guidance(raw_base, run.todo_guidance_omitted);
        let runtime = run.runtime_context.snapshot(active.cloned());
        let prefix = runtime.request_prefix().unwrap_or_default();
        let base_tail = runtime.request_tail(None).unwrap_or_default();
        let extra_tail = run.ephemeral_tail(None, None);
        let tail = runtime
            .request_tail(extra_tail.as_deref())
            .unwrap_or_default();
        let mut entries = configurable(
            &policy,
            &items,
            self.dynamic_instructions.0.is_some(),
            project.as_ref(),
        );
        dynamic(&mut entries, &run, &base, &prefix, &base_tail);
        let data = Measurements {
            items: &items,
            policy: &policy,
            run: &run,
            base: &base,
            prefix: &prefix,
            base_tail: &base_tail,
            tail: &tail,
            project: project.as_ref(),
            active,
            window: config.max_context_tokens.map(u64::from).filter(|n| *n > 0),
        };
        let summary = data.summary(&entries);
        let segments = data.segments(&summary);
        for row in &mut entries {
            if row.effective_enabled {
                row.share_percent = percent(row.tokens, summary.total_prompt_tokens);
            }
        }
        Ok(PromptSettingsViewDto {
            revision: policy.snapshot.revision,
            project_label: self
                .canonical_root
                .file_name()
                .unwrap_or(self.canonical_root.as_os_str())
                .to_string_lossy()
                .into_owned(),
            entries,
            summary,
            segments,
        })
    }
}
struct Measurements<'a> {
    items: &'a [PromptEntry],
    policy: &'a Policy,
    run: &'a RunContextSnapshot,
    base: &'a str,
    prefix: &'a str,
    base_tail: &'a str,
    tail: &'a str,
    project: Option<&'a InstructionSnapshot>,
    active: Option<&'a InstructionSnapshot>,
    window: Option<u64>,
}
fn overhead(prefix: &str, tail: &str) -> u64 {
    crate::ModelOptions {
        request_prefix: (!prefix.is_empty()).then(|| prefix.to_owned()),
        request_tail: (!tail.is_empty()).then(|| tail.to_owned()),
        ..Default::default()
    }
    .request_overhead_tokens()
}
impl Measurements<'_> {
    fn summary(&self, rows: &[Entry]) -> Summary {
        let system = &self.run.instructions.with_goal;
        let runtime = overhead(self.prefix, self.tail);
        let runtime_only = overhead(self.prefix, self.base_tail);
        let total = tokens(system) + runtime;
        let instructions = self.active.map_or(0, |i| tokens(&i.text));
        let texts = [system.as_str(), self.prefix, self.tail];
        let tools = &self.run.tool_definitions;
        let count = |on| {
            rows.iter()
                .filter(|e| e.configurable && e.effective_enabled == on)
                .count()
        };
        Summary {
            total_prompt_tokens: total,
            static_prompt_tokens: tokens(self.base),
            project_instructions_tokens: instructions,
            workflow_and_guidance_tokens: tokens(system)
                .saturating_sub(tokens(self.base))
                .saturating_add(runtime.saturating_sub(runtime_only)),
            runtime_context_tokens: runtime_only.saturating_sub(instructions),
            tool_schemas_tokens: estimate_request_tokens(None, &[], tools),
            tool_count: tools.len(),
            saved_by_disabled_tokens: self.all_enabled().saturating_sub(total),
            total_bytes: texts.iter().map(|t| t.len()).sum(),
            total_chars: texts.iter().map(|t| t.chars().count()).sum(),
            enabled_configurable_count: count(true),
            disabled_configurable_count: count(false),
            context_window_tokens: self.window,
            prompt_share_percent: self.window.map(|w| percent(total, w)),
            estimator: context::estimator(),
            memory_budget_bytes: crate::memory::MAX_INJECTION_BYTES,
        }
    }
    fn all_enabled(&self) -> u64 {
        let all = PromptRegistry::assemble(self.items, &BTreeSet::new());
        let all_system = super::super::run_context::strip_todo_guidance(
            all.system,
            self.run.todo_guidance_omitted,
        );
        let rest = added(self.base, &self.run.instructions.with_goal);
        let system = crate::plan_mode::compose_workflow_instructions(all_system, Some(rest));
        let mut runtime = self.run.runtime_context.clone();
        runtime.plugins = all.context;
        let prefix = runtime
            .snapshot(self.project.cloned())
            .request_prefix()
            .unwrap_or_default();
        tokens(&system) + overhead(&prefix, self.tail)
    }
    fn segments(&self, s: &Summary) -> Vec<Segment> {
        // Attribute separators and JSON framing by incremental cost, once per request.
        let through = |order| {
            super::super::run_context::strip_todo_guidance(
                PromptRegistry::assemble(
                    &self.items[..self.items.partition_point(|e| e.order <= order)],
                    &self.policy.disabled,
                )
                .system,
                self.run.todo_guidance_omitted,
            )
        };
        let builtins = through(PromptOrder::Presentation);
        let custom = through(PromptOrder::ProjectCustom);
        let mut runtime = self.run.runtime_context.clone();
        runtime.plugins.clear();
        let bare = runtime
            .snapshot(self.active.cloned())
            .request_prefix()
            .unwrap_or_default();
        let builtin_tokens = tokens(&builtins);
        let custom_tokens = tokens(&custom);
        let ext = tokens(self.base)
            .saturating_sub(custom_tokens)
            .saturating_add(tokens(self.prefix).saturating_sub(tokens(&bare)));
        let ext_bytes = self
            .base
            .len()
            .saturating_sub(custom.len())
            .saturating_add(self.prefix.len().saturating_sub(bare.len()));
        let project = self.active.map_or(0, |i| i.text.len());
        let mut rows = Vec::new();
        // Independently rounded estimates can exceed the assembled cost. Allocate
        // only the remaining budget and give the final layer the exact remainder.
        let mut remaining_tokens = s.total_prompt_tokens;
        let mut remaining_bytes = s.total_bytes;
        for (category, tokens, bytes) in [
            ("builtin", builtin_tokens, builtins.len()),
            (
                "custom",
                custom_tokens.saturating_sub(builtin_tokens),
                custom.len().saturating_sub(builtins.len()),
            ),
            ("extension", ext, ext_bytes),
            ("instructions", s.project_instructions_tokens, project),
            ("dynamic", s.total_prompt_tokens, s.total_bytes),
        ] {
            let tokens = tokens.min(remaining_tokens);
            let bytes = bytes.min(remaining_bytes);
            remaining_tokens = remaining_tokens.saturating_sub(tokens);
            remaining_bytes = remaining_bytes.saturating_sub(bytes);
            rows.push(Segment {
                category,
                tokens,
                bytes,
                share_percent: percent(tokens, s.total_prompt_tokens),
            });
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_settings_segments_stay_within_the_assembled_budget() {
        let (root, mut host, first, _) =
            crate::application::host_tests::fixture("prompt-segment-budget");
        let project = host.attach(first).unwrap();
        {
            let app = project.lock().unwrap();
            let policy = app.prompt_policy().unwrap();
            let items = app.prompts.entries();
            let frozen = PromptRegistry::assemble(&items, &policy.disabled);
            let base = frozen.system.clone();
            let (config, _) = app.model_state().unwrap();
            let (run, _) = app.inspect_context(&config, frozen).unwrap();
            let instructions = InstructionSnapshot {
                text: "project context".into(),
                digest: String::new(),
                sources: vec![],
            };
            let prefix = run
                .runtime_context
                .snapshot(Some(instructions.clone()))
                .request_prefix()
                .unwrap();
            let data = Measurements {
                items: &items,
                policy: &policy,
                run: &run,
                base: &base,
                prefix: &prefix,
                base_tail: "",
                tail: "",
                project: Some(&instructions),
                active: Some(&instructions),
                window: None,
            };
            let mut summary = data.summary(&[]);
            // Model an aggregate one unit smaller than the independent estimates.
            summary.total_prompt_tokens = tokens(&base) + tokens(&instructions.text) - 1;
            summary.total_bytes = base.len() + instructions.text.len() - 1;
            let rows = data.segments(&summary);
            let dynamic = rows.iter().find(|row| row.category == "dynamic").unwrap();
            assert_eq!((dynamic.tokens, dynamic.bytes), (0, 0));
            assert_eq!(
                rows.iter().map(|r| r.tokens).sum::<u64>(),
                summary.total_prompt_tokens
            );
            assert_eq!(
                rows.iter().map(|r| r.bytes).sum::<usize>(),
                summary.total_bytes
            );
            // A shorter measured prefix must not turn into a huge extension.
            let smaller = Measurements {
                base: "",
                prefix: "",
                ..data
            };
            let rows = smaller.segments(&summary);
            let ext = rows.iter().find(|row| row.category == "extension").unwrap();
            assert_eq!((ext.tokens, ext.bytes), (0, 0));
        }
        drop(project);
        host.close().unwrap();
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }
}
