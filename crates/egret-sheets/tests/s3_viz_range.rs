//! S3 B5 — charts from a sheet-tab range (spec §6.4, S3-11). The first half builds a real
//! IronCalc model and aggregates in Rust; the second half runs `POST …/viz/run` on `egret_test`
//! with a sheet session (rights, per-viewer model, no engine call).

use std::collections::BTreeMap;

use egret_sheets::dto::{CellRange, ColumnType, RangeSource, VizWarningCode};
use egret_sheets::sheet::content::{Grid, GridCell, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::viz::range::{
    aggregate, check_range, column_letters, range_table, table_from_cells, RangeAnswer, RangeTable,
    RangeValue,
};
use egret_sheets::viz::{Labels, SheetViz, VizError, VizOrderBy, VizParams, VizSource, VizSpec};
use serde_json::{json, Value};

// ── model helpers ───────────────────────────────────────────────────────────

fn grid(cells: &[(u32, u32, &str)]) -> Grid {
    let mut g = Grid::default();
    for (r, c, input) in cells {
        g.cells.insert(
            (*r, *c),
            GridCell {
                input: (*input).to_string(),
                style: StyleAttrs::default(),
            },
        );
    }
    g
}

fn model(cells: &[(u32, u32, &str)]) -> SheetModel {
    SheetModel::build(vec![("s1".into(), "Data".into(), grid(cells))]).expect("model")
}

fn src(r0: u32, c0: u32, r1: u32, c1: u32, headers: bool) -> RangeSource {
    RangeSource {
        tab: "s1".into(),
        range: CellRange { r0, c0, r1, c1 },
        headers,
        gone: false,
    }
}

fn table(cells: &[(u32, u32, &str)], s: &RangeSource) -> RangeTable {
    range_table(&model(cells), s).expect("tab in model")
}

fn strings(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

fn chart(dims: &[&str], metrics: &[&str]) -> SheetViz {
    SheetViz {
        source: VizSource {
            tab: None,
            pivot: None,
            range: Some(json!({})),
        },
        viz_type: "bar".into(),
        params: VizParams {
            version: 2,
            spec: VizSpec {
                metrics: strings(metrics),
                dimensions: strings(dims),
                row_limit: 10_000,
                ..VizSpec::default()
            },
            settings: json!({}),
        },
        filters: Vec::new(),
    }
}

fn agg(t: &RangeTable, v: &SheetViz) -> RangeAnswer {
    aggregate(t, v, 10_000).expect("aggregate")
}

fn names(a: &RangeAnswer) -> Vec<String> {
    a.columns.iter().map(|c| c.name.clone()).collect()
}

/// Region / Product / Amount; North twice, South once, one blank Amount.
fn sales() -> Vec<(u32, u32, &'static str)> {
    vec![
        (0, 0, "Region"),
        (0, 1, "Product"),
        (0, 2, "Amount"),
        (1, 0, "North"),
        (1, 1, "Tea"),
        (1, 2, "10"),
        (2, 0, "South"),
        (2, 1, "Tea"),
        (2, 2, "5.5"),
        (3, 0, "North"),
        (3, 1, "Coffee"),
        (3, 2, "20"),
        (4, 0, "North"),
        (4, 1, "Tea"),
    ]
}

// ── table ───────────────────────────────────────────────────────────────────

#[test]
fn headers_come_from_row_zero_and_types_are_inferred() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    assert_eq!(t.headers, strings(&["Region", "Product", "Amount"]));
    assert_eq!(t.types, vec![ColumnType::S, ColumnType::S, ColumnType::N]);
    assert_eq!(t.rows.len(), 4);
}

#[test]
fn a_blank_header_is_named_after_its_column_letter() {
    let mut cells = sales();
    cells.retain(|(r, c, _)| !(*r == 0 && *c == 1));
    let t = table(&cells, &src(0, 0, 4, 2, true));
    assert_eq!(t.headers, strings(&["Region", "Column B", "Amount"]));
    // The letter is the sheet's column, not the position in the range.
    let t = table(&[(0, 3, ""), (1, 3, "1")], &src(0, 3, 1, 3, true));
    assert_eq!(t.headers, strings(&["Column D"]));
}

#[test]
fn without_headers_every_column_is_named_and_row_zero_is_data() {
    let t = table(&sales(), &src(0, 1, 4, 2, false));
    assert_eq!(t.headers, strings(&["Column B", "Column C"]));
    assert_eq!(t.rows.len(), 5);
    // "Amount" in row 0 is data now, so Amount's column is text.
    assert_eq!(t.types, vec![ColumnType::S, ColumnType::S]);
}

#[test]
fn duplicate_headers_get_a_number() {
    let cells = [
        (0, 0, "Region"),
        (0, 1, "Region"),
        (0, 2, "Region"),
        (0, 3, "Region (2)"),
        (1, 0, "a"),
    ];
    let t = table(&cells, &src(0, 0, 1, 3, true));
    assert_eq!(
        t.headers,
        strings(&["Region", "Region (2)", "Region (3)", "Region (2) (2)"])
    );
}

#[test]
fn vietnamese_headers_are_kept() {
    let cells = [
        (0, 0, "Khu vực"),
        (0, 1, "Doanh thu"),
        (1, 0, "Hà Nội"),
        (1, 1, "7"),
    ];
    let t = table(&cells, &src(0, 0, 1, 1, true));
    assert_eq!(t.headers, strings(&["Khu vực", "Doanh thu"]));
    let a = agg(&t, &chart(&["Khu vực"], &["sum:Doanh thu"]));
    assert_eq!(a.rows, vec![vec![json!("Hà Nội"), json!(7)]]);
}

#[test]
fn a_column_of_numbers_and_blanks_is_a_number_and_one_text_makes_it_text() {
    let t = table(
        &[
            (0, 0, "A"),
            (0, 1, "B"),
            (1, 0, "1"),
            (2, 0, ""),
            (3, 0, "3"),
            (1, 1, "1"),
            (2, 1, "x"),
        ],
        &src(0, 0, 3, 1, true),
    );
    assert_eq!(t.types, vec![ColumnType::N, ColumnType::S]);
}

#[test]
fn a_range_past_the_filled_cells_reads_blanks() {
    let t = table(&sales(), &src(0, 0, 9, 4, true));
    assert_eq!(t.headers[3..], strings(&["Column D", "Column E"]));
    assert_eq!(t.rows.len(), 9);
    let a = agg(&t, &chart(&["Region"], &["count:*"]));
    // Five all-blank rows past the data are not data: no blank group, not counted.
    assert_eq!(
        a.rows,
        vec![
            vec![json!("North"), json!(3)],
            vec![json!("South"), json!(1)]
        ]
    );
    // A row with only its dimension blank is data, grouped under a blank key.
    let mut cells = sales();
    cells.push((6, 1, "7"));
    let t = table(&cells, &src(0, 0, 9, 4, true));
    let a = agg(&t, &chart(&["Region"], &["count:*"]));
    assert_eq!(a.rows.last().unwrap(), &vec![Value::Null, json!(1)]);
    let a = agg(&t, &chart(&[], &["count:*"]));
    assert_eq!(a.rows, vec![vec![json!(5)]]);
}

#[test]
fn ranges_over_ten_thousand_cells_or_backwards_are_refused() {
    assert!(check_range(&CellRange {
        r0: 0,
        c0: 0,
        r1: 9_999,
        c1: 0
    })
    .is_ok());
    assert!(check_range(&CellRange {
        r0: 0,
        c0: 0,
        r1: 99,
        c1: 99
    })
    .is_ok());
    for r in [
        CellRange {
            r0: 0,
            c0: 0,
            r1: 10_000,
            c1: 0,
        },
        CellRange {
            r0: 0,
            c0: 0,
            r1: 100,
            c1: 99,
        },
        CellRange {
            r0: 5,
            c0: 0,
            r1: 4,
            c1: 0,
        },
        CellRange {
            r0: 0,
            c0: 3,
            r1: 0,
            c1: 2,
        },
    ] {
        assert!(
            matches!(check_range(&r), Err(VizError::RangeInput(_))),
            "{r:?}"
        );
    }
}

#[test]
fn column_letters_past_z() {
    assert_eq!(column_letters(0), "A");
    assert_eq!(column_letters(25), "Z");
    assert_eq!(column_letters(26), "AA");
    assert_eq!(column_letters(701), "ZZ");
}

// ── aggregate ───────────────────────────────────────────────────────────────

#[test]
fn group_by_one_dimension_with_every_aggregate() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let a = agg(
        &t,
        &chart(
            &["Region"],
            &[
                "sum:Amount",
                "avg:Amount",
                "min:Amount",
                "max:Amount",
                "count:Amount",
                "count_distinct:Product",
                "count:*",
            ],
        ),
    );
    assert_eq!(
        names(&a),
        strings(&[
            "Region",
            "sum:Amount",
            "avg:Amount",
            "min:Amount",
            "max:Amount",
            "count:Amount",
            "count_distinct:Product",
            "count:*"
        ])
    );
    assert_eq!(
        a.columns.iter().map(|c| c.ty.as_str()).collect::<Vec<_>>(),
        vec!["varchar", "double", "double", "double", "double", "bigint", "bigint", "bigint"]
    );
    assert_eq!(
        a.rows,
        vec![
            // The blank Amount counts as a row but not as a value.
            vec![
                json!("North"),
                json!(30),
                json!(15),
                json!(10),
                json!(20),
                json!(2),
                json!(2),
                json!(3)
            ],
            vec![
                json!("South"),
                json!(5.5),
                json!(5.5),
                json!(5.5),
                json!(5.5),
                json!(1),
                json!(1),
                json!(1)
            ],
        ]
    );
    assert!(a.warnings.is_empty() && !a.truncated);
}

