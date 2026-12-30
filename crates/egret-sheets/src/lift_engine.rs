//! The engine side of the data-tab lift (S2 spec §6.4, §6.5): every lifted expression runs
//! through `execute_as` as the viewer, so the viewer's row filters and masks apply.
//!
//! One query per data tab per round: the formula crate compiles the expressions as calculated
//! columns of a one-row carrier tab that reads the data tab as a lookup tab, and the result is
//! one row of `(value, error)` pairs. The engine takes no bound parameters, so the compiler's
//! text parameters are inlined as escaped string literals here, outside any quote or comment.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egret_core::{Error, WorkspaceContext};
use egret_query_api::{Engine, ExecFailure, ExecFailureKind, Limits, QueryExecPort};
use egret_sheets_formula::errors::{encode, ErrorCode, Reason};
use egret_sheets_formula::{
    compile_tab, CalcColumnDef, Column, ColumnSchema, Dialect, LookupTabInput, NowContext,
    SqlParam, SqlType, TabInput,
};
use serde_json::Value;
use uuid::Uuid;

use crate::dto::{TabWarning, Workbook};
use crate::refresh::point::{about_point, open_at, snapshot_gone, Reads};
use crate::routes_workbook::{SheetsApiState, SheetsResult};
use crate::sheet::lift::{LiftEnv, LiftFail, LiftQuery, LiftTab, LiftValue, Lifter, TabAccess};
use crate::source::{self, ResolvedSource, SourceError};

const LIFT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// One carrier row, plus one to notice a runaway.
const LIFT_MAX_ROWS: usize = 2;

/// A data tab the lift can query.
#[derive(Debug, Clone)]
pub struct EngineTab {
    pub name: String,
    pub database_id: Uuid,
    pub object: String,
    /// Pinned source with the order column the lookups need.
    pub source_sql: String,
    pub schema: ColumnSchema,
}

/// Runs lifted expressions as `viewer` against the engine, blocking the calling thread (the
/// model evaluates on a blocking thread).
pub struct EngineLifter {
    pub handle: tokio::runtime::Handle,
    pub exec: Arc<dyn QueryExecPort>,
    pub ws: Uuid,
    pub viewer: egret_core::UserId,
    pub tabs: Vec<EngineTab>,
    pub now: String,
}

/// The placeholders and the parameters of a statement do not match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineMismatch;

/// Replaces each `?` that is SQL syntax with the next parameter as an escaped string literal.
/// A `?` inside a single-quoted string, a double-quoted name (`""` is a quote inside it), a
/// `--` line comment or a `/* */` block comment is text, not a placeholder. The count of
/// placeholders must equal the count of parameters, or nothing is built: a shifted parameter
/// would put text where the compiler did not expect it. SQL that ends inside a string, a name or
/// a block comment is refused too.
pub fn inline(sql: &str, params: &[SqlParam]) -> Result<String, InlineMismatch> {
    #[derive(PartialEq)]
    enum Mode {
        Code,
        Single,
        Double,
        Line,
        Block,
    }
    let mut it = params.iter();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut mode = Mode::Code;
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        match mode {
            Mode::Code => match ch {
                '\'' => mode = Mode::Single,
                '"' => mode = Mode::Double,
                '-' if chars.peek() == Some(&'-') => {
                    out.extend(chars.next());
                    mode = Mode::Line;
                }
                '/' if chars.peek() == Some(&'*') => {
                    out.extend(chars.next());
                    mode = Mode::Block;
                }
                '?' => {
                    let Some(SqlParam::Text(s)) = it.next() else {
                        return Err(InlineMismatch);
                    };
                    out.pop();
                    out.push('\'');
                    out.push_str(&s.replace('\'', "''"));
                    out.push('\'');
                }
                _ => {}
            },
            // A doubled quote closes and reopens the string: the next pass sees it as a quote.
            Mode::Single if ch == '\'' => mode = Mode::Code,
            Mode::Double if ch == '"' => mode = Mode::Code,
            Mode::Line if ch == '\n' => mode = Mode::Code,
            Mode::Block if ch == '*' && chars.peek() == Some(&'/') => {
                out.extend(chars.next());
                mode = Mode::Code;
            }
            _ => {}
        }
    }
    // An unclosed string, name or block comment hides the placeholders after it.
    if it.next().is_some() || matches!(mode, Mode::Single | Mode::Double | Mode::Block) {
        return Err(InlineMismatch);
    }
    Ok(out)
}

/// Why no lift query over a tab can be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiftSqlError {
    /// The compiler gave neither a value nor an error for an expression.
    Columns,
    /// The placeholders of the compiled SQL do not match its parameters: the source SQL holds a
    /// `?` outside a string, name or comment, or quoting the Trino scanner does not know (a
    /// backtick name, a backslash-escaped quote).
    Quoting,
}

/// One query of lifted expressions.
#[derive(Debug, Clone, PartialEq)]
pub struct LiftSql {
    /// `None` when no expression is left for the engine.
    pub sql: Option<String>,
    /// Per expression: the type of its value (two result columns, value and error, in this order
    /// of the ones that have a type), or why it cannot run on a table, as the wire form of an error.
    pub exprs: Vec<Result<SqlType, String>>,
}

/// Why formulas cannot read `tab`: the sentence its dependent cells show.
pub fn unreadable_sentence(tab: &EngineTab, why: LiftSqlError) -> String {
    let (object, name) = (&tab.object, &tab.name);
    match why {
        LiftSqlError::Quoting => format!(
            "Formulas cannot read {object} (data tab {name}): its SQL has a ?, a backtick name or a \\' quote that cannot be passed on safely"
        ),
        LiftSqlError::Columns => {
            format!("Formulas cannot read {object} (data tab {name}): the lookup could not be built")
        }
    }
}

/// Shown when a data tab cannot be read at the snapshot the sheet is read at: the engine no
/// longer keeps it (`gone`), or cannot answer now.
fn unread_sentence(tab: &str, gone: bool) -> String {
    if gone {
        format!("The data of {tab} from the time this sheet shows is no longer kept and cannot be read. Refresh the data.")
    } else {
        format!("The data of {tab} cannot be read now. Try again later.")
    }
}

