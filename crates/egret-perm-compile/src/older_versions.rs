//! Column names a table's kept snapshots still have.
//!
//! An engine matches a mask, a deny or a classification by the column NAME it
//! reads, and an older version of an Iceberg table is read under the names of
//! its own time. So a restriction on a name the table no longer has (or gave
//! to another column) still protects something: the versions written under that
//! name, until their snapshots expire. A rename therefore leaves restrictions
//! on the old name (`egret-catalog-engine`'s table hook), and whoever removes
//! one is told here what it still covers.
//!
//! Read from the embedded catalog's own tables, as [`crate::table_columns`]
//! does; a catalog egret does not hold cannot be asked, and
//! [`OlderVersions::checked`] is then false. A failed read is the same answer,
//! never a failed write: removing a rule must not depend on this.
//!
//! [`backfill_older_names`] gives the names renamed away before restrictions
//! stayed on them their classifications back, once.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use egret_perm::eval::resource_level_matches;
use egret_perm::{CompileError, Rule, RuleKind, Scope, Selector};
use egret_ranger_eval::resource::fold_identifier as fold;
use serde::Serialize;
use serde_json::Value;
use sqlx::Connection as _;
use uuid::Uuid;

use crate::follow::is_literal;
use crate::table_columns::{active_tables_via, TableKey};

/// At most this many columns are listed; `total` counts all of them.
pub const LISTED_CAP: usize = 100;

/// Why a column is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OlderVersionReason {
    /// The restriction names this column, and the versions have it.
    Restricted,
    /// The rule's own expression (a row filter, a custom mask) names this
    /// column or field, and in the versions the name belongs to another one, so
    /// the rule decides by other values there.
    NamedInExpression,
}

/// A column name that kept snapshots of a table have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct OlderVersionColumn {
    pub catalog: String,
    pub schema: String,
    pub table: String,
    /// The column's name in those versions; `column.field` for a field inside a
    /// struct, a list or a map.
    pub column: String,
    pub reason: OlderVersionReason,
    /// How many kept snapshots have a column of this name.
    pub snapshots: i64,
    /// When the newest of them was written: the name is needed until snapshots
    /// up to this time have expired.
    pub newest_snapshot_at: DateTime<Utc>,
    /// Whether the table's column of this name today is the same column in
    /// every one of those versions, with every field they have inside it.
    /// `false`: it, or a field inside it, was renamed, dropped or replaced, so only the older versions show it and nothing on today's
    /// table tells that this name still protects them.
    pub same_column_now: bool,
    /// That column's name today, when it was renamed and still exists.
    pub renamed_to: Option<String>,
}

/// What kept snapshots still have of the columns a restriction names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct OlderVersions {
    /// `false`: egret could not tell for every table (the catalog is not one
    /// egret holds, or it could not be read), so an empty list proves nothing.
    pub checked: bool,
    /// How many columns there are; `columns` lists at most 100 of them, those
    /// that are no longer the same column first.
    pub total: usize,
    pub columns: Vec<OlderVersionColumn>,
}

impl OlderVersions {
    /// Nothing to warn about: the change leaves no column name unprotected.
    pub fn nothing() -> Self {
        Self {
            checked: true,
            ..Self::default()
        }
    }

    fn unknown() -> Self {
        Self::default()
    }

    fn of(mut columns: Vec<OlderVersionColumn>, checked: bool) -> Self {
        columns.sort_by(|a, b| {
            let key = |c: &OlderVersionColumn| {
                (
                    c.same_column_now,
                    c.catalog.clone(),
                    c.schema.clone(),
                    c.table.clone(),
                    c.column.clone(),
                )
            };
            key(a).cmp(&key(b))
        });
        let total = columns.len();
        columns.truncate(LISTED_CAP);
        Self {
            checked,
            total,
            columns,
        }
    }

    /// Both answers as one.
    pub fn and(self, other: Self) -> Self {
        let checked = self.checked && other.checked;
        let total = self.total + other.total;
        let mut out = Self::of([self.columns, other.columns].concat(), checked);
        out.total = total;
        out
    }
}

/// One table's columns now, and in each schema a kept snapshot was written
/// with.
#[derive(Debug, Default)]
struct History {
    now: Vec<Field>,
    /// `(fields, snapshots, newest in ms)`.
    kept: Vec<(Vec<Field>, i64, i64)>,
}

/// A named field at any depth: its id and its names from the column down.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    id: i64,
    path: Vec<String>,
}

