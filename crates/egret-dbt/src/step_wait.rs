//! R1.5 PR 2: the `wait.time` step.
//!
//! Waits for `duration_s` seconds, or until the next `until` (`HH:MM`) in `timezone`
//! (default UTC). It holds no connection and no secret; the wait ends early only when the
//! future is dropped (a cancel). A wait that would outlast the step's `timeout_s` ends at
//! the timeout as `timed_out`, as every other step does.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveTime, TimeZone, Utc};
use egret_dbt_api::{DbtStepKind, DbtStepType};
use serde_json::{json, Value};

use crate::step_exec::{StepCtx, StepExecutor, StepOutput};

pub struct WaitTimeStep;

/// How long to wait from `now`, or why the params say nothing sensible.
pub fn wait_for(params: &Value, now: DateTime<Utc>) -> Result<Duration, String> {
    let duration = params.get("duration_s");
    let until = params.get("until");
    match (duration, until) {
        (Some(d), None) => match d.as_u64() {
            Some(s) if s >= 1 => Ok(Duration::from_secs(s)),
            _ => Err("duration_s must be a whole number of seconds, at least 1".into()),
        },
        (None, Some(u)) => {
            let at = u
                .as_str()
                .and_then(|u| NaiveTime::parse_from_str(u, "%H:%M").ok())
                .ok_or_else(|| "until must be a time of day as HH:MM".to_string())?;
            let tz = match params.get("timezone").and_then(Value::as_str) {
                None => chrono_tz::UTC,
                Some(z) => chrono_tz::Tz::from_str(z)
                    .map_err(|_| "timezone is not an IANA time zone".to_string())?,
            };
            let local = now.with_timezone(&tz);
            let mut day = local.date_naive();
            // The next occurrence of that time of day: today if it is still ahead, else
            // tomorrow. A time the zone skips (a DST gap) moves to the day after.
            for _ in 0..3 {
                if let Some(t) = tz.from_local_datetime(&day.and_time(at)).earliest() {
                    if t > local {
                        return (t.with_timezone(&Utc) - now)
                            .to_std()
                            .map_err(|_| "the time is in the past".to_string());
                    }
                }
                day += ChronoDuration::days(1);
            }
            Err("until does not name a time in this time zone".into())
        }
        _ => Err("give exactly one of duration_s and until".into()),
    }
}

#[async_trait]
impl StepExecutor for WaitTimeStep {
    fn kind(&self) -> DbtStepKind {
        DbtStepKind::Wait
    }

    fn supports(&self, t: DbtStepType) -> bool {
        t == DbtStepType::WaitTime
    }

    async fn run(&self, ctx: &StepCtx) -> StepOutput {
        let wait = match wait_for(&ctx.params, Utc::now()) {
            Ok(w) => w,
            Err(why) => return StepOutput::Failed(why),
        };
        if wait > ctx.timeout {
            tokio::time::sleep(ctx.timeout).await;
            return StepOutput::TimedOut;
        }
        tokio::time::sleep(wait).await;
        StepOutput::Success(json!({"waited_s": wait.as_secs()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn a_duration_is_taken_as_is_and_must_be_positive() {
        let now = at("2026-12-14T10:00:00Z");
        assert_eq!(
            wait_for(&json!({"duration_s": 90}), now),
            Ok(Duration::from_secs(90))
        );
        assert!(wait_for(&json!({"duration_s": 0}), now).is_err());
        assert!(wait_for(&json!({"duration_s": -5}), now).is_err());
        assert!(wait_for(&json!({"duration_s": "5"}), now).is_err());
    }

    #[test]
    fn exactly_one_of_duration_and_until() {
        let now = at("2026-12-14T10:00:00Z");
        assert!(wait_for(&json!({}), now).is_err());
        assert!(wait_for(&json!({"duration_s": 5, "until": "11:00"}), now).is_err());
    }

    #[test]
    fn until_is_the_next_occurrence_in_the_zone() {
        let now = at("2026-12-14T10:00:00Z");
        // UTC: 10:30 is 30 minutes ahead; 09:30 is tomorrow.
        assert_eq!(
            wait_for(&json!({"until": "10:30"}), now),
            Ok(Duration::from_secs(1800))
        );
        assert_eq!(
            wait_for(&json!({"until": "09:30"}), now),
            Ok(Duration::from_secs(23 * 3600 + 1800))
        );
        // Ho Chi Minh is UTC+7: 10:00Z is 17:00 there, so 18:00 is one hour ahead.
        assert_eq!(
            wait_for(
                &json!({"until": "18:00", "timezone": "Asia/Ho_Chi_Minh"}),
                now
            ),
            Ok(Duration::from_secs(3600))
        );
        // The same instant is never "now": it waits a whole day.
        assert_eq!(
            wait_for(&json!({"until": "10:00"}), now),
            Ok(Duration::from_secs(24 * 3600))
        );
    }

    #[test]
    fn a_bad_time_or_zone_is_refused() {
        let now = at("2026-12-14T10:00:00Z");
        assert!(wait_for(&json!({"until": "25:00"}), now).is_err());
        assert!(wait_for(&json!({"until": "10:30", "timezone": "Mars/Base"}), now).is_err());
    }

    fn ctx(params: Value, timeout: Duration) -> StepCtx {
        StepCtx {
            workspace: uuid::Uuid::nil(),
            environment: uuid::Uuid::nil(),
            run: uuid::Uuid::nil(),
            step_id: "w".into(),
            attempt: 1,
            principal: "svc:x".into(),
            release: None,
            params,
            timeout,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_ends_as_success_and_a_wait_past_the_timeout_as_timed_out() {
        let out = WaitTimeStep
            .run(&ctx(json!({"duration_s": 30}), Duration::from_secs(60)))
            .await;
        assert_eq!(out, StepOutput::Success(json!({"waited_s": 30})));
        let out = WaitTimeStep
            .run(&ctx(json!({"duration_s": 300}), Duration::from_secs(60)))
            .await;
        assert_eq!(out, StepOutput::TimedOut);
        let out = WaitTimeStep
            .run(&ctx(json!({"duration_s": 0}), Duration::from_secs(60)))
            .await;
        assert!(matches!(out, StepOutput::Failed(_)));
    }
}
