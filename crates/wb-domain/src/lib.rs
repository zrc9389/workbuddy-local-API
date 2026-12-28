//! Pure domain types and deterministic business rules. This crate performs no I/O.
pub mod account;
pub mod clock;
pub mod config;
pub mod credit;
pub mod error;
pub mod model;
pub mod net_meter;
pub mod task;

pub use account::{AccountIdentity, AccountRealm, DeviceProfile, HardwarePreset};
pub use clock::{
    Clock, MockClock, SystemClock, cst_date, cst_night_session_key, next_cst_4am,
    next_cst_day_start,
};
pub use config::{AppConfig, LiveConfig, RevisionDomain};
pub use credit::{
    AccountRuntimeStatus, CreditPackage, CreditState, DisplayStatus, LowBalanceAlert,
    RoutingStatus, calc_round_credits_gained, recompute_expiry,
};
pub use error::{
    ErrKind, RateLimitScope, classify_error, classify_rate_limit_scope,
    extract_numeric_business_code, extract_retry_after_secs,
};
pub use model::{Binding, ModelPolicy, NodeSpec, Subscription};
pub use task::{FailureKind, RefreshIntent, SkipReason, TaskKind, TravelOutcome};
