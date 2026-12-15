//! Pure deadline decision for dbt deadline alerts (R1.5 G5).
//! Task 3 of the plan wires this into the database-backed alert port.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use std::str::FromStr;

pub(crate) struct DeadlineInputs<'a> {
    pub now: DateTime<Utc>,
    pub finish_by: (u32, u32),
    pub tz: Tz,
    /// (cron, IANA tz) of each `schedule` trigger in the pinned release; empty = expected daily.
    pub schedules: &'a [(String, String)],
    pub paused: bool,
}

/// The local wall-clock time as a UTC instant, moving one hour forward when it falls
/// in a DST spring-forward gap.
fn local_instant(tz: Tz, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    tz.from_local_datetime(&local)
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(local + Duration::hours(1)))
                .earliest()
        })
        .map(|dt| dt.with_timezone(&Utc))
}

/// Whether any schedule trigger fires at an instant in `[day_start, deadline_at)`.
/// A cron or zone that does not parse is treated as not firing.
fn fires_in_window(
    schedules: &[(String, String)],
    day_start: DateTime<Utc>,
    deadline_at: DateTime<Utc>,
) -> bool {
    schedules.iter().any(|(cron, tz_name)| {
        let Ok(tz) = Tz::from_str(tz_name.trim()) else {
            return false;
        };
        let Ok(cron) = croner::Cron::from_str(cron.trim()) else {
            return false;
        };
        let after = day_start.with_timezone(&tz);
        let Ok(next) = cron.find_next_occurrence(&after, true) else {
            return false;
        };
        let next = next.with_timezone(&Utc);
        next >= day_start && next < deadline_at
    })
}

/// The local day, its start and the deadline instant, when that deadline has passed for today.
pub(crate) fn due_deadline(
    i: &DeadlineInputs,
) -> Option<(NaiveDate, DateTime<Utc>, DateTime<Utc>)> {
    if i.paused {
        return None;
    }
    let (hour, minute) = i.finish_by;
    if hour > 23 || minute > 59 || (hour == 0 && minute == 0) {
        return None;
    }
    let day = i.now.with_timezone(&i.tz).date_naive();
    let day_start = local_instant(i.tz, day.and_hms_opt(0, 0, 0)?)?;
    let deadline_at = local_instant(i.tz, day.and_hms_opt(hour, minute, 0)?)?;
    if i.now < deadline_at {
        return None;
    }
    if !i.schedules.is_empty() && !fires_in_window(i.schedules, day_start, deadline_at) {
        return None;
    }
    Some((day, day_start, deadline_at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use chrono_tz::America::New_York;
    use chrono_tz::Asia::Bangkok;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    fn local(tz: Tz, y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        tz.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    }

    fn sched(cron: &str, tz: &str) -> (String, String) {
        (cron.to_string(), tz.to_string())
    }

    #[test]
    fn before_the_deadline_is_not_due_and_at_the_deadline_is_due() {
        let empty: &[(String, String)] = &[];
        let before = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 5, 59),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: empty,
            paused: false,
        });
        assert_eq!(before, None);

        let at = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 6, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: empty,
            paused: false,
        });
        assert_eq!(
            at,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
                utc(2026, 12, 14, 17, 0),
                utc(2026, 12, 14, 23, 0),
            ))
        );
    }

    #[test]
    fn day_and_day_start_use_the_deadline_timezone() {
        let empty: &[(String, String)] = &[];
        let got = due_deadline(&DeadlineInputs {
            now: utc(2026, 12, 15, 17, 30), // 00:30 on Dec 16 in Bangkok
            finish_by: (0, 15),
            tz: Bangkok,
            schedules: empty,
            paused: false,
        });
        assert_eq!(
            got,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(),
                utc(2026, 12, 15, 17, 0),
                utc(2026, 12, 15, 17, 15),
            ))
        );
    }

    #[test]
    fn weekday_schedule_on_saturday_is_not_expected() {
        let schedules = [sched("0 5 * * 1-5", "Asia/Bangkok")];
        let saturday = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 19, 7, 0), // Saturday
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(saturday, None);

        let friday = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 18, 7, 0), // Friday
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(
            friday,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 18).unwrap(),
                utc(2026, 12, 17, 17, 0),
                utc(2026, 12, 17, 23, 0),
            ))
        );
    }

    #[test]
    fn schedule_after_the_deadline_does_not_make_it_expected() {
        let schedules = [sched("0 7 * * *", "Asia/Bangkok")];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 8, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(got, None);
    }

    #[test]
    fn one_of_two_schedules_firing_before_the_deadline_is_enough() {
        let schedules = [
            sched("0 7 * * *", "Asia/Bangkok"),
            sched("30 5 * * *", "Asia/Bangkok"),
        ];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 6, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert!(got.is_some());
    }

    #[test]
    fn empty_schedules_are_expected_every_day() {
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 6, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &[],
            paused: false,
        });
        assert!(got.is_some());
    }

    #[test]
    fn paused_is_never_due() {
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 8, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &[],
            paused: true,
        });
        assert_eq!(got, None);
    }

    #[test]
    fn an_unparseable_cron_is_not_firing_and_never_panics() {
        let schedules = [sched("not a cron", "Asia/Bangkok")];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 8, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(got, None);
    }

    #[test]
    fn a_schedule_in_another_timezone_uses_its_own_zone() {
        let schedules = [sched("0 22 * * *", "UTC")];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 7, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        // 22:00 UTC on Dec 14 is 05:00 Bangkok on Dec 15, inside the day's window.
        assert_eq!(
            got,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
                utc(2026, 12, 14, 17, 0),
                utc(2026, 12, 14, 23, 0),
            ))
        );
    }

    #[test]
    fn dst_gap_moves_the_deadline_forward_one_hour() {
        let got = due_deadline(&DeadlineInputs {
            now: utc(2026, 3, 8, 12, 0), // 08:00 EDT
            finish_by: (2, 30),
            tz: New_York,
            schedules: &[],
            paused: false,
        });
        // 02:30 does not exist on 2026-03-08 in New York; 03:30 EDT is 07:30 UTC.
        assert_eq!(
            got,
            Some((
                NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(),
                utc(2026, 3, 8, 5, 0),
                utc(2026, 3, 8, 7, 30),
            ))
        );
    }

    #[test]
    fn a_schedule_at_the_deadline_exactly_is_not_before_it() {
        let schedules = [sched("0 6 * * *", "Asia/Bangkok")];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 6, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(got, None);
    }

    #[test]
    fn a_midnight_schedule_fires_exactly_at_day_start() {
        let schedules = [sched("0 0 * * *", "Asia/Bangkok")];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 6, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(
            got,
            Some((
                NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
                utc(2026, 12, 14, 17, 0),
                utc(2026, 12, 14, 23, 0),
            ))
        );
    }

    #[test]
    fn a_schedule_with_an_unknown_timezone_is_not_firing() {
        let schedules = [sched("0 5 * * *", "Mars/Base")];
        let got = due_deadline(&DeadlineInputs {
            now: local(Bangkok, 2026, 12, 15, 7, 0),
            finish_by: (6, 0),
            tz: Bangkok,
            schedules: &schedules,
            paused: false,
        });
        assert_eq!(got, None);
    }
}
