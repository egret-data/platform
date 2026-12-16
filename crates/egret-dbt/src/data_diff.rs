//! P4.5 data diff in CI: how a model's table in the baseline environment compares with the one
//! the CI build made in the `ci_*` schema, counted by the engine (never a row value leaves it).
//!
//! Two halves. The first runs in the CI runner ([`compute`]): one handful of `SELECT count`
//! style statements per model, as the environment's run-as account, which sees everything raw.
//! The second runs per request ([`redact`]): the stored counts are cut down to what the caller
//! may see of the published name (a masked column answers `null`, a model with a row filter only
//! its row counts and schema). The stored artifact therefore holds raw counts and is only ever
//! read through that second half.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use egret_dbt_api::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::engine::Adapter;
use crate::engine_sql::{engine_says_missing, EngineSql};

/// The SQL the engine understands. dbt Studio runs on Trino today; the StarRocks spelling is here
/// so the same counts can be asked of it (and so a mask test proves the redaction does not depend
/// on the engine that produced the numbers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Trino,
    /// Chosen from the project's engine kind (`query.databases.engine`).
    StarRocks,
}

impl Dialect {
    /// The dialect of a connection's engine (`query.databases.engine`); `None` for an engine
    /// the data diff has no SQL for.
    pub fn from_engine(kind: &str) -> Option<Self> {
        match kind {
            "trino" => Some(Dialect::Trino),
            "starrocks" => Some(Dialect::StarRocks),
            _ => None,
        }
    }

    /// The dialect the CI runner can actually run against the project's engine, or why not.
    /// Trino and StarRocks each have an executor (`AdaptiveEngineSql` picks it from the same
    /// engine kind); any other engine is refused here, before any statement is sent.
    pub fn runnable(kind: &str) -> Result<Self, &'static str> {
        Self::from_engine(kind).ok_or("the engine of this project has no data diff")
    }
}

/// What the published name of a model is: the table the caller's policy is checked against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub catalog: String,
    pub schema: String,
    pub table: String,
}

/// What `data_diff.json` holds: the result, and where each model lives in the baseline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stored {
    pub diff: DbtDataDiff,
    pub targets: BTreeMap<String, Target>,
}

/// A name egret may put between quotes in a statement.
pub fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

const RESERVED: &[&str] = &[
    "select",
    "from",
    "join",
    "union",
    "intersect",
    "except",
    "exists",
    "with",
    "any",
    "all",
    "some",
    "over",
    "order",
    "group",
    "having",
    "limit",
    "offset",
    "table",
    "values",
    "where",
    "insert",
    "update",
    "delete",
    "drop",
    "unnest",
    "lateral",
    "case",
    "when",
    "then",
    "else",
    "end",
    "in",
];
const WORDS: &[&str] = &[
    "and",
    "or",
    "not",
    "is",
    "null",
    "like",
    "between",
    "true",
    "false",
    "current_date",
    "current_timestamp",
    "interval",
    "date",
    "timestamp",
    "day",
    "days",
    "week",
    "month",
    "year",
    "hour",
    "minute",
    "second",
];
const FUNCTIONS: &[&str] = &[
    "coalesce",
    "lower",
    "upper",
    "abs",
    "length",
    "date_trunc",
    "date_add",
    "year",
    "month",
    "day",
];

/// Reads a `meta.egret.diff.filter`. It ends up inside a `WHERE` that runs as the run-as account,
/// so it must be one boolean expression over the model's own columns: literals, comparisons,
/// `AND`/`OR`/`NOT`, `LIKE`, `BETWEEN`, `IS NULL`, `interval` arithmetic and a few scalar
/// functions. A subquery, a table, a quoted name or a comment is refused. Returns the columns the
/// expression reads (lower-cased), or `None` when it is refused. With `known`, every name must be
/// one of those columns; without, any plain name that is not a keyword counts as a column.
pub fn filter_columns(f: &str, known: Option<&HashSet<String>>) -> Option<Vec<String>> {
    let f = f.trim();
    if f.is_empty()
        || f.len() > 500
        || f.contains(';')
        || f.contains("--")
        || f.contains("/*")
        || f.contains('\\')
        || f.contains('#')
    {
        return None;
    }
    let b = f.as_bytes();
    let (mut i, mut depth, mut cols) = (0usize, 0i32, Vec::<String>::new());
    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'\'' => {
                // A string literal; `''` is a quote inside it.
                i += 1;
                loop {
                    match b.get(i) {
                        None => return None,
                        Some(b'\'') if b.get(i + 1) == Some(&b'\'') => i += 2,
                        Some(b'\'') => {
                            i += 1;
                            break;
                        }
                        Some(0) => return None,
                        Some(_) => i += 1,
                    }
                }
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
                i += 1;
            }
            b'=' | b'<' | b'>' | b'!' | b'+' | b'-' | b'*' | b'/' | b'%' | b',' => i += 1,
            b'0'..=b'9' | b'.' => {
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                    i += 1;
                }
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let st = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let w = f[st..i].to_ascii_lowercase();
                let call = f[i..].trim_start().starts_with('(');
                if RESERVED.contains(&w.as_str()) {
                    return None;
                }
                if call {
                    if !FUNCTIONS.contains(&w.as_str()) {
                        return None;
                    }
                } else if known.is_some_and(|k| k.contains(&w)) {
                    cols.push(w);
                } else if WORDS.contains(&w.as_str()) {
                } else if known.is_none() {
                    cols.push(w);
                } else {
                    return None;
                }
            }
            // A quoted name, a backtick, a dot path, `|`, `&`, `\\`, a NUL: not an expression of ours.
            _ => return None,
        }
    }
    (depth == 0).then_some(cols)
}

/// `meta.egret.diff.filter` is acceptable as written (the columns are checked once known).
pub fn safe_filter(f: &str) -> bool {
    filter_columns(f, None).is_some()
}

impl Dialect {
    fn q(self, ident: &str) -> String {
        match self {
            Dialect::Trino => format!("\"{}\"", ident.replace('"', "\"\"")),
            Dialect::StarRocks => format!("`{}`", ident.replace('`', "``")),
        }
    }

    /// `<catalog>.<schema>.<table>`, each part quoted the way the engine wants.
    pub fn table(self, catalog: &str, schema: &str, table: &str) -> String {
        format!("{}.{}.{}", self.q(catalog), self.q(schema), self.q(table))
    }

    /// `a` differs from `b`, `NULL`s compared as values.
    fn distinct(self, a: &str, b: &str) -> String {
        match self {
            Dialect::Trino => format!("{a} IS DISTINCT FROM {b}"),
            Dialect::StarRocks => format!("NOT ({a} <=> {b})"),
        }
    }

    pub fn columns_sql(self, catalog: &str, schema: &str, table: &str) -> String {
        let from = match self {
            Dialect::Trino => format!("{}.information_schema.columns", self.q(catalog)),
            Dialect::StarRocks => "information_schema.columns".to_string(),
        };
        format!(
            "SELECT column_name, data_type FROM {from} WHERE table_schema = '{schema}' \
             AND table_name = '{table}' ORDER BY ordinal_position"
        )
    }
}

fn where_of(filter: Option<&str>) -> String {
    filter.map(|f| format!(" WHERE ({f})")).unwrap_or_default()
}

pub fn count_sql(d: Dialect, table: &str, filter: Option<&str>) -> String {
    let _ = d;
    format!("SELECT count(*) FROM {table}{}", where_of(filter))
}

/// How many key values appear more than once.
pub fn duplicate_sql(d: Dialect, table: &str, pk: &[String], filter: Option<&str>) -> String {
    let keys = pk.iter().map(|k| d.q(k)).collect::<Vec<_>>().join(", ");
    format!(
        "SELECT count(*) FROM (SELECT {keys} FROM {table}{} GROUP BY {keys} HAVING count(*) > 1) d",
        where_of(filter)
    )
}

