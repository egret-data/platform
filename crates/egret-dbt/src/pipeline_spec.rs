//! P4.4 pipeline as code: reads, checks and prints `pipelines/<name>.yml`.
//!
//! Pure: no database, no git host, no clock. The handlers in `pipeline_api` and the release
//! snapshot (`pipeline_store`) call these; nothing here runs a pipeline. A check finding carries a
//! stable `code` (see `egret_dbt_api::issue_codes`); the form editor and the code editor show the
//! same findings because both go through [`check`].

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use egret_dbt_api::issue_codes as code;
use egret_dbt_api::*;
use serde_json::{json, Value};

/// A pipeline file is small; anything bigger is refused before it is parsed.
pub const MAX_YAML_BYTES: usize = 64 * 1024;
pub const MAX_STEPS: usize = 30;
pub const MAX_TRIGGERS: usize = 5;
pub const MAX_DESCRIPTION: usize = 500;
pub const MAX_SELECTOR: usize = 500;
/// A pipeline has at most this many `notify` steps, tells at most this many distinct people, and
/// a message is at most this long (characters).
pub const MAX_NOTIFY_STEPS: usize = 5;
pub const MAX_NOTIFY_RECIPIENTS: usize = 10;
pub const MAX_NOTIFY_MESSAGE: usize = 2000;

fn ident_ok(s: &str, max_len: usize) -> bool {
    let mut it = s.chars();
    matches!(it.next(), Some('a'..='z'))
        && s.chars().count() <= max_len
        && it.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// `^[a-z][a-z0-9_]{0,62}$`
pub fn name_ok(s: &str) -> bool {
    ident_ok(s, 63)
}

pub const MAX_ASSET_NAME: usize = 128;

/// An asset name: dot-separated parts, each shaped like a pipeline name, 128 characters at most
/// (`raw.orders`, `mart.daily_sales`).
pub fn asset_name_ok(s: &str) -> bool {
    s.chars().count() <= MAX_ASSET_NAME && s.split('.').all(|part| ident_ok(part, MAX_ASSET_NAME))
}

fn step_id_ok(s: &str) -> bool {
    ident_ok(s, 41)
}

fn issue(path: impl Into<String>, code: &str, message: impl Into<String>) -> DbtPipelineIssue {
    DbtPipelineIssue {
        path: path.into(),
        step_id: None,
        line: None,
        column: None,
        suggestion: None,
        code: code.to_string(),
        message: message.into(),
    }
}

pub(crate) fn step_issue(
    i: usize,
    step: &DbtPipelineStepDto,
    sub: &str,
    c: &str,
    m: String,
) -> DbtPipelineIssue {
    let path = if sub.is_empty() {
        format!("steps[{i}]")
    } else {
        format!("steps[{i}].{sub}")
    };
    DbtPipelineIssue {
        step_id: Some(step.id.clone()),
        ..issue(path, c, m)
    }
}

// ── YAML in, YAML out ───────────────────────────────────────────────────────

/// A parsed file and whether it carried comments (a form edit would drop them).
pub struct Parsed {
    pub spec: DbtPipelineSpec,
    pub has_comments: bool,
}

/// Reads the YAML into a spec. A file that is too big, is not YAML or does not have the shape of
/// a pipeline answers one `yaml_syntax` finding with the line and column when the parser has them.
pub fn parse_yaml(text: &str) -> Result<Parsed, Box<DbtPipelineIssue>> {
    if text.len() > MAX_YAML_BYTES {
        return Err(Box::new(issue(
            "",
            code::LIMIT_EXCEEDED,
            format!("the file is over {} KB", MAX_YAML_BYTES / 1024),
        )));
    }
    match serde_norway::from_str::<DbtPipelineSpec>(text) {
        Ok(spec) => Ok(Parsed {
            spec,
            has_comments: has_comments(text),
        }),
        Err(e) => {
            let loc = e.location();
            Err(Box::new(DbtPipelineIssue {
                line: loc.as_ref().map(|l| l.line() as i32),
                column: loc.as_ref().map(|l| l.column() as i32),
                ..issue("", code::YAML_SYNTAX, e.to_string())
            }))
        }
    }
}

/// Whether the text has a `#` comment: one that starts a line or follows whitespace outside a
/// quoted string. A block scalar's `#` may be reported as a comment; that only locks the form.
pub fn has_comments(text: &str) -> bool {
    text.lines().any(|line| {
        let mut quote: Option<char> = None;
        let mut prev_space = true;
        for c in line.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') if prev_space => quote = Some(c),
                (None, '#') if prev_space => return true,
                _ => {}
            }
            prev_space = c.is_whitespace();
        }
        false
    })
}

/// Where a value sits, so only real spec defaults are dropped and a `params.vars` entry that
/// happens to be named `backoff`, `on_failure`, `on_overlap` or `delay_s` is kept.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DefaultLocation {
    Root,
    Steps,
    Step,
    Retry,
    Other,
}

/// Drops nulls, empty lists and default values so the printed file is the one a person writes.
fn strip_defaults(v: &mut serde_norway::Value) {
    strip_at(v, DefaultLocation::Root);
}

