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
    // Distinct criteria cross joined with the source; a criterion through a join, correlated per row.
    let distinct = with_caps("=COUNTIF(Sales[Revenue],\">\"&[@Revenue])", 7, 400);
    let joined = with_caps(
        "=COUNTIF(Sales[Region],\"<>\"&[@Region]&IF(COUNTIF(Sales[Region],\"zzz\")>0,\"x\",\"\"))",
        7,
        400,
    );
    for t in [&distinct, &joined] {
        assert!(t.broken.is_empty(), "{:?}", t.broken);
        assert!(t.sql.contains("too_many_rows"), "{}", t.sql);
        assert!(t.sql.contains(" > 7 OR CAST("), "{}", t.sql);
        assert!(t.sql.contains(" > 400E0)"), "{}", t.sql);
    }
    // The cross join itself is empty past either cap.
    assert!(distinct.sql.contains(" <= 7 AND CAST("), "{}", distinct.sql);
    assert!(
        distinct.sql.contains(" <= 400E0) s WHERE"),
        "{}",
        distinct.sql
    );
    assert!(!joined.sql.contains("SELECT DISTINCT"), "{}", joined.sql);
    assert!(joined.sql.contains(") s0 WHERE NOT ("), "{}", joined.sql);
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