/// One scan: added, removed, changed, unchanged keys, then for each of `cols` the number of
/// matched rows whose value differs. `before` is `b`, `after` is `a`.
pub fn key_diff_sql(
    d: Dialect,
    before: &str,
    after: &str,
    pk: &[String],
    cols: &[String],
    filter: Option<&str>,
) -> String {
    let w = where_of(filter);
    let on = pk
        .iter()
        .map(|k| format!("b.{0} = a.{0}", d.q(k)))
        .collect::<Vec<_>>()
        .join(" AND ");
    let k0 = d.q(&pk[0]);
    let matched = format!("a.{k0} IS NOT NULL AND b.{k0} IS NOT NULL");
    let diffs: Vec<String> = cols
        .iter()
        .map(|c| d.distinct(&format!("a.{}", d.q(c)), &format!("b.{}", d.q(c))))
        .collect();
    let any = if diffs.is_empty() {
        "1 = 0".to_string()
    } else {
        diffs
            .iter()
            .map(|x| format!("({x})"))
            .collect::<Vec<_>>()
            .join(" OR ")
    };
    let mut sel = vec![
        format!("sum(CASE WHEN b.{k0} IS NULL THEN 1 ELSE 0 END)"),
        format!("sum(CASE WHEN a.{k0} IS NULL THEN 1 ELSE 0 END)"),
        format!("sum(CASE WHEN {matched} AND ({any}) THEN 1 ELSE 0 END)"),
        format!("sum(CASE WHEN {matched} AND NOT ({any}) THEN 1 ELSE 0 END)"),
    ];
    for x in &diffs {
        sel.push(format!(
            "sum(CASE WHEN {matched} AND ({x}) THEN 1 ELSE 0 END)"
        ));
    }
    format!(
        "SELECT {} FROM (SELECT * FROM {before}{w}) b FULL OUTER JOIN (SELECT * FROM {after}{w}) a ON {on}",
        sel.join(", ")
    )
}

fn num(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// Complex types are not compared column by column (no portable `IS DISTINCT FROM`).
fn complex(t: &str) -> bool {
    let t = t.trim().to_lowercase();
    ["array", "map", "row", "json", "struct", "variant"]
        .iter()
        .any(|p| t.starts_with(p))
}

/// A column the key diff cannot compare with this engine's own operator. Trino has no portable
/// operator for complex types. StarRocks compares arrays, maps, structs and JSON with `<=>`; only
/// BITMAP, HLL and PERCENTILE (aggregate states) fail (checked on 4.1.6).
fn uncomparable(d: Dialect, t: &str) -> bool {
    match d {
        Dialect::Trino => complex(t),
        Dialect::StarRocks => {
            let t = t.trim().to_lowercase();
            ["bitmap", "hll", "percentile"]
                .iter()
                .any(|p| t.starts_with(p))
        }
    }
}

// ── Inputs ──────────────────────────────────────────────────────────────────

/// Everything [`compute`] needs besides the engine.
pub struct Input<'a> {
    pub dialect: Dialect,
    pub workspace: Uuid,
    pub database: Uuid,
    pub catalog: &'a str,
    pub ci_schema: &'a str,
    pub run_as: &'a str,
    pub policy: &'a DbtDataDiffPolicy,
    /// `manifest.json` of the CI build (the head) and of the baseline release.
    pub head: &'a Value,
    pub base: &'a Value,
    /// `unique_id`s the CI build built successfully.
    pub built: &'a [String],
}

#[derive(Debug, Default)]
pub struct Computed {
    pub models: Vec<DbtDataDiffModel>,
    pub targets: BTreeMap<String, Target>,
}

fn node<'a>(m: &'a Value, id: &str) -> Option<&'a Value> {
    m.get("nodes").and_then(|n| n.get(id))
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// `config.meta.egret.diff` (dbt copies `meta` into `config`; older manifests keep it on the node).
fn diff_meta(n: &Value) -> Option<&Value> {
    n.pointer("/config/meta/egret/diff")
        .or_else(|| n.pointer("/meta/egret/diff"))
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(x) => vec![x.clone()],
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect(),
        _ => vec![],
    }
}

fn primary_key(n: &Value) -> Vec<String> {
    if let Some(pk) = diff_meta(n).and_then(|m| m.get("primary_key")) {
        return strings(pk);
    }
    n.pointer("/config/unique_key")
        .map(strings)
        .unwrap_or_default()
}

fn empty_model(id: &str, name: &str) -> DbtDataDiffModel {
    DbtDataDiffModel {
        unique_id: id.to_string(),
        name: name.to_string(),
        result: DbtDataDiffResult::Unchanged,
        skip_reason: None,
        rows: DbtDataDiffRows {
            before: None,
            after: None,
        },
        primary_key: None,
        keys: None,
        columns_added: vec![],
        columns_removed: vec![],
        type_changes: vec![],
        columns: vec![],
        warnings: vec![],
        filter: None,
        elapsed_ms: 0,
    }
}

fn skipped(mut m: DbtDataDiffModel, why: DbtDataDiffSkipReason) -> DbtDataDiffModel {
    m.result = DbtDataDiffResult::Skipped;
    m.skip_reason = Some(why);
    m
}

/// The longest one read of a data diff may take, as on Trino.
const DIFF_READ_LIMIT: Duration = Duration::from_secs(3600);

enum Fail {
    Timeout,
    Missing,
    Other,
}

struct Eng<'a> {
    sql: &'a dyn EngineSql,
    i: &'a Input<'a>,
    deadline: Instant,
}

impl Eng<'_> {
    async fn select(&self, q: &str, max_rows: usize) -> Result<crate::Selected, Fail> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fail::Timeout);
        }
        // The engine is told the same time the caller waits, so a statement that outlives it is
        // ended on the server too.
        let left = left.min(DIFF_READ_LIMIT);
        let run = self.sql.select_within(
            self.i.workspace,
            self.i.database,
            self.i.catalog,
            self.i.ci_schema,
            self.i.run_as,
            q,
            max_rows,
            left,
        );
        match tokio::time::timeout(left, run).await {
            Err(_) => Err(Fail::Timeout),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "dbt data diff: engine read failed");
                let adapter = match self.i.dialect {
                    Dialect::Trino => Adapter::Trino,
                    Dialect::StarRocks => Adapter::StarRocks,
                };
                if engine_says_missing(adapter, &e) {
                    Err(Fail::Missing)
                } else {
                    Err(Fail::Other)
                }
            }
            Ok(Ok(v)) => Ok(v),
        }
    }

    async fn count(&self, table: &str, filter: Option<&str>) -> Result<i64, Fail> {
        let r = self
            .select(&count_sql(self.i.dialect, table, filter), 1)
            .await?;
        r.rows
            .first()
            .and_then(|r| r.first())
            .and_then(num)
            .ok_or(Fail::Other)
    }

    async fn columns(&self, schema: &str, table: &str) -> Result<Vec<(String, String)>, Fail> {
        let r = self
            .select(
                &self.i.dialect.columns_sql(self.i.catalog, schema, table),
                5000,
            )
            .await?;
        let cols: Vec<(String, String)> = r
            .rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.first()?.as_str()?.to_lowercase(),
                    r.get(1)?.as_str()?.to_lowercase(),
                ))
            })
            .collect();
        if cols.is_empty() {
            Err(Fail::Missing)
        } else {
            Ok(cols)
        }
    }
}

fn skip_for(f: &Fail, before: bool) -> DbtDataDiffSkipReason {
    match f {
        Fail::Timeout => DbtDataDiffSkipReason::TimedOut,
        Fail::Missing if before => DbtDataDiffSkipReason::NoBaselineTable,
        _ => DbtDataDiffSkipReason::Error,
    }
}

/// Compares every model the CI build built against its baseline table.
pub async fn compute(sql: &dyn EngineSql, i: &Input<'_>, deadline: Instant) -> Computed {
    let eng = Eng { sql, i, deadline };
    let mut ids: Vec<&String> = i.built.iter().filter(|x| x.starts_with("model.")).collect();
    ids.sort();
    ids.dedup();
    let mut out = Computed::default();
    for (n, id) in ids.into_iter().enumerate() {
        let Some(head) = node(i.head, id) else {
            continue;
        };
        let name = s(head, "name").unwrap_or(id).to_string();
        let base = empty_model(id, &name);
        if n >= i.policy.max_models as usize {
            out.models
                .push(skipped(base, DbtDataDiffSkipReason::TooLarge));
            continue;
        }
        let started = Instant::now();
        let (mut m, target) = one(&eng, id, head, &name).await;
        m.elapsed_ms = started.elapsed().as_millis() as i64;
        if let Some(t) = target {
            out.targets.insert(id.clone(), t);
        }
        out.models.push(m);
    }
    out
}

