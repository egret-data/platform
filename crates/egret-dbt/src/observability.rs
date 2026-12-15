//! P4.5 Health and Catalog: what the handlers of `observability_api` compute.
//!
//! The inputs are the manifest of the release an environment pins (what exists) and
//! `dbt.run_models` / `dbt.node_state` (what happened). Days are UTC days.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use egret_core::http::ApiError;
use egret_dbt_api::*;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::history_store::*;
use crate::routes::DbtState;
use crate::run_results::attached;

pub const TIMEZONE: &str = "UTC";
const FAILURE_PAGE: i64 = 50;
const CATALOG_PAGE: usize = 50;
const HISTORY_PAGE: i64 = 50;

fn bad(msg: &str) -> crate::error::DbtApiError {
    egret_core::Error::InvalidInput(msg.into()).into()
}

fn domain(e: DbtHttpError) -> crate::error::DbtApiError {
    ApiError::Domain(e)
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect();
    String::from_utf8(bytes?).ok()
}

fn cursor_of(s: &str) -> DbtResult<String> {
    unhex(s).ok_or_else(|| domain(DbtHttpError::InvalidCursor))
}

/// The query string of a request, key by key (a key may repeat).
pub struct Query(Vec<(String, String)>);

impl Query {
    pub fn parse(raw: Option<String>) -> Self {
        let raw = raw.unwrap_or_default();
        Query(
            url::form_urlencoded::parse(raw.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect(),
        )
    }
    fn one(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, v)| k == key && !v.is_empty())
            .map(|(_, v)| v.as_str())
    }
    fn all(&self, key: &str) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }
    fn uuid(&self, key: &str) -> DbtResult<Option<Uuid>> {
        self.one(key)
            .map(|v| v.parse().map_err(|_| bad(&format!("invalid {key}"))))
            .transpose()
    }
    fn required_uuid(&self, key: &str) -> DbtResult<Uuid> {
        self.uuid(key)?
            .ok_or_else(|| bad(&format!("{key} is required")))
    }
    fn days(&self, default: i64) -> DbtResult<i64> {
        match self.one("days") {
            None => Ok(default),
            Some(v) => match v.parse::<i64>() {
                Ok(n) if (1..=180).contains(&n) => Ok(n),
                _ => Err(domain(DbtHttpError::DaysOutOfRange)),
            },
        }
    }
    fn levels(&self, key: &str) -> DbtResult<usize> {
        match self.one(key) {
            None => Ok(2),
            Some(v) => v
                .parse::<usize>()
                .map(|n| n.min(10))
                .map_err(|_| bad(&format!("invalid {key}"))),
        }
    }
}

/// The day asked for (today by default) and whether it is older than the history kept.
fn day_of(q: &Query, retention_days: i64) -> DbtResult<(NaiveDate, bool)> {
    let today = Utc::now().date_naive();
    let day = match q.one("day") {
        None => today,
        Some(v) => v
            .parse::<NaiveDate>()
            .map_err(|_| domain(DbtHttpError::DayInvalid))?,
    };
    if day > today {
        return Err(domain(DbtHttpError::DayInvalid));
    }
    Ok((day, day < today - Duration::days(retention_days)))
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    })
}

fn change_pct(now: f64, median: Option<f64>) -> Option<f64> {
    median
        .filter(|m| *m > 0.0)
        .map(|m| ((now - m) / m * 1000.0).round() / 10.0)
}

fn total(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

// ── Health ──────────────────────────────────────────────────────────────────

fn failure_dto(r: FailureRow) -> DbtHealthFailure {
    DbtHealthFailure {
        unique_id: r.unique_id,
        name: r.name,
        resource_type: resource_type_of(&r.resource_type),
        kind: match r.rank {
            1 => DbtHealthFailureKind::BuildError,
            2 => DbtHealthFailureKind::TestFail,
            _ => DbtHealthFailureKind::TestWarn,
        },
        attached_node: r.attached_node,
        count_today: total(r.n),
        last_error_short: r.error_short,
        last_run_id: r.run_id,
        failing_since: match (r.failing_since_run_id, r.failing_since_at) {
            (Some(run_id), Some(at)) => Some(DbtHealthFailingSince {
                run_id,
                at,
                release_id: r.failing_since_release_id,
            }),
            _ => None,
        },
        pipeline: r.pipeline,
        // Re-running a failed node is the pipeline machinery of P4.4.
        rerun: DbtRerunState {
            can: false,
            reason: None,
        },
    }
}

fn empty_totals() -> DbtHealthTotals {
    DbtHealthTotals {
        runs: 0,
        failed_runs: 0,
        models_built: 0,
        tests_passed: 0,
        tests_failed: 0,
        tests_warn: 0,
    }
}

/// Days of partitions the Health grid shows.
const GRID_DAYS: i64 = 7;

/// One pipeline of an environment as Health shows it.
///
/// **A pipeline is failing** when the latest finished run of that pipeline in the environment
/// ended in `error` or `timed_out` within the last `GRID_DAYS` days, or when any partition of the last `GRID_DAYS` days is
/// `failed`. The Home tile and the project row both read this one rule, so they cannot
/// disagree; a pipeline without partitions is covered by its latest run.
struct PipelineHealth {
    row: DbtHealthPartitionRow,
    failing: bool,
}

/// The last `GRID_DAYS` partition keys of a pipeline, oldest first, counted in the pipeline's own
/// time zone at `now`. Empty when it has no partition scheme or its zone is unknown.
fn window_keys(part: Option<&DbtPipelinePartition>, now: DateTime<Utc>) -> Vec<NaiveDate> {
    part.and_then(|part| {
        let tz: chrono_tz::Tz = part.timezone.parse().ok()?;
        let to = now.with_timezone(&tz).date_naive();
        let from = to
            .checked_sub_signed(Duration::days(GRID_DAYS - 1))
            .unwrap_or(NaiveDate::MIN);
        crate::pipeline_state::keys(from, to, part.start).ok()
    })
    .unwrap_or_default()
}

/// The pipelines of each `(environment, pinned release)`, in a fixed number of queries however
/// many environments and pipelines there are: one for the release files, one for the partition
/// states, one for the latest runs. A file that does not parse is no pipeline; one without a
/// partition scheme has a row with no cells.
async fn pipeline_health(
    st: &DbtState,
    envs: &[(Uuid, Option<Uuid>)],
    now: DateTime<Utc>,
) -> DbtResult<HashMap<Uuid, Vec<PipelineHealth>>> {
    let releases: Vec<Uuid> = envs.iter().filter_map(|e| e.1).collect();
    if releases.is_empty() {
        return Ok(HashMap::new());
    }
    let db = st.projects.db();
    let stored = crate::pipeline_store::PipelineRepo::new(db.clone())
        .list_many(&releases)
        .await?;
    let ids: Vec<Uuid> = envs.iter().map(|e| e.0).collect();
    let names: Vec<String> = stored
        .values()
        .flatten()
        .filter(|s| !s.invalid())
        .map(|s| s.name.clone())
        .collect();
    let windows: Vec<Vec<NaiveDate>> = stored
        .values()
        .flatten()
        .filter(|s| !s.invalid())
        .map(|s| window_keys(s.spec.as_ref().and_then(|p| p.partition.as_ref()), now))
        .collect();
    let first = windows.iter().filter_map(|w| w.first()).min().copied();
    let last = windows.iter().filter_map(|w| w.last()).max().copied();
    let state = crate::pipeline_state::PipelineStateRepo::new(db);
    let cells = match (first, last) {
        (Some(f), Some(l)) => state.statuses(&ids, &names, f, l).await?,
        _ => HashMap::new(),
    };
    let last_failed = state
        .last_run_failed(&ids, now - Duration::days(GRID_DAYS))
        .await?;
    let mut out: HashMap<Uuid, Vec<PipelineHealth>> = HashMap::new();
    for (env, release) in envs {
        let Some(release) = release else {
            continue;
        };
        let mut rows = vec![];
        for s in stored
            .get(release)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|s| !s.invalid())
        {
            let known = cells.get(&(*env, s.name.clone()));
            let cells: Vec<DbtPartitionCell> =
                window_keys(s.spec.as_ref().and_then(|p| p.partition.as_ref()), now)
                    .into_iter()
                    .map(|k| {
                        let key = k.to_string();
                        let status = known
                            .and_then(|m| m.get(&key).copied())
                            .unwrap_or(DbtPartitionStatus::Missing);
                        DbtPartitionCell { key, status }
                    })
                    .collect();
            let last = last_failed.get(&(*env, s.name.clone()));
            let failing =
                last.is_some() || cells.iter().any(|c| c.status == DbtPartitionStatus::Failed);
            rows.push(PipelineHealth {
                row: DbtHealthPartitionRow {
                    pipeline: s.name.clone(),
                    cells,
                    last_run_failed: last.map(|f| DbtHealthLastRunFailed {
                        run_id: f.run_id,
                        status: if f.timed_out {
                            DbtHealthLastRunStatus::TimedOut
                        } else {
                            DbtHealthLastRunStatus::Error
                        },
                        finished_at: f.finished_at,
                        error_short: f.error.as_deref().and_then(run_error_short),
                    }),
                },
                failing,
            });
        }
        out.insert(*env, rows);
    }
    Ok(out)
}

/// How much of the line a sensitive label hides.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// The next word only (`password hunter2`, `Bearer x`).
    Word,
    /// Everything up to the next separator (`;`, `&`, `,`), a closing bracket or quote, or the end
    /// of the line (`password=hunter two`, `;Pwd=a b;`).
    Sep,
    /// The rest of the line (`Cookie: a=b; c=d`).
    Line,
}

/// What the next word of the line is, after a label that may be followed by its value.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Keep,
    /// The value of a sensitive label (`password: x`, `Bearer x`): hidden whatever it looks like.
    Mask(Mode),
    /// The value of a bare `key`: hidden only when it looks like a credential, so that
    /// `primary key: duplicate` reads as written.
    MaskIfKeylike,
    /// The value of a weak label (`pass`, `session_id`): hidden unless it is a plain number.
    MaskUnlessNumber,
}

/// Words still being hidden, after the one that opened the value.
#[derive(Clone, Copy, PartialEq)]
enum Skip {
    /// Up to the word that closes this quote.
    Quote(char),
    Line,
    /// The next word, and up to this many more while each still reads as part of the value: the rest
    /// of an unquoted value that has spaces in it (a passphrase of up to four words).
    Word(u8),
}

/// How a word reads as the name of a value.
#[derive(Clone, Copy, PartialEq)]
enum Label {
    No,
    /// The value is hidden whatever it looks like.
    Always,
    /// A `key` that may be a database key: the value is hidden only when it looks like a credential.
    Cond,
    /// A cookie: the whole rest of the line is hidden.
    Line,
}

