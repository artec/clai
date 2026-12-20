//! The pinned journal vocabulary: one seat selects validation, surface and replay.
//! Envelope-only means preserved without interpreting its payload. New required
//! DSH metadata belongs here; it does not require a replay skip-list change.
pub(crate) mod conversation_summary;
mod maintenance;
pub(crate) mod rewind;
mod run_events;
pub(crate) mod search;
mod validation;
use crate::session::event::SessionEvent;
pub(crate) use run_events::run_event_seats;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReplayKind {
    Skip,
    TurnStart,
    UserMessage,
    AssistantMessage,
    ApprovalAsked,
    ApprovalDecided,
    ToolCall,
    ToolResult,
    Retry,
    ModelFailover,
    TurnEnd,
    Compaction,
}

type PayloadValidator = fn(&SessionEvent, u32) -> Result<(), String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobPhase {
    Registered,
    Settled,
}
impl JobPhase {
    pub(crate) fn event_name(self) -> &'static str {
        EVENTS
            .iter()
            .find(|s| s.job_phase == Some(self))
            .expect("job phase seat")
            .name
    }
}

type SurfaceProjector =
    fn(&mut crate::session::surface::Surface, &SessionEvent, &[SessionEvent]) -> Result<(), String>;

pub(crate) struct EventSpec {
    pub name: &'static str,
    pub surface: bool,
    pub replay: ReplayKind,
    pub retired_in_v2: bool,
    pub starts_step: bool,
    pub job_phase: Option<JobPhase>,
    pub inspection: InspectionKind,
    validate: Option<PayloadValidator>,
    project: Option<SurfaceProjector>,
}

/// Additional read-only inspection facts; vocabulary stays in the seat table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum InspectionKind {
    #[default]
    None,
    StepStart,
    Request,
    Approval,
}

/// Vocabulary birth/death by format generation (pinned upstream fact: DSH's
/// per-generation `known-event-types.ts`). These types exist only from
/// format v3 (DSH 0.1.5); in older-generation logs they take the
/// unknown-type channel (ignorable stays opaque, required refuses).
const KNOWN_FROM_V3: [&str; 5] = [
    "deliverables/presented",
    "subagent/catalog",
    "system/message",
    "tool/ptc-dispatch",
    "tool/ptc-dispatch-start",
];

/// The upstream released-V3 list already includes image/offload and
/// workspace/changes. DSH 0.2.1-rc.2 (687f282e8625) additionally writes
/// required cwd/job records within V4: its current catalog restores with
/// the HEAD vocabulary although the frozen V4 list did not change.
const KNOWN_FROM_V4: [&str; 4] = [
    "developer/message",
    "job/registered",
    "job/settled",
    "working-directory/change",
];

/// Released types retired by format v3: the predecessor PTC names. In v3
/// logs a required occurrence refuses (an opaque source extension must not
/// acquire current lifecycle meaning through any path); an ignorable one
/// stays opaque without payload interpretation (v2-to-v3 README,
/// "PTC vocabulary" + native V3 admission).
const RETIRED_BY_V3: [&str; 2] = ["tool/code-dispatch", "tool/code-dispatch-start"];