async fn one(
    eng: &Eng<'_>,
    id: &str,
    head: &Value,
    name: &str,
) -> (DbtDataDiffModel, Option<Target>) {
    let i = eng.i;
    let d = i.dialect;
    let mut m = empty_model(id, name);
    let meta = diff_meta(head);
    if s(head.get("config").unwrap_or(&Value::Null), "materialized") == Some("view") {
        return (skipped(m, DbtDataDiffSkipReason::View), None);
    }
    let Some(base) = node(i.base, id) else {
        return (skipped(m, DbtDataDiffSkipReason::NewModel), None);
    };
    let alias = s(head, "alias").unwrap_or(name).to_string();
    let base_alias = s(base, "alias").unwrap_or(name).to_string();
    let base_schema = s(base, "schema").unwrap_or_default().to_string();
    if ![&alias, &base_alias, &base_schema].iter().all(|x| plain(x)) {
        return (skipped(m, DbtDataDiffSkipReason::Error), None);
    }
    let target = Target {
        catalog: i.catalog.to_string(),
        schema: base_schema.clone(),
        table: base_alias.clone(),
    };
    let before = d.table(i.catalog, &base_schema, &base_alias);
    let after = d.table(i.catalog, i.ci_schema, &alias);
    let filter = meta.and_then(|x| s(x, "filter")).map(str::to_string);
    if let Some(f) = &filter {
        if !safe_filter(f) {
            return (skipped(m, DbtDataDiffSkipReason::Error), Some(target));
        }
        m.filter = Some(f.trim().to_string());
        m.warnings.push(DbtDataDiffWarning::Filtered);
    }
    let f = m.filter.clone();
    let f = f.as_deref();

    // Schema first: it also says whether the baseline table exists.
    let cb = match eng.columns(&base_schema, &base_alias).await {
        Ok(c) => c,
        Err(e) => return (skipped(m, skip_for(&e, true)), Some(target)),
    };
    let ca = match eng.columns(i.ci_schema, &alias).await {
        Ok(c) => c,
        Err(e) => return (skipped(m, skip_for(&e, false)), Some(target)),
    };
    let exclude: HashSet<String> = meta
        .and_then(|x| x.get("exclude_columns"))
        .map(strings)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.to_lowercase())
        .collect();
    let bmap: HashMap<&str, &str> = cb.iter().map(|(c, t)| (c.as_str(), t.as_str())).collect();
    let amap: HashMap<&str, &str> = ca.iter().map(|(c, t)| (c.as_str(), t.as_str())).collect();
    m.columns_added = ca
        .iter()
        .filter(|(c, _)| !bmap.contains_key(c.as_str()))
        .map(|(c, _)| c.clone())
        .collect();
    m.columns_removed = cb
        .iter()
        .filter(|(c, _)| !amap.contains_key(c.as_str()))
        .map(|(c, _)| c.clone())
        .collect();
    let mut common: Vec<(String, String)> = vec![];
    for (c, t) in &ca {
        if let Some(bt) = bmap.get(c.as_str()) {
            if bt != &t.as_str() {
                m.type_changes.push(DbtDataDiffTypeChange {
                    column: c.clone(),
                    before: bt.to_string(),
                    after: t.clone(),
                });
            }
            common.push((c.clone(), t.clone()));
        }
    }
    if !m.columns_removed.is_empty() {
        m.warnings.push(DbtDataDiffWarning::ColumnRemoved);
    }
    if !m.type_changes.is_empty() {
        m.warnings.push(DbtDataDiffWarning::TypeChanged);
    }

    if let Some(fl) = &m.filter {
        let known: HashSet<String> = common.iter().map(|(c, _)| c.to_lowercase()).collect();
        if filter_columns(fl, Some(&known)).is_none() {
            m.filter = None;
            m.warnings.retain(|w| *w != DbtDataDiffWarning::Filtered);
            return (skipped(m, DbtDataDiffSkipReason::Error), Some(target));
        }
    }

    // Size next: a table over the limit is not scanned unless a filter narrows it.
    let (rb, ra) = (eng.count(&before, f).await, eng.count(&after, f).await);
    let (rb, ra) = match (rb, ra) {
        (Ok(b), Ok(a)) => (b, a),
        (Err(e), _) => return (skipped(m, skip_for(&e, true)), Some(target)),
        (_, Err(e)) => return (skipped(m, skip_for(&e, false)), Some(target)),
    };
    m.rows = DbtDataDiffRows {
        before: Some(rb),
        after: Some(ra),
    };
    if f.is_none() && (rb > i.policy.max_rows || ra > i.policy.max_rows) {
        return (skipped(m, DbtDataDiffSkipReason::TooLarge), Some(target));
    }
    if ra < rb {
        m.warnings.push(DbtDataDiffWarning::RowsRemoved);
    }

    // Keys, when the model declares them and both tables have them.
    let pk: Vec<String> = primary_key(head)
        .into_iter()
        .map(|k| k.to_lowercase())
        .collect();
    let usable_pk = !pk.is_empty()
        && pk
            .iter()
            .all(|k| plain(k) && bmap.contains_key(k.as_str()) && amap.contains_key(k.as_str()));
    // A key the engine cannot compare cannot join: the model is skipped, not diffed by count only.
    if usable_pk
        && d == Dialect::StarRocks
        && pk.iter().any(|k| {
            [&amap, &bmap]
                .iter()
                .any(|m| m.get(k.as_str()).is_some_and(|t| uncomparable(d, t)))
        })
    {
        tracing::warn!(model = %m.unique_id, "the key column has a type the diff cannot compare");
        return (skipped(m, DbtDataDiffSkipReason::Error), Some(target));
    }
    let mut changed = rb != ra
        || !m.columns_added.is_empty()
        || !m.columns_removed.is_empty()
        || !m.type_changes.is_empty();
    if usable_pk {
        m.primary_key = Some(pk.clone());
        let cols: Vec<String> = common
            .iter()
            .filter(|(c, t)| {
                !pk.contains(c) && !exclude.contains(c) && plain(c) && !uncomparable(d, t)
            })
            .map(|(c, _)| c.clone())
            .collect();
        let dup = eng
            .select(&duplicate_sql(d, &after, &pk, f), 1)
            .await
            .map(|r| {
                r.rows
                    .first()
                    .and_then(|r| r.first())
                    .and_then(num)
                    .unwrap_or(0)
            });
        let diff = eng
            .select(&key_diff_sql(d, &before, &after, &pk, &cols, f), 1)
            .await;
        match (dup, diff) {
            (Ok(dup), Ok(r)) => {
                let row = r.rows.first().cloned().unwrap_or_default();
                let g = |k: usize| row.get(k).and_then(num).unwrap_or(0);
                let keys = DbtDataDiffKeys {
                    added: g(0),
                    removed: g(1),
                    changed: g(2),
                    unchanged: g(3),
                    duplicate_after: dup,
                };
                changed |= keys.added > 0 || keys.removed > 0 || keys.changed > 0;
                if keys.duplicate_after > 0 {
                    m.warnings.push(DbtDataDiffWarning::DuplicateKeys);
                }
                m.columns = common
                    .iter()
                    .filter(|(c, _)| !pk.contains(c))
                    .map(|(c, _)| {
                        let at = cols.iter().position(|x| x == c);
                        let n = at.map(|p| g(4 + p));
                        DbtDataDiffColumn {
                            name: c.clone(),
                            changed_rows: n,
                            changed_pct: n.map(|n| {
                                let all = (keys.changed + keys.unchanged).max(1);
                                (n as f64) * 100.0 / (all as f64)
                            }),
                            masked: false,
                        }
                    })
                    .collect();
                m.keys = Some(keys);
            }
            (Err(e), _) | (_, Err(e)) => {
                return (skipped(m, skip_for(&e, false)), Some(target));
            }
        }
    } else {
        m.columns = common
            .iter()
            .map(|(c, _)| DbtDataDiffColumn {
                name: c.clone(),
                changed_rows: None,
                changed_pct: None,
                masked: false,
            })
            .collect();
    }
    m.result = if changed {
        DbtDataDiffResult::Changed
    } else {
        DbtDataDiffResult::Unchanged
    };
    (m, Some(target))
}