/// The name is a sensitive label when the whole word, or its last `_`/`-`/`.` part, is `pwd`,
/// `authorization` or `key`, or ends in `password`, `passwd`, `passphrase`, `secret`, `token` or
/// `apikey` (`db_password`, `db.password`, `sslpassword`, `x-api-key`, `aws_secret_access_key`,
/// `private_key`), but not when the label is only a prefix (`token_count`, `passwords`). `pass`, `pw`,
/// `credentials`, `cookie` and `sessionid` count only before `=` or `:`. `key` alone, and `primary_key`-like names, are `Cond`, unless the word before
/// it makes it a credential (`api key`, `secret key`, `private key`).
fn label_of(name: &str, prev: &str, delim: bool) -> Label {
    let n = name
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_ascii_lowercase();
    let segs: Vec<&str> = n.split(['_', '-', '.']).filter(|x| !x.is_empty()).collect();
    let Some(last) = segs.last() else {
        return Label::No;
    };
    // `sslpassword`, `dbtoken`: a name that ends in the label word is the label.
    const ENDS: [&str; 12] = [
        "passw0rd",
        "passcode",
        "privatekey",
        "secretkey",
        "accesskey",
        "authkey",
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "apikey",
    ];
    if ENDS.iter().any(|e| last.ends_with(e)) {
        return Label::Always;
    }
    match *last {
        "pwd" | "authorization" => Label::Always,
        // Short or common words: a label only when written as `name=value` or `name: value`
        // (`pass: x`, not `did not pass validation`).
        "pass" | "pw" | "auth" | "credential" | "credentials" | "sessionid" if delim => {
            Label::Always
        }
        "cookie" if delim => Label::Line,
        "id" if delim && segs.len() > 1 && segs[segs.len() - 2] == "session" => Label::Always,
        "key" => {
            const CREDENTIAL: [&str; 8] = [
                "api",
                "secret",
                "private",
                "access",
                "signing",
                "encryption",
                "ssh",
                "master",
            ];
            const DATABASE: [&str; 12] = [
                "primary",
                "foreign",
                "partition",
                "sort",
                "cluster",
                "clustering",
                "unique",
                "distribution",
                "hash",
                "shard",
                "order",
                "join",
            ];
            if segs.len() == 1 {
                if CREDENTIAL.contains(&prev) {
                    Label::Always
                } else {
                    Label::Cond
                }
            } else if DATABASE.contains(&segs[segs.len() - 2]) {
                Label::Cond
            } else {
                Label::Always
            }
        }
        _ => Label::No,
    }
}

/// Words that follow a bare label in an ordinary message (`password authentication failed`,
/// `token expired`) and are not its value.
fn message_word(w: &str) -> bool {
    matches!(
        w.trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase()
            .as_str(),
        "authentication"
            | "auth"
            | "expired"
            | "missing"
            | "invalid"
            | "required"
            | "failed"
            | "incorrect"
            | "denied"
    )
}

/// A value that looks like a credential: a known token prefix, a JWT, or a long unbroken run of
/// letters and digits that has both (so a table name with `_` or a host with `.` is not one), or
/// a long hex or base64 string.
fn keylike(word: &str) -> bool {
    let w = word
        .trim_matches(|c: char| matches!(c, '\'' | '"' | '`' | ',' | ';' | ')' | '(' | '…'))
        .trim_end_matches('.');
    const PREFIXES: [&str; 8] = [
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "sk-",
        "xoxb-",
        "xoxp-",
    ];
    if w.len() >= 12 && (PREFIXES.iter().any(|p| w.starts_with(p)) || w.starts_with("AKIA")) {
        return true;
    }
    if w.starts_with("eyJ") && w.matches('.').count() == 2 {
        return true;
    }
    if w.chars().count() < 24
        || !w
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '=' | '/'))
    {
        return false;
    }
    w.chars().any(|c| c.is_ascii_digit()) && w.chars().any(|c| c.is_ascii_alphabetic())
}

/// The word after `Basic` looks like the base64 of `user:password`. Real base64 is padded to a
/// multiple of 4 characters, which is what tells it from a word; the rules, for a word of the
/// base64 alphabet:
/// - it ends in `=` padding (4 or more characters), or
/// - it has a digit, `+` or `/` and is 8 or more characters, or exactly 4 (`Zm9v`), or
/// - it is letters only: 4 characters with a lower-case letter and one or two capitals (`dTpw`,
///   `YTpi`; `SQLx` has three and is a name), or 8 or more characters, a multiple of 4, with at least two capitals after the first letter.
///
/// So `Basic SQL error`, `Basic McDonald`, `Basic OAuth`, `Basic SQLx` and `Basic authentication`
/// are messages. Not caught: unpadded letters-only base64 whose length is not a multiple of 4, and
/// 5 to 7 characters with a digit and no padding.
fn base64ish(word: &str) -> bool {
    let w =
        word.trim_matches(|c: char| matches!(c, '\'' | '"' | '`' | ',' | ';' | ')' | '(' | '…'));
    let n = w.chars().count();
    if n < 4
        || !w
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
    {
        return false;
    }
    if w.ends_with('=') {
        return true;
    }
    let symbol = w
        .chars()
        .any(|c| c.is_ascii_digit() || matches!(c, '+' | '/' | '='));
    if symbol {
        return n >= 8 || n == 4;
    }
    let caps_after_first = w.chars().skip(1).filter(|c| c.is_ascii_uppercase()).count();
    if n == 4 {
        let caps = w.chars().filter(|c| c.is_ascii_uppercase()).count();
        return w.chars().any(|c| c.is_ascii_lowercase()) && caps_after_first >= 1 && caps <= 2;
    }
    n >= 8 && n % 4 == 0 && caps_after_first >= 2
}

/// Where a value ends: the first separator, else the closing characters that trail it.
fn value_tail(v: &str) -> &str {
    if let Some(i) = v.find([';', '&']) {
        return &v[i..];
    }
    let n = v
        .trim_end_matches([')', ']', '}', '>', '.', ',', '"', '\''])
        .len();
    &v[n..]
}

/// A word that is a credential, with the punctuation around it kept (`(ghp_x…)` is `(***)`).
fn mask_keylike(w: &str) -> String {
    let open = w
        .find(|c: char| !matches!(c, '\'' | '"' | '`' | '('))
        .unwrap_or(w.len());
    let close = w
        .trim_end_matches(['\'', '"', '`', ',', ';', ')', '.', '…'])
        .len()
        .max(open);
    format!("{}***{}", &w[..open], &w[close..])
}

/// A value that is hidden, whatever it looks like: `***` and what trails it (`;`, `)`, the closing
/// quote's tail). The second part is what keeps hiding the words after it.
fn mask_value(v: &str, mode: Mode, ahead: &str) -> (String, Option<Skip>) {
    if mode == Mode::Line {
        return ("***".into(), Some(Skip::Line));
    }
    if let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        // A quoted value runs to the closing quote, spaces included.
        let body = &v[1..];
        return match body.rfind(q) {
            Some(i) => (format!("***{}", &body[i + 1..]), None),
            None => ("***".into(), Some(Skip::Quote(q))),
        };
    }
    // An unquoted value is one token: it ends at the next space (commas inside it are part of it).
    let tail = value_tail(v);
    // A value with a space in it (`hunter\ two`, or `hunter two` after a strong label) is hidden
    // through the next word as well; see `spaced_value`.
    let skip = (mode == Mode::Sep && spaced_value(v, tail, ahead)).then_some(Skip::Word(3));
    (format!("***{tail}"), skip)
}

/// Whether an unquoted value continues into the word after it. Heuristic, because the line does
/// not say where a password ends: yes when nothing closes it (no `;`, `,`, `.`, closing bracket or quote at its end) and the next word is
/// plain text: not `key=value`, not part of the message (`failed`, `expired`, see `message_word`)
/// and not a connective (`and`, `for`, `retry`). `password=hunter two` hides `two`;
/// `token=x failed` and `password=hunter, retry` keep their words. A password that is followed by
/// an ordinary word the lists do not know is hidden with it: over-masking is the safe side.
fn spaced_value(v: &str, tail: &str, ahead: &str) -> bool {
    if ahead.is_empty() {
        return false;
    }
    const CONNECTIVE: [&str; 24] = [
        "and", "or", "but", "for", "in", "on", "at", "to", "is", "was", "by", "with", "then", "so",
        "as", "the", "a", "an", "of", "not", "retry", "again", "please", "ok",
    ];
    let word = ahead.trim_matches(|c: char| !c.is_alphanumeric());
    tail.is_empty()
        && !v.ends_with([';', '&', ',', '.'])
        && word.chars().count() > 1
        && !ahead.contains(['=', ':', ';', '&'])
        && !ahead.starts_with(|c: char| !c.is_alphanumeric())
        && !message_word(ahead)
        && !CONNECTIVE.contains(&word.to_ascii_lowercase().as_str())
}

fn ahead_of<'a>(toks: &[(&'a str, bool)], i: usize) -> &'a str {
    toks.get(i + 1).map(|t| t.0).unwrap_or("")
}

/// Stand for `\"` and `\'` while a quoted value is read: the escaped quote does not close it.
const ESCAPED_DQUOTE: char = '\u{2}';
const ESCAPED_SQUOTE: char = '\u{3}';

/// Stands for the space of `\ ` while a value is read as one token.
const ESCAPED_SPACE: char = '\u{1}';

/// `password=hunter\ two`: a sensitive label whose value ends in `\` before a space continues in
/// the next word (the backslash is how a shell writes a space in a value). The two are joined into
/// one word before `short_error` runs, which would otherwise take the word for a path and leave
/// `two` showing. Any other word with a `\` (a Windows path) is left alone.
fn join_escaped_spaces(error: &str) -> String {
    let mut out = String::with_capacity(error.len());
    let mut join = false;
    for (n, w) in error.split(' ').enumerate() {
        if n > 0 {
            out.push(if join { ESCAPED_SPACE } else { ' ' });
        }
        let joined = join;
        join = false;
        if let Some(head) = w.strip_suffix('\\') {
            let label = !joined
                && w.split_once(['=', ':']).is_some_and(|(name, value)| {
                    !value.is_empty()
                        && matches!(label_of(name, "", true), Label::Always | Label::Line)
                });
            // The next word of a value that is already joined joins on as well (`a\ b\ c`).
            if label || joined {
                out.push_str(head);
                join = true;
                continue;
            }
        }
        out.push_str(w);
    }
    out
}

