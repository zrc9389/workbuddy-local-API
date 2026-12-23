use crate::account::AccountRealm;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Token,
    Checkin,
    Activity,
    Travel,
    Growth,
    Blackcat,
}
impl TaskKind {
    pub const fn eligible(self, realm: AccountRealm) -> bool {
        match self {
            Self::Token => true,
            Self::Checkin | Self::Travel | Self::Growth | Self::Blackcat => {
                matches!(realm, AccountRealm::CnPersonal)
            }
            Self::Activity => matches!(realm, AccountRealm::CnPersonal | AccountRealm::Global),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TravelOutcome {
    None,
    Departed,
    AdoptSubmitted,
    Claimed,
    DailyExhausted,
    ClaimedAndDeparted,
    AlreadyDoneInPeriod,
    Waiting,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    Disabled,
    NodeUnbound,
    DeletionPending,
    OutsideWindow,
    Concurrent,
    Cooling,
    AlreadyDoneInPeriod,
    DowntimeMissed,
    GrowthEmpty,
    NoPermission,
    NotEligible,
    Expired,
    PreExpired,
    TokenFailed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Network,
    Timeout,
    Upstream,
    Permanent,
    Unauthorized,
    RateLimited,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "task")]
pub enum RefreshIntent {
    None,
    OncePerDay(TaskKind),
    UncappedAfterTask,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskExecutionOutcome {
    pub succeeded: bool,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub credits_delta: i64,
    #[serde(default)]
    pub travel: Option<TravelOutcome>,
    #[serde(default)]
    pub skip: Option<SkipReason>,
    #[serde(default)]
    pub failure: Option<FailureKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrive_at: Option<DateTime<Utc>>,
}
impl Default for TaskExecutionOutcome {
    fn default() -> Self {
        Self {
            succeeded: false,
            verified: false,
            credits_delta: 0,
            travel: None,
            skip: None,
            failure: None,
            arrive_at: None,
        }
    }
}
impl RefreshIntent {
    pub fn decide(task: TaskKind, realm: AccountRealm, outcome: TaskExecutionOutcome) -> Self {
        if !task.eligible(realm) {
            return Self::None;
        }
        if outcome.skip == Some(SkipReason::AlreadyDoneInPeriod) {
            return if matches!(
                task,
                TaskKind::Checkin
                    | TaskKind::Activity
                    | TaskKind::Travel
                    | TaskKind::Growth
                    | TaskKind::Blackcat
            ) {
                Self::OncePerDay(task)
            } else {
                Self::None
            };
        }
        if task == TaskKind::Travel {
            return match outcome.travel {
                Some(TravelOutcome::Departed | TravelOutcome::AdoptSubmitted) => {
                    Self::UncappedAfterTask
                }
                Some(
                    TravelOutcome::Claimed
                    | TravelOutcome::DailyExhausted
                    | TravelOutcome::ClaimedAndDeparted
                    | TravelOutcome::AlreadyDoneInPeriod,
                ) => Self::OncePerDay(task),
                None | Some(TravelOutcome::None)
                    if outcome.succeeded || outcome.credits_delta > 0 =>
                {
                    if outcome.verified {
                        Self::OncePerDay(task)
                    } else {
                        Self::UncappedAfterTask
                    }
                }
                _ => Self::None,
            };
        }
        if outcome.skip == Some(SkipReason::GrowthEmpty) {
            return if task == TaskKind::Growth {
                Self::OncePerDay(task)
            } else {
                Self::None
            };
        }
        if !outcome.succeeded {
            return Self::None;
        }
        match task {
            TaskKind::Token => Self::None,
            TaskKind::Checkin => Self::OncePerDay(task),
            TaskKind::Activity
                if realm == AccountRealm::CnPersonal
                    && (outcome.verified || outcome.credits_delta > 0) =>
            {
                Self::OncePerDay(task)
            }
            TaskKind::Activity => Self::None,
            TaskKind::Travel => Self::None,
            TaskKind::Growth => Self::OncePerDay(task),
            TaskKind::Blackcat => Self::OncePerDay(task),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountRealm::*;
    #[test]
    fn realm_gate_fixes_global_checkin() {
        assert!(TaskKind::Token.eligible(Global));
        assert!(!TaskKind::Checkin.eligible(Global));
        assert!(TaskKind::Activity.eligible(Global));
        assert!(!TaskKind::Travel.eligible(Global));
        assert!(TaskKind::Token.eligible(Enterprise));
    }
    #[test]
    fn refresh_paths_are_strongly_typed() {
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    travel: Some(TravelOutcome::Departed),
                    ..Default::default()
                }
            ),
            RefreshIntent::UncappedAfterTask
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    travel: Some(TravelOutcome::DailyExhausted),
                    ..Default::default()
                }
            ),
            RefreshIntent::OncePerDay(TaskKind::Travel)
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    succeeded: true,
                    verified: false,
                    ..Default::default()
                }
            ),
            RefreshIntent::UncappedAfterTask
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    succeeded: true,
                    verified: true,
                    ..Default::default()
                }
            ),
            RefreshIntent::OncePerDay(TaskKind::Travel)
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Activity,
                CnPersonal,
                TaskExecutionOutcome {
                    succeeded: true,
                    verified: true,
                    ..Default::default()
                }
            ),
            RefreshIntent::OncePerDay(TaskKind::Activity)
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Growth,
                CnPersonal,
                TaskExecutionOutcome {
                    skip: Some(SkipReason::GrowthEmpty),
                    ..Default::default()
                }
            ),
            RefreshIntent::OncePerDay(TaskKind::Growth)
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    skip: Some(SkipReason::AlreadyDoneInPeriod),
                    ..Default::default()
                }
            ),
            RefreshIntent::OncePerDay(TaskKind::Travel)
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    succeeded: true,
                    verified: false,
                    ..Default::default()
                }
            ),
            RefreshIntent::UncappedAfterTask
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Travel,
                CnPersonal,
                TaskExecutionOutcome {
                    succeeded: true,
                    verified: true,
                    ..Default::default()
                }
            ),
            RefreshIntent::OncePerDay(TaskKind::Travel)
        );
        assert_eq!(
            RefreshIntent::decide(
                TaskKind::Activity,
                Global,
                TaskExecutionOutcome {
                    verified: true,
                    ..Default::default()
                }
            ),
            RefreshIntent::None
        );
    }
}
