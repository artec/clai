//! Provider-neutral context pressure: configured model window is authoritative.
//! Output is reserved once; no endpoint, error text, or tier cache can change it.
use super::{ModelConfig, ModelItem};
use crate::tool::ToolDefinition;

/// 自动压缩比例封顶（大窗口如 1M 最高至 95%；刻意偏离 DSH 的 80% 固定比例，
/// 见 `docs/research/dsh-compaction-threshold-deviation.md`）。
const MAX_THRESHOLD_PERCENT: u64 = 95;
/// 基于消息可用空间（`W - O`）的渐进安全缓冲比例，兼顾单步工具结果与估算误差。
const HEADROOM_PERCENT: u64 = 6;
const MIN_HEADROOM_TOKENS: u64 = 512;
const MAX_HEADROOM_TOKENS: u64 = 32_768;
/// 尾部保留硬封顶：大窗口避免按 16% 线性拖带 80K~157K 原始尾巴（中小窗口保持 16%）。
const MAX_RETAIN_TOKENS: u64 = 16_384;
/// 触发付费摘要后的迟滞压透低水位比例与大窗口硬封顶（48K：512K 约 9.6%、1M 约 4.7%）。
const DRAIN_TARGET_PERCENT: u64 = 40;
const MAX_DRAIN_TARGET_TOKENS: u64 = 49_152;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ContextBudget {
    pub threshold: u64,
    pub capacity: u64,
    pub retain: u64,
    pub drain_target: u64,
    pub output: u64,
    pub headroom: u64,
}

impl ContextBudget {
    pub fn resolve(config: &ModelConfig) -> Result<Option<Self>, String> {
        let Some(window) = config.max_context_tokens.map(u64::from) else {
            return Ok(None);
        };
        let output = u64::from(config.compaction_output_reserve());
        let messages = window.checked_sub(output).ok_or(format!(
            "invalid context capacity: output reserve ({output}) exceeds the model window ({window})"
        ))?;
        let overrides = &config.compaction;
        let threshold_percent = overrides
            .threshold_percent
            .map(|p| u64::from(p.clamp(1, 99)))
            .unwrap_or(MAX_THRESHOLD_PERCENT);
        let headroom = match overrides.headroom_percent {
            Some(0) => 0,
            Some(percent) => (messages * u64::from(percent.min(99)) / 100).min(messages),
            None => {
                (messages * HEADROOM_PERCENT / 100).clamp(MIN_HEADROOM_TOKENS, MAX_HEADROOM_TOKENS)
            }
        };
        let threshold = (window * threshold_percent / 100).min(messages.saturating_sub(headroom));
        let retain = overrides
            .retain_tokens
            .unwrap_or_else(|| (messages * 16 / 100).min(MAX_RETAIN_TOKENS))
            .min(messages);
        let drain_percent = overrides
            .drain_target_percent
            .map(|p| u64::from(p.clamp(1, 99)))
            .unwrap_or(DRAIN_TARGET_PERCENT);
        let raw_drain = threshold * drain_percent / 100;
        let drain_target = if overrides.drain_target_percent.is_some() {
            raw_drain
        } else {
            raw_drain.min(MAX_DRAIN_TARGET_TOKENS)
        }
        .max(retain)
        .min(threshold);
        if threshold == 0 || retain >= threshold {
            return Err(format!(
                "invalid context capacity (window {window}, output reserve {output}): reduce \
                 output reserve or increase model window"
            ));
        }
        Ok(Some(Self {
            threshold,
            capacity: messages,
            retain,
            drain_target,
            output,
            headroom,
        }))
    }
}

/// 适配后的最小输出上限：OpenAI Responses 协议要求 `max_output_tokens >= 16`，
/// 满窗时单调收口到该下限，避免发出 `< 16` 触发 400 或在 `room == 0` 时突跳回全额上限。
const MIN_FITTED_OUTPUT_LIMIT: u32 = 16;

/// Keep `max_tokens` inside the unused window. Compaction holds back CLAT's
/// own reply reserve; while more room remains, the request may still ask for
/// the configured ceiling.
pub(crate) fn fit_output_limit(limit: Option<u32>, window: Option<u32>, input: u64) -> Option<u32> {
    let (Some(limit), Some(window)) = (limit, window) else {
        return limit;
    };
    let room = u64::from(window).saturating_sub(input);
    let floor = limit.min(MIN_FITTED_OUTPUT_LIMIT);
    Some(
        limit
            .min(u32::try_from(room).unwrap_or(u32::MAX))
            .max(floor),
    )
}