/// The first line of a run's error for the Health page: no paths (see `short_error`) and no value
/// that looks like a credential, at most 200 characters. Rules, per word (a `;` or `&` also ends a
/// word, so `Server=x;Pwd=y;` reads as two):
/// - `Bearer`, and `Basic` followed by a base64 value (see `base64ish`): the next word is hidden.
/// - a sensitive label (see `label_of`) followed by `=` or `:`: the value is hidden, in the same
///   word or, when it is empty, in the next one. An unquoted value runs to the next `;`, `&` or
///   `,`, a closing bracket or quote, or the end of the line. A strong label also hides the next
///   word when nothing closes the value (`password=hunter two`, `hunter\ two`; see
///   `spaced_value`); a weak label does not. A value in quotes is hidden up to the closing quote, spaces included. A cookie hides
///   the rest of the line. The bare label (`password hunter2`, `api key abc`) hides the next
///   word, or the one after `is`/`was`/`key`/`token`. Not hidden: a word that is part of the
///   message (`password authentication failed`, `token expired`, see `message_word`).
/// - a `key` that may be a database key (`primary key: duplicate`) hides only a value that looks
///   like a credential.
/// - any other word that is `keylike`.
///
/// Known limits: a weak label (`pw`, `pass`, `session_id`) hides one token, so `pw=12 34 56` shows
/// `34 56`; a name that merely ends in a weak label (`mypw : hunter2`) is not a label.
/// Labels and schemes are matched as ASCII, so a look-alike spelling (`pаssword` with
/// a Cyrillic `а`) is not recognised; a value that is keylike is still hidden.
fn run_error_short(error: &str) -> Option<String> {
    // `password="a\"b c"`: the escaped quote is part of the value, and a word with a `\` would be
    // taken for a path by `short_error`.
    let error = error
        .replace("\\\"", &ESCAPED_DQUOTE.to_string())
        .replace("\\'", &ESCAPED_SQUOTE.to_string());
    let joined = join_escaped_spaces(&error);
    let line = crate::run_results::short_error(&joined)?;
    // Words, cut after every `;` and `&` (glued: no space before it in the line).
    let mut toks: Vec<(&str, bool)> = vec![];
    for w in line.split_whitespace() {
        let mut from = 0;
        for (i, c) in w.char_indices() {
            if matches!(c, ';' | '&') {
                toks.push((&w[from..i + 1], from > 0));
                from = i + 1;
            }
        }
        if from < w.len() {
            toks.push((&w[from..], from > 0));
        }
    }
    let mut next = Next::Keep;
    let mut skip: Option<Skip> = None;
    let mut prev = String::new();
    let mut words: Vec<(String, bool)> = vec![];
    for (i, &(w, glued)) in toks.iter().enumerate() {
        let before = std::mem::replace(
            &mut prev,
            w.trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .to_ascii_lowercase(),
        );
        // Inside a hidden value: dropped up to where it ends; what trails the end is kept.
        if let Some(sk) = skip {
            if let Skip::Word(more) = sk {
                // The value goes on while the word after this one is plain text again.
                if let Some(last) = words.last_mut() {
                    last.0.push_str(value_tail(w));
                }
                skip = (more > 1 && spaced_value(w, value_tail(w), ahead_of(&toks, i)))
                    .then_some(Skip::Word(more - 1));
                continue;
            }
            let tail = match sk {
                Skip::Line | Skip::Word(_) => None,
                Skip::Quote(q) => w.rfind(q).map(|i| &w[i + 1..]),
            };
            if let Some(t) = tail {
                skip = None;
                if let Some(last) = words.last_mut() {
                    last.0.push_str(t);
                }
            }
            continue;
        }
        let pending = std::mem::replace(&mut next, Next::Keep);
        let low = w.to_ascii_lowercase();
        let ahead = ahead_of(&toks, i);
        // `pw =hunter2`: a delimiter glued to the value is kept, and the value is judged without it.
        let (lead, wv) = if matches!(pending, Next::Mask(_) | Next::MaskUnlessNumber)
            && w.len() > 1
            && w.starts_with(['=', ':'])
        {
            w.split_at(1)
        } else {
            ("", w)
        };
        if let Next::Mask(mode) = pending {
            // The words between a label and its value (`password is x`, `secret key is x`,
            // `Bearer token x`) are kept, unless what follows is the message (`token missing`).
            if matches!(
                low.as_str(),
                "is" | "was" | "=" | ":" | "key" | "token" | "bearer" | "basic"
            ) {
                if !message_word(ahead) {
                    // After a scheme (`Basic x`) the credential is one word.
                    next = match (low.as_str(), mode) {
                        ("bearer" | "basic", Mode::Sep) => Next::Mask(Mode::Word),
                        _ => pending,
                    };
                }
                words.push((w.to_string(), glued));
            } else if message_word(wv) {
                words.push((w.to_string(), glued));
            } else {
                let (masked, sk) = mask_value(wv, mode, ahead);
                skip = sk;
                words.push((format!("{lead}{masked}"), glued));
            }
            continue;
        }
        if pending == Next::MaskUnlessNumber && matches!(w, "=" | ":") {
            // `pw : hunter2`: the delimiter on its own, the value is the next word.
            next = pending;
            words.push((w.to_string(), glued));
            continue;
        }
        if pending == Next::MaskUnlessNumber
            && !(wv.len() <= 6 && wv.chars().all(|c| c.is_ascii_digit()))
        {
            if !message_word(wv) {
                // A quoted value runs to its closing quote, spaces included.
                let (masked, sk) = mask_value(wv, Mode::Word, ahead);
                skip = sk;
                words.push((format!("{lead}{masked}"), glued));
            } else {
                words.push((w.to_string(), glued));
            }
            continue;
        }
        if pending == Next::MaskIfKeylike && keylike(w) {
            words.push((mask_keylike(w), glued));
            continue;
        }
        if low == "bearer" || (low == "basic" && base64ish(ahead)) {
            next = Next::Mask(Mode::Word);
            words.push((w.to_string(), glued));
            continue;
        }
        if let Some((name, value)) = w.split_once(['=', ':']) {
            let mut label = label_of(name, &before, true);
            // `PASS=3`, `pass=1 tests`, `session_id: 5 expired`: a count or an id is not a secret.
            let weak = matches!(
                name.to_ascii_lowercase()
                    .replace(['_', '-', '.'], "")
                    .as_str(),
                "pass" | "pw" | "sessionid"
            );
            if weak && label == Label::Always {
                // Only a short plain number (up to 6 digits) is a count; the case of the name says nothing.
                if !value.is_empty()
                    && value.len() <= 6
                    && value.chars().all(|c| c.is_ascii_digit())
                {
                    label = Label::No;
                } else if value.is_empty() {
                    next = Next::MaskUnlessNumber;
                    words.push((w.to_string(), glued));
                    continue;
                }
            }
            if label != Label::No {
                let delim = &w[name.len()..name.len() + 1];
                // Only a strong label hides the word after a value that has a space (`spaced_value`).
                let mode = if label == Label::Line {
                    Mode::Line
                } else if weak {
                    Mode::Word
                } else {
                    Mode::Sep
                };
                if value == ";" {
                    // `Pwd=;`: an empty value, nothing to hide.
                    words.push((w.to_string(), glued));
                } else if value.is_empty() {
                    next = if label == Label::Cond {
                        Next::MaskIfKeylike
                    } else {
                        Next::Mask(mode)
                    };
                    words.push((w.to_string(), glued));
                } else if label != Label::Cond
                    && matches!(value.to_ascii_lowercase().as_str(), "bearer" | "basic")
                {
                    // `Authorization:Bearer abc`: the scheme is kept, the credential after it is not.
                    next = Next::Mask(if mode == Mode::Sep { Mode::Word } else { mode });
                    words.push((w.to_string(), glued));
                } else if label != Label::Cond {
                    let (masked, sk) = mask_value(value, mode, ahead);
                    skip = sk;
                    words.push((format!("{name}{delim}{masked}"), glued));
                } else if keylike(value) {
                    words.push((format!("{name}{delim}{}", mask_keylike(value)), glued));
                } else {
                    words.push((w.to_string(), glued));
                }
                continue;
            }
        }
        // `auth=Basic dTpw`, `x:Bearer abc`: a scheme after any name hides the credential after it.
        if let Some((_, v)) = w.split_once(['=', ':']) {
            if v.eq_ignore_ascii_case("bearer")
                || (v.eq_ignore_ascii_case("basic") && base64ish(ahead))
            {
                next = Next::Mask(Mode::Word);
                words.push((w.to_string(), glued));
                continue;
            }
        } else if !w.contains('.') {
            // A bare label, or one with a space before its delimiter (`pw : x`, `pw =x`).
            let spaced = ahead.starts_with(['=', ':']);
            let label = label_of(w, &before, spaced);
            if matches!(label, Label::Always | Label::Line) {
                let weak = matches!(
                    low.replace(['_', '-', '.'], "").as_str(),
                    "pass" | "pw" | "sessionid"
                );
                next = if label == Label::Line {
                    Next::Mask(Mode::Line)
                } else if weak {
                    Next::MaskUnlessNumber
                } else {
                    Next::Mask(Mode::Word)
                };
                words.push((w.to_string(), glued));
                continue;
            }
        }
        // Not a label: a value that looks like a credential is still hidden, after `=`/`:` too.
        let shown = match w.split_once(['=', ':']) {
            Some((n, v)) if keylike(v) => {
                format!("{n}{}{}", &w[n.len()..n.len() + 1], mask_keylike(v))
            }
            _ if keylike(w) => mask_keylike(w),
            _ => w.to_string(),
        };
        words.push((shown, glued));
    }
    let mut out = String::new();
    for (n, (w, glued)) in words.iter().enumerate() {
        if n > 0 && !glued {
            out.push(' ');
        }
        out.push_str(w);
    }
    // An escaped space that nothing hid (`pw=12\ 3`) reads as a space again.
    let out = out
        .replace(ESCAPED_SPACE, " ")
        .replace(ESCAPED_DQUOTE, "\\\"")
        .replace(ESCAPED_SQUOTE, "\\'");
    Some(out)
}

pub async fn project_health(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    raw: Option<String>,
) -> DbtResult<DbtProjectHealth> {
    let q = Query::parse(raw);
    let h = st.jobs.repo.history();
    let (day, truncated) = day_of(&q, st.jobs.history_days())?;
    let scope = h.env_scope(ws, project, q.uuid("env")?).await?;
    let mut out = DbtProjectHealth {
        env: scope.env.clone(),
        release_id: scope.release_id,
        day,
        timezone: TIMEZONE.into(),
        truncated_by_retention: truncated,
        totals: empty_totals(),
        failures_preview: vec![],
        failures_total: 0,
        freshness: vec![],
        freshness_total: 0,
        partitions: vec![],
        slowest: vec![],
    };
    if scope.release_id.is_none() {
        return Ok(out);
    }
    out.partitions = pipeline_health(st, &[(scope.env.id, scope.release_id)], Utc::now())
        .await?
        .remove(&scope.env.id)
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.row)
        .collect();
    // Freshness is the state now, whatever day is asked for.
    let fresh = freshness_items(st, ws, project, &scope).await?;
    out.freshness_total = total(fresh.len() as i64);
    out.freshness = fresh.into_iter().take(20).collect();
    if truncated {
        return Ok(out);
    }
    let (from, to) = (day_start(day), day_start(day + Duration::days(1)));
    let env = scope.env.id;
    let (runs, failed) = h.run_counts(project, env, from, to).await?;
    let (built, passed, tfail, twarn) = h.node_totals(project, env, from, to).await?;
    out.totals = DbtHealthTotals {
        runs: total(runs),
        failed_runs: total(failed),
        models_built: total(built),
        tests_passed: total(passed),
        tests_failed: total(tfail),
        tests_warn: total(twarn),
    };
    out.failures_preview = h
        .failures(project, env, from, to, None, 5)
        .await?
        .into_iter()
        .map(failure_dto)
        .collect();
    out.failures_total = total(h.failures_total(project, env, from, to).await?);
    let slow = h.slowest(project, env, from, to, 10).await?;
    let ids: Vec<String> = slow.iter().map(|s| s.0.clone()).collect();
    let medians = h.medians(project, env, &ids, from, 14).await?;
    let mut trends = h.daily_durations(project, env, &ids, day, 14).await?;
    out.slowest = slow
        .into_iter()
        .map(|(unique_id, name, d)| {
            let med = medians.get(&unique_id).copied();
            DbtSlowModel {
                trend: trends.remove(&unique_id).unwrap_or_default(),
                unique_id,
                name,
                duration_s: d,
                median_14d_s: med,
                change_pct: change_pct(d, med),
            }
        })
        .collect();
    Ok(out)
}

pub async fn health_failures(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    raw: Option<String>,
) -> DbtResult<DbtHealthFailurePage> {
    let q = Query::parse(raw);
    let h = st.jobs.repo.history();
    let (day, truncated) = day_of(&q, st.jobs.history_days())?;
    let after = match q.one("cursor") {
        None => None,
        Some(c) => {
            let s = cursor_of(c)?;
            let mut it = s.splitn(3, '\u{1f}');
            let rank = it.next().and_then(|r| r.parse::<i32>().ok());
            let (name, id) = (it.next(), it.next());
            match (rank, name, id) {
                (Some(r), Some(n), Some(i)) => Some((r, n.to_string(), i.to_string())),
                _ => return Err(domain(DbtHttpError::InvalidCursor)),
            }
        }
    };
    let scope = h.env_scope(ws, project, q.uuid("env")?).await?;
    if scope.release_id.is_none() || truncated {
        return Ok(DbtHealthFailurePage {
            items: vec![],
            next_cursor: None,
            truncated_by_retention: truncated,
        });
    }
    let (from, to) = (day_start(day), day_start(day + Duration::days(1)));
    let mut rows = h
        .failures(project, scope.env.id, from, to, after, FAILURE_PAGE + 1)
        .await?;
    let more = rows.len() as i64 > FAILURE_PAGE;
    rows.truncate(FAILURE_PAGE as usize);
    let next_cursor = more.then(|| {
        rows.last()
            .map(|r| hex(&format!("{}\u{1f}{}\u{1f}{}", r.rank, r.name, r.unique_id)))
    });
    Ok(DbtHealthFailurePage {
        items: rows.into_iter().map(failure_dto).collect(),
        next_cursor: next_cursor.flatten(),
        truncated_by_retention: false,
    })
}

