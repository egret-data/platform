//! QA fixes on the data-tab compiler (R5 S2 B4): SQL size, row-dependent criteria, edge cases.

use egret_sheets_formula::{
    compile_tab, compile_tab_with_limits, CalcColumnDef, Column, ColumnSchema, CompiledTab,
    Dialect, NowContext, SqlType, TabInput, TabLimits,
};

fn schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Region", SqlType::Varchar),
        Column::new("__ord", SqlType::Bigint),
    ])
}

fn tab(defs: &[CalcColumnDef]) -> CompiledTab {
    let s = schema();
    compile_tab(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: "SELECT * FROM sales_src",
            schema: &s,
            calculated: defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    )
}

fn def(i: usize, formula: String) -> CalcColumnDef {
    CalcColumnDef {
        id: format!("c{i}"),
        name: format!("C{i}"),
        formula,
    }
}

/// `C0 = Revenue*2`, `Ck = SUMIFS(Sales[C(k-1)], Sales[Region], "East") + [@C(k-1)]`: every layer reads the
/// calculated column of the one below through a conditional aggregate.
fn chain(depth: usize) -> CompiledTab {
    let mut defs = vec![def(0, "=[@Revenue]*2".into())];
    for k in 1..=depth {
        defs.push(def(
            k,
            format!(
                "=SUMIFS(Sales[C{p}],Sales[Region],\"East\")+[@C{p}]",
                p = k - 1
            ),
        ));
    }
    tab(&defs)
}

#[test]
fn sql_size_grows_linearly_with_the_depth_of_a_calc_chain() {
    let (s4, s8) = (chain(4).sql.len(), chain(8).sql.len());
    assert!(s8 < 3 * s4, "depth 4 = {s4} bytes, depth 8 = {s8} bytes");
    let t = chain(16);
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let s16 = t.sql.len();
    eprintln!("sql bytes: depth4={s4} depth8={s8} depth16={s16}");
    assert!(s16 < 3 * s8, "depth 8 = {s8} bytes, depth 16 = {s16} bytes");
    assert!(s16 < 64 * 1024, "depth 16 = {s16} bytes");
}

#[test]
fn a_whole_tab_over_its_byte_budget_breaks_the_columns_that_do_not_fit_and_still_compiles() {
    let defs: Vec<CalcColumnDef> = (0..40)
        .map(|i| {
            def(
                i,
                "=ROUND([@Revenue]*2+[@Revenue]/3,2)+LEN([@Region])".into(),
            )
        })
        .collect();
    let s = schema();
    let t = compile_tab_with_limits(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: "SELECT * FROM sales_src",
            schema: &s,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
        TabLimits {
            tab_bytes: 20_000,
            ..TabLimits::default()
        },
    );
    assert!(!t.columns.is_empty(), "the first columns still compile");
    assert!(!t.broken.is_empty(), "later columns are broken");
    assert_eq!(t.columns.len() + t.broken.len(), 40);
    assert!(t.broken.iter().all(|b| b.error
        == egret_sheets_formula::FormulaError::TooLarge(
            egret_sheets_formula::errors::Limit::SqlBytes
        )));
    // Compiled columns come first: the budget is spent in column order.
    assert_eq!(t.columns[0].id, "c0");
    assert!(t.sql.len() < 40_000, "{}", t.sql.len());
    // Broken columns keep their aliases, with an error in every cell.
    for b in &t.broken {
        assert!(t.sql.contains(&format!("\"{}__e\"", b.id)));
    }
}

/// `C0 = Revenue`, `Ck = [@C(k-1)] + 1` for `k = 1..layers`: `layers` calc columns in as many layers.
fn layered(columns: usize) -> CompiledTab {
    let mut defs = vec![def(0, "=[@Revenue]".into())];
    for k in 1..columns {
        defs.push(def(k, format!("=[@C{}]+1", k - 1)));
    }
    tab(&defs)
}