impl ContextBudget {
    /// 测试专用：二分反解出使 `budget.threshold >= target_threshold` 的最小窗口值，
    /// 避免测试夹具硬编码 `* 5 / 4` 等旧比例系数。
    #[cfg(test)]
    pub(crate) fn window_for_threshold(target_threshold: u64, output_limit: Option<u32>) -> u32 {
        let output = u64::from(output_limit.unwrap_or(4096));
        let mut lo = output.saturating_add(1).min(u64::from(u32::MAX));
        let mut hi = u64::from(u32::MAX);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let config = ModelConfig {
                max_context_tokens: Some(mid as u32),
                output_limit,
                ..Default::default()
            };
            let ok = Self::resolve(&config)
                .ok()
                .flatten()
                .is_some_and(|budget| budget.threshold >= target_threshold);
            if ok {
                hi = mid;
            } else {
                lo = mid.saturating_add(1);
            }
        }
        lo as u32
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RequestMeasurement {
    pub input: u64,
    pub output: u64,
    pub calibrated: bool,
}
impl RequestMeasurement {
    pub fn new(
        config: &ModelConfig,
        instructions: Option<&str>,
        items: &[ModelItem],
        tools: &[ToolDefinition],
    ) -> Self {
        Self {
            input: super::estimate_request_tokens_for_config(
                config,
                instructions,
                items,
                tools,
                None,
            ),
            output: u64::from(config.compaction_output_reserve()),
            calibrated: false,
        }
    }
    pub fn total(&self) -> u64 {
        self.input.saturating_add(self.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase8_budget_scales_and_rejects_invalid_capacity() {
        let mut config = ModelConfig {
            max_context_tokens: Some(4096),
            output_limit: Some(1024),
            ..Default::default()
        };
        let budget = ContextBudget::resolve(&config).unwrap().unwrap();
        assert_eq!(
            (budget.threshold, budget.retain, budget.headroom),
            (2560, 491, 512)
        );
        config.output_limit = Some(4096);
        assert!(ContextBudget::resolve(&config).is_err());
        config.max_context_tokens = None;
        assert!(ContextBudget::resolve(&config).unwrap().is_none());
    }

    #[test]
    fn actual_grok_47_500k_preset_reserves_clat_output() {
        let mut config = ModelConfig::default();
        crate::presets::preset_by_id("opencode-grok-4.7")
            .unwrap()
            .apply(&mut config);
        let budget = ContextBudget::resolve(&config).unwrap().unwrap();
        assert_eq!(config.max_context_tokens, Some(500_000));
        assert_eq!(budget.output, 32 * 1024);
        assert_eq!(budget.capacity, 500_000 - 32 * 1024);
    }

    /// Preset-managed compaction keeps CLAT's own reply reserve. The vendor
    /// maximum stays the request ceiling, and a user-set Max Output still wins.
    #[test]
    fn preset_compaction_uses_clat_reserve_not_the_vendor_maximum() {
        let mut config = ModelConfig::default();
        crate::presets::preset_by_id("deepseek-v4.1-flash-1214")
            .unwrap()
            .apply(&mut config);
        assert_eq!(config.output_limit, Some(384 * 1024));
        let budget = ContextBudget::resolve(&config).unwrap().unwrap();
        assert_eq!(budget.output, 32 * 1024);
        assert_eq!(budget.threshold, 1_000_000 - 32 * 1024 - 32 * 1024);

        config.overrides.output_limit = crate::Override::Set(384 * 1024);
        config.output_limit = Some(384 * 1024);
        let chosen = ContextBudget::resolve(&config).unwrap().unwrap();
        assert_eq!(chosen.output, 384 * 1024);
        assert_eq!(chosen.threshold, 574_016);
    }

    #[test]
    fn request_output_limit_shrinks_to_the_unused_window() {
        assert_eq!(
            fit_output_limit(Some(384 * 1024), Some(1_000_000), 900_000),
            Some(100_000)
        );
        assert_eq!(
            fit_output_limit(Some(8 * 1024), Some(1_000_000), 100_000),
            Some(8 * 1024)
        );
        assert_eq!(fit_output_limit(Some(4096), None, 900_000), Some(4096));
    }

    /// 判别 P1-1：临近满窗或满窗时不得发出 `< 16` 触发 Responses 400，也不得在 room==0 时突跳回全额上限。
    #[test]
    fn fit_output_limit_clamps_near_full_window_without_jumping_back_to_ceiling() {
        assert_eq!(
            fit_output_limit(Some(384 * 1024), Some(100_000), 99_995),
            Some(MIN_FITTED_OUTPUT_LIMIT)
        );
        assert_eq!(
            fit_output_limit(Some(384 * 1024), Some(100_000), 100_000),
            Some(MIN_FITTED_OUTPUT_LIMIT)
        );
        assert_eq!(
            fit_output_limit(Some(384 * 1024), Some(100_000), 120_000),
            Some(MIN_FITTED_OUTPUT_LIMIT)
        );
        // 显式小上限不被放大超过 limit 本身。
        assert_eq!(fit_output_limit(Some(8), Some(100_000), 99_999), Some(8));
    }

    /// All model windows, including non-powers-of-two, obey the same budget.
    /// The window comes from the selected config; it never inherits a
    /// discovery from the previous request.
    #[test]
    fn configured_context_windows_scale_in_both_directions() {
        let mut config = ModelConfig {
            max_context_tokens: Some(1_048_576),
            output_limit: Some(16_384),
            ..Default::default()
        };
        let large = ContextBudget::resolve(&config).unwrap().unwrap();
        for window in [500_000, 262_144, 131_072, 65_536] {
            config.max_context_tokens = Some(window);
            let budget = ContextBudget::resolve(&config).unwrap().unwrap();
            assert_eq!(budget.capacity + budget.output, u64::from(window));
            assert!(budget.threshold <= budget.capacity);
            assert!(budget.retain < budget.threshold);
            assert!(budget.capacity < large.capacity);
        }
        config.max_context_tokens = Some(1_048_576);
        assert_eq!(ContextBudget::resolve(&config).unwrap().unwrap(), large);
    }

    #[test]
    fn headroom_driven_threshold_scales_past_80_percent_and_caps_at_95_percent() {
        let resolve = |window: u32, output: u32| {
            let config = ModelConfig {
                max_context_tokens: Some(window),
                output_limit: Some(output),
                ..Default::default()
            };
            ContextBudget::resolve(&config).unwrap().unwrap()
        };

        // 128K (O=16K)：安全留足输出与缓冲，约 82.2%。
        let w128 = resolve(131_072, 16_384);
        assert_eq!(w128.headroom, 6_881);
        assert_eq!(w128.threshold, 107_807);

        // 262K (O=16K)：余量驱动约 88.1%，不再被旧 80% 截断。
        let w262 = resolve(262_144, 16_384);
        assert_eq!(w262.headroom, 14_745);
        assert_eq!(w262.threshold, 231_015);
        assert!(w262.threshold > 262_144 * 4 / 5);

        // 1M (O=16K)：安全缓冲封顶 32K，精确触达 95% 比例上限。
        let w1m_16k = resolve(1_048_576, 16_384);
        assert_eq!(w1m_16k.headroom, 32_768);
        assert_eq!(w1m_16k.threshold, 1_048_576 * 95 / 100);

        // 1M (O=32K)：余量驱动 93.8%，留出 32K 输出 + 32K 缓冲共 64K 空间。
        let w1m_32k = resolve(1_048_576, 32_768);
        assert_eq!(w1m_32k.headroom, 32_768);
        assert_eq!(w1m_32k.threshold, 1_048_576 - 32_768 - 32_768);
    }

    /// INV-DC1 判别：大窗口尾部保留封顶 16K、迟滞压透低水位封顶 48K，
    /// 全窗口满足 0 < retain <= drain_target <= threshold <= capacity。
    #[test]
    fn retain_and_drain_target_cap_cleanly_on_large_windows() {
        let resolve = |window: u32, output: u32| {
            let config = ModelConfig {
                max_context_tokens: Some(window),
                output_limit: Some(output),
                ..Default::default()
            };
            ContextBudget::resolve(&config).unwrap().unwrap()
        };

        // 4K 小窗口保持 16% 尾部保留与 40% 压透线。
        let w4k = resolve(4_096, 1_024);
        assert_eq!(w4k.retain, 491);
        assert_eq!(w4k.drain_target, 1_024);

        // 128K (O=16K)：retain 触发 16K 封顶，drain_target 按 40% 约 43K。
        let w128k = resolve(131_072, 16_384);
        assert_eq!(w128k.retain, MAX_RETAIN_TOKENS);
        assert_eq!(w128k.drain_target, w128k.threshold * 40 / 100);

        // 512K 与 1M 大窗口：retain 严格封顶 16K，drain_target 严格封顶 48K。
        for (window, output) in [(512_000, 32_768), (1_048_576, 32_768)] {
            let budget = resolve(window, output);
            assert_eq!(budget.retain, MAX_RETAIN_TOKENS);
            assert_eq!(budget.drain_target, MAX_DRAIN_TARGET_TOKENS);
            assert!(budget.retain <= budget.drain_target);
            assert!(budget.drain_target <= budget.threshold);
            assert!(budget.threshold <= budget.capacity);
        }
    }

    /// PR-12 判别：per-route CompactionOverrides 生效，且缺省时保持 95% 全局基线不变。
    #[test]
    fn compaction_overrides_customize_threshold_headroom_retain_and_drain() {
        let base = ModelConfig {
            max_context_tokens: Some(1_048_576),
            output_limit: Some(16_384),
            ..Default::default()
        };
        let default_budget = ContextBudget::resolve(&base).unwrap().unwrap();
        assert_eq!(default_budget.threshold, 1_048_576 * 95 / 100);

        let custom = ModelConfig {
            compaction: crate::CompactionOverrides {
                threshold_percent: Some(80),
                headroom_percent: Some(5),
                retain_tokens: Some(8_192),
                drain_target_percent: Some(50),
            },
            ..base
        };
        let custom_budget = ContextBudget::resolve(&custom).unwrap().unwrap();
        assert_eq!(custom_budget.threshold, 1_048_576 * 80 / 100);
        assert_eq!(custom_budget.headroom, (1_048_576 - 16_384) * 5 / 100);
        assert_eq!(custom_budget.retain, 8_192);
        assert_eq!(
            custom_budget.drain_target,
            custom_budget.threshold * 50 / 100
        );
    }
}
