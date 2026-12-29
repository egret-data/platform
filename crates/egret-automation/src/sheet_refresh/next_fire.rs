//! The next time a workbook refresh schedule fires (D8).
//!
//! A daily or weekly schedule runs exactly once per local day, across both clock changes; an
//! hourly schedule runs every real hour. Fixed daily/weekly times are resolved on the local
//! calendar (earliest pass of a repeated hour, first valid time after a gap); hourly walks real
//! UTC minutes. Other expressions fall back to `croner`.

use std::str::FromStr;

use chrono::{DateTime, Datelike, Duration, LocalResult, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use croner::Cron;

use crate::cron::CronError;

fn parse_zone(timezone: &str) -> Result<Tz, CronError> {
    Tz::from_str(timezone).map_err(|_| CronError::UnknownTimezone(timezone.to_string()))
}

/// The first firing of `cron` in `timezone` strictly after `after`, in UTC.
pub fn next_fire(
    cron: &str,
    timezone: &str,
    after: DateTime<Utc>,
) -> Result<DateTime<Utc>, CronError> {
    let tz = parse_zone(timezone)?;
    let fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() == 5 {
        if let Some(minute) = fields[0].parse::<u32>().ok().filter(|m| *m < 60) {
            let days_wild = fields[2] == "*" && fields[3] == "*";
            if fields[1] == "*" && days_wild && fields[4] == "*" {
                return hourly(&tz, after, minute);
            }
            if days_wild {
                if let Some(hour) = fields[1].parse::<u32>().ok().filter(|h| *h < 24) {
                    if fields[4] == "*" {
                        return fixed_next(minute, hour, None, &tz, after);
                    }
                    if let Some(dow) = fields[4].parse::<u8>().ok().filter(|d| *d <= 7) {
                        return fixed_next(minute, hour, Some(dow % 7), &tz, after);
                    }
                }
            }
        }
    }
    next_general(cron, &tz, after)
}

/// General cron expressions: `croner`, asking again from further ahead when a repeated hour
/// answers with a pass that is already behind `after`.
fn next_general(cron: &str, tz: &Tz, after: DateTime<Utc>) -> Result<DateTime<Utc>, CronError> {
    let parsed = Cron::from_str(cron).map_err(|e| CronError::InvalidCrontab(e.to_string()))?;
    let mut start = base_minute(tz, after);
    for attempt in 0..=4 {
        let next = parsed
            .find_next_occurrence(&start, true)
            .map_err(|_| CronError::NoOccurrence)?;
        let next_utc = next.with_timezone(&Utc);
        if next_utc > after {
            return Ok(next_utc);
        }
        if attempt == 4 {
            break;
        }
        let ahead = after + Duration::hours(i64::from(attempt + 1));
        start = base_minute(tz, ahead);
    }
    Err(CronError::NoOccurrence)
}

/// `after`'s local instant at second 0. Cron fires at second 0, so an inclusive search from
/// here never skips a firing between `after` and the next whole minute.
fn base_minute(tz: &Tz, after: DateTime<Utc>) -> DateTime<Tz> {
    let local = tz.from_utc_datetime(&after.naive_utc());
    local
        .with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(local)
}

fn hourly(tz: &Tz, after: DateTime<Utc>, minute: u32) -> Result<DateTime<Utc>, CronError> {
    // Walk the 180 UTC minutes after `after`, jumping straight to the next one whose local
    // minute is M instead of examining each minute.
    let window_start = DateTime::from_timestamp(after.timestamp().div_euclid(60) * 60 + 60, 0)
        .ok_or(CronError::NoOccurrence)?;
    let limit = window_start + Duration::minutes(180);
    let mut candidate = window_start;
    while candidate <= limit {
        let local = tz.from_utc_datetime(&candidate.naive_utc());
        if local.minute() != minute {
            let delta = (i64::from(minute) - i64::from(local.minute())).rem_euclid(60);
            candidate += Duration::minutes(delta);
            continue;
        }
        if candidate > after {
            return Ok(candidate);
        }
        candidate += Duration::minutes(60);
    }
    Err(CronError::NoOccurrence)
}

/// One run per matching local date: earliest pass of a repeated time, first valid local time
/// after a gap. The result is the next such run strictly after `after`, so a time that already
/// ran today moves to the next matching date.
fn fixed_next(
    minute: u32,
    hour: u32,
    dow: Option<u8>,
    tz: &Tz,
    after: DateTime<Utc>,
) -> Result<DateTime<Utc>, CronError> {
    let first_date = tz.from_utc_datetime(&after.naive_utc()).date_naive();
    for offset in 0..=8i64 {
        let date = first_date + Duration::days(offset);
        if let Some(d) = dow {
            if date.weekday().num_days_from_sunday() as u8 != d {
                continue;
            }
        }
        let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
            return Err(CronError::NoOccurrence);
        };
        let instant = resolve_local(tz, naive)?;
        if instant > after {
            return Ok(instant);
        }
    }
    Err(CronError::NoOccurrence)
}

