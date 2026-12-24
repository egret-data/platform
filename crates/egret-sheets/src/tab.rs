//! The engine side of count, summary, edge and the boundary index for one
//! opened tab (spec §6): turning a session's pinned source and the tab doc into
//! a [`ResolvedTab`], and running statements **as the viewer** through
//! `QueryExecPort::execute_as_with_params`, so engine row filters and column
//! masks apply to every statement. Filter values stay bound parameters.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::{ColumnMeta as EngineColumn, UserId};
use egret_query_api::{Limits, Param, QueryExecPort};
use serde_json::Value;
use uuid::Uuid;

use crate::calc::{self, CalcPlan};
use crate::dto::{SheetTab, ValidationError};
use crate::filters;
use crate::index::{self, BoundaryFetcher, BoundaryIndex, BoundaryIndexKey, PolicyFingerprint};
use crate::resolved::{ResolvedTab, TabQuery};
use crate::seek::{is_valid_decimal, is_valid_double, Literal, SortKey};
use crate::window::{base_type, column_type, is_orderable};

/// Rows any single count, summary or edge statement may return.
pub const TAB_QUERY_MAX_ROWS: usize = 10_000;
/// Per-statement timeout for count, summary and edge.
pub const TAB_QUERY_TIMEOUT: Duration = Duration::from_secs(60);
/// Boundary rows a build may return (`total / BOUNDARY_STEP`, so 2 billion rows).
pub const BOUNDARY_MAX_ROWS: usize = 200_000;

/// A tab resolved for the session's viewer, plus what the boundary index needs.
#[derive(Debug, Clone, PartialEq)]
pub struct TabPlan {
    pub resolved: ResolvedTab,
    /// Engine type of each sort key, in `resolved.keys` order.
    pub key_types: Vec<String>,
}

/// Resolve `tab` over its calculated relation (`calc.relation`, the pinned source when the tab
/// has no calculated column) with the engine's source columns: the type map, the total sort
/// order (`index::sort_keys`, tie-broken by `declared_key`, the source's proven unique key, else
/// every source column; a calculated column sorts by its rank, then its value) and the compiled,
/// bound filters. The relation's parameters come first in `filters.params`: every statement
/// reads `FROM <relation> WHERE <filters>`.
pub fn plan_tab(
    tab: &SheetTab,
    calc: &CalcPlan,
    engine_columns: &[EngineColumn],
    declared_key: &[String],
) -> Result<TabPlan, ValidationError> {
    let mut columns: HashMap<String, _> = engine_columns
        .iter()
        .map(|c| (c.name.clone(), column_type(&c.ty)))
        .collect();
    let unorderable: Vec<String> = engine_columns
        .iter()
        .filter(|c| !is_orderable(&c.ty))
        .map(|c| c.name.clone())
        .collect();
    // Stale sort keys and filters are skipped (S4 spec §4.7); `open` lists them.
    let sort = calc.compile_sort(&tab.sort)?.value;
    let names = calc.sortable_names(&sort);
    let keys = index::sort_keys(&sort, declared_key, &[], &names, &unorderable)?;
    let mut filters = filters::compile_with_calc(&tab.filters, &columns, &calc.calc_types())?.value;
    let mut params = calc.params.clone();
    params.append(&mut filters.params);
    filters.params = params;
    let key_types = keys
        .iter()
        .map(|k| {
            calc.columns
                .iter()
                .find(|c| c.name == k.column)
                .map(|c| c.ty.clone())
                .unwrap_or_default()
        })
        .collect();
    for c in calc.calcs.iter().filter(|c| !c.shadowed) {
        columns.insert(calc::value_alias(&c.id), column_type(&c.engine_ty));
        columns.insert(calc::rank_alias(&c.id), crate::dto::ColumnType::N);
    }
    Ok(TabPlan {
        resolved: ResolvedTab {
            source_sql: calc.relation.clone(),
            columns,
            keys,
            filters,
        },
        key_types,
    })
}

/// Whose index it is: the workspace and database the source lives in, the
/// workbook, and the viewer. Two scopes never share a cached index.
#[derive(Clone, Copy)]
pub struct IndexScope {
    pub workspace_id: Uuid,
    pub database_id: Uuid,
    pub workbook_id: Uuid,
    pub viewer: Uuid,
}