// ── Per caller ──────────────────────────────────────────────────────────────

/// What a caller may see of one model's published name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// Everything, except these columns (a mask applies to them).
    Open { masked: HashSet<String> },
    /// A row filter applies to the model: only row counts and schema.
    Filtered,
    /// No read on the table (or the caller is unknown): no counts at all.
    Denied,
}

/// Cuts one model down to what `access` allows. Idempotent.
pub fn redact(m: &mut DbtDataDiffModel, access: &Access) {
    cut(m, access);
    // When nothing is left to compare, "unchanged" would be a claim the caller cannot check:
    // say the values cannot be compared. A change that shows (other row counts, a schema
    // change, a key that came or went) still stands.
    let visible_change = m.rows.before != m.rows.after
        || !m.columns_added.is_empty()
        || !m.columns_removed.is_empty()
        || !m.type_changes.is_empty()
        || m.keys
            .as_ref()
            .is_some_and(|k| k.added > 0 || k.removed > 0 || k.changed > 0);
    if m.result != DbtDataDiffResult::Skipped
        && !m.columns.is_empty()
        && m.columns.iter().all(|c| c.masked)
        && !visible_change
    {
        m.result = DbtDataDiffResult::Skipped;
        m.skip_reason = Some(DbtDataDiffSkipReason::Masked);
    }
}

fn cut(m: &mut DbtDataDiffModel, access: &Access) {
    let hide = |c: &mut DbtDataDiffColumn| {
        c.changed_rows = None;
        c.changed_pct = None;
        c.masked = true;
    };
    match access {
        Access::Open { masked }
            if m.filter.as_deref().is_some_and(|f| {
                filter_columns(f, None).is_none_or(|cols| {
                    cols.iter()
                        .any(|c| masked.iter().any(|x| x.eq_ignore_ascii_case(c)))
                })
            }) =>
        {
            // The filter reads a column this caller may not read (or is not one we can read):
            // even its row counts would tell something about it.
            cut(m, &Access::Filtered);
            m.rows = DbtDataDiffRows {
                before: None,
                after: None,
            };
        }
        Access::Open { masked } => {
            for c in m.columns.iter_mut().filter(|c| masked.contains(&c.name)) {
                hide(c);
            }
            // Counts of a key a caller may not read tell what the key set did: not for them.
            if m.primary_key
                .as_ref()
                .is_some_and(|pk| pk.iter().any(|k| masked.contains(k)))
            {
                m.keys = None;
            }
        }
        Access::Filtered => {
            m.keys = None;
            m.columns.iter_mut().for_each(hide);
            if !m.warnings.contains(&DbtDataDiffWarning::Filtered) {
                m.warnings.push(DbtDataDiffWarning::Filtered);
            }
        }
        Access::Denied => {
            m.keys = None;
            m.rows = DbtDataDiffRows {
                before: None,
                after: None,
            };
            m.columns.iter_mut().for_each(hide);
            m.columns_added.clear();
            m.columns_removed.clear();
            m.type_changes.clear();
            m.primary_key = None;
            if !m.warnings.contains(&DbtDataDiffWarning::Filtered) {
                m.warnings.push(DbtDataDiffWarning::Filtered);
            }
        }
    }
}

/// The counts the `data-diff` check carries (and `data_diff_summary` of the plan reads).
pub fn counts(models: &[DbtDataDiffModel]) -> (i32, i32, i32) {
    let skipped = models
        .iter()
        .filter(|m| m.result == DbtDataDiffResult::Skipped)
        .count() as i32;
    let changed = models
        .iter()
        .filter(|m| m.result == DbtDataDiffResult::Changed)
        .count() as i32;
    (models.len() as i32 - skipped, changed, skipped)
}

// ── The endpoint ────────────────────────────────────────────────────────────

use egret_core::http::ApiError;
use egret_core::WorkspaceContext;

use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::Auth(egret_core::Error::Internal(anyhow::anyhow!(e.to_string())))
}

pub fn check_status(s: &str) -> DbtCheckStatus {
    match s {
        "queued" => DbtCheckStatus::Queued,
        "running" => DbtCheckStatus::Running,
        "passed" => DbtCheckStatus::Passed,
        "failed" => DbtCheckStatus::Failed,
        "skipped" => DbtCheckStatus::Skipped,
        "cancelled" => DbtCheckStatus::Cancelled,
        _ => DbtCheckStatus::Errored,
    }
}

/// `GET .../change-requests/{n}/data-diff?run=`: the stored counts of the `data-diff` check of the
/// latest CI run on the head (or of `run`, which must belong to this change request), cut down to
/// what the caller may see of each model's published name. A project or change request of another
/// workspace is a 404 before anything is read.
pub async fn read(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
    run: Option<Uuid>,
) -> DbtResult<DbtDataDiff> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let cr = st
        .changes
        .get_cr(ws, project, n)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))?;
    let row: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT r.id, r.head_sha, c.status FROM dbt.ci_runs r \
           JOIN dbt.ci_checks c ON c.run_id = r.id AND c.name = 'data-diff' \
          WHERE r.cr_id = $1 AND r.project_id = $2 \
            AND (($3::uuid IS NOT NULL AND r.id = $3) OR ($3::uuid IS NULL AND r.head_sha = $4)) \
          ORDER BY r.queued_at DESC LIMIT 1",
    )
    .bind(cr.id)
    .bind(project)
    .bind(run)
    .bind(&cr.head_sha)
    .fetch_optional(st.ci.pool())
    .await
    .map_err(internal)?;
    let Some((run_id, head_sha, status)) = row else {
        return Err(ApiError::Domain(DbtHttpError::DataDiffNotFound));
    };
    if matches!(status.as_str(), "queued" | "running") {
        return Err(ApiError::Domain(DbtHttpError::DataDiffRunning));
    }
    let bytes: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT content FROM dbt.ci_artifacts WHERE run_id = $1 AND name = 'data_diff.json'",
    )
    .bind(run_id)
    .fetch_optional(st.ci.pool())
    .await
    .map_err(internal)?;
    let Some(stored) = bytes.and_then(|b| serde_json::from_slice::<Stored>(&b).ok()) else {
        // Off, no baseline, or the check errored: no counts, and the status says why none.
        return Ok(DbtDataDiff {
            ci_run_id: run_id,
            head_sha,
            status: check_status(&status),
            baseline: None,
            compared: 0,
            changed: 0,
            skipped: 0,
            models: vec![],
        });
    };
    redact_stored(st, ctx, stored, run_id).await
}

/// The stored counts of a run cut down to what the caller may see, totals included.
async fn redact_stored(
    st: &DbtState,
    ctx: &WorkspaceContext,
    stored: Stored,
    run_id: Uuid,
) -> DbtResult<DbtDataDiff> {
    let mut out = stored.diff;
    out.ci_run_id = run_id;
    for m in &mut out.models {
        let Some(t) = stored.targets.get(&m.unique_id) else {
            continue;
        };
        // The key is not one of `columns` (it is what rows are matched on), but a mask on it
        // still decides whether the caller may see what the key set did.
        let cols: Vec<String> = m
            .columns
            .iter()
            .map(|c| c.name.clone())
            .chain(m.primary_key.iter().flatten().cloned())
            .collect();
        let view =
            crate::preview::CallerView::load(st, ctx, &t.catalog, &t.schema, &t.table).await?;
        // An unknown caller or catalog reads nothing.
        let access = view.map(|v| v.access(&cols)).unwrap_or(Access::Denied);
        redact(m, &access);
    }
    // The totals are the caller's: a model whose values this caller cannot compare is skipped
    // for them, not "unchanged".
    (out.compared, out.changed, out.skipped) = counts(&out.models);
    Ok(out)
}

