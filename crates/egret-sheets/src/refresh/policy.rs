//! A workbook's refresh policy: mode, schedule, pause flag, and who may change them (spec §4.1,
//! §4.2, §7.1; decisions O1 one mode per workbook, O2 only the owner sets a schedule and a
//! workspace admin can only pause it).

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use sqlx::PgPool;
use uuid::Uuid;

use super::point::RefreshPoint;
use crate::dto::{
    Cadence, RefreshMode, RefreshPolicy, RefreshPolicyUpdate, RefreshSchedule, RefreshStatus,
    ValidationError, Weekday,
};
use crate::routes_workbook::SheetsHttpError;
use crate::store;

/// A stored policy, decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyRow {
    pub mode: RefreshMode,
    pub schedule: Option<RefreshSchedule>,
    /// `false` = the schedule is paused.
    pub enabled: bool,
    pub point: Option<RefreshPoint>,
    pub status: Option<RefreshStatus>,
}

pub fn mode_str(mode: RefreshMode) -> &'static str {
    match mode {
        RefreshMode::OnOpen => "on_open",
        RefreshMode::Scheduled => "scheduled",
        RefreshMode::Manual => "manual",
    }
}

fn mode_from(s: &str) -> Result<RefreshMode, Error> {
    match s {
        "on_open" => Ok(RefreshMode::OnOpen),
        "scheduled" => Ok(RefreshMode::Scheduled),
        "manual" => Ok(RefreshMode::Manual),
        other => Err(Error::Internal(anyhow::anyhow!(
            "stored refresh mode `{other}`"
        ))),
    }
}

fn decode<T: serde::de::DeserializeOwned>(what: &str, v: serde_json::Value) -> Result<T, Error> {
    serde_json::from_value(v)
        .map_err(|e| Error::Internal(anyhow::anyhow!("stored refresh {what}: {e}")))
}

/// The workbook's policy, or `None` for `on_open` (no row).
pub async fn load_policy(
    db: &PgPool,
    workbook: Uuid,
) -> Result<Option<PolicyRow>, ApiError<SheetsHttpError>> {
    match store::policy_get(db, workbook).await? {
        Some(rec) => Ok(Some(decode_record(rec)?)),
        None => Ok(None),
    }
}

/// Like [`load_policy`] inside a transaction, taking the row's lock: the caller's change is
/// made on what it read, not on what another change has since replaced.
pub async fn load_policy_locked(
    conn: &mut sqlx::PgConnection,
    workbook: Uuid,
) -> Result<Option<PolicyRow>, ApiError<SheetsHttpError>> {
    match store::policy_get_locked(conn, workbook).await? {
        Some(rec) => Ok(Some(decode_record(rec)?)),
        None => Ok(None),
    }
}

/// [`load_policy_locked`] with `SKIP LOCKED`; `None` when another save holds the row.
pub(crate) async fn load_policy_locked_skip(
    conn: &mut sqlx::PgConnection,
    workbook: Uuid,
) -> Result<Option<PolicyRow>, ApiError<SheetsHttpError>> {
    match store::policy_get_locked_skip(conn, workbook).await? {
        Some(rec) => Ok(Some(decode_record(rec)?)),
        None => Ok(None),
    }
}

fn decode_record(rec: store::PolicyRecord) -> Result<PolicyRow, Error> {
    let point = match (rec.point, rec.point_at) {
        (Some(v), Some(at)) => Some(RefreshPoint::from_stored(v, at)?),
        _ => None,
    };
    Ok(PolicyRow {
        mode: mode_from(&rec.mode)?,
        schedule: rec.schedule.map(|v| decode("schedule", v)).transpose()?,
        enabled: rec.enabled,
        point,
        status: rec.status.map(|v| decode("status", v)).transpose()?,
    })
}

/// A failed run's tab reasons name tables and say what the owner may not read; spec §4.5 shows
/// them to people who can write the workbook only. Readers keep the tab and its code.
pub fn without_reasons(mut status: RefreshStatus) -> RefreshStatus {
    for t in &mut status.tabs {
        t.message.clear();
    }
    status
}

