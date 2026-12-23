//! B6 live: a drilled tab holds exactly the rows its pivot cell counted (ignored by default).
//!
//! `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1 cargo test -p egret-sheets --test s3_viz_drill_live -- --ignored --test-threads=1`
//!
//! The source is a `VALUES` relation (nothing is created in any catalog) with blank regions,
//! hostile region text and dates around a year boundary. The pivot runs through B2's plan; for
//! every result row (totals included) the cell is drilled, the drilled tab's filters are compiled
//! by the S1 filter compiler, and `count(*)` over the same relation must equal the cell's
//! `count:*`. Both statements are sent as `PREPARE … ; EXECUTE … USING`, so every `?` is a real
//! bound parameter in Trino.

use std::collections::{BTreeMap, HashMap};
use std::process::Command;

use egret_query_api::Param;
use egret_sheets::calc::CalcPlan;
use egret_sheets::dto::{ColumnMeta, ColumnType, WorkbookDoc};
use egret_sheets::filters;
use egret_sheets::viz::drill::drill_tab;
use egret_sheets::viz::plan::{plan, VizInput};
use egret_sheets::viz::{SheetViz, VizParams, VizSource, VizSpec};
use serde_json::{json, Value};

/// Regions include a blank, a quote, a `?`, a semicolon and non-ASCII text.
const REGIONS: [Option<&str>; 6] = [
    Some("North"),
    Some("O'Brien; --"),
    Some("a?b"),
    Some("北京 ü"),
    None,
    Some("South"),
];