#[test]
fn group_by_two_dimensions() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let a = agg(&t, &chart(&["Region", "Product"], &["sum:Amount"]));
    assert_eq!(
        a.rows,
        vec![
            vec![json!("North"), json!("Tea"), json!(10)],
            vec![json!("South"), json!("Tea"), json!(5.5)],
            vec![json!("North"), json!("Coffee"), json!(20)],
        ]
    );
}

#[test]
fn no_dimension_is_one_row_of_totals_even_over_no_rows() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let a = agg(&t, &chart(&[], &["sum:Amount", "count:*"]));
    assert_eq!(a.rows, vec![vec![json!(35.5), json!(4)]]);
    let empty = table(&sales(), &src(0, 0, 0, 2, true));
    let a = agg(&empty, &chart(&[], &["sum:Amount", "count:*"]));
    assert_eq!(a.rows, vec![vec![Value::Null, json!(0)]]);
}

#[test]
fn orderby_a_metric_desc_and_a_dimension() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let mut v = chart(&["Product"], &["sum:Amount"]);
    v.params.spec.orderby = vec![VizOrderBy {
        field: "sum:Amount".into(),
        desc: true,
    }];
    let a = agg(&t, &v);
    assert_eq!(a.rows[0], vec![json!("Coffee"), json!(20)]);
    v.params.spec.orderby = vec![VizOrderBy {
        field: "Product".into(),
        desc: false,
    }];
    assert_eq!(agg(&t, &v).rows[0][0], json!("Coffee"));
}

#[test]
fn error_cells_are_left_out_with_a_calc_errors_warning_and_count() {
    let mut cells = sales();
    cells.push((5, 0, "South"));
    cells.push((5, 2, "=1/0"));
    cells.push((6, 0, "South"));
    cells.push((6, 2, "=NA()"));
    let t = table(&cells, &src(0, 0, 6, 2, true));
    let a = agg(
        &t,
        &chart(
            &["Region"],
            &["sum:Amount", "avg:Amount", "count:Amount", "count:*"],
        ),
    );
    // South: 5.5 only; the two error rows still count as rows.
    assert_eq!(
        a.rows[1],
        vec![json!("South"), json!(5.5), json!(5.5), json!(1), json!(3)]
    );
    assert_eq!(a.warnings.len(), 1);
    let w = &a.warnings[0];
    assert_eq!(w.code, VizWarningCode::CalcErrors);
    assert_eq!(w.count, Some(2));
    assert_eq!(w.field.as_deref(), Some("Amount"));
    assert_eq!(w.message, "2 rows of Amount have errors and are left out");
    // The column is still a number column: errors do not make it text.
    assert_eq!(t.types[2], ColumnType::N);
}

