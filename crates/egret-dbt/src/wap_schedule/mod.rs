//! "Run again on a schedule": the scheduled rerun of a write-audit-publish environment's current
//! release.
//!
//! It starts exactly the existing redeploy action, with every phase and the audit. One table
//! (`dbt.redeploy_schedules`, migration 0321) and one small loop; the time calculation is the
//! shared local-calendar [`next_fire`] (the same one workbook refresh schedules use). Approval,
//! the owner's rights, one open deployment, late skips and failure mail follow the rules in the
//! design note.

pub mod api;
pub mod next_fire;
pub mod runner;
pub mod store;

use chrono::{DateTime, Utc};
use egret_dbt_api::DbtRedeployCadence;
use serde_json::{json, Value};

/// A schedule form as stored (the approved form is compared as JSON of the same shape).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub cadence: DbtRedeployCadence,
    pub hour: Option<u8>,
    pub minute: u8,
    pub weekday: Option<u8>,
    pub timezone: String,
}

impl Form {
    /// Whatever is saved must parse and resolve; returns the cron expression of the form.
    pub fn cron(&self) -> Result<String, String> {
        let tz: chrono_tz::Tz = self
            .timezone
            .parse()
            .map_err(|_| format!("unknown timezone: {}", self.timezone))?;
        let _ = tz;
        if self.minute > 59 {
            return Err("minute must be between 0 and 59".into());
        }
        let cron = match self.cadence {
            DbtRedeployCadence::Daily => {
                let hour = self
                    .hour
                    .ok_or("a daily schedule needs an hour between 0 and 23")?;
                if hour > 23 {
                    return Err("hour must be between 0 and 23".into());
                }
                if self.weekday.is_some() {
                    return Err("a daily schedule has no weekday".into());
                }
                format!("{} {hour} * * *", self.minute)
            }
            DbtRedeployCadence::Weekly => {
                let hour = self
                    .hour
                    .ok_or("a weekly schedule needs an hour between 0 and 23")?;
                if hour > 23 {
                    return Err("hour must be between 0 and 23".into());
                }
                let weekday = self
                    .weekday
                    .ok_or("a weekly schedule needs a weekday from 0 (Sunday) to 6")?;
                if weekday > 6 {
                    return Err("weekday must be between 0 (Sunday) and 6".into());
                }
                format!("{} {hour} * * {weekday}", self.minute)
            }
            DbtRedeployCadence::Hourly => {
                if self.hour.is_some() || self.weekday.is_some() {
                    return Err("an hourly schedule takes only a minute".into());
                }
                format!("{} * * * *", self.minute)
            }
        };
        next_fire::next_fire(&cron, &self.timezone, Utc::now())
            .map_err(|e| format!("the schedule cannot fire: {e}"))?;
        Ok(cron)
    }

    pub fn to_json(&self) -> Value {
        let cadence = match self.cadence {
            DbtRedeployCadence::Daily => "daily",
            DbtRedeployCadence::Weekly => "weekly",
            DbtRedeployCadence::Hourly => "hourly",
        };
        json!({
            "cadence": cadence,
            "hour": self.hour,
            "minute": self.minute,
            "weekday": self.weekday,
            "timezone": self.timezone,
        })
    }

    pub fn from_columns(
        cadence: &str,
        hour: Option<i16>,
        minute: i16,
        weekday: Option<i16>,
        timezone: String,
    ) -> Result<Self, String> {
        let cadence = match cadence {
            "daily" => DbtRedeployCadence::Daily,
            "weekly" => DbtRedeployCadence::Weekly,
            "hourly" => DbtRedeployCadence::Hourly,
            other => return Err(format!("unknown cadence: {other}")),
        };
        Ok(Self {
            cadence,
            hour: hour.map(|h| h as u8),
            minute: minute as u8,
            weekday: weekday.map(|d| d as u8),
            timezone,
        })
    }

    pub fn cadence_str(&self) -> &'static str {
        match self.cadence {
            DbtRedeployCadence::Daily => "daily",
            DbtRedeployCadence::Weekly => "weekly",
            DbtRedeployCadence::Hourly => "hourly",
        }
    }
}

/// The first firing strictly after `after` of the stored form.
pub fn next_after(
    cron: &str,
    timezone: &str,
    after: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    next_fire::next_fire(cron, timezone, after).map_err(|e| e.to_string())
}
