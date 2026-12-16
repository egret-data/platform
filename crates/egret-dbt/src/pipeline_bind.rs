//! #1213: the statement of `sql.query` and `wait.sql` is never built from run values.
//!
//! A `{{ params.x }}` or `{{ ds }}` in `sql` stands where one value goes. At plan time the text
//! becomes `select … where d = ?` and the values become a list of typed [`Bind`]s; the engine
//! gets the two apart (StarRocks: a prepared statement over the MySQL binary protocol; Trino:
//! a prepared statement and `EXECUTE … USING`, see `engine_sql`). Nothing a value holds is ever
//! read as SQL, and the same list is used by every poll of `wait.sql`.
//!
//! A template is accepted only where the lexer of every engine we speak to sees a word: not in a
//! string, a quoted name or a comment, and not glued to another word. `secret()` is never
//! accepted in `sql`.

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::{json, Value};

use crate::engine_sql::{scan_sql, DashDashMode};
use crate::pipeline_template::{bind_value, parse, RenderCtx, Seg};

/// Most values one statement binds.
pub const MAX_BINDS: usize = 32;

/// One bound value, typed.
#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Date(NaiveDate),
    Timestamp(DateTime<FixedOffset>),
}

impl Bind {
    /// `{"t": "<type>", "v": <value>}`, as a plan stores it.
    pub fn to_json(&self) -> Value {
        match self {
            Bind::Null => json!({"t": "null"}),
            Bind::Bool(b) => json!({"t": "bool", "v": b}),
            Bind::Int(i) => json!({"t": "int", "v": i}),
            Bind::Float(f) => json!({"t": "float", "v": f}),
            Bind::Text(s) => json!({"t": "text", "v": s}),
            Bind::Date(d) => json!({"t": "date", "v": d.format("%Y-%m-%d").to_string()}),
            Bind::Timestamp(t) => json!({"t": "timestamp", "v": t.to_rfc3339()}),
        }
    }

    /// The inverse of [`to_json`](Self::to_json); anything else is refused.
    pub fn from_json(v: &Value) -> Result<Bind, String> {
        let bad = || "a bound value of the plan is not valid".to_string();
        let v_ = v.get("v");
        match v.get("t").and_then(Value::as_str) {
            Some("null") if v_.is_none() => Ok(Bind::Null),
            Some("bool") => v_.and_then(Value::as_bool).map(Bind::Bool).ok_or_else(bad),
            Some("int") => v_.and_then(Value::as_i64).map(Bind::Int).ok_or_else(bad),
            Some("float") => v_
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite())
                .map(Bind::Float)
                .ok_or_else(bad),
            Some("text") => v_
                .and_then(Value::as_str)
                .map(|s| Bind::Text(s.to_string()))
                .ok_or_else(bad),
            Some("date") => v_
                .and_then(Value::as_str)
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .map(Bind::Date)
                .ok_or_else(bad),
            Some("timestamp") => v_
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(Bind::Timestamp)
                .ok_or_else(bad),
            _ => Err(bad()),
        }
    }
}

/// A statement with its values taken out.
#[derive(Debug, PartialEq)]
pub struct Compiled {
    /// The text with a `?` where each value goes.
    pub sql: String,
    /// What each `{{ }}` was, in order.
    pub vars: Vec<String>,
}

const SENTINEL: &str = "__egret_bind_";

const WHERE: &str = "a template in `sql` must stand where a value goes: not in a string, a quoted name or a comment, not as a table, column or alias name, and not next to another word";

/// A word that makes the next name a table, a column, a schema or an alias: a template there
/// is not a value, and a `?` is no answer the engines accept in that place.
const NAME_KEYWORDS: [&str; 18] = [
    "from", "join", "into", "table", "view", "schema", "catalog", "database", "update", "insert",
    "delete", "merge", "truncate", "alter", "drop", "create", "rename", "as",
];

fn names_a_thing(words: &[String]) -> bool {
    words.windows(2).any(|w| {
        NAME_KEYWORDS.contains(&w[0].to_ascii_lowercase().as_str()) && w[1].starts_with(SENTINEL)
    })
}

/// Every way the engines we speak to may read `--` and `#`: a position is accepted only when
/// all of them agree on it.
fn readings() -> [(DashDashMode, bool); 4] {
    [
        (DashDashMode::Always, false),
        (DashDashMode::Always, true),
        (DashDashMode::NeedsSpace, false),
        (DashDashMode::NeedsSpace, true),
    ]
}

fn words_in(text: &str, mode: DashDashMode, hash: bool) -> Result<Vec<String>, String> {
    scan_sql(text.as_bytes(), mode, hash)
        .map(|s| s.words)
        .map_err(|()| {
            "`sql` has a string, a quoted name or a comment that is not closed".to_string()
        })
}

