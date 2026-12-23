//! B6 live, calculated dimension: a drilled blank cell holds exactly the rows its pivot cell counted,
//! error rows included (ignored by default).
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

use egret_core::ColumnMeta as EngineColumn;
use egret_query_api::Param;
use egret_sheets::calc::{CalcOut, CalcPlan};
use egret_sheets::dto::{ColumnMeta, ColumnType, WorkbookDoc};
use egret_sheets::filters;
use egret_sheets::viz::drill::drill_tab;
use egret_sheets::viz::plan::{plan, VizInput};
use egret_sheets::viz::{SheetViz, VizParams, VizSource, VizSpec};
use serde_json::{json, Value};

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

/// A hand-built relation shaped like `calc::plan`'s: `c__v` (NULL on an error row), `c__e` and
/// the rank `c__s` (0 value, 1 error, 2 blank). 100 rows: every 10th is an error, every 5th
/// (not an error) is blank, the rest are `v0`..`v2`.
fn relation() -> String {
    "(SELECT n, \
             CASE WHEN e IS NULL THEN v END AS c__v, e AS c__e, \
             CASE WHEN e IS NOT NULL THEN 1 WHEN v IS NULL THEN 2 ELSE 0 END AS c__s \
      FROM (SELECT n, \
                   IF(n % 10 = 0, 'boom', CAST(NULL AS varchar)) AS e, \
                   IF(n % 5 = 1, CAST(NULL AS varchar), 'v' || CAST(n % 3 AS varchar)) AS v \
            FROM UNNEST(sequence(0, 99)) AS u(n))) AS \"src\""
        .to_string()
}

fn col(id: &str, ty: ColumnType, calc: bool) -> ColumnMeta {
    ColumnMeta {
        id: id.into(),
        title: id.into(),
        ty,
        key: false,
        masked: Some(false),
        calc,
        formula: None,
        error: None,
    }
}

fn calc_plan() -> CalcPlan {
    let mut p = CalcPlan::bare(
        &relation(),
        &[EngineColumn {
            name: "n".into(),
            ty: "bigint".into(),
        }],
    );
    p.calcs.push(CalcOut {
        id: "c".into(),
        name: "c".into(),
        formula: "x".into(),
        engine_ty: "varchar".into(),
        error: None,
        shadowed: false,
    });
    p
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
                "filters": []
              } }
        ]
    }))
    .unwrap()
}

#[test]
#[ignore = "needs a Trino container (EGRET_TRINO_CONTAINER)"]
fn a_drilled_blank_calculated_cell_counts_the_rows_the_pivot_put_there() {
    let viz = SheetViz {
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
                dimensions: vec!["c".into()],
                rollup_groups: vec![vec!["c".into()]],
                row_limit: 10_000,
                ..VizSpec::default()
            },
            settings: json!({}),
        },
        filters: Vec::new(),
    };
    let calc = calc_plan();
    let columns = vec![
        col("n", ColumnType::N, false),
        col("c", ColumnType::S, true),
    ];
    let p = plan(&VizInput {
        calc: &calc,
        columns: &columns,
        viz: &viz,
        max_rows: 10_000,
    })
    .unwrap();
    let result = trino(&p.sql, &p.params);
    let doc = doc_for(&viz);
    let source_types: HashMap<String, ColumnType> =
        HashMap::from([("n".to_string(), ColumnType::N)]);
    let mut blank_cells = 0;
    for row in &result {
        let rolled = row.get("__grp_0").map(|g| g == "1").unwrap_or(false);
        let mut cell = BTreeMap::new();
        if !rolled {
            let raw = &row["c"];
            cell.insert(
                "c".to_string(),
                if raw.is_empty() {
                    Value::Null
                } else {
                    Value::String(raw.clone())
                },
            );
        }
        blank_cells += usize::from(cell.values().any(Value::is_null));
        let want: i64 = row["count:*"].parse().unwrap();
        let tab = drill_tab(&doc, "p1", &cell, &columns, chrono_tz::UTC).unwrap();
        let clause = filters::compile_with_calc(&tab.filters, &source_types, &calc.calc_types())
            .unwrap()
            .value;
        let sql = if clause.is_empty() {
            format!("SELECT count(*) AS n FROM {}", relation())
        } else {
            format!(
                "SELECT count(*) AS n FROM {} WHERE {}",
                relation(),
                clause.sql
            )
        };
        let got: i64 = trino(&sql, &clause.params)[0]["n"].parse().unwrap();
        assert_eq!(got, want, "cell {cell:?} -> {:?}\n{sql}", tab.filters);
    }
    assert_eq!(blank_cells, 1, "the pivot has one blank group");
}