/// A formula IronCalc cannot evaluate (a date out of range) is set aside as `#NUM!` in the model
/// (the quarantine). In a range chart it is an error cell like any other: left out of the totals
/// with the O5 warning, and its row left out of raw records; the column stays a number column.
#[test]
fn a_quarantined_cell_is_an_error_left_out_of_totals_with_the_calc_errors_warning() {
    let mut cells = sales();
    cells.push((5, 0, "South"));
    cells.push((5, 1, "Tea"));
    cells.push((5, 2, "=DATE(2020,99999999,1)"));
    let s = src(0, 0, 5, 2, true);
    let m = model(&cells);
    // The model holds the quarantine's `#NUM!` for the cell.
    let read = m.read("s1", s.range).expect("tab in model");
    let bad = read.iter().find(|c| c.r == 5 && c.c == 2).expect("C6 read");
    assert!(
        matches!(
            &bad.v,
            egret_sheets::dto::Cell::E { v, m }
                if v == "#NUM!" && m.as_deref() == Some("A date in this formula is out of range")
        ),
        "{:?}",
        bad.v
    );
    let t = range_table(&m, &s).expect("tab in model");
    assert_eq!(t.rows[4][2], RangeValue::Error, "{:?}", t.rows[4]);
    assert_eq!(t.types[2], ColumnType::N);

    let a = agg(
        &t,
        &chart(&["Region"], &["sum:Amount", "count:Amount", "count:*"]),
    );
    // South: 5.5 only; the quarantined row still counts as a row.
    assert_eq!(
        a.rows[1],
        vec![json!("South"), json!(5.5), json!(1), json!(2)]
    );
    assert_eq!(a.warnings.len(), 1, "{:?}", a.warnings);
    let w = &a.warnings[0];
    assert_eq!(w.code, VizWarningCode::CalcErrors);
    assert_eq!(w.count, Some(1));
    assert_eq!(w.field.as_deref(), Some("Amount"));
    assert_eq!(w.message, "1 row of Amount has an error and is left out");

    // Raw records: the row is left out, never shown as a number.
    let mut raw = chart(&[], &[]);
    raw.params.spec.columns = strings(&["Product", "Amount"]);
    let r = agg(&t, &raw);
    assert_eq!(r.rows.len(), 4, "{:?}", r.rows);
    assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
}

#[test]
fn a_row_with_an_error_in_a_dimension_is_left_out() {
    let mut cells = sales();
    cells.push((5, 0, "=1/0"));
    cells.push((5, 2, "100"));
    let t = table(&cells, &src(0, 0, 5, 2, true));
    let a = agg(&t, &chart(&["Region"], &["sum:Amount"]));
    assert_eq!(a.rows.len(), 2);
    assert_eq!(
        a.warnings[0].message,
        "1 row of Region has an error and is left out"
    );
}

#[test]
fn the_raw_value_is_aggregated_not_the_formatted_text() {
    let mut g = grid(&[
        (0, 0, "K"),
        (0, 1, "V"),
        (1, 0, "a"),
        (1, 1, "1234.5"),
        (2, 0, "a"),
        (2, 1, "0.25"),
    ]);
    for r in 1..=2 {
        g.cells.get_mut(&(r, 1)).unwrap().style.num_fmt = Some("#,##0".into());
    }
    let m = SheetModel::build(vec![("s1".into(), "Data".into(), g)]).unwrap();
    let t = range_table(&m, &src(0, 0, 2, 1, true)).unwrap();
    assert_eq!(t.types[1], ColumnType::N);
    let a = agg(&t, &chart(&["K"], &["sum:V"]));
    assert_eq!(a.rows, vec![vec![json!("a"), json!(1234.75)]]);
}

#[test]
fn formula_cells_aggregate_their_computed_value() {
    let t = table(
        &[
            (0, 0, "K"),
            (0, 1, "V"),
            (1, 0, "a"),
            (1, 1, "=2*3"),
            (2, 0, "a"),
            (2, 1, "4"),
        ],
        &src(0, 0, 2, 1, true),
    );
    assert_eq!(
        agg(&t, &chart(&["K"], &["sum:V"])).rows,
        vec![vec![json!("a"), json!(10)]]
    );
}

#[test]
fn sum_on_text_is_not_allowed_count_is() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    for m in ["sum:Region", "avg:Region", "min:Region", "max:Region"] {
        let e = aggregate(&t, &chart(&[], &[m]), 10_000).unwrap_err();
        assert!(
            matches!(
                e,
                VizError::AggregateNotAllowed {
                    ty: ColumnType::S,
                    ..
                }
            ),
            "{m}: {e:?}"
        );
    }
    let e = aggregate(&t, &chart(&[], &["sum:Region"]), 10_000).unwrap_err();
    assert_eq!(
        e.message(&Labels::new("chart", "Data", &[])),
        "Sum works on numbers; Region is text. Use Count or Count distinct."
    );
    let a = agg(&t, &chart(&[], &["count:Region", "count_distinct:Region"]));
    assert_eq!(a.rows, vec![vec![json!(4), json!(2)]]);
}

#[test]
fn date_grouping_is_refused_with_the_spec_sentence() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let mut v = chart(&["Region"], &["count:*"]);
    v.params.spec.temporal_units = BTreeMap::from([("Region".into(), "month".into())]);
    let e = aggregate(&t, &v, 10_000).unwrap_err();
    assert_eq!(e.code(), "invalid_input");
    assert_eq!(
        e.message(&Labels::default()),
        "Date grouping works on data tabs."
    );
}