pub async fn health_summary(
    st: &DbtState,
    ws: Uuid,
    raw: Option<String>,
) -> DbtResult<DbtHealthSummary> {
    let q = Query::parse(raw);
    let h = st.jobs.repo.history();
    let kind = q.one("env_kind").unwrap_or("production");
    if !matches!(kind, "production" | "staging") {
        return Err(bad("env_kind is `production` or `staging`"));
    }
    let (day, truncated) = day_of(&q, st.jobs.history_days())?;
    let envs = h.envs_of_kind(ws, kind).await?;
    let ids: Vec<Uuid> = envs.iter().map(|e| e.2.env.id).collect();
    let (from, to) = (day_start(day), day_start(day + Duration::days(1)));
    let status: HashMap<Uuid, (i64, i64, i64, i64)> = if truncated {
        HashMap::new()
    } else {
        h.day_status(&ids, from, to)
            .await?
            .into_iter()
            .map(|(e, f, w, t, b)| (e, (f, w, t, b)))
            .collect()
    };
    let jobs: HashMap<Uuid, i64> = h
        .job_status(&ids)
        .await?
        .into_iter()
        .map(|(e, _total, failing)| (e, failing))
        .collect();
    let pins: Vec<(Uuid, Option<Uuid>)> =
        envs.iter().map(|e| (e.2.env.id, e.2.release_id)).collect();
    let mut pipelines = pipeline_health(st, &pins, Utc::now()).await?;
    let fresh = st.jobs.repo.freshness().counts(&ids).await?;
    let (mut tf, mut tw, mut tt) = (0, 0, 0);
    let (mut pt, mut pf) = (0usize, 0usize);
    let (mut fe, mut fw, mut fc) = (0, 0, 0);
    let mut projects = vec![];
    for (project_id, name, scope) in envs {
        let (f, w, t, b) = status.get(&scope.env.id).copied().unwrap_or_default();
        let jf = jobs.get(&scope.env.id).copied().unwrap_or_default();
        tf += f;
        tw += w;
        tt += t;
        let rows = pipelines.remove(&scope.env.id).unwrap_or_default();
        let failing_pipelines = rows.iter().filter(|r| r.failing).count();
        pt += rows.len();
        pf += failing_pipelines;
        let (e, w2, c) = fresh.get(&scope.env.id).copied().unwrap_or_default();
        fe += e;
        fw += w2;
        fc += c;
        let health = if b > 0 || jf > 0 || failing_pipelines > 0 {
            DbtHealthState::Failing
        } else if f > 0 || w > 0 {
            DbtHealthState::Degraded
        } else {
            DbtHealthState::Ok
        };
        projects.push(DbtHealthProjectRow {
            project_id,
            name,
            env: scope.env,
            health,
        });
    }
    let (today_s, median_14d_s) = if truncated {
        (0.0, None)
    } else {
        let days = h
            .daily_build_time(&ids, from - Duration::days(14), to)
            .await?;
        let today = days
            .iter()
            .find(|(d, _)| *d == day)
            .map(|(_, s)| *s)
            .unwrap_or(0.0);
        let prior: Vec<f64> = days
            .iter()
            .filter(|(d, _)| *d < day)
            .map(|(_, s)| *s)
            .collect();
        (today, median(prior))
    };
    Ok(DbtHealthSummary {
        env_kind: kind.into(),
        day,
        timezone: TIMEZONE.into(),
        pipelines: DbtHealthPipelines {
            failing: total(pf as i64),
            total: total(pt as i64),
        },
        tests: DbtHealthTests {
            failing: total(tf),
            warn: total(tw),
            total: total(tt),
        },
        freshness: DbtHealthFreshnessCounts {
            error: total(fe),
            warn: total(fw),
            configured: total(fc),
        },
        build_time: DbtHealthBuildTime {
            today_s,
            median_14d_s,
            change_pct: change_pct(today_s, median_14d_s),
        },
        projects,
    })
}

// ── Catalog ─────────────────────────────────────────────────────────────────

/// The manifest a catalog call looks at.
struct Catalog {
    scope: EnvScope,
    release_id: Option<Uuid>,
    manifest: Option<Value>,
}

async fn catalog(st: &DbtState, ws: Uuid, project: Uuid, q: &Query) -> DbtResult<Catalog> {
    let h = st.jobs.repo.history();
    let env = q.required_uuid("env")?;
    let scope = h.env_scope(ws, project, Some(env)).await?;
    let release_id = match q.uuid("release")? {
        Some(r) => {
            if !h.release_exists(ws, project, r).await? {
                return Err(egret_core::Error::NotFound("dbt release".into()).into());
            }
            Some(r)
        }
        None => scope.release_id,
    };
    let manifest = match release_id {
        None => None,
        Some(r) => {
            let bytes = h
                .manifest(ws, project, r)
                .await?
                .ok_or_else(|| domain(DbtHttpError::ManifestUnavailable))?;
            Some(
                serde_json::from_slice::<Value>(&bytes)
                    .map_err(|_| domain(DbtHttpError::ManifestUnavailable))?,
            )
        }
    };
    Ok(Catalog {
        scope,
        release_id,
        manifest,
    })
}

fn str_of<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    v.pointer(path)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Every node the catalog shows: models, seeds, snapshots, sources and tests.
fn manifest_nodes(m: &Value) -> Vec<(&str, &Value)> {
    let mut out = vec![];
    for key in ["nodes", "sources"] {
        if let Some(o) = m.get(key).and_then(Value::as_object) {
            for (id, n) in o {
                out.push((id.as_str(), n));
            }
        }
    }
    out
}

fn kind_of_id(id: &str) -> Option<DbtResourceType> {
    match id.split('.').next()? {
        "model" => Some(DbtResourceType::Model),
        "seed" => Some(DbtResourceType::Seed),
        "snapshot" => Some(DbtResourceType::Snapshot),
        "source" => Some(DbtResourceType::Source),
        "test" => Some(DbtResourceType::Test),
        _ => None,
    }
}

/// `analytics__r3` is `analytics`: a CI or release schema suffix never reaches the UI.
fn clean_schema(s: &str) -> String {
    match s.rfind("__r") {
        Some(i) if s[i + 3..].chars().all(|c| c.is_ascii_digit()) && s.len() > i + 3 => {
            s[..i].to_string()
        }
        _ => s.to_string(),
    }
}