fn resolve_local(tz: &Tz, naive: chrono::NaiveDateTime) -> Result<DateTime<Utc>, CronError> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Ok(dt.with_timezone(&Utc)),
        LocalResult::Ambiguous(earliest, _) => Ok(earliest.with_timezone(&Utc)),
        LocalResult::None => {
            // The time fell in a gap: run at the first valid local time after it.
            let mut t = naive;
            for _ in 0..(48 * 60) {
                t += Duration::minutes(1);
                match tz.from_local_datetime(&t) {
                    LocalResult::Single(dt) => return Ok(dt.with_timezone(&Utc)),
                    LocalResult::Ambiguous(earliest, _) => return Ok(earliest.with_timezone(&Utc)),
                    LocalResult::None => {}
                }
            }
            Err(CronError::NoOccurrence)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn daily_in_the_spring_gap_runs_once() {
        let next = next_fire("30 2 * * *", "Europe/Berlin", utc("2027-03-27T12:00:00Z")).unwrap();
        assert_eq!(next, utc("2027-03-28T01:00:00Z"));
        let next = next_fire("30 2 * * *", "Europe/Berlin", next).unwrap();
        assert_eq!(next, utc("2027-03-29T00:30:00Z"));
    }

    #[test]
    fn daily_in_the_repeated_hour_runs_once() {
        let next = next_fire("30 2 * * *", "Europe/Berlin", utc("2027-10-30T12:00:00Z")).unwrap();
        assert_eq!(next, utc("2027-10-31T00:30:00Z"));
        let next = next_fire("30 2 * * *", "Europe/Berlin", next).unwrap();
        assert_eq!(next, utc("2027-11-01T01:30:00Z"));
    }

    #[test]
    fn inside_the_second_pass_goes_to_the_next_day() {
        let next = next_fire("30 2 * * *", "Europe/Berlin", utc("2027-10-31T01:10:00Z")).unwrap();
        assert_eq!(next, utc("2027-11-01T01:30:00Z"));
    }

    fn runs_between(
        cron: &str,
        zone: &str,
        from: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Vec<DateTime<Utc>> {
        let mut out = Vec::new();
        let mut t = from;
        while let Ok(next) = next_fire(cron, zone, t) {
            if next >= until {
                break;
            }
            out.push(next);
            t = next;
        }
        out
    }

    #[test]
    fn hourly_runs_every_real_hour() {
        // Berlin spring day (2027-03-28): 23 real hours; autumn day (2027-10-31): 25.
        let spring = runs_between(
            "15 * * * *",
            "Europe/Berlin",
            utc("2027-03-27T22:59:59Z"),
            utc("2027-03-28T21:59:59Z"),
        );
        assert_eq!(spring.len(), 23, "{spring:?}");
        assert!(spring.windows(2).all(|w| w[1] - w[0] == Duration::hours(1)));
        let fall = runs_between(
            "15 * * * *",
            "Europe/Berlin",
            utc("2027-10-30T21:59:59Z"),
            utc("2027-10-31T22:59:59Z"),
        );
        assert_eq!(fall.len(), 25, "{fall:?}");
        assert!(fall.windows(2).all(|w| w[1] - w[0] == Duration::hours(1)));
    }

    #[test]
    fn weekly_on_the_change_day() {
        for (start, end) in [
            ("2027-03-27T23:00:00Z", "2027-03-28T21:59:59Z"),
            ("2027-10-30T22:00:00Z", "2027-10-31T22:59:59Z"),
        ] {
            let runs = runs_between("30 2 * * 0", "Europe/Berlin", utc(start), utc(end));
            assert_eq!(runs.len(), 1, "{start}: {runs:?}");
        }
    }

    #[test]
    fn half_hour_shift() {
        let day_start = utc("2026-12-31T00:00:00Z");
        let year_end = utc("2027-12-31T23:59:59Z");
        // Daily at 01:45 local: one run per local day, through the 30-minute shift.
        let daily = runs_between("45 1 * * *", "Australia/Lord_Howe", day_start, year_end);
        let mut seen = std::collections::HashSet::new();
        for t in &daily {
            let d = chrono_tz::Australia::Lord_Howe
                .from_utc_datetime(&t.naive_utc())
                .date_naive();
            assert!(seen.insert(d), "two runs on local day {d}: {t}");
        }
        let total = daily.len();
        assert!(total >= 365, "{total}");
        // Hourly: every real hour, gaps of 30 to 90 minutes across both shifts.
        let hourly = runs_between("45 * * * *", "Australia/Lord_Howe", day_start, year_end);
        assert!(hourly.len() >= 8760, "{}", hourly.len());
        let mut saw_shift = false;
        for w in hourly.windows(2) {
            let gap = (w[1] - w[0]).num_minutes();
            assert!((30..=90).contains(&gap), "gap {gap} at {}", w[0]);
            if gap != 60 {
                saw_shift = true;
            }
        }
        assert!(saw_shift, "the shifts must be exercised");
    }

    #[test]
    fn no_dst_zone() {
        let next = next_fire("0 8 * * *", "Asia/Ho_Chi_Minh", utc("2026-12-25T02:00:00Z")).unwrap();
        assert_eq!(next, utc("2026-12-26T01:00:00Z"));
    }

    #[test]
    fn next_is_always_after() {
        let zones = [
            "Europe/Berlin",
            "America/New_York",
            "Australia/Lord_Howe",
            "Asia/Ho_Chi_Minh",
        ];
        let patterns = [
            "30 1 * * *",
            "30 2 * * *",
            "0 3 * * *",
            "0 * * * *",
            "30 * * * *",
        ];
        let start = utc("2027-01-01T00:00:00Z");
        let end = utc("2028-01-01T00:00:00Z");
        std::thread::scope(|scope| {
            for zone in zones {
                let handle = scope.spawn(move || {
                    let mut t = start;
                    while t < end {
                        for pattern in patterns {
                            let next = next_fire(pattern, zone, t).unwrap();
                            assert!(next > t, "{pattern} {zone}: {next} <= {t}");
                            let again = next_fire(pattern, zone, next).unwrap();
                            assert!(again > next, "{pattern} {zone}: {again} <= {next}");
                        }
                        t += Duration::minutes(7);
                    }
                });
                handle.join().unwrap();
            }
        });
    }

    #[test]
    fn unknown_zone_and_bad_cron() {
        assert_eq!(
            next_fire("0 8 * * *", "Mars/Base", utc("2026-12-25T00:00:00Z")),
            Err(CronError::UnknownTimezone("Mars/Base".into()))
        );
        assert!(matches!(
            next_fire("x", "UTC", utc("2026-12-25T00:00:00Z")),
            Err(CronError::InvalidCrontab(_))
        ));
    }

    #[test]
    fn london_midnight_after_the_run_goes_to_next_day() {
        let next = next_fire("0 0 * * *", "Europe/London", utc("2027-03-28T00:01:00Z")).unwrap();
        assert_eq!(next, utc("2027-03-28T23:00:00Z"));
    }

    #[test]
    fn daily_runs_once_per_local_day_across_dst_for_zones() {
        let zones = [
            "Europe/London",
            "Europe/Berlin",
            "America/New_York",
            "America/Havana",
            "America/Santiago",
            "Africa/Cairo",
            "Asia/Beirut",
            "Atlantic/Azores",
        ];
        for zone in zones {
            let tz: Tz = zone.parse().unwrap();
            let mut prev = tz.offset_from_utc_datetime(&utc("2027-01-01T00:00:00Z").naive_utc());
            let mut t = utc("2027-01-01T00:00:00Z");
            let end = utc("2028-01-01T00:00:00Z");
            let mut transitions = Vec::new();
            while t < end {
                let off = tz.offset_from_utc_datetime(&t.naive_utc());
                if off != prev {
                    transitions.push(t);
                }
                prev = off;
                t += Duration::hours(1);
            }
            assert!(!transitions.is_empty(), "{zone}: no clock change in 2027");
            for tr in transitions {
                let before = tr - Duration::hours(1);
                let d1 = tz.from_utc_datetime(&before.naive_utc()).date_naive();
                let d2 = tz.from_utc_datetime(&tr.naive_utc()).date_naive();
                let mut dates = vec![d1];
                if d2 != d1 {
                    dates.push(d2);
                }
                for date in dates {
                    for half in 0..48u32 {
                        let hour = half / 2;
                        let minute = if half % 2 == 0 { 0 } else { 30 };
                        let cron = format!("{minute} {hour} * * *");
                        let runs = runs_between(
                            &cron,
                            zone,
                            tr - Duration::hours(36),
                            tr + Duration::hours(36),
                        );
                        let mut by_date = std::collections::BTreeMap::new();
                        for r in &runs {
                            let d = tz.from_utc_datetime(&r.naive_utc()).date_naive();
                            *by_date.entry(d).or_insert(0usize) += 1;
                        }
                        for (d, count) in &by_date {
                            assert!(*count <= 1, "{zone} {cron}: {count} runs on {d}: {runs:?}");
                        }
                        let day_runs: Vec<_> = runs
                            .iter()
                            .filter(|r| tz.from_utc_datetime(&r.naive_utc()).date_naive() == date)
                            .copied()
                            .collect();
                        assert_eq!(
                            day_runs.len(),
                            1,
                            "{zone} {cron} on {date}: {day_runs:?}, all {runs:?}"
                        );
                        let r = day_runs[0];
                        for mins in [1i64, 15, 30] {
                            let after = r + Duration::minutes(mins);
                            let next = next_fire(&cron, zone, after).unwrap();
                            let nd = tz.from_utc_datetime(&next.naive_utc()).date_naive();
                            assert!(
                                nd > date,
                                "{zone} {cron}: run {r}, now {after} -> {next} is still {nd}"
                            );
                        }
                    }
                }
            }
        }
    }
}
