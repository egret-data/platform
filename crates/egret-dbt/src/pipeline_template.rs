//! `{{ name }}` templates in the string params of a pipeline step.
//!
//! Syntax: `{{ dotted.path }}` and nothing else (no filters, no expressions, no escape for a
//! literal `{{`). Variables:
//!
//! - `partition`, `ds`: the partition key, `YYYY-MM-DD`;
//! - `logical_date`, `data_interval_start`: start of the partition day, RFC 3339, in the
//!   pipeline's time zone; `data_interval_end`: start of the next day;
//! - `params.<input>`: a declared input (request value over its default);
//! - `outputs.<step>.<key>`: an output of an upstream step. Step outputs do not exist yet:
//!   the name is checked when the file is validated, but a run refuses it (the seam).
//!
//! The partition variables need a partitioned pipeline.

use chrono::{Duration, NaiveDate, TimeZone};
use serde_json::{Map, Value};

#[derive(Debug, PartialEq)]
pub(crate) enum Seg<'a> {
    Lit(&'a str),
    Var(Vec<&'a str>),
    /// `{{ secret('NAME') }}`, as written. Not a variable: the step that runs it opens it
    /// (`step_http::fill`), from the file's own text only.
    Secret(&'a str),
}

fn ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn parse(s: &str) -> Result<Vec<Seg<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find("{{") {
        if i > 0 {
            out.push(Seg::Lit(&rest[..i]));
        }
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else {
            return Err("`{{` is never closed".into());
        };
        let inner = after[..j].trim();
        if inner.is_empty() {
            return Err("an empty `{{ }}`".into());
        }
        if crate::step_http::parse_call(inner).is_some() {
            out.push(Seg::Secret(&rest[i..i + 2 + j + 2]));
            rest = &after[j + 2..];
            continue;
        }
        let parts: Vec<&str> = inner.split('.').collect();
        if !parts.iter().all(|p| ident(p)) {
            return Err(format!(
                "`{inner}` is not a variable: only `{{{{ name.path }}}}` is supported, no filters or expressions"
            ));
        }
        out.push(Seg::Var(parts));
        rest = &after[j + 2..];
    }
    if !rest.is_empty() {
        out.push(Seg::Lit(rest));
    }
    Ok(out)
}

/// What a file lets a template name.
pub struct CheckCtx<'a> {
    pub partitioned: bool,
    pub inputs: &'a [&'a str],
    pub steps: &'a [&'a str],
}

const PARTITION_VARS: [&str; 5] = [
    "partition",
    "ds",
    "logical_date",
    "data_interval_start",
    "data_interval_end",
];

/// Why a template of a file is wrong, or `Ok` (a string without `{{` always is).
pub fn check(s: &str, c: &CheckCtx<'_>) -> Result<(), String> {
    for seg in parse(s)? {
        let Seg::Var(p) = seg else { continue };
        match p.as_slice() {
            [n] if PARTITION_VARS.contains(n) => {
                if !c.partitioned {
                    return Err(format!("`{n}` needs a partitioned pipeline"));
                }
            }
            ["params", n] => {
                if !c.inputs.contains(n) {
                    return Err(format!("`params.{n}` is not a declared input"));
                }
            }
            ["outputs", step, _key] => {
                if !c.steps.contains(step) {
                    return Err(format!("`{step}` is not a step of this pipeline"));
                }
            }
            _ => return Err(format!("unknown variable `{}`", p.join("."))),
        }
    }
    Ok(())
}

/// What a run lets a template read.
pub struct RenderCtx<'a> {
    /// The partition day and the pipeline's zone, when partitioned.
    pub partition: Option<(NaiveDate, chrono_tz::Tz)>,
    pub params: &'a Map<String, Value>,
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn day_start_at(
    d: NaiveDate,
    tz: chrono_tz::Tz,
) -> Result<chrono::DateTime<chrono::FixedOffset>, String> {
    tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).ok_or("bad date")?)
        .earliest()
        .map(|t| t.fixed_offset())
        .ok_or_else(|| "the day has no midnight in the pipeline's zone".to_string())
}

fn day_start(d: NaiveDate, tz: chrono_tz::Tz) -> Result<String, String> {
    day_start_at(d, tz).map(|t| t.to_rfc3339())
}

