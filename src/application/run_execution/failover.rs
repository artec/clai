//! 通用模型故障自动转移与进程内轻量三态熔断器。
//!
//! 仅在 `!delivered && !cancel.is_cancelled()` 且错误属于白名单故障时，
//! 按用户显式授权的备选队列切换路由，绝不修改 `app.model_state()`。

use crate::CancelToken;
use crate::control_storage::ControlStorage;
use crate::goal::HandoffRoute;
use crate::model::{
    ContextBudget, ImageProjectionBudget, Model, ModelConfig, ModelError, ModelErrorKind,
    ModelItem, ModelOptions, ProviderCredentials,
};
use crate::plugins::services::{ConfigStore, ProviderRegistry};
use crate::providers::RetryPolicy;
use crate::run::{FailoverTarget, ModelFailover, ModelFailoverNotice};
use crate::session::recorder::SessionRecorder;
use crate::tool::{ToolAccessPolicy, ToolDefinition, ToolRegistry};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FAILURE_THRESHOLD: u32 = 2;
const BASE_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_COOLDOWN: Duration = Duration::from_secs(300);
const MIN_RETRY_AFTER: Duration = Duration::from_secs(15);
const MAX_CIRCUIT_ENTRIES: usize = 64;
const MAX_SKIPPED_EVENTS: usize = 32;

/// 仅允许可安全重试的瞬态/超时/额度故障触发自动转移；认证、参数、容量、解码与取消绝不切换。
pub(crate) fn is_failover_error(kind: ModelErrorKind) -> bool {
    matches!(
        kind,
        ModelErrorKind::Transport
            | ModelErrorKind::Timeout
            | ModelErrorKind::Server
            | ModelErrorKind::RateLimited
            | ModelErrorKind::QuotaExhausted
    )
}

pub(crate) fn failover_reason_code(kind: ModelErrorKind) -> &'static str {
    match kind {
        ModelErrorKind::Transport | ModelErrorKind::Timeout => "transport",
        ModelErrorKind::Server => "server",
        ModelErrorKind::RateLimited => "rate_limited",
        ModelErrorKind::QuotaExhausted => "quota_exhausted",
        _ => "transport",
    }
}

/// 熔断器路由键：只保存规范化路由与凭证 SHA-256 哈希，绝不保存明文 Key。
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct RouteKey {
    protocol: String,
    endpoint: String,
    model: String,
    key_hash: [u8; 32],
}

impl RouteKey {
    pub(crate) fn from_route(config: &ModelConfig, credentials: &ProviderCredentials) -> Self {
        let endpoint = config
            .endpoint
            .trim()
            .trim_end_matches('/')
            .to_ascii_lowercase();
        let key = credentials.value(0).unwrap_or("").trim();
        let digest = Sha256::digest(key.as_bytes());
        let mut key_hash = [0u8; 32];
        key_hash.copy_from_slice(&digest);
        Self {
            protocol: config.protocol.to_string(),
            endpoint,
            model: config.model.clone(),
            key_hash,
        }
    }
}

#[derive(Clone, Debug)]
struct CircuitEntry {
    consecutive_failures: u32,
    open_until: Option<Instant>,
    cooldown_step: u32,
    probe_in_flight: bool,
    last_touched: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AllowDecision {
    Allowed { half_open_probe: bool },
    Open { retry_in: Duration },
}

/// 进程内跨 Run 共享的轻量三态熔断器（`Closed / Open / HalfOpen`）。
#[derive(Clone, Default)]
pub(crate) struct ModelCircuitBreaker {
    inner: Arc<Mutex<BTreeMap<RouteKey, CircuitEntry>>>,
}

impl ModelCircuitBreaker {
    pub(crate) fn allow(&self, key: &RouteKey, now: Instant) -> AllowDecision {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = map.get_mut(key) else {
            return AllowDecision::Allowed {
                half_open_probe: false,
            };
        };
        entry.last_touched = now;
        let Some(until) = entry.open_until else {
            return AllowDecision::Allowed {
                half_open_probe: false,
            };
        };
        if now < until {
            return AllowDecision::Open {
                retry_in: until.saturating_duration_since(now),
            };
        }
        // 冷却到期进入半开单飞探测：仅允许一个请求通过，避免惊群。
        if entry.probe_in_flight {
            return AllowDecision::Open {
                retry_in: Duration::from_secs(1),
            };
        }
        entry.probe_in_flight = true;
        AllowDecision::Allowed {
            half_open_probe: true,
        }
    }

