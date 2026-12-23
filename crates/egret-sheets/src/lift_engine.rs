//! The engine side of the data-tab lift (S2 spec §6.4, §6.5): every lifted expression runs
//! through `execute_as` as the viewer, so the viewer's row filters and masks apply.
//!
//! One query per data tab per round: the formula crate compiles the expressions as calculated
//! columns of a one-row carrier tab that reads the data tab as a lookup tab, and the result is
//! one row of `(value, error)` pairs. The engine takes no bound parameters, so the compiler's
//! text parameters are inlined as escaped string literals here, outside any quote.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egret_core::{Error, WorkspaceContext};
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets_formula::errors::{encode, ErrorCode, Reason};
use egret_sheets_formula::{
    compile_tab, CalcColumnDef, Column, ColumnSchema, Dialect, LookupTabInput, NowContext,
    SqlParam, SqlType, TabInput,
};
use serde_json::Value;
use uuid::Uuid;

use crate::dto::{TabKind, Workbook};
use crate::routes_workbook::{current_snapshot, SheetsApiState, SheetsResult};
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

/// Replaces each `?` outside a single-quoted string with the next parameter as a literal.
pub fn inline(sql: &str, params: &[SqlParam]) -> String {
    let mut it = params.iter();
    let mut out = String::with_capacity(sql.len() + 32);
    let mut quoted = false;
    for ch in sql.chars() {
        match ch {
            '\'' => {
                quoted = !quoted;
                out.push(ch);
            }
            '?' if !quoted => match it.next() {
                Some(SqlParam::Text(s)) => {
                    out.push('\'');
                    out.push_str(&s.replace('\'', "''"));
                    out.push('\'');
                }
                None => out.push(ch),
            },
            _ => out.push(ch),
        }
    }
    out
}

/// The SQL of one lift query (without the outer select), and the expression columns.
pub fn lift_sql(tab: &EngineTab, exprs: &[String], now: &str) -> Option<(String, Vec<SqlType>)> {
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
    for c in &t.columns {
        select.push(format!("\"{}\"", c.v_alias));
        select.push(format!("\"{}\"", c.e_alias));
    }
    if select.len() != exprs.len() * 2 {
        return None;
    }
    let tys = t.columns.iter().map(|c| c.ty).collect();
    Some((
        format!(
            "SELECT {} FROM ({}) LIMIT {LIFT_MAX_ROWS}",
            select.join(", "),
            inline(&t.sql, &t.params)
        ),
        tys,
    ))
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
        let Some((sql, tys)) = lift_sql(tab, &q.exprs, &self.now) else {
            return Err(LiftFail::Failed("the lift query did not compile".into()));
        };
        let res = self.handle.block_on(self.exec.execute_as(
            self.ws,
            tab.database_id,
            self.viewer,
            &sql,
            Limits {
                max_rows: LIFT_MAX_ROWS,
                // No query outlives the request that waits for it.
                timeout: remaining.map_or(LIFT_TIMEOUT, |r| r.min(LIFT_TIMEOUT)),
            },
        ));
        let res = match res {
            Ok(r) => r,
            Err(Error::Forbidden) => return Err(LiftFail::Forbidden(tab.object.clone())),
            Err(e) => return Err(LiftFail::Failed(e.to_string())),
        };
        let Some(row) = res.rows.first() else {
            return Err(LiftFail::Failed("the lift query returned no row".into()));
        };
        let mut out = Vec::with_capacity(q.exprs.len());
        for (i, ty) in tys.iter().enumerate() {
            let v = row.get(2 * i).unwrap_or(&Value::Null);
            let e = row.get(2 * i + 1).unwrap_or(&Value::Null);
            out.push(match e {
                Value::String(s) if !s.is_empty() => LiftValue::Err(s.clone()),
                _ => to_value(v, *ty),
            });
        }
        Ok(out)
    }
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

/// Snapshot pins for every data tab of the workbook the viewer can resolve: what a session
/// carries so every lift of the session reads the same data (spec §6.4).
pub(crate) async fn lift_pins(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
) -> SheetsResult<BTreeMap<String, i64>> {
    let mut pins = BTreeMap::new();
    for t in wb.doc.tabs.iter().filter(|t| t.kind == TabKind::Data) {
        let Some(src) = &t.source else { continue };
        let Ok(resolved) = source::resolve(&st.db, &*st.pdp, ctx, src).await else {
            continue;
        };
        // A pin that cannot be read leaves that tab live; the lift still runs as the viewer.
        if let Ok(Some((key, snap))) = current_snapshot(st, ctx, &resolved).await {
            pins.insert(key, snap);
        }
    }
    Ok(pins)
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
    schema.push(Column::new(ord, SqlType::Bigint));
    (
        format!(
            "SELECT {}, CAST(row_number() OVER () AS BIGINT) AS \"{ord}\" FROM {}",
            select.join(", "),
            inline(&plan.relation, &params)
        ),
        ColumnSchema::new(schema),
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
    for t in wb.doc.tabs.iter().filter(|t| t.kind == TabKind::Data) {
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
            Err(_) => continue,
        };
        let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        let flags = crate::mask::flags(&st.db.pool, ctx, &resolved, &names).await;
        let masked: BTreeSet<String> = names
            .iter()
            .zip(flags)
            .filter(|(_, f)| *f == Some(true))
            .map(|(n, _)| n.to_lowercase())
            .collect();
        let (source_sql, schema) = lift_source(t, &resolved, pins, &columns, now);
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
    if tabs.is_empty() {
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
    }))
}