#[test]
fn an_unknown_header_is_field_missing_naming_it() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let e = aggregate(&t, &chart(&["Country"], &["sum:Price"]), 10_000).unwrap_err();
    assert_eq!(e, VizError::FieldMissing(strings(&["Country", "Price"])));
    let msg = e.message(&Labels::new("chart", "Data", &[]));
    assert_eq!(msg, "This chart uses Country and Price, which are no longer in Data. Remove them or pick another field.");
}

#[test]
fn what_a_range_chart_cannot_do_is_refused() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let mut v = chart(&["Region"], &["count:*"]);
    v.viz_type = "pivot_table".into();
    assert!(matches!(
        aggregate(&t, &v, 10_000),
        Err(VizError::BadVizType(_))
    ));

    let mut v = chart(&["Region"], &["count:*"]);
    v.params.spec.filters = vec![json!({"col": "Region"})];
    assert_eq!(
        aggregate(&t, &v, 10_000).unwrap_err(),
        VizError::FiltersInSpec
    );

    let mut v = chart(&["Region"], &["count:*"]);
    v.params.spec.rollup_groups = vec![strings(&["Region"])];
    assert!(matches!(
        aggregate(&t, &v, 10_000),
        Err(VizError::RangeInput(_))
    ));

    let dims: Vec<String> = (0..5).map(|i| format!("d{i}")).collect();
    let refs: Vec<&str> = dims.iter().map(|s| s.as_str()).collect();
    assert!(matches!(
        aggregate(&t, &chart(&refs, &["count:*"]), 10_000),
        Err(VizError::TooManyFields { zone: "rows", .. })
    ));
}

#[test]
fn an_empty_spec_answers_the_header_columns_and_no_rows() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let a = agg(&t, &chart(&[], &[]));
    assert_eq!(names(&a), strings(&["Region", "Product", "Amount"]));
    assert_eq!(
        a.columns.iter().map(|c| c.ty.as_str()).collect::<Vec<_>>(),
        vec!["varchar", "varchar", "double"]
    );
    assert!(a.rows.is_empty());
}

#[test]
fn raw_columns_return_the_cells() {
    let t = table(&sales(), &src(0, 0, 4, 2, true));
    let mut v = chart(&[], &[]);
    v.params.spec.columns = strings(&["Product", "Amount"]);
    let a = agg(&t, &v);
    assert_eq!(names(&a), strings(&["Product", "Amount"]));
    assert_eq!(a.rows[1], vec![json!("Tea"), json!(5.5)]);
    assert_eq!(a.rows[3], vec![json!("Tea"), Value::Null]);
}

#[test]
fn more_groups_than_max_rows_is_truncated_with_a_warning() {
    let mut cells = vec![(0u32, 0u32, "K".to_string())];
    for r in 1..=5u32 {
        cells.push((r, 0, format!("k{r}")));
    }
    let refs: Vec<(u32, u32, &str)> = cells.iter().map(|(r, c, s)| (*r, *c, s.as_str())).collect();
    let t = table(&refs, &src(0, 0, 5, 0, true));
    let a = aggregate(&t, &chart(&["K"], &["count:*"]), 3).unwrap();
    assert!(a.truncated);
    assert_eq!(a.rows.len(), 3);
    assert_eq!(a.warnings.last().unwrap().code, VizWarningCode::TooManyRows);
}

#[test]
fn injection_shaped_cells_are_values_only() {
    let evil = [
        "'; DROP TABLE x; --",
        "a?b",
        "x\"y",
        "1;2",
        "=1+1",
        "Ünïcödé 中文 🚀",
    ];
    let mut cells: Vec<(u32, u32, String)> = vec![(0, 0, "K\"; --".into()), (0, 1, "V?".into())];
    for (i, e) in evil.iter().enumerate() {
        let r = i as u32 + 1;
        // A leading quote keeps text text in the sheet; the stored value is what follows.
        let input = if e.starts_with('=') || e.starts_with('\'') {
            format!("'{e}")
        } else {
            e.to_string()
        };
        cells.push((r, 0, input));
        cells.push((r, 1, "1".into()));
    }
    let refs: Vec<(u32, u32, &str)> = cells.iter().map(|(r, c, s)| (*r, *c, s.as_str())).collect();
    let t = table(&refs, &src(0, 0, evil.len() as u32, 1, true));
    assert_eq!(t.headers, strings(&["K\"; --", "V?"]));
    let a = agg(&t, &chart(&["K\"; --"], &["sum:V?"]));
    let keys: Vec<&str> = a.rows.iter().map(|r| r[0].as_str().unwrap()).collect();
    assert_eq!(keys, evil.to_vec());
    assert!(a.rows.iter().all(|r| r[1] == json!(1)));
    assert_eq!(names(&a), strings(&["K\"; --", "sum:V?"]));
}

// ── POST …/viz/run on a range chart (egret_test) ────────────────────────────

mod route {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{HeaderMap, Request, StatusCode};
    use axum::Router;
    use egret_audit::{AuditEvent, AuditSink};
    use egret_auth::pdp::CedarPdp;
    use egret_auth::session::SessionService;
    use egret_metastore::Db;
    use egret_sheets::sheet::cache::CacheKey;
    use egret_sheets::sheet::model::SheetModel;
    use egret_sheets::sheet::SheetService;
    use egret_sheets::{sheets_app, SheetsApiState};
    use serde_json::{json, Value};
    use tower::ServiceExt;
    use uuid::Uuid;

    use super::grid;

    struct Fx {
        db: Db,
        app: Router,
        slug: String,
        owner: Uuid,
        owner_tok: String,
        editor: Uuid,
        editor_tok: String,
        outsider_tok: String,
        sheets: SheetService,
        audit: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>,
    }

    async fn seed_user(db: &Db) -> Uuid {
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .expect("insert user")
    }