    pub(crate) fn record_success(&self, key: &RouteKey, now: Instant) {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get_mut(key) {
            entry.consecutive_failures = 0;
            entry.open_until = None;
            entry.cooldown_step = 0;
            entry.probe_in_flight = false;
            entry.last_touched = now;
        }
    }

    pub(crate) fn record_cancelled(&self, key: &RouteKey, now: Instant) {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get_mut(key) {
            entry.probe_in_flight = false;
            entry.last_touched = now;
        }
    }

    pub(crate) fn record_failure(
        &self,
        key: &RouteKey,
        retry_after: Option<Duration>,
        now: Instant,
    ) {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        evict_if_full(&mut map, key);
        let entry = map.entry(key.clone()).or_insert(CircuitEntry {
            consecutive_failures: 0,
            open_until: None,
            cooldown_step: 0,
            probe_in_flight: false,
            last_touched: now,
        });
        entry.last_touched = now;
        let was_probe = std::mem::replace(&mut entry.probe_in_flight, false);
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        if was_probe || entry.consecutive_failures >= FAILURE_THRESHOLD {
            let cooldown = next_cooldown(entry.cooldown_step, retry_after);
            entry.open_until = Some(now + cooldown);
            entry.cooldown_step = entry.cooldown_step.saturating_add(1);
        }
    }
}

fn evict_if_full(map: &mut BTreeMap<RouteKey, CircuitEntry>, keep: &RouteKey) {
    if map.len() < MAX_CIRCUIT_ENTRIES || map.contains_key(keep) {
        return;
    }
    let victim = map
        .iter()
        .filter(|(_, entry)| !entry.probe_in_flight)
        .min_by_key(|(_, entry)| entry.last_touched)
        .map(|(k, _)| k.clone());
    if let Some(victim) = victim {
        map.remove(&victim);
    }
}

fn next_cooldown(step: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(hint) = retry_after {
        return hint.clamp(MIN_RETRY_AFTER, MAX_COOLDOWN);
    }
    let factor = 1u32.checked_shl(step.min(4)).unwrap_or(16);
    BASE_COOLDOWN.saturating_mul(factor).min(MAX_COOLDOWN)
}

/// 故障转移依赖的运行期句柄；与候选路由无关，随一次 Run 冻结。
#[derive(Clone)]
pub(super) struct FailoverDeps {
    pub(super) breaker: ModelCircuitBreaker,
    pub(super) providers: Arc<ProviderRegistry>,
    pub(super) config_store: Arc<dyn ConfigStore>,
    pub(super) control: Arc<ControlStorage>,
    pub(super) cancel: CancelToken,
    pub(super) subagent_service: Option<Arc<crate::subagent::SubagentService>>,
    pub(super) plugin_host: Arc<crate::plugin_host::PluginHostBridge>,
}

/// 一次 Run 冻结的故障转移状态：用户授权的候选路由与依赖句柄。
#[derive(Clone)]
pub(super) struct FailoverSetup {
    pub(super) routes: Vec<HandoffRoute>,
    pub(super) deps: FailoverDeps,
}

/// 从用户全局 `goal_handoff` 设置构造本次 Run 冻结的故障转移候选列表。
/// 仅当 `use_for_failover == true` 且除主模型外存在至少一个已配置可构建备选时返回 `Some`。
pub(super) fn build_failover_setup(
    config: &ModelConfig,
    credentials: &ProviderCredentials,
    deps: FailoverDeps,
) -> Option<FailoverSetup> {
    let settings = deps.control.goal_handoff()?;
    if !settings.use_for_failover || settings.profiles.is_empty() || !config.is_configured() {
        return None;
    }
    let primary_key = RouteKey::from_route(config, credentials);
    let mut routes = vec![HandoffRoute::new(None, config)];
    let mut seen = BTreeSet::new();
    seen.insert(primary_key);
    for source in &settings.profiles {
        let Some((cand_cfg, cand_creds)) = super::handoff_models::load_route(
            deps.config_store.as_ref(),
            deps.control.as_ref(),
            source,
        ) else {
            continue;
        };
        let key = RouteKey::from_route(&cand_cfg, &cand_creds);
        if !cand_cfg.is_configured() || !seen.insert(key) {
            continue;
        }
        if deps.providers.build(&cand_cfg, &cand_creds).is_err() {
            continue;
        }
        let mut route = HandoffRoute::new(
            (!source.starts_with("preset:"))
                .then(|| source.strip_prefix("profile:").unwrap_or(source).to_owned()),
            &cand_cfg,
        );
        route.source = Some(source.clone());
        routes.push(route);
    }
    (routes.len() >= 2).then_some(FailoverSetup { routes, deps })
}

struct PendingPreSwitch {
    config: ModelConfig,
    credentials: ProviderCredentials,
    key: RouteKey,
    half_open_probe: bool,
    close_failed: Option<ModelErrorKind>,
}

pub(super) struct FailoverController {
    setup: FailoverSetup,
    recorder: Arc<Mutex<SessionRecorder>>,
    tools: Arc<ToolRegistry>,
    current_config: ModelConfig,
    current_credentials: ProviderCredentials,
    current_key: RouteKey,
    current_probe: bool,
    pending_pre_switch: Option<PendingPreSwitch>,
    attempted: BTreeSet<RouteKey>,
    attempt_count: usize,
    preflight_done: bool,
    base_tool_access: Option<ToolAccessPolicy>,
    base_tool_definitions: Option<Arc<[ToolDefinition]>>,
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
}

impl FailoverController {
    pub(super) fn new(
        setup: FailoverSetup,
        recorder: Arc<Mutex<SessionRecorder>>,
        tools: Arc<ToolRegistry>,
        config: ModelConfig,
        credentials: ProviderCredentials,
    ) -> Self {
        Self::with_clock(
            setup,
            recorder,
            tools,
            config,
            credentials,
            Arc::new(Instant::now),
        )
    }