/// Drop the schedule fields a cadence does not read: `hourly` has no hour or weekday, `daily` no
/// weekday. A client that keeps stale fields around stores the same schedule as one that does not.
pub fn normalised(s: &RefreshSchedule) -> RefreshSchedule {
    let mut s = s.clone();
    match s.cadence {
        Cadence::Hourly => {
            s.hour = None;
            s.weekday = None;
        }
        Cadence::Daily => s.weekday = None,
        Cadence::Weekly => {}
    }
    s
}

/// Checks a schedule fits its cadence (spec §4.2): minute 0..59, hour 0..23 for `daily` and
/// `weekly`, a weekday for `weekly`, and an IANA zone. The error names the field.
pub fn validate_schedule(s: &RefreshSchedule) -> Result<(), ValidationError> {
    if s.minute > 59 {
        return Err(ValidationError::new(
            "schedule.minute",
            "minute must be 0 to 59",
        ));
    }
    if matches!(s.cadence, Cadence::Daily | Cadence::Weekly) {
        match s.hour {
            None => {
                return Err(ValidationError::new(
                    "schedule.hour",
                    "hour is required for a daily or weekly schedule",
                ))
            }
            Some(h) if h > 23 => {
                return Err(ValidationError::new(
                    "schedule.hour",
                    "hour must be 0 to 23",
                ))
            }
            Some(_) => {}
        }
    }
    if s.cadence == Cadence::Weekly && s.weekday.is_none() {
        return Err(ValidationError::new(
            "schedule.weekday",
            "weekday is required for a weekly schedule",
        ));
    }
    if s.timezone.parse::<chrono_tz::Tz>().is_err() {
        return Err(ValidationError::new(
            "schedule.timezone",
            "timezone must be an IANA name such as Asia/Ho_Chi_Minh",
        ));
    }
    Ok(())
}

/// The five-field cron of a schedule (spec §4.2): hourly `M * * * *`, daily `M H * * *`, weekly
/// `M H * * D` with `D` 1 = Mon … 6 = Sat, 0 = Sun. The zone travels beside it, not in it.
pub fn schedule_to_cron(s: &RefreshSchedule) -> Result<String, ValidationError> {
    let s = normalised(s);
    validate_schedule(&s)?;
    Ok(match (s.cadence, s.hour, s.weekday) {
        (Cadence::Hourly, _, _) => format!("{} * * * *", s.minute),
        (Cadence::Daily, Some(h), _) => format!("{} {h} * * *", s.minute),
        (Cadence::Weekly, Some(h), Some(d)) => format!("{} {h} * * {}", s.minute, cron_day(d)),
        // `validate_schedule` already refused a missing hour or weekday.
        _ => unreachable!("validated schedule"),
    })
}

fn cron_day(d: Weekday) -> u8 {
    match d {
        Weekday::Mon => 1,
        Weekday::Tue => 2,
        Weekday::Wed => 3,
        Weekday::Thu => 4,
        Weekday::Fri => 5,
        Weekday::Sat => 6,
        Weekday::Sun => 0,
    }
}

/// The request as the server stores it: the schedule normalised, validated, and present exactly
/// when the mode is `scheduled`.
pub fn check_update(req: &RefreshPolicyUpdate) -> Result<RefreshPolicyUpdate, ValidationError> {
    match (req.mode, &req.schedule) {
        (RefreshMode::Scheduled, None) => Err(ValidationError::new(
            "schedule",
            "a scheduled workbook needs a schedule",
        )),
        (RefreshMode::Scheduled, Some(s)) => {
            let s = normalised(s);
            validate_schedule(&s)?;
            Ok(RefreshPolicyUpdate {
                mode: req.mode,
                schedule: Some(s),
                enabled: req.enabled,
            })
        }
        (_, Some(_)) => Err(ValidationError::new(
            "schedule",
            "only a scheduled workbook has a schedule",
        )),
        (_, None) => Ok(req.clone()),
    }
}

/// Who may make this change (O2). Changing anything about a schedule (setting it, resuming it,
/// switching to or from `scheduled`) is the owner's; a workspace admin may only pause a schedule
/// as it is. Every writer may move between `on_open` and `manual`.
pub fn authorize_update(
    is_owner: bool,
    is_admin: bool,
    stored: Option<&PolicyRow>,
    req: &RefreshPolicyUpdate,
) -> Result<(), SheetsHttpError> {
    let stored_scheduled = stored.is_some_and(|p| p.mode == RefreshMode::Scheduled);
    if is_owner || (req.mode != RefreshMode::Scheduled && !stored_scheduled) {
        return Ok(());
    }
    let pause_only = is_admin
        && stored_scheduled
        && req.mode == RefreshMode::Scheduled
        && !req.enabled
        && stored.is_some_and(|p| p.schedule == req.schedule);
    if pause_only {
        Ok(())
    } else {
        Err(SheetsHttpError::NotOwner)
    }
}