/// The `data_diff_summary` block of the plan: the latest run on the head whose check ran. `None`
/// when the check is off, skipped or not finished (the merge box then shows nothing).
pub async fn summary(
    st: &DbtState,
    ctx: &WorkspaceContext,
    cr: Uuid,
    head: &str,
) -> DbtResult<Option<DbtDataDiffSummary>> {
    let row: Option<(Uuid, String, Option<Value>)> = sqlx::query_as(
        "SELECT r.id, c.status, c.counts FROM dbt.ci_runs r \
           JOIN dbt.ci_checks c ON c.run_id = r.id AND c.name = 'data-diff' \
          WHERE r.cr_id = $1 AND r.head_sha = $2 AND c.status IN ('passed','errored') \
          ORDER BY r.queued_at DESC LIMIT 1",
    )
    .bind(cr)
    .bind(head)
    .fetch_optional(st.ci.pool())
    .await
    .map_err(internal)?;
    let Some((id, status, c)) = row else {
        return Ok(None);
    };
    let g = |k: &str| {
        c.as_ref()
            .and_then(|c| c.get(k))
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32
    };
    let (compared, changed, skipped) = match caller_counts(st, ctx, id).await? {
        Some(t) => t,
        None => (g("compared"), g("changed"), g("skipped")),
    };
    Ok(Some(DbtDataDiffSummary {
        ci_run_id: id,
        status: check_status(&status),
        compared,
        changed,
        skipped,
    }))
}

/// The totals of one run as this caller sees them (a model they cannot compare is skipped for
/// them); `None` when the run stored no counts.
pub async fn caller_counts(
    st: &DbtState,
    ctx: &WorkspaceContext,
    run_id: Uuid,
) -> DbtResult<Option<(i32, i32, i32)>> {
    let bytes: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT content FROM dbt.ci_artifacts WHERE run_id = $1 AND name = 'data_diff.json'",
    )
    .bind(run_id)
    .fetch_optional(st.ci.pool())
    .await
    .map_err(internal)?;
    let Some(stored) = bytes.and_then(|b| serde_json::from_slice::<Stored>(&b).ok()) else {
        return Ok(None);
    };
    let d = redact_stored(st, ctx, stored, run_id).await?;
    Ok(Some((d.compared, d.changed, d.skipped)))
}

/// The text of the `data-diff` check line, from the totals.
pub fn check_line(compared: i32, changed: i32, skipped: i32) -> String {
    format!("{compared} compared, {changed} changed, {skipped} skipped")
}