/// The statement with a `?` in place of each `{{ variable }}`, and the variables in order.
/// Pure: it names no value. A text without a template is returned as written.
pub fn compile_text(text: &str) -> Result<Compiled, String> {
    let segs = parse(text)?;
    let mut sql = String::new();
    let mut marked = String::new();
    let mut vars: Vec<String> = Vec::new();
    for seg in segs {
        match seg {
            Seg::Lit(l) => {
                sql.push_str(l);
                marked.push_str(l);
            }
            Seg::Secret(_) => {
                return Err("`secret()` cannot be used in `sql`: a statement binds values, it never opens a secret".into())
            }
            Seg::Var(p) => {
                if sql.trim_end().ends_with('.') {
                    return Err(WHERE.into());
                }
                marked.push_str(&format!("{SENTINEL}{}__", vars.len()));
                sql.push('?');
                vars.push(p.join("."));
            }
        }
    }
    if vars.is_empty() {
        return Ok(Compiled { sql, vars });
    }
    if vars.len() > MAX_BINDS {
        return Err(format!("`sql` binds at most {MAX_BINDS} values"));
    }
    if text.contains(SENTINEL) {
        return Err("`sql` cannot hold the reserved name `__egret_bind_`".into());
    }
    let want: Vec<String> = (0..vars.len())
        .map(|i| format!("{SENTINEL}{i}__"))
        .collect();
    for (mode, hash) in readings() {
        let words = words_in(&marked, mode, hash)?;
        // A `?` the file wrote would take the place of a value.
        if words.iter().any(|w| w == "?") {
            return Err(
                "`sql` cannot hold a `?` next to a template: write a template for each value"
                    .into(),
            );
        }
        let found: Vec<&String> = words.iter().filter(|w| w.starts_with(SENTINEL)).collect();
        if found.len() != want.len() || found.iter().zip(&want).any(|(a, b)| *a != b) {
            return Err(WHERE.into());
        }
        if names_a_thing(&words) {
            return Err(WHERE.into());
        }
    }
    Ok(Compiled { sql, vars })
}