    async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
             WHERE r.scope = 'workspace' AND r.name = $3 ON CONFLICT DO NOTHING",
        )
        .bind(ws)
        .bind(uid)
        .bind(role)
        .execute(&db.pool)
        .await
        .expect("add member");
    }

    async fn fixture() -> Fx {
        let url = egret_test_db::url().await.expect("DATABASE_URL");
        let db = Db::connect(&url, 5).await.expect("connect");
        db.migrate().await.expect("migrate");
        let owner = seed_user(&db).await;
        let editor = seed_user(&db).await;
        let outsider = seed_user(&db).await;
        let slug = format!("ws-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Sheets S3 B5', $2, 'active') RETURNING id",
        )
        .bind(&slug)
        .bind(owner)
        .fetch_one(&db.pool)
        .await
        .expect("insert workspace");
        add_member(&db, ws, owner, "ws_editor").await;
        add_member(&db, ws, editor, "ws_editor").await;
        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let sessions = SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        );
        let (sink, rx) = AuditSink::new(4096);
        let sheets = SheetService::default();
        // The default `exec` is `NoEngine`: any engine call fails, so a range chart that answers
        // never asked the engine.
        let st = SheetsApiState {
            db: db.clone(),
            sessions: sessions.clone(),
            workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
            authz: egret_workspace::rbac::Authorizer::new(db.clone()),
            pdp,
            audit: sink,
            sheets: sheets.clone(),
            ..SheetsApiState::default()
        };
        let tok = |u| {
            let s = sessions.clone();
            async move {
                s.create(egret_core::ids::UserId(u), "test", "127.0.0.1")
                    .await
                    .expect("session")
                    .token
            }
        };
        Fx {
            app: sheets_app(st),
            slug,
            owner,
            owner_tok: tok(owner).await,
            editor,
            editor_tok: tok(editor).await,
            outsider_tok: tok(outsider).await,
            sheets,
            db,
            audit: tokio::sync::Mutex::new(rx),
        }
    }

    impl Fx {
        async fn send(
            &self,
            method: &str,
            path: &str,
            tok: &str,
            extra: &[(&str, &str)],
            body: Value,
        ) -> (StatusCode, HeaderMap, Value) {
            let mut req = Request::builder()
                .method(method)
                .uri(format!("/v1/ws/{}/sheets{path}", self.slug))
                .header("Cookie", format!("egret_session={tok}"))
                .header("Content-Type", "application/json");
            for (k, v) in extra {
                req = req.header(*k, *v);
            }
            let resp = self
                .app
                .clone()
                .oneshot(
                    req.body(Body::from(serde_json::to_vec(&body).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = resp.status();
            let headers = resp.headers().clone();
            let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let v = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            (status, headers, v)
        }

        /// A workbook with sheet tab `s1` ("Data") holding `cells`, and chart tab `c1` written
        /// straight into the stored version (B4's doc rules for chart tabs are not merged here).
        async fn workbook(&self, cells: &[(u32, u32, &str)]) -> (Uuid, i64) {
            let tab = json!({ "key": "s1", "name": "Data", "kind": "sheet", "columns": [],
                              "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] });
            let doc = json!({ "schema": 1, "tabs": [tab], "active_tab": "s1" });
            let (s, h, b) = self
                .send(
                    "POST",
                    "",
                    &self.owner_tok,
                    &[],
                    json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc }),
                )
                .await;
            assert_eq!(s, StatusCode::CREATED, "{b}");
            let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
            let _ = h;
            let (s, h, b) = self
                .send("GET", &format!("/{id}"), &self.owner_tok, &[], Value::Null)
                .await;
            assert_eq!(s, StatusCode::OK, "{b}");
            let mut etag = h["etag"].to_str().unwrap().to_string();
            let ops: Vec<Value> = cells
                .iter()
                .map(|(r, c, i)| json!({ "op": "set", "r": r, "c": c, "input": i }))
                .collect();
            let (s, h, b) = self
                .send(
                    "POST",
                    &format!("/{id}/tabs/s1/cells"),
                    &self.owner_tok,
                    &[("If-Match", &etag)],
                    json!({ "ops": ops }),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{b}");
            etag = h["etag"].to_str().unwrap().to_string();
            let chart = json!({ "key": "c1", "name": "Sales chart", "kind": "chart", "calculated": [],
                                "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [],
                                "filters": [], "viz": viz(json!(["Region"]), json!(["sum:Amount"])) });
            sqlx::query(
                "UPDATE sheets.workbook_versions SET doc = jsonb_set(doc, '{tabs}', (doc->'tabs') || $2) \
                 WHERE workbook_id = $1 AND version = (SELECT version FROM sheets.workbooks WHERE id = $1)",
            )
            .bind(id)
            .bind(json!([chart]))
            .execute(&self.db.pool)
            .await
            .expect("write chart tab");
            (id, etag.trim_matches('"').parse().unwrap())
        }

        async fn open(&self, id: Uuid, tok: &str) -> String {
            let (s, _, b) = self
                .send("POST", &format!("/{id}/tabs/s1/open"), tok, &[], json!({}))
                .await;
            assert_eq!(s, StatusCode::OK, "open: {b}");
            b["session"].as_str().expect("a sheet session").to_string()
        }

        async fn run(
            &self,
            id: Uuid,
            tok: &str,
            session: &str,
            draft: Option<Value>,
        ) -> (StatusCode, Value) {
            let (s, _, b) = self
                .send(
                    "POST",
                    &format!("/{id}/tabs/c1/viz/run"),
                    tok,
                    &[],
                    json!({ "session": session, "draft": draft }),
                )
                .await;
            (s, b)
        }
    }

    fn viz_with(spec: Value) -> Value {
        json!({ "source": { "range": { "tab": "s1", "range": { "r0": 0, "c0": 0, "r1": 9, "c1": 2 }, "headers": true } },
                "viz_type": "bar", "params": { "version": 2, "spec": spec, "settings": {} }, "filters": [] })
    }

    fn spec(dims: Value, metrics: Value) -> Value {
        json!({ "metrics": metrics, "dimensions": dims, "columns": [], "filters": [], "orderby": [],
                "row_limit": 10000, "rollup_groups": [], "temporal_units": {} })
    }

    fn viz(dims: Value, metrics: Value) -> Value {
        viz_with(spec(dims, metrics))
    }

    const SALES: &[(u32, u32, &str)] = &[
        (0, 0, "Region"),
        (0, 1, "Amount"),
        (0, 2, "Ghi chú"),
        (1, 0, "North"),
        (1, 1, "10"),
        (2, 0, "South"),
        (2, 1, "5"),
        (3, 0, "North"),
        (3, 1, "=B2*2"),
        (4, 0, "South"),
        (4, 1, "=1/0"),
    ];

    #[tokio::test]
    async fn a_range_chart_answers_aggregated_cells_without_the_engine() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let session = f.open(id, &f.owner_tok).await;
        let (s, b) = f.run(id, &f.owner_tok, &session, None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            b["columns"],
            json!([{ "name": "Region", "type": "varchar" }, { "name": "sum:Amount", "type": "double" }])
        );
        assert_eq!(b["rows"], json!([["North", 30], ["South", 5]]));
        assert_eq!(b["truncated"], false);
        assert_eq!(b["masked_fields"], json!([]));
        let w = &b["warnings"][0];
        assert_eq!(w["code"], "calc_errors", "{b}");
        assert_eq!(w["field"], "Amount");
        assert_eq!(w["count"], 1);
    }

    /// B5 S3 (merged base): the session the client holds on a range chart tab is the one it opened
    /// on that chart tab itself, not on the source sheet. Running with it must work.
    #[tokio::test]
    async fn a_session_opened_on_the_range_chart_tab_runs_it() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let (s, _, b) = f
            .send(
                "POST",
                &format!("/{id}/tabs/c1/open"),
                &f.owner_tok,
                &[],
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "open chart tab: {b}");
        let session = b["session"]
            .as_str()
            .expect("a chart tab session")
            .to_string();
        let (s, b) = f.run(id, &f.owner_tok, &session, None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["rows"], json!([["North", 30], ["South", 5]]));
    }

    #[tokio::test]
    async fn without_a_session_the_range_chart_still_reads_the_viewers_model() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let (s, b) = f.run(id, &f.owner_tok, "", None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["rows"], json!([["North", 30], ["South", 5]]));
    }

    #[tokio::test]
    async fn a_viewer_without_read_gets_nothing() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let (s, b) = f.run(id, &f.outsider_tok, "", None).await;
        assert!(
            matches!(s, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
            "{s} {b}"
        );
        assert!(b.get("rows").is_none(), "{b}");
    }

    #[tokio::test]
    async fn another_viewers_session_is_403() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let editor_session = f.open(id, &f.editor_tok).await;
        let (s, b) = f.run(id, &f.owner_tok, &editor_session, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert_eq!(b["code"], "session_forbidden");
    }

    #[tokio::test]
    async fn a_session_of_another_tab_is_refused() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let (s, _, b) = f
            .send(
                "POST",
                &format!("/{id}/tabs/c1/viz/run"),
                &f.owner_tok,
                &[],
                json!({ "session": "not-a-session" }),
            )
            .await;
        assert!(s.is_client_error(), "{s} {b}");
        assert!(b.get("rows").is_none());
    }

    #[tokio::test]
    async fn viewer_a_s_cached_model_never_answers_viewer_b() {
        let f = fixture().await;
        let (id, rev) = f.workbook(SALES).await;
        let a = f.open(id, &f.owner_tok).await;
        let b_session = f.open(id, &f.editor_tok).await;
        // Poison A's cached model: if B were answered from it, B would see 999.
        let poison = grid(&[
            (0, 0, "Region"),
            (0, 1, "Amount"),
            (1, 0, "North"),
            (1, 1, "999"),
        ]);
        let model = SheetModel::build(vec![("s1".into(), "Data".into(), poison)]).unwrap();
        f.sheets.cache.put(
            CacheKey::new(id, rev, f.owner, Some(&a), &Default::default()),
            model,
        );

        let (s, b) = f.run(id, &f.editor_tok, &b_session, None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            b["rows"],
            json!([["North", 30], ["South", 5]]),
            "B reads its own model"
        );
        assert!(f.sheets.cache.contains(&CacheKey::new(
            id,
            rev,
            f.editor,
            Some(&b_session),
            &Default::default()
        )));

        let (s, b) = f.run(id, &f.owner_tok, &a, None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            b["rows"],
            json!([["North", 999]]),
            "A's run reads A's cached model"
        );
    }

    #[tokio::test]
    async fn date_grouping_on_a_range_is_400_invalid_input() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let mut sp = spec(json!(["Region"]), json!(["count:*"]));
        sp["temporal_units"] = json!({ "Region": "month" });
        let (s, b) = f.run(id, &f.owner_tok, "", Some(viz_with(sp))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["code"], "invalid_input", "{b}");
        assert!(
            b.to_string().contains("Date grouping works on data tabs."),
            "{b}"
        );
    }

    #[tokio::test]
    async fn an_empty_spec_answers_the_header_columns_and_no_rows() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let (s, b) = f
            .run(id, &f.owner_tok, "", Some(viz(json!([]), json!([]))))
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            b["columns"],
            json!([{ "name": "Region", "type": "varchar" }, { "name": "Amount", "type": "double" },
                   { "name": "Ghi chú", "type": "double" }])
        );
        assert_eq!(b["rows"], json!([]));
    }

    #[tokio::test]
    async fn a_missing_sheet_tab_is_viz_source_missing() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let mut v = viz(json!(["Region"]), json!(["count:*"]));
        v["source"]["range"]["tab"] = json!("nope");
        let (s, b) = f.run(id, &f.owner_tok, "", Some(v)).await;
        assert!(s.is_client_error(), "{s} {b}");
        assert_eq!(b["code"], "viz_source_missing", "{b}");
    }

    #[tokio::test]
    async fn an_unknown_header_is_viz_field_missing() {
        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let (s, b) = f
            .run(
                id,
                &f.owner_tok,
                "",
                Some(viz(json!(["Nope"]), json!(["count:*"]))),
            )
            .await;
        assert!(s.is_client_error(), "{s} {b}");
        assert_eq!(b["code"], "viz_field_missing", "{b}");
        assert!(
            b["error"].as_str().unwrap_or_default().contains("Nope"),
            "{b}"
        );
    }

    /// B4 audited the range chart's open as an open of the sheet tab it reads. The chart tab is
    /// what the person opened, so it is the one the audit names (as for a pivot's data tab).
    #[tokio::test]
    async fn opening_a_range_chart_audits_the_chart_tab() {
        let f = fixture().await;
        let (id, _) = f.workbook(&[(0, 0, "Region"), (1, 0, "North")]).await;
        {
            let mut rx = f.audit.lock().await;
            while rx.try_recv().is_ok() {}
        }
        let (s, _, b) = f
            .send(
                "POST",
                &format!("/{id}/tabs/c1/open"),
                &f.owner_tok,
                &[],
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(b["session"].is_string(), "{b}");
        let mut opens = Vec::new();
        let mut rx = f.audit.lock().await;
        while let Ok(ev) = rx.try_recv() {
            if let AuditEvent::Mutation { action, detail, .. } = ev {
                if action == "sheet.open" {
                    opens.push(detail);
                }
            }
        }
        assert_eq!(opens.len(), 1, "{opens:?}");
        assert_eq!(opens[0]["tab"], "c1", "{opens:?}");
    }

    #[tokio::test]
    async fn injection_shaped_cells_come_back_as_values() {
        let f = fixture().await;
        let (id, _) = f
            .workbook(&[
                (0, 0, "Region"),
                (0, 1, "Amount"),
                (1, 0, "'; DROP TABLE sheets.workbooks; --"),
                (1, 1, "1"),
                (2, 0, "a?b"),
                (2, 1, "2"),
                (3, 0, "x\"y;z"),
                (3, 1, "3"),
                (4, 0, "Hà Nội 🚀"),
                (4, 1, "4"),
            ])
            .await;
        let (s, b) = f.run(id, &f.owner_tok, "", None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            b["rows"],
            // The sheet reads a leading apostrophe as "keep this as text" and stores what follows.
            json!([
                ["; DROP TABLE sheets.workbooks; --", 1],
                ["a?b", 2],
                ["x\"y;z", 3],
                ["Hà Nội 🚀", 4]
            ])
        );
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sheets.workbooks WHERE id = $1")
            .bind(id)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    /// A range chart run whose sheet content an owner autosave pruned after the run read the
    /// workbook row (it waits at the evaluation gate in between) runs again on the fresh row.
    #[tokio::test]
    async fn a_range_chart_whose_content_was_pruned_after_its_row_read_runs_on_the_fresh_row() {
        use std::time::Duration;

        use egret_core::ids::{UserId, WorkspaceId};
        use egret_sheets::store::{self, NewContent, UpdateOutcome};

        let f = fixture().await;
        let (id, _) = f.workbook(SALES).await;
        let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
            .bind(&f.slug)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
        // Every global permit, each on a lane of its own: the run stops before loading contents.
        let gate = f.sheets.gate.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut held = Vec::new();
        while gate.available() > 0 {
            held.push(
                gate.acquire(Uuid::new_v4(), Uuid::new_v4(), deadline)
                    .await
                    .unwrap(),
            );
        }
        let tracked = gate.tracked();
        let req = Request::builder()
            .method("POST")
            .uri(format!("/v1/ws/{}/sheets/{id}/tabs/c1/viz/run", f.slug))
            .header("Cookie", format!("egret_session={}", f.editor_tok))
            .header("Content-Type", "application/json")
            .body(Body::from(json!({ "session": "" }).to_string()))
            .unwrap();
        let app = f.app.clone();
        let task = tokio::spawn(async move { app.oneshot(req).await.unwrap() });
        let wait = tokio::time::Instant::now() + Duration::from_secs(10);
        while gate.tracked() < tracked + 2 {
            assert!(
                tokio::time::Instant::now() < wait,
                "the run never reached the gate"
            );
            tokio::task::yield_now().await;
        }
        // The owner's autosave coalesces into the version that holds SALES and prunes it.
        let wb = store::get(&f.db, WorkspaceId(ws), id)
            .await
            .unwrap()
            .unwrap();
        let fresh = grid(&[
            (0, 0, "Region"),
            (0, 1, "Amount"),
            (1, 0, "East"),
            (1, 1, "7"),
        ]);
        let content = NewContent::of(fresh.to_content(), fresh.filled());
        let mut doc = wb.doc.clone();
        for t in doc.tabs.iter_mut().filter(|t| t.key == "s1") {
            t.content = Some(egret_sheets::sheet::content::content_ref(&content.hash));
        }
        let saved = store::update_contents(
            &f.db,
            WorkspaceId(ws),
            id,
            &egret_sheets::collab::lease::WriteGuard::none(UserId(f.owner)),
            &doc,
            wb.rev,
            &[content],
            false,
        )
        .await
        .unwrap()
        .0;
        let UpdateOutcome::Updated(saved) = saved else {
            panic!("autosave: {saved:?}")
        };
        assert_eq!(saved.version, wb.version, "the autosave coalesced");
        // The content it replaced stays pinned for a minute (S5 B3); once the pin ended, the
        // next coalescing save prunes it.
        sqlx::query(
            "UPDATE sheets.tab_contents SET pinned_until = now() - interval '1 second' \
              WHERE workbook_id = $1",
        )
        .bind(id)
        .execute(&f.db.pool)
        .await
        .unwrap();
        let content = NewContent::of(fresh.to_content(), fresh.filled());
        let again = store::update_contents(
            &f.db,
            WorkspaceId(ws),
            id,
            &egret_sheets::collab::lease::WriteGuard::none(UserId(f.owner)),
            &doc,
            saved.rev,
            &[content],
            false,
        )
        .await
        .unwrap()
        .0;
        assert!(matches!(again, UpdateOutcome::Updated(ref w) if w.version == wb.version));
        drop(held);
        let resp = task.await.unwrap();
        let s = resp.status();
        let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let b: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["rows"], json!([["East", 7]]), "the fresh row's content");
    }
}