/// Puts the caller's own totals into the `data-diff` check of a run (the stored line was written
/// by the CI runner, who sees every column).
pub async fn fit_check(
    st: &DbtState,
    ctx: &WorkspaceContext,
    run_id: Uuid,
    checks: &mut [DbtCiCheckDto],
) -> DbtResult<()> {
    let Some(c) = checks
        .iter_mut()
        .find(|c| c.name == "data-diff" && c.summary.is_some())
    else {
        return Ok(());
    };
    if let Some((a, b, d)) = caller_counts(st, ctx, run_id).await? {
        c.summary = Some(check_line(a, b, d));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    #[test]
    fn a_filter_reads_only_columns_of_the_model() {
        let known: HashSet<String> = ["dt", "email", "amount"].map(String::from).into();
        let ok = |f: &str| filter_columns(f, Some(&known));
        assert_eq!(
            ok("dt >= current_date - interval '3' day"),
            Some(vec!["dt".into()])
        );
        assert_eq!(
            ok("EMAIL LIKE 'a%' AND amount > 3"),
            Some(vec!["email".into(), "amount".into()])
        );
        assert_eq!(ok("lower(email) = 'x'"), Some(vec!["email".into()]));
        // The attack cases: another table, a subquery, a mask read through a subquery, a quoted
        // name, a schema path, a function that is not ours.
        for bad in [
            "amount IN (SELECT 1)",
            "exists (select 1 from secrets.users where email like 'a%')",
            "amount > (select count(*) from other)",
            "\"other\".\"t\" = 1",
            "other.t = 1",
            "other_col = 1",
            "pg_sleep(10) = 1",
            "amount = 1 union select 1",
            "`email` = 1",
            "amount > 1)",
            "(amount > 1",
            "'unterminated",
        ] {
            assert!(ok(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_filter_on_a_masked_column_hides_every_count() {
        let mut m = model();
        m.filter = Some("email LIKE 'a%'".into());
        redact(
            &mut m,
            &Access::Open {
                masked: ["email".to_string()].into(),
            },
        );
        assert!(m.rows.before.is_none() && m.rows.after.is_none() && m.keys.is_none());
        assert!(m
            .columns
            .iter()
            .all(|c| c.masked && c.changed_rows.is_none()));
        // A filter on a column the caller may read keeps the counts.
        let mut m = model();
        m.filter = Some("amount > 1".into());
        redact(
            &mut m,
            &Access::Open {
                masked: ["email".to_string()].into(),
            },
        );
        assert!(m.rows.before.is_some() && m.keys.is_some());
    }

    #[test]
    fn a_filter_is_one_expression() {
        assert!(safe_filter("dt >= current_date - interval '3' day"));
        assert!(!safe_filter("1=1; drop table x"));
        assert!(!safe_filter("x -- y"));
        assert!(!safe_filter("x /* y */"));
        assert!(!safe_filter("   "));
    }

    #[test]
    fn a_filter_refuses_backslash_and_hash_everywhere() {
        let known: HashSet<String> = ["name", "id", "email", "load_date", "set_id"]
            .map(String::from)
            .into();
        let ok = |f: &str| filter_columns(f, Some(&known));
        // StarRocks reads `\'` as an escaped quote, so the allowlist must refuse every `\` byte
        // and every `#`, even inside a string literal.
        for bad in [
            r"name = 'a\' or id = 2 or name = ' or exists(select 1 from d.t) # ' or name = 'x'",
            r"name = 'a\\' or id = 2",
            r"name LIKE '%\_%'",
            r"name = 'x' # or id = 1",
            r"# comment",
            r"name = 'hash#inside'",
        ] {
            assert!(ok(bad).is_none(), "{bad}");
            assert!(!safe_filter(bad), "{bad}");
        }
        // Ordinary filters and names that only contain a denied word stay allowed.
        assert_eq!(ok("name = 'set'"), Some(vec!["name".into()]));
        assert_eq!(
            ok("load_date >= set_id"),
            Some(vec!["load_date".into(), "set_id".into()])
        );
        assert_eq!(ok("email LIKE 'a%'"), Some(vec!["email".into()]));
    }

    #[test]
    fn the_dialect_follows_the_engine_of_the_connection() {
        assert_eq!(Dialect::from_engine("trino"), Some(Dialect::Trino));
        assert_eq!(Dialect::from_engine("starrocks"), Some(Dialect::StarRocks));
        assert_eq!(Dialect::from_engine("postgres"), None);
        // A StarRocks catalog gets StarRocks SQL, not Trino's.
        let d = Dialect::from_engine("starrocks").unwrap();
        let pk = vec!["id".to_string()];
        let cols = vec!["amount".to_string()];
        let sql = key_diff_sql(d, "`c`.`s`.`b`", "`c`.`ci_x`.`a`", &pk, &cols, None);
        assert!(
            sql.contains("<=>") && !sql.contains("IS DISTINCT FROM"),
            "{sql}"
        );
    }

    #[test]
    fn only_trino_and_starrocks_projects_can_run_a_data_diff() {
        assert_eq!(Dialect::runnable("trino"), Ok(Dialect::Trino));
        assert_eq!(Dialect::runnable("starrocks"), Ok(Dialect::StarRocks));
        assert_eq!(
            Dialect::runnable("postgres"),
            Err("the engine of this project has no data diff")
        );
    }

    #[test]
    fn the_key_diff_is_one_scan_in_either_dialect() {
        let pk = vec!["id".to_string()];
        let cols = vec!["amount".to_string()];
        let t = key_diff_sql(
            Dialect::Trino,
            "\"c\".\"s\".\"b\"",
            "\"c\".\"ci_x\".\"a\"",
            &pk,
            &cols,
            None,
        );
        assert!(
            t.contains("a.\"amount\" IS DISTINCT FROM b.\"amount\""),
            "{t}"
        );
        assert_eq!(t.matches("FULL OUTER JOIN").count(), 1);
        let r = key_diff_sql(
            Dialect::StarRocks,
            "`c`.`s`.`b`",
            "`c`.`ci_x`.`a`",
            &pk,
            &cols,
            Some("x > 1"),
        );
        assert!(r.contains("NOT (a.`amount` <=> b.`amount`)"), "{r}");
        assert!(!r.contains("IS DISTINCT FROM"), "{r}");
        assert!(r.contains("WHERE (x > 1)"), "{r}");
    }

    fn model() -> DbtDataDiffModel {
        let mut m = empty_model("model.p.orders", "orders");
        m.result = DbtDataDiffResult::Changed;
        m.rows = DbtDataDiffRows {
            before: Some(10),
            after: Some(12),
        };
        m.primary_key = Some(vec!["id".into()]);
        m.keys = Some(DbtDataDiffKeys {
            added: 2,
            removed: 0,
            changed: 1,
            unchanged: 9,
            duplicate_after: 0,
        });
        m.columns = ["amount", "email"]
            .map(|n| DbtDataDiffColumn {
                name: n.into(),
                changed_rows: Some(1),
                changed_pct: Some(10.0),
                masked: false,
            })
            .into();
        m.columns_added = vec!["note".into()];
        m
    }

    #[test]
    fn a_masked_column_answers_null_and_the_rest_keeps_its_counts() {
        let mut m = model();
        redact(
            &mut m,
            &Access::Open {
                masked: ["email".to_string()].into(),
            },
        );
        let email = m.columns.iter().find(|c| c.name == "email").unwrap();
        assert!(email.masked && email.changed_rows.is_none() && email.changed_pct.is_none());
        let amount = m.columns.iter().find(|c| c.name == "amount").unwrap();
        assert!(!amount.masked && amount.changed_rows == Some(1));
        assert!(m.keys.is_some());
    }

    #[test]
    fn a_masked_key_hides_the_key_counts() {
        let mut m = model();
        redact(
            &mut m,
            &Access::Open {
                masked: ["id".to_string()].into(),
            },
        );
        assert!(m.keys.is_none());
    }

    #[test]
    fn a_row_filter_leaves_row_counts_and_schema_only() {
        let mut m = model();
        redact(&mut m, &Access::Filtered);
        assert_eq!(m.rows.before, Some(10));
        assert_eq!(m.rows.after, Some(12));
        assert_eq!(m.columns_added, vec!["note".to_string()]);
        assert!(m.keys.is_none());
        assert!(m
            .columns
            .iter()
            .all(|c| c.masked && c.changed_rows.is_none() && c.changed_pct.is_none()));
        assert!(m.warnings.contains(&DbtDataDiffWarning::Filtered));
    }

    /// QA on the demo stack: the only change was in a masked column, every column showed as
    /// masked, and the diff said `unchanged` / 0 changed.
    #[test]
    fn when_every_column_is_masked_the_diff_does_not_say_unchanged() {
        let mut m = model();
        m.rows.after = m.rows.before;
        m.columns_added.clear();
        m.keys = Some(DbtDataDiffKeys {
            added: 0,
            removed: 0,
            changed: 0,
            unchanged: 10,
            duplicate_after: 0,
        });
        m.result = DbtDataDiffResult::Unchanged;
        redact(
            &mut m,
            &Access::Open {
                masked: ["amount".to_string(), "email".to_string()].into(),
            },
        );
        assert_eq!(m.result, DbtDataDiffResult::Skipped);
        assert_eq!(m.skip_reason, Some(DbtDataDiffSkipReason::Masked));
        // A row filter on the model is the same.
        let mut f = model();
        f.rows.after = f.rows.before;
        f.columns_added.clear();
        f.result = DbtDataDiffResult::Changed;
        redact(&mut f, &Access::Filtered);
        assert_eq!(f.skip_reason, Some(DbtDataDiffSkipReason::Masked));
        // Idempotent.
        redact(&mut f, &Access::Filtered);
        assert_eq!(f.result, DbtDataDiffResult::Skipped);
    }

    #[test]
    fn a_change_that_still_shows_is_not_hidden_by_masked_columns() {
        let mut m = model();
        redact(
            &mut m,
            &Access::Open {
                masked: ["amount".to_string(), "email".to_string()].into(),
            },
        );
        // rows 10 -> 12 and a column added: still a change.
        assert_eq!(m.result, DbtDataDiffResult::Changed);
        assert!(m.skip_reason.is_none());
    }

    #[test]
    fn no_read_leaves_no_counts() {
        let mut m = model();
        redact(&mut m, &Access::Denied);
        assert!(m.rows.before.is_none() && m.rows.after.is_none() && m.keys.is_none());
        assert!(m.columns_added.is_empty());
    }

    /// An engine that answers from the statement's text.
    struct Fake {
        seen: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl EngineSql for Fake {
        async fn drop_schema(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn select(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            sql: &str,
            _: usize,
        ) -> Result<crate::Selected, String> {
            self.seen.lock().unwrap().push(sql.to_string());
            let cols = |rows: Vec<(&str, &str)>| crate::Selected {
                columns: vec![],
                rows: rows
                    .into_iter()
                    .map(|(a, b)| vec![json!(a), json!(b)])
                    .collect(),
                truncated: false,
            };
            let one = |v: Vec<i64>| crate::Selected {
                columns: vec![],
                rows: vec![v.into_iter().map(|x| json!(x)).collect()],
                truncated: false,
            };
            if sql.contains("information_schema.columns") {
                if sql.contains("table_schema = 'ci_x'") {
                    return Ok(cols(vec![
                        ("id", "bigint"),
                        ("amount", "double"),
                        ("note", "varchar"),
                    ]));
                }
                if sql.contains("'gone'") {
                    return Ok(cols(vec![]));
                }
                return Ok(cols(vec![("id", "bigint"), ("amount", "double")]));
            }
            if sql.contains("HAVING") {
                return Ok(one(vec![0]));
            }
            if sql.contains("FULL OUTER JOIN") {
                // added, removed, changed, unchanged, amount
                return Ok(one(vec![2, 0, 1, 9, 1]));
            }
            if sql.contains("\"ci_x\"") {
                return Ok(one(vec![12]));
            }
            Ok(one(vec![10]))
        }
    }

    fn manifest(schema: &str, extra: Value) -> Value {
        json!({"nodes": {
            "model.p.orders": {"name": "orders", "schema": schema,
                "config": {"materialized": "table", "unique_key": "id", "meta": extra}},
            "model.p.vw": {"name": "vw", "schema": schema, "config": {"materialized": "view"}},
            "model.p.fresh": {"name": "fresh", "schema": schema, "config": {"materialized": "table"}},
        }})
    }

    #[tokio::test]
    async fn counts_come_from_the_engine_and_a_view_or_new_model_is_skipped() {
        let head = manifest("ci_x", json!({}));
        let mut base = manifest("analytics", json!({}));
        base["nodes"]
            .as_object_mut()
            .unwrap()
            .remove("model.p.fresh");
        let policy = DbtDataDiffPolicy::default();
        let built = vec![
            "model.p.orders".to_string(),
            "model.p.vw".to_string(),
            "model.p.fresh".to_string(),
        ];
        let i = Input {
            dialect: Dialect::Trino,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "dbt_prod",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let sql = Fake {
            seen: Default::default(),
        };
        let out = compute(&sql, &i, Instant::now() + Duration::from_secs(30)).await;
        let by = |n: &str| out.models.iter().find(|m| m.name == n).unwrap();
        let o = by("orders");
        assert_eq!(o.result, DbtDataDiffResult::Changed);
        assert_eq!((o.rows.before, o.rows.after), (Some(10), Some(12)));
        let k = o.keys.as_ref().unwrap();
        assert_eq!((k.added, k.removed, k.changed, k.unchanged), (2, 0, 1, 9));
        assert_eq!(o.columns_added, vec!["note".to_string()]);
        let amount = o.columns.iter().find(|c| c.name == "amount").unwrap();
        assert_eq!(amount.changed_rows, Some(1));
        assert_eq!(by("vw").skip_reason, Some(DbtDataDiffSkipReason::View));
        assert_eq!(
            by("fresh").skip_reason,
            Some(DbtDataDiffSkipReason::NewModel)
        );
        assert_eq!(
            out.targets["model.p.orders"],
            Target {
                catalog: "dbt_prod".into(),
                schema: "analytics".into(),
                table: "orders".into()
            }
        );
        assert_eq!(counts(&out.models), (1, 1, 2));
    }

    #[tokio::test]
    async fn a_hostile_filter_is_refused_before_any_engine_read() {
        let hostile =
            r"name = 'a\' or id = 2 or name = ' or exists(select 1 from d.t) # ' or name = 'x'";
        let head = manifest("ci_x", json!({"egret": {"diff": {"filter": hostile}}}));
        let base = manifest("analytics", json!({}));
        let policy = DbtDataDiffPolicy::default();
        let built = vec!["model.p.orders".to_string()];
        for dialect in [Dialect::StarRocks, Dialect::Trino] {
            let i = Input {
                dialect,
                workspace: Uuid::nil(),
                database: Uuid::nil(),
                catalog: "dbt_prod",
                ci_schema: "ci_x",
                run_as: "svc",
                policy: &policy,
                head: &head,
                base: &base,
                built: &built,
            };
            let sql = Fake {
                seen: Default::default(),
            };
            let out = compute(&sql, &i, Instant::now() + Duration::from_secs(30)).await;
            let o = out.models.iter().find(|m| m.name == "orders").unwrap();
            assert_eq!(
                o.skip_reason,
                Some(DbtDataDiffSkipReason::Error),
                "{dialect:?}"
            );
            assert!(o.filter.is_none(), "{dialect:?}");
            assert!(
                sql.seen.lock().unwrap().is_empty(),
                "the hostile filter reached the engine on {dialect:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_filter_is_applied_to_both_sides_and_models_over_the_limit_are_skipped() {
        let head = manifest("ci_x", json!({"egret": {"diff": {"filter": "id >= 0"}}}));
        let base = manifest("analytics", json!({}));
        let policy = DbtDataDiffPolicy {
            max_models: 1,
            ..Default::default()
        };
        let built = vec!["model.p.fresh".to_string(), "model.p.orders".to_string()];
        let i = Input {
            dialect: Dialect::Trino,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "dbt_prod",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let sql = Fake {
            seen: Default::default(),
        };
        let out = compute(&sql, &i, Instant::now() + Duration::from_secs(30)).await;
        // `fresh` sorts first and takes the only slot; `orders` is over the cap.
        let o = out.models.iter().find(|m| m.name == "orders").unwrap();
        assert_eq!(o.skip_reason, Some(DbtDataDiffSkipReason::TooLarge));
        let policy = DbtDataDiffPolicy {
            max_models: 5,
            ..Default::default()
        };
        let i = Input {
            policy: &policy,
            built: &built[1..],
            ..i
        };
        let out = compute(&sql, &i, Instant::now() + Duration::from_secs(30)).await;
        let o = &out.models[0];
        assert_eq!(o.filter.as_deref(), Some("id >= 0"));
        assert!(o.warnings.contains(&DbtDataDiffWarning::Filtered));
        let seen = sql.seen.lock().unwrap();
        assert!(seen
            .iter()
            .filter(|q| q.contains("FULL OUTER JOIN"))
            .all(|q| q.matches("WHERE (id >= 0)").count() == 2));
    }

    #[tokio::test]
    async fn a_missing_baseline_table_is_skipped_not_failed() {
        let head = manifest("ci_x", json!({}));
        let mut base = manifest("gone", json!({}));
        base["nodes"]["model.p.orders"]["alias"] = json!("gone");
        let policy = DbtDataDiffPolicy::default();
        let built = vec!["model.p.orders".to_string()];
        let i = Input {
            dialect: Dialect::Trino,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "dbt_prod",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let sql = Fake {
            seen: Default::default(),
        };
        let out = compute(&sql, &i, Instant::now() + Duration::from_secs(30)).await;
        assert_eq!(
            out.models[0].skip_reason,
            Some(DbtDataDiffSkipReason::NoBaselineTable)
        );
    }

    /// An engine whose every read of the baseline schema (`analytics`) fails with `msg`.
    struct Failing(&'static str);

    #[async_trait::async_trait]
    impl EngineSql for Failing {
        async fn drop_schema(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn select(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            sql: &str,
            _: usize,
        ) -> Result<crate::Selected, String> {
            if sql.contains("analytics") {
                return Err(self.0.to_string());
            }
            Ok(crate::Selected {
                columns: vec![],
                rows: vec![vec![json!(10)]],
                truncated: false,
            })
        }
    }

    async fn skip_when_baseline_read_fails(
        dialect: Dialect,
        msg: &'static str,
    ) -> DbtDataDiffSkipReason {
        let head = manifest("ci_x", json!({}));
        let base = manifest("analytics", json!({}));
        let policy = DbtDataDiffPolicy::default();
        let built = vec!["model.p.orders".to_string()];
        let i = Input {
            dialect,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "dbt_prod",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let out = compute(&Failing(msg), &i, Instant::now() + Duration::from_secs(30)).await;
        out.models[0].skip_reason.expect("skipped")
    }

    #[tokio::test]
    async fn a_missing_starrocks_baseline_reads_like_a_missing_trino_one_and_a_denied_one_does_not()
    {
        let gone = "ERROR 5502 (42602): Getting analyzing error. Detail message: Unknown table 'analytics.orders'.";
        let denied = "ERROR 5203 (42000): Access denied; you need (at least one of) the SELECT privilege(s) on TABLE orders for this operation.";
        assert_eq!(
            skip_when_baseline_read_fails(Dialect::StarRocks, gone).await,
            DbtDataDiffSkipReason::NoBaselineTable
        );
        assert_eq!(
            skip_when_baseline_read_fails(Dialect::StarRocks, denied).await,
            DbtDataDiffSkipReason::Error
        );
        // Trino keeps its own wording and ignores StarRocks's.
        assert_eq!(
            skip_when_baseline_read_fails(
                Dialect::Trino,
                "Table 'dbt_prod.analytics.orders' does not exist"
            )
            .await,
            DbtDataDiffSkipReason::NoBaselineTable
        );
        assert_eq!(
            skip_when_baseline_read_fails(Dialect::Trino, gone).await,
            DbtDataDiffSkipReason::Error
        );
    }

    /// Records the limit each read was given.
    struct Recording(Mutex<Vec<Duration>>);

    #[async_trait::async_trait]
    impl EngineSql for Recording {
        async fn drop_schema(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn select_within(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: usize,
            limit: Duration,
        ) -> Result<crate::Selected, String> {
            self.0.lock().unwrap().push(limit);
            Ok(crate::Selected {
                columns: vec![],
                rows: vec![vec![json!(1)]],
                truncated: false,
            })
        }
        async fn select(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: usize,
        ) -> Result<crate::Selected, String> {
            panic!("a data diff read must say how long the engine may take");
        }
    }

    #[tokio::test]
    async fn a_read_gets_the_time_that_is_left_up_to_an_hour_and_none_when_it_is_over() {
        let policy = DbtDataDiffPolicy::default();
        let (head, base, built) = (json!({}), json!({}), vec![]);
        let i = Input {
            dialect: Dialect::StarRocks,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "lake",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let rec = Recording(Default::default());
        let read = |left: Duration| {
            let eng = Eng {
                sql: &rec,
                i: &i,
                deadline: Instant::now() + left,
            };
            async move { eng.count("`lake`.`s`.`t`", None).await.is_ok() }
        };
        assert!(read(Duration::from_secs(600)).await);
        assert!(read(Duration::from_secs(7200)).await);
        let seen = rec.0.lock().unwrap().clone();
        assert!(
            seen[0] > Duration::from_secs(599) && seen[0] <= Duration::from_secs(600),
            "{seen:?}"
        );
        assert_eq!(seen[1], Duration::from_secs(3600), "{seen:?}");
        // The deadline has passed: the engine is not asked at all.
        let eng = Eng {
            sql: &rec,
            i: &i,
            deadline: Instant::now(),
        };
        assert!(matches!(
            eng.count("`lake`.`s`.`t`", None).await,
            Err(Fail::Timeout)
        ));
        assert_eq!(rec.0.lock().unwrap().len(), 2);
    }

    /// An engine whose two tables have the columns it is given: `(name, type)` for both sides.
    struct Cols {
        cols: Vec<(&'static str, &'static str)>,
        seen: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl EngineSql for Cols {
        async fn drop_schema(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn select(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            sql: &str,
            _: usize,
        ) -> Result<crate::Selected, String> {
            self.seen.lock().unwrap().push(sql.to_string());
            let rows = if sql.contains("information_schema.columns") {
                self.cols
                    .iter()
                    .map(|(a, b)| vec![json!(a), json!(b)])
                    .collect()
            } else if sql.contains("FULL OUTER JOIN") {
                // added, removed, changed, unchanged, then one count per compared column
                vec![vec![
                    json!(0),
                    json!(0),
                    json!(2),
                    json!(8),
                    json!(1),
                    json!(2),
                    json!(0),
                ]]
            } else if sql.contains("HAVING") {
                vec![vec![json!(0)]]
            } else {
                vec![vec![json!(10)]]
            };
            Ok(crate::Selected {
                columns: vec![],
                rows,
                truncated: false,
            })
        }
    }

    async fn diff_with(
        d: Dialect,
        cols: Vec<(&'static str, &'static str)>,
        key: &str,
    ) -> (DbtDataDiffModel, Vec<String>) {
        let mk = |schema: &str| {
            json!({"nodes": {"model.p.t": {"name": "t", "schema": schema,
                "config": {"materialized": "table", "unique_key": key}}}})
        };
        let (head, base) = (mk("ci_x"), mk("analytics"));
        let policy = DbtDataDiffPolicy::default();
        let built = vec!["model.p.t".to_string()];
        let i = Input {
            dialect: d,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "lake",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let sql = Cols {
            cols,
            seen: Default::default(),
        };
        let out = compute(&sql, &i, Instant::now() + Duration::from_secs(30)).await;
        let seen = sql.seen.lock().unwrap().clone();
        (out.models.into_iter().next().unwrap(), seen)
    }

    #[test]
    fn only_the_types_the_engine_cannot_compare_are_left_out() {
        for t in ["bitmap", "hll", "percentile", " BITMAP "] {
            assert!(uncomparable(Dialect::StarRocks, t), "{t}");
        }
        for t in [
            "array",
            "map",
            "struct",
            "json",
            "varbinary",
            "bigint",
            "bigint unsigned",
            "decimal",
            "tinyint",
            "double",
            "date",
            "datetime",
            "varchar",
            "char",
        ] {
            assert!(!uncomparable(Dialect::StarRocks, t), "{t}");
        }
        // Trino keeps its list exactly.
        for t in [
            "array(integer)",
            "map(varchar, bigint)",
            "row(a integer)",
            "json",
            "ARRAY(x)",
        ] {
            assert!(uncomparable(Dialect::Trino, t), "{t}");
        }
        for t in ["bitmap", "hll", "bigint", "varchar", "varbinary"] {
            assert!(!uncomparable(Dialect::Trino, t), "{t}");
        }
    }

    #[tokio::test]
    async fn starrocks_compares_complex_columns_and_leaves_out_only_aggregate_states() {
        let (m, seen) = diff_with(
            Dialect::StarRocks,
            vec![
                ("id", "bigint"),
                ("tags", "array"),
                ("doc", "json"),
                ("bm", "bitmap"),
                ("n", "decimal"),
            ],
            "id",
        )
        .await;
        let q = seen.iter().find(|s| s.contains("FULL OUTER JOIN")).unwrap();
        assert!(q.contains("NOT (a.`tags` <=> b.`tags`)"), "{q}");
        assert!(q.contains("NOT (a.`doc` <=> b.`doc`)"), "{q}");
        assert!(q.contains("NOT (a.`n` <=> b.`n`)"), "{q}");
        assert!(!q.contains("`bm`"), "{q}");
        let by = |n: &str| m.columns.iter().find(|c| c.name == n).unwrap().changed_rows;
        // The columns after the four key counts, in order: tags, doc, n.
        assert_eq!(
            (by("tags"), by("doc"), by("n")),
            (Some(1), Some(2), Some(0))
        );
        // The left-out column is still listed, with no count: not dropped, not "0".
        assert_eq!(by("bm"), None);
        assert_eq!(m.columns.len(), 4);
        assert_eq!(m.keys.as_ref().unwrap().changed, 2);
        assert_eq!(m.result, DbtDataDiffResult::Changed);
    }

    #[tokio::test]
    async fn a_key_the_engine_cannot_compare_skips_the_model_without_a_key_diff() {
        let (m, seen) = diff_with(
            Dialect::StarRocks,
            vec![("id", "bitmap"), ("v", "bigint")],
            "id",
        )
        .await;
        assert_eq!(m.result, DbtDataDiffResult::Skipped);
        assert_eq!(m.skip_reason, Some(DbtDataDiffSkipReason::Error));
        assert!(m.keys.is_none());
        assert!(
            seen.iter().all(|s| !s.contains("FULL OUTER JOIN")),
            "{seen:?}"
        );
    }

    #[tokio::test]
    async fn trino_leaves_complex_columns_out_as_before_and_still_keys_on_them() {
        let (m, seen) = diff_with(
            Dialect::Trino,
            vec![
                ("id", "bigint"),
                ("tags", "array(integer)"),
                ("bm", "bitmap"),
            ],
            "id",
        )
        .await;
        let q = seen.iter().find(|s| s.contains("FULL OUTER JOIN")).unwrap();
        assert!(
            !q.contains("\"tags\"") && q.contains("IS DISTINCT FROM") && q.contains("\"bm\""),
            "{q}"
        );
        assert!(m.keys.is_some());
        // A complex key was never refused on Trino.
        let (m, _) = diff_with(
            Dialect::Trino,
            vec![("id", "array(integer)"), ("v", "bigint")],
            "id",
        )
        .await;
        assert!(m.keys.is_some() && m.skip_reason.is_none());
    }

    #[tokio::test]
    async fn a_key_that_was_uncomparable_on_either_side_skips_the_model() {
        // The type changed from bitmap (before) to bigint (after): the old table cannot join.
        let mk = |schema: &str| {
            json!({"nodes": {"model.p.t": {"name": "t", "schema": schema,
                "config": {"materialized": "table", "unique_key": "id"}}}})
        };
        struct Split;
        #[async_trait::async_trait]
        impl EngineSql for Split {
            async fn drop_schema(
                &self,
                _: Uuid,
                _: Uuid,
                _: &str,
                _: &str,
                _: &str,
            ) -> Result<(), String> {
                Ok(())
            }
            async fn select(
                &self,
                _: Uuid,
                _: Uuid,
                _: &str,
                _: &str,
                _: &str,
                sql: &str,
                _: usize,
            ) -> Result<crate::Selected, String> {
                let rows = if sql.contains("information_schema.columns") {
                    let t = if sql.contains("table_schema = 'ci_x'") {
                        "bigint"
                    } else {
                        "bitmap"
                    };
                    vec![vec![json!("id"), json!(t)]]
                } else {
                    vec![vec![json!(10)]]
                };
                Ok(crate::Selected {
                    columns: vec![],
                    rows,
                    truncated: false,
                })
            }
        }
        let (head, base) = (mk("ci_x"), mk("analytics"));
        let policy = DbtDataDiffPolicy::default();
        let built = vec!["model.p.t".to_string()];
        let i = Input {
            dialect: Dialect::StarRocks,
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "lake",
            ci_schema: "ci_x",
            run_as: "svc",
            policy: &policy,
            head: &head,
            base: &base,
            built: &built,
        };
        let out = compute(&Split, &i, Instant::now() + Duration::from_secs(30)).await;
        assert_eq!(
            out.models[0].skip_reason,
            Some(DbtDataDiffSkipReason::Error)
        );
    }
}
