//! The next time a scheduled item fires (D8): workbook refresh schedules, alerts and reports.
//!
//! A fixed-time schedule — literal minute and hour values, lists or ranges, with any day of month,
//! month and weekday (including the `@daily`/`@weekly`/`@monthly`/`@yearly` aliases) — runs once
//! per matching local day on the local calendar: the earliest pass of a repeated time, the first
//! valid local time after a gap, once for each listed time. Two listed times whose gap resolution
//! lands on the same instant share that firing, because a firing is an instant.
//!
//! A schedule whose minute or hour field is a wildcard or a step (hourly `M * * * *`, `*/5 * * * *`,
//! `0,30 * * * *`, `0 */2 * * *`, `@hourly`) runs in real time against the local clock: every real
//! hour of the repeated autumn hour fires, and local times inside the spring gap do not exist.
//! The "exactly once per local day" guarantee holds only for the fixed-time forms.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, OnceLock, RwLock};

use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use croner::Cron;

/// Why a schedule expression could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CronError {
    UnknownTimezone(String),
    InvalidCrontab(String),
    NoOccurrence,
}

impl std::fmt::Display for CronError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownTimezone(z) => write!(f, "unknown timezone: {z}"),
            Self::InvalidCrontab(e) => write!(f, "invalid crontab: {e}"),
            Self::NoOccurrence => f.write_str("the schedule has no next occurrence"),
        }
    }
}

impl std::error::Error for CronError {}

fn parse_zone(timezone: &str) -> Result<Tz, CronError> {
    Tz::from_str(timezone).map_err(|_| CronError::UnknownTimezone(timezone.to_string()))
}

/// Parsing a five-field crontab fills croner's 5000-year bitfield each time; schedules call this
/// repeatedly with the same expression, so keep the validated parse per expression.
fn parse_cron(cron: &str) -> Result<Arc<Cron>, CronError> {
    static CACHE: OnceLock<RwLock<HashMap<String, Arc<Cron>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(found) = cache.read().unwrap_or_else(|e| e.into_inner()).get(cron) {
        return Ok(found.clone());
    }
    let parsed =
        Arc::new(Cron::from_str(cron).map_err(|e| CronError::InvalidCrontab(e.to_string()))?);
    cache
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cron.to_string(), parsed.clone());
    Ok(parsed)
}

fn cron_field(r: Result<bool, croner::errors::CronError>) -> Result<bool, CronError> {
    r.map_err(|e| CronError::InvalidCrontab(e.to_string()))
}

/// The first firing of `cron` in `timezone` strictly after `after`, in UTC.
pub fn next_fire(
    cron: &str,
    timezone: &str,
    after: DateTime<Utc>,
) -> Result<DateTime<Utc>, CronError> {
    let tz = parse_zone(timezone)?;
    let trimmed = cron.trim();
    if !trimmed.starts_with('@') && trimmed.split_whitespace().count() != 5 {
        return Err(CronError::InvalidCrontab(
            "a crontab has five fields".to_string(),
        ));
    }
    let parsed = parse_cron(cron)?;
    let pattern = &parsed.pattern;
    let fixed_times = pattern.minutes.step == 1
        && !pattern.minutes.from_wildcard
        && pattern.hours.step == 1
        && !pattern.hours.from_wildcard;
    if fixed_times {
        fixed_next(&parsed, &tz, after)
    } else {
        periodic_next(&parsed, &tz, after)
    }
}

fn date_matches(cron: &Cron, date: NaiveDate) -> Result<bool, CronError> {
    let p = &cron.pattern;
    Ok(cron_field(p.year_match(date.year()))?
        && cron_field(p.month_match(date.month()))?
        && cron_field(p.day_match(date.year(), date.month(), date.day()))?)
}

