//! G4 T2: the Rust cross-tab layout reproduces every shared pivot fixture
//! (`tests/fixtures/pivot`, made by the browser's `buildPivot`), and its edge cases.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use chrono::DateTime;
use egret_sheets::dto::{Cell, VizColumn, VizRunResponse};
use egret_sheets::viz::layout::{
    compare_labels, layout, LaidCell, LayoutError, LayoutInput, PivotLayout, PivotPart,
    MAX_PIVOT_CELLS,
};
use egret_sheets::viz::{SheetViz, VizParams, VizSource, VizSpec};
use serde_json::{json, Value};

const MIN_FIXTURES: usize = 20;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pivot")
}

fn fixtures() -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = std::fs::read_dir(fixture_dir())
        .expect("fixture dir")
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "json").then(|| {
                let text = std::fs::read_to_string(&p).unwrap();
                (
                    p.file_name().unwrap().to_string_lossy().into_owned(),
                    serde_json::from_str(&text).unwrap(),
                )
            })
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
        .unwrap_or_default()
}

/// The fixture's `PivotInput` as the doc a sheet pivot stores (`pivot.*` settings, Explore spec)
/// and the run result the server holds.
fn to_plan(input: &Value, units: &[(&str, &str)]) -> (SheetViz, VizRunResponse) {
    let rows = strs(&input["rowDims"]);
    let cols = strs(&input["colDims"]);
    let metrics = strs(&input["metrics"]);
    let mut settings = serde_json::Map::new();
    settings.insert("pivot.rows".into(), json!(rows));
    settings.insert("pivot.cols".into(), json!(cols));
    settings.insert("pivot.metrics".into(), json!(metrics));
    for (from, to) in [
        ("showRowTotals", "pivot.showRowTotals"),
        ("showColTotals", "pivot.showColTotals"),
        ("condense", "pivot.condense"),
        ("sortDims", "pivot.sort"),
        ("dimTotals", "pivot.dimTotals"),
        ("showValuesAs", "pivot.showValuesAs"),
    ] {
        if let Some(v) = input.get(from) {
            settings.insert(to.into(), v.clone());
        }
    }
    if let Some(titles) = input.get("metricTitles").and_then(Value::as_object) {
        let cs: serde_json::Map<String, Value> = titles
            .iter()
            .map(|(m, t)| (m.clone(), json!({ "column_title": t })))
            .collect();
        settings.insert("column_settings".into(), Value::Object(cs));
    }
    let viz = SheetViz {
        source: VizSource {
            tab: Some("t1".into()),
            ..VizSource::default()
        },
        viz_type: "pivot_table".into(),
        params: VizParams {
            version: 2,
            spec: VizSpec {
                metrics: metrics.clone(),
                dimensions: rows.iter().chain(&cols).cloned().collect(),
                rollup_groups: vec![rows, cols],
                temporal_units: units
                    .iter()
                    .map(|(d, u)| (d.to_string(), u.to_string()))
                    .collect(),
                ..VizSpec::default()
            },
            settings: Value::Object(settings),
        },
        filters: vec![],
    };
    let result = VizRunResponse {
        columns: strs(&input["columns"])
            .into_iter()
            .map(|name| VizColumn {
                name,
                ty: "varchar".into(),
            })
            .collect(),
        rows: input["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_array().unwrap().clone())
            .collect(),
        truncated: false,
        warnings: vec![],
        masked_fields: vec![],
        data_as_of: DateTime::UNIX_EPOCH,
    };
    (viz, result)
}

fn run(input: &Value, units: &[(&str, &str)], max: u64) -> Result<PivotLayout, LayoutError> {
    let (viz, result) = to_plan(input, units);
    let collapsed: BTreeSet<String> = strs(&input["collapsed"]).into_iter().collect();
    let is_collapsed = |p: &[Value]| collapsed.contains(&serde_json::to_string(p).unwrap());
    layout(
        &LayoutInput {
            viz: &viz,
            result: &result,
            collapsed: &is_collapsed,
        },
        max,
    )
}

/// What a fixture's cell must hold.
#[derive(Debug, Clone, PartialEq)]
enum Want {
    /// A label from the data (`raw`): null, text, number or boolean.
    Raw(Value),
    /// Prose: "Total", "Totals for …", "Grand totals", a field or metric name.
    Text(String),
    /// A value cell: a number (compared as f64), a decimal string (exactly), or other text.
    Value(Value),
}

fn got_matches(want: &Want, got: &Cell) -> bool {
    match (want, got) {
        (Want::Raw(Value::Null), Cell::Null) => true,
        (Want::Raw(Value::String(s)), Cell::S { v }) | (Want::Text(s), Cell::S { v }) => s == v,
        (Want::Raw(Value::Bool(b)), Cell::B { v }) => b == v,
        (Want::Raw(Value::Number(n)) | Want::Value(Value::Number(n)), Cell::N { v }) => v
            .parse::<f64>()
            .ok()
            .zip(n.as_f64())
            .is_some_and(|(a, b)| same_f64(a, b)),
        (Want::Value(Value::String(s)), Cell::N { v }) => s == v,
        (Want::Value(Value::String(s)), Cell::S { v }) => s == v,
        (Want::Value(Value::Bool(b)), Cell::B { v }) => b == v,
        _ => false,
    }
}

/// serde_json's default float parser can miss the nearest double by an ulp, so a fixture's
/// `0.22727272727272727` reads back one ulp off; the layout's own text is parsed exactly.
fn same_f64(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= 2.0 * f64::EPSILON * a.abs().max(b.abs())
}

struct Expected {
    rows: u32,
    cols: u32,
    header_rows: u32,
    label_cols: u32,
    cells: HashMap<(u32, u32), Want>,
    toggles: Vec<(u32, u32, bool)>,
}

/// The fixture's `Pivot` (spans, header cells, body rows) placed on the grid the module
/// documents: labels in the first cell of their span, the last header row naming the row fields.
fn expected(output: &Value, input: &Value) -> Expected {
    let no_fields = strs(&input["rowDims"]).is_empty() && strs(&input["colDims"]).is_empty();
    if no_fields || strs(&input["metrics"]).is_empty() {
        return Expected {
            rows: 0,
            cols: 0,
            header_rows: 0,
            label_cols: 0,
            cells: HashMap::new(),
            toggles: vec![],
        };
    }
    let titles = input.get("metricTitles").cloned().unwrap_or(json!({}));
    let dims = strs(&output["rowDimNames"]);
    let top = output["topHeader"].as_array().unwrap();
    let leaves = output["colLeaves"].as_array().unwrap();
    let body = output["bodyRows"].as_array().unwrap();
    let h = top.len() as u32;
    let l = dims.len().max(1) as u32;
    let mut cells = HashMap::new();
    for (li, level) in top.iter().enumerate() {
        let mut c = l;
        for cell in level.as_array().unwrap() {
            let want = if let Some(m) = cell.get("metric").and_then(Value::as_str) {
                Want::Text(
                    titles
                        .get(m)
                        .and_then(Value::as_str)
                        .unwrap_or(m)
                        .to_string(),
                )
            } else if cell.get("dim").is_some() {
                Want::Raw(cell["raw"].clone())
            } else {
                Want::Text(cell["label"].as_str().unwrap().to_string())
            };
            cells.insert((li as u32, c), want);
            c += cell["colSpan"].as_u64().unwrap() as u32;
        }
    }
    for (i, d) in dims.iter().enumerate() {
        cells.insert((h - 1, i as u32), Want::Text(d.clone()));
    }
    let mut toggles = vec![];
    for (bi, br) in body.iter().enumerate() {
        let r = h + bi as u32;
        for hc in br["headerCells"].as_array().unwrap() {
            let c = hc["depth"].as_u64().unwrap() as u32;
            let want = match hc.get("raw") {
                Some(raw) => Want::Raw(raw.clone()),
                None => Want::Text(hc["label"].as_str().unwrap().to_string()),
            };
            cells.insert((r, c), want);
            if hc.get("collapsible") == Some(&json!(true)) {
                toggles.push((r, c, hc["collapsed"] == json!(true)));
            }
        }
        for (vi, v) in br["values"].as_array().unwrap().iter().enumerate() {
            if !v.is_null() {
                cells.insert((r, l + vi as u32), Want::Value(v.clone()));
            }
        }
    }
    Expected {
        rows: h + body.len() as u32,
        cols: l + leaves.len() as u32,
        header_rows: h,
        label_cols: l,
        cells,
        toggles,
    }
}

fn check(name: &str, got: &PivotLayout, want: &Expected) -> Vec<String> {
    let mut errs = vec![];
    let dims = (got.rows, got.cols, got.header_rows, got.label_cols);
    let wdims = (want.rows, want.cols, want.header_rows, want.label_cols);
    if dims != wdims {
        errs.push(format!(
            "{name}: (rows, cols, header_rows, label_cols) {dims:?}, want {wdims:?}"
        ));
    }
    let by_pos: HashMap<(u32, u32), &LaidCell> =
        got.cells.iter().map(|c| ((c.r, c.c), c)).collect();
    if by_pos.len() != got.cells.len() {
        errs.push(format!("{name}: two cells at one address"));
    }
    for (pos, w) in &want.cells {
        match by_pos.get(pos) {
            Some(c) if got_matches(w, &c.v) => {}
            Some(c) => errs.push(format!("{name}: {pos:?} is {:?}, want {w:?}", c.v)),
            None => errs.push(format!("{name}: {pos:?} is empty, want {w:?}")),
        }
    }
    for pos in by_pos.keys() {
        if !want.cells.contains_key(pos) {
            errs.push(format!(
                "{name}: {pos:?} holds {:?}, want empty",
                by_pos[pos].v
            ));
        }
    }
    let toggles: Vec<(u32, u32, bool)> = got
        .toggles
        .iter()
        .map(|t| (t.r, t.c, t.collapsed))
        .collect();
    if toggles != want.toggles {
        errs.push(format!(
            "{name}: toggles {toggles:?}, want {:?}",
            want.toggles
        ));
    }
    errs
}

#[test]
fn pivot_layout_reproduces_every_fixture() {
    let all = fixtures();
    assert!(all.len() >= MIN_FIXTURES, "only {} fixtures", all.len());
    let mut errs = vec![];
    for (name, f) in &all {
        match run(&f["input"], &[], MAX_PIVOT_CELLS) {
            Ok(got) => errs.extend(check(name, &got, &expected(&f["output"], &f["input"]))),
            Err(e) => errs.push(format!("{name}: {e:?}")),
        }
    }
    assert!(
        errs.is_empty(),
        "{} mismatches:\n{}",
        errs.len(),
        errs.join("\n")
    );
}

fn fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture_dir().join(format!("{name}.json"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn pivot_layout_label_order_matches_each_fixture_level() {
    // The same order, read straight from the fixtures' leaf rows, through the comparison alone.
    for name in [
        "accented_and_vietnamese_labels",
        "numeric_looking_text",
        "numeric_edge_text",
        "accents_and_case",
        "null_and_blank_labels",
    ] {
        let f = fixture(name);
        let raws: Vec<Value> = f["output"]["bodyRows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["kind"] == "leaf")
            .map(|b| b["headerCells"][0]["raw"].clone())
            .collect();
        let mut sorted = raws.clone();
        sorted.reverse();
        sorted.sort_by(compare_labels);
        assert_eq!(sorted, raws, "{name}");
    }
}

fn parts(got: &PivotLayout) -> HashMap<(u32, u32), (PivotPart, Option<String>)> {
    got.cells
        .iter()
        .map(|c| ((c.r, c.c), (c.part, c.metric.clone())))
        .collect()
}

#[test]
fn pivot_layout_marks_each_part() {
    // r2_c1_m1: header rows 0; East/Sweden… with subtotals, a Total column and grand totals.
    let got = run(&fixture("r2_c1_m1")["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let p = parts(&got);
    let (h, l) = (got.header_rows, got.label_cols);
    assert_eq!(p[&(0, l)].0, PivotPart::Header);
    assert_eq!(p[&(h - 1, 0)].0, PivotPart::Header);
    assert_eq!(p[&(h, 0)].0, PivotPart::RowLabels);
    assert_eq!(p[&(h, 1)].0, PivotPart::RowLabels);
    assert_eq!(p[&(h, l)], (PivotPart::Values, Some("revenue".into())));
    let last = got.rows - 1;
    assert_eq!(p[&(last, 0)].0, PivotPart::GrandTotal);
    assert_eq!(
        p[&(last, l)],
        (PivotPart::GrandTotal, Some("revenue".into()))
    );
    assert_eq!(
        p[&(h, got.cols - 1)].0,
        PivotPart::GrandTotal,
        "the Total column"
    );
    let sub = got
        .cells
        .iter()
        .find(|c| matches!(&c.v, Cell::S { v } if v.starts_with("Totals for ")))
        .unwrap();
    assert_eq!(sub.part, PivotPart::Subtotal);
    assert_eq!(p[&(sub.r, l)].0, PivotPart::Subtotal);
    assert!(got.cells.iter().all(|c| c.f.is_none()));
}

#[test]
fn pivot_layout_paths_for_leaf_subtotal_grand_label_and_header() {
    let got = run(&fixture("r2_c1_m1")["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let (h, l) = (got.header_rows, got.label_cols);
    let leaf_label = got.cells.iter().find(|c| (c.r, c.c) == (h, 0)).unwrap();
    let Cell::S { v: region } = &leaf_label.v else {
        panic!("{leaf_label:?}")
    };
    let Cell::S { v: country } = &got.cells.iter().find(|c| (c.r, c.c) == (h, 1)).unwrap().v else {
        panic!()
    };
    let Cell::S { v: seg } = &got.cells.iter().find(|c| (c.r, c.c) == (0, l)).unwrap().v else {
        panic!()
    };
    let leaf = got.paths(h, l).unwrap();
    assert_eq!(
        leaf,
        BTreeMap::from([
            ("region".into(), json!(region)),
            ("country".into(), json!(country)),
            ("seg".into(), json!(seg))
        ])
    );
    let sub = got
        .cells
        .iter()
        .find(|c| c.part == PivotPart::Subtotal && c.c == 0)
        .unwrap();
    let total_col = got.cols - 1;
    let sub_total = got.paths(sub.r, total_col).unwrap();
    assert_eq!(sub_total.keys().collect::<Vec<_>>(), vec!["region"]);
    assert_eq!(got.paths(got.rows - 1, total_col).unwrap(), BTreeMap::new());
    assert_eq!(got.paths(h, 0), None, "a label");
    assert_eq!(got.paths(0, l), None, "a header");
    assert_eq!(got.paths(got.rows, l), None, "below the pivot");
    assert_eq!(got.paths(h, got.cols), None, "right of the pivot");
}

#[test]
fn pivot_layout_collapse_toggles_carry_their_path() {
    let got = run(&fixture("collapsed_one")["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let north = got.toggles.iter().find(|t| t.collapsed).unwrap();
    assert_eq!(north.path, vec![json!("North")]);
    assert!(got.toggles.iter().any(|t| !t.collapsed));
}

/// `n` row groups × `k` column groups, one metric, no totals: rows `1 + n`, cols `1 + k`.
fn grid_input(n: usize, k: usize, cells: usize) -> Value {
    let mut rows = vec![];
    for i in 0..cells {
        rows.push(json!([
            format!("r{}", i % n),
            format!("c{}", (i * 7) % k),
            1,
            0,
            0
        ]));
    }
    json!({
        "columns": ["row", "col", "n", "__grp_0", "__grp_1"],
        "rows": rows, "rowDims": ["row"], "colDims": ["col"], "metrics": ["n"],
        "showRowTotals": false, "showColTotals": false, "condense": false, "collapsed": [],
    })
}

#[test]
fn pivot_layout_the_cap_counts_the_dense_grid() {
    let input = grid_input(5_000, 500, 10_000);
    let started = Instant::now();
    let err = run(&input, &[], MAX_PIVOT_CELLS).unwrap_err();
    let refused = started.elapsed();
    assert_eq!(
        err,
        LayoutError::TooManyCells {
            rows: 5_001,
            cols: 501
        }
    );
    // Refused before the grid is laid out: far cheaper than laying out the same input, on the same
    // machine at the same moment.
    let started = Instant::now();
    run(&input, &[], u64::MAX).expect("no cap");
    let laid_out = started.elapsed();
    eprintln!("refused in {refused:?}, laid out in {laid_out:?}");
    assert!(refused * 5 < laid_out, "{refused:?} of {laid_out:?}");
}

#[test]
fn pivot_layout_exactly_the_cap_passes() {
    // 1 + 99 rows × 1 + 499 cols = 50,000 cells; one more column group is 100 × 501 = 50,100.
    let ok = run(&grid_input(99, 499, 99 * 499), &[], MAX_PIVOT_CELLS).unwrap();
    assert_eq!(u64::from(ok.rows) * u64::from(ok.cols), 50_000);
    // The same grid against a cap one below.
    assert_eq!(
        run(&grid_input(99, 499, 99 * 499), &[], 49_999).unwrap_err(),
        LayoutError::TooManyCells {
            rows: 100,
            cols: 500
        }
    );
}

#[test]
fn pivot_layout_counts_headers_in_the_cap() {
    // 2 metrics: a metric header row is added, so 1 + 2 header rows… 10 groups × 2 metrics.
    let f = fixture("r1_c1_m3");
    let got = run(&f["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let total = u64::from(got.rows) * u64::from(got.cols);
    assert!(run(&f["input"], &[], total).is_ok());
    assert_eq!(
        run(&f["input"], &[], total - 1).unwrap_err(),
        LayoutError::TooManyCells {
            rows: got.rows.into(),
            cols: got.cols.into()
        }
    );
}

#[test]
fn pivot_layout_a_truncated_result_is_refused() {
    let f = fixture("r1_c1_m1");
    let (viz, mut result) = to_plan(&f["input"], &[]);
    result.truncated = true;
    let input = LayoutInput {
        viz: &viz,
        result: &result,
        collapsed: &|_| false,
    };
    assert_eq!(
        layout(&input, MAX_PIVOT_CELLS).unwrap_err(),
        LayoutError::Truncated
    );
}

#[test]
fn pivot_layout_without_markers_is_refused() {
    let input = json!({
        "columns": ["region", "revenue"], "rows": [["North", 1], ["South", 2]],
        "rowDims": ["region"], "colDims": [], "metrics": ["revenue"],
        "showRowTotals": true, "showColTotals": true, "condense": false, "collapsed": [],
    });
    assert!(matches!(
        run(&input, &[], MAX_PIVOT_CELLS),
        Err(LayoutError::MissingGroups(_))
    ));
}

#[test]
fn pivot_layout_no_metric_or_no_field_is_empty() {
    let mut f = fixture("r1_c1_m1")["input"].clone();
    f["metrics"] = json!([]);
    let got = run(&f, &[], MAX_PIVOT_CELLS).unwrap();
    assert_eq!((got.rows, got.cols, got.cells.len()), (0, 0, 0));
    let got = run(&fixture("r0_c0_m1")["input"], &[], MAX_PIVOT_CELLS).unwrap();
    assert_eq!((got.rows, got.cols, got.cells.len()), (0, 0, 0));
}

#[test]
fn pivot_layout_keeps_exact_decimal_text() {
    let f = fixture("decimals_beyond_15_digits");
    let got = run(&f["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let decimals: Vec<&str> = got
        .cells
        .iter()
        .filter_map(|c| match &c.v {
            Cell::N { v } if v.len() > 17 => Some(v.as_str()),
            _ => None,
        })
        .collect();
    let want: Vec<&str> = f["output"]["bodyRows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["values"][0].as_str())
        .collect();
    assert!(!want.is_empty());
    assert_eq!(decimals, want);
}

#[test]
fn pivot_layout_date_labels_are_date_cells_with_todays_text() {
    let f = fixture("dates_by_month");
    let got = run(&f["input"], &[("month", "month")], MAX_PIVOT_CELLS).unwrap();
    let h = got.header_rows;
    let first = got.cells.iter().find(|c| (c.r, c.c) == (h, 0)).unwrap();
    let want = f["output"]["bodyRows"][0]["headerCells"][0]["label"]
        .as_str()
        .unwrap();
    assert_eq!(
        first.v,
        Cell::D {
            v: want.to_string()
        }
    );
    let q = fixture("dates_by_quarter");
    let got = run(&q["input"], &[("quarter", "quarter")], MAX_PIVOT_CELLS).unwrap();
    let want = q["output"]["topHeader"][0][0]["label"].as_str().unwrap();
    let head = got
        .cells
        .iter()
        .find(|c| (c.r, c.c) == (0, got.label_cols))
        .unwrap();
    assert_eq!(
        head.v,
        Cell::D {
            v: want.to_string()
        }
    );
    // Without a temporal unit the same text is plain text.
    let got = run(&f["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let first = got.cells.iter().find(|c| (c.r, c.c) == (h, 0)).unwrap();
    assert_eq!(first.v, Cell::S { v: want_month(&f) });
}

fn want_month(f: &Value) -> String {
    f["output"]["bodyRows"][0]["headerCells"][0]["label"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn pivot_layout_group_label_sits_in_the_first_cell_of_its_span() {
    let f = fixture("r2_c3_m3");
    let got = run(&f["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let h = got.header_rows;
    let at = |r: u32, c: u32| {
        got.cells
            .iter()
            .find(|x| (x.r, x.c) == (r, c))
            .map(|x| x.v.clone())
    };
    // The first outer group that spans more than one row.
    let (start, span) = f["output"]["bodyRows"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .find_map(|(i, b)| {
            let hc = b["headerCells"]
                .as_array()?
                .iter()
                .find(|c| c["depth"] == 0)?;
            let span = hc["rowSpan"].as_u64()? as u32;
            (span > 1).then_some((i as u32, span))
        })
        .expect("a spanning group");
    assert!(at(h + start, 0).is_some(), "the group label");
    for r in 1..span {
        assert!(at(h + start + r, 0).is_none(), "rest of the span is empty");
    }
    assert!(at(0, got.label_cols).is_some());
    assert!(
        at(0, got.label_cols + 1).is_none(),
        "a 3-metric column span leaves its tail empty"
    );
}

#[test]
fn pivot_layout_labels_nan_bool_and_formula_like_text() {
    let input = json!({
        "columns": ["k", "n", "__grp_0"],
        "rows": [[true, "NaN", 0], [false, 2, 0], ["=1+1", 3, 0], ["'x", 4, 0], [null, 9, 1]],
        "rowDims": ["k"], "colDims": [], "metrics": ["n"],
        "showRowTotals": true, "showColTotals": true, "condense": false, "collapsed": [],
    });
    let got = run(&input, &[], MAX_PIVOT_CELLS).unwrap();
    let h = got.header_rows;
    let col0: Vec<Cell> = (h..got.rows)
        .map(|r| {
            got.cells
                .iter()
                .find(|c| (c.r, c.c) == (r, 0))
                .unwrap()
                .v
                .clone()
        })
        .collect();
    assert_eq!(
        col0,
        vec![
            Cell::S { v: "'x".into() },
            Cell::S { v: "=1+1".into() },
            Cell::B { v: false },
            Cell::B { v: true },
            Cell::S {
                v: "Grand totals".into()
            },
        ]
    );
    // "NaN" is not a number: it stays text.
    let nan = got.cells.iter().find(|c| (c.r, c.c) == (h + 3, 1)).unwrap();
    assert_eq!(nan.v, Cell::S { v: "NaN".into() });
}

#[test]
fn pivot_layout_four_rows_three_cols_ten_metrics() {
    let metrics: Vec<String> = (0..10).map(|i| format!("m{i}")).collect();
    let mut cols: Vec<Value> = ["a", "b", "c", "d", "x", "y", "z"]
        .iter()
        .map(|s| json!(s))
        .collect();
    cols.extend(metrics.iter().map(|m| json!(m)));
    cols.extend((0..7).map(|k| json!(format!("__grp_{k}"))));
    let mut rows = vec![];
    for i in 0..4 {
        let mut r: Vec<Value> = ["a", "b", "c", "d", "x", "y", "z"]
            .iter()
            .map(|d| json!(format!("{d}{}", i % 2)))
            .collect();
        r.extend((0..10).map(|m| json!(m + i)));
        r.extend((0..7).map(|_| json!(0)));
        rows.push(Value::Array(r));
    }
    let input = json!({
        "columns": cols, "rows": rows, "rowDims": ["a", "b", "c", "d"], "colDims": ["x", "y", "z"],
        "metrics": metrics, "showRowTotals": false, "showColTotals": false, "condense": false, "collapsed": [],
    });
    let got = run(&input, &[], MAX_PIVOT_CELLS).unwrap();
    // 3 column levels + metric row; 2 leaf rows; 4 label cols + 2 column paths × 10 metrics.
    assert_eq!(
        (got.header_rows, got.rows, got.label_cols, got.cols),
        (4, 6, 4, 24)
    );
}

#[test]
fn pivot_layout_swapped_percentages_differ() {
    // pct_row and pct_col give different numbers on r1_c1: a guard for the mutation that swaps them.
    let row = run(&fixture("pct_row")["input"], &[], MAX_PIVOT_CELLS).unwrap();
    let col = run(&fixture("pct_col")["input"], &[], MAX_PIVOT_CELLS).unwrap();
    assert_ne!(row.cells, col.cells);
}

/// `part_at` also says what a blank belongs to; where there is a cell it must agree with it.
#[test]
fn the_part_of_every_cell_is_known() {
    for (name, f) in fixtures() {
        let (viz, result) = to_plan(&f["input"], &[]);
        let input = LayoutInput {
            viz: &viz,
            result: &result,
            collapsed: &|_| false,
        };
        let Ok(l) = layout(&input, MAX_PIVOT_CELLS) else {
            continue;
        };
        for c in &l.cells {
            let at = l.part_at(c.r, c.c);
            assert_eq!(at.part, c.part, "{name} ({}, {})", c.r, c.c);
            if c.part != PivotPart::Header {
                assert_eq!(at.metric, c.metric.as_deref(), "{name} ({}, {})", c.r, c.c);
            }
        }
        let body =
            (l.header_rows..l.rows).flat_map(|r| (l.label_cols..l.cols).map(move |c| (r, c)));
        for (r, c) in body {
            let at = l.part_at(r, c);
            assert!(
                at.metric.is_some() && at.part != PivotPart::Header,
                "{name} ({r}, {c})"
            );
        }
    }
}

/// Two row fields, the outer one a date grouped by `unit`, and a date as the column field.
fn periods(unit: &str, day: &str) -> PivotLayout {
    let input = json!({
        "columns": ["d", "region", "m", "sum:v", "__grp_0", "__grp_1", "__grp_2"],
        "rows": [
            [day, "North", day, 1, 0, 0, 0],
            [day, null, day, 1, 0, 1, 0],
            [null, null, day, 1, 1, 1, 0],
        ],
        "rowDims": ["d", "region"], "colDims": ["m"], "metrics": ["sum:v"],
        "dimTotals": {"d": true}, "showRowTotals": false, "showColTotals": true,
    });
    run(&input, &[("d", unit), ("m", unit)], MAX_PIVOT_CELLS).unwrap()
}

/// A date bucket is a date in its cell, and reads as the period it stands for, as in Explore.
#[test]
fn pivot_layout_date_buckets_read_as_their_period() {
    for (unit, day, want) in [
        ("year", "2026-01-01", "2026"),
        ("quarter", "2026-07-01", "Q3 2026"),
        ("quarter", "2026-03-31", "Q1 2026"),
        ("month", "2026-01-01", "January 2026"),
        ("week", "2026-01-05", "January 5, 2026"),
        ("day", "2026-03-09", "March 9, 2026"),
    ] {
        let got = periods(unit, day);
        let at = |r: u32, c: u32| got.cells.iter().find(|x| (x.r, x.c) == (r, c)).unwrap();
        for cell in [at(0, got.label_cols), at(got.header_rows, 0)] {
            assert_eq!(cell.v, Cell::D { v: day.into() }, "{unit}");
            assert_eq!(cell.f.as_deref(), Some(want), "{unit}");
        }
        let total = format!("Totals for {want}");
        assert!(
            got.cells
                .iter()
                .any(|x| x.v == Cell::S { v: total.clone() }),
            "{unit}: {total}"
        );
    }
}

#[test]
fn pivot_layout_a_field_with_a_title_is_headed_by_it() {
    let input = json!({
        "columns": ["c_1", "sum:v", "__grp_0"], "rows": [["North", 1, 0]],
        "rowDims": ["c_1"], "colDims": [], "metrics": ["sum:v"],
        "metricTitles": {"c_1": "Sales region"},
    });
    let got = run(&input, &[], MAX_PIVOT_CELLS).unwrap();
    let head = got.cells.iter().find(|x| (x.r, x.c) == (0, 0)).unwrap();
    assert_eq!(
        head.v,
        Cell::S {
            v: "Sales region".into()
        }
    );
    // A title of a row field does not make a metric row where there is none.
    assert_eq!(got.header_rows, 1);
}