    pub(super) fn with_clock(
        setup: FailoverSetup,
        recorder: Arc<Mutex<SessionRecorder>>,
        tools: Arc<ToolRegistry>,
        config: ModelConfig,
        credentials: ProviderCredentials,
        clock: Arc<dyn Fn() -> Instant + Send + Sync>,
    ) -> Self {
        let current_key = RouteKey::from_route(&config, &credentials);
        Self {
            setup,
            recorder,
            tools,
            current_config: config,
            current_credentials: credentials,
            current_key,
            current_probe: false,
            pending_pre_switch: None,
            attempted: BTreeSet::new(),
            attempt_count: 0,
            preflight_done: false,
            base_tool_access: None,
            base_tool_definitions: None,
            clock,
        }
    }

    fn resolve_candidate(
        &self,
        route: &HandoffRoute,
    ) -> Option<(ModelConfig, ProviderCredentials)> {
        let selected = (
            self.current_config.clone(),
            self.current_credentials.clone(),
        );
        super::goal_handoff::resolve_route(
            self.setup.deps.config_store.as_ref(),
            self.setup.deps.control.as_ref(),
            route,
            &selected,
        )
    }

    fn build_model(
        &self,
        config: &ModelConfig,
        credentials: &ProviderCredentials,
    ) -> Result<Box<dyn Model>, ModelError> {
        // 先校验一次即时构造，避免选定已失效候选。
        let _ = self.setup.deps.providers.build(config, credentials)?;
        let providers = Arc::clone(&self.setup.deps.providers);
        let cfg = config.clone();
        let creds = credentials.clone();
        Ok(crate::providers::retry_model_with(
            config.protocol.to_string(),
            config.model.clone(),
            Box::new(move || providers.build(&cfg, &creds)),
            RetryPolicy::for_failover(),
        ))
    }

    fn push_skipped(skipped: &mut Vec<(String, String)>, model: String, reason: &str) {
        if skipped.len() < MAX_SKIPPED_EVENTS {
            skipped.push((model, reason.into()));
        }
    }

    fn capture_base_tools(&mut self, access: &ToolAccessPolicy, definitions: &[ToolDefinition]) {
        if self.base_tool_access.is_none() {
            self.base_tool_access = Some(access.clone());
            self.base_tool_definitions = Some(Arc::from(definitions.to_vec()));
        }
    }

    fn effective_base<'a>(
        &'a self,
        fallback_access: &'a ToolAccessPolicy,
        fallback_defs: &'a [ToolDefinition],
    ) -> (&'a ToolAccessPolicy, &'a [ToolDefinition]) {
        (
            self.base_tool_access.as_ref().unwrap_or(fallback_access),
            self.base_tool_definitions
                .as_deref()
                .unwrap_or(fallback_defs),
        )
    }