/// 1000 rows: dates step one day from 2026-11-20 (crossing 2026-12-28 .. 2027-01-04 and
/// later months), status alternates paid/void.
fn relation() -> String {
    let regions = REGIONS
        .iter()
        .map(|r| match r {
            Some(s) => format!("'{}'", s.replace('\'', "''")),
            None => "CAST(NULL AS varchar)".into(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "(SELECT element_at(ARRAY[{regions}], CAST(n % 6 AS integer) + 1) AS region, \
                 IF(n % 3 = 0, 'void', 'paid') AS status, \
                 CAST(n AS decimal(12, 2)) AS revenue, \
                 date_add('day', n % 160, DATE '2026-11-20') AS order_date \
          FROM UNNEST(sequence(0, 999)) AS u(n)) AS \"src\""
    )
}

fn col(id: &str, ty: ColumnType) -> ColumnMeta {
    ColumnMeta {
        id: id.into(),
        title: id.into(),
        ty,
        key: false,
        masked: Some(false),
        calc: false,
        formula: None,
        error: None,
    }
}

fn cols() -> Vec<ColumnMeta> {
    vec![
        col("region", ColumnType::S),
        col("status", ColumnType::S),
        col("revenue", ColumnType::N),
        col("order_date", ColumnType::D),
    ]
}

fn literal(p: &Param) -> String {
    match p {
        Param::Null => "NULL".into(),
        Param::Bool(b) => b.to_string(),
        Param::I64(i) => i.to_string(),
        Param::F64(f) => format!("DOUBLE '{f}'"),
        Param::Decimal(d) => format!("DECIMAL '{d}'"),
        Param::Str(s) => format!("'{}'", s.replace('\'', "''")),
        Param::Date(d) => format!("DATE '{d}'"),
        Param::Timestamp(t) => format!("TIMESTAMP '{t}'"),
    }
}

/// Runs `sql` with `params` bound through a prepared statement; rows of a TSV with a header.
fn trino(sql: &str, params: &[Param]) -> Vec<BTreeMap<String, String>> {
    let c = std::env::var("EGRET_TRINO_CONTAINER").expect("EGRET_TRINO_CONTAINER");
    let exec = if params.is_empty() {
        "EXECUTE q".to_string()
    } else {
        format!(
            "EXECUTE q USING {}",
            params.iter().map(literal).collect::<Vec<_>>().join(", ")
        )
    };
    let script = format!("PREPARE q FROM {sql};\n{exec};");
    let out = Command::new("docker")
        .args([
            "exec",
            &c,
            "trino",
            "--output-format",
            "TSV_HEADER",
            "--execute",
            &script,
        ])
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}\n{script}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut lines = text.lines().filter(|l| !l.is_empty());
    let header: Vec<String> = lines
        .next()
        .expect("header")
        .split('\t')
        .map(str::to_string)
        .collect();
    lines
        .map(|l| {
            header
                .iter()
                .cloned()
                .zip(l.split('\t').map(str::to_string))
                .collect()
        })
        .collect()
}

fn pivot(rows: &[&str], units: &[(&str, &str)]) -> SheetViz {
    SheetViz {
        source: VizSource {
            tab: Some("t1".into()),
            pivot: None,
            range: None,
        },
        viz_type: "pivot_table".into(),
        params: VizParams {
            version: 2,
            spec: VizSpec {
                metrics: vec!["count:*".into()],
                dimensions: rows.iter().map(|s| s.to_string()).collect(),
                rollup_groups: rows.iter().map(|d| vec![d.to_string()]).collect(),
                temporal_units: units
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                row_limit: 10_000,
                ..VizSpec::default()
            },
            settings: json!({}),
        },
        filters: serde_json::from_value(json!([
            { "column": "status", "op": "eq", "values": ["paid"] }
        ]))
        .unwrap(),
    }
}

fn doc_for(viz: &SheetViz) -> WorkbookDoc {
    serde_json::from_value(json!({
        "schema": 1, "active_tab": "t1",
        "tabs": [
            { "key": "t1", "name": "Sales", "kind": "data",
              "source": { "type": "table", "database_id": "00000000-0000-0000-0000-000000000001",
                          "catalog": "iceberg", "schema": "sales", "table": "orders" } },
            { "key": "p1", "name": "Pivot", "kind": "pivot",
              "viz": {
                "source": { "tab": "t1" },
                "viz_type": viz.viz_type,
                "params": serde_json::to_value(&viz.params).unwrap(),
                "filters": serde_json::to_value(&viz.filters).unwrap()
              } }
        ]
    }))
    .unwrap()
}

/// The pivot's result column holding a dimension's value, and its GROUPING flag (1 = rolled up).
fn dim_value(row: &BTreeMap<String, String>, i: usize, id: &str) -> Option<Value> {
    let rolled = row
        .get(&format!("__grp_{i}"))
        .map(|g| g == "1")
        .unwrap_or(false);
    if rolled {
        return None;
    }
    let raw = row
        .get(id)
        .unwrap_or_else(|| panic!("no column {id} in {row:?}"));
    // The Trino CLI writes NULL as an empty field; no region here is the empty string.
    Some(if raw.is_empty() {
        Value::Null
    } else {
        Value::String(raw.clone())
    })
}

fn check(rows: &[&str], units: &[(&str, &str)]) -> usize {
    let viz = pivot(rows, units);
    let calc = CalcPlan::bare(&relation(), &[]);
    let columns = cols();
    let p = plan(&VizInput {
        calc: &calc,
        columns: &columns,
        viz: &viz,
        max_rows: 10_000,
    })
    .unwrap();
    let result = trino(&p.sql, &p.params);
    assert!(result.len() > 10, "{} rows: {}", result.len(), p.sql);
    let doc = doc_for(&viz);
    let types: HashMap<String, ColumnType> = columns.iter().map(|c| (c.id.clone(), c.ty)).collect();
    let mut checked = 0;
    let (mut blanks, mut totals, mut hostile) = (0, 0, 0);
    for row in &result {
        let mut cell = BTreeMap::new();
        for (i, id) in rows.iter().enumerate() {
            if let Some(v) = dim_value(row, i, id) {
                cell.insert(id.to_string(), v);
            }
        }
        blanks += usize::from(cell.values().any(Value::is_null));
        totals += usize::from(cell.len() < rows.len());
        hostile += usize::from(cell.get("region") == Some(&json!("O'Brien; --")));
        let want: i64 = row
            .get("count:*")
            .or_else(|| row.get("count"))
            .unwrap_or_else(|| panic!("no count column in {row:?}"))
            .parse()
            .unwrap();
        let tab = drill_tab(&doc, "p1", &cell, &columns, chrono_tz::UTC)
            .unwrap_or_else(|e| panic!("{cell:?}: {e:?}"));
        let clause = filters::compile(&tab.filters, &types).unwrap();
        let sql = format!(
            "SELECT count(*) AS n FROM {} WHERE {}",
            relation(),
            clause.sql
        );
        let got: i64 = trino(&sql, &clause.params)[0]["n"].parse().unwrap();
        assert_eq!(got, want, "cell {cell:?} → {:?}\n{sql}", tab.filters);
        checked += 1;
    }
    assert!(
        blanks > 0 && totals > 0 && hostile > 0,
        "{blanks} {totals} {hostile}"
    );
    checked
}

#[test]
#[ignore = "needs a Trino container (EGRET_TRINO_CONTAINER)"]
fn drilled_count_equals_the_cell_count_by_week() {
    let n = check(&["region", "order_date"], &[("order_date", "week")]);
    eprintln!("week: {n} cells checked");
}

#[test]
#[ignore = "needs a Trino container (EGRET_TRINO_CONTAINER)"]
fn drilled_count_equals_the_cell_count_by_month_and_quarter() {
    let n = check(&["order_date", "region"], &[("order_date", "month")]);
    eprintln!("month: {n} cells checked");
    let n = check(&["region", "order_date"], &[("order_date", "quarter")]);
    eprintln!("quarter: {n} cells checked");
}
