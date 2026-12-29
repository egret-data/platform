//! The next time a workbook refresh schedule fires (D8).
//!
//! A daily or weekly schedule runs exactly once per local day, across both clock changes; an
//! hourly schedule runs every real hour. `croner` alone gets the fixed-time cases nearly right
//! but returns the earliest pass of a repeated hour even when that pass is already behind us, and
//! skips the second pass for an hourly pattern. The rule here closes both.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, OnceLock, RwLock};

use chrono::{DateTime, Duration, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use croner::Cron;

use crate::cron::CronError;

fn parse_cron(cron: &str) -> Result<Arc<Cron>, CronError> {
    static CACHE: OnceLock<RwLock<HashMap<String, Arc<Cron>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(c) = cache.read().unwrap().get(cron) {
        return Ok(c.clone());
    }
    let parsed =
        Arc::new(Cron::from_str(cron).map_err(|e| CronError::InvalidCrontab(e.to_string()))?);
    cache
        .write()
        .unwrap()
        .insert(cron.to_string(), parsed.clone());
    Ok(parsed)
}

fn parse_zone(timezone: &str) -> Result<Tz, CronError> {
    static CACHE: OnceLock<RwLock<HashMap<String, Tz>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(z) = cache.read().unwrap().get(timezone) {
        return Ok(*z);
    }
    let tz =
        Tz::from_str(timezone).map_err(|_| CronError::UnknownTimezone(timezone.to_string()))?;
    cache.write().unwrap().insert(timezone.to_string(), tz);
    Ok(tz)
}

/// The first firing of `cron` in `timezone` strictly after `after`, in UTC.
pub fn next_fire(
    cron: &str,
    timezone: &str,
    after: DateTime<Utc>,
) -> Result<DateTime<Utc>, CronError> {
    let tz = parse_zone(timezone)?;
    let parsed = parse_cron(cron)?;
    let fields: Vec<&str> = cron.split_whitespace().collect();

    // Hourly: `M * * * *`. `croner` drops the second pass of a repeated hour for wildcard jobs,
    // so walk real UTC minutes instead: the local minute M happens once per real hour.
    if fields.len() == 5 && fields[1] == "*" {
        if let Ok(minute) = fields[0].parse::<u32>() {
            if minute < 60 {
                return hourly(&parsed, &tz, after, minute);
            }
        }
    }

    let mut start = base_minute(&tz, after);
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
        // In the second pass of a repeated hour `croner` can answer with the first pass, which
        // is already behind `after`. Ask again from further ahead.
        let ahead = after + Duration::hours(i64::from(attempt + 1));
        start = base_minute(&tz, ahead);
    }
    Err(CronError::NoOccurrence)
}

/// `after`'s local instant at second 0. Cron fires at second 0, so an inclusive search from
/// here never skips a firing between `after` and the next whole minute.
fn base_minute(tz: &chrono_tz::Tz, after: DateTime<Utc>) -> DateTime<chrono_tz::Tz> {
    let local = tz.from_utc_datetime(&after.naive_utc());
    local
        .with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(local)
}

fn hourly(
    cron: &Cron,
    tz: &chrono_tz::Tz,
    after: DateTime<Utc>,
    minute: u32,
) -> Result<DateTime<Utc>, CronError> {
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
        if cron
            .is_time_matching(&local)
            .map_err(|_| CronError::NoOccurrence)?
        {
            return Ok(candidate);
        }
        candidate += Duration::minutes(60);
    }
    Err(CronError::NoOccurrence)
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
}