/// The seat exists, but not for this log's generation. `required_refusal`
/// reports the admission error for a non-ignorable occurrence; ignorable
/// occurrences stay envelope-only (never payload-interpreted).
pub(crate) fn outside_generation_window(
    event_type: &str,
    version: u32,
) -> Option<AdmissionRefusal> {
    if version < 3 && KNOWN_FROM_V3.contains(&event_type) {
        return Some(AdmissionRefusal::ForeignToGeneration);
    }
    if version < 4 && KNOWN_FROM_V4.contains(&event_type) {
        return Some(AdmissionRefusal::ForeignToGeneration);
    }
    if version >= 3 && RETIRED_BY_V3.contains(&event_type) {
        return Some(AdmissionRefusal::RetiredByGeneration);
    }
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AdmissionRefusal {
    /// The type is younger than this log's generation.
    ForeignToGeneration,
    /// The type was retired by (or before) this log's generation.
    RetiredByGeneration,
}
impl EventSpec {
    pub(crate) fn validate(&self, event: &SessionEvent, version: u32) -> Result<(), String> {
        match self.validate {
            Some(validate) => validate(event, version),
            None => Ok(()),
        }
    }
}
pub(crate) fn project_message_event(
    surface: &mut crate::session::surface::Surface,
    event: &SessionEvent,
    earlier: &[SessionEvent],
) -> Result<(), String> {
    match event_spec(&event.event_type).and_then(|spec| spec.project) {
        Some(project) => project(surface, event, earlier),
        None => Ok(()),
    }
}
macro_rules! vocabulary {
    (@inspection) => { InspectionKind::None };
    (@inspection $kind:ident) => { InspectionKind::$kind };
    (@project) => {None};
    (@project $project:path) => {Some($project)};
    (@job) => {None};
    (@job $phase:ident) => {Some(JobPhase::$phase)};
    ($( $name:expr => ($validate:expr, $surface:literal, $replay:ident, $retired:literal $(, $step:literal $(, $job:ident)?)? $(; $project:path)?) $(@ $inspection:ident)? ),* $(,)?) => {
        pub(crate) const KNOWN_EVENT_TYPES: &[&str] = &[$($name),*];
        const EVENTS: &[EventSpec] = &[$(EventSpec {
            name: $name, validate: $validate, surface: $surface,
            replay: ReplayKind::$replay, retired_in_v2: $retired,
            starts_step: false $(|| $step)?,
            job_phase: vocabulary!(@job $($($job)?)?),
            inspection: vocabulary!(@inspection $($inspection)?),
            project: vocabulary!(@project $($project)?),
        }),*];
    };
}
vocabulary! {
    "agent-preset/selected" => (None, false, Skip, false),
    conversation_summary::EVENT => (Some(conversation_summary::validate), false, Skip, false),
    "clat/plan/change" => (Some(validation::plan_document), false, Skip, false),
    "clat/model-failover" => (Some(validation::model_failover), false, ModelFailover, false),
    "clat/budget" => (None, false, Skip, false),
    "clat/task" => (Some(validation::task), false, Skip, false),
    "clat/subagent" => (Some(validation::subagent), false, Skip, false),
    "agent/inbox/spliced" => (None, false, Skip, false),
    "approval/asked" => (Some(validation::approval), false, ApprovalAsked, false) @ Approval,
    "approval/decided" => (Some(validation::approval), false, ApprovalDecided, false),
    "approval/policy" => (None, false, Skip, false),
    "assistant/attempt" => (Some(validation::assistant_attempt), false, Skip, false),
    "assistant/chunk" => (Some(validation::assistant_chunk), false, Skip, true),
    "assistant/message" => (Some(validation::assistant_message), true, AssistantMessage, false),
    "command/done" => (None, false, Skip, false),
    "command/run" => (None, false, Skip, false),
    "compaction/end" => (Some(validation::compaction), false, Skip, false),
    "compaction/prune" => (Some(maintenance::prune_payload), false, Skip, false; maintenance::prune),
    "compaction/start" => (Some(validation::compaction), false, Skip, false),
    "compaction/summary" => (Some(validation::summary), false, Compaction, false),
    "deliverables/presented" => (None, false, Skip, false),
    "developer/message" => (Some(validation::developer_message), true, Skip, false),
    "feedback/message-delete" => (None, false, Skip, false),
    "feedback/message-put" => (None, false, Skip, false),
    "feedback/record" => (None, false, Skip, false),
    "goal/change" => (Some(validation::goal), false, Skip, false),
    "hook/invoked" => (None, false, Skip, false),
    "hook/result" => (None, false, Skip, false),
    "image/offload" => (Some(maintenance::offload_payload), false, Skip, false; maintenance::offload),
    "job/registered" => (Some(validation::job_registered), false, Skip, false, false, Registered),
    "job/settled" => (Some(validation::job_settled), false, Skip, false, false, Settled),
    "llm/retry" => (None, false, Retry, false),
    "llm/retry-started" => (None, false, Skip, false),
    "model/selection" => (None, false, Skip, false),
    "permission/preset" => (None, false, Skip, false),
    "plan/mode" => (Some(validation::plan), false, Skip, false),
    "request/context" => (None, false, Skip, false),
    "request/header" => (Some(validation::header), false, Skip, false) @ Request,
    "sandbox/mode" => (Some(validation::sandbox), false, Skip, false),
    "schedule/change" => (None, false, Skip, false),
    "session-log-deepseek/delivery-accepted" => (None, false, Skip, false),
    "session/end-seed" => (None, false, Skip, false),
    "session/title" => (Some(validation::title), false, Skip, false),
    "session/title-llm-request" => (None, false, Skip, false),
    "step/end" => (Some(validation::step), false, Skip, false),
    "step/start" => (Some(validation::step), false, Skip, false, true) @ StepStart,
    "subagent/catalog" => (None, false, Skip, false),
    "subagent/model-selection-policy" => (None, false, Skip, false),
    "subagent/descriptor" => (Some(validation::descriptor), false, Skip, false),
    "system/message" => (Some(validation::system_message), true, Skip, false),
    "team/member" => (None, false, Skip, false),
    "team/message/delivered" => (None, false, Skip, false),
    "team/message/queued" => (None, false, Skip, false),
    "team/task" => (None, false, Skip, false),
    "todo/write" => (Some(validation::todo), false, Skip, false),
    "tool-workflow/agent-end" => (None, false, Skip, false),
    "tool-workflow/agent-start" => (None, false, Skip, false),
    "tool-workflow/run-end" => (None, false, Skip, false),
    "tool-workflow/run-start" => (None, false, Skip, false),
    "tool/call" => (Some(validation::tool_call), false, ToolCall, false),
    "tool/code-dispatch" => (None, false, Skip, false),
    "tool/code-dispatch-start" => (None, false, Skip, false),
    "tool/ptc-dispatch" => (None, false, Skip, false),
    "tool/ptc-dispatch-start" => (None, false, Skip, false),
    "tool/result" => (Some(validation::tool_result), true, ToolResult, false),
    "turn/end" => (Some(validation::turn), false, TurnEnd, false),
    "turn/start" => (Some(validation::turn), false, TurnStart, false),
    "user/message" => (Some(validation::user_message), true, UserMessage, false),
    "web/deepseek-search-llm-request" => (None, false, Skip, false),
    "working-directory/change" => (Some(validation::working_directory), false, Skip, false),
    "workspace/changes" => (None, false, Skip, false),
}

/// The five released surface types. `system/message` joins with v3 (DSH
/// 0.1.5); `developer/message` joins with v4. The system prompt remains
/// surface node zero, the protected head.
pub(crate) const SURFACE_EVENT_TYPES: [&str; 5] = [
    "system/message",
    "developer/message",
    "user/message",
    "assistant/message",
    "tool/result",
];
pub(crate) const RETIRED_EVENT_TYPES: [&str; 2] = ["request/header-delta", "mode/set"];
pub(crate) fn event_spec(event_type: &str) -> Option<&'static EventSpec> {
    EVENTS.iter().find(|spec| spec.name == event_type)
}
pub(crate) fn is_surface_type(event_type: &str) -> bool {
    event_spec(event_type).is_some_and(|spec| spec.surface)
}
pub fn is_known_type(event_type: &str) -> bool {
    event_spec(event_type).is_some()
}
pub(crate) fn replay_kind(event_type: &str) -> ReplayKind {
    event_spec(event_type).map_or(ReplayKind::Skip, |spec| spec.replay)
}