/// The value a variable has for a run, typed, for a statement that binds it (`sql.query`,
/// `wait.sql`): the partition day is a date, the interval bounds are timestamps, an input keeps
/// the JSON type it was given. Nothing here is text that is put into a statement.
pub(crate) fn bind_value(
    p: &[&str],
    c: &RenderCtx<'_>,
) -> Result<crate::pipeline_bind::Bind, String> {
    use crate::pipeline_bind::Bind;
    match p {
        [n] if PARTITION_VARS.contains(n) => {
            let (d, tz) = c
                .partition
                .ok_or_else(|| format!("`{n}` needs a partitioned pipeline"))?;
            Ok(match *n {
                "partition" | "ds" => Bind::Date(d),
                "data_interval_end" => Bind::Timestamp(day_start_at(d + Duration::days(1), tz)?),
                _ => Bind::Timestamp(day_start_at(d, tz)?),
            })
        }
        ["params", n] => match c.params.get(*n) {
            Some(Value::String(s)) => Ok(Bind::Text(s.clone())),
            Some(Value::Bool(b)) => Ok(Bind::Bool(*b)),
            Some(Value::Null) => Ok(Bind::Null),
            Some(Value::Number(x)) => match (x.as_i64(), x.as_u64()) {
                (Some(i), _) => Ok(Bind::Int(i)),
                (None, Some(_)) => Err(format!("`params.{n}` is too large for a bound number")),
                _ => x
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .map(Bind::Float)
                    .ok_or_else(|| format!("`params.{n}` is not a number")),
            },
            _ => Err(format!("`params.{n}` has no value")),
        },
        ["outputs", ..] => Err(format!(
            "`{}` is not available: step outputs are not supported yet",
            p.join(".")
        )),
        _ => Err(format!("unknown variable `{}`", p.join("."))),
    }
}

/// Renders `s`. The error says what is wrong, for a `param_invalid` answer.
pub fn render(s: &str, c: &RenderCtx<'_>) -> Result<String, String> {
    render_with(s, c, false)
}

/// Renders a line of shell: a value may hold only characters that no shell reads as syntax
/// (ASCII letters, digits and `_ . : + @ / = , % -`), not be empty and not start with `-`, so a
/// value is one word and never an option.
pub fn render_shell(s: &str, c: &RenderCtx<'_>) -> Result<String, String> {
    render_with(s, c, true)
}

/// One shell word of safe characters that is not an option: a leading `-` would let a value
/// such as `--config=/x` or `-o/tmp/x` be read as a flag of the command it is put into.
fn shell_safe(v: &str) -> bool {
    !v.is_empty()
        && !v.starts_with('-')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.:+@/=,%-".contains(c))
}

fn render_with(s: &str, c: &RenderCtx<'_>, shell: bool) -> Result<String, String> {
    let mut out = String::new();
    let segs = parse(s)?;
    let written = segs.iter().filter(|g| matches!(g, Seg::Secret(_))).count();
    for seg in segs {
        match seg {
            Seg::Lit(l) => out.push_str(l),
            // Kept as written: opened at run time from the planned text, which holds a `{{`
            // only where the file itself has one (a rendered value never does, below).
            Seg::Secret(raw) => out.push_str(raw),
            Seg::Var(p) => {
                let v = match p.as_slice() {
                    [n] if PARTITION_VARS.contains(n) => {
                        let (d, tz) = c
                            .partition
                            .ok_or_else(|| format!("`{n}` needs a partitioned pipeline"))?;
                        match *n {
                            "partition" | "ds" => d.format("%Y-%m-%d").to_string(),
                            "data_interval_end" => day_start(d + Duration::days(1), tz)?,
                            _ => day_start(d, tz)?,
                        }
                    }
                    ["params", n] => c
                        .params
                        .get(*n)
                        .and_then(scalar)
                        .ok_or_else(|| format!("`params.{n}` has no value"))?,
                    ["outputs", ..] => {
                        return Err(format!(
                            "`{}` is not available: step outputs are not supported yet",
                            p.join(".")
                        ))
                    }
                    _ => return Err(format!("unknown variable `{}`", p.join("."))),
                };
                // A value from a request must not be able to spell a `secret('…')` call, alone or
                // joined to the braces next to it: no brace at all.
                if v.contains(['{', '}']) {
                    return Err(format!(
                        "the value of `{}` cannot contain `{{` or `}}`",
                        p.join(".")
                    ));
                }
                if shell && !shell_safe(&v) {
                    return Err(format!(
                        "the value of `{}` cannot go into a command: letters, digits and _ . : + @ / = , % - only, and not a leading -",
                        p.join(".")
                    ));
                }
                out.push_str(&v);
            }
        }
    }
    // Second lock: the result holds exactly the `secret()` calls the file wrote.
    same_secret_calls(&out, written)?;
    Ok(out)
}

/// The rendered text holds exactly `written` `secret()` calls (a text that no longer parses
/// counts as more).
fn same_secret_calls(out: &str, written: usize) -> Result<(), String> {
    let found = parse(out)
        .map(|v| v.iter().filter(|g| matches!(g, Seg::Secret(_))).count())
        .unwrap_or(usize::MAX);
    if found != written {
        return Err("the rendered value holds a `secret()` call the file did not write".into());
    }
    Ok(())
}