    fn evaluate_candidate(
        &self,
        route: &HandoffRoute,
        request: &CandidateRequest<'_>,
        base: (&ToolAccessPolicy, &[ToolDefinition]),
    ) -> Result<Option<(AllowDecision, CandidatePick)>, (String, &'static str)> {
        let (base_access, base_defs) = base;
        let Some((config, credentials)) = self.resolve_candidate(route) else {
            return Err((route.model.clone(), "profile-changed"));
        };
        let key = RouteKey::from_route(&config, &credentials);
        if self.attempted.contains(&key) {
            return Ok(None);
        }
        let (next_access, next_defs) =
            restrict_image_tool(&self.tools, &config, base_defs, base_access);
        let check_defs = next_defs.as_deref().unwrap_or(base_defs);
        let needs_pre_switch_compaction = match compatibility_skip(
            &config,
            request.has_images,
            request.instructions,
            request.items,
            check_defs,
            request.options,
        ) {
            None => false,
            Some("context-capacity") => true,
            Some(reason) => return Err((config.model.clone(), reason)),
        };
        let decision = self.setup.deps.breaker.allow(&key, request.now);
        let Ok(model) = self.build_model(&config, &credentials) else {
            if matches!(
                decision,
                AllowDecision::Allowed {
                    half_open_probe: true
                }
            ) {
                self.setup.deps.breaker.record_cancelled(&key, request.now);
            }
            return Err((config.model.clone(), "profile-unavailable"));
        };
        let half_open_probe = matches!(
            decision,
            AllowDecision::Allowed {
                half_open_probe: true
            }
        );
        Ok(Some((
            decision,
            CandidatePick {
                model,
                config,
                credentials,
                key,
                half_open_probe,
                needs_pre_switch_compaction,
                tool_access: next_access,
                tool_definitions: next_defs,
            },
        )))
    }

    fn release_unused_probe(&self, pick: Option<CandidatePick>, now: Instant) {
        if let Some(pick) = pick
            && pick.half_open_probe
        {
            self.setup.deps.breaker.record_cancelled(&pick.key, now);
        }
    }

    fn choose_candidate(
        &self,
        request: CandidateRequest<'_>,
        tool_access: &ToolAccessPolicy,
        definitions: &[ToolDefinition],
    ) -> (Option<CandidatePick>, Vec<(String, String)>) {
        let base = self.effective_base(tool_access, definitions);
        let mut skipped = Vec::new();
        let mut best_open: Option<(Duration, CandidatePick)> = None;
        let mut first_compact_allowed: Option<CandidatePick> = None;
        let mut best_compact_open: Option<(Duration, CandidatePick)> = None;
        for route in &self.setup.routes {
            match self.evaluate_candidate(route, &request, base) {
                Err((model, reason)) => Self::push_skipped(&mut skipped, model, reason),
                Ok(None) => {}
                Ok(Some((AllowDecision::Allowed { .. }, pick))) => {
                    if !pick.needs_pre_switch_compaction {
                        self.release_unused_probe(first_compact_allowed, request.now);
                        return (Some(pick), skipped);
                    }
                    if first_compact_allowed.is_none() {
                        first_compact_allowed = Some(pick);
                    } else {
                        self.release_unused_probe(Some(pick), request.now);
                    }
                }
                Ok(Some((AllowDecision::Open { retry_in }, pick))) => {
                    Self::push_skipped(&mut skipped, pick.config.model.clone(), "circuit-open");
                    let slot = if pick.needs_pre_switch_compaction {
                        &mut best_compact_open
                    } else {
                        &mut best_open
                    };
                    if slot.as_ref().is_none_or(|(best, _)| retry_in < *best) {
                        *slot = Some((retry_in, pick));
                    }
                }
            }
        }
        if let Some((_, pick)) = best_open {
            self.release_unused_probe(first_compact_allowed, request.now);
            return (Some(pick), skipped);
        }
        if let Some(pick) = first_compact_allowed {
            return (Some(pick), skipped);
        }
        (best_compact_open.map(|(_, pick)| pick), skipped)
    }