fn strip_at(v: &mut serde_norway::Value, at: DefaultLocation) {
    use serde_norway::Value as Y;
    match v {
        Y::Mapping(m) => {
            let drop: Vec<Y> = m
                .iter()
                .filter(|(k, val)| {
                    let k = k.as_str().unwrap_or("");
                    matches!(val, Y::Null)
                        || matches!(val, Y::Sequence(s) if s.is_empty())
                        || (at == DefaultLocation::Root
                            && k == "on_overlap"
                            && val.as_str() == Some("skip"))
                        || (at == DefaultLocation::Step
                            && k == "on_failure"
                            && val.as_str() == Some("stop"))
                        || (at == DefaultLocation::Retry
                            && k == "backoff"
                            && val.as_str() == Some("constant"))
                        || (at == DefaultLocation::Retry
                            && k == "delay_s"
                            && val.as_u64() == Some(60))
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in drop {
                m.remove(&k);
            }
            let keys: Vec<Y> = m.keys().cloned().collect();
            for k in keys {
                let next = match (at, k.as_str().unwrap_or("")) {
                    (DefaultLocation::Root, "steps") => DefaultLocation::Steps,
                    (DefaultLocation::Root, "retry") => DefaultLocation::Retry,
                    (DefaultLocation::Step, "retry") => DefaultLocation::Retry,
                    _ => DefaultLocation::Other,
                };
                if let Some(child) = m.get_mut(&k) {
                    strip_at(child, next);
                }
            }
        }
        Y::Sequence(s) => {
            let next = if at == DefaultLocation::Steps {
                DefaultLocation::Step
            } else {
                DefaultLocation::Other
            };
            for c in s {
                strip_at(c, next);
            }
        }
        _ => {}
    }
}

/// `serde_json`'s `arbitrary_precision` feature makes `serde_json::Number` serialize as a
/// one-key map named `$serde_json::private::Number` for every serializer other than
/// `serde_json` itself. `params` is a `serde_json::Value`, so without this pass every number
/// in it would reach the YAML as that map instead of a plain number. The feature is on in the
/// workspace build because `starlark` (through `egret-dataapi`) and `egret-workflow` enable it.
const SERDE_JSON_NUMBER_TOKEN: &str = "$serde_json::private::Number";

fn plain_yaml_numbers(v: &mut serde_norway::Value) {
    use serde_norway::Value as Y;
    match v {
        Y::Mapping(m) => {
            if m.len() == 1 {
                let number = m
                    .keys()
                    .next()
                    .filter(|k| k.as_str() == Some(SERDE_JSON_NUMBER_TOKEN))
                    .and_then(|k| m.get(k))
                    .and_then(Y::as_str)
                    .and_then(|s| s.parse::<serde_norway::Number>().ok());
                if let Some(n) = number {
                    *v = Y::Number(n);
                    return;
                }
            }
            let keys: Vec<Y> = m.keys().cloned().collect();
            for k in keys {
                if let Some(child) = m.get_mut(&k) {
                    plain_yaml_numbers(child);
                }
            }
        }
        Y::Sequence(s) => {
            for child in s {
                plain_yaml_numbers(child);
            }
        }
        _ => {}
    }
}

/// The canonical text of a spec: fixed key order, defaults left out, no comments.
pub fn to_yaml(spec: &DbtPipelineSpec) -> String {
    let mut v = serde_norway::to_value(spec).unwrap_or(serde_norway::Value::Null);
    plain_yaml_numbers(&mut v);
    strip_defaults(&mut v);
    serde_norway::to_string(&v).unwrap_or_default()
}

// ── Checks ──────────────────────────────────────────────────────────────────

/// What [`check`] found, and the graph of the steps.
pub struct Checked {
    pub errors: Vec<DbtPipelineIssue>,
    pub warnings: Vec<DbtPipelineIssue>,
    pub graph: DbtPipelineGraph,
}

fn tz_ok(tz: &str) -> bool {
    chrono_tz::Tz::from_str(tz).is_ok()
}

fn cron_ok(c: &str) -> bool {
    c.split_whitespace().count() == 5 && croner::Cron::from_str(c.trim()).is_ok()
}

fn is_dbt(t: DbtStepType) -> bool {
    !matches!(
        t,
        DbtStepType::WaitAsset | DbtStepType::Notify | DbtStepType::DbtRunOperation
    ) && !t.is_engine_kind()
}

/// `params.args.<name>` or `params.args.<name>[n]`: the strings of a run-operation that the
/// planner renders (a variable is allowed in them).
fn is_run_operation_arg(path: &str) -> bool {
    path.strip_prefix("params.args.").is_some_and(|r| {
        let (k, tail) = r.split_once('[').map_or((r, ""), |(k, t)| (k, t));
        let tail_ok = tail.is_empty()
            || tail
                .strip_suffix(']')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        !k.is_empty() && !k.contains('.') && tail_ok
    })
}

const MACRO_SHAPE: &str =
    "macro must be a plain macro name: lowercase letters, digits and _ (no package prefix)";

/// The findings about the macros of `dbt.run_operation` steps against the project's allowlist
/// (`run_operations` of `egret.yml`). Apart from `check` because the list comes from the policy.
/// A macro that is not a plain name is `check`'s finding; here it is skipped. The name is compared
/// as written: no case folding, no trimming.
pub fn check_allowlist(spec: &DbtPipelineSpec, allowed: &[String]) -> Vec<DbtPipelineIssue> {
    spec.steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.step_type == DbtStepType::DbtRunOperation)
        .filter_map(|(i, s)| {
            let m = s.params.get("macro")?.as_str()?;
            (crate::run_operation::macro_ok(m) && !allowed.iter().any(|a| a == m)).then(|| {
                step_issue(
                    i,
                    s,
                    "params.macro",
                    code::MACRO_NOT_ALLOWED,
                    NOT_LISTED.to_string(),
                )
            })
        })
        .collect()
}

/// The message of `macro_not_allowed`, on validate and on a refused plan.
pub const NOT_LISTED: &str = "macro is not listed in run_operations of egret.yml";

/// The pure checks of a `dbt.run_operation` step (the rules are `crate::run_operation`). The
/// allowlist of `egret.yml` is checked apart, where the policy is known. No message holds a value.
fn check_run_operation(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    use crate::pipeline_template::holds_secret_call;
    let mut bad = |path: &str, why: &str| {
        errors.push(step_issue(i, s, path, code::PARAM_INVALID, why.to_string()))
    };
    if let Some(p) = s.params.as_object() {
        let mut extra: Vec<&String> = p.keys().filter(|k| *k != "macro" && *k != "args").collect();
        extra.sort();
        for k in extra {
            bad(
                &format!("params.{k}"),
                &format!("`{k}` is not a parameter of `dbt.run_operation`"),
            );
        }
    }
    match s.params.get("macro") {
        Some(Value::String(m)) if holds_secret_call(m) => {
            bad("params.macro", "secret() cannot be used in a run_operation")
        }
        Some(Value::String(m)) if crate::run_operation::macro_ok(m) => {}
        Some(Value::String(_)) => bad("params.macro", MACRO_SHAPE),
        _ => bad("params.macro", "macro is required"),
    }
    let args = match s.params.get("args") {
        None | Some(Value::Null) => return,
        Some(a) => a,
    };
    // A value that calls `secret()` never reaches the command line; one with a variable is
    // checked here as an empty word and again, rendered, when the run is planned.
    let mut stand_in = args.clone();
    let mut secret_at: Vec<String> = vec![];
    if let Some(m) = stand_in.as_object_mut() {
        for (k, v) in m.iter_mut() {
            let mut one = |x: &mut Value, at: String| {
                if let Some(t) = x.as_str().filter(|t| t.contains("{{")) {
                    if holds_secret_call(t) {
                        secret_at.push(at);
                    }
                    *x = Value::String(String::new());
                }
            };
            match v {
                Value::Array(a) => {
                    for (n, x) in a.iter_mut().enumerate() {
                        one(x, format!("params.args.{k}[{n}]"));
                    }
                }
                _ => one(v, format!("params.args.{k}")),
            }
        }
    }
    for at in &secret_at {
        bad(at, "secret() cannot be used in a run_operation");
    }
    if secret_at.is_empty() {
        if let Err((suffix, why)) = crate::run_operation::check_args(&stand_in) {
            bad(&format!("params.args{suffix}"), &why);
        }
    }
}

fn check_unknown_params(
    errors: &mut Vec<DbtPipelineIssue>,
    i: usize,
    s: &DbtPipelineStepDto,
    known: &[&str],
) {
    let mut extra: Vec<&String> = s
        .params
        .as_object()
        .into_iter()
        .flat_map(|p| p.keys())
        .filter(|k| !known.contains(&k.as_str()))
        .collect();
    extra.sort();
    for k in extra {
        errors.push(step_issue(
            i,
            s,
            &format!("params.{k}"),
            code::PARAM_INVALID,
            format!("`{k}` is not a parameter of `{}`", s.step_type.as_str()),
        ));
    }
}

/// `raw` with each `{{ … }}` replaced by `x`: what the key rules are applied to before the
/// run renders it.
pub(crate) fn mask_placeholders(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        if let Some(j) = after.find("}}") {
            out.push('x');
            rest = &after[j + 2..];
        } else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn plain_object_key(raw: &str) -> bool {
    let out = mask_placeholders(raw);
    let mut forms = vec![out];
    for _ in 0..4 {
        let last = forms.last().expect("non-empty");
        let next = percent_decode_key(last);
        if &next == last {
            break;
        }
        forms.push(next);
    }
    forms.iter().all(|key| {
        if key.is_empty()
            || key.starts_with('/')
            || key.chars().any(char::is_control)
            || key.contains('\\')
        {
            return false;
        }
        let body = key.strip_suffix('/').unwrap_or(key);
        if body.is_empty() {
            return false;
        }
        body.split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
    })
}

fn percent_decode_key(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn check_soft_fail(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    if s.params.get("soft_fail").is_some_and(|v| !v.is_boolean()) {
        errors.push(step_issue(
            i,
            s,
            "params.soft_fail",
            code::PARAM_INVALID,
            "soft_fail is true or false".into(),
        ));
    }
}

/// Pure checks of `wait.object`'s params, in the spec's table order.
fn check_wait_object(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    let bad = |errors: &mut Vec<DbtPipelineIssue>, key: &str, c: &str, m: &str| {
        errors.push(step_issue(i, s, &format!("params.{key}"), c, m.to_string()))
    };
    match s.params.get("location").and_then(Value::as_str) {
        Some(l) if !l.trim().is_empty() && l.chars().count() <= 128 && !l.contains("{{") => {}
        Some(l) if !l.trim().is_empty() && l.chars().count() <= 128 => bad(
            errors,
            "location",
            code::PARAM_INVALID,
            "location is written as it is: no variable or secret here",
        ),
        _ => bad(
            errors,
            "location",
            code::PARAM_INVALID,
            "location is the name of a storage connection",
        ),
    }
    let key = s.params.get("key").and_then(Value::as_str);
    match key {
        Some(k) if !k.trim().is_empty() => {
            if k.chars().count() > 1024 {
                bad(
                    errors,
                    "key",
                    code::LIMIT_EXCEEDED,
                    "key is at most 1024 characters",
                );
            } else if k.contains("secret(") {
                bad(
                    errors,
                    "key",
                    code::PARAM_INVALID,
                    "a key cannot hold a secret",
                );
            } else if !plain_object_key(k) {
                bad(
                    errors,
                    "key",
                    code::KEY_INVALID,
                    "key is a plain object key: no .. or empty segment, no backslash",
                );
            }
        }
        _ => bad(errors, "key", code::PARAM_INVALID, "key is required"),
    }
    if let Some(v) = s.params.get("min_size_bytes") {
        let ok = v
            .as_i64()
            .is_some_and(|n| (1..=1_099_511_627_776).contains(&n));
        if !ok {
            bad(
                errors,
                "min_size_bytes",
                code::PARAM_INVALID,
                "min_size_bytes is 1 to 1099511627776",
            );
        }
        if key.is_some_and(|k| k.ends_with('/')) {
            bad(
                errors,
                "min_size_bytes",
                code::PARAM_INVALID,
                "min_size_bytes needs an object key, not a prefix",
            );
        }
    }
    crate::pipeline_wait::check_interval(errors, i, s);
    check_soft_fail(errors, i, s);
    check_unknown_params(
        errors,
        i,
        s,
        &[
            "location",
            "key",
            "min_size_bytes",
            "interval_s",
            "timeout_s",
            "soft_fail",
        ],
    );
}

/// The findings of a step of one of the R1.5 kinds, in this order: `timeout_s` missing
/// (`timeout_required`) or outside the type's bounds (`limit_exceeded`); then, for a type with an
/// executor in this build, its parameters (`param_invalid`), or, for one without,
/// `kind_not_supported` alone.
fn check_engine_kind(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    if let Some((_, max)) = s.step_type.timeout_bounds() {
        match s.params.get("timeout_s") {
            None | Some(Value::Null) => errors.push(step_issue(
                i,
                s,
                "params.timeout_s",
                code::TIMEOUT_REQUIRED,
                format!(
                    "`{}` needs `timeout_s` (at most {max})",
                    s.step_type.as_str()
                ),
            )),
            Some(v) if !v.as_i64().is_some_and(|t| (1..=max).contains(&t)) => {
                errors.push(step_issue(
                    i,
                    s,
                    "params.timeout_s",
                    code::LIMIT_EXCEEDED,
                    format!("timeout_s is 1 to {max}"),
                ))
            }
            Some(_) => {}
        }
    }
    if crate::step_exec::available(s.step_type) {
        check_kind_params(errors, i, s);
        if s.step_type == DbtStepType::ScriptContainer {
            crate::step_script::check_params(errors, i, s);
        }
    } else {
        errors.push(step_issue(
            i,
            s,
            "type",
            code::KIND_NOT_SUPPORTED,
            format!("`{}` steps are not available yet", s.step_type.as_str()),
        ));
    }
}

/// The pure checks of the params of a type that runs: what the editor's schema says, and what
/// is cheap to refuse before a run. The host is vetted separately, where DNS is allowed.
fn check_kind_params(errors: &mut Vec<DbtPipelineIssue>, i: usize, s: &DbtPipelineStepDto) {
    // Said after the params above, with its own code (`bad` holds `errors` until its last use).
    let mut origin_templated: Option<String> = None;
    let mut bad = |path: &str, why: &str| {
        errors.push(step_issue(
            i,
            s,
            &format!("params.{path}"),
            code::PARAM_INVALID,
            why.to_string(),
        ))
    };
    // The schema says `additionalProperties: false`: a key it does not list is refused too.
    // `wait.object` reports its unknowns last, after its own table of checks.
    if s.step_type != DbtStepType::WaitObject {
        if let Some(known) = engine_kind_schema(s.step_type)
            .get("properties")
            .and_then(Value::as_object)
        {
            let mut extra: Vec<&String> = s
                .params
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys())
                .filter(|k| !known.contains_key(*k))
                .collect();
            extra.sort();
            for k in extra {
                bad(
                    k,
                    &format!("`{k}` is not a parameter of `{}`", s.step_type.as_str()),
                );
            }
        }
    }
    match s.step_type {
        DbtStepType::HttpRequest => {
            if !matches!(
                s.params.get("method").and_then(Value::as_str),
                Some("GET" | "POST" | "PUT" | "PATCH" | "DELETE")
            ) {
                bad("method", "method is one of GET, POST, PUT, PATCH, DELETE");
            }
            match s.params.get("url").and_then(Value::as_str) {
                None => bad("url", "url is required"),
                Some(u) if crate::pipeline_template::holds_secret_call(u) => {
                    bad("url", "the url cannot hold a secret")
                }
                Some(u) if crate::pipeline_template::url_origin(u).is_none() => {
                    bad("url", "the url must be http or https")
                }
                // A template is for the path and the query: where the request goes is written.
                Some(u) => {
                    origin_templated = crate::pipeline_template::check_url_origin(u, None).err();
                }
            }
            match s.params.get("expect") {
                None | Some(Value::Null) => {}
                Some(Value::Array(a))
                    if !a.is_empty()
                        && a.iter()
                            .all(|v| v.as_u64().is_some_and(|c| (100..=599).contains(&c))) => {}
                Some(_) => bad("expect", "expect lists status codes from 100 to 599"),
            }
            if let Some(h) = s.params.get("headers") {
                let ok = h.as_object().is_some_and(|h| {
                    h.len() <= 32
                        && h.iter().all(|(k, v)| {
                            v.is_string() && !egret_egress::is_forbidden_request_header(k)
                        })
                });
                if !ok {
                    bad("headers", "headers is an object of text values (at most 32) and cannot set Host, Content-Length or Proxy-*");
                }
            }
            if s.params
                .get("body")
                .is_some_and(|b| !b.is_string() && !b.is_null())
            {
                bad("body", "body must be text");
            }
        }
        DbtStepType::WaitTime => {
            match crate::step_wait::wait_for(&s.params, chrono::Utc::now()) {
                Err(why) => bad(
                    if s.params.get("until").is_some() {
                        "until"
                    } else {
                        "duration_s"
                    },
                    &why,
                ),
                Ok(w) => {
                    let t = s.params.get("timeout_s").and_then(Value::as_u64);
                    // A fixed wait longer than the budget can never finish; an `until` is
                    // checked again when it runs, since the next occurrence moves.
                    if s.params.get("duration_s").is_some() && t.is_some_and(|t| w.as_secs() > t) {
                        bad("duration_s", "duration_s is longer than timeout_s");
                    }
                }
            }
        }
        DbtStepType::SqlQuery => crate::pipeline_sql::check_params(errors, i, s),
        DbtStepType::WaitSql => {
            crate::pipeline_sql::check_params(errors, i, s);
            crate::pipeline_wait::check_interval(errors, i, s);
            check_soft_fail(errors, i, s);
        }
        DbtStepType::WaitHttp => {
            crate::pipeline_wait::check_http_params(errors, i, s);
            crate::pipeline_wait::check_interval(errors, i, s);
            check_soft_fail(errors, i, s);
        }
        DbtStepType::WaitObject => check_wait_object(errors, i, s),
        _ => {}
    }
    if let Some(m) = origin_templated {
        errors.push(step_issue(
            i,
            s,
            "params.url",
            code::HTTP_URL_ORIGIN_TEMPLATED,
            m,
        ));
    }
}

/// `path` is a line of `commands` (`params.commands[0]`) or a value of `env` (`params.env.K`),
/// not something deeper.
fn is_script_text(path: &str) -> bool {
    let line = path
        .strip_prefix("params.commands[")
        .and_then(|r| r.strip_suffix(']'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let env = path
        .strip_prefix("params.env.")
        .is_some_and(|k| !k.is_empty() && !k.contains(['.', '[']));
    line || env
}

/// Every string of the step's params is a valid template for this file.
fn check_templates(
    errors: &mut Vec<DbtPipelineIssue>,
    spec: &DbtPipelineSpec,
    i: usize,
    s: &DbtPipelineStepDto,
) {
    let inputs: Vec<&str> = spec.inputs.iter().map(|x| x.name.as_str()).collect();
    let steps: Vec<&str> = spec.steps.iter().map(|x| x.id.as_str()).collect();
    let ctx = crate::pipeline_template::CheckCtx {
        partitioned: spec.partition.is_some(),
        inputs: &inputs,
        steps: &steps,
    };
    // Only a string that is a param of the step itself is rendered when the run is planned: one
    // inside an object or a list (`headers`) goes out as written, so a variable there would be
    // sent as text. `secret()` is not a variable and is opened by the step.
    fn walk(
        v: &Value,
        path: String,
        nested: bool,
        ctx: &crate::pipeline_template::CheckCtx<'_>,
        out: &mut Vec<(String, &'static str, String)>,
    ) {
        match v {
            Value::String(t) if t.contains("{{") => {
                if let Err(m) = crate::pipeline_template::check(t, ctx) {
                    out.push((path, code::PARAM_INVALID, m));
                } else if nested && crate::pipeline_template::holds_variable(t) {
                    out.push((
                        path,
                        code::TEMPLATE_NOT_RENDERED_HERE,
                        "a variable is filled in only in a top-level text value of the step, a line of `commands` or a value of `env`; inside any other list or map such as `headers` only `{{ secret('NAME') }}` is allowed".into(),
                    ));
                }
            }
            Value::Array(a) => a
                .iter()
                .enumerate()
                .for_each(|(n, x)| walk(x, format!("{path}[{n}]"), true, ctx, out)),
            Value::Object(m) => m
                .iter()
                .for_each(|(k, x)| walk(x, format!("{path}.{k}"), true, ctx, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    match s.params.as_object() {
        Some(m) => m
            .iter()
            .for_each(|(k, x)| walk(x, format!("params.{k}"), false, &ctx, &mut found)),
        None => walk(&s.params, "params".into(), true, &ctx, &mut found),
    }
    // A script step renders a variable in a line of `commands` and in a value of `env`.
    let script = s.step_type == DbtStepType::ScriptContainer;
    // A line of `commands` is text a shell reads and a log may show: it never carries a secret
    // (`env` is where the step opens one).
    if script {
        if let Some(lines) = s.params.get("commands").and_then(Value::as_array) {
            for (n, l) in lines.iter().enumerate() {
                if l.as_str()
                    .is_some_and(crate::pipeline_template::holds_secret_call)
                {
                    found.push((
                        format!("params.commands[{n}]"),
                        code::PARAM_INVALID,
                        "`secret()` cannot be used in `commands`; pass it through `env`".into(),
                    ));
                }
            }
        }
    }
    for (path, c, m) in found {
        if c == code::TEMPLATE_NOT_RENDERED_HERE
            && ((script && is_script_text(&path))
                || (s.step_type == DbtStepType::DbtRunOperation && is_run_operation_arg(&path)))
        {
            continue;
        }
        errors.push(step_issue(i, s, &path, c, m));
    }
}

fn check_selector(
    errors: &mut Vec<DbtPipelineIssue>,
    i: usize,
    step: &DbtPipelineStepDto,
    key: &str,
) {
    let Some(v) = step.params.get(key) else {
        return;
    };
    let ok = v.as_str().is_some_and(|s| {
        !s.trim().is_empty() && s.len() <= MAX_SELECTOR && !s.chars().any(char::is_control)
    });
    if !ok {
        errors.push(step_issue(
            i,
            step,
            &format!("params.{key}"),
            code::SELECTOR_INVALID,
            format!(
                "`{key}` must be a non-empty dbt selector of at most {MAX_SELECTOR} characters"
            ),
        ));
    }
}

/// Checks one retry policy. `at` is `retry` (pipeline default) or `steps[i].retry`; paths are
/// `{at}.{key}`. Reports one error per field in order attempts -> delay_s -> max_delay_s.
fn check_retry(r: &DbtPipelineRetry, at: &str, errors: &mut Vec<DbtPipelineIssue>) {
    if !(0..=5).contains(&r.attempts) {
        errors.push(issue(
            format!("{at}.attempts"),
            code::RETRY_INVALID,
            "`attempts` is 0 to 5 (retries after the first try)",
        ));
    }
    if !(1..=3600).contains(&r.delay_s) {
        errors.push(issue(
            format!("{at}.delay_s"),
            code::RETRY_INVALID,
            "`delay_s` is 1 to 3600 seconds",
        ));
    }
    match r.backoff {
        DbtRetryBackoff::Constant => {
            if r.max_delay_s.is_some() {
                errors.push(issue(
                    format!("{at}.max_delay_s"),
                    code::RETRY_INVALID,
                    "`max_delay_s` only goes with `backoff: exponential`",
                ));
            }
        }
        DbtRetryBackoff::Exponential => match r.max_delay_s {
            None => errors.push(issue(
                format!("{at}.max_delay_s"),
                code::RETRY_INVALID,
                "`exponential` needs `max_delay_s`",
            )),
            Some(max) if !(r.delay_s..=86400).contains(&max) => errors.push(issue(
                format!("{at}.max_delay_s"),
                code::RETRY_INVALID,
                "`max_delay_s` is at least `delay_s` and at most 86400",
            )),
            Some(_) => {}
        },
    }
}

/// G2: how deep `all`/`any` may nest, and how many leaves a condition may have.
pub const MAX_CONDITION_DEPTH: usize = 4;
pub const MAX_CONDITION_LEAVES: usize = 32;

/// Every leaf of a condition, sorted and each once.
pub fn leaves(cond: &AssetCondition) -> Vec<String> {
    fn walk(c: &AssetCondition, out: &mut BTreeSet<String>) {
        match c {
            AssetCondition::Asset(name) => {
                out.insert(name.clone());
            }
            AssetCondition::All(kids) | AssetCondition::Any(kids) => {
                kids.iter().for_each(|k| walk(k, out))
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(cond, &mut out);
    out.into_iter().collect()
}

/// Evaluates a condition over the set of satisfied asset names.
pub fn evaluate(cond: &AssetCondition, satisfied: &BTreeSet<String>) -> bool {
    match cond {
        AssetCondition::Asset(name) => satisfied.contains(name),
        AssetCondition::All(kids) => kids.iter().all(|k| evaluate(k, satisfied)),
        AssetCondition::Any(kids) => kids.iter().any(|k| evaluate(k, satisfied)),
    }
}

/// The condition a `wait_asset` step's params describe: `condition`, else the single `asset`
/// sugar form.
pub fn params_condition(params: &Value) -> Option<AssetCondition> {
    if let Some(v) = params.get("condition") {
        return parse_condition_value(v).ok();
    }
    params
        .get("asset")
        .and_then(Value::as_str)
        .map(|a| AssetCondition::Asset(a.to_string()))
}

/// The condition of a `wait_asset` step: `params.condition`, else the single `params.asset`
/// sugar form.
pub fn wait_asset_condition(s: &DbtPipelineStepDto) -> Option<AssetCondition> {
    params_condition(&s.params)
}

/// The condition of an asset trigger: `condition`, else the single `asset` sugar form.
pub fn trigger_condition(t: &DbtPipelineTrigger) -> Option<AssetCondition> {
    match t {
        DbtPipelineTrigger::Asset { asset, condition } => condition
            .clone()
            .or_else(|| asset.clone().map(AssetCondition::Asset)),
        DbtPipelineTrigger::Schedule { .. } => None,
    }
}

/// The leaves of an asset trigger's condition; empty for a schedule trigger.
pub fn trigger_leaves(t: &DbtPipelineTrigger) -> Vec<String> {
    trigger_condition(t).map(|c| leaves(&c)).unwrap_or_default()
}

enum CondParseError {
    Ambiguous(String),
    Invalid(String),
}

fn parse_condition_value(v: &Value) -> Result<AssetCondition, CondParseError> {
    let Some(map) = v.as_object() else {
        return Err(CondParseError::Invalid(
            "a condition node is an object with one of `asset`, `all` and `any`".into(),
        ));
    };
    if map.len() > 1 {
        return Err(CondParseError::Ambiguous(
            "a condition node is exactly one of `asset`, `all` and `any`".into(),
        ));
    }
    let Some((key, val)) = map.iter().next() else {
        return Err(CondParseError::Invalid(
            "a condition node is exactly one of `asset`, `all` and `any`".into(),
        ));
    };
    match key.as_str() {
        "asset" => match val.as_str() {
            Some(a) => Ok(AssetCondition::Asset(a.to_string())),
            None => Err(CondParseError::Invalid("`asset` is a string".into())),
        },
        "all" => Ok(AssetCondition::All(parse_condition_list(key, val)?)),
        "any" => Ok(AssetCondition::Any(parse_condition_list(key, val)?)),
        other => Err(CondParseError::Invalid(format!(
            "unknown condition key `{other}`; use `asset`, `all` or `any`"
        ))),
    }
}

fn parse_condition_list(key: &str, v: &Value) -> Result<Vec<AssetCondition>, CondParseError> {
    let arr = v
        .as_array()
        .ok_or_else(|| CondParseError::Invalid(format!("`{key}` is a list of condition nodes")))?;
    arr.iter().map(parse_condition_value).collect()
}

struct CondIssue {
    suffix: String,
    code: &'static str,
    message: String,
}

fn leaf_count(cond: &AssetCondition) -> usize {
    match cond {
        AssetCondition::Asset(_) => 1,
        AssetCondition::All(kids) | AssetCondition::Any(kids) => kids.iter().map(leaf_count).sum(),
    }
}

fn condition_issues(cond: &AssetCondition, declared: &BTreeSet<String>) -> Vec<CondIssue> {
    fn walk(
        cond: &AssetCondition,
        rel: &str,
        above: usize,
        declared: &BTreeSet<String>,
        out: &mut Vec<CondIssue>,
    ) {
        match cond {
            AssetCondition::Asset(name) => {
                if name.trim().is_empty() {
                    out.push(CondIssue {
                        suffix: rel.to_string(),
                        code: code::ASSET_UNKNOWN,
                        message: "name the asset".into(),
                    });
                } else if name.starts_with("ext.") && !declared.contains(name) {
                    out.push(CondIssue {
                        suffix: rel.to_string(),
                        code: code::ASSET_UNKNOWN,
                        message: format!("`{name}` is not a declared external asset"),
                    });
                }
            }
            AssetCondition::All(kids) | AssetCondition::Any(kids) => {
                let key = if matches!(cond, AssetCondition::All(_)) {
                    "all"
                } else {
                    "any"
                };
                let depth = above + 1;
                if depth > MAX_CONDITION_DEPTH {
                    out.push(CondIssue {
                        suffix: rel.to_string(),
                        code: code::ASSET_CONDITION_TOO_DEEP,
                        message: format!(
                            "a condition nests at most {MAX_CONDITION_DEPTH} levels deep"
                        ),
                    });
                    return;
                }
                if kids.is_empty() {
                    out.push(CondIssue {
                        suffix: rel.to_string(),
                        code: code::ASSET_CONDITION_EMPTY,
                        message: format!("`{key}` needs at least one condition"),
                    });
                }
                for (i, kid) in kids.iter().enumerate() {
                    walk(kid, &format!("{rel}.{key}[{i}]"), depth, declared, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    if leaf_count(cond) > MAX_CONDITION_LEAVES {
        out.push(CondIssue {
            suffix: String::new(),
            code: code::ASSET_CONDITION_TOO_LARGE,
            message: format!("a condition has at most {MAX_CONDITION_LEAVES} leaves"),
        });
    }
    walk(cond, "", 0, declared, &mut out);
    out
}

/// Checks a spec. `file_name` is the name of the file it was read from (without `.yml`), when it
/// came from one: the two must agree. Pool and asset names are checked against the workspace by
/// the caller that knows it, not here; `check` treats every `ext.` leaf as undeclared.
pub fn check(spec: &DbtPipelineSpec, file_name: Option<&str>) -> Checked {
    check_with_external(spec, file_name, &BTreeSet::new())
}

/// Checks a spec against the external assets declared in its project. `ext.` leaves not in
/// `declared_external` are `asset_unknown`.
pub fn check_with_external(
    spec: &DbtPipelineSpec,
    file_name: Option<&str>,
    declared_external: &BTreeSet<String>,
) -> Checked {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if !name_ok(&spec.name) {
        errors.push(issue(
            "name",
            code::NAME_INVALID,
            "a pipeline name starts with a lowercase letter and has up to 63 lowercase letters, digits or underscores",
        ));
    } else if file_name.is_some_and(|f| f != spec.name) {
        errors.push(issue(
            "name",
            code::NAME_MISMATCH,
            "the name must equal the file name",
        ));
    }
    if spec
        .description
        .as_ref()
        .is_some_and(|d| d.chars().count() > MAX_DESCRIPTION)
    {
        errors.push(issue(
            "description",
            code::LIMIT_EXCEEDED,
            format!("the description is over {MAX_DESCRIPTION} characters"),
        ));
    }
    if let Some(p) = &spec.partition {
        if !tz_ok(&p.timezone) {
            errors.push(issue(
                "partition.timezone",
                code::TIMEZONE_INVALID,
                format!("`{}` is not an IANA time zone", p.timezone),
            ));
        }
        if let Some(v) = &p.partition_var {
            let shape = v.len() <= 63
                && v.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && v.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            if !shape || spec.inputs.iter().any(|i| &i.name == v) {
                errors.push(issue(
                    "partition.partition_var",
                    code::PARAM_INVALID,
                    "partition_var starts with a lowercase letter, has up to 63 lowercase letters, digits or underscores, and is not the name of an input",
                ));
            }
        }
    }
    if spec.triggers.len() > MAX_TRIGGERS {
        errors.push(issue(
            "triggers",
            code::LIMIT_EXCEEDED,
            format!("at most {MAX_TRIGGERS} triggers"),
        ));
    }
    for (i, t) in spec.triggers.iter().enumerate() {
        match t {
            DbtPipelineTrigger::Schedule { cron, timezone } => {
                if !cron_ok(cron) {
                    errors.push(issue(
                        format!("triggers[{i}].cron"),
                        code::TRIGGER_INVALID_CRON,
                        format!("`{cron}` is not a five-field cron expression"),
                    ));
                }
                if !tz_ok(timezone) {
                    errors.push(issue(
                        format!("triggers[{i}].timezone"),
                        code::TIMEZONE_INVALID,
                        format!("`{timezone}` is not an IANA time zone"),
                    ));
                }
            }
            DbtPipelineTrigger::Asset { asset, condition } => {
                if spec.partition.is_none() {
                    errors.push(issue(
                        format!("triggers[{i}]"),
                        code::PARTITION_REQUIRED_FOR_ASSET_TRIGGER,
                        "an asset trigger needs the pipeline to be partitioned",
                    ));
                }
                match (asset, condition) {
                    (Some(_), Some(_)) => errors.push(issue(
                        format!("triggers[{i}].condition"),
                        code::ASSET_CONDITION_AMBIGUOUS,
                        "use `asset` or `condition`, not both",
                    )),
                    (None, None) => errors.push(issue(
                        format!("triggers[{i}].condition"),
                        code::ASSET_TRIGGER_EMPTY,
                        "give `asset` or `condition`",
                    )),
                    (Some(a), None) => {
                        if a.trim().is_empty() {
                            errors.push(issue(
                                format!("triggers[{i}].asset"),
                                code::ASSET_UNKNOWN,
                                "name the asset",
                            ));
                        } else if a.starts_with("ext.") && !declared_external.contains(a) {
                            errors.push(issue(
                                format!("triggers[{i}].asset"),
                                code::ASSET_UNKNOWN,
                                format!("`{a}` is not a declared external asset"),
                            ));
                        }
                    }
                    (None, Some(c)) => {
                        for f in condition_issues(c, declared_external) {
                            errors.push(issue(
                                format!("triggers[{i}].condition{}", f.suffix),
                                f.code,
                                f.message,
                            ));
                        }
                    }
                }
            }
        }
    }

    if let Some(r) = &spec.retry {
        check_retry(r, "retry", &mut errors);
    }

    // Steps.
    if spec.steps.is_empty() || spec.steps.len() > MAX_STEPS {
        errors.push(issue(
            "steps",
            code::LIMIT_EXCEEDED,
            format!("a pipeline has 1 to {MAX_STEPS} steps"),
        ));
    }
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, s) in spec.steps.iter().enumerate() {
        if !step_id_ok(&s.id) {
            errors.push(step_issue(
                i,
                s,
                "id",
                code::NAME_INVALID,
                "a step id starts with a lowercase letter and has up to 41 lowercase letters, digits or underscores".into(),
            ));
        }
        if seen.insert(&s.id, i).is_some() {
            errors.push(step_issue(
                i,
                s,
                "id",
                code::STEP_ID_DUPLICATE,
                format!("the step id `{}` is used twice", s.id),
            ));
        }
        for (j, a) in s.after.iter().enumerate() {
            if !spec.steps.iter().any(|o| &o.id == a) {
                errors.push(step_issue(
                    i,
                    s,
                    &format!("after[{j}]"),
                    code::STEP_ID_UNKNOWN_AFTER,
                    format!("`{a}` is not a step of this pipeline"),
                ));
            }
        }
        for (j, a) in s.publish_assets.iter().enumerate() {
            if !asset_name_ok(a) {
                errors.push(step_issue(
                    i,
                    s,
                    &format!("publish_assets[{j}]"),
                    code::NAME_INVALID,
                    "an asset name is lowercase letters, digits and underscores in dot-separated parts, each starting with a letter, up to 128 characters".into(),
                ));
            }
        }
        check_templates(&mut errors, spec, i, s);
        if let Some(r) = &s.retry {
            check_retry(r, &format!("steps[{i}].retry"), &mut errors);
        }
        if is_dbt(s.step_type) {
            check_unknown_params(
                &mut errors,
                i,
                s,
                &[
                    "select",
                    "exclude",
                    "vars",
                    "full_refresh",
                    "pass_partition",
                ],
            );
            if s.params.get("full_refresh").and_then(Value::as_bool) == Some(true) {
                errors.push(step_issue(
                    i,
                    s,
                    "params.full_refresh",
                    code::FULL_REFRESH_IN_CODE,
                    "a full refresh is chosen when a run starts, never in the file".into(),
                ));
            }
            check_selector(&mut errors, i, s, "select");
            check_selector(&mut errors, i, s, "exclude");
        } else if s.step_type == DbtStepType::DbtRunOperation {
            check_run_operation(&mut errors, i, s);
        } else if s.step_type.is_engine_kind() {
            check_engine_kind(&mut errors, i, s);
        } else if s.step_type == DbtStepType::WaitAsset {
            let asset = s.params.get("asset");
            let condition = s.params.get("condition");
            match (asset, condition) {
                (Some(_), Some(_)) => errors.push(step_issue(
                    i,
                    s,
                    "params.condition",
                    code::ASSET_CONDITION_AMBIGUOUS,
                    "use `params.asset` or `params.condition`, not both".into(),
                )),
                (None, None) => errors.push(step_issue(
                    i,
                    s,
                    "params.asset",
                    code::ASSET_UNKNOWN,
                    "name the asset to wait for, or set a condition".into(),
                )),
                (Some(a), None) => {
                    let name = a.as_str().map(str::trim).filter(|a| !a.is_empty());
                    match name {
                        None => errors.push(step_issue(
                            i,
                            s,
                            "params.asset",
                            code::ASSET_UNKNOWN,
                            "name the asset to wait for".into(),
                        )),
                        Some(a) if a.starts_with("ext.") && !declared_external.contains(a) => {
                            errors.push(step_issue(
                                i,
                                s,
                                "params.asset",
                                code::ASSET_UNKNOWN,
                                format!("`{a}` is not a declared external asset"),
                            ))
                        }
                        Some(_) => {}
                    }
                }
                (None, Some(v)) => match parse_condition_value(v) {
                    Ok(c) => {
                        for f in condition_issues(&c, declared_external) {
                            errors.push(step_issue(
                                i,
                                s,
                                &format!("params.condition{}", f.suffix),
                                f.code,
                                f.message,
                            ));
                        }
                    }
                    Err(CondParseError::Ambiguous(m)) => errors.push(step_issue(
                        i,
                        s,
                        "params.condition",
                        code::ASSET_CONDITION_AMBIGUOUS,
                        m,
                    )),
                    Err(CondParseError::Invalid(m)) => {
                        errors.push(step_issue(i, s, "params.condition", code::PARAM_INVALID, m))
                    }
                },
            }
            let t = s.params.get("timeout_s").and_then(Value::as_i64);
            if !t.is_some_and(|t| (60..=172_800).contains(&t)) {
                errors.push(step_issue(
                    i,
                    s,
                    "params.timeout_s",
                    code::LIMIT_EXCEEDED,
                    "timeout_s is 60 to 172800".into(),
                ));
            }
            check_soft_fail(&mut errors, i, s);
            check_unknown_params(
                &mut errors,
                i,
                s,
                &["asset", "condition", "partition", "timeout_s", "soft_fail"],
            );
        } else {
            if s.params
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.chars().count() > MAX_NOTIFY_MESSAGE)
            {
                errors.push(step_issue(
                    i,
                    s,
                    "params.message",
                    code::LIMIT_EXCEEDED,
                    format!("a notify message is at most {MAX_NOTIFY_MESSAGE} characters"),
                ));
            }
            let raw_channel = s.params.get("channel").and_then(Value::as_str);
            if raw_channel.is_none_or(|c| c.trim().is_empty()) {
                errors.push(step_issue(
                    i,
                    s,
                    "params.channel",
                    code::LIMIT_EXCEEDED,
                    "a notify step needs a channel".into(),
                ));
            }
            let channel = raw_channel.filter(|c| matches!(*c, "email" | "slack" | "webhook"));
            if raw_channel.is_some_and(|c| !c.trim().is_empty()) && channel.is_none() {
                errors.push(step_issue(
                    i,
                    s,
                    "params.channel",
                    code::PARAM_INVALID,
                    "channel is one of email, slack, webhook".into(),
                ));
            }
            if let Some(ch) = channel {
                let refused: &[&str] = match ch {
                    "webhook" => &["to"],
                    _ => &["url", "secret"],
                };
                for key in refused {
                    if s.params.get(*key).is_some() {
                        errors.push(step_issue(
                            i,
                            s,
                            &format!("params.{key}"),
                            code::PARAM_INVALID,
                            format!("`{key}` is not a parameter of a {ch} notify step"),
                        ));
                    }
                }
            }
            match s.params.get("when") {
                None | Some(Value::Null) => {}
                Some(Value::String(w))
                    if matches!(w.as_str(), "failure" | "success" | "always") => {}
                Some(_) => errors.push(step_issue(
                    i,
                    s,
                    "params.when",
                    code::PARAM_INVALID,
                    "when is one of failure, success, always".into(),
                )),
            }
            if let Some(ch) = channel {
                match ch {
                    "email" => {
                        if !s
                            .params
                            .get("to")
                            .and_then(Value::as_str)
                            .is_some_and(crate::pipeline_notify::valid_recipient)
                        {
                            errors.push(step_issue(
                                i,
                                s,
                                "params.to",
                                code::LIMIT_EXCEEDED,
                                "an email notify step needs `to`: an email address or the id of a workspace member"
                                    .into(),
                            ));
                        }
                    }
                    "slack" => {
                        if !s
                            .params
                            .get("to")
                            .and_then(Value::as_str)
                            .is_some_and(crate::pipeline_notify::slack_channel_ok)
                        {
                            errors.push(step_issue(
                                i,
                                s,
                                "params.to",
                                code::PARAM_INVALID,
                                "a slack notify step needs `to`: a channel such as #data-alerts, or a channel id"
                                    .into(),
                            ));
                        }
                    }
                    "webhook" => {
                        match s
                            .params
                            .get("url")
                            .and_then(Value::as_str)
                            .filter(|u| !u.trim().is_empty())
                        {
                            None => errors.push(step_issue(
                                i,
                                s,
                                "params.url",
                                code::PARAM_INVALID,
                                "a webhook notify step needs `url`: an https address".into(),
                            )),
                            Some(url) => {
                                if let Some((c, m)) =
                                    crate::pipeline_notify::webhook_url_base_problem(url)
                                {
                                    errors.push(step_issue(i, s, "params.url", c, m.into()));
                                }
                            }
                        }
                        match s.params.get("secret") {
                            None | Some(Value::Null) => {}
                            Some(Value::String(secret)) => {
                                if !crate::pipeline_notify::secret_name_ok(secret) {
                                    errors.push(step_issue(
                                        i,
                                        s,
                                        "params.secret",
                                        code::PARAM_INVALID,
                                        "secret is the name of a workspace secret".into(),
                                    ));
                                }
                            }
                            Some(_) => errors.push(step_issue(
                                i,
                                s,
                                "params.secret",
                                code::PARAM_INVALID,
                                "secret is the name of a workspace secret".into(),
                            )),
                        }
                    }
                    _ => {}
                }
            }
            for key in ["to", "url", "secret"] {
                if s.params
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.contains("{{"))
                {
                    errors.push(step_issue(
                        i,
                        s,
                        &format!("params.{key}"),
                        code::PARAM_INVALID,
                        "write where the message goes as it is: no variable or secret here".into(),
                    ));
                }
            }
            if s.params
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(crate::pipeline_template::holds_secret_call)
            {
                errors.push(step_issue(
                    i,
                    s,
                    "params.message",
                    code::PARAM_INVALID,
                    "a notify message cannot hold a secret".into(),
                ));
            }
        }
    }

    let notify: Vec<&DbtPipelineStepDto> = spec
        .steps
        .iter()
        .filter(|s| s.step_type == DbtStepType::Notify)
        .collect();
    if notify.len() > MAX_NOTIFY_STEPS {
        errors.push(issue(
            "steps",
            code::LIMIT_EXCEEDED,
            format!("a pipeline has at most {MAX_NOTIFY_STEPS} notify steps"),
        ));
    }
    if crate::pipeline_notify::recipients(spec).len() > MAX_NOTIFY_RECIPIENTS {
        errors.push(issue(
            "steps",
            code::LIMIT_EXCEEDED,
            format!("a pipeline tells at most {MAX_NOTIFY_RECIPIENTS} different people"),
        ));
    }

    let (order, cyclic) = topo_order(&spec.steps);
    if cyclic {
        errors.push(issue(
            "steps",
            code::CYCLE,
            "the `after` lists of the steps form a cycle",
        ));
    } else if has_parallel_layer(&spec.steps) {
        warnings.push(issue(
            "steps",
            code::STEPS_SERIALIZED,
            "steps that could run side by side run one at a time for now",
        ));
    }

    let graph = DbtPipelineGraph {
        nodes: order
            .iter()
            .enumerate()
            .map(|(n, &i)| {
                let s = &spec.steps[i];
                DbtGraphNode {
                    id: s.id.clone(),
                    step_type: s.step_type,
                    label: s.label.clone().unwrap_or_else(|| s.id.clone()),
                    order: n as i32 + 1,
                }
            })
            .collect(),
        edges: spec
            .steps
            .iter()
            .flat_map(|s| {
                s.after
                    .iter()
                    .filter(|a| spec.steps.iter().any(|o| &&o.id == a))
                    .map(|a| DbtGraphEdge {
                        from: a.clone(),
                        to: s.id.clone(),
                    })
            })
            .collect(),
        parallel: false,
    };
    Checked {
        errors,
        warnings,
        graph,
    }
}

/// Indexes of the steps in run order: topological, ties in file order. The flag is `true` when the
/// `after` lists have a cycle (the order then falls back to file order). Unknown `after` ids are
/// ignored here; they are reported separately.
pub(crate) fn topo_order(steps: &[DbtPipelineStepDto]) -> (Vec<usize>, bool) {
    let idx: BTreeMap<&str, usize> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut deps: Vec<BTreeSet<usize>> = steps
        .iter()
        .map(|s| {
            s.after
                .iter()
                .filter_map(|a| idx.get(a.as_str()).copied())
                .collect()
        })
        .collect();
    let mut done = vec![false; steps.len()];
    let mut out = Vec::with_capacity(steps.len());
    while out.len() < steps.len() {
        let Some(next) = (0..steps.len()).find(|&i| !done[i] && deps[i].is_empty()) else {
            return ((0..steps.len()).collect(), true);
        };
        done[next] = true;
        out.push(next);
        for d in deps.iter_mut() {
            d.remove(&next);
        }
    }
    (out, false)
}

/// Whether some two steps do not depend on each other, so a parallel runner could overlap them.
fn has_parallel_layer(steps: &[DbtPipelineStepDto]) -> bool {
    let idx: BTreeMap<&str, usize> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    // Layer of a step = 1 + the deepest layer it waits for.
    let mut layer = vec![0usize; steps.len()];
    let (order, _) = topo_order(steps);
    for &i in &order {
        layer[i] = steps[i]
            .after
            .iter()
            .filter_map(|a| idx.get(a.as_str()))
            .map(|&d| layer[d] + 1)
            .max()
            .unwrap_or(0);
    }
    let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
    for l in layer {
        *counts.entry(l).or_default() += 1;
    }
    counts.values().any(|&n| n > 1)
}

// ── Step types ──────────────────────────────────────────────────────────────

fn dbt_params_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "select": {"type": "string", "maxLength": MAX_SELECTOR},
            "exclude": {"type": "string", "maxLength": MAX_SELECTOR},
            "vars": {"type": "object"},
            "full_refresh": {"type": "boolean", "const": false,
                "description": "A true value in a file is refused; choose it when you run."},
            "pass_partition": {"type": "boolean"}
        },
        "additionalProperties": false
    })
}

fn entry(t: DbtStepType, label: &str, params_schema: Value) -> DbtStepTypeDto {
    let enabled = crate::step_exec::available(t);
    DbtStepTypeDto {
        step_type: t,
        label: label.to_string(),
        params_schema,
        kind: t.kind(),
        requires: crate::step_exec::requires(t),
        enabled,
        disabled_reason: (!enabled).then(|| code::KIND_NOT_SUPPORTED.to_string()),
    }
}

fn timeout_property(t: DbtStepType) -> Value {
    let (default, max) = t.timeout_bounds().unwrap_or((60, 172_800));
    json!({"type": "integer", "minimum": 1, "maximum": max, "default": default})
}

fn soft_fail_property() -> Value {
    json!({"type": "boolean", "default": false,
        "description": "when the wait times out, skip this step and the steps after it instead of failing the run"})
}

/// `params` of an R1.5 type. The properties are the contract the editor builds its form from;
/// an executor may refuse more than the schema says (a host, a connection, an image).
fn engine_kind_schema(t: DbtStepType) -> Value {
    let timeout = timeout_property(t);
    match t {
        DbtStepType::SqlQuery => json!({
            "type": "object",
            "required": ["connection", "catalog", "sql", "timeout_s"],
            "properties": {
                "connection": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "name of a connection of the workspace"},
                "catalog": {"type": "string", "minLength": 1, "maxLength": 128,
                    "pattern": "^[A-Za-z0-9_-]+$"},
                "sql": {"type": "string", "minLength": 1, "maxLength": 20000,
                    "description": "One statement. A template such as `{{ params.x }}` or `{{ ds }}` stands where one value goes (not in a string, a quoted name, a comment or a table/column name) and is sent as a prepared-statement parameter, never pasted into the text; `secret()` and unknown names such as `{{ vars.x }}` are refused. It should be idempotent: a retry runs it again. Cancelling the run does not stop the statement on the engine. No rows are kept."},
                "timeout_s": timeout
            },
            "additionalProperties": false
        }),
        DbtStepType::HttpRequest => json!({
            "type": "object",
            "required": ["method", "url", "timeout_s"],
            "properties": {
                "method": {"enum": ["GET", "POST", "PUT", "PATCH", "DELETE"]},
                "url": {"type": "string", "minLength": 1},
                "headers": {"type": "object", "additionalProperties": {"type": "string"}},
                "body": {"type": "string"},
                "expect": {"type": "array", "items": {"type": "integer", "minimum": 100, "maximum": 599}},
                "timeout_s": timeout
            },
            "additionalProperties": false
        }),
        DbtStepType::WaitTime => json!({
            "type": "object",
            "required": ["timeout_s"],
            "properties": {
                "duration_s": {"type": "integer", "minimum": 1,
                    "description": "wait this long; give this or `until`"},
                "until": {"type": "string", "pattern": "^[0-2][0-9]:[0-5][0-9]$",
                    "description": "wait until this time of day (`HH:MM`) in `timezone`"},
                "timezone": {"type": "string"},
                "timeout_s": timeout
            },
            "additionalProperties": false
        }),
        DbtStepType::WaitSql => json!({
            "type": "object",
            "required": ["connection", "catalog", "sql", "interval_s", "timeout_s"],
            "properties": {
                "connection": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "name of a connection of the workspace"},
                "catalog": {"type": "string", "minLength": 1, "maxLength": 128,
                    "pattern": "^[A-Za-z0-9_-]+$"},
                "sql": {"type": "string", "minLength": 1, "maxLength": 20000,
                    "description": "One read-only statement. A template such as `{{ params.x }}` or `{{ ds }}` stands where one value goes (not in a string, a quoted name, a comment or a table/column name) and is sent as a prepared-statement parameter on every poll, never pasted into the text; `secret()` and unknown names such as `{{ vars.x }}` are refused. Done when it returns a row whose first cell is not null, false, 0 or empty. No rows are kept."},
                "interval_s": {"type": "integer", "minimum": 30, "maximum": 86400,
                    "description": "seconds between two probes; at most timeout_s"},
                "timeout_s": timeout,
                "soft_fail": soft_fail_property()
            },
            "additionalProperties": false
        }),
        DbtStepType::WaitHttp => json!({
            "type": "object",
            "required": ["url", "interval_s", "timeout_s"],
            "properties": {
                "url": {"type": "string", "minLength": 1,
                    "description": "http or https; no template or secret in the URL"},
                "headers": {"type": "object", "additionalProperties": {"type": "string"},
                    "description": "values may call secret('NAME'); the author needs workflow:use_secrets"},
                "expect": {"type": "array", "items": {"type": "integer", "minimum": 100, "maximum": 599},
                    "description": "statuses that count as yes; default any 2xx"},
                "json_path": {"type": "string", "maxLength": 200,
                    "description": "names and [n] indexes joined by dots, read from a JSON body of at most 256 KiB"},
                "json_equals": {"description": "the value json_path must hold; without it json_path must be there and not null, false, 0 or empty"},
                "interval_s": {"type": "integer", "minimum": 30, "maximum": 86400,
                    "description": "seconds between two probes; at most timeout_s"},
                "timeout_s": timeout,
                "soft_fail": soft_fail_property()
            },
            "additionalProperties": false
        }),
        DbtStepType::WaitObject => json!({
            "type": "object",
            "required": ["location", "key", "interval_s", "timeout_s"],
            "properties": {
                "location": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "name of a storage connection of the workspace"},
                "key": {"type": "string", "minLength": 1, "maxLength": 1024,
                    "description": "an object key under the connection's prefix; a key ending in / is a prefix and is done when anything lies under it. May use run variables such as {{ ds }}"},
                "min_size_bytes": {"type": "integer", "minimum": 1, "maximum": 1099511627776i64,
                    "description": "objects only: done when the object is at least this large"},
                "interval_s": {"type": "integer", "minimum": 30, "maximum": 86400,
                    "description": "seconds between two probes; at most timeout_s"},
                "timeout_s": timeout,
                "soft_fail": soft_fail_property()
            },
            "additionalProperties": false
        }),
        DbtStepType::ScriptContainer => json!({
            "type": "object",
            "required": ["image", "commands", "timeout_s"],
            "properties": {
                "image": {"type": "string", "minLength": 1,
                    "description": "must be on the workspace's image allowlist"},
                "commands": {"type": "array", "minItems": 1, "items": {"type": "string"}},
                "env": {"type": "object", "additionalProperties": {"type": "string"},
                    "description": "a value of `env` may be `{{ secret('NAME') }}` or hold a run variable such as `{{ ds }}`; no warehouse credential is added. A run variable is filled in only in a top-level text value, in a line of `commands` and in a value of `env`; any other list or map and `secret()` in `commands` are refused"},
                "timeout_s": timeout
            },
            "additionalProperties": false
        }),
        _ => json!({"type": "object"}),
    }
}

/// `params` of `dbt.run_operation`; the rules are those of `crate::run_operation`.
fn run_operation_schema() -> Value {
    json!({
        "type": "object",
        "required": ["macro"],
        "properties": {
            "macro": {"type": "string", "pattern": "^[a-z_][a-z0-9_]{0,63}$",
                "description": "a project macro, listed in `run_operations` of egret.yml; no package prefix, no template"},
            "args": {"type": "object", "maxProperties": 32,
                "propertyNames": {"pattern": "^[A-Za-z_][A-Za-z0-9_]{0,63}$"},
                "additionalProperties": {"oneOf": [
                    {"type": "string", "maxLength": 1024, "description": "no { or }, no control character; may use {{ var }}"},
                    {"type": "integer"},
                    {"type": "boolean"},
                    {"type": "array", "maxItems": 100, "items": {"oneOf": [
                        {"type": "string", "maxLength": 1024}, {"type": "integer"}, {"type": "boolean"}]}}
                ]},
                "description": "at most 16 KiB once encoded; no nested object, no float, no null; secret() is refused"}
        },
        "additionalProperties": false
    })
}

/// The step types, with the JSON Schema of each `params`. `enabled` says whether this build runs
/// the type; the R1.5 types are declared before they run, so a file naming one is refused with
/// `kind_not_supported` rather than as an unknown value.
pub fn step_types() -> DbtStepTypeList {
    let dbt = |t, l: &str| entry(t, l, dbt_params_schema());
    let mut items = vec![
        dbt(DbtStepType::DbtBuild, "dbt build"),
        dbt(DbtStepType::DbtRun, "dbt run"),
        dbt(DbtStepType::DbtTest, "dbt test"),
        dbt(DbtStepType::DbtSeed, "dbt seed"),
        dbt(DbtStepType::DbtSnapshot, "dbt snapshot"),
        dbt(DbtStepType::DbtSourceFreshness, "dbt source freshness"),
        entry(
            DbtStepType::WaitAsset,
            "Wait for an asset",
            json!({
                "type": "object",
                "required": ["asset", "timeout_s"],
                "properties": {
                    "asset": {"type": "string", "minLength": 1},
                    "partition": {"enum": ["same", "previous"], "default": "same"},
                    "timeout_s": {"type": "integer", "minimum": 60, "maximum": 172800},
                    "soft_fail": soft_fail_property()
                },
                "additionalProperties": false
            }),
        ),
        entry(
            DbtStepType::Notify,
            "Notify",
            json!({
                "type": "object",
                "required": ["channel"],
                "properties": {
                    "channel": {"enum": ["email", "slack", "webhook"]},
                    "to": {"type": "string",
                           "description": "email: an address, or the id of a user who is a member of the workspace; slack: a channel, #name or its id"},
                    "url": {"type": "string", "maxLength": 2048,
                            "description": "webhook: an https address, written as it is (no variable, no secret)"},
                    "secret": {"type": "string", "maxLength": 128,
                               "description": "webhook: the name of a workspace secret that signs the body (X-Egret-Signature); the author needs workflow:use_secrets"},
                    "message": {"type": "string", "maxLength": 2000},
                    "when": {"enum": ["failure", "success", "always"], "default": "failure"}
                },
                "additionalProperties": false
            }),
        ),
    ];
    for (t, l) in [
        (DbtStepType::SqlQuery, "SQL query"),
        (DbtStepType::HttpRequest, "HTTP request"),
        (DbtStepType::WaitTime, "Wait for a time"),
        (DbtStepType::WaitSql, "Wait for a query"),
        (DbtStepType::WaitHttp, "Wait for a URL"),
        (DbtStepType::WaitObject, "Wait for a file"),
        (DbtStepType::ScriptContainer, "Script in a container"),
    ] {
        items.push(entry(t, l, engine_kind_schema(t)));
    }
    items.push(entry(
        DbtStepType::DbtRunOperation,
        "dbt run-operation",
        run_operation_schema(),
    ));
    DbtStepTypeList { items }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "\
name: daily_sales
description: Daily revenue
partition:
  kind: daily
  timezone: Asia/Ho_Chi_Minh
  start: 2026-01-01
triggers:
  - kind: schedule
    cron: \"0 2 * * *\"
    timezone: Asia/Ho_Chi_Minh
steps:
  - id: staging
    type: dbt.build
    params:
      select: tag:staging
  - id: marts
    type: dbt.build
    after: [staging]
    params:
      select: tag:marts
";

    fn good() -> DbtPipelineSpec {
        parse_yaml(GOOD).ok().unwrap().spec
    }

    fn codes_of(c: &Checked) -> Vec<&str> {
        c.errors.iter().map(|i| i.code.as_str()).collect()
    }

    fn step(id: &str, after: &[&str]) -> DbtPipelineStepDto {
        DbtPipelineStepDto {
            id: id.into(),
            label: None,
            step_type: DbtStepType::DbtBuild,
            params: json!({}),
            after: after.iter().map(|a| a.to_string()).collect(),
            on_failure: DbtStepOnFailure::Stop,
            retry: None,
            publish_assets: vec![],
        }
    }

    #[test]
    fn a_good_file_parses_and_checks_clean() {
        let p = parse_yaml(GOOD).ok().unwrap();
        assert!(!p.has_comments);
        assert_eq!(p.spec.steps.len(), 2);
        let c = check(&p.spec, Some("daily_sales"));
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
        assert!(c.warnings.is_empty());
        assert_eq!(c.graph.nodes[0].id, "staging");
        assert_eq!(c.graph.nodes[1].order, 2);
        assert_eq!(c.graph.edges.len(), 1);
        assert!(!c.graph.parallel);
    }

    #[test]
    fn spec_to_yaml_to_spec_is_stable_and_drops_defaults() {
        let spec = good();
        let y = to_yaml(&spec);
        assert!(!y.contains("on_overlap"), "{y}");
        assert!(!y.contains("on_failure"), "{y}");
        assert!(!y.contains("null"), "{y}");
        let back = parse_yaml(&y).ok().unwrap().spec;
        assert_eq!(to_yaml(&back), y);
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&spec).unwrap()
        );
        // The name comes first, then the description, the way a person writes it.
        assert!(y.starts_with("name: daily_sales\ndescription:"), "{y}");
    }

    #[test]
    fn comments_are_noticed_outside_quotes_only() {
        assert!(has_comments("# top\nname: a"));
        assert!(has_comments("name: a # trailing"));
        assert!(!has_comments("name: \"a # not a comment\""));
        assert!(!has_comments("name: 'a #b'\nselect: tag:x#y"));
        let p = parse_yaml(&format!("# owner: data\n{GOOD}")).ok().unwrap();
        assert!(p.has_comments);
    }

    #[test]
    fn a_broken_file_is_one_yaml_syntax_finding_with_a_line() {
        let e = parse_yaml("name: a\nsteps: [").err().unwrap();
        assert_eq!(e.code, code::YAML_SYNTAX);
        assert!(e.line.is_some());
        let e = parse_yaml("name: a\n").err().unwrap();
        assert_eq!(
            e.code,
            code::YAML_SYNTAX,
            "a file with no steps has the wrong shape"
        );
        let e = parse_yaml(&"x".repeat(MAX_YAML_BYTES + 1)).err().unwrap();
        assert_eq!(e.code, code::LIMIT_EXCEEDED);
    }

    #[test]
    fn names_and_the_file_name() {
        let mut s = good();
        s.name = "Daily".into();
        assert_eq!(codes_of(&check(&s, None)), [code::NAME_INVALID]);
        s.name = "daily".into();
        assert_eq!(codes_of(&check(&s, Some("other"))), [code::NAME_MISMATCH]);
        assert!(check(&s, Some("daily")).errors.is_empty());
        s.name = format!("a{}", "b".repeat(63));
        assert_eq!(codes_of(&check(&s, None)), [code::NAME_INVALID]);
    }

    #[test]
    fn triggers_are_checked() {
        let mut s = good();
        s.triggers = vec![
            DbtPipelineTrigger::Schedule {
                cron: "0 2 * *".into(),
                timezone: "Mars/Base".into(),
            },
            DbtPipelineTrigger::Schedule {
                cron: "* * * * * *".into(),
                timezone: "UTC".into(),
            },
        ];
        let c = check(&s, None);
        assert_eq!(
            codes_of(&c),
            [
                code::TRIGGER_INVALID_CRON,
                code::TIMEZONE_INVALID,
                code::TRIGGER_INVALID_CRON
            ]
        );
        assert_eq!(c.errors[0].path, "triggers[0].cron");
        s.triggers = vec![
            DbtPipelineTrigger::Schedule {
                cron: "0 2 * * 1-5".into(),
                timezone: "UTC".into(),
            };
            6
        ];
        assert_eq!(codes_of(&check(&s, None)), [code::LIMIT_EXCEEDED]);
    }

    #[test]
    fn an_asset_trigger_needs_a_partition() {
        let mut s = good();
        s.partition = None;
        s.triggers = vec![DbtPipelineTrigger::Asset {
            asset: Some("raw.orders".into()),
            condition: None,
        }];
        assert_eq!(
            codes_of(&check(&s, None)),
            [code::PARTITION_REQUIRED_FOR_ASSET_TRIGGER]
        );
    }

    #[test]
    fn partition_timezone_is_checked() {
        let mut s = good();
        s.partition.as_mut().unwrap().timezone = "Nowhere".into();
        assert_eq!(codes_of(&check(&s, None)), [code::TIMEZONE_INVALID]);
    }

    #[test]
    fn step_ids_after_and_cycles() {
        let mut s = good();
        s.steps = vec![step("a", &[]), step("a", &[]), step("b", &["zzz"])];
        let c = check(&s, None);
        assert_eq!(
            codes_of(&c),
            [code::STEP_ID_DUPLICATE, code::STEP_ID_UNKNOWN_AFTER]
        );
        assert_eq!(c.errors[1].step_id.as_deref(), Some("b"));
        assert_eq!(c.errors[1].path, "steps[2].after[0]");

        s.steps = vec![step("a", &["b"]), step("b", &["a"])];
        assert_eq!(codes_of(&check(&s, None)), [code::CYCLE]);
        s.steps = vec![step("a", &["a"])];
        assert_eq!(codes_of(&check(&s, None)), [code::CYCLE]);

        s.steps = vec![];
        assert_eq!(codes_of(&check(&s, None)), [code::LIMIT_EXCEEDED]);
        s.steps = (0..31).map(|i| step(&format!("s{i}"), &[])).collect();
        assert!(codes_of(&check(&s, None)).contains(&code::LIMIT_EXCEEDED));
        s.steps = vec![step("Bad-Id", &[])];
        assert_eq!(codes_of(&check(&s, None)), [code::NAME_INVALID]);
    }

    #[test]
    fn independent_steps_warn_that_they_run_one_at_a_time() {
        let mut s = good();
        s.steps = vec![step("a", &[]), step("b", &[]), step("c", &["a", "b"])];
        let c = check(&s, None);
        assert!(c.errors.is_empty());
        assert_eq!(c.warnings.len(), 1);
        assert_eq!(c.warnings[0].code, code::STEPS_SERIALIZED);
        assert!(!c.graph.parallel);
        let ids: Vec<_> = c.graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c"]);
        // A chain has nothing to serialize.
        s.steps = vec![step("a", &[]), step("b", &["a"])];
        assert!(check(&s, None).warnings.is_empty());
    }

    #[test]
    fn run_order_is_topological_with_ties_in_file_order() {
        let mut s = good();
        s.steps = vec![
            step("c", &["b"]),
            step("b", &["a"]),
            step("a", &[]),
            step("z", &[]),
        ];
        let c = check(&s, None);
        let ids: Vec<_> = c.graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "z"]);
        let orders: Vec<_> = c.graph.nodes.iter().map(|n| n.order).collect();
        assert_eq!(orders, [1, 2, 3, 4]);
    }

    #[test]
    fn params_are_checked_by_step_type() {
        let mut s = good();
        s.steps[0].params = json!({"full_refresh": true, "select": "  "});
        let c = check(&s, None);
        assert_eq!(
            codes_of(&c),
            [code::FULL_REFRESH_IN_CODE, code::SELECTOR_INVALID]
        );
        assert_eq!(c.errors[0].path, "steps[0].params.full_refresh");
        s.steps[0].params = json!({"full_refresh": false, "select": "tag:x+", "exclude": "legacy"});
        assert!(check(&s, None).errors.is_empty());

        s.steps[0].step_type = DbtStepType::WaitAsset;
        s.steps[0].params = json!({"asset": "raw.orders", "timeout_s": 30});
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        s.steps[0].params = json!({"timeout_s": 3600});
        assert_eq!(codes_of(&check(&s, None)), [code::ASSET_UNKNOWN]);
        s.steps[0].params = json!({"asset": "raw.orders", "timeout_s": 3600});
        assert!(check(&s, None).errors.is_empty());

        s.steps[0].step_type = DbtStepType::DbtBuild;
        s.steps[0].params = json!({});
        for bad in [
            "",
            "Raw.orders",
            "raw..orders",
            "1raw",
            "raw orders",
            &"a".repeat(129),
        ] {
            s.steps[0].publish_assets = vec![bad.into()];
            let c = check(&s, None);
            assert_eq!(codes_of(&c), [code::NAME_INVALID], "{bad}");
            assert_eq!(c.errors[0].path, "steps[0].publish_assets[0]");
        }
        s.steps[0].publish_assets = vec!["mart.daily_sales".into(), "a".repeat(128)];
        assert!(check(&s, None).errors.is_empty());
        s.steps[0].publish_assets.clear();

        s.steps[0].step_type = DbtStepType::Notify;
        s.steps[0].params = json!({"message": "hi"});
        assert_eq!(codes_of(&check(&s, None)), [code::LIMIT_EXCEEDED]);
        s.steps[0].params = json!({"channel": "data-alerts"});
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.channel");
        s.steps[0].params = json!({"channel": "slack", "to": "#ops"});
        assert!(check(&s, None).errors.is_empty());
    }

    #[test]
    fn step_types_cover_every_type_once() {
        let l = step_types();
        assert_eq!(l.items.len(), 16);
        let all: BTreeSet<String> = l
            .items
            .iter()
            .map(|t| {
                serde_json::to_value(t.step_type)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(all.len(), 16);
        assert!(all.contains("dbt.run_operation"));
        assert!(all.contains("wait_asset") && all.contains("dbt.source_freshness"));
        assert!(all.contains("wait.object"));
    }

    fn notify_step(id: &str, to: &str, message: Option<&str>) -> DbtPipelineStepDto {
        let mut params = json!({"channel": "email", "to": to});
        if let Some(m) = message {
            params["message"] = json!(m);
        }
        DbtPipelineStepDto {
            step_type: DbtStepType::Notify,
            params,
            ..step(id, &[])
        }
    }

    #[test]
    fn notify_steps_recipients_and_messages_are_limited() {
        let mut s = good();
        // Five steps to five people is fine; the same person twice counts once.
        s.steps = (0..5)
            .map(|i| notify_step(&format!("n{i}"), &format!("p{i}@x.test"), None))
            .collect();
        assert!(check(&s, None).errors.is_empty());
        s.steps.push(notify_step("n5", "p0@X.test", None));
        assert_eq!(codes_of(&check(&s, None)), [code::LIMIT_EXCEEDED]);
        assert_eq!(check(&s, None).errors[0].path, "steps");
        // Eleven different people over five steps cannot happen (one `to` per step), so the
        // recipient cap is what a later multi-recipient `to` would hit; the helper counts them.
        assert_eq!(crate::pipeline_notify::recipients(&s).len(), 5);
        s.steps.truncate(1);
        s.steps[0] = notify_step("n0", "p@x.test", Some(&"m".repeat(2000)));
        assert!(check(&s, None).errors.is_empty());
        s.steps[0] = notify_step("n0", "p@x.test", Some(&"m".repeat(2001)));
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        assert_eq!(c.errors[0].path, "steps[0].params.message");
    }

    fn notify_issues(params: serde_json::Value) -> Checked {
        let mut s = good();
        s.inputs.push(DbtPipelineInput {
            name: "ch".into(),
            input_type: DbtInputType::String,
            default: None,
        });
        s.steps = vec![DbtPipelineStepDto {
            step_type: DbtStepType::Notify,
            params,
            ..step("n", &[])
        }];
        check(&s, None)
    }

    fn assert_issue(c: &Checked, path: &str, expected_code: &str, message: &str) {
        assert!(
            c.errors
                .iter()
                .any(|e| e.path == path && e.code == expected_code && e.message == message),
            "expected {path} {expected_code} {message:?}; got {:?}",
            c.errors
                .iter()
                .map(|e| (&e.path, &e.code, &e.message))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn notify_channel_must_be_one_of_the_three() {
        let c = notify_issues(json!({}));
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        assert_eq!(c.errors[0].path, "steps[0].params.channel");
        assert_eq!(c.errors[0].message, "a notify step needs a channel");
        let c = notify_issues(json!({"channel": "  "}));
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        assert_eq!(c.errors[0].message, "a notify step needs a channel");
        for ch in ["teams", "data-alerts", "Slack"] {
            let c = notify_issues(json!({"channel": ch}));
            assert_eq!(codes_of(&c), [code::PARAM_INVALID], "{ch}");
            assert_eq!(c.errors[0].path, "steps[0].params.channel");
            assert_eq!(
                c.errors[0].message,
                "channel is one of email, slack, webhook"
            );
        }
    }

    #[test]
    fn notify_when_is_failure_success_or_always() {
        let c = notify_issues(json!({"channel": "email", "to": "ops@x.test", "when": "sometimes"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.when");
        assert_eq!(
            c.errors[0].message,
            "when is one of failure, success, always"
        );
        for when in ["failure", "success", "always"] {
            let c = notify_issues(json!({"channel": "email", "to": "ops@x.test", "when": when}));
            assert!(c.errors.is_empty(), "{when}: {:?}", codes_of(&c));
        }
    }

    #[test]
    fn email_to_is_still_checked() {
        let c = notify_issues(json!({"channel": "email"}));
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        assert_eq!(c.errors[0].path, "steps[0].params.to");
        assert_eq!(
            c.errors[0].message,
            "an email notify step needs `to`: an email address or the id of a workspace member"
        );
        let c = notify_issues(json!({"channel": "email", "to": "ops@x.test", "when": "always"}));
        assert!(c.errors.is_empty());
    }

    #[test]
    fn slack_to_grammar_is_enforced() {
        let msg = "a slack notify step needs `to`: a channel such as #data-alerts, or a channel id";
        let c = notify_issues(json!({"channel": "slack"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.to");
        assert_eq!(c.errors[0].message, msg);
        let long = format!("#{}", "a".repeat(81));
        for to in ["", "#", "#Data", "#a b", &long, "@user", "a/b"] {
            let c = notify_issues(json!({"channel": "slack", "to": to}));
            assert_eq!(codes_of(&c), [code::PARAM_INVALID], "{to:?}");
            assert_issue(&c, "steps[0].params.to", code::PARAM_INVALID, msg);
        }
        for to in ["#data-alerts", "data-alerts", "C0123ABCD9", " #ops "] {
            let c = notify_issues(json!({"channel": "slack", "to": to}));
            assert!(c.errors.is_empty(), "{to:?}: {:?}", codes_of(&c));
        }
    }

    #[test]
    fn webhook_url_and_secret_are_checked() {
        let c = notify_issues(json!({"channel": "webhook"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.url");
        assert_eq!(
            c.errors[0].message,
            "a webhook notify step needs `url`: an https address"
        );

        for url in ["http://hooks.example.com", "ftp://x", "https://"] {
            let c = notify_issues(json!({"channel": "webhook", "url": url}));
            assert_eq!(codes_of(&c), [code::PARAM_INVALID], "{url}");
            assert_issue(
                &c,
                "steps[0].params.url",
                code::PARAM_INVALID,
                "the url of a webhook must be https",
            );
        }
        let c = notify_issues(json!({"channel": "webhook", "url": "https://u:p@h.test/"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.url");
        assert_eq!(
            c.errors[0].message,
            "the url cannot hold a user name or password"
        );

        let prefix = "https://h.test/";
        let too_long = format!("{prefix}{}", "a".repeat(2049 - prefix.len()));
        assert_eq!(too_long.chars().count(), 2049);
        let c = notify_issues(json!({"channel": "webhook", "url": too_long}));
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        assert_eq!(c.errors[0].path, "steps[0].params.url");
        assert_eq!(c.errors[0].message, "the url is at most 2048 characters");

        let c = notify_issues(
            json!({"channel": "webhook", "url": "https://hooks.example.com/x?y=1", "secret": "PAGER_KEY", "when": "success"}),
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));

        let msg = "secret is the name of a workspace secret";
        for secret in ["", "a b", "{{x}}", &"a".repeat(129), "it's"] {
            let c = notify_issues(
                json!({"channel": "webhook", "url": "https://h.test/x", "secret": secret}),
            );
            assert_issue(&c, "steps[0].params.secret", code::PARAM_INVALID, msg);
        }
        let c = notify_issues(
            json!({"channel": "webhook", "url": "https://h.test/x", "secret": "PAGER_KEY"}),
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn notify_destination_params_cannot_hold_a_template() {
        let msg = "write where the message goes as it is: no variable or secret here";
        for (params, key) in [
            (json!({"channel": "slack", "to": "{{ params.ch }}"}), "to"),
            (
                json!({"channel": "webhook", "url": "https://h.test/{{ params.ch }}"}),
                "url",
            ),
            (
                json!({"channel": "webhook", "url": "https://h.test/x", "secret": "{{ params.ch }}"}),
                "secret",
            ),
        ] {
            let c = notify_issues(params);
            assert_issue(
                &c,
                &format!("steps[0].params.{key}"),
                code::PARAM_INVALID,
                msg,
            );
        }
        let c =
            notify_issues(json!({"channel": "webhook", "url": "https://h.test/{{ secret('K') }}"}));
        assert_issue(&c, "steps[0].params.url", code::PARAM_INVALID, msg);
    }

    #[test]
    fn notify_message_cannot_hold_a_secret_call() {
        let c = notify_issues(
            json!({"channel": "email", "to": "ops@x.test", "message": "token {{ secret('K') }}"}),
        );
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.message");
        assert_eq!(c.errors[0].message, "a notify message cannot hold a secret");
        let c = notify_issues(
            json!({"channel": "email", "to": "ops@x.test", "message": "for {{ ds }}"}),
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn notify_cross_channel_keys_are_refused() {
        let c = notify_issues(json!({"channel": "slack", "to": "#ops", "url": "https://h.test/x"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.url");
        assert_eq!(
            c.errors[0].message,
            "`url` is not a parameter of a slack notify step"
        );

        let c =
            notify_issues(json!({"channel": "email", "to": "ops@x.test", "secret": "PAGER_KEY"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.secret");
        assert_eq!(
            c.errors[0].message,
            "`secret` is not a parameter of a email notify step"
        );

        let c = notify_issues(
            json!({"channel": "webhook", "url": "https://h.test/x", "to": "ops@x.test"}),
        );
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.to");
        assert_eq!(
            c.errors[0].message,
            "`to` is not a parameter of a webhook notify step"
        );

        let c = notify_issues(json!({"channel": "slack", "to": "#ops", "secret": "PAGER_KEY"}));
        assert_eq!(codes_of(&c), [code::PARAM_INVALID]);
        assert_eq!(c.errors[0].path, "steps[0].params.secret");
        assert_eq!(
            c.errors[0].message,
            "`secret` is not a parameter of a slack notify step"
        );
    }

    #[test]
    fn mixed_slack_and_webhook_steps_count_towards_the_limit() {
        let mut s = good();
        s.steps = (0..6)
            .map(|i| {
                let params = if i % 2 == 0 {
                    json!({"channel": "slack", "to": "#ops"})
                } else {
                    json!({"channel": "webhook", "url": "https://h.test/x"})
                };
                DbtPipelineStepDto {
                    id: format!("n{i}"),
                    step_type: DbtStepType::Notify,
                    params,
                    ..step(&format!("n{i}"), &[])
                }
            })
            .collect();
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
        assert_eq!(c.errors[0].path, "steps");
    }

    fn engine_step(t: DbtStepType, params: serde_json::Value) -> DbtPipelineStepDto {
        DbtPipelineStepDto {
            step_type: t,
            params,
            ..step("q", &[])
        }
    }

    fn runop(params: serde_json::Value) -> Checked {
        let mut s = good();
        s.steps = vec![engine_step(DbtStepType::DbtRunOperation, params)];
        check(&s, None)
    }

    fn only(c: &Checked) -> (&str, &str, &str) {
        assert_eq!(c.errors.len(), 1, "{:?}", c.errors);
        let e = &c.errors[0];
        (e.code.as_str(), e.path.as_str(), e.message.as_str())
    }

    fn allow(params: serde_json::Value, listed: &[&str]) -> Vec<DbtPipelineIssue> {
        let mut s = good();
        s.steps = vec![engine_step(DbtStepType::DbtRunOperation, params)];
        let listed: Vec<String> = listed.iter().map(|m| m.to_string()).collect();
        check_allowlist(&s, &listed)
    }

    #[test]
    fn a_run_operation_macro_must_be_listed_in_egret_yml() {
        assert!(allow(json!({"macro": "purge"}), &["purge"]).is_empty());
        assert!(allow(json!({"macro": "purge"}), &["a", "purge", "b"]).is_empty());
        let e = allow(json!({"macro": "purge", "args": {"n": 1}}), &[]);
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(
            (
                e[0].code.as_str(),
                e[0].path.as_str(),
                e[0].message.as_str()
            ),
            (
                "macro_not_allowed",
                "steps[0].params.macro",
                "macro is not listed in run_operations of egret.yml"
            )
        );
        assert_eq!(e[0].step_id.as_deref(), Some("q"));
        // the exact name, nothing looser
        for listed in [
            &["Purge"][..],
            &["purge "],
            &["purg"],
            &["purge2"],
            &["pkg.purge"],
            &[""],
        ] {
            assert_eq!(
                allow(json!({"macro": "purge"}), listed).len(),
                1,
                "{listed:?}"
            );
        }
        // a name the shape check refuses is its own finding, not a second one here
        for m in [
            json!("Purge"),
            json!("a.b"),
            json!(3),
            json!(null),
            json!("{{ x }}"),
        ] {
            assert!(allow(json!({ "macro": m }), &["purge"]).is_empty());
        }
        assert!(allow(json!({}), &[]).is_empty());
    }

    #[test]
    fn the_allowlist_check_only_looks_at_run_operation_steps_and_names_each_one() {
        let mut s = good();
        s.steps = vec![
            engine_step(DbtStepType::DbtRunOperation, json!({"macro": "ok_one"})),
            engine_step(DbtStepType::DbtRunOperation, json!({"macro": "bad_one"})),
            engine_step(DbtStepType::DbtRunOperation, json!({"macro": "bad_one"})),
            engine_step(DbtStepType::DbtRun, json!({"macro": "bad_one"})),
        ];
        let e = check_allowlist(&s, &["ok_one".to_string()]);
        let paths: Vec<&str> = e.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            ["steps[1].params.macro", "steps[2].params.macro"],
            "{e:?}"
        );
    }

    #[test]
    fn a_run_operation_with_typed_args_is_valid() {
        let c = runop(json!({"macro": "iceberg_maintenance", "args": {
            "retention_days": 7, "dry_run": false, "tables": ["a", "b"],
            "day": "{{ ds }}", "x": ["{{ steps.q.output }}".replace("steps.q.output", "ds")]}}));
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert!(runop(json!({"macro": "m"})).errors.is_empty());
        assert!(runop(json!({"macro": "m", "args": null})).errors.is_empty());
        assert!(runop(json!({"macro": "m", "args": {}})).errors.is_empty());
    }

    #[test]
    fn a_run_operation_is_refused_with_the_message_of_the_spec() {
        let long = "x".repeat(1025);
        let rows: Vec<(serde_json::Value, &str, &str)> = vec![
            (json!({}), "params.macro", "macro is required"),
            (json!({"macro": 3}), "params.macro", "macro is required"),
            (json!({"macro": null}), "params.macro", "macro is required"),
            (json!({"macro": "a.b"}), "params.macro", MACRO_SHAPE),
            (json!({"macro": "pkg.m"}), "params.macro", MACRO_SHAPE),
            (json!({"macro": "A"}), "params.macro", MACRO_SHAPE),
            (json!({"macro": "a b"}), "params.macro", MACRO_SHAPE),
            (json!({"macro": "{{ ds }}"}), "params.macro", MACRO_SHAPE),
            (json!({"macro": "-x"}), "params.macro", MACRO_SHAPE),
            (
                json!({"macro": "m", "select": "x"}),
                "params.select",
                "`select` is not a parameter of `dbt.run_operation`",
            ),
            (
                json!({"macro": "m", "timeout_s": 5}),
                "params.timeout_s",
                "`timeout_s` is not a parameter of `dbt.run_operation`",
            ),
            (
                json!({"macro": "m", "args": [1]}),
                "params.args",
                "args must be an object",
            ),
            (
                json!({"macro": "m", "args": "x"}),
                "params.args",
                "args must be an object",
            ),
            (
                json!({"macro": "m", "args": {"1a": 1}}),
                "params.args",
                "an args name must be letters, digits and _",
            ),
            (
                json!({"macro": "m", "args": {"a": {"b": 1}}}),
                "params.args.a",
                "an args value must be a string, an integer, a boolean or a list of those",
            ),
            (
                json!({"macro": "m", "args": {"a": 1.5}}),
                "params.args.a",
                "an args value must be a string, an integer, a boolean or a list of those",
            ),
            (
                json!({"macro": "m", "args": {"a": null}}),
                "params.args.a",
                "an args value must be a string, an integer, a boolean or a list of those",
            ),
            (
                json!({"macro": "m", "args": {"a": [[1]]}}),
                "params.args.a",
                "an args value must be a string, an integer, a boolean or a list of those",
            ),
            (
                json!({"macro": "m", "args": {"a": "x}"}}),
                "params.args.a",
                "an args value cannot hold { or }",
            ),
            (
                json!({"macro": "m", "args": {"a": "x\ny"}}),
                "params.args.a",
                "an args value cannot hold a control character",
            ),
            (
                json!({"macro": "m", "args": {"a": long}}),
                "params.args.a",
                "an args string is at most 1024 characters",
            ),
            (
                json!({"macro": "m", "args": {"a": "{{ secret('t') }}"}}),
                "params.args.a",
                "secret() cannot be used in a run_operation",
            ),
            (
                json!({"macro": "m", "args": {"a": ["{{ secret('t') }}"]}}),
                "params.args.a[0]",
                "secret() cannot be used in a run_operation",
            ),
            (
                json!({"macro": "{{ secret('t') }}"}),
                "params.macro",
                "secret() cannot be used in a run_operation",
            ),
        ];
        for (p, path, msg) in rows {
            let c = runop(p.clone());
            let (code_, got_path, got_msg) = only(&c);
            assert_eq!(code_, code::PARAM_INVALID, "{p}");
            assert_eq!(got_path, format!("steps[0].{path}"), "{p}");
            assert_eq!(got_msg, msg, "{p}");
        }
    }

    #[test]
    fn a_run_operation_error_never_holds_the_value() {
        let c = runop(json!({"macro": "m", "args": {"a": "SENTINEL}"}}));
        assert!(!format!("{:?}", c.errors).contains("SENTINEL"));
        let c = runop(json!({"macro": "SENTINEL.x"}));
        assert!(!format!("{:?}", c.errors).contains("SENTINEL"));
        let c = runop(json!({"macro": "m", "args": {"SENTINEL-x": 1}}));
        assert!(!format!("{:?}", c.errors).contains("SENTINEL"));
    }

    #[test]
    fn a_run_operation_takes_a_variable_in_an_arg_value_and_a_list_item() {
        let c = runop(json!({"macro": "m", "args": {"d": "{{ nope }}"}}));
        assert_eq!(only(&c).0, code::PARAM_INVALID);
        let c = runop(json!({"macro": "m", "args": {"d": ["{{ nope }}"]}}));
        assert_eq!(only(&c).0, code::PARAM_INVALID);
        assert_eq!(
            only(&runop(json!({"macro": "m", "args": {"d": "{{ "}}))).0,
            code::PARAM_INVALID
        );
    }

    /// The conformance example `example_cosmos_cleanup_dag`: its pipeline is valid, its
    /// `egret.yml` lists the macro the step runs, and the planned command is the one dbt gets.
    #[test]
    fn conformance_example_run_operation_pipeline_is_valid_and_its_macro_is_listed() {
        const DIR: &str = "../../tests/conformance/projects/example_cosmos_cleanup_dag/egret";
        let read = |f: &str| {
            std::fs::read_to_string(format!("{}/{DIR}/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap()
        };
        let parsed = parse_yaml(&read("pipeline.yaml")).unwrap();
        let checked = check(&parsed.spec, Some("cleanup_dag"));
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        let policy = crate::policy::parse_policy(&read("egret.yml")).unwrap();
        assert_eq!(policy.run_operations, ["purge_old_rows"]);
        assert!(check_allowlist(&parsed.spec, &policy.run_operations).is_empty());
        // without the list the same file is refused
        assert_eq!(check_allowlist(&parsed.spec, &[]).len(), 1);
    }

    #[test]
    fn a_run_operation_is_in_the_step_types_and_needs_its_permission() {
        let l = step_types();
        let t = l
            .items
            .iter()
            .find(|t| t.step_type == DbtStepType::DbtRunOperation)
            .unwrap();
        assert!(t.enabled);
        assert_eq!(t.requires, ["pipeline:run_operation"]);
        assert_eq!(t.params_schema["additionalProperties"], json!(false));
        assert_eq!(t.params_schema["required"], json!(["macro"]));
    }

    #[test]
    fn an_engine_kind_needs_timeout_s_and_its_params() {
        let mut s = good();
        s.steps = vec![engine_step(DbtStepType::ScriptContainer, json!({}))];
        let c = check(&s, None);
        assert_eq!(c.errors[0].code, code::TIMEOUT_REQUIRED);
        assert_eq!(c.errors[0].path, "steps[0].params.timeout_s");
        assert!(!codes_of(&c).contains(&code::KIND_NOT_SUPPORTED));
        assert!(codes_of(&c).contains(&code::PARAM_INVALID));
        s.steps = vec![engine_step(
            DbtStepType::ScriptContainer,
            json!({"timeout_s": 3601}),
        )];
        assert_eq!(codes_of(&check(&s, None))[0], code::LIMIT_EXCEEDED);
        s.steps = vec![engine_step(
            DbtStepType::ScriptContainer,
            json!({"timeout_s": 60, "image": "python:3.12", "commands": ["echo hi"]}),
        )];
        assert!(check(&s, None).errors.is_empty());
    }

    #[test]
    fn a_script_step_takes_a_variable_in_a_command_line_and_an_env_value_only() {
        let mut s = parse_yaml("name: n\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n")
            .ok()
            .unwrap()
            .spec;
        let run = |s: &mut DbtPipelineSpec, extra: serde_json::Value| {
            let mut p = json!({"timeout_s": 60, "image": "python:3.12",
                "commands": ["echo {{ ds }}"], "env": {"D": "{{ ds }}", "T": "{{ secret('t') }}"}});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            s.steps = vec![engine_step(DbtStepType::ScriptContainer, p)];
            check(s, None)
                .errors
                .iter()
                .map(|e| (e.code.clone(), e.path.clone()))
                .collect::<Vec<_>>()
        };
        assert!(run(&mut s, json!({})).is_empty());
        // The image never takes a template; a list or object of another key does not render.
        assert_eq!(
            run(&mut s, json!({"image": "r/{{ ds }}"}))[0].1,
            "steps[0].params.image"
        );
        assert!(run(&mut s, json!({"labels": ["{{ ds }}"]})).contains(&(
            code::TEMPLATE_NOT_RENDERED_HERE.to_string(),
            "steps[0].params.labels[0]".to_string()
        )));
        // Deeper than a value of `env` is not rendered either.
        let deep = run(&mut s, json!({"env": {"A": {"B": "{{ ds }}"}}}));
        assert!(deep
            .iter()
            .any(|(c, p)| c == code::TEMPLATE_NOT_RENDERED_HERE && p == "steps[0].params.env.A.B"));
        // A name that is no variable is still refused in a command.
        let bad = run(&mut s, json!({"commands": ["echo {{ nope }}"]}));
        assert_eq!(bad[0].0, code::PARAM_INVALID);
    }

    #[test]
    fn a_script_step_refuses_an_unclosed_brace_in_a_command_and_a_template_in_an_env_key() {
        let mut s = parse_yaml("name: n\nsteps:\n  - id: a\n    type: dbt.build\n")
            .ok()
            .unwrap()
            .spec;
        let run = |s: &mut DbtPipelineSpec, p: serde_json::Value| {
            s.steps = vec![engine_step(DbtStepType::ScriptContainer, p)];
            check(s, None).errors
        };
        let base = json!({"timeout_s": 60, "image": "x", "commands": ["echo hi"]});
        // An env key is never a template: it stays literal and is refused as a name.
        let mut p = base.clone();
        p["env"] = json!({"{{ ds }}": "v"});
        let e = run(&mut s, p);
        assert_eq!(
            e.iter()
                .map(|e| (e.code.as_str(), e.path.as_str()))
                .collect::<Vec<_>>(),
            [(code::PARAM_INVALID, "steps[0].params.env")]
        );
        // An unclosed `{{` in a command line is refused at validate.
        for cmd in ["echo {{ ds", "echo {{"] {
            let mut p = base.clone();
            p["commands"] = json!([cmd]);
            let e = run(&mut s, p);
            assert_eq!(
                e.iter()
                    .map(|e| (e.code.as_str(), e.path.as_str(), e.message.as_str()))
                    .collect::<Vec<_>>(),
                [(
                    code::PARAM_INVALID,
                    "steps[0].params.commands[0]",
                    "`{{` is never closed"
                )],
                "{cmd}"
            );
        }
    }

    #[test]
    fn a_secret_call_in_a_script_command_is_refused_but_not_in_env() {
        let mut s = parse_yaml("name: n\nsteps:\n  - id: a\n    type: dbt.build\n")
            .ok()
            .unwrap()
            .spec;
        let run = |s: &mut DbtPipelineSpec, p: serde_json::Value| {
            s.steps = vec![engine_step(DbtStepType::ScriptContainer, p)];
            check(s, None)
                .errors
                .iter()
                .map(|e| (e.code.clone(), e.path.clone()))
                .collect::<Vec<_>>()
        };
        // The step opens a secret for `env`; a command line would carry it as text.
        assert!(run(
            &mut s,
            json!({"timeout_s": 60, "image": "x", "commands": ["echo hi"], "env": {"T": "{{ secret('t') }}"}})
        )
        .is_empty());
        for cmd in [
            "curl -H {{ secret('t') }} x",
            "echo {{secret('t')}}",
            "echo a{{ secret('t') }}b",
        ] {
            let got = run(
                &mut s,
                json!({"timeout_s": 60, "image": "x", "commands": ["echo ok", cmd]}),
            );
            assert_eq!(
                got,
                vec![(
                    code::PARAM_INVALID.to_string(),
                    "steps[0].params.commands[1]".to_string()
                )],
                "{cmd}"
            );
        }
    }

    #[test]
    fn an_http_request_is_checked_for_its_params() {
        let mut s = good();
        let run = |s: &mut DbtPipelineSpec, p: Value| {
            s.steps = vec![engine_step(DbtStepType::HttpRequest, p)];
            check(s, None)
        };
        let ok = json!({"method": "GET", "url": "https://example.com/x", "timeout_s": 60});
        assert!(run(&mut s, ok).errors.is_empty());
        for (p, path) in [
            (
                json!({"url": "https://a.test", "timeout_s": 60}),
                "params.method",
            ),
            (json!({"method": "GET", "timeout_s": 60}), "params.url"),
            (
                json!({"method": "GET", "url": "ftp://a.test", "timeout_s": 60}),
                "params.url",
            ),
            (
                json!({"method": "GET", "url": "https://a.test/{{ secret('k') }}", "timeout_s": 60}),
                "params.url",
            ),
            (
                json!({"method": "GET", "url": "https://a.test", "expect": [99], "timeout_s": 60}),
                "params.expect",
            ),
            (
                json!({"method": "GET", "url": "https://a.test", "headers": {"Host": "x"}, "timeout_s": 60}),
                "params.headers",
            ),
            (
                json!({"method": "GET", "url": "https://a.test", "body": 5, "timeout_s": 60}),
                "params.body",
            ),
        ] {
            let c = run(&mut s, p.clone());
            assert_eq!(codes_of(&c), [code::PARAM_INVALID], "{p}");
            assert_eq!(c.errors[0].path, format!("steps[0].{path}"), "{p}");
        }
        // The timeout is capped per type: 600 for an http request.
        let c = run(
            &mut s,
            json!({"method": "GET", "url": "https://a.test", "timeout_s": 601}),
        );
        assert_eq!(codes_of(&c), [code::LIMIT_EXCEEDED]);
    }

    #[test]
    fn a_sql_query_without_sql_says_so_next_to_the_missing_timeout() {
        let mut s = good();
        s.steps = vec![engine_step(
            DbtStepType::SqlQuery,
            json!({"connection": "warehouse", "catalog": "main"}),
        )];
        let c = check(&s, None);
        let found: Vec<_> = c
            .errors
            .iter()
            .map(|e| (e.code.as_str(), e.path.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (code::TIMEOUT_REQUIRED, "steps[0].params.timeout_s"),
                (code::PARAM_INVALID, "steps[0].params.sql"),
            ]
        );
        // Each required key of the schema is reported on its own, with the time limit given.
        s.steps = vec![engine_step(DbtStepType::SqlQuery, json!({"timeout_s": 60}))];
        let paths: Vec<_> = check(&s, None)
            .errors
            .iter()
            .map(|e| e.path.clone())
            .collect();
        assert_eq!(
            paths,
            [
                "steps[0].params.connection",
                "steps[0].params.catalog",
                "steps[0].params.sql"
            ]
        );
    }

    #[test]
    fn a_param_the_schema_does_not_list_is_refused_and_named() {
        let mut s = good();
        for (t, p, bad) in [
            (
                DbtStepType::HttpRequest,
                json!({"method": "GET", "url": "https://a.test", "timeout_s": 60, "retries": 3}),
                "retries",
            ),
            (
                DbtStepType::WaitTime,
                json!({"duration_s": 5, "timeout_s": 60, "poll": 1}),
                "poll",
            ),
        ] {
            s.steps = vec![engine_step(t, p.clone())];
            let c = check(&s, None);
            assert_eq!(codes_of(&c), [code::PARAM_INVALID], "{p}");
            assert_eq!(c.errors[0].path, format!("steps[0].params.{bad}"), "{p}");
            assert!(c.errors[0].message.contains(bad), "{:?}", c.errors[0]);
        }
        // Two strangers are both named, in order.
        s.steps = vec![engine_step(
            DbtStepType::HttpRequest,
            json!({"method": "GET", "url": "https://a.test", "timeout_s": 60, "z": 1, "a": 2}),
        )];
        let c = check(&s, None);
        let paths: Vec<_> = c.errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["steps[0].params.a", "steps[0].params.z"]);
    }

    #[test]
    fn a_sensor_needs_an_interval_of_30_seconds_that_fits_its_timeout() {
        let sql = |iv: Value, t: i64| json!({"connection": "wh", "catalog": "hive", "sql": "select 1", "interval_s": iv, "timeout_s": t});
        let http =
            |iv: Value, t: i64| json!({"url": "https://a.test", "interval_s": iv, "timeout_s": t});
        let mut s = good();
        for (ty, mk) in [
            (DbtStepType::WaitSql, &sql as &dyn Fn(Value, i64) -> Value),
            (DbtStepType::WaitHttp, &http),
        ] {
            let mut run = |p: Value| {
                s.steps = vec![engine_step(ty, p)];
                let c = check(&s, None);
                c.errors
                    .iter()
                    .map(|e| (e.code.clone(), e.path.clone()))
                    .collect::<Vec<_>>()
            };
            assert!(run(mk(json!(30), 3600)).is_empty(), "{ty:?}");
            let bad = [(
                code::PARAM_INVALID.to_string(),
                "steps[0].params.interval_s".to_string(),
            )];
            assert_eq!(run(mk(json!(29), 3600)), bad, "{ty:?}");
            assert_eq!(run(mk(json!("30"), 3600)), bad, "{ty:?}");
            assert_eq!(run(mk(json!(90_000), 3600)), bad, "{ty:?}");
            // An interval longer than the whole wait could never be tried twice.
            assert_eq!(run(mk(json!(7200), 3600)), bad, "{ty:?}");
            // Below the bounds of the timeout is limit_exceeded, as for every kind.
            assert_eq!(run(mk(json!(30), 172_801))[0].0, code::LIMIT_EXCEEDED);
        }
    }

    #[test]
    fn a_wait_http_checks_its_url_status_and_json_condition() {
        let mut s = good();
        let mut run = |extra: Value| {
            let mut p = json!({"url": "https://a.test/ready", "interval_s": 30, "timeout_s": 3600});
            p.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            s.steps = vec![engine_step(DbtStepType::WaitHttp, p)];
            let c = check(&s, None);
            // One path once: a template is also checked by the generic template walk.
            let mut paths = c.errors.iter().map(|e| e.path.clone()).collect::<Vec<_>>();
            paths.dedup();
            paths
        };
        assert!(run(json!({})).is_empty());
        assert!(
            run(json!({"expect": [200, 204], "json_path": "a.b[0]", "json_equals": "ok"}))
                .is_empty()
        );
        assert_eq!(
            run(json!({"url": "https://a.test/{{ x }}"})),
            ["steps[0].params.url"]
        );
        assert_eq!(run(json!({"url": "ftp://a.test"})), ["steps[0].params.url"]);
        assert_eq!(run(json!({"expect": []})), ["steps[0].params.expect"]);
        assert_eq!(
            run(json!({"json_path": "a..b"})),
            ["steps[0].params.json_path"]
        );
        assert_eq!(
            run(json!({"json_equals": 1})),
            ["steps[0].params.json_equals"]
        );
        assert_eq!(
            run(json!({"json_path": "a", "json_equals": [1]})),
            ["steps[0].params.json_equals"]
        );
    }

    #[test]
    fn a_wait_sql_is_checked_like_a_sql_query_and_refuses_templates() {
        let mut s = good();
        let mut run = |sql: &str| {
            s.steps = vec![engine_step(
                DbtStepType::WaitSql,
                json!({"connection": "wh", "catalog": "hive", "sql": sql, "interval_s": 60, "timeout_s": 3600}),
            )];
            let mut paths = check(&s, None)
                .errors
                .iter()
                .map(|e| e.path.clone())
                .collect::<Vec<_>>();
            paths.dedup();
            paths.len()
        };
        assert_eq!(run("select count(*) > 0 from t"), 0);
        assert_eq!(run("select {{ x }}"), 1);
        assert_eq!(run("select 1; select 2"), 1);
    }

    #[test]
    fn a_wait_time_needs_one_of_duration_and_until_and_a_duration_that_fits_the_timeout() {
        let mut s = good();
        let run = |s: &mut DbtPipelineSpec, p: Value| {
            s.steps = vec![engine_step(DbtStepType::WaitTime, p)];
            let c = check(s, None);
            codes_of(&c)
                .iter()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
        };
        assert!(run(&mut s, json!({"duration_s": 60, "timeout_s": 3600})).is_empty());
        assert!(run(
            &mut s,
            json!({"until": "06:30", "timezone": "Asia/Ho_Chi_Minh", "timeout_s": 86400})
        )
        .is_empty());
        assert_eq!(
            run(&mut s, json!({"timeout_s": 3600})),
            [code::PARAM_INVALID]
        );
        assert_eq!(
            run(
                &mut s,
                json!({"duration_s": 5, "until": "06:30", "timeout_s": 3600})
            ),
            [code::PARAM_INVALID]
        );
        assert_eq!(
            run(&mut s, json!({"duration_s": 7200, "timeout_s": 3600})),
            [code::PARAM_INVALID]
        );
        assert_eq!(
            run(
                &mut s,
                json!({"until": "06:30", "timezone": "Mars/Base", "timeout_s": 3600})
            ),
            [code::PARAM_INVALID]
        );
        // Capped at 48 hours.
        assert_eq!(
            run(&mut s, json!({"duration_s": 60, "timeout_s": 172801})),
            [code::LIMIT_EXCEEDED]
        );
    }

    #[test]
    fn step_types_describe_kind_requirements_and_availability() {
        let l = step_types();
        let by = |n: &str| {
            l.items
                .iter()
                .find(|t| t.step_type.as_str() == n)
                .unwrap_or_else(|| panic!("{n}"))
        };
        assert!(by("dbt.build").enabled && by("dbt.build").requires.is_empty());
        assert!(by("notify").enabled && by("wait_asset").enabled);
        assert_eq!(
            by("notify").params_schema,
            json!({
                "type": "object",
                "required": ["channel"],
                "properties": {
                    "channel": {"enum": ["email", "slack", "webhook"]},
                    "to": {"type": "string",
                           "description": "email: an address, or the id of a user who is a member of the workspace; slack: a channel, #name or its id"},
                    "url": {"type": "string", "maxLength": 2048,
                            "description": "webhook: an https address, written as it is (no variable, no secret)"},
                    "secret": {"type": "string", "maxLength": 128,
                               "description": "webhook: the name of a workspace secret that signs the body (X-Egret-Signature); the author needs workflow:use_secrets"},
                    "message": {"type": "string", "maxLength": 2000},
                    "when": {"enum": ["failure", "success", "always"], "default": "failure"}
                },
                "additionalProperties": false
            })
        );
        for n in [
            "http.request",
            "wait.time",
            "sql.query",
            "wait.sql",
            "wait.http",
        ] {
            let t = by(n);
            assert!(t.enabled && t.disabled_reason.is_none(), "{n}");
            assert!(t.requires.contains(&"engine_runtime".to_string()), "{n}");
        }
    }
    fn retry(
        attempts: i64,
        delay_s: u32,
        backoff: DbtRetryBackoff,
        max_delay_s: Option<u32>,
    ) -> DbtPipelineRetry {
        DbtPipelineRetry {
            attempts,
            delay_s,
            backoff,
            max_delay_s,
        }
    }

    fn assert_retry_error(c: &Checked, path: &str, message: &str) {
        assert_eq!(
            c.errors.len(),
            1,
            "{:?}",
            c.errors
                .iter()
                .map(|e| (&e.code, &e.path, &e.message))
                .collect::<Vec<_>>()
        );
        assert_eq!(c.errors[0].code, code::RETRY_INVALID);
        assert_eq!(c.errors[0].path, path);
        assert_eq!(c.errors[0].message, message);
    }

    #[test]
    fn retry_in_bounds_passes() {
        let mut s = good();
        s.retry = Some(retry(2, 60, DbtRetryBackoff::Constant, None));
        s.steps[0].retry = Some(retry(3, 30, DbtRetryBackoff::Exponential, Some(600)));
        let c = check(&s, None);
        assert!(
            c.errors.is_empty(),
            "{:?}",
            c.errors
                .iter()
                .map(|e| (&e.code, &e.path, &e.message))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn retry_out_of_bounds_is_refused() {
        let mut s = good();
        s.steps[0].retry = Some(retry(6, 60, DbtRetryBackoff::Constant, None));
        assert_retry_error(
            &check(&s, None),
            "steps[0].retry.attempts",
            "`attempts` is 0 to 5 (retries after the first try)",
        );

        for delay in [0, 3601] {
            let mut s = good();
            s.steps[0].retry = Some(retry(1, delay, DbtRetryBackoff::Constant, None));
            assert_retry_error(
                &check(&s, None),
                "steps[0].retry.delay_s",
                "`delay_s` is 1 to 3600 seconds",
            );
        }

        let mut s = good();
        s.steps[0].retry = Some(retry(1, 60, DbtRetryBackoff::Exponential, None));
        assert_retry_error(
            &check(&s, None),
            "steps[0].retry.max_delay_s",
            "`exponential` needs `max_delay_s`",
        );

        // Review Focus 5: max_delay_s without exponential backoff is refused, not ignored.
        let mut s = good();
        s.steps[0].retry = Some(retry(1, 60, DbtRetryBackoff::Constant, Some(100)));
        assert_retry_error(
            &check(&s, None),
            "steps[0].retry.max_delay_s",
            "`max_delay_s` only goes with `backoff: exponential`",
        );

        for max_delay in [30, 86401] {
            let mut s = good();
            s.steps[0].retry = Some(retry(1, 60, DbtRetryBackoff::Exponential, Some(max_delay)));
            assert_retry_error(
                &check(&s, None),
                "steps[0].retry.max_delay_s",
                "`max_delay_s` is at least `delay_s` and at most 86400",
            );
        }

        let mut s = good();
        s.retry = Some(retry(6, 60, DbtRetryBackoff::Constant, None));
        assert_retry_error(
            &check(&s, None),
            "retry.attempts",
            "`attempts` is 0 to 5 (retries after the first try)",
        );

        // One error per field, in order attempts -> delay_s -> max_delay_s.
        let mut s = good();
        s.steps[0].retry = Some(retry(6, 0, DbtRetryBackoff::Constant, Some(1)));
        let c = check(&s, None);
        let paths: Vec<_> = c.errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "steps[0].retry.attempts",
                "steps[0].retry.delay_s",
                "steps[0].retry.max_delay_s"
            ]
        );
    }

    #[test]
    fn retry_unknown_key_is_a_parse_error() {
        let yaml = "\
name: retry_unknown
steps:
  - id: a
    type: dbt.build
    retry: { attempts: 1, tries: 2 }
";
        let e = parse_yaml(yaml).err().expect("unknown retry key must fail");
        assert!(e.message.contains("tries"), "{}", e.message);
    }

    #[test]
    fn a_param_named_backoff_survives_round_trip() {
        let y = "name: p\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      vars:\n        backoff: constant\n";
        let out = to_yaml(&parse_yaml(y).ok().unwrap().spec);
        assert!(out.contains("backoff"), "{out}");
    }

    #[test]
    fn default_named_params_inside_params_vars_survive_round_trip() {
        let y = "\
name: p
steps:
  - id: a
    type: dbt.build
    params:
      vars:
        backoff: constant
        on_failure: stop
        on_overlap: skip
        delay_s: 60
";
        let spec = parse_yaml(y).ok().unwrap().spec;
        let out = to_yaml(&spec);
        for key in ["backoff", "on_failure", "on_overlap", "delay_s"] {
            assert!(out.contains(key), "{key} missing in:\n{out}");
        }
        let back = parse_yaml(&out).ok().unwrap().spec;
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&spec).unwrap()
        );
    }

    #[test]
    fn exponential_retry_round_trips_through_yaml() {
        let y = "\
name: exp_retry
steps:
  - id: a
    type: dbt.build
    retry:
      attempts: 2
      delay_s: 30
      backoff: exponential
      max_delay_s: 600
";
        let spec = parse_yaml(y).ok().unwrap().spec;
        let out = to_yaml(&spec);
        assert!(out.contains("exponential"), "{out}");
        assert!(out.contains("max_delay_s: 600"), "{out}");
        let back = parse_yaml(&out).ok().unwrap().spec;
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&spec).unwrap()
        );
    }

    #[test]
    fn retry_round_trips_through_yaml() {
        let y = "\
name: retry_round_trip
retry:
  attempts: 2
steps:
  - id: a
    type: dbt.build
    retry:
      attempts: 3
";
        let spec = parse_yaml(y).ok().unwrap().spec;
        let out = to_yaml(&spec);
        let back = parse_yaml(&out).ok().unwrap().spec;
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&spec).unwrap()
        );
        assert!(out.contains("attempts: 2"), "{out}");
        assert!(out.contains("attempts: 3"), "{out}");
        // defaults the user did not write are not printed
        assert!(!out.contains("delay_s"), "{out}");
        assert!(!out.contains("backoff"), "{out}");
    }
    fn retry_yaml(placement: &str, attempts: &str) -> String {
        match placement {
            "step" => format!(
                "name: attempts_check\nsteps:\n  - id: a\n    type: dbt.build\n    retry:\n      attempts: {attempts}\n"
            ),
            "root" => format!(
                "name: attempts_check\nretry:\n  attempts: {attempts}\nsteps:\n  - id: a\n    type: dbt.build\n"
            ),
            other => panic!("unknown placement {other}"),
        }
    }

    #[test]
    fn retry_attempts_bounds_are_validated_at_both_locations() {
        for (placement, path) in [
            ("step", "steps[0].retry.attempts"),
            ("root", "retry.attempts"),
        ] {
            for raw in ["0", "5"] {
                let spec = parse_yaml(&retry_yaml(placement, raw)).ok().unwrap().spec;
                let c = check(&spec, None);
                assert!(
                    c.errors.is_empty(),
                    "{placement} attempts={raw}: {:?}",
                    c.errors
                        .iter()
                        .map(|e| (&e.code, &e.path, &e.message))
                        .collect::<Vec<_>>()
                );
            }
            for raw in ["6", "-1", "300"] {
                let spec = parse_yaml(&retry_yaml(placement, raw)).ok().unwrap().spec;
                assert_retry_error(
                    &check(&spec, None),
                    path,
                    "`attempts` is 0 to 5 (retries after the first try)",
                );
            }
            let err = parse_yaml(&retry_yaml(placement, "\"3\""))
                .err()
                .expect("attempts as a string must be a parse error");
            assert_eq!(err.code, code::YAML_SYNTAX, "{placement}: {}", err.message);
            assert!(
                err.message.contains("attempts") || err.message.contains("i64"),
                "{placement}: {}",
                err.message
            );
        }
    }

    fn to_yaml_with_params(params: Value) -> String {
        let mut spec = good();
        spec.steps[0].params = params;
        to_yaml(&spec)
    }

    #[test]
    fn params_integer_is_written_as_a_plain_yaml_number() {
        let out = to_yaml_with_params(json!({"vars": {"attempts": 300}}));
        assert!(out.contains("attempts: 300"), "{out}");
        assert!(!out.contains(SERDE_JSON_NUMBER_TOKEN), "{out}");
    }

    #[test]
    fn params_negative_number_is_written_as_a_plain_yaml_number() {
        let out = to_yaml_with_params(json!({"vars": {"offset": -7}}));
        assert!(out.contains("offset: -7"), "{out}");
        assert!(!out.contains(SERDE_JSON_NUMBER_TOKEN), "{out}");
    }

    #[test]
    fn params_decimal_is_written_as_a_plain_yaml_number() {
        let out = to_yaml_with_params(json!({"vars": {"ratio": 1.5}}));
        assert!(out.contains("ratio: 1.5"), "{out}");
        assert!(!out.contains(SERDE_JSON_NUMBER_TOKEN), "{out}");
    }

    #[test]
    fn params_number_in_nested_list_is_written_as_a_plain_yaml_number() {
        let params = json!({"vars": {"matrix": [1, [2, -3, 4.25], {"answer": 42}]}});
        let out = to_yaml_with_params(params.clone());
        assert!(!out.contains(SERDE_JSON_NUMBER_TOKEN), "{out}");
        let back = parse_yaml(&out).ok().unwrap().spec;
        assert_eq!(back.steps[0].params, params, "{out}");
    }

    #[test]
    fn attempts_inside_params_vars_is_not_validated() {
        let y = "\
name: params_attempts
steps:
  - id: a
    type: dbt.build
    params:
      vars:
        attempts: 300
";
        let spec = parse_yaml(y).ok().unwrap().spec;
        let c = check(&spec, None);
        assert!(
            c.errors.is_empty(),
            "{:?}",
            c.errors
                .iter()
                .map(|e| (&e.code, &e.path, &e.message))
                .collect::<Vec<_>>()
        );
        let out = to_yaml(&spec);
        assert!(out.contains("attempts: 300"), "{out}");
    }
    // ── G3: wait.object and soft_fail (Task 1) ─────────────────────────────

    fn wait_object(params: Value) -> DbtPipelineStepDto {
        engine_step(DbtStepType::WaitObject, params)
    }

    fn object_base() -> Value {
        json!({
            "location": "raw-landing",
            "key": "orders/{{ ds }}/_SUCCESS",
            "interval_s": 60,
            "timeout_s": 14400
        })
    }

    fn check_one(ty: DbtStepType, params: Value) -> Vec<(String, String, String)> {
        let mut s = good();
        s.steps = vec![engine_step(ty, params)];
        check(&s, None)
            .errors
            .into_iter()
            .map(|e| (e.code, e.path, e.message))
            .collect()
    }

    #[test]
    fn wait_object_location_key_and_other_parameters_are_checked_in_order() {
        // location: missing, blank, not a string, too long, and with a template.
        for (v, msg) in [
            (None, "location is the name of a storage connection"),
            (
                Some(json!("   ")),
                "location is the name of a storage connection",
            ),
            (
                Some(json!(5)),
                "location is the name of a storage connection",
            ),
            (
                Some(json!("a".repeat(129))),
                "location is the name of a storage connection",
            ),
            (
                Some(json!("raw-{{ ds }}")),
                "location is written as it is: no variable or secret here",
            ),
        ] {
            let mut p = object_base();
            if let Some(v) = v {
                p["location"] = v;
            } else {
                p.as_object_mut().unwrap().remove("location");
            }
            let c = check_one(DbtStepType::WaitObject, p);
            assert_eq!(
                c,
                [(
                    code::PARAM_INVALID.to_string(),
                    "steps[0].params.location".to_string(),
                    msg.to_string()
                )]
            );
        }

        // key: missing/blank/not a string, too long, secret, and bad shapes.
        for v in [None, Some(json!("   ")), Some(json!(5))] {
            let mut p = object_base();
            if let Some(v) = v {
                p["key"] = v;
            } else {
                p.as_object_mut().unwrap().remove("key");
            }
            let c = check_one(DbtStepType::WaitObject, p);
            assert_eq!(
                c,
                [(
                    code::PARAM_INVALID.to_string(),
                    "steps[0].params.key".to_string(),
                    "key is required".to_string()
                )]
            );
        }
        let mut p = object_base();
        p["key"] = json!("a".repeat(1025));
        assert_eq!(
            check_one(DbtStepType::WaitObject, p),
            [(
                code::LIMIT_EXCEEDED.to_string(),
                "steps[0].params.key".to_string(),
                "key is at most 1024 characters".to_string()
            )]
        );
        let mut p = object_base();
        p["key"] = json!("a/{{ secret('x') }}");
        assert_eq!(
            check_one(DbtStepType::WaitObject, p),
            [(
                code::PARAM_INVALID.to_string(),
                "steps[0].params.key".to_string(),
                "a key cannot hold a secret".to_string()
            )]
        );
        for key in [
            "{{ ds }}/../x",
            "a//b",
            "a\\b",
            "/leading",
            "a\u{0001}b",
            "a/./b",
            "a/../b",
            ".",
            "..",
            "%2e%2e/x",
            "a/%2e%2e/b",
            "/",
        ] {
            let mut p = object_base();
            p["key"] = json!(key);
            assert_eq!(
                check_one(DbtStepType::WaitObject, p),
                [(
                    code::KEY_INVALID.to_string(),
                    "steps[0].params.key".to_string(),
                    "key is a plain object key: no .. or empty segment, no backslash".to_string()
                )],
                "{key:?}"
            );
        }
        for key in [
            "orders/{{ ds }}/_SUCCESS".to_string(),
            "orders/{{ ds\t}}/_SUCCESS".to_string(),
            "a".repeat(1024),
            "dir/".to_string(),
        ] {
            let mut p = object_base();
            p["key"] = json!(key);
            assert!(check_one(DbtStepType::WaitObject, p).is_empty(), "{key}");
        }

        // min_size_bytes.
        let min_size = |v: Value, key: &str| {
            let mut p = object_base();
            p["key"] = json!(key);
            p["min_size_bytes"] = v;
            check_one(DbtStepType::WaitObject, p)
        };
        for bad in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("10"),
            json!(1099511627777i64),
        ] {
            let got = min_size(bad.clone(), "orders/x");
            assert_eq!(
                got,
                [(
                    code::PARAM_INVALID.to_string(),
                    "steps[0].params.min_size_bytes".to_string(),
                    "min_size_bytes is 1 to 1099511627776".to_string()
                )],
                "{bad}"
            );
        }
        for good in [1i64, 1099511627776i64] {
            assert!(min_size(json!(good), "orders/x").is_empty(), "{good}");
        }
        assert_eq!(
            min_size(json!(1), "orders/"),
            [(
                code::PARAM_INVALID.to_string(),
                "steps[0].params.min_size_bytes".to_string(),
                "min_size_bytes needs an object key, not a prefix".to_string()
            )]
        );

        // interval_s and timeout_s bounds.
        let with = |key: &str, value: Value| {
            let mut p = object_base();
            p[key] = value;
            p
        };
        for bad in [json!(29), json!("30"), json!(86401)] {
            assert_eq!(
                check_one(DbtStepType::WaitObject, with("interval_s", bad.clone())),
                [(
                    code::PARAM_INVALID.to_string(),
                    "steps[0].params.interval_s".to_string(),
                    "interval_s is 30 to 86400".to_string()
                )],
                "{bad}"
            );
        }
        assert!(check_one(DbtStepType::WaitObject, with("timeout_s", json!(3599))).is_empty());
        let mut p = object_base();
        p["interval_s"] = json!(7200);
        p["timeout_s"] = json!(3600);
        assert_eq!(
            check_one(DbtStepType::WaitObject, p),
            [(
                code::PARAM_INVALID.to_string(),
                "steps[0].params.interval_s".to_string(),
                "interval_s is longer than timeout_s".to_string()
            )]
        );
        let mut p = object_base();
        p["interval_s"] = json!(30);
        p["timeout_s"] = json!(30);
        assert!(check_one(DbtStepType::WaitObject, p).is_empty());
        let mut p = object_base();
        p["interval_s"] = json!(86400);
        p["timeout_s"] = json!(86400);
        assert!(check_one(DbtStepType::WaitObject, p).is_empty());
        let got = check_one(DbtStepType::WaitObject, with("timeout_s", json!(0)));
        assert_eq!(
            got[0],
            (
                code::LIMIT_EXCEEDED.to_string(),
                "steps[0].params.timeout_s".to_string(),
                "timeout_s is 1 to 172800".to_string()
            )
        );
        assert_eq!(
            got[1],
            (
                code::PARAM_INVALID.to_string(),
                "steps[0].params.interval_s".to_string(),
                "interval_s is longer than timeout_s".to_string()
            )
        );
        assert_eq!(
            check_one(DbtStepType::WaitObject, with("timeout_s", json!(172801))),
            [(
                code::LIMIT_EXCEEDED.to_string(),
                "steps[0].params.timeout_s".to_string(),
                "timeout_s is 1 to 172800".to_string()
            )]
        );
        // timeout_s 1 is within its own bounds; the interval is what no longer fits.
        let mut p = object_base();
        p["interval_s"] = json!(30);
        p["timeout_s"] = json!(1);
        assert_eq!(
            check_one(DbtStepType::WaitObject, p),
            [(
                code::PARAM_INVALID.to_string(),
                "steps[0].params.interval_s".to_string(),
                "interval_s is longer than timeout_s".to_string()
            )]
        );
        for good in [30, 172800] {
            let mut p = object_base();
            p["interval_s"] = json!(30);
            p["timeout_s"] = json!(good);
            assert!(check_one(DbtStepType::WaitObject, p).is_empty(), "{good}");
        }

        // soft_fail: true or false only; null is a value, not absence.
        for bad in [json!("true"), json!(1), json!(null)] {
            let mut p = object_base();
            p["soft_fail"] = bad.clone();
            assert_eq!(
                check_one(DbtStepType::WaitObject, p),
                [(
                    code::PARAM_INVALID.to_string(),
                    "steps[0].params.soft_fail".to_string(),
                    "soft_fail is true or false".to_string()
                )],
                "{bad}"
            );
        }
        for good in [json!(true), json!(false)] {
            let mut p = object_base();
            p["soft_fail"] = good;
            assert!(check_one(DbtStepType::WaitObject, p).is_empty());
        }

        // any other key is named, sorted, after the known parameters.
        let mut p = object_base();
        p["zeta"] = json!(1);
        assert_eq!(
            check_one(DbtStepType::WaitObject, p),
            [(
                code::PARAM_INVALID.to_string(),
                "steps[0].params.zeta".to_string(),
                "`zeta` is not a parameter of `wait.object`".to_string()
            )]
        );
        // Two faults keep the table's order; an unknown key is last.
        let mut p = object_base();
        p["location"] = json!("raw-{{ ds }}");
        p["key"] = json!("a".repeat(1025));
        p["zeta"] = json!(1);
        let mut s = good();
        s.steps = vec![wait_object(p)];
        let c = check(&s, None);
        assert_eq!(
            c.errors
                .iter()
                .map(|e| (e.code.as_str(), e.path.as_str()))
                .collect::<Vec<_>>(),
            [
                (code::PARAM_INVALID, "steps[0].params.location"),
                (code::LIMIT_EXCEEDED, "steps[0].params.key"),
                (code::PARAM_INVALID, "steps[0].params.zeta"),
            ]
        );
        assert_eq!(
            c.errors[0].message,
            "location is written as it is: no variable or secret here"
        );
        assert_eq!(
            c.errors[2].message,
            "`zeta` is not a parameter of `wait.object`"
        );
    }

    #[test]
    fn soft_fail_is_checked_on_the_four_sensors_and_unknown_elsewhere() {
        let sensors = [
            (
                DbtStepType::WaitObject,
                json!({"location": "raw-landing", "key": "orders/x", "interval_s": 60, "timeout_s": 3600}),
            ),
            (
                DbtStepType::WaitSql,
                json!({"connection": "wh", "catalog": "hive", "sql": "select 1", "interval_s": 60, "timeout_s": 3600}),
            ),
            (
                DbtStepType::WaitHttp,
                json!({"url": "https://a.test", "interval_s": 60, "timeout_s": 3600}),
            ),
            (
                DbtStepType::WaitAsset,
                json!({"asset": "raw.orders", "timeout_s": 600}),
            ),
        ];
        for (ty, mut p) in sensors {
            for good in [json!(true), json!(false)] {
                p["soft_fail"] = good;
                assert!(check_one(ty, p.clone()).is_empty(), "{ty:?} {p}");
            }
            for bad in [json!("true"), json!(1), json!(null)] {
                p["soft_fail"] = bad.clone();
                assert_eq!(
                    check_one(ty, p.clone()),
                    [(
                        code::PARAM_INVALID.to_string(),
                        "steps[0].params.soft_fail".to_string(),
                        "soft_fail is true or false".to_string()
                    )],
                    "{ty:?} {bad}"
                );
            }
        }
        // Not a sensor parameter on any other type: the existing unknown-parameter message.
        for (ty, msg) in [
            (
                DbtStepType::DbtBuild,
                "`soft_fail` is not a parameter of `dbt.build`",
            ),
            (
                DbtStepType::WaitTime,
                "`soft_fail` is not a parameter of `wait.time`",
            ),
        ] {
            let p = match ty {
                DbtStepType::WaitTime => {
                    json!({"duration_s": 60, "timeout_s": 3600, "soft_fail": true})
                }
                _ => json!({"soft_fail": true}),
            };
            let c = check_one(ty, p);
            assert!(
                c.iter()
                    .any(|(code, path, message)| code == code::PARAM_INVALID
                        && path == "steps[0].params.soft_fail"
                        && message == msg),
                "{ty:?}: {c:?}"
            );
        }
    }

    #[test]
    fn wait_object_is_in_step_types_with_the_agreed_schema_and_requirements() {
        let l = step_types();
        let matches: Vec<_> = l
            .items
            .iter()
            .filter(|t| t.step_type == DbtStepType::WaitObject)
            .collect();
        assert_eq!(matches.len(), 1);
        let t = matches[0];
        assert_eq!(t.step_type.as_str(), "wait.object");
        assert_eq!(t.label, "Wait for a file");
        assert_eq!(t.kind, DbtStepKind::Wait);
        assert_eq!(t.requires, ["engine_runtime", "storage_access"]);
        assert!(t.enabled && t.disabled_reason.is_none());
        let timeout = timeout_property(DbtStepType::WaitObject);
        assert_eq!(
            timeout,
            json!({"type": "integer", "minimum": 1, "maximum": 172800, "default": 3600})
        );
        let expected = json!({
            "type": "object",
            "required": ["location", "key", "interval_s", "timeout_s"],
            "properties": {
                "location": {"type": "string", "minLength": 1, "maxLength": 128,
                    "description": "name of a storage connection of the workspace"},
                "key": {"type": "string", "minLength": 1, "maxLength": 1024,
                    "description": "an object key under the connection's prefix; a key ending in / is a prefix and is done when anything lies under it. May use run variables such as {{ ds }}"},
                "min_size_bytes": {"type": "integer", "minimum": 1, "maximum": 1099511627776i64,
                    "description": "objects only: done when the object is at least this large"},
                "interval_s": {"type": "integer", "minimum": 30, "maximum": 86400,
                    "description": "seconds between two probes; at most timeout_s"},
                "timeout_s": timeout,
                "soft_fail": {"type": "boolean", "default": false,
                    "description": "when the wait times out, skip this step and the steps after it instead of failing the run"}
            },
            "additionalProperties": false
        });
        assert_eq!(t.params_schema, expected);

        let by = |n: &str| l.items.iter().find(|t| t.step_type.as_str() == n).unwrap();
        for n in ["wait.sql", "wait.http", "wait_asset"] {
            let schema = &by(n).params_schema;
            assert_eq!(
                schema["properties"]["soft_fail"],
                json!({"type": "boolean", "default": false,
                    "description": "when the wait times out, skip this step and the steps after it instead of failing the run"}),
                "{n}"
            );
            assert_eq!(schema["additionalProperties"], false, "{n}");
        }
        assert!(by("wait.time").params_schema["properties"]
            .get("soft_fail")
            .is_none());

        // serde round-trip and the unknown string remains refused.
        assert_eq!(
            serde_json::to_value(DbtStepType::WaitObject).unwrap(),
            json!("wait.object")
        );
        assert_eq!(
            serde_json::from_value::<DbtStepType>(json!("wait.object")).unwrap(),
            DbtStepType::WaitObject
        );
        assert_eq!(
            DbtStepType::from_name("wait.object"),
            Some(DbtStepType::WaitObject)
        );
        assert!(serde_json::from_value::<DbtStepType>(json!("wait.object.v2")).is_err());
    }

    #[test]
    fn old_sensor_specs_without_soft_fail_keep_their_exact_issue_lists() {
        let expected = |path: &str, code: &str, message: &str| {
            json!({
                "path": path,
                "step_id": "q",
                "line": null,
                "column": null,
                "suggestion": null,
                "code": code,
                "message": message
            })
        };
        let mut s = good();
        let mut snapshot = |ty, p: Value| {
            s.steps = vec![engine_step(ty, p)];
            serde_json::to_value(&check(&s, None).errors).unwrap()
        };
        // Valid old forms remain clean.
        assert_eq!(
            snapshot(
                DbtStepType::WaitTime,
                json!({"duration_s": 60, "timeout_s": 3600})
            ),
            json!([])
        );
        assert_eq!(
            snapshot(
                DbtStepType::WaitSql,
                json!({"connection": "wh", "catalog": "hive", "sql": "select 1", "interval_s": 60, "timeout_s": 3600})
            ),
            json!([])
        );
        assert_eq!(
            snapshot(
                DbtStepType::WaitHttp,
                json!({"url": "https://a.test", "interval_s": 60, "timeout_s": 3600})
            ),
            json!([])
        );
        assert_eq!(
            snapshot(
                DbtStepType::WaitAsset,
                json!({"asset": "raw.orders", "timeout_s": 600})
            ),
            json!([])
        );
        // Exact error lists as before (no soft_fail finding).
        assert_eq!(
            snapshot(DbtStepType::WaitTime, json!({})),
            json!([
                expected(
                    "steps[0].params.timeout_s",
                    code::TIMEOUT_REQUIRED,
                    "`wait.time` needs `timeout_s` (at most 172800)"
                ),
                expected(
                    "steps[0].params.duration_s",
                    code::PARAM_INVALID,
                    "give exactly one of duration_s and until"
                )
            ])
        );
        assert_eq!(
            snapshot(
                DbtStepType::WaitSql,
                json!({"connection": "wh", "catalog": "hive", "sql": "select 1", "interval_s": 29, "timeout_s": 3600})
            ),
            json!([expected(
                "steps[0].params.interval_s",
                code::PARAM_INVALID,
                "interval_s is 30 to 86400"
            )])
        );
        assert_eq!(
            snapshot(
                DbtStepType::WaitHttp,
                json!({"url": "ftp://a.test", "interval_s": 60, "timeout_s": 3600})
            ),
            json!([expected(
                "steps[0].params.url",
                code::PARAM_INVALID,
                "the url must be http or https"
            )])
        );
        assert_eq!(
            snapshot(
                DbtStepType::WaitAsset,
                json!({"asset": "raw.orders", "timeout_s": 30})
            ),
            json!([expected(
                "steps[0].params.timeout_s",
                code::LIMIT_EXCEEDED,
                "timeout_s is 60 to 172800"
            )])
        );
    }

    fn declared(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn wait_asset_spec(params: Value) -> DbtPipelineSpec {
        let mut s = good();
        s.steps = vec![DbtPipelineStepDto {
            step_type: DbtStepType::WaitAsset,
            params,
            ..step("w", &[])
        }];
        s
    }

    fn nested(levels: usize, leaf: &str) -> Value {
        let mut v = json!({"asset": leaf});
        for _ in 0..levels {
            v = json!({"all": [v]});
        }
        v
    }

    #[test]
    fn condition_yaml_keeps_the_sugar_form_and_round_trips() {
        let sugar = "\
name: sugar
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    asset: raw.orders
steps:
  - id: w
    type: wait_asset
    params:
      asset: marts.orders
      timeout_s: 60
";
        let parsed = parse_yaml(sugar).ok().unwrap().spec;
        assert!(matches!(
            &parsed.triggers[0],
            DbtPipelineTrigger::Asset { asset: Some(a), condition: None } if a == "raw.orders"
        ));
        assert_eq!(
            wait_asset_condition(&parsed.steps[0]),
            Some(AssetCondition::Asset("marts.orders".into()))
        );
        assert_eq!(
            trigger_condition(&parsed.triggers[0]),
            Some(AssetCondition::Asset("raw.orders".into()))
        );
        assert_eq!(trigger_leaves(&parsed.triggers[0]), ["raw.orders"]);
        let y = to_yaml(&parsed);
        assert!(y.contains("asset: raw.orders"), "{y}");
        assert!(y.contains("asset: marts.orders"), "{y}");
        assert!(!y.contains("condition"), "the sugar form is kept: {y}");
        let back = parse_yaml(&y).ok().unwrap().spec;
        assert_eq!(to_yaml(&back), y);

        let nested_yaml = "\
name: nested
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    condition:
      any:
        - asset: ext.a
        - asset: ext.b
steps:
  - id: w
    type: wait_asset
    params:
      timeout_s: 600
      condition:
        all:
          - asset: marts.orders
          - any:
              - asset: ext.a
              - asset: ext.b
";
        let spec = parse_yaml(nested_yaml).ok().unwrap().spec;
        let want = AssetCondition::All(vec![
            AssetCondition::Asset("marts.orders".into()),
            AssetCondition::Any(vec![
                AssetCondition::Asset("ext.a".into()),
                AssetCondition::Asset("ext.b".into()),
            ]),
        ]);
        assert_eq!(wait_asset_condition(&spec.steps[0]), Some(want.clone()));
        assert_eq!(
            trigger_condition(&spec.triggers[0]),
            Some(AssetCondition::Any(vec![
                AssetCondition::Asset("ext.a".into()),
                AssetCondition::Asset("ext.b".into()),
            ]))
        );
        let y = to_yaml(&spec);
        assert!(y.contains("condition:"), "{y}");
        let back = parse_yaml(&y).ok().unwrap().spec;
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&spec).unwrap()
        );
        assert_eq!(to_yaml(&back), y);
        // Validating with ext.a and ext.b declared accepts the condition.
        let c = check_with_external(&spec, Some("nested"), &declared(&["ext.a", "ext.b"]));
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn condition_node_with_both_asset_and_all_is_refused() {
        let bad = json!({"asset": "raw.orders", "all": [{"asset": "marts.orders"}]});
        let s = wait_asset_spec(json!({"timeout_s": 60, "condition": bad.clone()}));
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_AMBIGUOUS]);
        assert_eq!(c.errors[0].path, "steps[0].params.condition");
        // In a trigger condition, serde refuses the node when the YAML is parsed.
        let yaml = format!(
            "name: bad\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\ntriggers:\n  - kind: asset\n    condition: {}\nsteps:\n  - id: a\n    type: dbt.build\n",
            serde_json::to_string(&bad).unwrap()
        );
        let e = parse_yaml(&yaml).err().unwrap();
        assert_eq!(e.code, code::YAML_SYNTAX);
    }

    #[test]
    fn condition_limits_empty_depth_and_leaf_count() {
        // Empty all / any.
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"all": []}})),
            None,
        );
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_EMPTY]);
        assert_eq!(c.errors[0].path, "steps[0].params.condition");
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"any": [{"all": []}]}})),
            None,
        );
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_EMPTY]);
        assert_eq!(c.errors[0].path, "steps[0].params.condition.any[0]");

        // Depth 4 is allowed; 5 is refused.
        let ok = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": nested(4, "marts.orders")})),
            None,
        );
        assert!(ok.errors.is_empty(), "{:?}", codes_of(&ok));
        let deep = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": nested(5, "marts.orders")})),
            None,
        );
        assert_eq!(codes_of(&deep), [code::ASSET_CONDITION_TOO_DEEP]);
        assert!(
            deep.errors[0]
                .path
                .starts_with("steps[0].params.condition.all[0]"),
            "{}",
            deep.errors[0].path
        );

        // 32 leaves are allowed; 33 are refused.
        let leaves32: Vec<Value> = (0..32)
            .map(|i| json!({"asset": format!("raw.a{i}")}))
            .collect();
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"all": leaves32}})),
            None,
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
        let mut leaves33 = leaves32;
        leaves33.push(json!({"asset": "raw.a32"}));
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"all": leaves33}})),
            None,
        );
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_TOO_LARGE]);
        assert_eq!(c.errors[0].path, "steps[0].params.condition");
    }

    #[test]
    fn condition_leaves_duplicates_ext_and_dbt_names() {
        // Duplicate leaf: accepted, counted once in leaves(), evaluates once.
        let cond = AssetCondition::All(vec![
            AssetCondition::Asset("marts.orders".into()),
            AssetCondition::Asset("marts.orders".into()),
        ]);
        assert_eq!(leaves(&cond), ["marts.orders"]);
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"all": [
                {"asset": "marts.orders"}, {"asset": "marts.orders"}
            ]}})),
            None,
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));

        // Non-ext dbt asset leaf is accepted without any declaration.
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"all": [
                {"asset": "marts.orders"}, {"asset": "marts.customers"}
            ]}})),
            None,
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));

        // ext. name must be declared; the path points at that leaf.
        let ext = wait_asset_spec(json!({"timeout_s": 60, "condition": {"all": [
            {"asset": "ext.sales_raw"}, {"asset": "ext.missing"}
        ]}}));
        let c = check_with_external(&ext, None, &declared(&["ext.sales_raw"]));
        assert_eq!(codes_of(&c), [code::ASSET_UNKNOWN]);
        assert_eq!(c.errors[0].path, "steps[0].params.condition.all[1]");
        // Moving the single asset sugar to an undeclared ext. name is refused too.
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "asset": "ext.missing"})),
            None,
        );
        assert_eq!(codes_of(&c), [code::ASSET_UNKNOWN]);
        assert_eq!(c.errors[0].path, "steps[0].params.asset");
        let c = check_with_external(
            &wait_asset_spec(json!({"timeout_s": 60, "asset": "ext.sales_raw"})),
            None,
            &declared(&["ext.sales_raw"]),
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn wait_asset_asset_and_condition_are_mutually_exclusive() {
        let s = wait_asset_spec(json!({
            "asset": "raw.orders",
            "timeout_s": 60,
            "condition": {"asset": "marts.orders"}
        }));
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_AMBIGUOUS]);
        assert_eq!(c.errors[0].path, "steps[0].params.condition");
        // Any with one leaf is valid, and a leaf condition sugar is valid.
        let c = check(
            &wait_asset_spec(
                json!({"timeout_s": 60, "condition": {"any": [{"asset": "marts.orders"}]}}),
            ),
            None,
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
        let c = check(
            &wait_asset_spec(json!({"timeout_s": 60, "condition": {"asset": "marts.orders"}})),
            None,
        );
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn trigger_condition_is_validated_and_has_exactly_one_form() {
        let mut s = good();
        s.triggers = vec![DbtPipelineTrigger::Asset {
            asset: None,
            condition: Some(AssetCondition::All(vec![])),
        }];
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_EMPTY]);
        assert_eq!(c.errors[0].path, "triggers[0].condition");

        s.triggers = vec![DbtPipelineTrigger::Asset {
            asset: Some("raw.orders".into()),
            condition: Some(AssetCondition::Asset("marts.orders".into())),
        }];
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::ASSET_CONDITION_AMBIGUOUS]);
        assert_eq!(c.errors[0].path, "triggers[0].condition");

        s.triggers = vec![DbtPipelineTrigger::Asset {
            asset: None,
            condition: None,
        }];
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::ASSET_TRIGGER_EMPTY]);
        assert_eq!(c.errors[0].path, "triggers[0].condition");

        s.triggers = vec![DbtPipelineTrigger::Asset {
            asset: None,
            condition: Some(AssetCondition::Any(vec![AssetCondition::Asset(
                "ext.a".into(),
            )])),
        }];
        let c = check(&s, None);
        assert_eq!(codes_of(&c), [code::ASSET_UNKNOWN]);
        assert_eq!(c.errors[0].path, "triggers[0].condition.any[0]");
        let c = check_with_external(&s, None, &declared(&["ext.a"]));
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn undeclared_external_asset_in_a_sugar_trigger_is_asset_unknown_at_its_asset_path() {
        let yaml = "\
name: sugar
partition:
  kind: daily
  timezone: UTC
  start: 2026-01-01
triggers:
  - kind: asset
    asset: ext.undeclared
steps:
  - id: a
    type: dbt.build
";
        let parsed = parse_yaml(yaml).ok().unwrap().spec;
        let c = check(&parsed, None);
        assert_eq!(codes_of(&c), [code::ASSET_UNKNOWN]);
        assert_eq!(c.errors[0].path, "triggers[0].asset");
        let c = check_with_external(&parsed, None, &declared(&["ext.undeclared"]));
        assert!(c.errors.is_empty(), "{:?}", codes_of(&c));
    }

    #[test]
    fn evaluate_and_leaves_truth_table() {
        // (a AND b) OR c
        let cond = AssetCondition::Any(vec![
            AssetCondition::All(vec![
                AssetCondition::Asset("ext.a".into()),
                AssetCondition::Asset("ext.b".into()),
            ]),
            AssetCondition::Asset("ext.c".into()),
        ]);
        assert_eq!(leaves(&cond), ["ext.a", "ext.b", "ext.c"]);
        let set = |names: &[&str]| declared(names);
        assert!(!evaluate(&cond, &set(&[])));
        assert!(evaluate(&cond, &set(&["ext.c"])));
        assert!(!evaluate(&cond, &set(&["ext.a"])));
        assert!(!evaluate(&cond, &set(&["ext.b"])));
        assert!(evaluate(&cond, &set(&["ext.a", "ext.c"])));
        assert!(evaluate(&cond, &set(&["ext.a", "ext.b"])));
        assert!(evaluate(&cond, &set(&["ext.a", "ext.b", "ext.c"])));
        // any with one leaf
        let any1 = AssetCondition::Any(vec![AssetCondition::Asset("ext.a".into())]);
        assert!(!evaluate(&any1, &set(&[])));
        assert!(evaluate(&any1, &set(&["ext.a"])));
        // all over two leaves needs both
        let all2 = AssetCondition::All(vec![
            AssetCondition::Asset("ext.a".into()),
            AssetCondition::Asset("ext.b".into()),
        ]);
        assert!(!evaluate(&all2, &set(&["ext.a"])));
        assert!(evaluate(&all2, &set(&["ext.a", "ext.b"])));
    }
}