/// A DSH model-context replacement carrier, never a human-authored chat message.
/// A surface-only content rewrite is maintenance, never a second execution.
pub(crate) fn is_tool_result_replacement(event: &SessionEvent) -> bool {
    event_spec(&event.event_type).is_some_and(|spec| spec.replay == ReplayKind::ToolResult)
        && matches!(
            event.surface_op,
            Some(crate::session::event::SurfaceOp::Replace { .. })
        )
}

/// Internal model context carried on the user channel in DSH.
pub(crate) fn is_model_context_message(event: &SessionEvent) -> bool {
    replay_kind(&event.event_type) == ReplayKind::UserMessage
        && matches!(
            user_source_kind(event),
            Some(
                "compact-checkpoint"
                    | "time-context"
                    | "agent-instructions"
                    | "runtime-context"
                    | "skill-catalog"
                    | "model-selection"
            )
        )
}

pub(crate) fn is_context_checkpoint(event: &SessionEvent) -> bool {
    replay_kind(&event.event_type) == ReplayKind::UserMessage
        && user_source_kind(event) == Some("compact-checkpoint")
}

fn user_source_kind(event: &SessionEvent) -> Option<&str> {
    event
        .data
        .pointer("/source/kind")
        .and_then(serde_json::Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_covers_the_pinned_vocabulary_and_surface_subset() {
        // The upstream set is sorted; every entry is known and the surface
        // subset is exactly the five released message types, including
        // the protected system head and V4 developer messages.
        // The 71st seat is the opt-in failover audit event
        // "clat/model-failover" (four gates: failover_tests).
        assert_eq!(KNOWN_EVENT_TYPES.len(), 71);
        assert_eq!(
            KNOWN_EVENT_TYPES
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            71,
            "each vocabulary seat must be unique"
        );
        assert!(is_known_type("user/message"));
        assert!(is_known_type("compaction/summary"));
        assert!(!is_known_type("future/thing"));
        for kind in SURFACE_EVENT_TYPES {
            assert!(is_surface_type(kind));
        }
        assert!(!is_surface_type("assistant/chunk"));
        assert!(is_known_type("assistant/attempt"));
        assert!(!is_known_type("request/header-delta"));
        // DV-5：DSH 0.1.2-alpha.4+ 的 3 个 v0 必填事件（822d735356）。
        assert!(is_known_type("model/selection"));
        assert!(is_known_type("session-log-deepseek/delivery-accepted"));
        assert!(is_known_type("subagent/model-selection-policy"));
        // DW-1：DSH 0.1.3-alpha.2 的 2 个必填评价事件（web 消息评价
        // 无 ignorable 落盘）。
        assert!(is_known_type("feedback/message-put"));
        assert!(is_known_type("feedback/message-delete"));
        // SV：DSH 0.1.5-rc.2 的 V3 词表（+4 类型、PTC 改名双座位）。
        for kind in KNOWN_FROM_V3 {
            assert!(is_known_type(kind), "{kind} must seat");
            assert!(
                outside_generation_window(kind, 2).is_some(),
                "{kind} is foreign to v2 logs"
            );
            assert_eq!(outside_generation_window(kind, 3), None);
        }
        assert_eq!(
            outside_generation_window("developer/message", 3),
            Some(AdmissionRefusal::ForeignToGeneration)
        );
        assert_eq!(outside_generation_window("developer/message", 4), None);
        assert_eq!(outside_generation_window("image/offload", 3), None);
        assert_eq!(outside_generation_window("workspace/changes", 3), None);
        for kind in RETIRED_BY_V3 {
            assert!(is_known_type(kind), "{kind} keeps its v2 seat");
            assert_eq!(outside_generation_window(kind, 2), None);
            assert_eq!(
                outside_generation_window(kind, 3),
                Some(AdmissionRefusal::RetiredByGeneration)
            );
        }
    }
}

#[cfg(test)]
mod maintenance_tests;