/// The lift compiles Trino SQL and escapes text the Trino way (`'` doubled, no backslash
/// escapes), so a data tab on another engine is refused before any query: `Some(sentence)`
/// for its dependent cells. StarRocks treats `\` as an escape inside strings, where doubling
/// `'` alone is not safe.
pub fn engine_refusal(engine: Engine, tab: &str) -> Option<String> {
    match engine {
        Engine::Trino => None,
        Engine::StarRocks => Some(format!(
            "Formulas cannot read data tab {tab} yet: it is on StarRocks, and formulas read data tabs on Trino only"
        )),
    }
}

/// The query for `exprs`. One that cannot run on a table answers its own error and is left out: the
/// others belong to other cells, which must not fail with it.
pub fn lift_sql(tab: &EngineTab, exprs: &[String], now: &str) -> Result<LiftSql, LiftSqlError> {
    let defs: Vec<CalcColumnDef> = exprs
        .iter()
        .enumerate()
        .map(|(i, e)| CalcColumnDef {
            id: format!("c{i}"),
            name: format!("c{i}"),
            formula: format!("={e}"),
        })
        .collect();
    let carrier = ColumnSchema::new(vec![Column::new("__one", SqlType::Bigint)]);
    let lookups = [LookupTabInput {
        name: &tab.name,
        source_sql: &tab.source_sql,
        schema: &tab.schema,
        database: "lift",
    }];
    let t = compile_tab(
        &TabInput {
            tab_name: "__lift",
            database: "lift",
            source_sql: "SELECT CAST(1 AS BIGINT) AS \"__one\"",
            schema: &carrier,
            calculated: &defs,
            lookups: &lookups,
            now: NowContext {
                local_now: now.to_string(),
            },
        },
        Dialect::Trino,
    );
    let mut select = Vec::new();
    let mut out = Vec::with_capacity(defs.len());
    for d in &defs {
        out.push(if let Some(c) = t.columns.iter().find(|c| c.id == d.id) {
            select.push(format!("\"{}\"", c.v_alias));
            select.push(format!("\"{}\"", c.e_alias));
            Ok(c.ty)
        } else if let Some(b) = t.broken.iter().find(|b| b.id == d.id) {
            Err(b.error.encoded())
        } else {
            return Err(LiftSqlError::Columns);
        });
    }
    let sql = if select.is_empty() {
        None
    } else {
        let sql = inline(&t.sql, &t.params).map_err(|_| LiftSqlError::Quoting)?;
        Some(format!(
            "SELECT {} FROM ({sql}) LIMIT {LIFT_MAX_ROWS}",
            select.join(", ")
        ))
    };
    Ok(LiftSql { sql, exprs: out })
}

const EXCEL_EPOCH_DAYS: i64 = 25_569; // 1970-01-01 as an Excel serial

fn serial(v: &Value, ty: SqlType) -> Option<f64> {
    let s = v.as_str()?;
    match ty {
        SqlType::Date => {
            let d = chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()?;
            Some(
                (d.signed_duration_since(chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?)).num_days()
                    as f64
                    + EXCEL_EPOCH_DAYS as f64,
            )
        }
        _ => {
            let t = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
                .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
                .ok()?;
            Some(t.and_utc().timestamp() as f64 / 86_400.0 + EXCEL_EPOCH_DAYS as f64)
        }
    }
}

fn to_value(v: &Value, ty: SqlType) -> LiftValue {
    match v {
        Value::Null => LiftValue::Empty,
        Value::Bool(b) => LiftValue::Bool(*b),
        Value::Number(n) => n
            .as_f64()
            .map(LiftValue::Num)
            .unwrap_or_else(|| LiftValue::err(ErrorCode::Num, Reason::OutOfRange, "")),
        Value::String(s) => match ty {
            SqlType::Date | SqlType::Timestamp => serial(v, ty)
                .map(LiftValue::Num)
                .unwrap_or_else(|| LiftValue::Text(s.clone())),
            SqlType::Bigint | SqlType::Double | SqlType::Decimal { .. } => s
                .parse::<f64>()
                .map(LiftValue::Num)
                .unwrap_or_else(|_| LiftValue::Text(s.clone())),
            SqlType::Boolean => LiftValue::Bool(s.eq_ignore_ascii_case("true")),
            SqlType::Varchar => LiftValue::Text(s.clone()),
        },
        other => LiftValue::Text(other.to_string()),
    }
}

impl Lifter for EngineLifter {
    fn run(&self, q: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
        self.run_within(q, None)
    }

    fn run_within(
        &self,
        q: &LiftQuery,
        remaining: Option<std::time::Duration>,
    ) -> Result<Vec<LiftValue>, LiftFail> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.name == q.tab)
            .ok_or_else(|| LiftFail::Failed(format!("unknown data tab {}", q.tab)))?;
        let lift = lift_sql(tab, &q.exprs, &self.now)
            .map_err(|why| LiftFail::Unreadable(unreadable_sentence(tab, why)))?;
        let Some(sql) = lift.sql else {
            let refused = lift.exprs.into_iter().filter_map(Result::err);
            return Ok(refused.map(LiftValue::Err).collect());
        };
        // No query outlives the request that waits for it.
        let timeout = remaining.map_or(LIFT_TIMEOUT, |r| r.min(LIFT_TIMEOUT));
        let began = std::time::Instant::now();
        let res = self.handle.block_on(self.exec.execute_as(
            self.ws,
            tab.database_id,
            self.viewer,
            &sql,
            Limits {
                max_rows: LIFT_MAX_ROWS,
                timeout,
            },
        ));
        let res = match res {
            Ok(r) => r,
            Err(Error::Forbidden) => return Err(LiftFail::Forbidden(tab.object.clone())),
            Err(_) if began.elapsed() >= timeout => return Err(LiftFail::OutOfTime),
            Err(e) if engine_time_limit(&e) => return Err(LiftFail::OutOfTime),
            Err(e) if engine_resource_limit(&e) => return Err(LiftFail::ResourceLimit),
            Err(e) => return Err(LiftFail::Failed(e.to_string())),
        };
        let Some(row) = res.rows.first() else {
            return Err(LiftFail::Failed("the lift query returned no row".into()));
        };
        let mut out = Vec::with_capacity(q.exprs.len());
        let mut cells = row.chunks(2);
        for expr in lift.exprs {
            out.push(match expr {
                Err(refused) => LiftValue::Err(refused),
                Ok(ty) => {
                    let pair = cells.next().unwrap_or_default();
                    match pair.get(1) {
                        Some(Value::String(e)) if !e.is_empty() => LiftValue::Err(e.clone()),
                        _ => to_value(pair.first().unwrap_or(&Value::Null), ty),
                    }
                }
            });
        }
        Ok(out)
    }
}