#[test]
fn exactly_64_layers_compile_and_the_65th_is_broken() {
    let ok = layered(64);
    assert!(ok.broken.is_empty(), "{:?}", ok.broken);
    let over = layered(65);
    assert_eq!(over.broken.len(), 1, "{:?}", over.broken);
    assert_eq!(over.broken[0].id, "c64");
}

#[test]
fn a_blank_text_criterion_counts_empty_strings_and_nulls_in_the_sql() {
    let t = tab(&[def(0, "=COUNTIF(Sales[Region],\"\")".into())]);
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(t.sql.contains("= ''"), "{}", t.sql);
    let t = tab(&[def(0, "=COUNTIF(Sales[Region],\"<>\")".into())]);
    assert!(t.sql.contains("<> ''"), "{}", t.sql);
}

fn with_caps(formula: &str, rows: usize, pairs: u64) -> CompiledTab {
    let s = schema();
    let defs = [def(0, formula.into())];
    compile_tab_with_limits(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: "SELECT * FROM sales_src",
            schema: &s,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
        TabLimits {
            correlated_rows: rows,
            correlated_pairs: pairs,
            ..TabLimits::default()
        },
    )
}

#[test]
fn a_correlated_criterion_is_capped_on_source_rows_and_on_criteria_times_rows() {
    // Distinct criteria cross joined with the source; a criterion through a join is materialised first and
    // takes the same form.
    let distinct = with_caps("=COUNTIF(Sales[Revenue],\">\"&[@Revenue])", 7, 400);
    let joined = with_caps(
        "=COUNTIF(Sales[Region],\"<>\"&[@Region]&IF(COUNTIF(Sales[Region],\"zzz\")>0,\"x\",\"\"))",
        7,
        400,
    );
    for t in [&distinct, &joined] {
        assert!(t.broken.is_empty(), "{:?}", t.broken);
        // The flag, whole: source rows over the cap, or source rows x distinct criteria over the pair cap; `>`
        // on both (at the cap is allowed).
        let flag = "CASE WHEN (j1.\"a\" > 7 OR CAST(j1.\"a\" AS DOUBLE) * j2.\"a\" > 400E0) \
                    THEN '#VALUE!|too_many_rows|' END";
        assert!(t.sql.contains(flag), "{}", t.sql);
        // The gate that empties the cross join, whole: both terms, `<=` on both, the pair term over the
        // distinct criteria. Exactly one gate per conditional.
        let gates: Vec<&str> = t.sql.split(") s0 WHERE ").skip(1).collect();
        assert_eq!(gates.len(), 1, "{}", t.sql);
        // Ends at the pair term: `<=` the pair cap, then the cross join's own WHERE.
        let end = gates[0]
            .find(") d) <= 400E0) s WHERE ")
            .unwrap_or_else(|| panic!("pair term: {}", gates[0]));
        let gate = &gates[0][..end + ") d) <= 400E0".len()];
        assert!(gate.starts_with("(SELECT COUNT(*) FROM ("), "{gate}");
        let (rows, pairs) = gate
            .split_once(" s1) <= 7 AND CAST((SELECT COUNT(*) FROM (")
            .expect("rows term, then the pair term");
        assert!(!rows.contains(" <= "), "{gate}");
        assert!(
            pairs.contains(") s2) AS DOUBLE) * (SELECT COUNT(*) FROM (SELECT DISTINCT "),
            "source rows x distinct criteria: {gate}"
        );
    }
    assert!(!joined.sql.contains(") s0 WHERE NOT ("), "{}", joined.sql);
    assert!(
        joined.sql.contains(" IS NOT DISTINCT FROM t.\"__crit0v\""),
        "{}",
        joined.sql
    );
    // The default pair cap.
    let t = with_caps(
        "=COUNTIF(Sales[Revenue],\">\"&[@Revenue])",
        50_000,
        egret_sheets_formula::MAX_CORRELATED_PAIRS,
    );
    assert!(t.sql.contains("> 10000000E0)"), "{}", t.sql);
}