/// The cache key of the viewer's boundary index for this tab.
pub fn index_key(
    scope: IndexScope,
    tab: &SheetTab,
    source_sql: &str,
    pins: &BTreeMap<String, i64>,
    order: &[SortKey],
    calc: &str,
    now: DateTime<Utc>,
) -> BoundaryIndexKey {
    BoundaryIndexKey {
        workspace_id: scope.workspace_id,
        database_id: scope.database_id,
        workbook_id: scope.workbook_id,
        tab: tab.key.clone(),
        source_sql: source_sql.to_string(),
        sort: tab.sort.clone(),
        filters: tab.filters.clone(),
        viewer: scope.viewer,
        policy: PolicyFingerprint::fallback(now),
        snapshot_ids: pins.values().copied().collect(),
        order: order.iter().map(|k| k.column.clone()).collect(),
        calc: calc.to_string(),
    }
}

/// Where and as whom a tab's statements run.
#[derive(Clone)]
pub struct ViewerExec {
    pub exec: Arc<dyn QueryExecPort>,
    pub ws: Uuid,
    pub database_id: Uuid,
    pub viewer: UserId,
}

impl ViewerExec {
    async fn run(
        &self,
        sql: &str,
        params: &[Param],
        max_rows: usize,
        timeout: Duration,
    ) -> Result<Vec<Vec<Value>>, egret_core::Error> {
        self.exec
            .execute_as_with_params(
                self.ws,
                self.database_id,
                self.viewer,
                sql,
                params,
                Limits { max_rows, timeout },
            )
            .await
            .map(|r| r.rows)
    }
}

#[async_trait::async_trait]
impl TabQuery for ViewerExec {
    async fn query(
        &self,
        sql: &str,
        params: &[Param],
    ) -> Result<Vec<Vec<Value>>, egret_core::Error> {
        self.run(sql, params, TAB_QUERY_MAX_ROWS, TAB_QUERY_TIMEOUT)
            .await
    }
}

/// Builds a boundary index by running `crate::seek::boundary_index_sql` as
/// the viewer and reading back `<keys…>, rn, total`.
pub struct ViewerBoundaryFetcher {
    pub exec: ViewerExec,
    pub key_types: Vec<String>,
    pub step: u64,
    pub timeout: Duration,
}

#[async_trait::async_trait]
impl BoundaryFetcher for ViewerBoundaryFetcher {
    async fn fetch_boundaries(
        &self,
        sql: &str,
        params: &[Param],
        progress: &AtomicU8,
    ) -> Result<BoundaryIndex, String> {
        let rows = self
            .exec
            .run(sql, params, BOUNDARY_MAX_ROWS, self.timeout)
            .await
            .map_err(|e| format!("boundary index query failed: {e}"))?;
        let index = boundary_index_from_rows(&self.key_types, &rows, self.step)?;
        progress.store(100, Ordering::Relaxed);
        Ok(index)
    }
}

