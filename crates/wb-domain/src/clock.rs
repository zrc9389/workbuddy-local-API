use chrono::{DateTime, Duration, FixedOffset, NaiveDate, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicI64, Ordering};

const CST_OFFSET_SECONDS: i32 = 8 * 60 * 60;
/// Injectable wall clock. Returned instants are UTC; calendar helpers apply CST explicitly.
pub trait Clock: Send + Sync {
    fn now_utc(&self) -> DateTime<Utc>;
}
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }
}
#[derive(Debug, Clone)]
pub struct MockClock {
    unix_millis: std::sync::Arc<AtomicI64>,
}
impl MockClock {
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            unix_millis: std::sync::Arc::new(AtomicI64::new(now.timestamp_millis())),
        }
    }
    pub fn set(&self, now: DateTime<Utc>) {
        self.unix_millis
            .store(now.timestamp_millis(), Ordering::SeqCst);
    }
    pub fn advance(&self, duration: Duration) {
        self.unix_millis
            .fetch_add(duration.num_milliseconds(), Ordering::SeqCst);
    }
}
impl Default for MockClock {
    fn default() -> Self {
        Self::new(DateTime::UNIX_EPOCH)
    }
}
impl Clock for MockClock {
    fn now_utc(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(self.unix_millis.load(Ordering::SeqCst))
            .unwrap_or(DateTime::UNIX_EPOCH)
    }
}
pub fn cst_date(now: DateTime<Utc>) -> NaiveDate {
    now.with_timezone(&FixedOffset::east_opt(CST_OFFSET_SECONDS).expect("valid CST offset"))
        .date_naive()
}
fn cst_instant(date: NaiveDate, hour: u32) -> DateTime<Utc> {
    FixedOffset::east_opt(CST_OFFSET_SECONDS)
        .expect("valid CST offset")
        .from_local_datetime(&date.and_hms_opt(hour, 0, 0).expect("valid hour"))
        .single()
        .expect("fixed offset is unambiguous")
        .with_timezone(&Utc)
}
pub fn next_cst_day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    cst_instant(cst_date(now) + Duration::days(1), 0)
}
pub fn next_cst_4am(now: DateTime<Utc>) -> DateTime<Utc> {
    let today = cst_date(now);
    let today_start = cst_instant(today, 4);
    if now < today_start {
        today_start
    } else {
        cst_instant(today + Duration::days(1), 4)
    }
}
/// Night work from 23:00 through 07:59 shares the starting CST calendar date (00:00–07:59 maps to the preceding CST date).
pub fn cst_night_session_key(now: DateTime<Utc>) -> NaiveDate {
    let local =
        now.with_timezone(&FixedOffset::east_opt(CST_OFFSET_SECONDS).expect("valid CST offset"));
    let date = local.date_naive();
    if local.hour() < 8 {
        date - Duration::days(1)
    } else {
        date
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockSnapshot {
    pub utc_millis: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }
    #[test]
    fn cst_day_boundaries_are_explicit() {
        assert_eq!(cst_date(utc(2025, 1, 1, 16, 0)).to_string(), "2025-01-02");
        assert_eq!(
            next_cst_day_start(utc(2025, 1, 1, 16, 0)),
            utc(2025, 1, 2, 16, 0)
        );
        assert_eq!(
            next_cst_day_start(utc(2025, 1, 1, 15, 59)),
            utc(2025, 1, 1, 16, 0)
        );
    }
    #[test]
    fn next_four_am_and_night_key_handle_midnight() {
        assert_eq!(
            next_cst_4am(utc(2025, 1, 1, 19, 59)),
            utc(2025, 1, 1, 20, 0)
        );
        assert_eq!(next_cst_4am(utc(2025, 1, 1, 20, 0)), utc(2025, 1, 2, 20, 0));
        assert_eq!(
            cst_night_session_key(utc(2025, 1, 1, 16, 0)).to_string(),
            "2025-01-01"
        );
        assert_eq!(
            cst_night_session_key(utc(2025, 1, 1, 16, 59)).to_string(),
            "2025-01-01"
        );
        assert_eq!(
            cst_night_session_key(utc(2024, 12, 31, 23, 59)).to_string(),
            "2024-12-31"
        );
        assert_eq!(
            cst_night_session_key(utc(2025, 1, 1, 0, 0)).to_string(),
            "2025-01-01"
        );
    }
    #[test]
    fn mock_clock_is_shared_and_injectable() {
        let c = MockClock::new(utc(2025, 1, 1, 0, 0));
        let copy = c.clone();
        copy.advance(Duration::seconds(2));
        assert_eq!(c.now_utc(), utc(2025, 1, 1, 0, 0) + Duration::seconds(2));
    }
}
