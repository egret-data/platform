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

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use egret_perm::eval::resource_level_matches;
use egret_perm::{CompileError, Effect, PermError, Rule, RuleKind, Scope, Selector};
use egret_ranger_eval::resource::fold_identifier as fold;
use serde::Serialize;
use serde_json::Value;
use sqlx::Connection as _;
use uuid::Uuid;

use crate::follow::{self, is_literal, Cover, Move, PermFollow, PermRow};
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

    /// Take out the columns of `scope`'s table that `names` says are covered.
    pub(crate) fn covered(&mut self, scope: &Scope, names: &[OlderName]) {
        let same = |a: &str, b: &Option<String>| b.as_deref().is_some_and(|b| fold(a) == fold(b));
        self.columns.retain(|c| {
            let gone = c.reason == OlderVersionReason::Restricted
                && same(&c.schema, &scope.schema)
                && same(&c.table, &scope.table)
                && names.iter().any(|n| {
                    n.outcome == OlderNameOutcome::Covered && fold(&n.column) == fold(&c.column)
                });
            self.total -= usize::from(gone);
            !gone
        });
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
    /// The fields of every schema the table ever had, those of `kept` too.
    ever: Vec<Vec<Field>>,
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

/// Whether the children of `root` and its descendants keep the same relative
/// order in `now` as in `kept` (a field added at the end leaves them in place;
/// one added before, dropped or reordered changes a positional read).
fn order_under_kept_is_same(kept: &[Field], now: &[Field], root: &[String]) -> bool {
    for parent in kept.iter().filter(|f| f.path.starts_with(root)) {
        let kept_children: Vec<&Field> = kept
            .iter()
            .filter(|c| c.path.len() == parent.path.len() + 1 && c.path.starts_with(&parent.path))
            .collect();
        if kept_children.is_empty() {
            continue;
        }
        let now_children: Vec<&Field> = now
            .iter()
            .filter(|c| c.path.len() == parent.path.len() + 1 && c.path.starts_with(&parent.path))
            .collect();
        for (pos, child) in kept_children.iter().enumerate() {
            let Some(now_pos) = now_children
                .iter()
                .position(|n| n.id == child.id && n.folded() == child.folded())
            else {
                return false;
            };
            if now_pos != pos {
                return false;
            }
        }
    }
    true
}

impl History {
    /// The names, other than `column`, that kept snapshots have for the column
    /// called `column`: today's, or when there is none the one that last was.
    /// Each with whether another column has that name today.
    fn older_names_of(&self, column: &str) -> Vec<(String, bool)> {
        let named = |f: &&Field| f.is_column() && f.folded() == fold(column);
        let ids: Vec<i64> = match self.now.iter().find(named) {
            Some(now) => vec![now.id],
            None => self
                .ever
                .iter()
                .flatten()
                .filter(named)
                .map(|f| f.id)
                .collect(),
        };
        let mut out = Vec::new();
        for (folded, o) in self.names() {
            if o.path.len() != 1
                || folded == fold(column)
                || !o.fields.iter().any(|id| ids.contains(id))
            {
                continue;
            }
            let today = self
                .now
                .iter()
                .find(|f| f.is_column() && f.folded() == folded);
            // The name the column has today is not an older one.
            if today.is_some_and(|f| ids.contains(&f.id)) {
                continue;
            }
            out.push((o.path[0].clone(), today.is_some()));
        }
        out
    }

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
                let order_same = order_under_kept_is_same(fields, &self.now, &f.path);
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
                    order_same: true,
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
                o.order_same &= order_same;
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
    /// As `same`, for the order of the fields inside it.
    order_same: bool,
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
        h.ever.push(fields.clone());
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
type ColumnWants<'a> = Box<dyn Fn(&str, bool) -> bool + Send + Sync + 'a>;

/// What a query over a table looks for: a restricted column's names, or the
/// names an expression reads with their syntax (a dotted prefix, a positional
/// access, or a whole name).
enum Wants<'a> {
    Column(ColumnWants<'a>),
    Expression(&'a ExpressionUses),
}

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
            OlderVersionReason::Restricted => {
                o.path.len() == 1
                    && matches!(&self.wants, Wants::Column(wants) if (wants)(name, o.same))
            }
            // An expression that reads a field inside a column names that field.
            OlderVersionReason::NamedInExpression => {
                matches!(&self.wants, Wants::Expression(uses) if uses.reports(name, o))
            }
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
                wants: Wants::Column(Box::new(wants)),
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
        "SELECT a.warehouse_id, COALESCE(c.name, w.name), a.schema_name, a.table_name, a.column_name, \
                w.lakekeeper_warehouse_id IS NOT NULL \
           FROM catalog_tag_assignments a JOIN tags t ON t.id = a.tag_id \
           JOIN catalog.warehouses w ON w.id = a.warehouse_id \
           LEFT JOIN registry.catalogs c ON c.warehouse_id = a.warehouse_id \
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
            wants: Wants::Column(Box::new(move |name, _| columns.contains(&fold(name)))),
            reason: OlderVersionReason::Restricted,
        })
        .collect();
    Ok(OlderVersions::of(listed(conn, &asked).await?, checked))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpressionCheckStatus {
    Checked,
    /// The catalog, or one the tag reaches, is not one egret holds.
    CatalogNotHeld,
    /// A read of the kept schemas failed; the caller must show "not checked".
    ReadFailed,
}

/// What the check of a rule's expression found, and whether it could look.
#[derive(Debug, Clone)]
pub struct ExpressionCheck {
    pub status: ExpressionCheckStatus,
    pub columns: Vec<OlderVersionColumn>,
}

impl ExpressionCheck {
    pub fn checked(&self) -> bool {
        self.status == ExpressionCheckStatus::Checked
    }
}

async fn expression_in(
    conn: &mut sqlx::PgConnection,
    scope: &Scope,
    expr: &str,
) -> Result<(Vec<OlderVersionColumn>, ExpressionCheckStatus), CompileError> {
    let Some((catalog, keys)) = tables_of(conn, scope).await? else {
        return Ok((Vec::new(), ExpressionCheckStatus::CatalogNotHeld));
    };
    let uses = expression_uses(expr);
    let asked: Vec<Asked<'_>> = keys
        .into_iter()
        .map(|key| Asked {
            catalog: catalog.clone(),
            key,
            wants: Wants::Expression(&uses),
            reason: OlderVersionReason::NamedInExpression,
        })
        .collect();
    Ok((listed(conn, &asked).await?, ExpressionCheckStatus::Checked))
}

/// The tables a tag rule reaches, with the same expression check. A tag
/// assigned in a warehouse egret does not hold makes the answer not checked.
async fn expression_in_tag(
    conn: &mut sqlx::PgConnection,
    key: &str,
    expr: &str,
) -> Result<(Vec<OlderVersionColumn>, ExpressionCheckStatus), CompileError> {
    type Row = (Uuid, String, String, String, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.warehouse_id, COALESCE(c.name, w.name), a.schema_name, a.table_name, \
                w.lakekeeper_warehouse_id IS NOT NULL \
           FROM catalog_tag_assignments a JOIN tags t ON t.id = a.tag_id \
           JOIN catalog.warehouses w ON w.id = a.warehouse_id \
           LEFT JOIN registry.catalogs c ON c.warehouse_id = a.warehouse_id \
          WHERE t.key = $1 \
          ORDER BY 1, 2, 3, 4",
    )
    .bind(key)
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    let checked = rows.iter().all(|r| r.4);
    let mut tables: BTreeMap<(Uuid, String, String, String), (String, String)> = BTreeMap::new();
    for (warehouse_id, catalog, schema, table, held) in rows {
        if held {
            let key = (warehouse_id, catalog.clone(), fold(&schema), fold(&table));
            tables.entry(key).or_insert((schema, table));
        }
    }
    let uses = expression_uses(expr);
    let asked: Vec<Asked<'_>> = tables
        .into_iter()
        .map(|((warehouse_id, catalog, _, _), (schema, table))| Asked {
            catalog,
            key: TableKey {
                warehouse_id,
                schema,
                table,
            },
            wants: Wants::Expression(&uses),
            reason: OlderVersionReason::NamedInExpression,
        })
        .collect();
    let columns = listed(conn, &asked).await?;
    Ok((
        columns,
        if checked {
            ExpressionCheckStatus::Checked
        } else {
            ExpressionCheckStatus::CatalogNotHeld
        },
    ))
}

/// The columns a rule's expression names that are others in kept versions, and
/// whether every table it reaches could be read.
pub async fn expression_columns_via(
    conn: &mut sqlx::PgConnection,
    rule: &Rule,
) -> Result<ExpressionCheck, CompileError> {
    let expr = match &rule.kind {
        RuleKind::RowFilter { filter_expr } => filter_expr,
        RuleKind::Mask {
            value_expr: Some(expr),
            ..
        } => expr,
        RuleKind::Mask { .. } => {
            return Ok(ExpressionCheck {
                status: ExpressionCheckStatus::Checked,
                columns: Vec::new(),
            });
        }
    };
    let mut sp = conn.begin().await.map_err(CompileError::from_db)?;
    let outcome = match &rule.selector {
        Selector::Path(scope) => expression_in(&mut sp, scope, expr).await,
        Selector::Tag { key } => expression_in_tag(&mut sp, key, expr).await,
    };
    match outcome {
        Ok((columns, status)) => {
            sp.commit().await.map_err(CompileError::from_db)?;
            Ok(ExpressionCheck { status, columns })
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not read which older versions a rule expression names");
            sp.rollback().await.map_err(CompileError::from_db)?;
            Ok(ExpressionCheck {
                status: ExpressionCheckStatus::ReadFailed,
                columns: Vec::new(),
            })
        }
    }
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

/// What a rule's own expression names (a row filter, a custom mask) that is
/// another field in older versions. A name the versions do not have is not
/// listed: the engine refuses the read.
pub async fn of_expression_via(
    conn: &mut sqlx::PgConnection,
    rule: &Rule,
) -> Result<OlderVersions, CompileError> {
    let check = expression_columns_via(conn, rule).await?;
    let checked = check.checked();
    Ok(OlderVersions::of(check.columns, checked))
}

/// How an identifier in an expression is used: a dotted prefix
/// (`s` in `s.a`), a positional access (`s[1]`), or a whole name (`s`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Suffix {
    Prefix,
    Positional,
    Other,
}

#[derive(Debug, Clone, Copy, Default)]
struct NameUse {
    prefix: bool,
    other: bool,
    positional: bool,
}

#[derive(Debug, Clone, Default)]
struct ExpressionUses {
    names: BTreeMap<String, NameUse>,
    /// A `U&"..."` identifier that could not be decoded; conservatively every
    /// changed older name counts.
    unreadable_escape: bool,
}

impl ExpressionUses {
    fn add(&mut self, name: &str, suffix: Suffix) {
        let folded = fold(name);
        if folded.is_empty() {
            return;
        }
        let u = self.names.entry(folded).or_default();
        match suffix {
            Suffix::Prefix => u.prefix = true,
            Suffix::Positional => u.positional = true,
            Suffix::Other => u.other = true,
        }
    }

    fn reports(&self, name: &str, o: &Older) -> bool {
        if self.unreadable_escape {
            return !o.same || !o.order_same;
        }
        let Some(u) = self.names.get(&fold(name)) else {
            return false;
        };
        if u.positional {
            !o.same || !o.order_same
        } else if u.other {
            !o.same
        } else if u.prefix {
            !o.itself
        } else {
            false
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn suffix_after(expr: &str, idx: usize) -> Suffix {
    let mut rest = expr[idx..]
        .char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .map(|(_, c)| c);
    match rest.next() {
        Some('.') => match rest.next() {
            Some('*') | None => Suffix::Other,
            Some(_) => Suffix::Prefix,
        },
        Some('[') => Suffix::Positional,
        _ => Suffix::Other,
    }
}

/// Decode one `\XXXX`, `\+XXXXXX`, `\\` or `\"` escape of a `U&"..."` name.
fn unescape_unicode_at(chars: &[(usize, char)], slash: usize, out: &mut String) -> Option<usize> {
    let next = slash.checked_add(1)?;
    if next >= chars.len() {
        return None;
    }
    let (_, c) = chars[next];
    let hex = |start: usize, n: usize| -> Option<char> {
        if start + n > chars.len() {
            return None;
        }
        let mut s = String::with_capacity(n);
        for k in 0..n {
            let h = chars[start + k].1;
            if !h.is_ascii_hexdigit() {
                return None;
            }
            s.push(h);
        }
        char::from_u32(u32::from_str_radix(&s, 16).ok()?)
    };
    if c == '\\' {
        out.push('\\');
        Some(next + 1)
    } else if c == '"' {
        out.push('"');
        Some(next + 1)
    } else if c == '+' {
        out.push(hex(next + 1, 6)?);
        Some(next + 7)
    } else {
        out.push(hex(next, 4)?);
        Some(next + 4)
    }
}

/// The identifiers a SQL expression may name, folded, with how each is used.
/// Every plain word and every quoted, backquoted or `U&"..."` name is read;
/// words of a string literal are among them, which can only warn once too
/// often. Escaped identifiers are decoded before they are compared.
fn expression_uses(expr: &str) -> ExpressionUses {
    let chars: Vec<(usize, char)> = expr.char_indices().collect();
    let mut uses = ExpressionUses::default();
    let mut i = 0;
    while i < chars.len() {
        let (start, ch) = chars[i];
        if is_word_char(ch) {
            let mut j = i + 1;
            while j < chars.len() && is_word_char(chars[j].1) {
                j += 1;
            }
            let end = if j < chars.len() {
                chars[j].0
            } else {
                expr.len()
            };
            uses.add(&expr[start..end], suffix_after(expr, end));
            i = j;
        } else {
            i += 1;
        }
    }

    let mut i = 0;
    while i < chars.len() {
        let (_, ch) = chars[i];
        let escaped = (ch == 'U' || ch == 'u')
            && i + 2 < chars.len()
            && chars[i + 1].1 == '&'
            && chars[i + 2].1 == '"';
        if escaped {
            let mut j = i + 3;
            let mut decoded = String::new();
            let mut closed = None;
            let mut bad = false;
            while j < chars.len() {
                let (byte, c) = chars[j];
                if c == '\\' {
                    match unescape_unicode_at(&chars, j, &mut decoded) {
                        Some(next) => {
                            j = next;
                            continue;
                        }
                        None => {
                            bad = true;
                            break;
                        }
                    }
                }
                if c == '"' {
                    if j + 1 < chars.len() && chars[j + 1].1 == '"' {
                        decoded.push('"');
                        j += 2;
                        continue;
                    }
                    closed = Some((decoded.clone(), byte + c.len_utf8()));
                    break;
                }
                decoded.push(c);
                j += 1;
            }
            if let Some((name, end)) = closed {
                uses.add(&name, suffix_after(expr, end));
                i = j + 1;
                continue;
            }
            uses.unreadable_escape = true;
            if bad {
                i += 2;
                continue;
            }
            break;
        }
        if ch == '"' || ch == '`' {
            let quote = ch;
            let mut j = i + 1;
            let mut content = String::new();
            let mut closed = None;
            while j < chars.len() {
                let (byte, c) = chars[j];
                if c == quote {
                    if j + 1 < chars.len() && chars[j + 1].1 == quote {
                        content.push(quote);
                        j += 2;
                        continue;
                    }
                    closed = Some((content.clone(), byte + c.len_utf8()));
                    break;
                }
                content.push(c);
                j += 1;
            }
            if let Some((name, end)) = closed {
                uses.add(&name, suffix_after(expr, end));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    uses
}

/// The identifiers a SQL expression may name, folded.
#[cfg(test)]
fn words(expr: &str) -> Vec<String> {
    expression_uses(expr).names.into_keys().collect()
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
                wants: Wants::Column(Box::new(|name, _| columns.contains(&fold(name)))),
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
pub struct Unclassified {
    pub warehouse_id: Uuid,
    pub schema: String,
    pub table: String,
    pub tag_id: Uuid,
    /// The older name, which kept snapshots have.
    pub column: String,
    /// The name that carries the classification.
    pub classified: String,
    /// Another column of the table has the older name today.
    pub in_use: bool,
}

/// The classifications that columns of live tables carry and their older names
/// in kept snapshots do not.
pub async fn unclassified_older_names_via(
    conn: &mut sqlx::PgConnection,
) -> Result<Vec<Unclassified>, CompileError> {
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
    let at = |r: &Row| (r.1, fold(&r.2), fold(&r.3));
    let has: HashSet<_> = rows.iter().map(|r| (r.0, at(r), fold(&r.4))).collect();
    let mut tables: BTreeMap<_, Vec<&Row>> = BTreeMap::new();
    for r in &rows {
        tables.entry(at(r)).or_default().push(r);
    }
    let keys: Vec<TableKey> = tables
        .values()
        .map(|rows| TableKey {
            warehouse_id: rows[0].1,
            schema: rows[0].2.clone(),
            table: rows[0].3.clone(),
        })
        .collect();
    let mut out = Vec::new();
    for ((table, rows), h) in tables.iter().zip(histories(conn, &keys).await?) {
        for r in rows {
            for (column, in_use) in h.older_names_of(&r.4) {
                if !has.contains(&(r.0, table.clone(), fold(&column))) {
                    out.push(Unclassified {
                        warehouse_id: r.1,
                        schema: r.2.clone(),
                        table: r.3.clone(),
                        tag_id: r.0,
                        column,
                        classified: r.4.clone(),
                        in_use,
                    });
                }
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| {
        (a.tag_id, &a.column) == (b.tag_id, &b.column)
            && a.table == b.table
            && a.schema == b.schema
            && a.warehouse_id == b.warehouse_id
    });
    Ok(out)
}

/// Those a start may write: a name another column has today is left alone, so
/// nothing that is read today changes. The rest is for the Governance overview.
async fn missing_older_names(
    conn: &mut sqlx::PgConnection,
) -> Result<Vec<Unclassified>, CompileError> {
    let mut out = unclassified_older_names_via(conn).await?;
    out.retain(|o| !o.in_use);
    Ok(out)
}

/// A mask or a column deny that does not cover an older name of its column.
#[derive(Debug, Clone, PartialEq)]
pub struct Unrestricted {
    pub row: PermRow,
    pub catalog: String,
    pub column: String,
    pub in_use: bool,
}

/// The masks and denies on a column by its plain name that kept snapshots do
/// not have under that name and that nothing like them covers there.
pub async fn unrestricted_older_names_via(
    conn: &mut sqlx::PgConnection,
) -> Result<Vec<Unrestricted>, CompileError> {
    let catalogs: Vec<(Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT c.id, c.name, w.id FROM registry.catalogs c \
           JOIN catalog.warehouses w ON w.id = c.warehouse_id \
          WHERE w.lakekeeper_warehouse_id IS NOT NULL ORDER BY c.name",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    let mut out = Vec::new();
    for (catalog_id, catalog, warehouse_id) in catalogs {
        let (grants, rules) = follow::rows_of_catalog_via(conn, catalog_id)
            .await
            .map_err(perm_error)?;
        let rows: Vec<PermRow> = grants
            .iter()
            .filter(|g| g.effect == Effect::Deny)
            .map(|g| PermRow::Grant(g.clone()))
            .chain(
                rules
                    .iter()
                    .filter(|r| matches!(r.kind, RuleKind::Mask { .. }))
                    .map(|r| PermRow::Rule(r.clone())),
            )
            .filter(|r| literal_column(r.scope()).is_some())
            .collect();
        let keys: Vec<TableKey> = rows
            .iter()
            .filter_map(|r| literal_column(r.scope()))
            .map(|(schema, table, _)| TableKey {
                warehouse_id,
                schema: schema.into(),
                table: table.into(),
            })
            .collect();
        for (row, h) in rows.iter().zip(histories(conn, &keys).await?) {
            let Some((schema, table, column)) = literal_column(row.scope()) else {
                continue;
            };
            for (older, in_use) in h.older_names_of(column) {
                let mv = column_move(catalog_id, schema, table, column, &older);
                if follow::cover(row, &grants, &rules, &mv, &PermFollow::default()) != Cover::Full {
                    out.push(Unrestricted {
                        row: row.clone(),
                        catalog: catalog.clone(),
                        column: older,
                        in_use,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// The levels of a scope that names one column plainly.
fn literal_column(s: &Scope) -> Option<(&str, &str, &str)> {
    let plain = |l: &'_ Option<String>| l.as_deref().is_some_and(is_literal);
    (plain(&s.schema) && plain(&s.table) && plain(&s.column)).then(|| {
        (
            s.schema.as_deref().unwrap_or_default(),
            s.table.as_deref().unwrap_or_default(),
            s.column.as_deref().unwrap_or_default(),
        )
    })
}

fn column_move(catalog_id: Uuid, schema: &str, table: &str, from: &str, to: &str) -> Move {
    let at = |column: &str| follow::Coord {
        schema: schema.into(),
        table: table.into(),
        column: Some(column.into()),
    };
    Move {
        catalog_id,
        from: at(from),
        to: at(to),
    }
}

fn perm_error(e: PermError) -> CompileError {
    match e {
        PermError::Db(e) => CompileError::from_db(e),
        e => CompileError::Db(e.to_string()),
    }
}

// ── a restriction added after a rename ─────────────────────────────────────

/// What became of an older name when its column was restricted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OlderNameOutcome {
    /// The restriction was put on it too.
    Covered,
    /// Another column has this name today, so it was left as it is: those
    /// versions show the column's values under it.
    InUse,
    /// It has another mask, which stays.
    OtherMask,
    /// The restriction was changed, and its copy on this name followed.
    Updated,
    /// The restriction was changed. This name does not carry it as it now
    /// stands (its copy was edited or removed by hand) and was left as it is.
    Differs,
    /// The restriction was removed, or moved off the column. This name still
    /// has this one.
    Kept,
    /// The older versions could not be read. `column` is the name asked for.
    Unknown,
}

/// An older name of a column that was just restricted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct OlderName {
    pub column: String,
    pub outcome: OlderNameOutcome,
    /// The grant or rule on that name: the one changed, or left there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    /// Said on `kept`: a column of today's table has this name, so what stays
    /// on it restricts that column. Absent when no column does.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub column_in_use: bool,
}

impl OlderName {
    #[must_use]
    pub fn new(column: impl Into<String>, outcome: OlderNameOutcome) -> Self {
        Self {
            column: column.into(),
            outcome,
            id: None,
            column_in_use: false,
        }
    }
}

/// The older names of `column` in kept snapshots, each with whether another
/// column has it today. `None`: they could not be read. Empty for a table egret
/// does not hold.
pub async fn older_names_via(
    conn: &mut sqlx::PgConnection,
    warehouse_id: Uuid,
    schema: &str,
    table: &str,
    column: &str,
) -> Result<Option<Vec<(String, bool)>>, CompileError> {
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM catalog.warehouses \
                         WHERE id = $1 AND lakekeeper_warehouse_id IS NOT NULL)",
    )
    .bind(warehouse_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    if !held || column.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let key = TableKey {
        warehouse_id,
        schema: schema.into(),
        table: table.into(),
    };
    let mut sp = conn.begin().await.map_err(CompileError::from_db)?;
    match histories(&mut sp, &[key]).await {
        Ok(h) => {
            sp.commit().await.map_err(CompileError::from_db)?;
            Ok(Some(
                h.first()
                    .map_or_else(Vec::new, |h| h.older_names_of(column)),
            ))
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not read the older names of a column");
            sp.rollback().await.map_err(CompileError::from_db)?;
            Ok(None)
        }
    }
}

/// Put the mask or deny `row`, just written on a column, on the column's older
/// names too, before the write's recompile. Returns what became of each and the
/// rows written.
pub async fn restrict_older_names_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    row: &PermRow,
) -> Result<(Vec<OlderName>, follow::Copies), CompileError> {
    let mut copies = follow::Copies::default();
    let restricts = match row {
        PermRow::Grant(g) => g.effect == Effect::Deny,
        PermRow::Rule(r) => {
            matches!(r.kind, RuleKind::Mask { .. }) && matches!(r.selector, Selector::Path(_))
        }
    };
    if !restricts {
        return Ok((Vec::new(), copies));
    }
    let scope = row.scope();
    let Some((schema, table, column)) = literal_column(scope) else {
        return Ok((Vec::new(), copies));
    };
    let Some((_, warehouse_id)) = embedded(tx, scope.catalog_id).await? else {
        return Ok((Vec::new(), copies));
    };
    let Some(names) = older_names_via(tx, warehouse_id, schema, table, column).await? else {
        let unknown = OlderName::new(column, OlderNameOutcome::Unknown);
        return Ok((vec![unknown], copies));
    };
    let mut out = Vec::new();
    for (older, in_use) in names {
        let mv = column_move(scope.catalog_id, schema, table, column, &older);
        let (grants, rules) = follow::rows_of_catalog_via(tx, scope.catalog_id)
            .await
            .map_err(perm_error)?;
        let pending = PermFollow::default();
        if follow::cover(row, &grants, &rules, &mv, &pending) == Cover::Full {
            continue;
        }
        let masked = || {
            rules.iter().any(|r| {
                matches!(r.kind, RuleKind::Mask { .. })
                    && matches!(&r.selector, Selector::Path(s) if follow::reaches(s, &mv.to))
            })
        };
        let outcome = if in_use {
            OlderNameOutcome::InUse
        } else if matches!(row, PermRow::Rule(_)) && masked() {
            OlderNameOutcome::OtherMask
        } else {
            let mut plan = PermFollow::default();
            match row {
                PermRow::Grant(g) => plan.copy_grants.push(g.clone()),
                PermRow::Rule(r) => plan.copy_rules.push(r.clone()),
            }
            let made = follow::copy_in_tx(tx, &plan, &mv)
                .await
                .map_err(perm_error)?;
            copies.grants.extend(made.grants);
            copies.rules.extend(made.rules);
            OlderNameOutcome::Covered
        };
        out.push(OlderName::new(older, outcome));
    }
    Ok((out, copies))
}

// ── a restriction changed or removed after a rename ────────────────────────

/// The column a mask or a deny restricts, when `row` is one on a column by its
/// plain name: `(catalog, schema, table, column)`.
pub(crate) fn restricted_column(row: &PermRow) -> Option<(Uuid, &str, &str, &str)> {
    let scope = match row {
        PermRow::Grant(g) if g.effect == Effect::Deny => &g.scope,
        PermRow::Rule(r) if matches!(r.kind, RuleKind::Mask { .. }) => match &r.selector {
            Selector::Path(s) => s,
            Selector::Tag { .. } => return None,
        },
        _ => return None,
    };
    let (schema, table, column) = literal_column(scope)?;
    Some((scope.catalog_id, schema, table, column))
}

fn row_id(row: &PermRow) -> Uuid {
    match row {
        PermRow::Grant(g) => g.id,
        PermRow::Rule(r) => r.id,
    }
}

/// Equal in everything but the id and a rule's name.
fn same_body(a: &PermRow, b: &PermRow) -> bool {
    match (a, b) {
        (PermRow::Grant(a), PermRow::Grant(b)) => follow::grant_key(a) == follow::grant_key(b),
        (PermRow::Rule(a), PermRow::Rule(b)) => follow::rule_key(a) == follow::rule_key(b),
        _ => false,
    }
}

/// `row` as its copy on `mv.to` would be, under `id` and `name`.
fn moved_row(row: &PermRow, mv: &Move, id: Uuid, name: Option<&str>) -> PermRow {
    match row {
        PermRow::Grant(g) => PermRow::Grant(egret_perm::Grant {
            id,
            scope: follow::moved_scope(&g.scope, mv),
            ..g.clone()
        }),
        PermRow::Rule(r) => PermRow::Rule(Rule {
            id,
            name: name.unwrap_or(&r.name).to_string(),
            selector: Selector::Path(follow::moved_scope(row.scope(), mv)),
            ..r.clone()
        }),
    }
}

/// The catalog's deny grants or path mask rules, as `like` is one or the other,
/// that name a column of `mv`'s table plainly: `(column, row)`, and every row
/// read, for [`follow::cover`].
struct Rows {
    grants: Vec<egret_perm::Grant>,
    rules: Vec<Rule>,
}

impl Rows {
    async fn read(conn: &mut sqlx::PgConnection, catalog_id: Uuid) -> Result<Self, CompileError> {
        let (grants, rules) = follow::rows_of_catalog_via(conn, catalog_id)
            .await
            .map_err(perm_error)?;
        Ok(Self { grants, rules })
    }

    fn on(&self, like: &PermRow, schema: &str, table: &str, column: &str) -> Vec<PermRow> {
        let all: Vec<PermRow> = match like {
            PermRow::Grant(_) => self.grants.iter().cloned().map(PermRow::Grant).collect(),
            PermRow::Rule(_) => self.rules.iter().cloned().map(PermRow::Rule).collect(),
        };
        all.into_iter()
            .filter(|r| {
                restricted_column(r).is_some_and(|(_, s, t, c)| {
                    fold(s) == fold(schema) && fold(t) == fold(table) && fold(c) == fold(column)
                })
            })
            .collect()
    }

    /// Whether what is on `mv.to`, leaving out `without`, restricts it at least
    /// as `row` does. A NULL mask shows nothing, so it is as strict as any.
    fn holds(&self, row: &PermRow, mv: &Move, without: Option<Uuid>) -> bool {
        let grants: Vec<_> = self
            .grants
            .iter()
            .filter(|g| Some(g.id) != without)
            .cloned()
            .collect();
        let rules: Vec<_> = self
            .rules
            .iter()
            .filter(|r| Some(r.id) != without)
            .cloned()
            .collect();
        let pending = PermFollow::default();
        if follow::cover(row, &grants, &rules, mv, &pending) == Cover::Full {
            return true;
        }
        let PermRow::Rule(r) = row else { return false };
        let null = PermRow::Rule(Rule {
            kind: RuleKind::Mask {
                mask_type: "MASK_NULL".into(),
                value_expr: None,
            },
            ..r.clone()
        });
        follow::cover(&null, &grants, &rules, mv, &pending) == Cover::Full
    }
}

/// A copy to rewrite: the row as it is and as it is to be.
pub struct CopyUpdate {
    pub before: PermRow,
    pub after: PermRow,
}

/// What to do on the older names when the restriction `before` became `after`,
/// both on the same column and already written. A copy still equal to `before`
/// follows; anything else is left, and told unless it is at least as strict.
/// On a name another column has today nothing is loosened.
pub async fn follow_change_via(
    conn: &mut sqlx::PgConnection,
    before: &PermRow,
    after: &PermRow,
) -> Result<(Vec<OlderName>, Vec<CopyUpdate>), CompileError> {
    let (mut out, mut updates) = (Vec::new(), Vec::new());
    let Some((catalog_id, schema, table, column)) = restricted_column(after) else {
        return Ok((out, updates));
    };
    let Some((_, warehouse_id)) = embedded(conn, catalog_id).await? else {
        return Ok((out, updates));
    };
    let Some(names) = older_names_via(conn, warehouse_id, schema, table, column).await? else {
        out.push(OlderName::new(column, OlderNameOutcome::Unknown));
        return Ok((out, updates));
    };
    for (older, in_use) in names {
        let mv = column_move(catalog_id, schema, table, column, &older);
        let rows = Rows::read(conn, catalog_id).await?;
        let there = rows.on(after, schema, table, &older);
        let was = moved_row(before, &mv, row_id(before), None);
        let copy = there.iter().find(|r| same_body(r, &was));
        let holds = rows.holds(after, &mv, None);
        if let Some(copy) = copy {
            let name = match copy {
                PermRow::Rule(r) => Some(r.name.as_str()),
                PermRow::Grant(_) => None,
            };
            let next = moved_row(after, &mv, row_id(copy), name);
            if same_body(copy, &next) {
                continue;
            }
            // Another row on the column is still as `before` was: the copy
            // stands for it too.
            let shared = rows
                .on(after, schema, table, column)
                .iter()
                .any(|r| row_id(r) != row_id(after) && same_body(r, before));
            // A second mask that reaches the name would then differ from it.
            let other_mask = matches!(after, PermRow::Rule(_))
                && rows.rules.iter().any(|r| {
                    r.id != row_id(copy)
                        && matches!(r.kind, RuleKind::Mask { .. })
                        && matches!(&r.selector, Selector::Path(s) if follow::reaches(s, &mv.to))
                });
            let stricter = || {
                let alone = Rows {
                    grants: match &next {
                        PermRow::Grant(g) => vec![g.clone()],
                        PermRow::Rule(_) => Vec::new(),
                    },
                    rules: match &next {
                        PermRow::Rule(r) => vec![r.clone()],
                        PermRow::Grant(_) => Vec::new(),
                    },
                };
                alone.holds(before, &mv, None)
            };
            if !shared && !other_mask && (!in_use || stricter()) {
                out.push(OlderName {
                    column: older,
                    outcome: OlderNameOutcome::Updated,
                    id: Some(row_id(copy)),
                    column_in_use: false,
                });
                updates.push(CopyUpdate {
                    before: copy.clone(),
                    after: next,
                });
                continue;
            }
        }
        if holds {
            continue;
        }
        out.push(OlderName {
            column: older,
            outcome: if in_use {
                OlderNameOutcome::InUse
            } else {
                OlderNameOutcome::Differs
            },
            id: copy.or_else(|| there.first()).map(row_id),
            column_in_use: false,
        });
    }
    Ok((out, updates))
}

/// The restrictions of `removed`'s kind that its column's older names still
/// have, once `removed` is gone from the column. On a name another column has
/// today, only its copy: anything else there is that column's.
pub async fn left_on_older_names_via(
    conn: &mut sqlx::PgConnection,
    removed: &PermRow,
) -> Result<Vec<OlderName>, CompileError> {
    let Some((catalog_id, schema, table, column)) = restricted_column(removed) else {
        return Ok(Vec::new());
    };
    let Some((_, warehouse_id)) = embedded(conn, catalog_id).await? else {
        return Ok(Vec::new());
    };
    let Some(names) = older_names_via(conn, warehouse_id, schema, table, column).await? else {
        return Ok(vec![OlderName::new(column, OlderNameOutcome::Unknown)]);
    };
    let mut out = Vec::new();
    if names.is_empty() {
        return Ok(out);
    }
    let rows = Rows::read(conn, catalog_id).await?;
    for (older, in_use) in names {
        let mv = column_move(catalog_id, schema, table, column, &older);
        let was = moved_row(removed, &mv, row_id(removed), None);
        for r in rows.on(removed, schema, table, &older) {
            if row_id(&r) != row_id(removed) && (!in_use || same_body(&r, &was)) {
                out.push(OlderName {
                    column: older.clone(),
                    outcome: OlderNameOutcome::Kept,
                    id: Some(row_id(&r)),
                    column_in_use: in_use,
                });
            }
        }
    }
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
/// removes afterwards stays removed. Later runs add only what a server of an
/// older version moved meanwhile ([`list_moves_of_older_servers`]).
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
    if first.is_none() {
        list_moves_of_older_servers(&mut tx).await?;
    }
    let left: Vec<Unclassified> = if any_classified(&mut tx).await? {
        unclassified_older_names_via(&mut tx).await?
    } else {
        Vec::new()
    };
    tx.commit().await.map_err(db)?;
    let in_use = left.iter().filter(|o| o.in_use).count();
    if in_use > 0 {
        tracing::warn!(
            names = in_use,
            "older versions of tables have classified columns under names that other columns use \
             now; the Governance overview lists them"
        );
    }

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

/// A server of an older version, still running while the new one started, moves
/// a renamed column's classifications without leaving them on the old name. It
/// records each move, so those since the list was last made are listed too. A
/// name that was classified or declassified after the move has been dealt with:
/// listing it again could put back what an administrator removed.
async fn list_moves_of_older_servers(conn: &mut sqlx::PgConnection) -> Result<(), CompileError> {
    // A move is recorded with the time its transaction began: look back a little.
    sqlx::query(
        "WITH was AS (SELECT listed_at FROM catalog_tag_older_names_listed FOR UPDATE), \
              moved AS ( \
                SELECT split_part(l.resource_id, ':', 1)::uuid AS warehouse_id, l.detail, l.ts \
                  FROM audit.audit_log l, was \
                 WHERE l.kind = 'mutation' AND l.action = 'tag:move' \
                   AND l.resource_type = 'catalog' AND l.ts > was.listed_at - interval '5 minutes' \
                   AND l.detail->>'trigger' = 'iceberg_column_rename' \
                   AND l.detail->>'source_kept' = 'false'), \
              stamped AS (UPDATE catalog_tag_older_names_listed SET listed_at = now()) \
         INSERT INTO catalog_tag_older_names \
                (tag_id, warehouse_id, schema_name, table_name, column_name) \
         SELECT t.id, m.warehouse_id, m.detail->'before'->>'schema', \
                m.detail->'before'->>'table', m.detail->'before'->>'column' \
           FROM moved m CROSS JOIN LATERAL jsonb_array_elements(m.detail->'tags') AS g(tag) \
           JOIN tags t ON t.id = (g.tag->>'id')::uuid \
          WHERE NOT EXISTS ( \
                SELECT 1 FROM audit.audit_log d \
                 WHERE d.kind = 'mutation' AND d.action IN ('tag:assign', 'tag:unassign') \
                   AND d.resource_type = 'catalog' AND d.ts >= m.ts \
                   AND d.detail->>'tag_id' = t.id::text \
                   AND lower(d.resource_id) = lower(m.warehouse_id::text || ':' \
                       || (m.detail->'before'->>'schema') || '.' \
                       || (m.detail->'before'->>'table') || '.' \
                       || (m.detail->'before'->>'column'))) \
         ON CONFLICT DO NOTHING",
    )
    .execute(&mut *conn)
    .await
    .map_err(CompileError::from_db)?;
    Ok(())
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
            && fold(&o.schema) == fold(schema)
            && fold(&o.table) == fold(table)
            && listed
                .iter()
                .any(|(tag, column)| *tag == o.tag_id && fold(column) == fold(&o.column));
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
            "column_classified": o.classified,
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
                ever: Vec::new(),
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
            ever: vec![
                fields(&[(1, "id"), (2, "salary"), (3, "hours")]),
                fields(&[(1, "id"), (2, "salary"), (3, "time")]),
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

        let older = |column: &str| h.older_names_of(column);
        assert_eq!(older("PAY"), [("salary".to_string(), false)]);
        // The older name itself: today's name is not an older one.
        assert_eq!(older("salary"), []);
        // Dropped under a name no kept snapshot has; another column is `hours` now.
        assert_eq!(older("time"), [("hours".to_string(), true)]);
        assert_eq!(older("hours"), []);
        assert_eq!(older("never"), []);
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