/// One run per matching local date for every listed time: earliest pass of a repeated time, first
/// valid local time after a gap. The earliest instant strictly after `after` wins; duplicate
/// instants (from several gap times resolving to the same first valid time) fire once.
fn fixed_next(cron: &Cron, tz: &Tz, after: DateTime<Utc>) -> Result<DateTime<Utc>, CronError> {
    let minutes: Vec<u32> = (0..60)
        .filter(|m| cron.pattern.minute_match(*m).unwrap_or(false))
        .collect();
    let hours: Vec<u32> = (0..24)
        .filter(|h| cron.pattern.hour_match(*h).unwrap_or(false))
        .collect();
    if minutes.is_empty() || hours.is_empty() {
        return Err(CronError::NoOccurrence);
    }
    let first_date = tz.from_utc_datetime(&after.naive_utc()).date_naive();
    let mut best: Option<DateTime<Utc>> = None;
    for offset in 0..=SEARCH_DAYS {
        let date = first_date + Duration::days(offset);
        if let Some(found) = best {
            let found_date = tz.from_utc_datetime(&found.naive_utc()).date_naive();
            if date > found_date {
                break;
            }
        }
        if !date_matches(cron, date)? {
            continue;
        }
        for &hour in &hours {
            for &minute in &minutes {
                let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
                    continue;
                };
                let instant = resolve_local(tz, naive)?;
                if instant > after && best.is_none_or(|b| instant < b) {
                    best = Some(instant);
                }
            }
        }
    }
    best.ok_or(CronError::NoOccurrence)
}

/// Walk the UTC minute grid in real time, matching the local clock against the cron fields.
/// Repeated autumn local hours match twice (both passes); spring gap times never appear.
fn periodic_next(cron: &Cron, tz: &Tz, after: DateTime<Utc>) -> Result<DateTime<Utc>, CronError> {
    let p = &cron.pattern;
    let mut candidate = DateTime::from_timestamp(after.timestamp().div_euclid(60) * 60 + 60, 0)
        .ok_or(CronError::NoOccurrence)?;
    let mut dates_left = SEARCH_DAYS;
    loop {
        let local = tz.from_utc_datetime(&candidate.naive_utc());
        if !date_matches(cron, local.date_naive())? {
            if dates_left == 0 {
                return Err(CronError::NoOccurrence);
            }
            dates_left -= 1;
            let next_date = local.date_naive() + Duration::days(1);
            let midnight = next_date
                .and_hms_opt(0, 0, 0)
                .ok_or(CronError::NoOccurrence)?;
            let start = resolve_local(tz, midnight)?;
            candidate = if start > candidate {
                start
            } else {
                candidate + Duration::minutes(1)
            };
            continue;
        }
        if cron_field(p.second_match(local.second()))?
            && cron_field(p.minute_match(local.minute()))?
            && cron_field(p.hour_match(local.hour()))?
        {
            return Ok(candidate);
        }
        let mut delta = 1u32;
        while delta <= 60 && !cron_field(p.minute_match((local.minute() + delta) % 60))? {
            delta += 1;
        }
        if delta > 60 {
            return Err(CronError::NoOccurrence);
        }
        candidate += Duration::minutes(i64::from(delta));
    }
}