    fn commit_route_switch(&mut self, pending: PendingPreSwitch) -> Result<(), String> {
        let strip_view_image = !pending.config.capabilities.accepts_image_tool_results();
        let route_patch = super::super::run_context::route_header(&pending.config);
        {
            let mut recorder = self
                .recorder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(kind) = pending.close_failed {
                recorder.finish_failover_failure(kind)?;
            }
            recorder.switch_model_route(
                &pending.config.protocol.to_string(),
                &pending.config.model,
                route_patch,
                strip_view_image,
            );
        }
        if let Some(service) = &self.setup.deps.subagent_service {
            service.update_model(pending.config.clone(), pending.credentials.clone());
        }
        self.setup
            .deps
            .plugin_host
            .update_run_model(pending.config.clone(), pending.credentials.clone());
        self.current_config = pending.config;
        self.current_credentials = pending.credentials;
        self.current_key = pending.key.clone();
        self.current_probe = pending.half_open_probe;
        self.attempted.insert(pending.key);
        self.attempt_count = self.attempt_count.saturating_add(1);
        Ok(())
    }

    fn apply_pick(
        &mut self,
        pick: CandidatePick,
        reason_kind: &str,
        skipped: Vec<(String, String)>,
        close_failed: Option<ModelErrorKind>,
    ) -> Result<FailoverTarget, String> {
        let model = pick.model;
        let from_model = self.current_config.model.clone();
        let to_model = pick.config.model.clone();
        let next_attempt = self.attempt_count.saturating_add(1);
        let next_options = ModelOptions {
            output_limit: pick.config.output_limit,
            temperature: pick.config.temperature,
            parallel_tool_calls: pick.config.request_parallel_tool_calls(),
            image_projection: Some(ImageProjectionBudget::for_config(&pick.config)),
            request_tail: None,
            ..ModelOptions::default()
        };
        let serving_model = super::super::run_context::serving_model(&pick.config);
        let capabilities = pick.config.capabilities.clone();
        let context_window = pick.config.max_context_tokens;
        let pending = PendingPreSwitch {
            config: pick.config.clone(),
            credentials: pick.credentials.clone(),
            key: pick.key,
            half_open_probe: pick.half_open_probe,
            close_failed,
        };
        if pick.needs_pre_switch_compaction {
            // PR-12：延迟提交至预压缩通过后，避免预压缩失败污染 recorder/subagent/plugin_host。
            self.pending_pre_switch = Some(pending);
        } else {
            self.commit_route_switch(pending)?;
        }
        Ok(FailoverTarget {
            model,
            model_options: next_options,
            capabilities,
            context_window,
            serving_model,
            tool_access: pick.tool_access,
            tool_definitions: pick.tool_definitions,
            config: pick.config,
            credentials: pick.credentials,
            needs_pre_switch_compaction: pick.needs_pre_switch_compaction,
            notice: ModelFailoverNotice {
                from_model,
                to_model,
                reason_kind: reason_kind.into(),
                attempt: next_attempt,
                skipped,
            },
        })
    }
}

/// 一次候选选择所处的请求上下文；预检转移与出错转移两个入口各构造一次。
struct CandidateRequest<'a> {
    now: Instant,
    has_images: bool,
    instructions: Option<&'a str>,
    items: &'a [ModelItem],
    options: &'a ModelOptions,
}

impl<'a> CandidateRequest<'a> {
    fn new(
        now: Instant,
        instructions: Option<&'a str>,
        items: &'a [ModelItem],
        options: &'a ModelOptions,
    ) -> Self {
        Self {
            now,
            has_images: items
                .iter()
                .flat_map(crate::model::model_item_image_parts)
                .next()
                .is_some(),
            instructions,
            items,
            options,
        }
    }
}

struct CandidatePick {
    model: Box<dyn Model>,
    config: ModelConfig,
    credentials: ProviderCredentials,
    key: RouteKey,
    half_open_probe: bool,
    needs_pre_switch_compaction: bool,
    tool_access: Option<ToolAccessPolicy>,
    tool_definitions: Option<Arc<[ToolDefinition]>>,
}

fn compatibility_skip(
    config: &ModelConfig,
    has_images: bool,
    instructions: Option<&str>,
    items: &[ModelItem],
    definitions: &[ToolDefinition],
    options: &ModelOptions,
) -> Option<&'static str> {
    if has_images && !config.capabilities.accepts_image_input() {
        return Some("image-unsupported");
    }
    let Ok(budget) = ContextBudget::resolve(config) else {
        return Some("context-invalid");
    };
    if let Some(budget) = budget {
        let mut target_options = options.clone();
        target_options.image_projection = Some(ImageProjectionBudget::for_config(config));
        let estimated = crate::model::estimate_request_tokens_for_config(
            config,
            instructions,
            items,
            definitions,
            None,
        )
        .saturating_add(target_options.request_overhead_tokens());
        if estimated > budget.capacity {
            return Some("context-capacity");
        }
    }
    None
}