#[test]
fn an_error_cell_has_a_null_value_in_the_sql() {
    let t = tab(&[def(0, "=[@Revenue]*1e300".into())]);
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(
        t.sql.contains("CASE WHEN (CASE WHEN NOT IS_FINITE("),
        "{}",
        t.sql
    );
}

#[test]
fn a_criterion_that_is_not_a_bare_column_is_joined_on_as_a_materialised_column() {
    // A window (whole-column aggregate) and a join (another conditional) inside a row criterion, on the distinct
    // form and on the grouped (equality) form: the join compares the column, never the expression.
    for f in [
        "=COUNTIF(Sales[Revenue],\">\"&([@Revenue]+SUM(Sales[Revenue])*0))",
        "=COUNTIF(Sales[Revenue],[@Revenue]+SUM(Sales[Revenue])*0)",
        "=COUNTIF(Sales[Revenue],\">\"&([@Revenue]+COUNTIF(Sales[Region],\"zzz\")))",
    ] {
        let t = with_caps(f, 50_000, 10_000_000);
        assert!(t.broken.is_empty(), "{:?}", t.broken);
        assert!(t.sql.contains(" AS \"__crit0v\""), "{f}: {}", t.sql);
        // The distinct criteria are read over the materialised column, not over the bare layer.
        if f.contains("\">\"&") {
            assert!(
                t.sql
                    .contains("SELECT DISTINCT t.\"__crit0v\" AS \"__k0\" FROM (SELECT t.*, "),
                "{f}: {}",
                t.sql
            );
        }
        // Each comparison the joins make: the distinct form's `IS NOT DISTINCT FROM`, the grouped form's keys.
        let mut seen = 0;
        for marker in [" IS NOT DISTINCT FROM ", "\"__kt0\" = ", "\"__kn0\" = "] {
            for rhs in t.sql.split(marker).skip(1) {
                let rhs = [" AND ", " LEFT JOIN ", ") SELECT"]
                    .iter()
                    .filter_map(|m| rhs.find(m))
                    .min()
                    .map_or(rhs, |k| &rhs[..k]);
                assert!(!rhs.contains("OVER ("), "{f}: window in ON: {rhs}");
                assert!(rhs.contains("t.\"__crit0v\""), "{f}: not the column: {rhs}");
                seen += 1;
            }
        }
        assert!(seen > 0, "{f}: {}", t.sql);
    }
    // A bare `[@col]` stays a plain column.
    let t = with_caps("=COUNTIF(Sales[Region],[@Region])", 50_000, 10_000_000);
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(!t.sql.contains("__crit"), "{}", t.sql);
}

/// Two layers that each materialise a row criterion: the second layer reads the first through `t.*`.
fn two_layer_criteria() -> CompiledTab {
    tab(&[
        def(0, "=COUNTIF(Sales[Region],\"<>\"&[@Region])".into()),
        def(1, "=COUNTIF(Sales[C0],\">\"&[@C0])".into()),
    ])
}

/// The `__crit<n>v` names a piece of SQL defines.
fn crit_names(sql: &str) -> std::collections::BTreeSet<String> {
    sql.split("AS \"__crit")
        .skip(1)
        .map(|r| r.split('"').next().unwrap_or("").to_string())
        .collect()
}

#[test]
fn materialised_criteria_never_reuse_a_name_across_layers() {
    let t = two_layer_criteria();
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    let (l0, l1) = t.sql.split_once("\"__layer1\" AS (").expect("two layers");
    let (a, b) = (crit_names(l0), crit_names(l1));
    assert!(!a.is_empty() && !b.is_empty(), "{a:?} {b:?}");
    // Layer 1 reads layer 0 through `t.*`: a reused name would be a duplicate column there.
    assert!(a.is_disjoint(&b), "{a:?} and {b:?} overlap:\n{}", t.sql);
}
