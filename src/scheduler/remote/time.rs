use super::*;

impl From<ScheduleTimeRule> for TimeRule {
    fn from(t: ScheduleTimeRule) -> Self {
        match t {
            ScheduleTimeRule::OnceAt { at_ms } => Self::At { at_ms },
            ScheduleTimeRule::FixedInterval {
                anchor_ms,
                every_ms,
            } => Self::Interval {
                anchor_ms,
                every_ms,
            },
            ScheduleTimeRule::Daily {
                hour,
                minute,
                timezone,
            } => Self::Daily {
                hour,
                minute,
                timezone,
            },
            ScheduleTimeRule::Weekly {
                weekday,
                hour,
                minute,
                timezone,
            } => Self::Weekly {
                weekday,
                hour,
                minute,
                timezone,
            },
        }
    }
}
impl From<TimeRule> for ScheduleTimeRule {
    fn from(t: TimeRule) -> Self {
        match t {
            TimeRule::At { at_ms } => Self::OnceAt { at_ms },
            TimeRule::Interval {
                anchor_ms,
                every_ms,
            } => Self::FixedInterval {
                anchor_ms,
                every_ms,
            },
            TimeRule::Daily {
                hour,
                minute,
                timezone,
            } => Self::Daily {
                hour,
                minute,
                timezone,
            },
            TimeRule::Weekly {
                weekday,
                hour,
                minute,
                timezone,
            } => Self::Weekly {
                weekday,
                hour,
                minute,
                timezone,
            },
        }
    }
}
