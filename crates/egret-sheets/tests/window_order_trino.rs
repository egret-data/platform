//! A full scroll of an unsorted tab on a real Trino (ignored by default):
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 EGRET_TRINO_CATALOG=memory cargo nextest run
//! -p egret-sheets --test window_order_trino --run-ignored all`
//!
//! The test makes its own schema in the catalog, writes 150,000 orders in five inserts so the
//! rows are not stored in key order, reads every window through `WindowService` and drops the
//! schema again.

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets::calc::CalcPlan;
use egret_sheets::deep::{WindowCall, WindowOutcome, WindowService};
use egret_sheets::dto::SheetTab;
use serde_json::{json, Value};
use uuid::Uuid;

fn trino(sql: &str) -> Result<Vec<Vec<Value>>, String> {
    let container = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    let out = Command::new("docker")
        .args(["exec", &container, "trino", "--output-format", "JSON"])
        .args(["--execute", sql])
        .output()
        .expect("docker");
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| {
            // `preserve_order` is not on: read the cells in the order of the line.
            let row: Value = serde_json::from_str(l).expect("json row");
            let row = row.as_object().unwrap();
            let mut cells: Vec<(usize, Value)> = row
                .iter()
                .map(|(k, v)| (l.find(&format!("\"{k}\":")).unwrap(), v.clone()))
                .collect();
            cells.sort_by_key(|(at, _)| *at);
            cells.into_iter().map(|(_, v)| v).collect()
        })
        .collect())
}

struct Cli;

#[async_trait::async_trait]
impl QueryExecPort for Cli {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: UserId,
        _sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        unreachable!("a window describes nothing")
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: UserId,
        sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        let sql = sql.to_string();
        let rows = tokio::task::spawn_blocking(move || trino(&sql))
            .await
            .unwrap()
            .map_err(Error::InvalidInput)?;
        Ok(TabularResult {
            rows,
            ..Default::default()
        })
    }
}

/// The first column of every row a full scroll shows: 500 rows, then the rest in long windows.
async fn scroll(source: &str, names: [&str; 3], total: u64) -> Vec<i64> {
    let columns: Vec<ColumnMeta> = names
        .iter()
        .zip(["bigint", "bigint", "date"])
        .map(|(name, ty)| ColumnMeta {
            name: (*name).into(),
            ty: ty.into(),
        })
        .collect();
    let tab: SheetTab = serde_json::from_value(json!({
        "key": "t1", "name": "T", "kind": "data",
        "source": { "type": "sql", "database_id": Uuid::nil(), "sql": "SELECT 1" },
        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [],
    }))
    .unwrap();
    let service = WindowService::default().with_build_budget(std::time::Duration::from_secs(60), 1);
    let calc = CalcPlan::bare(source, &columns);
    let mut shown = Vec::new();
    let mut offset = 0;
    while offset < total {
        let limit = if offset == 0 { 500 } else { 25_000 };
        let outcome = service
            .window(
                Arc::new(Cli),
                WindowCall {
                    ws: Uuid::nil(),
                    workbook_id: Uuid::nil(),
                    viewer: UserId(Uuid::nil()),
                    database_id: Uuid::nil(),
                    source_sql: source,
                    plain_table: !source.starts_with('('),
                    pins: &BTreeMap::new(),
                    columns: &columns,
                    tab: &tab,
                    calc: &calc,
                    offset,
                    limit,
                },
            )
            .await
            .unwrap_or_else(|e| panic!("window at {offset}: {e:?}"));
        let WindowOutcome::Rows { result, .. } = outcome else {
            panic!("the index took over 60 s")
        };
        shown.extend(result.rows.iter().map(|r| r[0].as_i64().unwrap()));
        offset += u64::from(limit);
    }
    shown
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Trino container (EGRET_TRINO_CONTAINER, EGRET_TRINO_CATALOG)"]
async fn a_full_scroll_shows_every_row_of_a_table_written_out_of_order_once() {
    let catalog = std::env::var("EGRET_TRINO_CATALOG").expect("EGRET_TRINO_CATALOG");
    let schema = format!("{catalog}.egret_window_order_{}", std::process::id());
    let orders =
        "SELECT orderkey, custkey, orderdate FROM tpch.sf1.orders WHERE orderkey <= 600000";
    trino(&format!("CREATE SCHEMA {schema}")).unwrap();
    let loaded = (|| {
        trino(&format!(
            "CREATE TABLE {schema}.t AS {orders} AND orderkey % 5 = 4"
        ))?;
        for part in [3, 2, 1, 0] {
            trino(&format!(
                "INSERT INTO {schema}.t {orders} AND orderkey % 5 = {part}"
            ))?;
        }
        trino(&format!("SELECT orderkey FROM {schema}.t"))
    })();
    let result = match loaded {
        Err(e) => Err(e),
        Ok(rows) => {
            let total = rows.len() as u64;
            // The table's own key, and the same rows with names egret takes for no key.
            let keyed = format!("{schema}.t");
            let keyless = format!(
                "(SELECT orderkey AS a, custkey AS b, orderdate AS c FROM {schema}.t) AS s"
            );
            let (keyed, keyless) = tokio::join!(
                tokio::spawn(async move {
                    scroll(&keyed, ["orderkey", "custkey", "orderdate"], total).await
                }),
                tokio::spawn(async move { scroll(&keyless, ["a", "b", "c"], total).await }),
            );
            Ok((rows, keyed, keyless))
        }
    };
    let _ = trino(&format!("DROP TABLE IF EXISTS {schema}.t"));
    trino(&format!("DROP SCHEMA {schema}")).unwrap();

    let (rows, keyed, keyless) = result.unwrap();
    let mut table: Vec<i64> = rows.iter().map(|r| r[0].as_i64().unwrap()).collect();
    table.sort_unstable();
    assert_eq!(table.len(), 150_000);
    for (what, shown) in [("keyed", keyed.unwrap()), ("keyless", keyless.unwrap())] {
        let mut distinct = shown.clone();
        distinct.sort_unstable();
        distinct.dedup();
        let twice = shown.len() - distinct.len();
        let never = table.len() - distinct.len();
        println!(
            "{what}: {} shown, {twice} twice, {never} never",
            shown.len()
        );
        assert_eq!((twice, never), (0, 0), "{what}");
        assert_eq!(distinct, table, "{what}");
    }
}