/// `GET /refresh` for a workbook with no policy row.
pub fn default_policy(owner: Uuid, can_edit_schedule: bool) -> RefreshPolicy {
    RefreshPolicy {
        mode: RefreshMode::OnOpen,
        schedule: None,
        enabled: true,
        owner_id: owner,
        point_at: None,
        next_run_at: None,
        status: None,
        can_edit_schedule,
    }
}

pub fn to_dto(
    owner: Uuid,
    row: Option<&PolicyRow>,
    can_edit_schedule: bool,
    next_run_at: Option<DateTime<Utc>>,
) -> RefreshPolicy {
    let Some(row) = row else {
        return default_policy(owner, can_edit_schedule);
    };
    RefreshPolicy {
        mode: row.mode,
        schedule: row.schedule.clone(),
        enabled: row.enabled,
        owner_id: owner,
        point_at: row.point.as_ref().map(|p| p.at),
        next_run_at,
        status: row.status.clone(),
        can_edit_schedule,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::RefreshPolicyUpdate;

    fn daily() -> RefreshSchedule {
        RefreshSchedule {
            cadence: Cadence::Daily,
            minute: 0,
            hour: Some(8),
            weekday: None,
            timezone: "UTC".into(),
        }
    }

    fn row(mode: RefreshMode, schedule: Option<RefreshSchedule>) -> PolicyRow {
        PolicyRow {
            mode,
            schedule,
            enabled: true,
            point: None,
            status: None,
        }
    }

    fn req(
        mode: RefreshMode,
        schedule: Option<RefreshSchedule>,
        enabled: bool,
    ) -> RefreshPolicyUpdate {
        RefreshPolicyUpdate {
            mode,
            schedule,
            enabled,
        }
    }

    #[test]
    fn stale_schedule_fields_are_dropped_not_refused() {
        let mut s = daily();
        s.cadence = Cadence::Hourly;
        s.weekday = Some(Weekday::Mon);
        let n = normalised(&s);
        assert_eq!((n.hour, n.weekday), (None, None));
        assert_eq!(schedule_to_cron(&s).unwrap(), "0 * * * *");
    }

    #[test]
    fn only_the_owner_changes_a_schedule_and_an_admin_only_pauses() {
        let stored = row(RefreshMode::Scheduled, Some(daily()));
        let pause = req(RefreshMode::Scheduled, Some(daily()), false);
        let resume = req(RefreshMode::Scheduled, Some(daily()), true);
        let mut later = daily();
        later.hour = Some(9);
        let change = req(RefreshMode::Scheduled, Some(later), false);
        let away = req(RefreshMode::Manual, None, false);
        // owner: everything
        for r in [&pause, &resume, &change, &away] {
            assert!(authorize_update(true, false, Some(&stored), r).is_ok());
        }
        // admin: the pause as it is, nothing else
        assert!(authorize_update(false, true, Some(&stored), &pause).is_ok());
        for r in [&resume, &change, &away] {
            assert!(authorize_update(false, true, Some(&stored), r).is_err());
        }
        // a writer who is neither: not even the pause
        assert!(authorize_update(false, false, Some(&stored), &pause).is_err());
        // no schedule involved: any writer
        let manual = req(RefreshMode::Manual, None, true);
        assert!(authorize_update(false, false, None, &manual).is_ok());
        assert!(authorize_update(
            false,
            false,
            Some(&row(RefreshMode::Manual, None)),
            &req(RefreshMode::OnOpen, None, true)
        )
        .is_ok());
        // setting a schedule from nothing is the owner's
        assert!(authorize_update(false, true, None, &resume).is_err());
    }

    #[test]
    fn a_schedule_belongs_to_the_scheduled_mode_only() {
        assert!(check_update(&req(RefreshMode::Manual, Some(daily()), true)).is_err());
        assert!(check_update(&req(RefreshMode::Scheduled, None, true)).is_err());
        assert!(check_update(&req(RefreshMode::OnOpen, None, true)).is_ok());
    }
}