/// Twelve years covers every five-field calendar date, including 29 February across a skipped
/// century leap year.
const SEARCH_DAYS: i64 = 366 * 12;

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

    fn parsed(cron: &str) -> Cron {
        Cron::from_str(cron).unwrap()
    }

    fn is_fixed_times(cron: &Cron) -> bool {
        let p = &cron.pattern;
        p.minutes.step == 1
            && !p.minutes.from_wildcard
            && p.hours.step == 1
            && !p.hours.from_wildcard
    }

    fn minute_values(cron: &Cron) -> Vec<u32> {
        (0..60)
            .filter(|m| cron.pattern.minute_match(*m).unwrap())
            .collect()
    }

    fn hour_values(cron: &Cron) -> Vec<u32> {
        (0..24)
            .filter(|h| cron.pattern.hour_match(*h).unwrap())
            .collect()
    }

    fn date_matches(cron: &Cron, date: chrono::NaiveDate) -> bool {
        let p = &cron.pattern;
        p.year_match(date.year()).unwrap()
            && p.month_match(date.month()).unwrap()
            && p.day_match(date.year(), date.month(), date.day()).unwrap()
    }

    fn fixed_reference_set(
        cron: &Cron,
        tz: &Tz,
        from: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> std::collections::BTreeSet<DateTime<Utc>> {
        let minutes = minute_values(cron);
        let hours = hour_values(cron);
        let first = tz.from_utc_datetime(&from.naive_utc()).date_naive() - Duration::days(2);
        let last = tz.from_utc_datetime(&until.naive_utc()).date_naive() + Duration::days(2);
        let mut set = std::collections::BTreeSet::new();
        let mut date = first;
        while date <= last {
            if date_matches(cron, date) {
                for &hour in &hours {
                    for &minute in &minutes {
                        let naive = date.and_hms_opt(hour, minute, 0).unwrap();
                        set.insert(resolve_local(tz, naive).unwrap());
                    }
                }
            }
            date += Duration::days(1);
        }
        set
    }

    fn reference_runs(
        cron: &str,
        zone: &str,
        from: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Vec<DateTime<Utc>> {
        let c = parsed(cron);
        let tz: Tz = zone.parse().unwrap();
        let fixed = if is_fixed_times(&c) {
            Some(fixed_reference_set(&c, &tz, from, until))
        } else {
            None
        };
        let mut t = DateTime::from_timestamp(from.timestamp().div_euclid(60) * 60 + 60, 0).unwrap();
        let mut out = Vec::new();
        while t < until {
            let fires = match &fixed {
                Some(set) => set.contains(&t),
                None => {
                    let local = tz.from_utc_datetime(&t.naive_utc());
                    let p = &c.pattern;
                    p.year_match(local.year()).unwrap()
                        && p.month_match(local.month()).unwrap()
                        && p.day_match(local.year(), local.month(), local.day())
                            .unwrap()
                        && p.hour_match(local.hour()).unwrap()
                        && p.minute_match(local.minute()).unwrap()
                        && p.second_match(0).unwrap()
                }
            };
            if fires {
                out.push(t);
            }
            t += Duration::minutes(1);
        }
        out
    }

    fn transitions_in_2027(zone: &str) -> Vec<DateTime<Utc>> {
        let tz: Tz = zone.parse().unwrap();
        let start = utc("2027-01-01T00:00:00Z");
        let end = utc("2028-01-01T00:00:00Z");
        let mut prev = tz.offset_from_utc_datetime(&start.naive_utc());
        let mut t = start;
        let mut transitions = Vec::new();
        while t < end {
            let off = tz.offset_from_utc_datetime(&t.naive_utc());
            if off != prev {
                transitions.push(t);
            }
            prev = off;
            t += Duration::hours(1);
        }
        transitions
    }

    #[test]
    fn monthly_preset_runs_once_on_the_spring_day() {
        let runs = runs_between(
            "30 1 28 * *",
            "Europe/Berlin",
            utc("2027-03-27T12:00:00Z"),
            utc("2027-03-29T12:00:00Z"),
        );
        assert_eq!(runs, vec![utc("2027-03-28T00:30:00Z")]);
    }

    #[test]
    fn day_ranges_and_the_daily_alias_run_once_on_the_spring_day() {
        let berlin = runs_between(
            "30 1 * * 0-6",
            "Europe/Berlin",
            utc("2027-03-27T12:00:00Z"),
            utc("2027-03-28T12:00:00Z"),
        );
        assert_eq!(berlin, vec![utc("2027-03-28T00:30:00Z")]);
        let london = runs_between(
            "@daily",
            "Europe/London",
            utc("2027-03-27T12:00:00Z"),
            utc("2027-03-29T12:00:00Z"),
        );
        assert_eq!(
            london,
            vec![utc("2027-03-28T00:00:00Z"), utc("2027-03-28T23:00:00Z")]
        );
    }

    #[test]
    fn lists_do_not_skip_the_gap_time() {
        let both_in_gap = runs_between(
            "0,30 2 * * *",
            "Europe/Berlin",
            utc("2027-03-27T22:59:59Z"),
            utc("2027-03-28T20:00:00Z"),
        );
        assert_eq!(both_in_gap, vec![utc("2027-03-28T01:00:00Z")]);
        let one_in_gap = runs_between(
            "30 2,14 * * *",
            "Europe/Berlin",
            utc("2027-03-27T22:59:59Z"),
            utc("2027-03-28T20:00:00Z"),
        );
        assert_eq!(
            one_in_gap,
            vec![utc("2027-03-28T01:00:00Z"), utc("2027-03-28T12:30:00Z")]
        );
    }

    #[test]
    fn periodic_forms_run_in_real_time_through_the_repeated_hour() {
        // Berlin 2027-10-31 is 25 real hours, from 00:00 CEST to 00:00 CET.
        let from = utc("2027-10-30T21:59:59Z");
        let until = utc("2027-10-31T23:00:00Z");
        for (cron, runs, max_gap) in [
            ("*/5 * * * *", 300, 5),
            ("*/15 * * * *", 100, 15),
            ("0,30 * * * *", 50, 30),
            ("0 * * * 0-6", 25, 60),
        ] {
            let got = runs_between(cron, "Europe/Berlin", from, until);
            assert_eq!(got.len(), runs, "{cron}: {got:?}");
            for w in got.windows(2) {
                let gap = (w[1] - w[0]).num_minutes();
                assert!(gap <= max_gap, "{cron}: {gap}m hole at {}", w[0]);
            }
        }
    }

    #[test]
    fn editor_forms_match_a_minute_by_minute_reference_across_change_days() {
        let zones = [
            "Europe/London",
            "Europe/Berlin",
            "America/New_York",
            "America/Havana",
            "Africa/Cairo",
        ];
        let forms = [
            "*/1 * * * *",
            "*/5 * * * *",
            "*/15 * * * *",
            "*/30 * * * *",
            "0 * * * *",
            "15 * * * *",
            "15 */2 * * *",
            "30 2 * * *",
            "30 1 * * *",
            "0 0 * * *",
            "30 2 * * 0",
            "30 2 * * 1",
            "30 1 28 * *",
            "30 2 15 * *",
            "30 1 * * 0-6",
            "30 2 * * 1-7",
            "@daily",
            "@hourly",
            "30 2 * * SUN",
            "30 2 * * 0,6",
            "30 2 */1 * *",
            "30 2 1-31 * *",
            "0,30 2 * * *",
            "30 2,14 * * *",
            "30 1-3 * * *",
            "0,30 * * * *",
            "0 * * * 0-6",
            "0 */2 * * *",
            "0 3 * * 0-6",
        ];
        let ordinary_from = utc("2027-06-27T18:00:00Z");
        let ordinary_until = utc("2027-06-28T18:00:00Z");
        for zone in zones {
            let transitions = transitions_in_2027(zone);
            assert_eq!(transitions.len(), 2, "{zone}: {transitions:?}");
            let windows = [
                (
                    "spring",
                    transitions[0] - Duration::hours(24),
                    transitions[0] + Duration::hours(24),
                ),
                (
                    "autumn",
                    transitions[1] - Duration::hours(24),
                    transitions[1] + Duration::hours(24),
                ),
                ("ordinary", ordinary_from, ordinary_until),
            ];
            for (label, from, until) in windows {
                for form in forms {
                    let got = runs_between(form, zone, from, until);
                    let want = reference_runs(form, zone, from, until);
                    assert_eq!(got, want, "{form} {zone} {label}");
                }
            }
        }
    }
}
