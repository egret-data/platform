//! B7 live: lifted data-tab formulas against a real Trino (ignored by default).
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 cargo test -p egret-sheets --test s2_lift_live -- --ignored --nocapture`
//!
//! The data tab is a `VALUES` / `UNNEST` relation, so nothing is created in any catalog. The
//! engine port runs the SQL through the container's `trino` CLI; a viewer's row filter is applied
//! by the port, which wraps the data tab's relation in that viewer's filter (it stands in for
//! the Ranger/Cedar row filter of the real engine, which this test does not exercise).

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets::lift_engine::{EngineLifter, EngineTab};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::lift::{LiftEnv, LiftTab, TabAccess};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{Cell, CellRange};
use egret_sheets_formula::{Column, ColumnSchema, SqlType};
use serde_json::Value;
use uuid::Uuid;

const RELATION: &str = "__SALES__";

fn trino(sql: &str) -> Result<Vec<Vec<String>>, String> {
    let c = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    let out = Command::new("docker")
        .args([
            "exec",
            &c,
            "trino",
            "--output-format",
            "CSV_UNQUOTED",
            "--execute",
            sql,
        ])
        .output()
        .expect("docker");
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.split(',').map(str::to_string).collect())
        .collect())
}

/// Runs SQL in Trino; the relation `__SALES__` is replaced by `sales` filtered for the viewer.
struct TrinoExec {
    sales: String,
    /// viewer → row filter predicate over `region`.
    filters: Vec<(UserId, String)>,
}

#[async_trait::async_trait]
impl QueryExecPort for TrinoExec {
    async fn describe_as(
        &self,
        _: Uuid,
        _: Uuid,
        _: UserId,
        _: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        unreachable!("the live test builds the tabs itself")
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        principal: UserId,
        sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        let filter = self
            .filters
            .iter()
            .find(|(u, _)| *u == principal)
            .map(|(_, f)| f.clone())
            .ok_or(Error::Forbidden)?;
        let rel = format!("(SELECT * FROM {} WHERE {filter}) AS s", self.sales);
        let sql = sql.replace(RELATION, &rel);
        let rows = tokio::task::spawn_blocking(move || trino(&sql))
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!("{e}")))?
            .map_err(|e| Error::Internal(anyhow::anyhow!("{e}")))?;
        let rows: Vec<Vec<Value>> = rows
            .into_iter()
            .map(|r| {
                r.into_iter()
                    .map(|v| {
                        if v.is_empty() {
                            Value::Null
                        } else {
                            Value::String(v)
                        }
                    })
                    .collect()
            })
            .collect();
        Ok(TabularResult {
            columns: Vec::new(),
            row_count: rows.len() as u64,
            rows,
            bytes_scanned: None,
            truncated: false,
        })
    }
}

fn tab(n: i64) -> EngineTab {
    EngineTab {
        name: "Sales".into(),
        database_id: Uuid::nil(),
        object: "demo.sales".into(),
        source_sql: format!(
            "SELECT *, CAST(row_number() OVER () AS BIGINT) AS \"__ord\" FROM {RELATION}"
        ),
        schema: ColumnSchema::new(vec![
            Column::new("amount", SqlType::Double),
            Column::new("region", SqlType::Varchar),
            Column::new("id", SqlType::Bigint),
            Column::new("__ord", SqlType::Bigint),
        ]),
    }
    .with_rows(n)
}

trait WithRows {
    fn with_rows(self, n: i64) -> Self;
}
impl WithRows for EngineTab {
    fn with_rows(self, _: i64) -> Self {
        self
    }
}

fn sales_relation(n: i64, regions: &str) -> String {
    format!(
        "(SELECT CAST(i AS DOUBLE) AS amount, element_at(ARRAY{regions}, CAST(i % cardinality(ARRAY{regions}) + 1 AS INTEGER)) AS region, CAST(i AS BIGINT) AS id FROM (SELECT a * 10000 + b * 100 + c + 1 AS i FROM UNNEST(sequence(0, 99)) AS x(a) CROSS JOIN UNNEST(sequence(0, 99)) AS y(b) CROSS JOIN UNNEST(sequence(0, 99)) AS z(c)) WHERE i <= {n})"
    )
}

fn grid(cells: &[(u32, u32, String)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        g.cells.insert(
            (*r, *c),
            GridCell {
                input: input.clone(),
                style: StyleAttrs::default(),
            },
        );
    }
    g
}

fn env(exec: Arc<TrinoExec>, viewer: UserId, n: i64) -> LiftEnv {
    LiftEnv {
        tabs: vec![LiftTab {
            name: "Sales".into(),
            access: TabAccess::Open {
                database: "demo".into(),
                masked: BTreeSet::new(),
            },
        }],
        lifter: Arc::new(EngineLifter {
            handle: tokio::runtime::Handle::current(),
            exec,
            ws: Uuid::nil(),
            viewer,
            tabs: vec![tab(n)],
            now: "2026-12-22 10:00:00".into(),
        }),
        max_queries: egret_sheets::sheet::lift::MAX_LIFT_QUERIES,
        deadline: None,
        unsettled: false,
        masked_calcs: Default::default(),
    }
}

async fn model(cells: Vec<(u32, u32, String)>, env: LiftEnv) -> SheetModel {
    tokio::task::spawn_blocking(move || {
        SheetModel::build_with(vec![("t1".into(), "S".into(), grid(&cells))], Some(env)).unwrap()
    })
    .await
    .unwrap()
}

fn num(m: &SheetModel, r: u32, c: u32) -> f64 {
    let cell = m
        .read(
            "t1",
            CellRange {
                r0: r,
                c0: c,
                r1: r,
                c1: c,
            },
        )
        .unwrap()
        .pop()
        .unwrap()
        .v;
    match cell {
        Cell::N { v } => v.parse().unwrap(),
        other => panic!("not a number: {other:?}"),
    }
}

async fn direct(exec: &TrinoExec, viewer: UserId, sql: &str) -> f64 {
    let r = exec
        .execute_as(
            Uuid::nil(),
            Uuid::nil(),
            viewer,
            sql,
            Limits {
                max_rows: 10,
                timeout: std::time::Duration::from_secs(60),
            },
        )
        .await
        .unwrap();
    r.rows[0][0].as_str().unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
async fn two_viewers_with_different_row_filters_get_their_own_sums() {
    let (a, b) = (UserId(Uuid::from_u128(1)), UserId(Uuid::from_u128(2)));
    let exec = Arc::new(TrinoExec {
        sales: sales_relation(2000, "['north','south','east']"),
        filters: vec![
            (a, "region IN ('north','east')".into()),
            (b, "region IN ('south','east')".into()),
        ],
    });
    let cells = vec![
        (
            0,
            0,
            "=SUMIFS(Sales[amount],Sales[region],\"north\")".to_string(),
        ),
        (1, 0, "=SUM(Sales[amount])".to_string()),
        (2, 0, "=COUNTIF(Sales[region],\"east\")".to_string()),
        (3, 0, "=XLOOKUP(7,Sales[id],Sales[amount])".to_string()),
    ];
    let ma = model(cells.clone(), env(exec.clone(), a, 2000)).await;
    let mb = model(cells, env(exec.clone(), b, 2000)).await;
    let rel = RELATION.to_string();
    for (viewer, m) in [(a, &ma), (b, &mb)] {
        let q = |agg: &str| format!("SELECT {agg} FROM {rel}");
        let north = direct(
            &exec,
            viewer,
            &q("COALESCE(SUM(amount) FILTER (WHERE region = 'north'), 0)"),
        )
        .await;
        let all = direct(&exec, viewer, &q("SUM(amount)")).await;
        let east = direct(&exec, viewer, &q("COUNT(*) FILTER (WHERE region = 'east')")).await;
        assert_eq!(num(m, 0, 0), north);
        assert_eq!(num(m, 1, 0), all);
        assert_eq!(num(m, 2, 0), east);
    }
    assert_ne!(
        num(&ma, 0, 0),
        num(&mb, 0, 0),
        "the viewers' filters differ"
    );
    assert_ne!(num(&ma, 1, 0), num(&mb, 1, 0));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs EGRET_TRINO_CONTAINER"]
async fn a_hundred_lifted_sumifs_over_a_million_rows() {
    let v = UserId(Uuid::from_u128(1));
    let exec = Arc::new(TrinoExec {
        sales: sales_relation(
            1_000_000,
            "['k0','k1','k2','k3','k4','k5','k6','k7','k8','k9']",
        ),
        filters: vec![(v, "TRUE".into())],
    });
    let cells: Vec<(u32, u32, String)> = (0..100)
        .map(|i| {
            (
                i,
                0,
                format!("=SUMIFS(Sales[amount],Sales[id],\">{}\")", i * 1000),
            )
        })
        .collect();
    let started = Instant::now();
    let m = model(cells, env(exec.clone(), v, 1_000_000)).await;
    let took = started.elapsed();
    println!("100 lifted SUMIFS over 1,000,000 rows: {took:?}");
    let expect = direct(
        &exec,
        v,
        &format!("SELECT SUM(amount) FROM {RELATION} WHERE id > 50000"),
    )
    .await;
    assert_eq!(num(&m, 50, 0), expect);
}