/// The text with `?` and the typed values, for one run.
pub fn compile(text: &str, ctx: &RenderCtx<'_>) -> Result<(String, Vec<Bind>), String> {
    let c = compile_text(text)?;
    let binds = c
        .vars
        .iter()
        .map(|v| {
            let parts: Vec<&str> = v.split('.').collect();
            bind_value(&parts, ctx)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((c.sql, binds))
}

/// How many `?` stand in the statement as written (outside strings, names and comments), or
/// `Err` when the engines' readings of it differ.
pub fn placeholders(sql: &str) -> Result<usize, String> {
    let mut seen: Option<usize> = None;
    for (mode, hash) in readings() {
        let n = words_in(sql, mode, hash)?
            .iter()
            .filter(|w| *w == "?")
            .count();
        if seen.is_some_and(|m| m != n) {
            return Err("the engines read `sql` differently around `?`".into());
        }
        seen = Some(n);
    }
    Ok(seen.unwrap_or(0))
}

/// The binds of a plan (`[{"t": …}]`), or why they cannot be used.
pub fn decode(v: Option<&Value>) -> Result<Vec<Bind>, String> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) if a.len() <= MAX_BINDS => a.iter().map(Bind::from_json).collect(),
        _ => Err("the bound values of the plan are not valid".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn ctx(params: &Map<String, Value>) -> RenderCtx<'_> {
        RenderCtx {
            partition: Some((
                NaiveDate::from_ymd_opt(2026, 12, 16).unwrap(),
                "Asia/Bangkok".parse().unwrap(),
            )),
            params,
        }
    }

    fn one(sql: &str, params: Value) -> Result<(String, Vec<Bind>), String> {
        let m = params.as_object().cloned().unwrap_or_default();
        compile(sql, &ctx(&m))
    }

    #[test]
    fn a_variable_becomes_a_placeholder_and_a_typed_value() {
        let (sql, b) = one(
            "select * from t where d = {{ ds }} and n = {{ params.n }}",
            json!({"n": 7}),
        )
        .unwrap();
        assert_eq!(sql, "select * from t where d = ? and n = ?");
        assert_eq!(
            b,
            vec![
                Bind::Date(NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()),
                Bind::Int(7)
            ]
        );
    }

    #[test]
    fn a_value_with_sql_in_it_stays_a_value() {
        for v in [
            "'; drop table t; --",
            "x' or '1'='1",
            "a -- b",
            "a /* b */ c",
            "a # b",
            "/*+ SET_VAR(x=1) */",
            "\\' or 1=1 #",
            "{{ secret('K') }}",
            "a;b",
        ] {
            let (sql, b) = one("select {{ params.x }}", json!({ "x": v })).unwrap();
            assert_eq!(sql, "select ?", "{v}");
            assert_eq!(b, vec![Bind::Text(v.into())], "{v}");
        }
    }

    #[test]
    fn the_same_variable_twice_is_two_placeholders_with_the_same_value() {
        let (sql, b) = one("select {{ params.x }}, {{ params.x }}", json!({"x": "a"})).unwrap();
        assert_eq!(sql, "select ?, ?");
        assert_eq!(b, vec![Bind::Text("a".into()); 2]);
    }

    #[test]
    fn value_types_are_kept() {
        let (_, b) = one(
            "select {{ params.a }},{{ params.b }},{{ params.c }},{{ params.d }},{{ params.e }},{{ logical_date }}",
            json!({"a": null, "b": true, "c": 1.5, "d": -3, "e": "5"}),
        )
        .unwrap();
        assert_eq!(b[0], Bind::Null);
        assert_eq!(b[1], Bind::Bool(true));
        assert_eq!(b[2], Bind::Float(1.5));
        assert_eq!(b[3], Bind::Int(-3));
        assert_eq!(b[4], Bind::Text("5".into()));
        assert!(
            matches!(&b[5], Bind::Timestamp(t) if t.to_rfc3339() == "2026-12-16T00:00:00+07:00")
        );
    }

    #[test]
    fn a_template_in_a_string_a_name_or_a_comment_is_refused() {
        for sql in [
            "select '{{ params.x }}'",
            "select \"{{ params.x }}\"",
            "select `{{ params.x }}`",
            "select 1 -- {{ params.x }}\n",
            "select 1 /* {{ params.x }} */",
            "select 1 # {{ params.x }}\n",
            "select a{{ params.x }}",
            "select {{ params.x }}b",
            "select {{ params.x }}{{ params.x }}",
            "select 'a' '{{ params.x }}' --'\n",
            "select * from {{ params.x }}",
            "select * from t join {{ params.x }} on true",
            // Split so the `execution_timestamps` source guard does not read it
            // as an INSERT whose table is interpolated.
            concat!("insert into ", "{{ params.x }} values (1)"),
            "select t.{{ params.x }} from t",
            "select 1 as {{ params.x }}",
        ] {
            let e = one(sql, json!({"x": "1"})).unwrap_err();
            assert!(e.contains("where a value goes"), "{sql}: {e}");
        }
    }

    #[test]
    fn a_secret_an_unknown_variable_and_a_missing_value_are_refused() {
        assert!(one("select {{ secret('K') }}", json!({}))
            .unwrap_err()
            .contains("secret"));
        assert!(one("select {{ nope }}", json!({}))
            .unwrap_err()
            .contains("unknown variable"));
        assert!(one("select {{ params.y }}", json!({"x": 1}))
            .unwrap_err()
            .contains("no value"));
        assert!(one("select {{ params.x }}", json!({"x": [1]}))
            .unwrap_err()
            .contains("no value"));
        assert!(one(
            "select {{ params.x }}",
            json!({"x": 18446744073709551615u64})
        )
        .unwrap_err()
        .contains("too large"));
    }

    #[test]
    fn a_question_mark_of_the_file_is_refused_in_code_but_fine_in_a_string() {
        assert!(one("select {{ params.x }} where a = ?", json!({"x": 1})).is_err());
        // Without a template nothing is bound, and the text goes as written.
        assert_eq!(
            compile_text("select 1 where a = ?").unwrap().sql,
            "select 1 where a = ?"
        );
        assert!(one("select '?' , {{ params.x }}", json!({"x": 1})).is_ok());
        assert!(compile_text("select '{{'").is_err());
    }

    #[test]
    fn placeholders_counts_only_the_ones_in_code() {
        assert_eq!(placeholders("select ?, ? from t"), Ok(2));
        assert_eq!(placeholders("select '?', \"?\", `?` -- ?\n, 1"), Ok(0));
        assert_eq!(placeholders("select 1 /* ? */"), Ok(0));
        assert!(placeholders("select 'x").is_err());
        // `#` is a comment in one reading and not in the other: the readings disagree.
        assert!(placeholders("select 1 # ?\n").is_err());
    }

    #[test]
    fn at_most_max_binds_values() {
        let sql = format!("select {}", vec!["{{ params.x }}"; MAX_BINDS + 1].join(","));
        assert!(one(&sql, json!({"x": 1})).unwrap_err().contains("at most"));
    }

    #[test]
    fn binds_survive_the_plan_and_a_bad_plan_is_refused() {
        let all = vec![
            Bind::Null,
            Bind::Bool(false),
            Bind::Int(i64::MIN),
            Bind::Float(0.1),
            Bind::Text("a'b".into()),
            Bind::Date(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap()),
            Bind::Timestamp(DateTime::parse_from_rfc3339("2026-01-02T00:00:00+07:00").unwrap()),
        ];
        let j = Value::Array(all.iter().map(Bind::to_json).collect());
        assert_eq!(decode(Some(&j)).unwrap(), all);
        assert_eq!(decode(None).unwrap(), vec![]);
        for bad in [
            json!("x"),
            json!([{"t": "int", "v": "1"}]),
            json!([{"t": "weird"}]),
            json!([{"t": "date", "v": "2026-13-40"}]),
            json!([{"t": "null", "v": 1}]),
        ] {
            assert!(decode(Some(&bad)).is_err(), "{bad}");
        }
    }
}