#[test]
fn a_negative_zero_groups_and_counts_with_zero() {
    // A typed `-0`, a `-0.0` and formulas that compute a negative zero are all the number 0:
    // one group and one distinct value, as the engine's GROUP BY treats them in Explore.
    let cells = vec![
        (0, 0, "Score"),
        (0, 1, "Amount"),
        (1, 0, "0"),
        (1, 1, "1"),
        (2, 0, "-0"),
        (2, 1, "2"),
        (3, 0, "-0.0"),
        (3, 1, "3"),
        (4, 0, "=-1*0"),
        (4, 1, "4"),
        (5, 0, "=0/-5"),
        (5, 1, "5"),
    ];
    let t = table(&cells, &src(0, 0, 5, 1, true));
    let a = agg(&t, &chart(&["Score"], &["sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(0), json!(15)]]);
    let a = agg(&t, &chart(&[], &["count_distinct:Score"]));
    assert_eq!(a.rows, vec![vec![json!(1)]]);
}

#[test]
fn cells_read_as_negative_zero_still_group_and_count_with_zero() {
    // `table_from_cells` takes cells as listed, not only as the model writes them (which already
    // spells a negative zero `0`): a `-0` there is the number 0 too.
    let cell = |r: u32, c: u32, v: Value| -> egret_sheets::dto::SheetCell {
        serde_json::from_value(json!({ "r": r, "c": c, "i": null, "v": v, "f": null, "s": 0 }))
            .unwrap()
    };
    let n = |v: &str| json!({ "t": "n", "v": v });
    let cells = vec![
        cell(0, 0, json!({ "t": "s", "v": "Score" })),
        cell(0, 1, json!({ "t": "s", "v": "Amount" })),
        cell(1, 0, n("0")),
        cell(1, 1, n("1")),
        cell(2, 0, n("-0")),
        cell(2, 1, n("2")),
        cell(3, 0, n("-0.000")),
        cell(3, 1, n("3")),
    ];
    let t = table_from_cells(&cells, &src(0, 0, 3, 1, true));
    let a = agg(&t, &chart(&["Score"], &["sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(0), json!(6)]]);
    let a = agg(&t, &chart(&[], &["count_distinct:Score"]));
    assert_eq!(a.rows, vec![vec![json!(1)]]);
}

/// #1316: the average is the exact decimal sum over the count, not the f64 quotient: 0.3 / 3 is
/// 0.09999999999999999 in f64.
#[test]
fn an_average_of_decimals_does_not_show_f64_noise() {
    let cells = vec![
        (0, 0, "Amount"),
        (1, 0, "0.1"),
        (2, 0, "0.1"),
        (3, 0, "0.1"),
    ];
    let t = table(&cells, &src(0, 0, 3, 0, true));
    let a = agg(&t, &chart(&[], &["avg:Amount", "sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(0.1), json!(0.3)]]);
    // A quotient that does not end (1 / 3) is still the nearest double.
    let cells = vec![(0, 0, "Amount"), (1, 0, "1"), (2, 0, "0"), (3, 0, "0")];
    let t = table(&cells, &src(0, 0, 3, 0, true));
    let a = agg(&t, &chart(&[], &["avg:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(1.0 / 3.0)]]);
    // Negative sums keep their sign.
    let cells = vec![
        (0, 0, "Amount"),
        (1, 0, "-0.1"),
        (2, 0, "-0.1"),
        (3, 0, "-0.1"),
    ];
    let t = table(&cells, &src(0, 0, 3, 0, true));
    let a = agg(&t, &chart(&[], &["avg:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(-0.1)]]);
}

#[test]
fn sums_and_averages_of_decimals_are_exact() {
    // 0.1 + 0.2 in f64 is 0.30000000000000004, and a thousand 0.1s are 99.9999999999986.
    let mut cells = vec![(0, 0, "Amount"), (1, 0, "0.1"), (2, 0, "0.2")];
    let t = table(&cells, &src(0, 0, 2, 0, true));
    let a = agg(&t, &chart(&[], &["sum:Amount", "avg:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(0.3), json!(0.15)]]);
    let tenths: Vec<(u32, u32, &str)> = (1..=1000).map(|r| (r, 0, "0.1")).collect();
    cells = std::iter::once((0, 0, "Amount")).chain(tenths).collect();
    let t = table(&cells, &src(0, 0, 1000, 0, true));
    let a = agg(&t, &chart(&[], &["sum:Amount", "avg:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(100), json!(0.1)]]);
    // Negative values and mixed scales stay exact too.
    let cells = vec![
        (0, 0, "Amount"),
        (1, 0, "1.005"),
        (2, 0, "-0.3"),
        (3, 0, "7"),
    ];
    let t = table(&cells, &src(0, 0, 3, 0, true));
    let a = agg(&t, &chart(&[], &["sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(7.705)]]);
    let cells = vec![(0, 0, "Amount"), (1, 0, "-0.1"), (2, 0, "-0.2")];
    let t = table(&cells, &src(0, 0, 2, 0, true));
    let a = agg(&t, &chart(&[], &["sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(-0.3)]]);
}

#[test]
fn a_value_too_fine_for_an_exact_sum_still_sums() {
    // More decimals than the exact sum keeps: the f64 sum answers.
    let cells = vec![(0, 0, "Amount"), (1, 0, "1e-30"), (2, 0, "2")];
    let t = table(&cells, &src(0, 0, 2, 0, true));
    let a = agg(&t, &chart(&[], &["sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(2)]]);
    let big = vec![(0, 0, "Amount"), (1, 0, "1e300"), (2, 0, "1e300")];
    let t = table(&big, &src(0, 0, 2, 0, true));
    let a = agg(&t, &chart(&[], &["sum:Amount"]));
    assert_eq!(a.rows, vec![vec![json!(2e300)]]);
}