/// The engine's own time limit: the only limit that counts as out of time.
fn engine_time_limit(e: &Error) -> bool {
    if matches!(ExecFailure::kind_of(e), Some(ExecFailureKind::Timeout)) {
        return true;
    }
    let m = e.to_string().to_ascii_lowercase();
    m.contains("query timed out")
        || (m.contains("exceeded") && m.contains("time limit"))
        || m.contains("exceeded_time_limit")
}

/// Memory, CPU, scan and spill limits: a refusal for size, not a timeout.
fn engine_resource_limit(e: &Error) -> bool {
    if matches!(
        ExecFailure::kind_of(e),
        Some(ExecFailureKind::ResourceExhausted)
    ) {
        return true;
    }
    let m = e.to_string().to_ascii_lowercase();
    m.contains("out of memory")
        || (m.contains("exceeded")
            && (m.contains("memory limit")
                || m.contains("cpu limit")
                || m.contains("scan limit")
                || m.contains("spill limit")))
        || [
            "exceeded_local_memory_limit",
            "exceeded_global_memory_limit",
            "cluster_out_of_memory",
            "exceeded_spill_limit",
            "exceeded_cpu_limit",
            "exceeded_scan_limit",
        ]
        .iter()
        .any(|c| m.contains(c))
}

/// The SQL type of an engine column type name; `None` for a type formulas cannot read.
pub fn sql_type(ty: &str) -> Option<SqlType> {
    let t = ty.trim().to_lowercase();
    let base = t.split('(').next().unwrap_or("").trim();
    match base {
        "bigint" | "integer" | "int" | "smallint" | "tinyint" => Some(SqlType::Bigint),
        "double" | "real" | "float" => Some(SqlType::Double),
        "decimal" | "numeric" => {
            let args = t.split('(').nth(1)?.trim_end_matches(')');
            let mut it = args.split(',').map(|x| x.trim().parse::<u8>().ok());
            let p = it.next().flatten().unwrap_or(38);
            let s = it.next().flatten().unwrap_or(0);
            Some(SqlType::Decimal { p, s })
        }
        "varchar" | "char" | "string" | "text" => Some(SqlType::Varchar),
        "date" => Some(SqlType::Date),
        "timestamp" | "timestamp with time zone" => Some(SqlType::Timestamp),
        "boolean" | "bool" => Some(SqlType::Boolean),
        _ => None,
    }
}

/// The snapshots the lifts of one evaluation read at.
#[derive(Default)]
pub(crate) struct LiftPins {
    pub pins: BTreeMap<String, i64>,
    /// The data tabs `pins` read at other data than the refresh point's.
    pub warned: Vec<WarnedTab>,
    /// Their table keys ([`ResolvedSource::pin_key`]).
    pub moved: BTreeSet<String>,
}

/// A data tab not read at the refresh point, and what its own open says about it.
pub(crate) struct WarnedTab {
    pub name: String,
    pub warnings: Vec<TabWarning>,
}

/// Snapshot pins for every data tab of the workbook the viewer can resolve, chosen exactly as
/// the tab's own open chooses them (`refresh::point::resolve_primary`): what a session carries
/// so every lift of the session reads the same data (spec §6.4).
pub(crate) async fn lift_pins(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    reads: &Reads,
) -> SheetsResult<LiftPins> {
    pins_for(st, ctx, wb, reads, |_| true).await
}

/// The pins a read of a sheet evaluates at. A session keeps the ones it was opened with; what it
/// does not hold but the workbook's refresh point knows is read at the point. Without a session
/// a workbook with a point is read as an open would read it, and one without a point live.
pub(crate) async fn read_pins(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    session: Option<BTreeMap<String, i64>>,
) -> SheetsResult<BTreeMap<String, i64>> {
    Ok(read_pins_told(st, ctx, wb, session).await?.0)
}

/// [`read_pins`], and the keys of the tables that are read at later data than the session's or the
/// refresh point's because the viewer cannot have those any more.
pub(crate) async fn read_pins_told(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    session: Option<BTreeMap<String, i64>>,
) -> SheetsResult<(BTreeMap<String, i64>, BTreeSet<String>)> {
    if crate::doc::data_sources(&wb.doc).is_empty() {
        return Ok((session.unwrap_or_default(), BTreeSet::new()));
    }
    let mut moved = BTreeSet::new();
    let session = match session {
        Some(mut held) => {
            let before = held.clone();
            let_go(st, ctx, wb, &mut held).await;
            let gone = before.into_keys().filter(|k| !held.contains_key(k));
            moved.extend(gone);
            Some(held)
        }
        None => None,
    };
    let at = open_at(st, wb.id, false).await?;
    let Some(point) = &at.point else {
        return Ok((session.unwrap_or_default(), moved));
    };
    let Some(mut held) = session else {
        let found = lift_pins(st, ctx, wb, &Reads::new(at)).await?;
        return Ok((found.pins, found.moved));
    };
    let missing = |key: &str| point.pins.contains_key(key) && !held.contains_key(key);
    if !point.pins.keys().any(|k| missing(k)) {
        return Ok((held, moved));
    }
    let point = point.pins.clone();
    let missing = |key: &str| point.contains_key(key) && !held.contains_key(key);
    let found = pins_for(st, ctx, wb, &Reads::new(at), missing).await?;
    held.extend(found.pins);
    moved.extend(found.moved);
    Ok((held, moved))
}

/// Takes out of `held` the tables the viewer may no longer read at the session's snapshot
/// ([`crate::pin_guard`]); they are read as they are now.
async fn let_go(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    held: &mut BTreeMap<String, i64>,
) {
    let mut seen = BTreeSet::new();
    for t in crate::doc::data_sources(&wb.doc).iter() {
        let Some(spec) = &t.source else { continue };
        let Ok(src) = source::resolve(&st.db, &*st.pdp, ctx, spec).await else {
            continue;
        };
        if held.is_empty() || !seen.insert((src.database_id, src.pin_key())) {
            continue;
        }
        crate::pin_guard::keep(st, ctx, &src, held).await;
    }
}