impl Field {
    fn folded(&self) -> String {
        fold(&self.path.join("."))
    }

    fn is_column(&self) -> bool {
        self.path.len() == 1
    }
}

/// Every named field of an Iceberg schema, a column before what is inside it.
/// A list's element and a map's key and value have no name of their own.
fn named_fields(schema: &Value) -> Vec<Field> {
    fn walk(t: &Value, path: &[String], out: &mut Vec<Field>) {
        for f in t
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let (Some(id), Some(name)) = (
                f.get("id").and_then(Value::as_i64),
                f.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            let path = [path, &[name.to_string()]].concat();
            out.push(Field {
                id,
                path: path.clone(),
            });
            if let Some(t) = f.get("type") {
                walk(t, &path, out);
            }
        }
        for inner in ["element", "key", "value"] {
            if let Some(t) = t.get(inner) {
                walk(t, path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(schema, &[], &mut out);
    out
}

impl History {
    /// Every column and field name of the kept snapshots, once (folded).
    fn names(&self) -> BTreeMap<String, Older> {
        let mut out: BTreeMap<String, Older> = BTreeMap::new();
        for (fields, snapshots, newest) in &self.kept {
            let mut seen: Vec<String> = Vec::new();
            for f in fields {
                let folded = f.folded();
                let now = |f: &Field| {
                    self.now
                        .iter()
                        .any(|n| n.id == f.id && n.folded() == f.folded())
                };
                // The field and everything inside it.
                let same = fields
                    .iter()
                    .filter(|i| i.path.starts_with(&f.path))
                    .all(now);
                let renamed_to = self
                    .now
                    .iter()
                    .find(|n| n.id == f.id && n.folded() != folded)
                    .map(|n| n.path.join("."));
                let o = out.entry(folded.clone()).or_insert_with(|| Older {
                    path: f.path.clone(),
                    itself: true,
                    fields: Vec::new(),
                    snapshots: 0,
                    newest: *newest,
                    same: true,
                    renamed_to: None,
                });
                // Two fields that fold equal are one name in one version.
                if !seen.contains(&folded) {
                    o.snapshots += snapshots;
                    seen.push(folded);
                }
                if *newest >= o.newest {
                    o.newest = *newest;
                    o.renamed_to = renamed_to.or(o.renamed_to.take());
                } else if o.renamed_to.is_none() {
                    o.renamed_to = renamed_to;
                }
                o.same &= same;
                o.itself &= now(f);
                o.fields.push(f.id);
            }
        }
        out
    }
}

struct Older {
    path: Vec<String>,
    /// As `same`, for the field alone, whatever became of those inside it.
    itself: bool,
    /// The field ids that carried the name.
    fields: Vec<i64>,
    snapshots: i64,
    newest: i64,
    same: bool,
    renamed_to: Option<String>,
}

/// Each of `keys`' [`History`], in order; an unknown table has an empty one.
async fn histories(
    conn: &mut sqlx::PgConnection,
    keys: &[TableKey],
) -> Result<Vec<History>, CompileError> {
    let mut out: Vec<History> = keys.iter().map(|_| History::default()).collect();
    if keys.is_empty() {
        return Ok(out);
    }
    let warehouses: Vec<Uuid> = keys.iter().map(|k| k.warehouse_id).collect();
    let schemas: Vec<String> = keys.iter().map(|k| k.schema.clone()).collect();
    let tables: Vec<String> = keys.iter().map(|k| k.table.clone()).collect();
    let rows: Vec<(i64, Value, bool, i64, i64)> = sqlx::query_as(
        "SELECT q.ord, ts.schema, ts.schema_id = tcs.schema_id, sn.n, sn.newest \
           FROM unnest($1::uuid[], $2::text[], $3::text[]) WITH ORDINALITY \
                AS q(warehouse_id, schema_name, table_name, ord) \
           JOIN catalog.warehouses w ON w.id = q.warehouse_id \
           JOIN lakekeeper.tabular ti ON ti.warehouse_id::text = w.lakekeeper_warehouse_id \
           JOIN lakekeeper.table_current_schema tcs \
             ON tcs.warehouse_id = ti.warehouse_id AND tcs.table_id = ti.tabular_id \
           JOIN lakekeeper.table_schema ts \
             ON ts.warehouse_id = ti.warehouse_id AND ts.table_id = ti.tabular_id \
           CROSS JOIN LATERAL (SELECT count(*) AS n, COALESCE(max(s.timestamp_ms), 0) AS newest \
                                 FROM lakekeeper.table_snapshot s \
                                WHERE s.warehouse_id = ti.warehouse_id \
                                  AND s.table_id = ti.tabular_id \
                                  AND s.schema_id = ts.schema_id) sn \
          WHERE ti.typ = 'table' AND ti.deleted_at IS NULL AND ti.metadata_location IS NOT NULL \
            AND cardinality(ti.tabular_namespace_name) = 1 \
            AND lower(ti.tabular_namespace_name[1]) = lower(q.schema_name) \
            AND lower(ti.name) = lower(q.table_name) \
            AND (sn.n > 0 OR ts.schema_id = tcs.schema_id) \
          ORDER BY q.ord, ts.schema_id",
    )
    .bind(&warehouses)
    .bind(&schemas)
    .bind(&tables)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| CompileError::from_db_in("reading the schemas of kept snapshots", e))?;
    for (ord, schema, current, snapshots, newest) in rows {
        let h = &mut out[usize::try_from(ord - 1).expect("ordinality starts at 1")];
        let fields = named_fields(&schema);
        if snapshots > 0 {
            h.kept.push((fields.clone(), snapshots, newest));
        }
        if current {
            h.now = fields;
        }
    }
    Ok(out)
}

/// Asked with a name, and whether it is the same column or field today.
type Wants<'a> = Box<dyn Fn(&str, bool) -> bool + Send + Sync + 'a>;

/// One table to look at, and which names to report: a column by its name, or a
/// field at any depth by its own.
struct Asked<'a> {
    catalog: String,
    key: TableKey,
    wants: Wants<'a>,
    reason: OlderVersionReason,
}

impl Asked<'_> {
    fn reports(&self, o: &Older) -> bool {
        let Some(name) = o.path.last() else {
            return false;
        };
        match self.reason {
            OlderVersionReason::Restricted => o.path.len() == 1 && (self.wants)(name, o.same),
            // An expression that reads a field inside a column names that field.
            OlderVersionReason::NamedInExpression => (self.wants)(name, o.itself),
        }
    }
}

async fn listed(
    conn: &mut sqlx::PgConnection,
    asked: &[Asked<'_>],
) -> Result<Vec<OlderVersionColumn>, CompileError> {
    let keys: Vec<TableKey> = asked.iter().map(|a| a.key.clone()).collect();
    let mut out = Vec::new();
    for (a, h) in asked.iter().zip(histories(conn, &keys).await?) {
        for o in h.names().into_values() {
            if a.reports(&o) {
                out.push(OlderVersionColumn {
                    catalog: a.catalog.clone(),
                    schema: a.key.schema.clone(),
                    table: a.key.table.clone(),
                    column: o.path.join("."),
                    reason: a.reason,
                    snapshots: o.snapshots,
                    newest_snapshot_at: DateTime::from_timestamp_millis(o.newest)
                        .unwrap_or_default(),
                    same_column_now: o.same,
                    renamed_to: o.renamed_to,
                });
            }
        }
    }
    Ok(out)
}

/// Runs `$body` in a savepoint: a read that fails leaves the caller's
/// transaction usable, and the answer is "not checked".
macro_rules! asked_safely {
    ($conn:expr, |$sp:ident| $body:expr) => {{
        let mut $sp = $conn.begin().await.map_err(CompileError::from_db)?;
        match $body {
            Ok(found) => {
                $sp.commit().await.map_err(CompileError::from_db)?;
                found
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not read which older versions have a column");
                $sp.rollback().await.map_err(CompileError::from_db)?;
                OlderVersions::unknown()
            }
        }
    }};
}

/// The registry catalog `id` and the embedded warehouse behind it, if any.
async fn embedded(
    conn: &mut sqlx::PgConnection,
    catalog_id: Uuid,
) -> Result<Option<(String, Uuid)>, CompileError> {
    sqlx::query_as(
        "SELECT c.name, w.id FROM registry.catalogs c \
           JOIN catalog.warehouses w ON w.id = c.warehouse_id \
          WHERE c.id = $1 AND w.lakekeeper_warehouse_id IS NOT NULL",
    )
    .bind(catalog_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(CompileError::from_db)
}

/// The tables `scope` reaches in an embedded warehouse; `None` when egret does
/// not hold the catalog.
async fn tables_of(
    conn: &mut sqlx::PgConnection,
    scope: &Scope,
) -> Result<Option<(String, Vec<TableKey>)>, CompileError> {
    let Some((catalog, warehouse_id)) = embedded(conn, scope.catalog_id).await? else {
        return Ok(None);
    };
    let key = |schema: &str, table: &str| TableKey {
        warehouse_id,
        schema: schema.to_string(),
        table: table.to_string(),
    };
    let keys = match (scope.schema.as_deref(), scope.table.as_deref()) {
        (Some(s), Some(t)) if is_literal(s) && is_literal(t) => vec![key(s, t)],
        (schema, table) => {
            let level = |l: Option<&str>, v: &str| l.is_none_or(|l| resource_level_matches(l, v));
            active_tables_via(conn, warehouse_id)
                .await?
                .iter()
                .filter(|(s, t)| level(schema, s) && level(table, t))
                .map(|(s, t)| key(s, t))
                .collect()
        }
    };
    Ok(Some((catalog, keys)))
}

async fn scope_in(
    conn: &mut sqlx::PgConnection,
    scope: &Scope,
    still: Option<&Scope>,
) -> Result<OlderVersions, CompileError> {
    let Some((catalog, keys)) = tables_of(conn, scope).await? else {
        return Ok(OlderVersions::unknown());
    };
    let asked: Vec<Asked<'_>> = keys
        .into_iter()
        .map(|key| {
            let (schema, table) = (key.schema.clone(), key.table.clone());
            let wants = move |name: &str, same: bool| {
                let named = match scope.column.as_deref() {
                    Some(c) if is_literal(c) => fold(c) == fold(name),
                    // A pattern covers names nobody wrote down: list those
                    // that today's table does not show.
                    Some(c) => !same && resource_level_matches(c, name),
                    None => !same,
                };
                named
                    && !still.is_some_and(|s| {
                        s.catalog_id == scope.catalog_id
                            && crate::follow::reaches(
                                s,
                                &crate::follow::Coord {
                                    schema: schema.clone(),
                                    table: table.clone(),
                                    column: Some(name.to_string()),
                                },
                            )
                    })
            };
            Asked {
                catalog: catalog.clone(),
                key,
                wants: Box::new(wants),
                reason: OlderVersionReason::Restricted,
            }
        })
        .collect();
    Ok(OlderVersions::of(listed(conn, &asked).await?, true))
}

/// What a restriction on `scope` covers in older versions, less what `still`
/// (the scope that replaces it) covers too.
pub async fn of_scope_via(
    conn: &mut sqlx::PgConnection,
    scope: &Scope,
    still: Option<&Scope>,
) -> Result<OlderVersions, CompileError> {
    Ok(asked_safely!(conn, |sp| scope_in(&mut sp, scope, still).await))
}

async fn tag_in(conn: &mut sqlx::PgConnection, key: &str) -> Result<OlderVersions, CompileError> {
    type Row = (Uuid, String, String, String, String, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.warehouse_id, c.name, a.schema_name, a.table_name, a.column_name, \
                w.lakekeeper_warehouse_id IS NOT NULL \
           FROM catalog_tag_assignments a JOIN tags t ON t.id = a.tag_id \
           JOIN registry.catalogs c ON c.warehouse_id = a.warehouse_id \
           JOIN catalog.warehouses w ON w.id = a.warehouse_id \
          WHERE t.key = $1 AND a.column_name <> '' AND NOT a.from_lineage \
          ORDER BY 1, 2, 3, 4, 5",
    )
    .bind(key)
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    let checked = rows.iter().all(|r| r.5);
    let mut tables: BTreeMap<(Uuid, String, String, String), Vec<String>> = BTreeMap::new();
    for (warehouse, catalog, schema, table, column, held) in rows {
        if held {
            tables
                .entry((warehouse, catalog, fold(&schema), fold(&table)))
                .or_default()
                .push(fold(&column));
        }
    }
    let asked: Vec<Asked<'_>> = tables
        .into_iter()
        .map(|((warehouse_id, catalog, schema, table), columns)| Asked {
            catalog,
            key: TableKey {
                warehouse_id,
                schema,
                table,
            },
            wants: Box::new(move |name, _| columns.contains(&fold(name))),
            reason: OlderVersionReason::Restricted,
        })
        .collect();
    Ok(OlderVersions::of(listed(conn, &asked).await?, checked))
}

async fn expression_in(
    conn: &mut sqlx::PgConnection,
    scope: &Scope,
    expr: &str,
) -> Result<OlderVersions, CompileError> {
    let Some((catalog, keys)) = tables_of(conn, scope).await? else {
        return Ok(OlderVersions::unknown());
    };
    let words = words(expr);
    let asked: Vec<Asked<'_>> = keys
        .into_iter()
        .map(|key| {
            let words = &words;
            Asked {
                catalog: catalog.clone(),
                key,
                wants: Box::new(move |name, same| !same && words.contains(&fold(name))),
                reason: OlderVersionReason::NamedInExpression,
            }
        })
        .collect();
    Ok(OlderVersions::of(listed(conn, &asked).await?, true))
}

/// The identifiers a SQL expression may name, folded: every word, and every
/// double-quoted or backquoted name. Words of a string literal are among them,
/// which can only warn once too often.
fn words(expr: &str) -> Vec<String> {
    let mut out: Vec<String> = expr
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|w| !w.is_empty())
        .map(fold)
        .collect();
    for quote in ['"', '`'] {
        out.extend(expr.split(quote).skip(1).step_by(2).map(fold));
    }
    out
}

/// What a stored rule covers in older versions (nothing for a row filter: it
/// names a table, and its removal shows every row of every version alike).
pub async fn of_rule_via(
    conn: &mut sqlx::PgConnection,
    rule: &Rule,
) -> Result<OlderVersions, CompileError> {
    of_replaced_rule_via(conn, rule, None).await
}

/// What `old` covered in older versions and `new` does not.
pub async fn of_replaced_rule_via(
    conn: &mut sqlx::PgConnection,
    old: &Rule,
    new: Option<&Rule>,
) -> Result<OlderVersions, CompileError> {
    if !matches!(old.kind, RuleKind::Mask { .. }) {
        return Ok(OlderVersions::nothing());
    }
    let new = new.filter(|n| matches!(n.kind, RuleKind::Mask { .. }));
    match (&old.selector, new.map(|n| &n.selector)) {
        (Selector::Path(s), Some(Selector::Path(still))) => {
            of_scope_via(conn, s, Some(still)).await
        }
        (Selector::Path(s), _) => of_scope_via(conn, s, None).await,
        (Selector::Tag { key }, Some(Selector::Tag { key: still })) if key == still => {
            Ok(OlderVersions::nothing())
        }
        (Selector::Tag { key }, _) => Ok(asked_safely!(conn, |sp| tag_in(&mut sp, key).await)),
    }
}

/// The columns and fields a rule's own expression names (a row filter, a
/// custom mask) that are others in older versions: there it would decide by
/// other values than it does today. A name the versions do not have is not
/// listed: the engine refuses the read. Path rules only.
pub async fn of_expression_via(
    conn: &mut sqlx::PgConnection,
    rule: &Rule,
) -> Result<OlderVersions, CompileError> {
    let expr = match &rule.kind {
        RuleKind::RowFilter { filter_expr } => filter_expr,
        RuleKind::Mask {
            value_expr: Some(expr),
            ..
        } => expr,
        RuleKind::Mask { .. } => return Ok(OlderVersions::nothing()),
    };
    let Selector::Path(scope) = &rule.selector else {
        return Ok(OlderVersions::nothing());
    };
    Ok(asked_safely!(conn, |sp| expression_in(
        &mut sp, scope, expr
    )
    .await))
}

/// A rule write: what it stops covering, and what its expression misreads.
pub async fn of_rule_write_via(
    conn: &mut sqlx::PgConnection,
    old: Option<&Rule>,
    new: &Rule,
) -> Result<OlderVersions, CompileError> {
    let left = match old {
        Some(old) => of_replaced_rule_via(conn, old, Some(new)).await?,
        None => OlderVersions::nothing(),
    };
    Ok(left.and(of_expression_via(conn, new).await?))
}

/// What the kept snapshots of `schema.table` have of `columns` (`""`, the
/// table itself, is no column name).
pub async fn of_columns_via(
    conn: &mut sqlx::PgConnection,
    warehouse_id: Uuid,
    schema: &str,
    table: &str,
    columns: &[&str],
) -> Result<OlderVersions, CompileError> {
    let columns: Vec<String> = columns
        .iter()
        .filter(|c| !c.is_empty())
        .map(|c| fold(c))
        .collect();
    if columns.is_empty() {
        return Ok(OlderVersions::nothing());
    }
    Ok(asked_safely!(conn, |sp| {
        async {
            let catalog: Option<Option<String>> = sqlx::query_scalar(
                "SELECT (SELECT c.name FROM registry.catalogs c WHERE c.warehouse_id = w.id \
                          ORDER BY c.name LIMIT 1) \
                   FROM catalog.warehouses w \
                  WHERE w.id = $1 AND w.lakekeeper_warehouse_id IS NOT NULL",
            )
            .bind(warehouse_id)
            .fetch_optional(&mut *sp)
            .await
            .map_err(CompileError::from_db)?;
            let Some(catalog) = catalog else {
                return Ok(OlderVersions::unknown());
            };
            let asked = [Asked {
                catalog: catalog.unwrap_or_default(),
                key: TableKey {
                    warehouse_id,
                    schema: schema.to_string(),
                    table: table.to_string(),
                },
                wants: Box::new(|name, _| columns.contains(&fold(name))),
                reason: OlderVersionReason::Restricted,
            }];
            Ok::<_, CompileError>(OlderVersions::of(listed(&mut sp, &asked).await?, true))
        }
        .await
    }))
}

/// Which `(table, column)` pairs name a column some kept snapshot has, for the
/// governance reports: in `asked`'s order.
pub async fn in_kept_snapshots_via(
    conn: &mut sqlx::PgConnection,
    asked: &[(TableKey, String)],
) -> Result<Vec<bool>, CompileError> {
    let keys: Vec<TableKey> = asked.iter().map(|(k, _)| k.clone()).collect();
    Ok(histories(conn, &keys)
        .await?
        .iter()
        .zip(asked)
        .map(|(h, (_, column))| h.names().contains_key(&fold(column)))
        .collect())
}

// ── names renamed away before restrictions stayed on them ──────────────────

/// One classification an older name of a column lacks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OlderName {
    warehouse_id: Uuid,
    schema: String,
    table: String,
    tag_id: Uuid,
    column: String,
    /// The column's name now.
    now: String,
}

/// The classifications that columns of live tables carry and their older names
/// in kept snapshots do not. A name today's table has is never among them:
/// nothing that is read today changes.
async fn missing_older_names(
    conn: &mut sqlx::PgConnection,
) -> Result<Vec<OlderName>, CompileError> {
    type Row = (Uuid, Uuid, String, String, String);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.tag_id, a.warehouse_id, a.schema_name, a.table_name, a.column_name \
           FROM catalog_tag_assignments a JOIN catalog.warehouses w ON w.id = a.warehouse_id \
          WHERE w.lakekeeper_warehouse_id IS NOT NULL AND a.column_name <> '' \
            AND NOT a.from_lineage \
          ORDER BY a.warehouse_id, a.schema_name, a.table_name, a.column_name, a.tag_id",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    let mut keys: Vec<TableKey> = Vec::new();
    for (_, warehouse_id, schema, table, _) in &rows {
        let key = TableKey {
            warehouse_id: *warehouse_id,
            schema: schema.clone(),
            table: table.clone(),
        };
        if keys.last() != Some(&key) {
            keys.push(key);
        }
    }
    let same_table = |k: &TableKey, r: &Row| {
        k.warehouse_id == r.1 && fold(&k.schema) == fold(&r.2) && fold(&k.table) == fold(&r.3)
    };
    let mut out = Vec::new();
    for (key, h) in keys.iter().zip(histories(conn, &keys).await?) {
        let names = h.names();
        for r in rows
            .iter()
            .filter(|r| r.1 == key.warehouse_id && r.2 == key.schema && r.3 == key.table)
        {
            let Some(now) = h
                .now
                .iter()
                .find(|n| n.is_column() && n.folded() == fold(&r.4))
            else {
                continue;
            };
            for (folded, older) in names.iter().filter(|(_, o)| o.path.len() == 1) {
                let taken = h.now.iter().any(|n| n.folded() == *folded)
                    || rows
                        .iter()
                        .any(|o| o.0 == r.0 && same_table(key, o) && fold(&o.4) == *folded);
                if older.fields.contains(&now.id) && !taken {
                    out.push(OlderName {
                        warehouse_id: key.warehouse_id,
                        schema: key.schema.clone(),
                        table: key.table.clone(),
                        tag_id: r.0,
                        column: older.path[0].clone(),
                        now: now.path[0].clone(),
                    });
                }
            }
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// What [`backfill_older_names`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Backfill {
    /// Classifications written on older names.
    pub written: usize,
    /// Tables left for the next start: their profiles refused the change.
    pub refused: usize,
}

/// Columns renamed before their old names kept a classification: give the old
/// names it, once per installation (migration 0314).
///
/// The first run lists them in `catalog_tag_older_names`; each table is then
/// written in its own transaction with its profiles' recompile, like any
/// classification write, and leaves the list. A table whose profile refuses
/// (a ceiling, two different masks on one name) keeps its rows on the list and
/// is tried again at the next start, and its policies stay as they were. What
/// left the list never comes back, so a classification an administrator
/// removes afterwards stays removed.
pub async fn backfill_older_names(pool: &sqlx::PgPool) -> Result<Backfill, CompileError> {
    let db = CompileError::from_db;
    // One replica at a time; the session lock ends with the connection.
    let mut guard = pool.acquire().await.map_err(db)?.detach();
    sqlx::query("SELECT pg_advisory_lock(hashtextextended('egret-older-column-names', 0))")
        .execute(&mut guard)
        .await
        .map_err(db)?;
    let done = backfill_locked(pool).await;
    let _ = guard.close().await;
    done
}

async fn backfill_locked(pool: &sqlx::PgPool) -> Result<Backfill, CompileError> {
    let db = CompileError::from_db;
    let mut tx = pool.begin().await.map_err(db)?;
    let first: Option<bool> = sqlx::query_scalar(
        "INSERT INTO catalog_tag_older_names_listed (only_row) VALUES (true) \
         ON CONFLICT DO NOTHING RETURNING only_row",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    if first.is_some() && any_classified(&mut tx).await? {
        for o in missing_older_names(&mut tx).await? {
            sqlx::query(
                "INSERT INTO catalog_tag_older_names \
                     (tag_id, warehouse_id, schema_name, table_name, column_name) \
                 VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
            )
            .bind(o.tag_id)
            .bind(o.warehouse_id)
            .bind(&o.schema)
            .bind(&o.table)
            .bind(&o.column)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
    }
    tx.commit().await.map_err(db)?;

    let mut out = Backfill::default();
    let tables: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT DISTINCT warehouse_id, schema_name, table_name FROM catalog_tag_older_names \
          ORDER BY 1, 2, 3",
    )
    .fetch_all(pool)
    .await
    .map_err(db)?;
    for (warehouse_id, schema, table) in tables {
        match backfill_table(pool, warehouse_id, &schema, &table).await {
            Ok(n) => out.written += n,
            Err(e) => {
                out.refused += 1;
                tracing::warn!(%schema, %table, error = %e,
                    "the classifications of renamed columns were not written on their older \
                     names; tried again at the next start");
            }
        }
    }
    Ok(out)
}

/// No embedded warehouse holds a classified column: nothing to list, and the
/// embedded catalog's tables may not even exist.
async fn any_classified(conn: &mut sqlx::PgConnection) -> Result<bool, CompileError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM catalog_tag_assignments a \
                          JOIN catalog.warehouses w ON w.id = a.warehouse_id \
                         WHERE w.lakekeeper_warehouse_id IS NOT NULL AND a.column_name <> '')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(CompileError::from_db)
}

async fn backfill_table(
    pool: &sqlx::PgPool,
    warehouse_id: Uuid,
    schema: &str,
    table: &str,
) -> Result<usize, String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    let mut tx = pool.begin().await.map_err(|e| err(&e))?;
    if !crate::view_tags::try_name_lock_in_tx(&mut tx, warehouse_id, schema, table)
        .await
        .map_err(|e| err(&e))?
    {
        return Err("a change to the table is being held".into());
    }
    let reach = crate::view_tags::ViewReach::of(&mut tx, warehouse_id, schema, table)
        .await
        .map_err(|e| err(&e))?;
    let before = crate::overlap::unit_snapshot_via(&mut tx, &reach.services)
        .await
        .map_err(|e| err(&e))?;
    let listed: Vec<(Uuid, String)> = sqlx::query_as(
        "DELETE FROM catalog_tag_older_names \
          WHERE warehouse_id = $1 AND schema_name = $2 AND table_name = $3 \
          RETURNING tag_id, column_name",
    )
    .bind(warehouse_id)
    .bind(schema)
    .bind(table)
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| err(&e))?;
    // Read again: the column may have lost the classification since.
    let mut written = 0;
    for o in missing_older_names(&mut tx).await.map_err(|e| err(&e))? {
        let wanted = o.warehouse_id == warehouse_id
            && o.schema == schema
            && o.table == table
            && listed.contains(&(o.tag_id, o.column.clone()));
        if !wanted {
            continue;
        }
        sqlx::query(
            "INSERT INTO catalog_tag_assignments \
                 (tag_id, warehouse_id, schema_name, table_name, column_name) \
             VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(o.tag_id)
        .bind(warehouse_id)
        .bind(schema)
        .bind(table)
        .bind(&o.column)
        .execute(&mut *tx)
        .await
        .map_err(|e| err(&e))?;
        sqlx::query(
            "INSERT INTO audit.audit_log (kind, action, resource_type, resource_id, detail) \
             VALUES ('mutation', 'tag:assign', 'catalog', $1, $2)",
        )
        .bind(format!("{warehouse_id}:{schema}.{table}.{}", o.column))
        .bind(serde_json::json!({
            "tag_id": o.tag_id,
            "reason": "an older name of a classified column",
            "column_now": o.now,
        }))
        .execute(&mut *tx)
        .await
        .map_err(|e| err(&e))?;
        written += 1;
    }
    if written > 0 {
        reach
            .retag_bump_and_recompile(&mut tx)
            .await
            .map_err(|e| err(&e))?;
        crate::overlap::refuse_created_overlaps_via(&mut tx, &before)
            .await
            .map_err(|e| err(&e))?;
    }
    tx.commit().await.map_err(|e| err(&e))?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(l: &[(i64, &str)]) -> Vec<Field> {
        l.iter()
            .map(|(id, n)| Field {
                id: *id,
                path: n.split('.').map(str::to_string).collect(),
            })
            .collect()
    }

    #[test]
    fn fields_inside_structs_lists_and_maps_are_named() {
        let int = |id: i64, name: &str| serde_json::json!({"id": id, "name": name, "type": "int"});
        let schema = serde_json::json!({"type": "struct", "fields": [
            int(1, "id"),
            {"id": 2, "name": "p", "type": {"type": "struct", "fields": [int(3, "a")]}},
            {"id": 4, "name": "l", "type": {"type": "list", "element-id": 5,
                "element": {"type": "struct", "fields": [int(6, "b")]}}},
            {"id": 7, "name": "m", "type": {"type": "map", "key-id": 8, "key": "string",
                "value-id": 9, "value": {"type": "struct", "fields": [int(10, "c")]}}},
        ]});
        assert_eq!(
            named_fields(&schema),
            fields(&[
                (1, "id"),
                (2, "p"),
                (3, "p.a"),
                (4, "l"),
                (6, "l.b"),
                (7, "m"),
                (10, "m.c")
            ])
        );
    }

    #[test]
    fn a_column_is_another_one_when_a_field_inside_it_is() {
        let was = [(1, "p"), (2, "p.salary"), (3, "p.name"), (4, "q")];
        let same = |now: &[(i64, &str)]| {
            let h = History {
                now: fields(now),
                kept: vec![(fields(&was), 1, 1)],
            };
            let n = h.names();
            (n["p"].same, n["p.salary"].same, n["q"].same)
        };
        assert_eq!(same(&was), (true, true, true));
        // A field added inside changes nothing for the older version.
        let mut more = was.to_vec();
        more.push((5, "p.age"));
        assert_eq!(same(&more), (true, true, true));
        // Dropped, renamed, swapped.
        assert_eq!(
            same(&[(1, "p"), (3, "p.name"), (4, "q")]),
            (false, false, true)
        );
        assert_eq!(
            same(&[(1, "p"), (2, "p.name"), (3, "p.salary"), (4, "q")]),
            (false, false, true)
        );
        // The column renamed around its fields.
        assert_eq!(
            same(&[(1, "r"), (2, "r.salary"), (3, "r.name"), (4, "q")]),
            (false, false, true)
        );
    }

    #[test]
    fn a_name_is_judged_by_the_column_that_had_it() {
        let h = History {
            now: fields(&[(1, "id"), (2, "pay"), (4, "hours")]),
            kept: vec![
                (fields(&[(1, "id"), (2, "salary"), (3, "hours")]), 2, 10),
                (fields(&[(1, "ID"), (2, "pay"), (3, "hours")]), 1, 20),
            ],
        };
        let n = h.names();
        assert!(n["id"].same && n["pay"].same);
        assert_eq!((n["id"].snapshots, n["id"].newest), (3, 20));
        assert!(!n["salary"].same);
        assert_eq!(n["salary"].renamed_to.as_deref(), Some("pay"));
        // Dropped, and the name given to a new column.
        assert!(!n["hours"].same);
        assert_eq!(n["hours"].renamed_to, None);
    }

    #[test]
    fn a_filter_names_plain_and_quoted_columns() {
        let w = words(r#"Region = 'north' AND "pay level" > 2 OR `h r` = 1"#);
        for name in ["region", "pay level", "h r"] {
            assert!(w.contains(&name.to_string()), "{name}: {w:?}");
        }
        assert!(!w.contains(&"reg".to_string()));
    }
}