fn owner_of(node: &Value, m: &Value) -> Option<String> {
    if let Some(o) = node
        .pointer("/meta/owner")
        .or_else(|| node.pointer("/config/meta/owner"))
    {
        match o {
            Value::String(s) if !s.is_empty() => return Some(s.clone()),
            Value::Object(_) => {
                if let Some(e) = o
                    .get("email")
                    .or_else(|| o.get("name"))
                    .and_then(Value::as_str)
                {
                    return Some(e.to_string());
                }
            }
            _ => {}
        }
    }
    let group = node.get("group").and_then(Value::as_str)?;
    m.get("groups")?
        .as_object()?
        .values()
        .find(|g| g.get("name").and_then(Value::as_str) == Some(group))
        .and_then(|g| {
            g.pointer("/owner/email")
                .or_else(|| g.pointer("/owner/name"))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

fn layer_of(node: &Value) -> Option<String> {
    let p = str_of(node, "/original_file_path")?;
    let parts: Vec<&str> = p.split('/').collect();
    (parts.first() == Some(&"models") && parts.len() > 2).then(|| parts[1].to_string())
}

/// Test counts and health inputs per node: what the manifest says (the tests that exist) and
/// what `node_state` says (how they last went).
#[derive(Default, Clone, Copy)]
struct Tests {
    total: i32,
    failing: i32,
    warn: i32,
}

fn tests_by_node(m: Option<&Value>, states: &[StateRow]) -> HashMap<String, Tests> {
    let mut out: HashMap<String, Tests> = HashMap::new();
    if let Some(m) = m {
        for (id, n) in manifest_nodes(m) {
            if id.starts_with("test.") {
                if let Some(a) = attached(n) {
                    out.entry(a).or_default().total += 1;
                }
            }
        }
    }
    for s in states.iter().filter(|s| s.resource_type == "test") {
        if let Some(a) = &s.attached_node {
            let t = out.entry(a.clone()).or_default();
            match s.last_status.as_str() {
                "fail" | "error" => t.failing += 1,
                "warn" => t.warn += 1,
                _ => {}
            }
        }
    }
    out
}

fn health_of(rt: DbtResourceType, state: Option<&StateRow>, t: Tests) -> DbtNodeHealth {
    if rt == DbtResourceType::Test {
        return match state.map(|s| s.last_status.as_str()) {
            None => DbtNodeHealth::NotRun,
            Some("fail" | "error") => DbtNodeHealth::TestsFailing,
            Some("warn") => DbtNodeHealth::TestsWarn,
            Some(_) => DbtNodeHealth::Ok,
        };
    }
    if let Some(s) = state {
        if s.last_status == "error" {
            return DbtNodeHealth::Failing;
        }
    }
    if t.failing > 0 {
        return DbtNodeHealth::TestsFailing;
    }
    if t.warn > 0 {
        return DbtNodeHealth::TestsWarn;
    }
    match (rt, state) {
        (DbtResourceType::Source, None) => DbtNodeHealth::Unknown,
        (_, None) => DbtNodeHealth::NotRun,
        _ => DbtNodeHealth::Ok,
    }
}

fn item_of(
    id: &str,
    node: &Value,
    m: &Value,
    state: Option<&StateRow>,
    t: Tests,
    trend: Vec<Option<f64>>,
) -> Option<DbtCatalogItem> {
    let rt = kind_of_id(id)?;
    let name = node.get("name").and_then(Value::as_str)?.to_string();
    let tags = node
        .get("tags")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(DbtCatalogItem {
        unique_id: id.to_string(),
        name,
        resource_type: rt,
        package: str_of(node, "/package_name")
            .unwrap_or_default()
            .to_string(),
        path: str_of(node, "/path").map(str::to_string),
        schema: str_of(node, "/schema").map(clean_schema),
        materialized: str_of(node, "/config/materialized").map(str::to_string),
        owner: owner_of(node, m),
        group: str_of(node, "/group").map(str::to_string),
        tags,
        layer: layer_of(node),
        has_contract: node
            .pointer("/config/contract/enforced")
            .or_else(|| node.pointer("/contract/enforced"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        access: str_of(node, "/access").map(str::to_string),
        health: health_of(rt, state, t),
        last_build: state.map(|s| DbtCatalogLastBuild {
            status: model_status_of(&s.last_status),
            at: s.last_finished_at,
            run_id: s.last_run_id,
            duration_s: s.duration_s,
            rows: s.rows,
        }),
        tests: DbtCatalogTestCounts {
            total: t.total,
            failing: t.failing,
            warn: t.warn,
        },
        // Freshness checks land with PR-C.
        freshness: DbtFreshnessStatus::NotConfigured,
        trend_7d: trend,
    })
}

/// The freshness a catalog row shows: the stored state; else `unknown` for a source with a rule
/// nobody has checked; else `not_configured`.
fn catalog_freshness(
    id: &str,
    node: Option<&Value>,
    map: &HashMap<String, DbtFreshnessStatus>,
) -> DbtFreshnessStatus {
    match map.get(id) {
        Some(s) => *s,
        None if node.and_then(crate::freshness::source_policy).is_some() => {
            DbtFreshnessStatus::Unknown
        }
        None => DbtFreshnessStatus::NotConfigured,
    }
}

pub async fn list_catalog(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    raw: Option<String>,
) -> DbtResult<DbtCatalogPage> {
    let q = Query::parse(raw);
    let types: Vec<DbtResourceType> = q
        .all("type")
        .into_iter()
        .map(|v| serde_json::from_value(Value::String(v.into())).map_err(|_| bad("invalid type")))
        .collect::<DbtResult<_>>()?;
    let statuses: Vec<DbtNodeHealth> = q
        .all("status")
        .into_iter()
        .map(|v| serde_json::from_value(Value::String(v.into())).map_err(|_| bad("invalid status")))
        .collect::<DbtResult<_>>()?;
    let limit = match q.one("limit") {
        None => CATALOG_PAGE,
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| bad("invalid limit"))?
            .clamp(1, 100),
    };
    let after = match q.one("cursor") {
        None => None,
        Some(c) => {
            let s = cursor_of(c)?;
            let (n, i) = s
                .split_once('\u{1f}')
                .ok_or_else(|| domain(DbtHttpError::InvalidCursor))?;
            Some((n.to_string(), i.to_string()))
        }
    };
    let cat = catalog(st, ws, project, &q).await?;
    let empty = |cat: &Catalog| DbtCatalogPage {
        items: vec![],
        next_cursor: None,
        release_id: cat.release_id,
        env: cat.scope.env.clone(),
    };
    let Some(m) = &cat.manifest else {
        return Ok(empty(&cat));
    };
    let h = st.jobs.repo.history();
    let env = cat.scope.env.id;
    let states = h.states(project, env).await?;
    let by_id: HashMap<&str, &StateRow> =
        states.iter().map(|s| (s.unique_id.as_str(), s)).collect();
    let tests = tests_by_node(Some(m), &states);
    let fmap = freshness_statuses(st, ws, project, env).await?;
    let needle = q.one("q").map(str::to_lowercase);
    let owner = q.one("owner");
    let layer = q.one("layer");
    let want_tests = types.contains(&DbtResourceType::Test);
    let mut rows: Vec<(String, String, &Value)> = vec![];
    for (id, n) in manifest_nodes(m) {
        let Some(rt) = kind_of_id(id) else { continue };
        if rt == DbtResourceType::Test && !want_tests {
            continue;
        }
        if !types.is_empty() && !types.contains(&rt) {
            continue;
        }
        let Some(name) = n.get("name").and_then(Value::as_str) else {
            continue;
        };
        if let Some(nd) = &needle {
            if !name.to_lowercase().contains(nd) {
                continue;
            }
        }
        if let Some(o) = owner {
            if owner_of(n, m).as_deref() != Some(o) {
                continue;
            }
        }
        if let Some(l) = layer {
            if layer_of(n).as_deref() != Some(l) {
                continue;
            }
        }
        rows.push((name.to_string(), id.to_string(), n));
    }
    rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut items = vec![];
    let mut next_cursor = None;
    for (name, id, n) in rows {
        if let Some((an, ai)) = &after {
            if (name.as_str(), id.as_str()) <= (an.as_str(), ai.as_str()) {
                continue;
            }
        }
        let rt = kind_of_id(&id).unwrap_or(DbtResourceType::Model);
        let health = health_of(
            rt,
            by_id.get(id.as_str()).copied(),
            tests.get(&id).copied().unwrap_or_default(),
        );
        if !statuses.is_empty() && !statuses.contains(&health) {
            continue;
        }
        if items.len() == limit {
            next_cursor = items
                .last()
                .map(|i: &DbtCatalogItem| hex(&format!("{}\u{1f}{}", i.name, i.unique_id)));
            break;
        }
        if let Some(it) = item_of(
            &id,
            n,
            m,
            by_id.get(id.as_str()).copied(),
            tests.get(&id).copied().unwrap_or_default(),
            vec![],
        ) {
            let mut it = it;
            it.freshness = catalog_freshness(&id, Some(n), &fmap);
            items.push(it);
        }
    }
    let ids: Vec<String> = items.iter().map(|i| i.unique_id.clone()).collect();
    let mut trends = h
        .daily_durations(project, env, &ids, Utc::now().date_naive(), 7)
        .await?;
    for it in &mut items {
        it.trend_7d = trends.remove(&it.unique_id).unwrap_or_default();
    }
    Ok(DbtCatalogPage {
        items,
        next_cursor,
        release_id: cat.release_id,
        env: cat.scope.env,
    })
}

fn string_list(v: Option<&Value>) -> Option<Vec<String>> {
    match v? {
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(a) => Some(
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        ),
        _ => None,
    }
}

pub async fn catalog_node(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    node: &str,
    raw: Option<String>,
) -> DbtResult<DbtCatalogNode> {
    let q = Query::parse(raw);
    let cat = catalog(st, ws, project, &q).await?;
    let h = st.jobs.repo.history();
    let env = cat.scope.env.id;
    let states = h.states(project, env).await?;
    let state = states.iter().find(|s| s.unique_id == node);
    let tests = tests_by_node(cat.manifest.as_ref(), &states);
    let fmap = freshness_statuses(st, ws, project, env).await?;
    let t = tests.get(node).copied().unwrap_or_default();
    let in_manifest = cat.manifest.as_ref().and_then(|m| {
        manifest_nodes(m)
            .into_iter()
            .find(|(id, _)| *id == node)
            .map(|(_, n)| (m, n))
    });
    let week = h
        .node_week(project, env, node, Utc::now() - Duration::days(7))
        .await?;
    let last_7d = DbtCatalogLast7d {
        runs: total(week.0),
        success_pct: (week.0 > 0).then(|| (week.1 as f64 / week.0 as f64 * 1000.0).round() / 10.0),
        median_duration_s: week.2,
        last_rows: week.3,
    };
    let trend = h
        .daily_durations(
            project,
            env,
            &[node.to_string()],
            Utc::now().date_naive(),
            7,
        )
        .await?
        .remove(node)
        .unwrap_or_default();
    let Some((m, n)) = in_manifest else {
        // Gone from the release but not from the history.
        let Some(last) = h.latest_row(project, env, node).await? else {
            return Err(domain(DbtHttpError::NodeNotFound));
        };
        let rt = resource_type_of(&last.resource_type);
        let item = DbtCatalogItem {
            unique_id: node.to_string(),
            name: last.name.clone(),
            resource_type: rt,
            package: String::new(),
            path: None,
            schema: None,
            materialized: None,
            owner: None,
            group: None,
            tags: vec![],
            layer: None,
            has_contract: false,
            access: None,
            health: health_of(rt, state, t),
            last_build: state.map(|s| DbtCatalogLastBuild {
                status: model_status_of(&s.last_status),
                at: s.last_finished_at,
                run_id: s.last_run_id,
                duration_s: s.duration_s,
                rows: s.rows,
            }),
            tests: DbtCatalogTestCounts {
                total: t.total,
                failing: t.failing,
                warn: t.warn,
            },
            freshness: catalog_freshness(node, None, &fmap),
            trend_7d: trend,
        };
        return Ok(DbtCatalogNode {
            item,
            description: None,
            grain: None,
            unique_key: None,
            partition: None,
            original_file_path: None,
            raw_sql_path: None,
            columns: vec![],
            published_table: None,
            last_7d,
            in_release: false,
        });
    };
    let mut item =
        item_of(node, n, m, state, t, trend).ok_or_else(|| domain(DbtHttpError::NodeNotFound))?;
    item.freshness = catalog_freshness(node, Some(n), &fmap);
    // Test names per column.
    let mut col_tests: HashMap<String, Vec<String>> = HashMap::new();
    for (id, tn) in manifest_nodes(m) {
        if id.starts_with("test.") && attached(tn).as_deref() == Some(node) {
            if let Some(c) = str_of(tn, "/column_name") {
                col_tests.entry(c.to_string()).or_default().push(
                    str_of(tn, "/test_metadata/name")
                        .or_else(|| str_of(tn, "/name"))
                        .unwrap_or("test")
                        .to_string(),
                );
            }
        }
    }
    let columns = n
        .get("columns")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .map(|(k, c)| DbtCatalogColumn {
                    name: k.clone(),
                    data_type: str_of(c, "/data_type").map(str::to_string),
                    description: str_of(c, "/description").map(str::to_string),
                    tests: col_tests.remove(k).unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    let published_table = match item.resource_type {
        DbtResourceType::Test => None,
        _ => match (str_of(n, "/database"), str_of(n, "/schema")) {
            (Some(d), Some(s)) => Some(DbtPublishedTable {
                catalog: d.to_string(),
                schema: clean_schema(s),
                table: str_of(n, "/identifier")
                    .or_else(|| str_of(n, "/alias"))
                    .unwrap_or(&item.name)
                    .to_string(),
            }),
            _ => None,
        },
    };
    Ok(DbtCatalogNode {
        description: str_of(n, "/description").map(str::to_string),
        grain: str_of(n, "/meta/grain")
            .or_else(|| str_of(n, "/config/meta/grain"))
            .map(str::to_string),
        unique_key: string_list(n.pointer("/config/unique_key")),
        partition: str_of(n, "/config/partition_by").map(str::to_string),
        original_file_path: str_of(n, "/original_file_path").map(str::to_string),
        raw_sql_path: str_of(n, "/original_file_path").map(str::to_string),
        columns,
        published_table,
        last_7d,
        in_release: true,
        item,
    })
}

/// A node exists if the release has it or the history remembers it.
async fn node_exists(st: &DbtState, cat: &Catalog, project: Uuid, node: &str) -> DbtResult<bool> {
    if let Some(m) = &cat.manifest {
        if manifest_nodes(m).iter().any(|(id, _)| *id == node) {
            return Ok(true);
        }
    }
    st.jobs
        .repo
        .history()
        .node_known(project, cat.scope.env.id, node)
        .await
}

/// A scope for the history routes: the release is not needed, so a missing manifest is no error.
async fn history_scope(st: &DbtState, ws: Uuid, project: Uuid, q: &Query) -> DbtResult<Catalog> {
    match catalog(st, ws, project, q).await {
        Err(ApiError::Domain(DbtHttpError::ManifestUnavailable)) => {
            let scope = st
                .jobs
                .repo
                .history()
                .env_scope(ws, project, Some(q.required_uuid("env")?))
                .await?;
            Ok(Catalog {
                release_id: scope.release_id,
                scope,
                manifest: None,
            })
        }
        other => other,
    }
}

pub async fn node_history(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    node: &str,
    raw: Option<String>,
) -> DbtResult<DbtNodeHistory> {
    let q = Query::parse(raw);
    let days = q.days(30)?;
    let after = match q.one("cursor") {
        None => None,
        Some(c) => {
            let s = cursor_of(c)?;
            let (at, id) = s
                .split_once('|')
                .ok_or_else(|| domain(DbtHttpError::InvalidCursor))?;
            Some((
                DateTime::parse_from_rfc3339(at)
                    .map_err(|_| domain(DbtHttpError::InvalidCursor))?
                    .with_timezone(&Utc),
                id.parse::<Uuid>()
                    .map_err(|_| domain(DbtHttpError::InvalidCursor))?,
            ))
        }
    };
    let cat = history_scope(st, ws, project, &q).await?;
    if !node_exists(st, &cat, project, node).await? {
        return Err(domain(DbtHttpError::NodeNotFound));
    }
    let h = st.jobs.repo.history();
    let env = cat.scope.env.id;
    let since = day_start(Utc::now().date_naive() - Duration::days(days - 1));
    let points = h
        .node_points(project, env, node, since)
        .await?
        .into_iter()
        .map(|(day, runs, failed, d, rows)| DbtTrendPoint {
            day,
            runs: total(runs),
            failed: total(failed),
            duration_s: d,
            rows,
        })
        .collect();
    let mut rows = h
        .node_runs(project, env, node, since, after, HISTORY_PAGE + 1)
        .await?;
    let more = rows.len() as i64 > HISTORY_PAGE;
    rows.truncate(HISTORY_PAGE as usize);
    let next_cursor = if more {
        rows.last()
            .map(|r| hex(&format!("{}|{}", r.finished_at.to_rfc3339(), r.run_id)))
    } else {
        None
    };
    let releases = h
        .node_releases(project, env, node, since)
        .await?
        .into_iter()
        .map(|(release_id, deployed_at)| DbtHistoryRelease {
            release_id,
            deployed_at,
        })
        .collect();
    Ok(DbtNodeHistory {
        points,
        runs: rows.into_iter().map(HistoryRow::into_dto).collect(),
        next_cursor,
        releases,
    })
}

pub async fn node_tests(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    node: &str,
    raw: Option<String>,
) -> DbtResult<DbtNodeTests> {
    let q = Query::parse(raw);
    let days = q.days(30)?;
    let cat = history_scope(st, ws, project, &q).await?;
    if !node_exists(st, &cat, project, node).await? {
        return Err(domain(DbtHttpError::NodeNotFound));
    }
    let h = st.jobs.repo.history();
    let since = day_start(Utc::now().date_naive() - Duration::days(days - 1));
    let ran = h
        .tests_of(project, cat.scope.env.id, node, since, 30)
        .await?;
    // Group the rows per test, newest first.
    let mut by_test: BTreeMap<String, Vec<(HistoryRow, bool)>> = BTreeMap::new();
    for (r, kept) in ran {
        by_test
            .entry(r.unique_id.clone())
            .or_default()
            .push((r, kept));
    }
    let mut items: Vec<DbtNodeTest> = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    for (id, rows) in by_test {
        seen.insert(id.clone());
        let (first, kept) = &rows[0];
        let from_manifest = cat
            .manifest
            .as_ref()
            .and_then(|m| manifest_nodes(m).into_iter().find(|(i, _)| *i == id))
            .map(|(_, n)| n);
        let severity = first
            .severity
            .as_deref()
            .or_else(|| from_manifest.and_then(|n| str_of(n, "/config/severity")))
            .map(|s| s.to_lowercase());
        items.push(DbtNodeTest {
            unique_id: id,
            name: first.name.clone(),
            column_name: first.column_name.clone(),
            test_type: first
                .test_type
                .clone()
                .unwrap_or_else(|| "singular".to_string()),
            severity: if severity.as_deref() == Some("warn") {
                DbtTestSeverity::Warn
            } else {
                DbtTestSeverity::Error
            },
            compiled_sql_available: *kept,
            history: rows
                .iter()
                .map(|(r, _)| DbtTestHistoryPoint {
                    run_id: r.run_id,
                    at: r.finished_at,
                    status: model_status_of(&r.status),
                })
                .collect(),
            last: Some(rows[0].0.clone().into_dto()),
        });
    }
    // Tests the release has and nothing ran yet.
    if let Some(m) = &cat.manifest {
        for (id, n) in manifest_nodes(m) {
            if id.starts_with("test.") && attached(n).as_deref() == Some(node) && !seen.contains(id)
            {
                items.push(DbtNodeTest {
                    unique_id: id.to_string(),
                    name: str_of(n, "/name").unwrap_or(id).to_string(),
                    column_name: str_of(n, "/column_name").map(str::to_string),
                    test_type: str_of(n, "/test_metadata/name")
                        .unwrap_or("singular")
                        .to_string(),
                    severity: if str_of(n, "/config/severity")
                        .is_some_and(|s| s.eq_ignore_ascii_case("warn"))
                    {
                        DbtTestSeverity::Warn
                    } else {
                        DbtTestSeverity::Error
                    },
                    last: None,
                    history: vec![],
                    compiled_sql_available: false,
                });
            }
        }
    }
    items.sort_by(|a, b| (&a.name, &a.unique_id).cmp(&(&b.name, &b.unique_id)));
    Ok(DbtNodeTests { items })
}

pub async fn node_freshness(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    node: &str,
    raw: Option<String>,
) -> DbtResult<DbtNodeFreshness> {
    let q = Query::parse(raw);
    let days = q.days(7)?;
    let cat = history_scope(st, ws, project, &q).await?;
    if !node_exists(st, &cat, project, node).await? {
        return Err(domain(DbtHttpError::NodeNotFound));
    }
    let fr = st.jobs.repo.freshness();
    let env = cat.scope.env.id;
    let row = fr
        .states(ws, project, env)
        .await?
        .into_iter()
        .find(|s| s.unique_id == node);
    let src = cat
        .manifest
        .as_ref()
        .and_then(|m| m.get("sources"))
        .and_then(|s| s.get(node));
    let policy = src.and_then(crate::freshness::source_policy);
    let current = match row {
        Some(r) => r.into_dto(policy),
        None => {
            let name = match src {
                Some(n) => crate::freshness::source_name(node, Some(n)),
                None => cat
                    .manifest
                    .as_ref()
                    .and_then(|m| {
                        manifest_nodes(m)
                            .into_iter()
                            .find(|(id, _)| *id == node)
                            .and_then(|(_, n)| str_of(n, "/name").map(str::to_string))
                    })
                    .unwrap_or_else(|| node.rsplit('.').next().unwrap_or(node).to_string()),
            };
            DbtFreshnessDto {
                unique_id: node.to_string(),
                name,
                resource_type: if node.starts_with("source.") {
                    DbtFreshnessResourceType::Source
                } else {
                    DbtFreshnessResourceType::Model
                },
                // A rule with no check yet is `unknown`; no rule at all is `not_configured`.
                status: if policy.is_some() {
                    DbtFreshnessStatus::Unknown
                } else {
                    DbtFreshnessStatus::NotConfigured
                },
                policy,
                last_loaded_at: None,
                lag_s: None,
                checked_at: None,
                check_run_id: None,
                error: None,
            }
        }
    };
    let points = fr.points(ws, project, env, node, days).await?;
    Ok(DbtNodeFreshness { current, points })
}

/// Every source with a rule in the environment's release (or with a stored state), worst first:
/// error, warn, unknown, fresh; then by name. A rule nobody has checked yet is `unknown`.
async fn freshness_items(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    scope: &EnvScope,
) -> DbtResult<Vec<DbtFreshnessDto>> {
    let h = st.jobs.repo.history();
    let manifest = match scope.release_id {
        None => None,
        Some(r) => h
            .manifest(ws, project, r)
            .await?
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok()),
    };
    let mut rows = st
        .jobs
        .repo
        .freshness()
        .states(ws, project, scope.env.id)
        .await?;
    let mut out = vec![];
    if let Some(m) = &manifest {
        for (id, n, policy) in crate::freshness::manifest_sources(m) {
            match rows.iter().position(|r| r.unique_id == id) {
                Some(i) => out.push(rows.swap_remove(i).into_dto(Some(policy))),
                None => out.push(DbtFreshnessDto {
                    unique_id: id.to_string(),
                    name: crate::freshness::source_name(id, Some(n)),
                    resource_type: DbtFreshnessResourceType::Source,
                    status: DbtFreshnessStatus::Unknown,
                    policy: Some(policy),
                    last_loaded_at: None,
                    lag_s: None,
                    checked_at: None,
                    check_run_id: None,
                    error: None,
                }),
            }
        }
    }
    // A state the release no longer sets a rule for is still shown, without the rule.
    out.extend(rows.into_iter().map(|r| r.into_dto(None)));
    out.sort_by(|a, b| {
        (freshness_rank(a.status), &a.name, &a.unique_id).cmp(&(
            freshness_rank(b.status),
            &b.name,
            &b.unique_id,
        ))
    });
    Ok(out)
}

fn freshness_rank(s: DbtFreshnessStatus) -> i32 {
    match s {
        DbtFreshnessStatus::Error => 0,
        DbtFreshnessStatus::Warn => 1,
        DbtFreshnessStatus::Unknown => 2,
        DbtFreshnessStatus::Fresh => 3,
        DbtFreshnessStatus::NotConfigured => 4,
    }
}

pub async fn list_freshness(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    raw: Option<String>,
) -> DbtResult<DbtFreshnessPage> {
    let q = Query::parse(raw);
    let want: Vec<DbtFreshnessStatus> = q
        .all("status")
        .into_iter()
        .map(|v| serde_json::from_value(Value::String(v.into())).map_err(|_| bad("invalid status")))
        .collect::<DbtResult<_>>()?;
    let after = match q.one("cursor") {
        None => None,
        Some(c) => {
            let s = cursor_of(c)?;
            let mut it = s.splitn(3, '\u{1f}');
            match (it.next(), it.next(), it.next()) {
                (Some(r), Some(n), Some(i)) => Some((
                    r.parse::<i32>()
                        .map_err(|_| domain(DbtHttpError::InvalidCursor))?,
                    n.to_string(),
                    i.to_string(),
                )),
                _ => return Err(domain(DbtHttpError::InvalidCursor)),
            }
        }
    };
    let scope = st
        .jobs
        .repo
        .history()
        .env_scope(ws, project, Some(q.required_uuid("env")?))
        .await?;
    let mut items: Vec<DbtFreshnessDto> = freshness_items(st, ws, project, &scope)
        .await?
        .into_iter()
        .filter(|d| want.is_empty() || want.contains(&d.status))
        .filter(|d| {
            after.as_ref().is_none_or(|(r, n, i)| {
                (
                    freshness_rank(d.status),
                    d.name.as_str(),
                    d.unique_id.as_str(),
                ) > (*r, n.as_str(), i.as_str())
            })
        })
        .collect();
    let more = items.len() > CATALOG_PAGE;
    items.truncate(CATALOG_PAGE);
    let next_cursor = more.then(|| {
        items.last().map(|d| {
            hex(&format!(
                "{}\u{1f}{}\u{1f}{}",
                freshness_rank(d.status),
                d.name,
                d.unique_id
            ))
        })
    });
    Ok(DbtFreshnessPage {
        items,
        next_cursor: next_cursor.flatten(),
    })
}

/// Status of each node with a stored state, by `unique_id`.
async fn freshness_statuses(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
) -> DbtResult<HashMap<String, DbtFreshnessStatus>> {
    Ok(st
        .jobs
        .repo
        .freshness()
        .states(ws, project, env)
        .await?
        .into_iter()
        .map(|r| (r.unique_id, crate::freshness::status_of(&r.status)))
        .collect())
}

pub async fn lineage(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    raw: Option<String>,
) -> DbtResult<DbtCatalogLineage> {
    let q = Query::parse(raw);
    let node = q
        .one("node")
        .ok_or_else(|| bad("node is required"))?
        .to_string();
    let (up, down) = (q.levels("up")?, q.levels("down")?);
    let cat = catalog(st, ws, project, &q).await?;
    let m = cat
        .manifest
        .as_ref()
        .ok_or_else(|| domain(DbtHttpError::NodeNotFound))?;
    let graph: HashMap<&str, &Value> = manifest_nodes(m)
        .into_iter()
        .filter(|(id, _)| {
            ["model.", "seed.", "snapshot.", "source."]
                .iter()
                .any(|p| id.starts_with(p))
        })
        .collect();
    if !graph.contains_key(node.as_str()) {
        return Err(domain(DbtHttpError::NodeNotFound));
    }
    let parents = |id: &str| -> Vec<&str> {
        graph
            .get(id)
            .and_then(|n| n.pointer("/depends_on/nodes"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|p| graph.contains_key(p))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for id in graph.keys() {
        for p in parents(id) {
            children.entry(p).or_default().push(id);
        }
    }
    let mut keep: HashSet<&str> = HashSet::new();
    let mut edges: HashSet<(&str, &str)> = HashSet::new();
    keep.insert(node.as_str());
    let mut walk = |levels: usize, upward: bool| {
        let mut queue: VecDeque<(&str, usize)> = VecDeque::from([(node.as_str(), 0)]);
        let mut seen: HashSet<&str> = HashSet::from([node.as_str()]);
        while let Some((id, d)) = queue.pop_front() {
            if d == levels {
                continue;
            }
            let next: Vec<&str> = if upward {
                parents(id)
            } else {
                children.get(id).cloned().unwrap_or_default()
            };
            for n in next {
                keep.insert(n);
                edges.insert(if upward { (n, id) } else { (id, n) });
                if seen.insert(n) {
                    queue.push_back((n, d + 1));
                }
            }
        }
    };
    walk(up, true);
    walk(down, false);
    let mut ids: Vec<&str> = keep.into_iter().collect();
    ids.sort();
    let mut edges: Vec<(&str, &str)> = edges.into_iter().collect();
    edges.sort();
    let states = st
        .jobs
        .repo
        .history()
        .states(project, cat.scope.env.id)
        .await?;
    let by_id: HashMap<&str, &StateRow> =
        states.iter().map(|s| (s.unique_id.as_str(), s)).collect();
    let tests = tests_by_node(Some(m), &states);
    let mut health = BTreeMap::new();
    let mut nodes = vec![];
    for id in ids {
        let n = graph[id];
        let rt = kind_of_id(id).unwrap_or(DbtResourceType::Model);
        health.insert(
            id.to_string(),
            health_of(
                rt,
                by_id.get(id).copied(),
                tests.get(id).copied().unwrap_or_default(),
            ),
        );
        nodes.push(DbtLineageNodeDto {
            unique_id: id.to_string(),
            name: str_of(n, "/name").unwrap_or(id).to_string(),
            resource_type: id.split('.').next().unwrap_or("model").to_string(),
            path: str_of(n, "/path").map(str::to_string),
            original_file_path: str_of(n, "/original_file_path").map(str::to_string),
            materialized: str_of(n, "/config/materialized").map(str::to_string),
        });
    }
    Ok(DbtCatalogLineage {
        lineage: DbtLineageDto {
            nodes,
            edges: edges
                .into_iter()
                .map(|(from, to)| DbtLineageEdgeDto {
                    from: from.to_string(),
                    to: to.to_string(),
                })
                .collect(),
            stale: false,
        },
        health,
    })
}

#[cfg(test)]
mod tests {
    use super::run_error_short;

    #[test]
    fn run_error_short_hides_credentials_and_keeps_the_rest() {
        let cases: &[(&str, Option<&str>)] = &[
            ("password=hunter2", Some("password=***")),
            ("password: hunter2", Some("password: ***")),
            ("password hunter2", Some("password ***")),
            ("password is hunter2 ok", Some("password is *** ok")),
            ("token: abc123def", Some("token: ***")),
            ("token=x failed", Some("token=*** failed")),
            ("db_password=x", Some("db_password=***")),
            (
                "Authorization: Bearer abc.def",
                Some("Authorization: Bearer ***"),
            ),
            ("Bearer abc123secret now", Some("Bearer *** now")),
            ("Basic dXNlcjpwYXNz now", Some("Basic *** now")),
            ("api_key=zzz", Some("api_key=***")),
            // Not credentials.
            (
                "relation sales_daily_aggregated_by_region_v2 does not exist",
                Some("relation sales_daily_aggregated_by_region_v2 does not exist"),
            ),
            ("token_count=5 too high", Some("token_count=5 too high")),
            ("primary key: duplicate", Some("primary key: duplicate")),
            (
                "host warehouse.internal.example.test unreachable",
                Some("host warehouse.internal.example.test unreachable"),
            ),
            // Credentials by look.
            ("key=AbCdEf0123456789AbCdEf0123456789", Some("key=***")),
            ("key: AbCdEf0123456789AbCdEf0123456789", Some("key: ***")),
            (
                "used ghp_abcdefghijklmnopqrstuvwxyz0123 here",
                Some("used *** here"),
            ),
            (
                "saw 0123456789abcdef0123456789abcdef here",
                Some("saw *** here"),
            ),
            // Paths go, the first line only.
            ("cannot read /srv/x/y.sql\nsecond", Some("cannot read …")),
            ("", None),
            ("\n  \n", None),
            // QA: names ending in key/secret/passphrase, in either separator, with short values.
            ("x-api-key: x", Some("x-api-key: ***")),
            (
                "aws_secret_access_key=abc",
                Some("aws_secret_access_key=***"),
            ),
            ("private_key: abc", Some("private_key: ***")),
            ("private-key=abc", Some("private-key=***")),
            ("passphrase: abc", Some("passphrase: ***")),
            ("api key: abc", Some("api key: ***")),
            ("secret key is abc", Some("secret key is ***")),
            ("primary_key: duplicate", Some("primary_key: duplicate")),
            // A quoted value with spaces goes to the closing quote.
            ("password=\"hunter two\" bad", Some("password=*** bad")),
            ("password: \"hunter two\" bad", Some("password: *** bad")),
            ("token='a b c' bad", Some("token=*** bad")),
            // A message about a label is not its value.
            (
                "password authentication failed for user bob",
                Some("password authentication failed for user bob"),
            ),
            ("token expired", Some("token expired")),
            ("Basic auth failed", Some("Basic auth failed")),
            ("bearer token missing", Some("bearer token missing")),
            ("secret is required", Some("secret is required")),
            ("Bearer token abc", Some("Bearer token ***")),
            ("token: expired", Some("token: expired")),
            // A dotted or prefixed name ends in the label.
            ("db.password=hunter2 x", Some("db.password=*** x")),
            ("db.password: hunter2", Some("db.password: ***")),
            ("sslpassword=hunter2", Some("sslpassword=***")),
            ("sslpassword: hunter2 x", Some("sslpassword: *** x")),
            ("ssl.key.password=hunter2", Some("ssl.key.password=***")),
            // The scheme may follow the colon with or without a space.
            (
                "Authorization:Bearer abc.def",
                Some("Authorization:Bearer ***"),
            ),
            ("Authorization:Bearer abc", Some("Authorization:Bearer ***")),
            (
                "Authorization: Bearer abc",
                Some("Authorization: Bearer ***"),
            ),
            (
                "authorization=Basic dXNlcjpwYXNz",
                Some("authorization=Basic ***"),
            ),
            (
                "Authorization: Basic SQL error",
                Some("Authorization: Basic *** error"),
            ),
            // `Basic` alone is a credential only when a base64 value follows.
            ("Basic SQL error", Some("Basic SQL error")),
            (
                "Basic authentication is required",
                Some("Basic authentication is required"),
            ),
            (
                "Basic Credentials rejected",
                Some("Basic Credentials rejected"),
            ),
            ("Basic dXNlcjpwYXNzd29yZA== bad", Some("Basic *** bad")),
            // Names that merely contain a label are kept.
            ("monkey: banana", Some("monkey: banana")),
            ("passwords differ", Some("passwords differ")),
        ];
        for &(input, want) in cases {
            assert_eq!(run_error_short(input).as_deref(), want, "{input:?}");
        }
    }

    /// One table per rule: (input, expected).
    fn check(cases: &[(&str, &str)]) {
        for &(input, want) in cases {
            assert_eq!(run_error_short(input).as_deref(), Some(want), "{input:?}");
        }
    }

    #[test]
    fn run_error_short_hides_a_passphrase_of_several_words() {
        check(&[
            ("password=correct horse battery staple", "password=***"),
            (
                "password=correct horse battery failed",
                "password=*** failed",
            ),
            (
                "password=correct horse battery, retry",
                "password=***, retry",
            ),
            ("password=aa bb cc dd ee ff", "password=*** ee ff"),
            (
                "password: correct horse battery staple x=1",
                "password: *** x=1",
            ),
            ("token=one two three user=bob", "token=*** user=bob"),
            ("password=hunter two and more", "password=*** and more"),
            // A word that is not ASCII is part of the password too.
            ("password=hunter mật khẩu", "password=***"),
            ("password=mật khẩu failed", "password=*** failed"),
            ("password=hunter đây khác", "password=***"),
        ]);
    }

    #[test]
    fn run_error_short_knows_more_names_of_a_credential() {
        check(&[
            ("passw0rd=hunter2", "passw0rd=***"),
            ("db_passw0rd: hunter2 x", "db_passw0rd: *** x"),
            ("auth=hunter2", "auth=***"),
            ("auth: hunter2", "auth: ***"),
            ("passcode=1234567", "passcode=***"),
            ("private_key=abc", "private_key=***"),
            ("privatekey=abc", "privatekey=***"),
            ("AWS_SECRETKEY=abc", "AWS_SECRETKEY=***"),
            ("accesskey=abc", "accesskey=***"),
            ("authkey=abc", "authkey=***"),
            // A bare `auth` is a word of the message, not a label.
            ("auth failed for the user", "auth failed for the user"),
            ("authentication failed", "authentication failed"),
        ]);
    }

    #[test]
    fn run_error_short_hides_a_quoted_value_with_an_escaped_quote_to_its_closing_quote() {
        check(&[
            (r#"password="a\"b c" failed"#, "password=*** failed"),
            (r#"password="ab\" cd" end"#, "password=*** end"),
            (r#"password='it\'s secret' end"#, "password=*** end"),
            (r#"token="x\"y" ok"#, "token=*** ok"),
            (r#"pw="a\"b c" failed"#, "pw=*** failed"),
            // Outside a hidden value the text is kept as it was written.
            (r#"say \"hi\" now"#, r#"say \"hi\" now"#),
        ]);
    }

    #[test]
    fn run_error_short_hides_an_unquoted_value_to_the_end_of_its_token() {
        // Rule: an unquoted value ends at `;` or `&`, or at a closing character (`,` `.` `)`), or at
        // the next space; when nothing closes it, the next word is plain text and not part of the
        // message, it is the rest of a password with a space in it (`spaced_value`).
        check(&[
            ("password=hunter two", "password=***"),
            ("password=hunter two three", "password=***"),
            ("password: hunter two", "password: ***"),
            ("password=hunter\\ two", "password=***"),
            ("password=hunter\\ two ok", "password=*** ok"),
            ("password=a\\ b\\ c ok", "password=*** ok"),
            // A backslash after another word is a path: it is left to `short_error`.
            ("C:\\Program Files failed", "… Files failed"),
            ("pw=12\\ 3", "pw=***"),
            ("token=a,b cd", "token=***"),
            ("token=a,b c", "token=*** c"),
            ("token=x failed", "token=*** failed"),
            ("token=x expired", "token=*** expired"),
            ("token=x and more", "token=*** and more"),
            ("password=a,b", "password=***"),
            ("password=hunter, retry", "password=***, retry"),
            ("password=hunter. retry", "password=***. retry"),
            ("password=hunter; user=bob", "password=***; user=bob"),
            ("password=hunter user=bob", "password=*** user=bob"),
            ("token: ab cd & more", "token: *** & more"),
            ("token: a b & more", "token: *** b & more"),
            ("x (password=hunter) y", "x (password=***) y"),
            ("password: \"a b\" failed", "password: *** failed"),
            ("password=hunter", "password=***"),
        ]);
    }

    #[test]
    fn run_error_short_basic_base64_is_told_from_a_word_by_its_shape() {
        check(&[
            // Short base64: a digit (`foo` is `Zm9v`), padding, or mixed case.
            ("Basic Zm9v", "Basic ***"),
            ("Basic Zm9v bad", "Basic *** bad"),
            ("Basic YTpi= bad", "Basic *** bad"),
            ("Basic dXNlcjpwYXNz", "Basic ***"),
            ("Basic dXNlcjpwYXNzd29yZA==", "Basic ***"),
            ("Basic AbCdEfGh", "Basic ***"),
            // Words and names are messages, not credentials.
            ("Basic McDonald", "Basic McDonald"),
            ("Basic OAuth", "Basic OAuth"),
            ("Basic SQLx", "Basic SQLx"),
            ("Basic PostgreSQL", "Basic PostgreSQL"),
            ("Basic SQLAlchemy", "Basic SQLAlchemy"),
            ("Basic authentication", "Basic authentication"),
            ("Basic Auth", "Basic Auth"),
        ]);
    }

    #[test]
    fn run_error_short_keeps_counts_and_ids_after_weak_labels() {
        check(&[
            (
                "Done. PASS=3 WARN=0 ERROR=1 SKIP=0 TOTAL=4",
                "Done. PASS=3 WARN=0 ERROR=1 SKIP=0 TOTAL=4",
            ),
            ("pass=1 tests", "pass=1 tests"),
            ("pw=2 failed", "pw=2 failed"),
            ("session_id: 5 expired", "session_id: 5 expired"),
            ("session_id=5 expired", "session_id=5 expired"),
            ("pass=hunter2 tests", "pass=*** tests"),
            ("pass: hunter2 tests", "pass: *** tests"),
            ("session_id: abc12 expired", "session_id: *** expired"),
            // The case of the name does not exempt a value; a long number is not a count.
            ("PW=hunter2", "PW=***"),
            ("PASS=hunter2", "PASS=***"),
            ("SESSION_ID=abc123def", "SESSION_ID=***"),
            ("pw=12345678", "pw=***"),
            // Up to 6 digits is a count, from 7 digits it is hidden (`session_id` is an id).
            ("pw=123456", "pw=123456"),
            ("pw=1234567", "pw=***"),
            ("pass=1234", "pass=1234"),
            ("session_id=1234567890", "session_id=***"),
            ("session_id: 1234567890 expired", "session_id: *** expired"),
            ("pw=0123456789", "pw=***"),
            // A strong label hides a number whatever its length.
            ("token=123456789", "token=***"),
            ("password=1", "password=***"),
            // Capital letters are no exemption (S3).
            ("Pw=hunter2", "Pw=***"),
            ("SESSIONID=abc123", "SESSIONID=***"),
            ("pass: 12345678 bad", "pass: *** bad"),
            ("PASS=3 WARN=0 ERROR=1", "PASS=3 WARN=0 ERROR=1"),
        ]);
    }

    #[test]
    fn run_error_short_hides_a_value_after_a_label_with_spaces_around_the_delimiter() {
        check(&[
            ("pw : hunter2", "pw : ***"),
            ("pw =hunter2", "pw =***"),
            ("pass = hunter2 ok", "pass = *** ok"),
            ("PASS : hunter2", "PASS : ***"),
            ("session_id : abc123def x", "session_id : *** x"),
            ("password : hunter2", "password : ***"),
            ("token = abc", "token = ***"),
            // `=` stays when the delimiter is glued to the value.
            ("password =hunter2", "password =***"),
            ("password :hunter2 x", "password :*** x"),
            // The count exemption holds with spaces too; a long number is hidden.
            ("pass = 3 WARN = 0", "pass = 3 WARN = 0"),
            ("pw : 12345678", "pw : ***"),
            ("cookie : a=b; c=d", "cookie : ***"),
            // Not labels: no delimiter follows.
            ("did not pass validation", "did not pass validation"),
            ("pass the test = 4", "pass the test = 4"),
        ]);
    }

    #[test]
    fn run_error_short_hides_a_quoted_value_after_a_weak_label_in_full() {
        check(&[
            (r#"pw: "a b" x"#, "pw: *** x"),
            ("pw : 'a b' x", "pw : *** x"),
            (r#"Pass : "x y z""#, "Pass : ***"),
            (r#"pass = "a b" ok"#, "pass = *** ok"),
            // Regression: a number after a weak label is still not hidden.
            ("pw: 3 x", "pw: 3 x"),
            ("pass : 12 tests", "pass : 12 tests"),
            ("pw : 12345678", "pw : ***"),
            ("mypw : hunter2", "mypw : hunter2"),
        ]);
    }

    #[test]
    fn run_error_short_hides_short_basic_and_scheme_after_any_name() {
        check(&[
            ("auth=Basic dTpw", "auth=Basic ***"),
            ("Basic dTpw", "Basic ***"),
            ("Bearer x", "Bearer ***"),
            ("hdr:Bearer abc failed", "hdr:Bearer *** failed"),
            ("Basic SQL error", "Basic SQL error"),
            ("Basic HTTP error", "Basic HTTP error"),
        ]);
    }

    #[test]
    fn run_error_short_hides_an_odbc_pwd_and_a_url_password() {
        check(&[
            (
                "Driver={x};Server=h;Pwd=s3cret;UID=u",
                "Driver={x};Server=h;Pwd=***;UID=u",
            ),
            ("DSN=x; PWD=a b; UID=u", "DSN=x; PWD=*** b; UID=u"),
            ("Server=h;Pwd=last", "Server=h;Pwd=***"),
            ("Server=h;Pwd=;UID=u", "Server=h;Pwd=;UID=u"),
            ("user=u&password=p&x=1", "user=u&password=***&x=1"),
        ]);
    }

    #[test]
    fn run_error_short_knows_pass_pw_cookie_credentials_and_sessionid() {
        check(&[
            ("pass: abc", "pass: ***"),
            ("pw=abc", "pw=***"),
            ("credentials=abc", "credentials=***"),
            ("sessionid=abc12", "sessionid=***"),
            ("session_id: abc", "session_id: ***"),
            ("cookie: a=b; c=d", "cookie: ***"),
            ("Set-Cookie: sid=abc; Path=/", "Set-Cookie: ***"),
            // Common words are labels only before `=` or `:`.
            ("did not pass validation", "did not pass validation"),
            ("all checks pass", "all checks pass"),
            ("credentials missing", "credentials missing"),
            ("credentials: missing", "credentials: missing"),
            ("no cookie sent", "no cookie sent"),
            // A short base64 value after `Basic` counts when it is padded or mixed case (`dTpw`).
            ("Basic YTpi= bad", "Basic *** bad"),
            ("Basic YTpi bad", "Basic *** bad"),
            ("Authorization: Basic YQ", "Authorization: Basic ***"),
        ]);
    }

    #[test]
    fn run_error_short_keeps_the_closing_characters_of_a_hidden_value() {
        check(&[
            ("(password=hunter2)", "(password=***)"),
            ("[token: abc]", "[token: ***]"),
            ("'password=x'", "'password=***'"),
            ("password=hunter2.", "password=***."),
            ("{\"password\":\"abc\"}", "{\"password\":***}"),
            ("(ghp_abcdefghijklmnopqrstuvwxyz0123)", "(***)"),
            (
                "saw 'AbCdEf0123456789AbCdEf0123456789', ok",
                "saw '***', ok",
            ),
            ("password=\"a b\")", "password=***)"),
        ]);
    }

    #[test]
    fn run_error_short_hides_a_credential_value_behind_a_look_alike_label() {
        // Known limit: a label spelled with a look-alike letter (Cyrillic `а`) is not recognised,
        // so a short value after it stays. A value that looks like a credential is hidden anyway.
        check(&[
            ("p\u{430}ssword=hunter2", "p\u{430}ssword=hunter2"),
            (
                "p\u{430}ssword=AbCdEf0123456789AbCdEf0123456789",
                "p\u{430}ssword=***",
            ),
        ]);
    }

    #[test]
    fn run_error_short_cuts_a_long_line_with_an_ellipsis() {
        let out = run_error_short(&format!("failed {}", "ab ".repeat(300))).unwrap();
        assert_eq!(out.chars().count(), 200);
        assert!(out.ends_with('…'), "{out}");
    }
    use super::*;

    #[test]
    fn a_release_schema_suffix_never_reaches_the_ui() {
        assert_eq!(clean_schema("analytics__r12"), "analytics");
        assert_eq!(clean_schema("analytics"), "analytics");
        assert_eq!(clean_schema("a__rx"), "a__rx");
        assert_eq!(clean_schema("a__r"), "a__r");
    }

    #[test]
    fn median_and_change() {
        assert_eq!(median(vec![3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(vec![1.0, 2.0, 3.0, 4.0]), Some(2.5));
        assert_eq!(median(vec![]), None);
        assert_eq!(change_pct(15.0, Some(10.0)), Some(50.0));
        assert_eq!(change_pct(5.0, Some(0.0)), None);
    }

    fn daily(tz: &str, start: &str) -> DbtPipelinePartition {
        DbtPipelinePartition {
            kind: DbtPartitionKind::Daily,
            timezone: tz.into(),
            start: start.parse().unwrap(),
            partition_var: None,
        }
    }

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    /// The window is cut in the pipeline's own zone, at a fixed instant, so no test depends on
    /// when it runs.
    #[test]
    fn the_grid_window_follows_the_time_zone_of_the_pipeline() {
        // 20:00 UTC on the 10th is already the 11th in Ho Chi Minh and still the 10th in UTC.
        let now = at("2026-12-10T20:00:00Z");
        let last = |tz: &str| {
            window_keys(Some(&daily(tz, "2020-01-01")), now)
                .last()
                .map(|d| d.to_string())
        };
        assert_eq!(last("UTC").as_deref(), Some("2026-12-10"));
        assert_eq!(last("Asia/Ho_Chi_Minh").as_deref(), Some("2026-12-11"));
        // 02:00 UTC on the 11th is still the 10th in New York.
        let now = at("2026-12-11T02:00:00Z");
        let keys = window_keys(Some(&daily("America/New_York", "2020-01-01")), now);
        assert_eq!(keys.len(), 7);
        assert_eq!(keys[0].to_string(), "2026-12-04");
        assert_eq!(keys[6].to_string(), "2026-12-10");
    }

    #[test]
    fn the_grid_window_is_empty_without_a_usable_partition_scheme() {
        let now = at("2026-12-10T00:00:00Z");
        assert!(window_keys(None, now).is_empty());
        assert!(window_keys(Some(&daily("Not/AZone", "2020-01-01")), now).is_empty());
        // A pipeline that starts two days ago has only three keys.
        assert_eq!(window_keys(Some(&daily("UTC", "2026-12-08")), now).len(), 3);
    }

    #[test]
    fn a_cursor_is_hex_of_its_text() {
        assert_eq!(unhex(&hex("a\u{1f}b")).as_deref(), Some("a\u{1f}b"));
        assert!(unhex("zz").is_none());
    }
}