fn restrict_image_tool(
    tools: &ToolRegistry,
    config: &ModelConfig,
    base_definitions: &[ToolDefinition],
    base_access: &ToolAccessPolicy,
) -> (Option<ToolAccessPolicy>, Option<Arc<[ToolDefinition]>>) {
    if !base_definitions
        .iter()
        .any(|tool| tool.name == "view_image")
    {
        return (None, None);
    }
    if config.capabilities.accepts_image_tool_results() {
        return (
            Some(base_access.clone()),
            Some(Arc::from(base_definitions.to_vec())),
        );
    }
    let next_access = base_access.clone().with_view_image(false);
    let next_defs = tools.definitions_for(&next_access).into();
    (Some(next_access), Some(next_defs))
}

impl ModelFailover for FailoverController {
    fn select_initial(
        &mut self,
        instructions: Option<&str>,
        items: &[ModelItem],
        definitions: &[ToolDefinition],
        options: &ModelOptions,
        tool_access: &ToolAccessPolicy,
    ) -> Option<FailoverTarget> {
        if self.preflight_done || self.setup.deps.cancel.is_cancelled() {
            return None;
        }
        self.preflight_done = true;
        self.capture_base_tools(tool_access, definitions);
        let now = (self.clock)();
        match self.setup.deps.breaker.allow(&self.current_key, now) {
            AllowDecision::Allowed { half_open_probe } => {
                self.current_probe = half_open_probe;
                None
            }
            AllowDecision::Open { .. } => {
                self.attempted.insert(self.current_key.clone());
                let (pick, skipped) = self.choose_candidate(
                    CandidateRequest::new(now, instructions, items, options),
                    tool_access,
                    definitions,
                );
                let pick = pick?;
                self.apply_pick(pick, "circuit_open", skipped, None).ok()
            }
        }
    }

    fn failover_on_error(
        &mut self,
        error: &ModelError,
        delivered: bool,
        instructions: Option<&str>,
        items: &[ModelItem],
        definitions: &[ToolDefinition],
        options: &ModelOptions,
        tool_access: &ToolAccessPolicy,
    ) -> Option<FailoverTarget> {
        if delivered || self.setup.deps.cancel.is_cancelled() || !is_failover_error(error.kind()) {
            return None;
        }
        let now = (self.clock)();
        self.capture_base_tools(tool_access, definitions);
        let retry_after = error.retry_hint().map(|hint| hint.retry_after);
        self.current_probe = false;
        self.setup
            .deps
            .breaker
            .record_failure(&self.current_key, retry_after, now);
        self.attempted.insert(self.current_key.clone());
        let (pick, skipped) = self.choose_candidate(
            CandidateRequest::new(now, instructions, items, options),
            tool_access,
            definitions,
        );
        let pick = pick?;
        let reason = failover_reason_code(error.kind());
        self.apply_pick(pick, reason, skipped, Some(error.kind()))
            .ok()
    }

    fn record_success(&mut self) {
        self.current_probe = false;
        self.setup
            .deps
            .breaker
            .record_success(&self.current_key, (self.clock)());
    }

    fn record_cancelled(&mut self) {
        if self.current_probe {
            self.current_probe = false;
            self.setup
                .deps
                .breaker
                .record_cancelled(&self.current_key, (self.clock)());
        }
    }

    fn commit_pre_switch(&mut self) -> Result<(), String> {
        if let Some(pending) = self.pending_pre_switch.take() {
            self.commit_route_switch(pending)?;
        }
        Ok(())
    }

    fn abort_pre_switch(&mut self) {
        if let Some(pending) = self.pending_pre_switch.take()
            && pending.half_open_probe
        {
            self.setup
                .deps
                .breaker
                .record_cancelled(&pending.key, (self.clock)());
        }
    }
}

impl Drop for FailoverController {
    fn drop(&mut self) {
        if let Some(pending) = self.pending_pre_switch.take()
            && pending.half_open_probe
        {
            self.setup
                .deps
                .breaker
                .record_cancelled(&pending.key, (self.clock)());
        }
        if self.current_probe {
            self.setup
                .deps
                .breaker
                .record_cancelled(&self.current_key, (self.clock)());
        }
    }
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;