/// Parse boundary rows `<keys…>, rn, total, dup` (sorted by `rn`) into an index.
pub fn boundary_index_from_rows(
    key_types: &[String],
    rows: &[Vec<Value>],
    step: u64,
) -> Result<BoundaryIndex, String> {
    let width = key_types.len();
    let mut keys = Vec::with_capacity(rows.len());
    let mut dups = Vec::with_capacity(rows.len());
    let mut total = 0;
    for (i, row) in rows.iter().enumerate() {
        if row.len() < width + 3 {
            return Err(format!("boundary row {i} has {} cells", row.len()));
        }
        let rn = as_u64(&row[width]).ok_or_else(|| format!("boundary row {i}: bad rn"))?;
        if rn != i as u64 * step + 1 {
            return Err(format!("boundary row {i}: rn {rn} out of order"));
        }
        total = as_u64(&row[width + 1]).ok_or_else(|| format!("boundary row {i}: bad total"))?;
        let dup = as_u64(&row[width + 2]).ok_or_else(|| format!("boundary row {i}: bad dup"))?;
        // A run of equal rows cannot start before row 0.
        if dup > rn - 1 {
            return Err(format!("boundary row {i}: dup {dup} exceeds its ordinal"));
        }
        dups.push(dup);
        keys.push(
            key_types
                .iter()
                .zip(row)
                .map(|(ty, v)| literal_for(ty, v))
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    Ok(BoundaryIndex::new(keys, dups, total, step))
}

fn as_u64(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A typed seek literal for an engine value of `engine_type`. Numbers keep
/// their text (no float round trip) and must be plain numeric literals.
pub fn literal_for(engine_type: &str, v: &Value) -> Result<Literal, String> {
    if v.is_null() {
        return Ok(Literal::Null);
    }
    let t = base_type(engine_type);
    let text = text_of(v);
    let lit = match t.as_str() {
        "tinyint" | "smallint" | "integer" | "int" | "bigint" | "largeint" => Literal::Int(
            text.trim()
                .parse()
                .map_err(|_| format!("bad integer key {text:?}"))?,
        ),
        "decimal" | "decimalv2" | "decimal32" | "decimal64" | "decimal128" | "decimal256"
        | "numeric" => {
            if !is_valid_decimal(&text) {
                return Err(format!("bad decimal key {text:?}"));
            }
            Literal::Decimal(text)
        }
        "real" | "float" | "double" => {
            if !is_valid_double(&text) {
                return Err(format!("bad double key {text:?}"));
            }
            Literal::Double(text)
        }
        "boolean" | "bool" => match v {
            Value::Bool(b) => Literal::Bool(*b),
            _ => match text.as_str() {
                "true" => Literal::Bool(true),
                "false" => Literal::Bool(false),
                _ => return Err(format!("bad boolean key {text:?}")),
            },
        },
        "date" => Literal::Date(text),
        _ if t.starts_with("timestamp") || t == "datetime" => Literal::Timestamp(text),
        _ => Literal::Text(text),
    };
    Ok(lit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{FilterOp, FilterSpec, FrozenConfig, SortDir, SortSpec, TabKind, TabSource};
    use serde_json::json;

    fn col(name: &str, ty: &str) -> EngineColumn {
        EngineColumn {
            name: name.into(),
            ty: ty.into(),
        }
    }

    fn sheet_tab(sort: Vec<SortSpec>, filters: Vec<FilterSpec>) -> SheetTab {
        SheetTab {
            key: "t1".into(),
            name: "T".into(),
            kind: TabKind::Data,
            source: Some(TabSource::Sql {
                database_id: Uuid::nil(),
                sql: "SELECT 1".into(),
            }),
            calculated: Vec::new(),
            content: None,
            viz: None,
            objects: Vec::new(),
            columns: Vec::new(),
            order: Vec::new(),
            frozen: FrozenConfig::default(),
            sort,
            filters,
        }
    }

    fn cols() -> Vec<EngineColumn> {
        vec![col("amount", "decimal(12, 2)"), col("name", "varchar")]
    }

    #[test]
    fn plan_compiles_sort_keys_and_bound_filters() {
        let tab = sheet_tab(
            vec![SortSpec {
                column: "name".into(),
                dir: SortDir::Desc,
            }],
            vec![FilterSpec {
                column: "name".into(),
                op: FilterOp::Eq,
                values: Some(vec!["'; DROP TABLE x; --".into()]),
            }],
        );
        let plan = plan_tab(&tab, &CalcPlan::bare("\"t\"", &cols()), &cols(), &[]).unwrap();
        let keys: Vec<(&str, bool)> = plan
            .resolved
            .keys
            .iter()
            .map(|k| (k.column.as_str(), k.desc))
            .collect();
        assert_eq!(keys, vec![("name", true), ("amount", false)]);
        assert_eq!(plan.key_types, vec!["varchar", "decimal(12, 2)"]);
        assert!(!plan.resolved.filters.sql.contains("DROP"));
        assert_eq!(
            plan.resolved.filters.params,
            vec![Param::Str("'; DROP TABLE x; --".into())]
        );
        assert_eq!(plan.resolved.source_sql, "\"t\"");
    }

    #[test]
    fn plan_skips_unknown_sort_and_filter_columns() {
        // S4 spec §4.7: a dropped column is skipped, never a 400; `open` lists it.
        let stale = sheet_tab(
            vec![SortSpec {
                column: "nope".into(),
                dir: SortDir::Asc,
            }],
            vec![FilterSpec {
                column: "nope".into(),
                op: FilterOp::IsNull,
                values: None,
            }],
        );
        let plan = plan_tab(&stale, &CalcPlan::bare("t", &cols()), &cols(), &[]).unwrap();
        assert!(plan.resolved.filters.is_empty());
        let keys: Vec<&str> = plan
            .resolved
            .keys
            .iter()
            .map(|k| k.column.as_str())
            .collect();
        assert_eq!(keys, vec!["amount", "name"]);
    }

    #[test]
    fn plan_still_rejects_an_unorderable_sort_column() {
        let geo = vec![col("amount", "decimal(12, 2)"), col("g", "geometry")];
        let bad = sheet_tab(
            vec![SortSpec {
                column: "g".into(),
                dir: SortDir::Asc,
            }],
            Vec::new(),
        );
        assert_eq!(
            plan_tab(&bad, &CalcPlan::bare("t", &geo), &geo, &[])
                .unwrap_err()
                .field,
            "sort[0].column"
        );
    }

    #[test]
    fn index_key_carries_viewer_pins_sort_and_filters() {
        let tab = sheet_tab(Vec::new(), Vec::new());
        let mut pins = BTreeMap::new();
        pins.insert("iceberg.s.t".to_string(), 42);
        let now = Utc::now();
        let a = index_key(
            IndexScope {
                workspace_id: Uuid::from_u128(8),
                database_id: Uuid::from_u128(9),
                workbook_id: Uuid::from_u128(1),
                viewer: Uuid::from_u128(2),
            },
            &tab,
            "src",
            &pins,
            &[],
            "",
            now,
        );
        assert_eq!(a.snapshot_ids, vec![42]);
        assert_eq!(a.viewer, Uuid::from_u128(2));
        assert_eq!(a.tab, "t1");
        let b = index_key(
            IndexScope {
                workspace_id: Uuid::from_u128(8),
                database_id: Uuid::from_u128(9),
                workbook_id: Uuid::from_u128(1),
                viewer: Uuid::from_u128(3),
            },
            &tab,
            "src",
            &pins,
            &[],
            "",
            now,
        );
        assert_ne!(a.cache_key(), b.cache_key());
    }

    #[test]
    fn index_key_carries_the_calc_fingerprint() {
        let tab = sheet_tab(Vec::new(), Vec::new());
        let pins = BTreeMap::new();
        let now = Utc::now();
        let scope = IndexScope {
            workspace_id: Uuid::from_u128(8),
            database_id: Uuid::from_u128(9),
            workbook_id: Uuid::from_u128(1),
            viewer: Uuid::from_u128(2),
        };
        let k = |calc: &str| index_key(scope, &tab, "src", &pins, &[], calc, now);
        assert_eq!(k("fp-a").calc, "fp-a");
        // Count, summary and edge share this key: another formula never reuses the index.
        assert_ne!(k("fp-a").cache_key(), k("fp-b").cache_key());
        assert_ne!(k("fp-a").cache_key(), k("").cache_key());
    }

    #[test]
    fn boundary_rows_parse_into_typed_keys_and_total() {
        let types = vec!["decimal(12, 2)".to_string(), "bigint".to_string()];
        let rows = vec![
            vec![json!("-0.10"), json!(1), json!(1), json!(15000), json!(0)],
            vec![
                json!(null),
                json!("7"),
                json!(10001),
                json!("15000"),
                json!("3"),
            ],
        ];
        let index = boundary_index_from_rows(&types, &rows, 10_000).unwrap();
        assert_eq!(index.total, 15_000);
        assert_eq!(index.step, 10_000);
        assert_eq!(index.dups, vec![0, 3]);
        assert_eq!(
            index.keys,
            vec![
                vec![Literal::Decimal("-0.10".into()), Literal::Int(1)],
                vec![Literal::Null, Literal::Int(7)],
            ]
        );
        let empty = boundary_index_from_rows(&types, &[], 10_000).unwrap();
        assert_eq!((empty.total, empty.keys.len()), (0, 0));
    }

    #[test]
    fn boundary_rows_reject_bad_shapes_and_literals() {
        let types = vec!["decimal(12, 2)".to_string()];
        assert!(boundary_index_from_rows(&types, &[vec![json!("1")]], 10).is_err());
        let skipped = vec![vec![json!("1"), json!(2), json!(5), json!(0)]];
        assert!(boundary_index_from_rows(&types, &skipped, 10).is_err());
        let injected = vec![vec![json!("1; DROP"), json!(1), json!(5), json!(0)]];
        assert!(boundary_index_from_rows(&types, &injected, 10).is_err());
        // No dup column, or a tie run longer than the rows before the boundary.
        let no_dup = vec![vec![json!("1"), json!(1), json!(5)]];
        assert!(boundary_index_from_rows(&types, &no_dup, 10).is_err());
        let too_many = vec![vec![json!("1"), json!(1), json!(5), json!(1)]];
        assert!(boundary_index_from_rows(&types, &too_many, 10).is_err());
    }

    #[test]
    fn literals_follow_the_engine_type() {
        assert_eq!(literal_for("bigint", &json!(5)), Ok(Literal::Int(5)));
        assert_eq!(
            literal_for("double", &json!("1.5E3")),
            Ok(Literal::Double("1.5E3".into()))
        );
        assert!(literal_for("double", &json!("NaN")).is_err());
        assert_eq!(
            literal_for("boolean", &json!(true)),
            Ok(Literal::Bool(true))
        );
        assert_eq!(
            literal_for("date", &json!("1995-03-14")),
            Ok(Literal::Date("1995-03-14".into()))
        );
        assert_eq!(
            literal_for("timestamp(3)", &json!("2024-01-02 10:04:05.000")),
            Ok(Literal::Timestamp("2024-01-02 10:04:05.000".into()))
        );
        assert_eq!(
            literal_for("varchar(10)", &json!("o'k")),
            Ok(Literal::Text("o'k".into()))
        );
        assert_eq!(literal_for("varchar", &Value::Null), Ok(Literal::Null));
    }
}