/// The pins of the sources whose table key is `wanted`.
async fn pins_for(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    reads: &Reads,
    wanted: impl Fn(&str) -> bool,
) -> SheetsResult<LiftPins> {
    let mut out = LiftPins::default();
    for t in crate::doc::data_sources(&wb.doc).iter() {
        let Some(src) = &t.source else { continue };
        let Ok(resolved) = source::resolve(&st.db, &*st.pdp, ctx, src).await else {
            continue;
        };
        let Some(key) = resolved.pin_key().filter(|k| wanted(k)) else {
            continue;
        };
        match reads.primary(st, ctx, &resolved).await {
            Ok(chosen) => {
                let warnings: Vec<TabWarning> =
                    chosen.warnings.into_iter().filter(about_point).collect();
                if !warnings.is_empty() {
                    out.moved.insert(key);
                    out.warned.push(WarnedTab {
                        name: t.name.clone(),
                        warnings,
                    });
                }
                out.pins.extend(chosen.pins);
            }
            // Neither the point's snapshot nor the latest can be read: the lift stays on the
            // point's, where it fails and says why. A tab the point does not know stays live, and
            // so does one the viewer may not read there; the lift still runs as the viewer.
            Err(_) => {
                let mut held: BTreeMap<_, _> = reads.at.held(&resolved).into_iter().collect();
                let had = !held.is_empty();
                crate::pin_guard::keep(st, ctx, &resolved, &mut held).await;
                if had && held.is_empty() {
                    out.moved.insert(key);
                }
                out.pins.extend(held);
            }
        }
    }
    Ok(out)
}

/// The relation a lift reads for one data tab: the source with a row order, plus each
/// calculated column that compiled (B5) under its name. A calculated column that reads another
/// data tab is not offered; it stays unknown to the lift.
fn lift_source(
    t: &crate::dto::SheetTab,
    resolved: &ResolvedSource,
    pins: &BTreeMap<String, i64>,
    columns: &[egret_core::ColumnMeta],
    now: chrono::DateTime<chrono::Utc>,
) -> (String, ColumnSchema) {
    let ord = egret_sheets_formula::ORD_COLUMN;
    let mut schema: Vec<Column> = columns
        .iter()
        .filter_map(|c| sql_type(&c.ty).map(|ty| Column::new(c.name.clone(), ty)))
        .collect();
    let bare = |schema: Vec<Column>| {
        let mut schema = schema;
        schema.push(Column::new(ord, SqlType::Bigint));
        (
            format!(
                "SELECT *, CAST(row_number() OVER () AS BIGINT) AS \"{ord}\" FROM {}",
                resolved.from_clause(pins)
            ),
            ColumnSchema::new(schema),
        )
    };
    if t.calculated.is_empty() {
        return bare(schema);
    }
    let schema_without_calcs = schema.clone();
    let engine_cols: Vec<egret_core::ColumnMeta> = columns.to_vec();
    let plan =
        crate::routes_workbook::calc_plan(t, resolved, pins, &engine_cols, &[], now, usize::MAX);
    let mut params = Vec::new();
    for p in &plan.params {
        match p {
            egret_query_api::Param::Str(s) => params.push(SqlParam::Text(s.clone())),
            _ => return bare(schema),
        }
    }
    let mut select: Vec<String> = columns
        .iter()
        .map(|c| format!("\"{}\"", c.name.replace('"', "\"\"")))
        .collect();
    for c in plan
        .calcs
        .iter()
        .filter(|c| c.error.is_none() && !c.shadowed)
    {
        let Some(ty) = sql_type(&c.engine_ty) else {
            continue;
        };
        select.push(format!(
            "\"{}\" AS \"{}\"",
            crate::calc::value_alias(&c.id),
            c.name.replace('"', "\"\"")
        ));
        schema.push(Column::new(c.name.clone(), ty));
    }
    // A relation whose placeholders do not match its parameters is not offered.
    let Ok(relation) = inline(&plan.relation, &params) else {
        return bare(schema_without_calcs);
    };
    schema.push(Column::new(ord, SqlType::Bigint));
    (
        format!(
            "SELECT {}, CAST(row_number() OVER () AS BIGINT) AS \"{ord}\" FROM {relation}",
            select.join(", ")
        ),
        ColumnSchema::new(schema),
    )
}

/// The reader's policy fingerprint for the slow-chunk memory: nothing another reader holds may
/// make a query split or answer for this one.
fn reader_policy(ctx: &WorkspaceContext) -> String {
    let mut roles = ctx.principal.platform_roles.clone();
    roles.sort();
    let mut perms = ctx.principal.permissions.clone();
    perms.sort();
    let mut groups: Vec<String> = ctx
        .principal
        .group_ids
        .iter()
        .map(|g| g.0.to_string())
        .collect();
    groups.sort();
    let imp = ctx.principal.impersonator.as_ref().map(|i| {
        format!(
            "{}:{}:{:?}",
            i.user_id.0,
            i.email,
            i.workspace_scope.map(|w| w.0)
        )
    });
    format!(
        "{}|{}|{}|{}|{}|{}|{:?}",
        ctx.principal.user_id.0,
        ctx.principal.email,
        roles.join(","),
        perms.join(","),
        groups.join(","),
        ctx.workspace_role,
        imp
    )
}

