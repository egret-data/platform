//! Data-tab sources: resolve a tab's source to SQL and check the viewer's read
//! (spec §5–§6, S1-8, S1-9).
//!
//! Every SQL text a source contributes (a `sql` tab, a virtual dataset, a saved
//! query) passes the existing read-only gate (`egret_apps::readonly`, the same
//! checker the Data Apps query gateway uses) before it is wrapped as a subquery;
//! the engine then runs it as the viewer, so Ranger/Cedar row filters and masks
//! apply. Dataset and saved-query sources also need the viewer's object read.

use std::collections::BTreeMap;

use egret_apps::readonly::{check_read_only, EngineDialect, ReadOnlyError};
use egret_core::authz::{require, require_object, ObjectRef, Pdp};
use egret_core::{Error, WorkspaceContext};
use egret_metastore::Db;
use egret_query_api::{quote_ident, Engine};
use uuid::Uuid;

use crate::dto::{TabSource, ValidationError, WorkbookDoc};

/// A `sql` tab is arbitrary SQL, so authoring, saving or opening one needs the
/// workspace's `query:run`, as Data Apps authoring does (`egret_apps::gateway`).
pub const QUERY_RUN: &str = "query:run";

/// `query:run` when `doc` carries a `sql` source that `before` (the stored
/// document, `None` on create) does not: an editor without it can still save
/// other changes to a workbook whose SQL tabs someone else wrote. A refusal is
/// the plain permission error (403 `forbidden`).
pub async fn require_sql_authoring(
    pdp: &dyn Pdp,
    ctx: &WorkspaceContext,
    doc: &WorkbookDoc,
    before: Option<&WorkbookDoc>,
) -> Result<(), Error> {
    let known = |src: &TabSource| before.is_some_and(|b| sources_of(b).any(|s| s == src));
    let introduces_sql =
        sources_of(doc).any(|src| matches!(src, TabSource::Sql { .. }) && !known(src));
    if introduces_sql {
        require(pdp, ctx, QUERY_RUN).await?;
    }
    Ok(())
}

/// Every source a document carries: its tabs' and its table objects' (schema 2).
pub(crate) fn sources_of(doc: &WorkbookDoc) -> impl Iterator<Item = &TabSource> {
    doc.tabs.iter().flat_map(|t| {
        t.source
            .iter()
            .chain(t.objects.iter().filter_map(|o| match o {
                crate::dto::SheetObject::Table { source, .. } => Some(source),
                _ => None,
            }))
    })
}

/// The sources of `doc`'s table objects that `before` (the stored document, `None` on create)
/// does not carry, each once: a source new to the document (G3 A6).
pub fn new_table_sources<'a>(
    doc: &'a WorkbookDoc,
    before: Option<&WorkbookDoc>,
) -> Vec<&'a TabSource> {
    let mut out: Vec<&TabSource> = Vec::new();
    for src in doc.tabs.iter().flat_map(|t| {
        t.objects.iter().filter_map(|o| match o {
            crate::dto::SheetObject::Table { source, .. } => Some(source),
            _ => None,
        })
    }) {
        let known = before.is_some_and(|b| sources_of(b).any(|s| s == src));
        if !known && !out.contains(&src) {
            out.push(src);
        }
    }
    out
}

/// A physical table; the session pins its Iceberg snapshot when it has a catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinTarget {
    pub catalog: Option<String>,
    pub schema: String,
    pub table: String,
}

impl PinTarget {
    /// Key in the session's `snaps` map; `None` when the table cannot be pinned.
    pub fn key(&self) -> Option<String> {
        self.catalog
            .as_ref()
            .map(|c| format!("{c}.{}.{}", self.schema, self.table))
    }

    fn relation(&self, engine: Engine) -> String {
        let mut parts = Vec::with_capacity(3);
        if let Some(c) = &self.catalog {
            parts.push(quote_ident(engine, c));
        }
        parts.push(quote_ident(engine, &self.schema));
        parts.push(quote_ident(engine, &self.table));
        parts.join(".")
    }

