//! Carrying the tables that build on their previous contents (incremental models and snapshots)
//! into the schema a deployment builds in, so no rows or snapshot versions are lost.
//!
//! `CREATE TABLE … AS SELECT` keeps neither partitioning, sort order nor table properties, so the
//! copy is made from the source's own `SHOW CREATE TABLE` (minus its `location`), filled with
//! `INSERT … SELECT`, and then compared property by property. A table that cannot be copied like
//! that fails the deployment by name, before anything is built.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::wap_adopt::{ident, WapSql, WapTarget};

/// A model whose table holds history: what `dbt build` adds to rather than replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryNode {
    pub unique_id: String,
    /// The node's name, which the published view carries.
    pub name: String,
    /// The table it writes (its alias, else its name).
    pub relation: String,
    /// An incremental model with `full_refresh = true`: dbt rebuilds it from nothing anyway.
    pub full_refresh: bool,
}

/// The incremental models and snapshots of a compiled `manifest.json`.
pub fn history_nodes(manifest: &[u8]) -> Result<Vec<HistoryNode>, String> {
    let v: Value = serde_json::from_slice(manifest).map_err(|_| "manifest.json is not JSON")?;
    let nodes = v
        .get("nodes")
        .and_then(Value::as_object)
        .ok_or("manifest.json has no nodes")?;
    let text = |n: &Value, k: &str| {
        n.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Ok(nodes
        .iter()
        .filter_map(|(id, n)| {
            let kind = text(n, "resource_type")?;
            let incremental =
                n.pointer("/config/materialized").and_then(Value::as_str) == Some("incremental");
            if !(kind == "snapshot" || (kind == "model" && incremental)) {
                return None;
            }
            let name = text(n, "name")?;
            Some(HistoryNode {
                unique_id: id.clone(),
                relation: text(n, "alias").unwrap_or_else(|| name.clone()),
                name,
                full_refresh: kind == "model"
                    && n.pointer("/config/full_refresh").and_then(Value::as_bool) == Some(true),
            })
        })
        .collect())
}

/// The statement of `SHOW CREATE TABLE`, made to create `target` in its own location.
fn retarget(ddl: &str, target: &str) -> Option<String> {
    let (first, rest) = ddl.split_once('\n')?;
    if !first.starts_with("CREATE TABLE ") || !first.ends_with('(') {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    let mut in_with = false;
    for line in rest.lines() {
        in_with |= line.starts_with("WITH (");
        if in_with && line.trim_start().starts_with("location = '") {
            continue;
        }
        if in_with && line.starts_with(')') {
            if let Some(last) = lines.last_mut() {
                if last.ends_with(',') {
                    last.pop();
                }
            }
        }
        lines.push(line.to_string());
    }
    Some(format!("CREATE TABLE {target} (\n{}", lines.join("\n")))
}

/// Properties that are the table's own history or place, never the same in a copy.
const OWN: [&str; 3] = ["current-snapshot-id", "location", "created-at"];

async fn properties(
    sql: &dyn WapSql,
    t: &WapTarget,
    catalog: &str,
    schema: &str,
    table: &str,
) -> Result<BTreeMap<String, String>, String> {
    let q = format!("SELECT key, value FROM \"{catalog}\".\"{schema}\".\"{table}$properties\"");
    let got = sql.query(t, &q, 1000).await?;
    if got.truncated {
        return Err("too many table properties to compare".into());
    }
    let text = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_string();
    Ok(got
        .rows
        .iter()
        .map(|r| (text(r.first()), text(r.get(1))))
        .filter(|(k, _)| !OWN.contains(&k.as_str()))
        .collect())
}

/// Copies `catalog.from.table` into `catalog.to.table`. `to` is a build schema no view points at:
/// a table left there by an interrupted attempt is replaced. A source that is a view (the model
/// was not materialized like this before) is not copied and `false` is returned. The rows may take
/// up to `limit` to copy.
pub async fn copy_table(
    sql: &dyn WapSql,
    t: &WapTarget,
    catalog: &str,
    from: &str,
    to: &str,
    table: &str,
    limit: Duration,
) -> Result<bool, String> {
    let name = |s: &str| ident(s).map(str::to_string).map_err(|e| e.to_string());
    let (catalog, from, to, table) = (name(catalog)?, name(from)?, name(to)?, name(table)?);
    if from == to || !crate::ci_guard::is_wap_schema_name(&to) {
        return Err(format!("refusing to copy into {to}"));
    }
    let kind = sql
        .query(
            t,
            &format!(
                "SELECT table_type FROM \"{catalog}\".information_schema.tables \
                 WHERE table_schema = '{from}' AND table_name = '{table}'"
            ),
            1,
        )
        .await?;
    match kind
        .rows
        .first()
        .and_then(|r| r.first())
        .and_then(Value::as_str)
    {
        None => return Err(format!("{from}.{table} is published but does not exist")),
        Some("VIEW") => return Ok(false),
        Some(_) => {}
    }
    let source = format!("\"{catalog}\".\"{from}\".\"{table}\"");
    let target = format!("\"{catalog}\".\"{to}\".\"{table}\"");
    let ddl = sql
        .query(t, &format!("SHOW CREATE TABLE {source}"), 1)
        .await?;
    let ddl = ddl
        .rows
        .first()
        .and_then(|r| r.first())
        .and_then(Value::as_str)
        .and_then(|d| retarget(d, &target))
        .ok_or_else(|| format!("{table} cannot be copied faithfully: unreadable definition"))?;
    sql.execute(
        t,
        &format!("CREATE SCHEMA IF NOT EXISTS \"{catalog}\".\"{to}\""),
    )
    .await?;
    sql.execute(t, &format!("DROP TABLE IF EXISTS {target}"))
        .await?;
    sql.execute(t, &ddl)
        .await
        .map_err(|e| format!("{table} cannot be copied faithfully: {e}"))?;
    let want = properties(sql, t, &catalog, &from, &table).await?;
    let got = properties(sql, t, &catalog, &to, &table).await?;
    if want != got {
        let differ: Vec<&str> = want
            .keys()
            .chain(got.keys())
            .filter(|k| want.get(*k) != got.get(*k))
            .map(String::as_str)
            .take(5)
            .collect();
        return Err(format!(
            "{table} cannot be copied faithfully: the copy differs in {}",
            differ.join(", ")
        ));
    }
    sql.execute_within(
        t,
        &format!("INSERT INTO {target} SELECT * FROM {source}"),
        limit,
    )
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DDL: &str = "CREATE TABLE analytics.mart__r1.orders (\n   id bigint NOT NULL COMMENT 'it''s',\n   d date\n)\nCOMMENT 'c'\nWITH (\n   format = 'PARQUET',\n   location = 's3://w/orders-1',\n   partitioning = ARRAY['month(d)']\n)";

    #[test]
    fn the_definition_keeps_everything_but_the_name_and_the_location() {
        let out = retarget(DDL, "x.y.z").unwrap();
        assert_eq!(
            out,
            DDL.replace("analytics.mart__r1.orders", "x.y.z")
                .replace("   location = 's3://w/orders-1',\n", "")
        );
    }

    #[test]
    fn a_location_listed_last_leaves_no_trailing_comma() {
        let ddl = "CREATE TABLE a.b.c (\n   id bigint\n)\nWITH (\n   format = 'ORC',\n   location = 'x'\n)";
        assert_eq!(
            retarget(ddl, "t").unwrap(),
            "CREATE TABLE t (\n   id bigint\n)\nWITH (\n   format = 'ORC'\n)"
        );
    }

    #[test]
    fn what_is_not_a_table_definition_is_refused() {
        assert!(retarget("CREATE VIEW a.b.c AS\nSELECT 1", "t").is_none());
    }

    #[test]
    fn only_incremental_models_and_snapshots_hold_history() {
        let m = json!({"nodes": {
            "model.p.a": {"resource_type":"model","name":"a","config":{"materialized":"table"}},
            "model.p.b": {"resource_type":"model","name":"b","alias":"bee",
                "config":{"materialized":"incremental","full_refresh":true}},
            "snapshot.p.s": {"resource_type":"snapshot","name":"s","config":{}},
        }})
        .to_string();
        let got = history_nodes(m.as_bytes()).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].relation.as_str(), got[0].full_refresh),
            ("bee", true)
        );
        assert_eq!(got[1].unique_id, "snapshot.p.s");
    }

    /// A real Trino behind its CLI in the container `EGRET_TEST_TRINO_CONTAINER`.
    struct Cli(String);

    #[async_trait::async_trait]
    impl crate::wap_adopt::WapSql for Cli {
        async fn execute(&self, t: &crate::wap_adopt::WapTarget, sql: &str) -> Result<(), String> {
            self.query(t, sql, usize::MAX).await.map(|_| ())
        }
        async fn query(
            &self,
            _: &crate::wap_adopt::WapTarget,
            sql: &str,
            _: usize,
        ) -> Result<crate::engine_sql::Selected, String> {
            let out = std::process::Command::new("docker")
                .args(["exec", &self.0, "trino", "--output-format", "JSON"])
                .args(["--execute", sql])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
            let rows = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Map<String, Value>>(l).ok())
                .map(|row| row.into_iter().map(|(_, v)| v).collect())
                .collect();
            Ok(crate::engine_sql::Selected {
                rows,
                ..Default::default()
            })
        }
        async fn tables_in(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
        ) -> Result<Vec<String>, String> {
            self.list_tables(t, schema, false).await
        }
        async fn base_tables_in(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
        ) -> Result<Vec<String>, String> {
            self.list_tables(t, schema, true).await
        }
        async fn drop_wap_schema(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
        ) -> Result<(), String> {
            let catalog = crate::wap_adopt::ident(&t.catalog).map_err(|e| e.to_string())?;
            let schema = crate::wap_adopt::ident(schema).map_err(|e| e.to_string())?;
            self.execute(
                t,
                &format!("DROP SCHEMA IF EXISTS {catalog}.{schema} CASCADE"),
            )
            .await
        }
    }

    impl Cli {
        async fn list_tables(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
            base_only: bool,
        ) -> Result<Vec<String>, String> {
            let catalog = crate::wap_adopt::ident(&t.catalog).map_err(|e| e.to_string())?;
            let schema = crate::wap_adopt::ident(schema).map_err(|e| e.to_string())?;
            let filter = if base_only {
                " AND table_type = 'BASE TABLE'"
            } else {
                ""
            };
            let sql = format!(
                "SELECT table_name FROM {catalog}.information_schema.tables \
                 WHERE table_schema = '{schema}'{filter}"
            );
            let got = self.query(t, &sql, 10_000).await?;
            Ok(got
                .rows
                .iter()
                .filter_map(|r| r.first().and_then(Value::as_str).map(str::to_lowercase))
                .collect())
        }
    }

    /// Copies each table of `EGRET_TEST_TRINO_TABLES` from `iceberg.mart__r1` to `iceberg.mart__r2`.
    #[tokio::test]
    #[ignore = "needs a Trino with an Iceberg catalog"]
    async fn copies_tables_on_a_real_trino() {
        let sql =
            Cli(std::env::var("EGRET_TEST_TRINO_CONTAINER").expect("EGRET_TEST_TRINO_CONTAINER"));
        let t = crate::wap_adopt::WapTarget {
            workspace: uuid::Uuid::nil(),
            database: uuid::Uuid::nil(),
            catalog: "iceberg".into(),
            run_as: "egret".into(),
        };
        let tables = std::env::var("EGRET_TEST_TRINO_TABLES").expect("EGRET_TEST_TRINO_TABLES");
        for table in tables.split(',') {
            let copied = copy_table(
                &sql,
                &t,
                "iceberg",
                "mart__r1",
                "mart__r2",
                table,
                Duration::from_secs(600),
            )
            .await;
            assert_eq!(copied, Ok(true), "{table}");
        }
    }

    struct AlwaysOwned;

    #[async_trait::async_trait]
    impl crate::wap_adopt::AdoptOwner for AlwaysOwned {
        async fn held(&self) -> Result<bool, sqlx::Error> {
            Ok(true)
        }
    }

    struct CrashAfterRename<'a> {
        cli: &'a Cli,
        crashed: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl crate::wap_adopt::WapSql for CrashAfterRename<'_> {
        async fn execute(&self, t: &crate::wap_adopt::WapTarget, sql: &str) -> Result<(), String> {
            if sql.starts_with("ALTER TABLE") {
                self.cli.execute(t, sql).await?;
                if !self.crashed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return Err("the worker died after the rename".into());
                }
                return Ok(());
            }
            self.cli.execute(t, sql).await
        }
        async fn tables_in(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
        ) -> Result<Vec<String>, String> {
            self.cli.tables_in(t, schema).await
        }
        async fn base_tables_in(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
        ) -> Result<Vec<String>, String> {
            self.cli.base_tables_in(t, schema).await
        }
        async fn drop_wap_schema(
            &self,
            t: &crate::wap_adopt::WapTarget,
            schema: &str,
        ) -> Result<(), String> {
            self.cli.drop_wap_schema(t, schema).await
        }
    }

    /// A published schema with one table (holding history) and one view model: the adoption dies
    /// right after the first RENAME, the resume restores the view, and the next release carries
    /// the rows while every reader's select still works.
    #[tokio::test]
    #[ignore = "live: needs EGRET_TEST_TRINO_CONTAINER (real Trino + Iceberg)"]
    async fn adopt_twice_on_a_real_trino() {
        let sql =
            Cli(std::env::var("EGRET_TEST_TRINO_CONTAINER").expect("EGRET_TEST_TRINO_CONTAINER"));
        let t = crate::wap_adopt::WapTarget {
            workspace: uuid::Uuid::nil(),
            database: uuid::Uuid::nil(),
            catalog: "iceberg".into(),
            run_as: "egret".into(),
        };
        let q = |s: String| {
            let sql = &sql;
            let t = t.clone();
            async move { sql.query(&t, &s, 100).await.unwrap() }
        };
        for schema in ["wap_live", "wap_live__r1", "wap_live__r2"] {
            let _ = q(format!("DROP SCHEMA IF EXISTS iceberg.{schema} CASCADE")).await;
        }
        q("CREATE SCHEMA iceberg.wap_live".into()).await;
        q("CREATE TABLE iceberg.wap_live.orders (id bigint, note varchar)".into()).await;
        q("INSERT INTO iceberg.wap_live.orders VALUES (1, 'a'), (2, 'b')".into()).await;
        q("CREATE VIEW iceberg.wap_live.orders_view AS \
           SELECT id, note FROM iceberg.wap_live.orders"
            .into())
        .await;
        let marker = crate::wap_adopt::AdoptionMarker {
            tables: vec![crate::wap_adopt::AdoptionTable {
                name: "orders".into(),
                schema: "wap_live__r1".into(),
            }],
        };
        let retry = crate::wap_adopt::Retry {
            attempts: 2,
            wait: Duration::from_millis(100),
        };
        let crashed = CrashAfterRename {
            cli: &sql,
            crashed: std::sync::atomic::AtomicBool::new(false),
        };
        let e = crate::wap_adopt::adopt(&crashed, &t, "wap_live", &marker, retry, &AlwaysOwned)
            .await
            .unwrap_err();
        assert!(matches!(e, crate::wap_adopt::WapError::Engine(_)), "{e}");
        assert_eq!(
            sql.base_tables_in(&t, "wap_live__r1").await.unwrap(),
            ["orders"]
        );
        assert!(sql.base_tables_in(&t, "wap_live").await.unwrap().is_empty());

        let resumed = crate::wap_adopt::adopt(&sql, &t, "wap_live", &marker, retry, &AlwaysOwned)
            .await
            .unwrap();
        assert_eq!(resumed.resumed.len(), 1);
        assert_eq!(resumed.resumed[0].name, "orders");
        assert_eq!(resumed.resumed[0].schema, "wap_live__r1");
        assert_eq!(resumed.views, 1);
        let ids = |got: &crate::engine_sql::Selected| -> Vec<i64> {
            got.rows
                .iter()
                .map(|r| {
                    r[0].as_i64()
                        .or_else(|| r[0].as_str().and_then(|s| s.parse().ok()))
                        .unwrap()
                })
                .collect()
        };
        let read = q("SELECT id FROM iceberg.wap_live.orders ORDER BY id".into()).await;
        assert_eq!(ids(&read), [1, 2]);
        let view_read = q("SELECT id FROM iceberg.wap_live.orders_view ORDER BY id".into()).await;
        assert_eq!(ids(&view_read), [1, 2]);

        let copied = copy_table(
            &sql,
            &t,
            "iceberg",
            "wap_live__r1",
            "wap_live__r2",
            "orders",
            Duration::from_secs(120),
        )
        .await;
        assert_eq!(copied, Ok(true), "the history table was not carried");
        q("INSERT INTO iceberg.wap_live__r2.orders VALUES (3, 'c')".into()).await;
        q(
            "CREATE OR REPLACE VIEW iceberg.wap_live.orders SECURITY DEFINER AS \
           SELECT * FROM iceberg.wap_live__r2.orders"
                .into(),
        )
        .await;
        let after = q("SELECT id FROM iceberg.wap_live.orders ORDER BY id".into()).await;
        assert_eq!(ids(&after), [1, 2, 3]);
        let after_view = q("SELECT id FROM iceberg.wap_live.orders_view ORDER BY id".into()).await;
        assert_eq!(ids(&after_view), [1, 2, 3]);
    }
}