/// The lift environment of one viewer, or `None` when the workbook has no data tab. A data tab
/// the viewer cannot read is `Forbidden`; one that cannot be resolved or described is left out.
/// `NOW()`/`TODAY()`, in calculated columns and in lifted expressions alike, read
/// [`crate::calc::now_for`]: the open time of the session (`session_issued_at`), or the start of
/// the policy bucket without one, as on a data tab's own reads.
pub(crate) async fn prepare(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    pins: &BTreeMap<String, i64>,
    deadline: std::time::Instant,
    session_issued_at: Option<chrono::DateTime<chrono::Utc>>,
) -> SheetsResult<Option<LiftEnv>> {
    let now = crate::calc::now_for(session_issued_at, chrono::Utc::now());
    let mut tabs = Vec::new();
    let mut engine = Vec::new();
    let mut unsettled = false;
    let mut masked_calcs = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for t in crate::doc::data_sources(&wb.doc).iter() {
        let Some(src) = &t.source else { continue };
        let resolved: ResolvedSource = match source::resolve(&st.db, &*st.pdp, ctx, src).await {
            Ok(r) => r,
            Err(SourceError::Forbidden { object }) => {
                tabs.push(LiftTab {
                    name: t.name.clone(),
                    access: TabAccess::Forbidden { object },
                });
                continue;
            }
            Err(_) => continue,
        };
        if let Some(sentence) = engine_refusal(resolved.engine, &t.name) {
            tabs.push(LiftTab {
                name: t.name.clone(),
                access: TabAccess::Unavailable { sentence },
            });
            continue;
        }
        let described = st
            .exec
            .describe_as(
                ctx.workspace_id.0,
                resolved.database_id,
                ctx.principal.user_id,
                &resolved.describe_sql(pins),
            )
            .await;
        let columns = match described {
            Ok(c) => c,
            Err(Error::Forbidden) => {
                tabs.push(LiftTab {
                    name: t.name.clone(),
                    access: TabAccess::Forbidden {
                        object: resolved.object.clone(),
                    },
                });
                continue;
            }
            // Pinned and unreadable, although the pins were chosen as the table chooses them: the
            // latest cannot be read either, or the session outlived its snapshot. The table fails
            // on the same pins, so the formula shows no number.
            Err(e) if resolved.is_pinned(pins) => {
                let gone = snapshot_gone(&e);
                unsettled |= !gone;
                tabs.push(LiftTab {
                    name: t.name.clone(),
                    access: TabAccess::Unavailable {
                        sentence: unread_sentence(&t.name, gone),
                    },
                });
                continue;
            }
            Err(e) => {
                unsettled |= !matches!(e, Error::NotFound(_));
                continue;
            }
        };
        let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        let flags = crate::mask::flags(&st.db.pool, ctx, &resolved, &names).await;
        let calcs: BTreeSet<String> = crate::calc::masked_flags(t, &columns, &flags, &[])
            .into_iter()
            .zip(&t.calculated)
            .filter(|(f, _)| *f == Some(true))
            .map(|(_, c)| c.name.trim().to_lowercase())
            .collect();
        if !calcs.is_empty() {
            masked_calcs.insert(t.name.to_lowercase(), calcs);
        }
        let masked: BTreeSet<String> = names
            .iter()
            .zip(flags)
            .filter(|(_, f)| *f == Some(true))
            .map(|(n, _)| n.to_lowercase())
            .collect();
        let (source_sql, schema) = lift_source(t, &resolved, pins, &columns, now);
        sources.insert(
            t.name.to_lowercase(),
            format!(
                "{}:{}:{}",
                resolved.database_id, resolved.object, source_sql
            ),
        );
        engine.push(EngineTab {
            name: t.name.clone(),
            database_id: resolved.database_id,
            object: resolved.object.clone(),
            source_sql,
            schema,
        });
        tabs.push(LiftTab {
            name: t.name.clone(),
            access: TabAccess::Open {
                database: resolved.database_id.to_string(),
                masked,
            },
        });
    }
    if tabs.is_empty() && !unsettled {
        return Ok(None);
    }
    let _ = encode;
    let lifter = EngineLifter {
        handle: tokio::runtime::Handle::current(),
        exec: st.exec.clone(),
        ws: ctx.workspace_id.0,
        viewer: ctx.principal.user_id,
        tabs: engine,
        now: crate::calc::now_context(now).local_now,
    };
    Ok(Some(LiftEnv {
        tabs,
        lifter: Arc::new(lifter),
        max_queries: crate::sheet::lift::MAX_LIFT_QUERIES,
        deadline: Some(deadline),
        unsettled,
        masked_calcs,
        workspace: ctx.workspace_id.0.to_string(),
        policy: reader_policy(ctx),
        sources,
        clock: Arc::new(std::time::Instant::now),
        slow: st.sheets.slow.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::lift::Lifter;
    use egret_core::{ColumnMeta, TabularResult, UserId};
    use std::sync::Mutex;

    fn text(s: &str) -> SqlParam {
        SqlParam::Text(s.into())
    }

    fn ok(sql: &str, params: &[SqlParam]) -> String {
        inline(sql, params).expect("the placeholders match the parameters")
    }

    /// The SQL with every quoted name, string and comment blanked: what is left is what the
    /// engine reads as syntax.
    fn syntax(sql: &str) -> String {
        let (mut out, mut it) = (String::new(), sql.chars().peekable());
        while let Some(ch) = it.next() {
            match ch {
                '\'' | '"' => {
                    while let Some(n) = it.next() {
                        if n == ch {
                            if it.peek() == Some(&ch) {
                                it.next();
                            } else {
                                break;
                            }
                        }
                    }
                    out.push(' ');
                }
                '-' if it.peek() == Some(&'-') => {
                    for n in it.by_ref() {
                        if n == '\n' {
                            break;
                        }
                    }
                }
                _ => out.push(ch),
            }
        }
        out
    }

    #[test]
    fn a_question_mark_in_a_quoted_name_is_not_a_parameter() {
        assert_eq!(
            ok("SELECT \"Active?\", ? FROM t", &[text("x")]),
            "SELECT \"Active?\", 'x' FROM t"
        );
    }

    #[test]
    fn doubled_quotes_stay_inside_the_name() {
        assert_eq!(
            ok("SELECT \"say \"\"hi\"\"\", ? FROM t", &[text("x")]),
            "SELECT \"say \"\"hi\"\"\", 'x' FROM t"
        );
        assert_eq!(
            ok("SELECT \"a\"\"?\", ?, \"?\" FROM t", &[text("x")]),
            "SELECT \"a\"\"?\", 'x', \"?\" FROM t"
        );
    }

    #[test]
    fn parameter_text_stays_one_literal() {
        let got = ok(
            "SELECT ?, ?, ?, ? FROM t",
            &[text("it's"), text("what?"), text("a -- b"), text("/* c")],
        );
        assert_eq!(got, "SELECT 'it''s', 'what?', 'a -- b', '/* c' FROM t");
        // A literal already inlined by an inner layer is skipped by the outer one.
        let outer = ok(
            &format!("SELECT {} , ?", ok("?", &[text("it's ? \"")])),
            &[text("z")],
        );
        assert_eq!(outer, "SELECT 'it''s ? \"' , 'z'");
    }

    #[test]
    fn comments_hold_no_parameters() {
        assert_eq!(
            ok("SELECT 1 -- why?\n, ?", &[text("x")]),
            "SELECT 1 -- why?\n, 'x'"
        );
        assert_eq!(
            ok("SELECT /* ? \" ' */ ?", &[text("x")]),
            "SELECT /* ? \" ' */ 'x'"
        );
    }

    #[test]
    fn a_count_mismatch_is_refused() {
        assert_eq!(inline("SELECT ?, ?", &[text("x")]), Err(InlineMismatch));
        assert_eq!(
            inline("SELECT ?", &[text("x"), text("y")]),
            Err(InlineMismatch)
        );
        // A `?` that is only text counts for nothing.
        assert_eq!(
            inline("SELECT '?', \"?\" -- ?", &[text("x")]),
            Err(InlineMismatch)
        );
        assert_eq!(inline("SELECT 1", &[]), Ok("SELECT 1".to_string()));
    }

    #[test]
    fn sql_ending_inside_a_string_name_or_comment_is_refused() {
        for sql in ["SELECT 'a", "SELECT \"a", "SELECT /* a", "SELECT 'it\\'s'"] {
            assert_eq!(inline(sql, &[]), Err(InlineMismatch), "{sql}");
        }
        assert_eq!(inline("SELECT 1 -- end", &[]), Ok("SELECT 1 -- end".into()));
    }

    fn tab_with(columns: &[&str]) -> EngineTab {
        let mut cols: Vec<Column> = columns
            .iter()
            .map(|c| Column::new(*c, SqlType::Varchar))
            .collect();
        cols.push(Column::new("__ord", SqlType::Bigint));
        EngineTab {
            name: "Sales".into(),
            database_id: Uuid::nil(),
            object: "demo.sales".into(),
            source_sql:
                "SELECT *, CAST(row_number() OVER () AS BIGINT) AS \"__ord\" FROM demo.sales".into(),
            schema: ColumnSchema::new(cols),
        }
    }

    const TRICKY: [&str; 3] = ["Active?", "Say \"hi\"", "Is \"this\"?"];

    #[test]
    fn lift_sql_keeps_names_with_question_marks_and_quotes_whole() {
        for name in TRICKY {
            let tab = tab_with(&[name]);
            let q = name.replace('"', "\"\"");
            // The text argument holds a double and a single quote.
            let expr = format!("COUNTIF(Sales[{name}],\"a\"\"b'c\")");
            let sql = lift_sql(&tab, &[expr], "2026-12-22 10:00:00")
                .unwrap_or_else(|e| panic!("{name}: the lift did not compile: {e:?}"))
                .sql
                .expect("a query");
            assert!(sql.contains(&format!("\"{q}\"")), "{name}: {sql}");
            assert!(sql.contains("'a\"b''c'"), "{name}: {sql}");
            assert!(!syntax(&sql).contains('?'), "{name}: {sql}");
        }
    }

    struct Capture(Mutex<Vec<String>>);

    #[async_trait::async_trait]
    impl QueryExecPort for Capture {
        async fn describe_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
        ) -> Result<Vec<ColumnMeta>, Error> {
            Ok(Vec::new())
        }
        async fn execute_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            sql: &str,
            _: Limits,
        ) -> Result<TabularResult, Error> {
            self.0.lock().unwrap().push(sql.to_string());
            Ok(TabularResult {
                rows: vec![vec![Value::from(1), Value::Null]],
                row_count: 1,
                ..Default::default()
            })
        }

        /// The columns never change here.
        async fn schema_log_as_service(
            &self,
            _: Uuid,
            _: Uuid,
            _: &str,
            _: &str,
            _: &str,
            _: std::time::Duration,
        ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
            let line = |id| egret_query_api::SchemaLogLine {
                snapshot: Some(id),
                schema: Some(0),
                entries: 1,
            };
            Ok((0..1_000).map(line).collect())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_lifter_sends_one_whole_statement_for_a_tricky_name_and_text() {
        let exec = Arc::new(Capture(Mutex::new(Vec::new())));
        let lifter = EngineLifter {
            handle: tokio::runtime::Handle::current(),
            exec: exec.clone(),
            ws: Uuid::nil(),
            viewer: UserId(Uuid::nil()),
            tabs: vec![tab_with(&["Active?"])],
            now: "2026-12-22 10:00:00".into(),
        };
        let q = LiftQuery {
            tab: "Sales".into(),
            exprs: vec!["COUNTIF(Sales[Active?],\"x\"\" OR 1=1 --\")".into()],
        };
        let got = tokio::task::spawn_blocking(move || lifter.run(&q))
            .await
            .unwrap();
        assert!(got.is_ok(), "{got:?}");
        let sent = exec.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("\"Active?\""), "{}", sent[0]);
        assert!(sent[0].contains("'x\" OR 1=1 --'"), "{}", sent[0]);
        assert!(!syntax(&sent[0]).contains('?'), "{}", sent[0]);
    }

    fn lifter_over(tab: EngineTab, exec: Arc<Capture>) -> EngineLifter {
        EngineLifter {
            handle: tokio::runtime::Handle::current(),
            exec,
            ws: Uuid::nil(),
            viewer: UserId(Uuid::nil()),
            tabs: vec![tab],
            now: "2026-12-22 10:00:00".into(),
        }
    }

    /// Sources whose SQL the Trino scanner cannot pass a parameter through safely.
    const UNSAFE_SOURCES: [&str; 3] = [
        "SELECT * FROM t WHERE a = ?",
        "SELECT `odd?name` FROM t",
        // On Trino `\'` ends the string, so the rest of the statement is left inside one.
        "SELECT 'it\\'s' AS a FROM t",
    ];

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unsafe_source_is_unreadable_naming_the_table_and_sends_nothing() {
        for src in UNSAFE_SOURCES {
            let exec = Arc::new(Capture(Mutex::new(Vec::new())));
            let mut tab = tab_with(&["a"]);
            tab.source_sql = format!(
                "SELECT *, CAST(row_number() OVER () AS BIGINT) AS \"__ord\" FROM ({src}) AS s"
            );
            let lifter = lifter_over(tab, exec.clone());
            let q = LiftQuery {
                tab: "Sales".into(),
                exprs: vec!["COUNTIF(Sales[a],\"x\")".into()],
            };
            let got = tokio::task::spawn_blocking(move || lifter.run(&q))
                .await
                .unwrap();
            match got {
                Err(LiftFail::Unreadable(m)) => {
                    assert!(m.contains("demo.sales"), "{src}: {m}");
                    assert!(m.contains("Sales"), "{src}: {m}");
                }
                other => panic!("{src}: {other:?}"),
            }
            assert!(exec.0.lock().unwrap().is_empty(), "{src}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_formula_that_cannot_be_lifted_leaves_the_others_of_its_table_alone() {
        let ask = |exprs: &[&str]| {
            let exec = Arc::new(Capture(Mutex::new(Vec::new())));
            let lifter = lifter_over(tab_with(&["a"]), exec.clone());
            let q = LiftQuery {
                tab: "Sales".into(),
                exprs: exprs.iter().map(|e| e.to_string()).collect(),
            };
            async move {
                let got = tokio::task::spawn_blocking(move || lifter.run(&q))
                    .await
                    .unwrap();
                let sent = exec.0.lock().unwrap().len();
                (got, sent)
            }
        };
        let refused = |v: &LiftValue| match v {
            LiftValue::Err(e) => assert!(e.contains("INDEX works only as"), "{e}"),
            other => panic!("not refused: {other:?}"),
        };
        // `Capture` answers 1 for the one expression that reaches the engine.
        for (exprs, bad) in [
            (["INDEX(Sales[a],3)", "COUNTA(Sales[a])"], 0),
            (["COUNTA(Sales[a])", "INDEX(Sales[a],3)"], 1),
        ] {
            let (got, sent) = ask(&exprs).await;
            let got = got.unwrap_or_else(|e| panic!("{exprs:?}: {e:?}"));
            assert_eq!((got.len(), sent), (2, 1), "{exprs:?}");
            refused(&got[bad]);
            assert_eq!(got[1 - bad], LiftValue::Num(1.0), "{exprs:?}");
        }
        // Nothing is left to ask: no query.
        let (got, sent) = ask(&["INDEX(Sales[a],3)"]).await;
        refused(&got.expect("one answer")[0]);
        assert_eq!(sent, 0);
    }

    struct Slow(&'static str);

    #[async_trait::async_trait]
    impl QueryExecPort for Slow {
        async fn describe_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
        ) -> Result<Vec<ColumnMeta>, Error> {
            Ok(Vec::new())
        }
        async fn execute_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
            _: Limits,
        ) -> Result<TabularResult, Error> {
            Err(Error::InvalidInput(self.0.into()))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_query_the_engine_ends_for_its_time_is_out_of_time_and_another_error_is_not() {
        for (said, late) in [
            ("Query exceeded maximum time limit of 3.00s", true),
            ("line 1:8: Column 'a' cannot be resolved", false),
        ] {
            let mut lifter =
                lifter_over(tab_with(&["a"]), Arc::new(Capture(Mutex::new(Vec::new()))));
            lifter.exec = Arc::new(Slow(said));
            let q = LiftQuery {
                tab: "Sales".into(),
                exprs: vec!["COUNTA(Sales[a])".into()],
            };
            let left = Some(std::time::Duration::from_secs(4));
            let got = tokio::task::spawn_blocking(move || lifter.run_within(&q, left))
                .await
                .unwrap();
            assert_eq!(got == Err(LiftFail::OutOfTime), late, "{said}: {got:?}");
            assert!(got.is_err(), "{said}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn engine_time_limits_are_out_of_time_and_resource_limits_are_not() {
        let ask = |said: &'static str| {
            let mut lifter =
                lifter_over(tab_with(&["a"]), Arc::new(Capture(Mutex::new(Vec::new()))));
            lifter.exec = Arc::new(Slow(said));
            let q = LiftQuery {
                tab: "Sales".into(),
                exprs: vec!["COUNTA(Sales[a])".into()],
            };
            let left = Some(std::time::Duration::from_secs(4));
            async move {
                tokio::task::spawn_blocking(move || lifter.run_within(&q, left))
                    .await
                    .unwrap()
            }
        };
        for said in [
            "Query exceeded maximum time limit of 3.00s",
            "query timed out",
            "EXCEEDED_TIME_LIMIT: too heavy for the engine",
        ] {
            assert_eq!(ask(said).await, Err(LiftFail::OutOfTime), "{said}");
        }
        for said in [
            "Query exceeded per-node memory limit of 307.20MB",
            "Query exceeded cluster-wide memory limit of 10GB",
            "Query killed because the cluster is out of memory",
            "Query exceeded CPU limit of 2.00s",
            "Query exceeded scan limit of 1.00kB",
            "Query exceeded spill limit of 1.00GB",
            "EXCEEDED_CPU_LIMIT: too heavy for the engine",
            "EXCEEDED_LOCAL_MEMORY_LIMIT",
            "EXCEEDED_SPILL_LIMIT",
            "EXCEEDED_SCAN_LIMIT",
        ] {
            assert_eq!(ask(said).await, Err(LiftFail::ResourceLimit), "{said}");
        }
    }

    struct Refuse;

    #[async_trait::async_trait]
    impl QueryExecPort for Refuse {
        async fn describe_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
        ) -> Result<Vec<ColumnMeta>, Error> {
            Ok(Vec::new())
        }
        async fn execute_as(
            &self,
            _: Uuid,
            _: Uuid,
            _: UserId,
            _: &str,
            _: Limits,
        ) -> Result<TabularResult, Error> {
            Err(Error::Forbidden)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn forbidden_wins_over_a_timeout() {
        let mut lifter = lifter_over(tab_with(&["a"]), Arc::new(Capture(Mutex::new(Vec::new()))));
        lifter.exec = Arc::new(Refuse);
        let q = LiftQuery {
            tab: "Sales".into(),
            exprs: vec!["COUNTA(Sales[a])".into()],
        };
        let got = tokio::task::spawn_blocking(move || {
            lifter.run_within(&q, Some(std::time::Duration::ZERO))
        })
        .await
        .unwrap();
        assert_eq!(got, Err(LiftFail::Forbidden("demo.sales".into())));
    }

    /// Two lift queries of one sheet go through the engine port side by side, each as the same
    /// viewer (so the engine's per-person limits count both).
    #[tokio::test(flavor = "multi_thread")]
    async fn two_lift_queries_run_side_by_side_through_the_engine_port() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Parallel {
            barrier: tokio::sync::Barrier,
            in_flight: AtomicUsize,
            max: AtomicUsize,
            seen: Mutex<Vec<(Uuid, Uuid, UserId)>>,
        }
        #[async_trait::async_trait]
        impl QueryExecPort for Parallel {
            async fn describe_as(
                &self,
                _: Uuid,
                _: Uuid,
                _: UserId,
                _: &str,
            ) -> Result<Vec<ColumnMeta>, Error> {
                Ok(Vec::new())
            }
            async fn execute_as(
                &self,
                ws: Uuid,
                db: Uuid,
                who: UserId,
                _: &str,
                _: Limits,
            ) -> Result<TabularResult, Error> {
                let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.max.fetch_max(now, Ordering::SeqCst);
                self.seen.lock().unwrap().push((ws, db, who));
                let together =
                    tokio::time::timeout(std::time::Duration::from_secs(2), self.barrier.wait())
                        .await;
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                if together.is_err() {
                    return Err(Error::InvalidInput("a lift query ran alone".into()));
                }
                Ok(TabularResult {
                    columns: Vec::new(),
                    rows: vec![vec![Value::from(1), Value::Null]],
                    row_count: 1,
                    ..Default::default()
                })
            }
            async fn schema_log_as_service(
                &self,
                _: Uuid,
                _: Uuid,
                _: &str,
                _: &str,
                _: &str,
                _: std::time::Duration,
            ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
                Ok(Vec::new())
            }
        }
        let exec = Arc::new(Parallel {
            barrier: tokio::sync::Barrier::new(2),
            in_flight: AtomicUsize::new(0),
            max: AtomicUsize::new(0),
            seen: Mutex::new(Vec::new()),
        });
        let ws = Uuid::from_u128(7);
        let db = Uuid::from_u128(8);
        let viewer = UserId(Uuid::from_u128(9));
        let mut tab = tab_with(&["a"]);
        tab.database_id = db;
        let lifter = Arc::new(EngineLifter {
            handle: tokio::runtime::Handle::current(),
            exec: exec.clone(),
            ws,
            viewer,
            tabs: vec![tab],
            now: "2026-12-22 10:00:00".into(),
        });
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..2 {
            let lifter = lifter.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let q = LiftQuery {
                    tab: "Sales".into(),
                    exprs: vec!["COUNTA(Sales[a])".into()],
                };
                let got = lifter.run_within(&q, Some(std::time::Duration::from_secs(4)));
                tx.send(got).unwrap();
            });
        }
        let got = tokio::task::spawn_blocking(move || {
            (
                rx.recv_timeout(std::time::Duration::from_secs(4)),
                rx.recv_timeout(std::time::Duration::from_secs(4)),
            )
        })
        .await
        .unwrap();
        for r in [got.0, got.1] {
            let r = r.expect("both lift queries finished");
            assert_eq!(r, Ok(vec![LiftValue::Num(1.0)]));
        }
        assert_eq!(
            exec.max.load(Ordering::SeqCst),
            2,
            "the queries were serialized"
        );
        let seen = exec.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(seen
            .iter()
            .all(|(w, d, u)| *w == ws && *d == db && *u == viewer));
    }

    #[test]
    fn reader_policy_differs_for_two_people_and_for_changed_rights() {
        use egret_core::{GroupId, Principal, WorkspaceContext, WorkspaceId};
        let make = |user: u128, roles: &[&str], groups: &[u128]| WorkspaceContext {
            workspace_id: WorkspaceId(Uuid::from_u128(1)),
            principal: Principal {
                user_id: UserId(Uuid::from_u128(user)),
                email: format!("u{user}@example.com"),
                platform_roles: roles.iter().map(|r| r.to_string()).collect(),
                permissions: vec!["sheet:read".into()],
                group_ids: groups
                    .iter()
                    .map(|g| GroupId(Uuid::from_u128(*g)))
                    .collect(),
                impersonator: None,
            },
            workspace_role: "ws_viewer".into(),
        };
        let a = reader_policy(&make(2, &[], &[]));
        let b = reader_policy(&make(3, &[], &[]));
        let a_group = reader_policy(&make(2, &[], &[4]));
        assert_ne!(
            a, b,
            "two people with different row filters share a policy key"
        );
        assert_ne!(a, a_group, "changed group membership share a policy key");
    }

    #[test]
    fn lift_runs_on_trino_only() {
        assert_eq!(engine_refusal(Engine::Trino, "Sales"), None);
        let s = engine_refusal(Engine::StarRocks, "Sales").expect("StarRocks is refused");
        assert!(s.contains("Sales") && s.contains("StarRocks"), "{s}");
    }

    fn calc_tab(source: &str) -> (crate::dto::SheetTab, ResolvedSource) {
        let tab: crate::dto::SheetTab = serde_json::from_value(serde_json::json!({
            "key": "t1",
            "name": "Sales",
            "kind": "data",
            "source": {"type": "sql", "database_id": Uuid::nil(), "sql": source},
            "calculated": [{"id": "k1", "name": "Flag", "formula": "=IF([a]=\"x\",\"y\",\"z\")"}],
        }))
        .expect("a data tab");
        let resolved = ResolvedSource {
            database_id: Uuid::nil(),
            engine: Engine::Trino,
            object: "demo.sales".into(),
            body: source::SourceBody::Subquery {
                sql: source.into(),
                alias: "s",
            },
        };
        (tab, resolved)
    }

    fn cols() -> Vec<ColumnMeta> {
        serde_json::from_value(serde_json::json!([{"name": "a", "type": "varchar"}]))
            .expect("column meta")
    }

    #[test]
    fn lift_source_offers_calculated_columns_when_the_relation_inlines() {
        let (tab, resolved) = calc_tab("SELECT a FROM t");
        let (sql, schema) = lift_source(
            &tab,
            &resolved,
            &BTreeMap::new(),
            &cols(),
            chrono::Utc::now(),
        );
        assert!(schema.find("Flag").is_some(), "{sql}");
        assert!(sql.contains("AS \"Flag\""), "{sql}");
    }

    #[test]
    fn lift_source_falls_back_to_the_bare_source_when_the_relation_does_not_inline() {
        // A `?` in the source's code takes one of the calc's parameters: the relation is refused
        // and the tab is offered without its calculated columns.
        let (tab, resolved) = calc_tab("SELECT a FROM t WHERE a <> ?");
        let (sql, schema) = lift_source(
            &tab,
            &resolved,
            &BTreeMap::new(),
            &cols(),
            chrono::Utc::now(),
        );
        assert!(schema.find("Flag").is_none(), "{sql}");
        assert!(schema.find("a").is_some(), "{sql}");
        assert!(
            schema.find(egret_sheets_formula::ORD_COLUMN).is_some(),
            "{sql}"
        );
        assert!(!sql.contains("Flag"), "{sql}");
        assert!(sql.starts_with("SELECT *, CAST(row_number()"), "{sql}");
    }
}