    /// SQL reading the table's current Iceberg snapshot id, or `None` when the
    /// engine or table cannot be pinned (StarRocks, no catalog).
    pub fn snapshot_sql(&self, engine: Engine) -> Option<String> {
        let catalog = self.catalog.as_ref()?;
        match engine {
            Engine::Trino => Some(egret_query_api::iceberg_snapshot_sql(
                catalog,
                &self.schema,
                &self.table,
            )),
            Engine::StarRocks => None,
        }
    }
}

/// SQL body of a resolved source, usable in a `FROM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceBody {
    Table(PinTarget),
    Subquery { sql: String, alias: &'static str },
}

impl SourceBody {
    pub fn from_clause(&self, engine: Engine, pins: &BTreeMap<String, i64>) -> String {
        match self {
            SourceBody::Table(t) => {
                let rel = t.relation(engine);
                match (engine, t.key().and_then(|k| pins.get(&k))) {
                    (Engine::Trino, Some(snap)) => format!("{rel} FOR VERSION AS OF {snap}"),
                    _ => rel,
                }
            }
            SourceBody::Subquery { sql, alias } => format!("(\n{sql}\n) AS {alias}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSource {
    pub database_id: Uuid,
    pub engine: Engine,
    /// Object label for `403 source_forbidden { object }`.
    pub object: String,
    pub body: SourceBody,
}

impl ResolvedSource {
    pub fn from_clause(&self, pins: &BTreeMap<String, i64>) -> String {
        self.body.from_clause(self.engine, pins)
    }

    pub fn describe_sql(&self, pins: &BTreeMap<String, i64>) -> String {
        format!("SELECT * FROM {}", self.from_clause(pins))
    }

    /// The table a session pins, when the source is a physical table.
    pub fn pin_target(&self) -> Option<&PinTarget> {
        match &self.body {
            SourceBody::Table(t) => Some(t),
            SourceBody::Subquery { .. } => None,
        }
    }

    /// The key session pins and the refresh point hold this source's snapshot under.
    pub(crate) fn pin_key(&self) -> Option<String> {
        self.pin_target().and_then(|t| t.key())
    }

    /// Whether [`Self::from_clause`] reads a fixed snapshot with these pins.
    pub(crate) fn is_pinned(&self, pins: &BTreeMap<String, i64>) -> bool {
        self.engine == Engine::Trino && self.pin_key().is_some_and(|k| pins.contains_key(&k))
    }
}

#[derive(Debug)]
pub enum SourceError {
    /// The viewer may not read the dataset / saved query (or the engine said 403).
    Forbidden {
        object: String,
    },
    /// The database, dataset or saved query is not in this workspace.
    NotFound(String),
    Invalid(ValidationError),
    Core(Error),
}

impl From<Error> for SourceError {
    fn from(e: Error) -> Self {
        Self::Core(e)
    }
}

fn internal(e: sqlx::Error) -> SourceError {
    SourceError::Core(Error::Internal(e.into()))
}

/// Run the read-only gate and strip one trailing `;` so the text can be wrapped.
pub fn read_only_sql(sql: &str, engine: Engine, field: &str) -> Result<String, ValidationError> {
    let dialect = match engine {
        Engine::Trino => EngineDialect::Trino,
        Engine::StarRocks => EngineDialect::StarRocks,
    };
    check_read_only(sql, dialect).map_err(|e| {
        let why = match e {
            ReadOnlyError::Unparseable(m) => {
                format!("the SQL could not be parsed, so it cannot be shown to be read-only ({m})")
            }
            ReadOnlyError::NotExactlyOne(n) => {
                format!("exactly one statement is allowed, got {n}")
            }
            ReadOnlyError::NotReadOnly(what) => {
                format!("sheet sources may only read data: {what} is not allowed")
            }
        };
        ValidationError::new(field, why)
    })?;
    Ok(sql[..statement_end(sql, engine)].trim_start().to_string())
}

/// Byte offset just past the statement's last token: drops what follows it —
/// whitespace, `;` terminators and trailing comments (`SELECT 1;--c`) — so the
/// text can be wrapped as a subquery. Quotes and comments inside the statement
/// are kept as written. The gate has already allowed exactly one statement, so
/// any `;` outside quotes and comments is a terminator.
fn statement_end(sql: &str, engine: Engine) -> usize {
    let b = sql.as_bytes();
    let mut end = 0;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        // The gate refuses StarRocks `#` comments, so `--` is the only line comment.
        let line_comment = c == b'-' && b.get(i + 1) == Some(&b'-');
        if line_comment {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else if matches!(c, b'\'' | b'"' | b'`') {
            // `''` (and `""`, ``` `` ```) inside a quoted run is an escaped quote:
            // the run simply continues, so the doubled form needs no special case.
            i += 1;
            while i < b.len() && b[i] != c {
                if engine == Engine::StarRocks && b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            end = i;
        } else {
            i += 1;
            if !c.is_ascii_whitespace() && c != b';' {
                end = i;
            }
        }
    }
    end
}

async fn database_engine(db: &Db, ctx: &WorkspaceContext, id: Uuid) -> Result<Engine, SourceError> {
    let engine: Option<String> = sqlx::query_scalar(
        "SELECT engine FROM query.databases WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(ctx.workspace_id.0)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let engine = engine.ok_or_else(|| SourceError::NotFound("database".into()))?;
    Engine::parse(&engine).ok_or_else(|| {
        SourceError::Invalid(ValidationError::new(
            "source.database_id",
            format!("engine {engine} cannot back a sheet"),
        ))
    })
}

async fn object_read(
    pdp: &dyn Pdp,
    ctx: &WorkspaceContext,
    action: &str,
    object: ObjectRef,
    label: &str,
) -> Result<(), SourceError> {
    match require_object(pdp, ctx, action, object).await {
        Ok(()) => Ok(()),
        Err(Error::Forbidden) => Err(SourceError::Forbidden {
            object: label.to_string(),
        }),
        Err(e) => Err(e.into()),
    }
}

#[derive(sqlx::FromRow)]
struct DatasetRow {
    database_id: Uuid,
    name: String,
    catalog: Option<String>,
    schema_name: Option<String>,
    table_name: Option<String>,
    sql: Option<String>,
    folder_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct SavedQueryRow {
    database_id: Option<Uuid>,
    name: String,
    sql: String,
    folder_id: Option<Uuid>,
}

/// Resolve `source` for the viewer in `ctx`: workspace scoping, object reads
/// for datasets and saved queries, and the read-only gate for SQL text.
pub async fn resolve(
    db: &Db,
    pdp: &dyn Pdp,
    ctx: &WorkspaceContext,
    source: &TabSource,
) -> Result<ResolvedSource, SourceError> {
    match source {
        TabSource::Table {
            database_id,
            catalog,
            schema,
            table,
        } => {
            let engine = database_engine(db, ctx, *database_id).await?;
            Ok(ResolvedSource {
                database_id: *database_id,
                engine,
                object: format!("{catalog}.{schema}.{table}"),
                body: SourceBody::Table(PinTarget {
                    catalog: Some(catalog.clone()),
                    schema: schema.clone(),
                    table: table.clone(),
                }),
            })
        }
        TabSource::Dataset { dataset_id } => {
            let row: DatasetRow = sqlx::query_as(
                "SELECT database_id, name, catalog, schema_name, table_name, sql, folder_id \
                   FROM analytics.datasets \
                  WHERE id = $1 AND workspace_id = $2 AND deleted_at IS NULL",
            )
            .bind(dataset_id)
            .bind(ctx.workspace_id.0)
            .fetch_optional(&db.pool)
            .await
            .map_err(internal)?
            .ok_or_else(|| SourceError::NotFound("dataset".into()))?;
            let object = format!("dataset {}", row.name);
            object_read(
                pdp,
                ctx,
                "dataset:read",
                ObjectRef {
                    kind: "dataset".into(),
                    id: *dataset_id,
                    folder_id: row.folder_id,
                    workspace_id: ctx.workspace_id,
                },
                &object,
            )
            .await?;
            let engine = database_engine(db, ctx, row.database_id).await?;
            let body = match (row.table_name, row.sql) {
                (Some(table), _) => SourceBody::Table(PinTarget {
                    catalog: row.catalog.filter(|c| !c.is_empty()),
                    schema: row.schema_name.unwrap_or_default(),
                    table,
                }),
                (None, Some(sql)) => SourceBody::Subquery {
                    sql: read_only_sql(&sql, engine, "source.dataset_id")
                        .map_err(SourceError::Invalid)?,
                    alias: "_egret_ds",
                },
                (None, None) => {
                    return Err(SourceError::Invalid(ValidationError::new(
                        "source.dataset_id",
                        "dataset has neither a table nor SQL",
                    )))
                }
            };
            Ok(ResolvedSource {
                database_id: row.database_id,
                engine,
                object,
                body,
            })
        }
        TabSource::SavedQuery { query_id } => {
            let row: SavedQueryRow = sqlx::query_as(
                "SELECT database_id, name, sql, folder_id FROM analytics.saved_queries \
                  WHERE id = $1 AND workspace_id = $2",
            )
            .bind(query_id)
            .bind(ctx.workspace_id.0)
            .fetch_optional(&db.pool)
            .await
            .map_err(internal)?
            .ok_or_else(|| SourceError::NotFound("saved query".into()))?;
            let object = format!("saved query {}", row.name);
            object_read(
                pdp,
                ctx,
                "saved_query:read",
                ObjectRef {
                    kind: "saved_query".into(),
                    id: *query_id,
                    folder_id: row.folder_id,
                    workspace_id: ctx.workspace_id,
                },
                &object,
            )
            .await?;
            let database_id = row.database_id.ok_or_else(|| {
                SourceError::Invalid(ValidationError::new(
                    "source.query_id",
                    "the saved query has no database",
                ))
            })?;
            let engine = database_engine(db, ctx, database_id).await?;
            let sql =
                read_only_sql(&row.sql, engine, "source.query_id").map_err(SourceError::Invalid)?;
            Ok(ResolvedSource {
                database_id,
                engine,
                object,
                body: SourceBody::Subquery {
                    sql,
                    alias: "_egret_q",
                },
            })
        }
        TabSource::Sql { database_id, sql } => {
            require(pdp, ctx, QUERY_RUN).await?;
            let engine = database_engine(db, ctx, *database_id).await?;
            let sql = read_only_sql(sql, engine, "source.sql").map_err(SourceError::Invalid)?;
            Ok(ResolvedSource {
                database_id: *database_id,
                engine,
                object: "SQL source".into(),
                body: SourceBody::Subquery {
                    sql,
                    alias: "_egret_sql",
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orders() -> PinTarget {
        PinTarget {
            catalog: Some("iceberg".into()),
            schema: "sales".into(),
            table: "orders".into(),
        }
    }

    #[test]
    fn snapshot_sql_and_pin_clause() {
        let target = orders();
        assert_eq!(target.key().as_deref(), Some("iceberg.sales.orders"));
        assert_eq!(
            target.snapshot_sql(Engine::Trino).unwrap(),
            "SELECT snapshot_id FROM \"iceberg\".\"sales\".\"orders$history\" WHERE is_current_ancestor ORDER BY made_current_at DESC LIMIT 1"
        );
        let body = SourceBody::Table(target.clone());
        let mut pins = BTreeMap::new();
        assert_eq!(
            body.from_clause(Engine::Trino, &pins),
            "\"iceberg\".\"sales\".\"orders\""
        );
        pins.insert(target.key().unwrap(), 42);
        assert_eq!(
            body.from_clause(Engine::Trino, &pins),
            "\"iceberg\".\"sales\".\"orders\" FOR VERSION AS OF 42"
        );
        // A pin for another table does not leak onto this one.
        let mut other = BTreeMap::new();
        other.insert("iceberg.sales.lineitem".to_string(), 7_i64);
        assert_eq!(
            body.from_clause(Engine::Trino, &other),
            "\"iceberg\".\"sales\".\"orders\""
        );
    }

    #[test]
    fn starrocks_and_catalogless_tables_are_not_pinned() {
        let sr = orders();
        assert_eq!(sr.snapshot_sql(Engine::StarRocks), None);
        let mut pins = BTreeMap::new();
        pins.insert("iceberg.sales.orders".to_string(), 42_i64);
        assert_eq!(
            SourceBody::Table(sr).from_clause(Engine::StarRocks, &pins),
            "`iceberg`.`sales`.`orders`"
        );
        let bare = PinTarget {
            catalog: None,
            schema: "s".into(),
            table: "t".into(),
        };
        assert_eq!(bare.key(), None);
        assert_eq!(bare.snapshot_sql(Engine::Trino), None);
        assert_eq!(
            SourceBody::Table(bare).from_clause(Engine::Trino, &pins),
            "\"s\".\"t\""
        );
    }

    #[test]
    fn identifiers_with_quotes_are_escaped() {
        let t = PinTarget {
            catalog: Some("ice\"berg".into()),
            schema: "select".into(),
            table: "o\"rders".into(),
        };
        assert_eq!(
            SourceBody::Table(t.clone()).from_clause(Engine::Trino, &BTreeMap::new()),
            "\"ice\"\"berg\".\"select\".\"o\"\"rders\""
        );
        assert_eq!(
            t.snapshot_sql(Engine::Trino).unwrap(),
            "SELECT snapshot_id FROM \"ice\"\"berg\".\"select\".\"o\"\"rders$history\" WHERE is_current_ancestor ORDER BY made_current_at DESC LIMIT 1"
        );
    }

    #[test]
    fn subqueries_are_wrapped_with_a_stable_alias() {
        let body = SourceBody::Subquery {
            sql: "SELECT 1 AS x".into(),
            alias: "_egret_sql",
        };
        assert_eq!(
            body.from_clause(Engine::Trino, &BTreeMap::new()),
            "(\nSELECT 1 AS x\n) AS _egret_sql"
        );
    }

    #[test]
    fn read_only_gate_accepts_reads_and_refuses_writes() {
        assert_eq!(
            read_only_sql("SELECT a FROM t;  ", Engine::Trino, "source.sql").unwrap(),
            "SELECT a FROM t"
        );
        assert_eq!(
            read_only_sql("SELECT a FROM t -- note", Engine::Trino, "source.sql").unwrap(),
            "SELECT a FROM t"
        );
        for bad in [
            "DELETE FROM t",
            "INSERT INTO t VALUES (1)",
            "SELECT 1; DROP TABLE t",
            "CREATE TABLE x AS SELECT 1",
            "SELECT * FROM TABLE(system.query(query => 'DELETE FROM t'))",
            "/* /* */ DELETE FROM t -- */ SELECT 1",
            "not sql at all",
        ] {
            let e = read_only_sql(bad, Engine::Trino, "source.sql").unwrap_err();
            assert_eq!(e.field, "source.sql", "{bad}");
        }
        let e =
            read_only_sql("SELECT /*! 1 */ 2", Engine::StarRocks, "source.query_id").unwrap_err();
        assert_eq!(e.field, "source.query_id");
    }

    #[test]
    fn trailing_terminators_and_comments_are_dropped_before_wrapping() {
        let t = |sql: &str| read_only_sql(sql, Engine::Trino, "source.sql").unwrap();
        assert_eq!(t("SELECT 1;--c"), "SELECT 1");
        assert_eq!(t("SELECT 1 ; /* done */ \n"), "SELECT 1");
        assert_eq!(t("SELECT 1 /* c */;\n-- one\n-- two"), "SELECT 1");
        assert_eq!(t("  SELECT 1;;"), "SELECT 1");
        // Comments, `--` and `;` inside the statement or its quotes stay.
        assert_eq!(
            t("SELECT 1 -- why\n, ';--' AS \"a;--b\" /* x */ FROM t;"),
            "SELECT 1 -- why\n, ';--' AS \"a;--b\" /* x */ FROM t"
        );
        assert_eq!(t("SELECT 'it''s;' AS x; -- c"), "SELECT 'it''s;' AS x");
        assert_eq!(t("SELECT 'a;--' ;-- c"), "SELECT 'a;--'");
        assert_eq!(t("SELECT 1 AS \"x;\";"), "SELECT 1 AS \"x;\"");
        let sr = |sql: &str| read_only_sql(sql, Engine::StarRocks, "source.sql").unwrap();
        assert_eq!(sr("SELECT `a;b` FROM t; -- c"), "SELECT `a;b` FROM t");
        assert_eq!(sr("SELECT 'a\\';' AS x;"), "SELECT 'a\\';' AS x");
        // Wrapped, the result is a valid subquery.
        assert_eq!(
            SourceBody::Subquery {
                sql: t("SELECT 1;--c"),
                alias: "_egret_sql"
            }
            .from_clause(Engine::Trino, &BTreeMap::new()),
            "(\nSELECT 1\n) AS _egret_sql"
        );
    }
}