/// The scheme, host and port of an `http(s)` url as the file wrote it: the text before the first
/// `/`, `?`, `#` or `\` after `://`. `None` when it is neither `http://` nor `https://`.
pub fn url_origin(u: &str) -> Option<&str> {
    let scheme = |p: &str| u.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    let n = if scheme("https://") {
        8
    } else if scheme("http://") {
        7
    } else {
        return None;
    };
    let end = u[n..]
        .find(['/', '?', '#', '\\'])
        .map_or(u.len(), |i| n + i);
    Some(&u[..end])
}

/// Whether the text names a variable (`{{ ds }}`, `{{ params.x }}`), not only `secret()` calls.
/// A text that does not parse counts as one.
pub fn holds_variable(s: &str) -> bool {
    parse(s).map_or(true, |v| v.iter().any(|g| matches!(g, Seg::Var(_))))
}

/// Whether the text calls `secret()` anywhere.
pub fn holds_secret_call(s: &str) -> bool {
    parse(s).is_ok_and(|v| v.iter().any(|g| matches!(g, Seg::Secret(_))))
}

/// `http_url_origin_templated`: the scheme, host and port of an `http.request` url are written in
/// the file, never rendered. `raw` is the url as the file wrote it, `rendered` what the run would
/// call. A template is for the path and the query only. A url that is not `http(s)://` is refused.
pub fn check_url_origin(raw: &str, rendered: Option<&str>) -> Result<(), String> {
    let Some(origin) = url_origin(raw) else {
        return Err(
            "the url must be http or https, and its scheme and host are written in the file".into(),
        );
    };
    if origin.contains("{{") {
        return Err(
            "the scheme, host and port of the url are written in the file: a template is for the path and the query only"
                .into(),
        );
    }
    let Some(rendered) = rendered else {
        return Ok(());
    };
    let same = || -> Option<bool> {
        let (a, b) = (
            url::Url::parse(origin).ok()?,
            url::Url::parse(rendered).ok()?,
        );
        Some(
            url_origin(rendered) == Some(origin)
                && a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
                && a.username() == b.username()
                && a.password() == b.password(),
        )
    };
    if same() == Some(true) {
        Ok(())
    } else {
        Err(
            "the rendered url would call a different scheme, host or port than the file wrote"
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rc<'a>(params: &'a Map<String, Value>, tz: &str) -> RenderCtx<'a> {
        RenderCtx {
            partition: Some(("2026-03-05".parse().unwrap(), tz.parse().unwrap())),
            params,
        }
    }

    #[test]
    fn renders_every_variable() {
        let p = json!({"region": "eu", "n": 3}).as_object().unwrap().clone();
        let c = rc(&p, "Asia/Ho_Chi_Minh");
        let r = |s: &str| render(s, &c).unwrap();
        assert_eq!(r("{{ partition }}/{{ds}}"), "2026-03-05/2026-03-05");
        assert_eq!(r("{{ logical_date }}"), "2026-03-05T00:00:00+07:00");
        assert_eq!(r("{{ data_interval_start }}"), "2026-03-05T00:00:00+07:00");
        assert_eq!(r("{{ data_interval_end }}"), "2026-03-06T00:00:00+07:00");
        assert_eq!(r("tag:{{ params.region }}-{{ params.n }}"), "tag:eu-3");
        assert_eq!(r("no template"), "no template");
    }

    #[test]
    fn a_secret_call_is_kept_and_a_value_cannot_spell_one() {
        let p = json!({"v": "{{ secret('x') }}", "ok": "a"})
            .as_object()
            .unwrap()
            .clone();
        let c = rc(&p, "UTC");
        let ck = CheckCtx {
            partitioned: true,
            inputs: &["v", "ok"],
            steps: &[],
        };
        assert!(check("Bearer {{ secret('tok') }} {{ ds }}", &ck).is_ok());
        assert!(check("{{ secret(tok) }}", &ck).is_err());
        assert_eq!(
            render("Bearer {{ secret('tok') }} {{ params.ok }}", &c).unwrap(),
            "Bearer {{ secret('tok') }} a"
        );
        // An input that holds a call is refused, so it is never opened at run time.
        assert!(render("{{ params.v }}", &c).is_err());
    }

    #[test]
    fn two_inputs_cannot_join_into_a_secret_call() {
        let p = json!({"a": "{", "b": "{ secret('tok') }}", "c": "x}"})
            .as_object()
            .unwrap()
            .clone();
        let c = rc(&p, "UTC");
        assert!(render("x={{ params.a }}{{ params.b }}", &c).is_err());
        assert!(render("{{ params.a }}", &c).is_err());
        assert!(render("{{ params.c }}", &c).is_err());
        // A literal `{` of the file next to an input with a brace is refused too.
        assert!(render("{{{ params.b }}", &c).is_err());
        let q = json!({"d": "{ secret('tok') }}"})
            .as_object()
            .unwrap()
            .clone();
        assert!(render("{{{ params.d }}", &rc(&q, "UTC")).is_err());
    }

    #[test]
    fn errors_are_named() {
        let p = Map::new();
        let c = rc(&p, "UTC");
        for bad in [
            "{{ nope }}",
            "{{ partition",
            "{{ }}",
            "{{ a | b }}",
            "{{ params.x }}",
            "{{ outputs.s.k }}",
        ] {
            assert!(render(bad, &c).is_err(), "{bad}");
        }
        let none = RenderCtx {
            partition: None,
            params: &p,
        };
        assert!(render("{{ ds }}", &none).is_err());
    }

    #[test]
    fn check_knows_the_file() {
        let c = CheckCtx {
            partitioned: true,
            inputs: &["region"],
            steps: &["a"],
        };
        assert!(check("{{ ds }} {{ params.region }} {{ outputs.a.rows }}", &c).is_ok());
        assert!(check("{{ params.zone }}", &c).is_err());
        assert!(check("{{ outputs.b.rows }}", &c).is_err());
        assert!(check("{{ bogus }}", &c).is_err());
        let u = CheckCtx {
            partitioned: false,
            ..c
        };
        assert!(check("{{ ds }}", &u).is_err());
    }

    #[test]
    fn the_secret_call_count_is_checked_on_its_own() {
        // `render` refuses a brace in a value before the count can differ, so the count is
        // the second lock and is called directly.
        let call = "{{ secret('k') }}";
        assert!(same_secret_calls("no call", 0).is_ok());
        assert!(same_secret_calls(call, 1).is_ok());
        assert!(same_secret_calls(&format!("{call}{call}"), 1).is_err());
        assert!(same_secret_calls(call, 0).is_err());
        assert!(same_secret_calls("none", 1).is_err());
        // A text that no longer parses never passes.
        assert!(same_secret_calls("{{ never closed", 0).is_err());
        assert!(same_secret_calls("{{ a b }}", 0).is_err());
    }

    #[test]
    fn a_url_origin_is_literal_and_a_value_cannot_move_it() {
        assert_eq!(url_origin("https://a.com/p?q=1"), Some("https://a.com"));
        assert_eq!(url_origin("http://a.com:8080?q"), Some("http://a.com:8080"));
        assert_eq!(url_origin("https://a.com#f"), Some("https://a.com"));
        assert_eq!(url_origin("https://a.com\\x"), Some("https://a.com"));
        assert_eq!(url_origin("ftp://a.com"), None);
        assert_eq!(url_origin("HTTPS://a.com/x"), Some("HTTPS://a.com"));
        assert_eq!(url_origin("Http://a.com?q"), Some("Http://a.com"));
        assert_eq!(url_origin("é"), None);
        assert!(check_url_origin("ftp://a.com/{{ params.x }}", None).is_err());
        // The origin is written, never rendered.
        for raw in [
            "https://{{ params.h }}/p",
            "https://a.com{{ params.p }}",
            "https://a.{{ params.h }}",
            "{{ params.h }}/p",
            "HTTPS://{{ params.p }}/x",
            "hTtP://a.com{{ params.p }}",
        ] {
            assert!(check_url_origin(raw, None).is_err(), "{raw}");
        }
        assert!(check_url_origin("HTTPS://a.com/{{ params.p }}", None).is_ok());
        // A value in the path or the query, whatever it holds, keeps the origin.
        let raw = "https://a.com/v/{{ params.x }}?q={{ params.x }}";
        for v in [
            "@evil.com",
            "//evil.com",
            "\\\\evil.com",
            "#@evil.com",
            "x@y",
            "../..",
            "a b",
        ] {
            let p = json!({"x": v}).as_object().unwrap().clone();
            let c = RenderCtx {
                partition: None,
                params: &p,
            };
            let out = render(raw, &c).unwrap();
            assert!(check_url_origin(raw, Some(&out)).is_ok(), "{v}: {out}");
            let u = url::Url::parse(&out).unwrap();
            assert_eq!(
                (u.scheme(), u.host_str()),
                ("https", Some("a.com")),
                "{v}: {out}"
            );
        }
        // A rendered url that calls another host is refused.
        for out in [
            "https://evil.com/v/1",
            "http://a.com/v/1",
            "https://a.com:8443/v/1",
            "https://a.com@evil.com/v/1",
        ] {
            assert!(check_url_origin(raw, Some(out)).is_err(), "{out}");
        }
        assert!(holds_variable("a {{ params.x }}") && holds_variable("{{ ds }}"));
        assert!(!holds_variable("Bearer {{ secret('k') }}") && !holds_variable("plain"));
        assert!(holds_secret_call("https://a.com/{{ secret('k') }}"));
        assert!(!holds_secret_call("https://a.com/{{ params.x }}"));
    }
}
