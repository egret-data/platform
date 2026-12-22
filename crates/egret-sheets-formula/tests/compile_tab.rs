//! Data-tab compiler: golden SQL shapes, the calculated-column DAG, broken columns (spec §4.3).

use egret_sheets_formula::errors::{FormulaError, Reason};
use egret_sheets_formula::{
    compile_tab, compile_tab_with_limits, CalcColumnDef, Column, ColumnSchema, CompiledTab,
    Dialect, LookupTabInput, NowContext, SqlParam, SqlType, TabInput, TabLimits,
};

fn source_schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Cost", SqlType::Double),
        Column::new("Region", SqlType::Varchar),
        Column::new("Qty", SqlType::Bigint),
        Column::new("Threshold", SqlType::Varchar),
    ])
}

fn prices_schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Key", SqlType::Varchar),
        Column::new("Price", SqlType::Double),
    ])
}

fn calc(id: &str, name: &str, formula: &str) -> CalcColumnDef {
    CalcColumnDef {
        id: id.to_string(),
        name: name.to_string(),
        formula: formula.to_string(),
    }
}

fn compile_with(defs: &[CalcColumnDef], other_db: bool) -> CompiledTab {
    let schema = source_schema();
    let prices = prices_schema();
    let lookups = [LookupTabInput {
        name: "Prices",
        source_sql: "SELECT * FROM prices_src",
        schema: &prices,
        database: if other_db { "other" } else { "main" },
    }];
    let input = TabInput {
        tab_name: "Sales",
        database: "main",
        source_sql: "SELECT * FROM sales_src",
        schema: &schema,
        calculated: defs,
        lookups: &lookups,
        now: NowContext {
            local_now: "2026-12-22 10:00:00".to_string(),
        },
    };
    compile_tab(&input, Dialect::Trino)
}

fn compile(defs: &[CalcColumnDef]) -> CompiledTab {
    compile_with(defs, false)
}

fn one(formula: &str) -> CompiledTab {
    compile(&[calc("c1", "X", formula)])
}

fn placeholders(sql: &str) -> usize {
    let mut n = 0;
    let mut quoted = false;
    for c in sql.chars() {
        match c {
            '\'' => quoted = !quoted,
            '?' if !quoted => n += 1,
            _ => {}
        }
    }
    n
}

fn text(s: &str) -> SqlParam {
    SqlParam::Text(s.to_string())
}

#[track_caller]
fn assert_ok(t: &CompiledTab) {
    assert!(t.broken.is_empty(), "broken: {:?}", t.broken);
    assert_eq!(placeholders(&t.sql), t.params.len(), "{}", t.sql);
}

#[test]
fn a_no_calculated_columns_selects_the_source() {
    let t = compile(&[]);
    assert_eq!(t.sql, "SELECT t.* FROM (SELECT * FROM sales_src) t");
    assert!(t.columns.is_empty() && t.broken.is_empty() && t.params.is_empty());
}

#[test]
fn a_two_columns_with_a_dependency_are_two_layers() {
    let t = compile(&[
        calc("c1", "Margin", "=[@Revenue]-[@Cost]"),
        calc("c2", "Pct", "=[@Margin]/[@Revenue]"),
    ]);
    assert_ok(&t);
    assert_eq!(t.columns.len(), 2);
    assert_eq!(t.columns[0].v_alias, "c1__v");
    assert_eq!(t.columns[0].e_alias, "c1__e");
    assert_eq!(
        t.columns[1].deps,
        vec!["Margin".to_string(), "Revenue".to_string()]
    );
    // The second column reads the first one's alias, in the layer below.
    assert!(t.sql.contains("t.\"c1__v\""), "{}", t.sql);
    assert!(t.sql.contains("t.\"c1__e\""), "{}", t.sql);
    assert!(
        t.sql.contains("\"c1__v\"") && t.sql.contains("\"c2__v\"") && t.sql.contains("\"c2__e\""),
        "{}",
        t.sql
    );
    let inner = t.sql.find("AS \"c1__v\"").unwrap();
    let outer = t.sql.find("AS \"c2__v\"").unwrap();
    // One CTE per layer, the lower layer first; the upper one reads it by name.
    assert!(inner < outer, "lower layer is defined first: {}", t.sql);
    assert!(t.sql.contains("FROM \"__layer0\" t"), "{}", t.sql);
}

#[test]
fn a_independent_columns_share_one_layer() {
    let t = compile(&[
        calc("c1", "A", "=[@Revenue]+1"),
        calc("c2", "B", "=[@Cost]+1"),
    ]);
    assert_ok(&t);
    assert_eq!(t.sql.matches("FROM (").count(), 1, "{}", t.sql);
}

#[test]
fn b_whole_column_sum_is_a_window_aggregate() {
    let t = one("=[@Revenue]/SUM(Sales[Revenue])");
    assert_ok(&t);
    assert!(
        t.sql.contains("SUM(CAST(t.\"Revenue\" AS DOUBLE)) OVER ()"),
        "{}",
        t.sql
    );
    let t = one("=COUNT(Sales[Revenue])");
    assert_ok(&t);
    assert!(
        t.sql
            .contains("COUNT(CAST(t.\"Revenue\" AS DOUBLE)) OVER ()"),
        "{}",
        t.sql
    );
    let t = one("=COUNTA(Sales[Region])");
    assert_ok(&t);
    assert!(t.sql.contains("COUNT(t.\"Region\") OVER ()"), "{}", t.sql);
}

#[test]
fn b_average_of_an_empty_column_is_div_zero() {
    let t = one("=AVERAGE(Sales[Revenue])");
    assert_ok(&t);
    assert!(t.sql.contains("#DIV/0!|div_zero|"), "{}", t.sql);
}

#[test]
fn b_a_column_aggregate_may_read_an_earlier_calculated_column() {
    let t = compile(&[
        calc("c1", "Margin", "=[@Revenue]-[@Cost]"),
        calc("c2", "Total", "=SUM(Sales[Margin])"),
    ]);
    assert_ok(&t);
    assert!(t.sql.contains("OVER ()"), "{}", t.sql);
    assert!(t.sql.contains("t.\"c1__v\""), "{}", t.sql);
    // An error in the summed column makes the sum an error.
    assert!(t.sql.contains("MIN(t.\"c1__e\") OVER ()"), "{}", t.sql);
}

#[test]
fn c_sumifs_with_literal_criteria_is_one_left_joined_aggregate() {
    let t = one("=SUMIFS(Sales[Revenue],Sales[Region],\"East\")");
    assert_ok(&t);
    assert!(t.sql.contains("LEFT JOIN (SELECT "), "{}", t.sql);
    assert!(t.sql.contains(" ON TRUE"), "{}", t.sql);
    assert!(
        t.sql.contains("UPPER(s.\"Region\") = UPPER(?)"),
        "{}",
        t.sql
    );
    assert_eq!(t.params, vec![text("East")]);
    assert!(!t.sql.contains("East"), "literal must be bound: {}", t.sql);
}

#[test]
fn c_countif_with_an_operator_criterion() {
    let t = one("=COUNTIF(Sales[Revenue],\">10\")");
    assert_ok(&t);
    assert!(
        t.sql.contains("> DOUBLE '10'"),
        "numeric operand is a number, not text: {}",
        t.sql
    );
    assert!(t.sql.contains("COUNT(*)"), "{}", t.sql);
}

#[test]
fn c_two_criteria_are_anded() {
    let t = one("=SUMIFS(Sales[Revenue],Sales[Region],\"East\",Sales[Qty],\">=2\")");
    assert_ok(&t);
    assert!(t.sql.contains(" AND "), "{}", t.sql);
}

#[test]
fn d_row_dependent_operator_criterion_parses_the_operator_at_run_time() {
    let t = one("=SUMIFS(Sales[Revenue],Sales[Region],[@Threshold])");
    assert_ok(&t);
    assert!(
        t.sql.contains("SELECT DISTINCT"),
        "evaluated once per distinct criterion value: {}",
        t.sql
    );
    assert!(t.sql.contains("t.\"Threshold\""), "{}", t.sql);
    assert!(t.sql.contains("CASE"), "{}", t.sql);
    for op in ["'<='", "'>='", "'<>'", "'<'", "'>'", "'='"] {
        assert!(t.sql.contains(op), "operator {op} missing: {}", t.sql);
    }
    assert!(t.sql.contains("LIKE"), "wildcards use LIKE: {}", t.sql);
    assert!(t.sql.contains("ESCAPE"), "{}", t.sql);
    assert!(t.params.is_empty(), "no user text here: {:?}", t.params);
}

#[test]
fn d_a_numeric_row_criterion_is_plain_equality() {
    let t = one("=COUNTIF(Sales[Qty],[@Qty])");
    assert_ok(&t);
    assert!(!t.sql.contains("LIKE"), "{}", t.sql);
}

#[test]
fn e_xlookup_to_another_tab_takes_the_first_duplicate_by_ord() {
    let t = one("=XLOOKUP([@Region],Prices[Key],Prices[Price])");
    assert_ok(&t);
    assert!(
        t.sql.contains("ROW_NUMBER() OVER (PARTITION BY"),
        "{}",
        t.sql
    );
    assert!(t.sql.contains("ORDER BY l.\"__ord\""), "{}", t.sql);
    assert!(t.sql.contains("\"__rn\" = 1"), "{}", t.sql);
    assert!(t.sql.contains("LEFT JOIN (SELECT"), "{}", t.sql);
    assert!(t.sql.contains("#N/A|not_found|"), "{}", t.sql);
    assert_eq!(t.columns[0].ty, SqlType::Double);
}

#[test]
fn e_xlookup_with_if_not_found_has_no_na() {
    let t = one("=XLOOKUP([@Region],Prices[Key],Prices[Price],0)");
    assert_ok(&t);
    assert!(!t.sql.contains("#N/A"), "{}", t.sql);
}

#[test]
fn e_two_lookups_of_the_same_key_share_one_join() {
    let t = compile(&[
        calc("c1", "A", "=XLOOKUP([@Region],Prices[Key],Prices[Price])"),
        calc(
            "c2",
            "B",
            "=XLOOKUP([@Region],Prices[Key],Prices[Price],0)+1",
        ),
    ]);
    assert_ok(&t);
    assert_eq!(t.sql.matches("LEFT JOIN").count(), 1, "{}", t.sql);
}

#[test]
fn f_index_match_is_the_same_lookup() {
    let a = one("=INDEX(Prices[Price],MATCH([@Region],Prices[Key],0))");
    let b = one("=XLOOKUP([@Region],Prices[Key],Prices[Price])");
    assert_ok(&a);
    assert_eq!(a.sql, b.sql);
    assert_eq!(a.params, b.params);
}

#[test]
fn f_match_on_its_own_and_approximate_lookups_are_refused_in_plain_words() {
    for f in [
        "=MATCH([@Region],Prices[Key],0)",
        "=INDEX(Prices[Price],MATCH([@Region],Prices[Key],1))",
        "=XLOOKUP([@Region],Prices[Key],Prices[Price],0,-1)",
        "=VLOOKUP([@Region],Prices[Key],1,TRUE)",
        "=VLOOKUP([@Region],Prices[Key],1)",
        "=VLOOKUP([@Region],Prices[Key],2,FALSE)",
    ] {
        let t = one(f);
        assert_eq!(t.broken.len(), 1, "{f}");
        assert_eq!(t.broken[0].error.reason(), Reason::Unsupported, "{f}");
    }
}

#[test]
fn f_min_max_over_a_text_column_is_zero_not_an_empty_call() {
    for f in ["=MIN(Sales[Region])", "=MAX(Sales[Region])"] {
        let t = one(f);
        assert_ok(&t);
        assert!(
            !t.sql.contains("LEAST()") && !t.sql.contains("GREATEST()"),
            "{f}: {}",
            t.sql
        );
    }
}

#[test]
fn f_vlookup_exact_match_is_the_same_lookup_as_xlookup() {
    let want = one("=XLOOKUP([@Region],Prices[Key],Prices[Key])");
    assert_ok(&want);
    for f in [
        "=VLOOKUP([@Region],Prices[Key],1,FALSE)",
        "=VLOOKUP([@Region],Prices[Key],1,0)",
    ] {
        let t = one(f);
        assert_ok(&t);
        assert_eq!(t.sql, want.sql, "{f}");
        assert_eq!(t.params, want.params, "{f}");
    }
}

#[test]
fn f_vlookup_approximate_match_says_why_it_is_refused() {
    for f in [
        "=VLOOKUP([@Region],Prices[Key],1,TRUE)",
        "=VLOOKUP([@Region],Prices[Key],1)",
    ] {
        let t = one(f);
        assert_eq!(t.broken.len(), 1, "{f}");
        let msg = t.broken[0].error.to_string();
        assert!(msg.contains("exact"), "{f}: {msg}");
    }
}

#[test]
fn g_a_cycle_breaks_every_column_in_it() {
    let t = compile(&[
        calc("c1", "A", "=[@B]+1"),
        calc("c2", "B", "=[@A]+1"),
        calc("c3", "Fine", "=[@Revenue]+1"),
    ]);
    let ids: Vec<&str> = t.broken.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, vec!["c1", "c2"]);
    for b in &t.broken {
        assert!(matches!(b.error, FormulaError::Circular { .. }));
        assert!(
            b.error
                .to_string()
                .starts_with("This formula refers to itself through "),
            "{}",
            b.error
        );
    }
    assert!(b_text(&t.broken[0]).contains('A') && b_text(&t.broken[0]).contains('B'));
    assert_eq!(
        t.columns.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        vec!["c3"]
    );
    // The broken columns still exist in the SQL, every cell an error.
    assert!(
        t.sql.contains("\"c1__e\"") && t.sql.contains("\"c2__v\""),
        "{}",
        t.sql
    );
    assert_eq!(placeholders(&t.sql), t.params.len());
}

fn b_text(b: &egret_sheets_formula::BrokenColumn) -> String {
    b.error.to_string()
}

#[test]
fn g_a_self_reference_is_a_cycle() {
    let t = compile(&[calc("c1", "A", "=[@A]+1")]);
    assert_eq!(t.broken.len(), 1);
    assert!(matches!(t.broken[0].error, FormulaError::Circular { .. }));
}

#[test]
fn g_an_aggregate_over_the_column_itself_is_a_cycle() {
    let t = compile(&[calc("c1", "A", "=SUM(Sales[A])")]);
    assert_eq!(t.broken.len(), 1);
    assert!(matches!(t.broken[0].error, FormulaError::Circular { .. }));
}

#[test]
fn g_a_column_that_reads_a_cycle_inherits_its_error_instead_of_breaking() {
    let t = compile(&[
        calc("c1", "A", "=[@B]+1"),
        calc("c2", "B", "=[@A]+1"),
        calc("c3", "C", "=[@A]+1"),
    ]);
    assert_eq!(t.broken.len(), 2);
    assert_eq!(t.columns.len(), 1);
    assert!(t.sql.contains("t.\"c1__e\""), "{}", t.sql);
}

#[test]
fn g_a_very_long_chain_is_cut_not_overflowed() {
    let mut defs = vec![calc("c0", "N0", "=[@Revenue]+1")];
    for i in 1..5000 {
        defs.push(calc(
            &format!("c{i}"),
            &format!("N{i}"),
            &format!("=[@N{}]+1", i - 1),
        ));
    }
    let t = compile(&defs);
    assert_eq!(t.columns.len() + t.broken.len(), 5000);
    assert!(!t.columns.is_empty());
    assert!(!t.broken.is_empty());
    assert!(t
        .broken
        .iter()
        .all(|b| matches!(b.error, FormulaError::TooLarge(_))));
}

#[test]
fn g_a_long_cycle_does_not_overflow() {
    let n = 5000;
    let defs: Vec<CalcColumnDef> = (0..n)
        .map(|i| {
            calc(
                &format!("c{i}"),
                &format!("N{i}"),
                &format!("=[@N{}]+1", (i + 1) % n),
            )
        })
        .collect();
    let t = compile(&defs);
    assert_eq!(t.broken.len(), n);
}

#[test]
fn h_an_unknown_column_breaks_only_that_column() {
    let t = compile(&[
        calc("c1", "Bad", "=[@Nope]+1"),
        calc("c2", "Good", "=[@Revenue]+1"),
        calc("c3", "Reads", "=[@Bad]+1"),
    ]);
    assert_eq!(t.broken.len(), 1);
    assert_eq!(t.broken[0].id, "c1");
    assert_eq!(t.broken[0].error.reason(), Reason::UnknownColumn);
    assert_eq!(
        t.columns.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        vec!["c2", "c3"]
    );
    assert_eq!(placeholders(&t.sql), t.params.len());
}

#[test]
fn h_a_parse_error_breaks_only_that_column() {
    let t = compile(&[calc("c1", "Bad", "=SUM("), calc("c2", "Good", "=1")]);
    assert_eq!(t.broken.len(), 1);
    assert_eq!(t.columns.len(), 1);
}

#[test]
fn i_mixed_if_results_are_a_type_error() {
    let t = one("=IF([@Qty]>1,1,\"a\")");
    assert_eq!(t.broken.len(), 1);
    assert_eq!(
        t.broken[0].error.to_string(),
        "Both results of IF must be numbers, or both text"
    );
}

#[test]
fn j_a_lookup_on_another_database_is_refused() {
    let t = compile_with(
        &[calc(
            "c1",
            "X",
            "=XLOOKUP([@Region],Prices[Key],Prices[Price])",
        )],
        true,
    );
    assert_eq!(t.broken.len(), 1);
    assert_eq!(
        t.broken[0].error.to_string(),
        "Lookups work between data tabs on the same database"
    );
}

#[test]
fn k_today_and_now_use_the_session_time_not_the_database_clock() {
    let t = one("=TODAY()");
    assert_ok(&t);
    assert_eq!(t.params, vec![text("2026-12-22 10:00:00")]);
    let low = t.sql.to_lowercase();
    assert!(
        !low.contains("current_date")
            && !low.contains("now()")
            && !low.contains("current_timestamp")
    );
}

#[test]
fn l_a_hostile_tab_or_column_name_is_a_quoted_identifier() {
    let schema = ColumnSchema::new(vec![Column::new("a\"b; DROP", SqlType::Double)]);
    let defs = [calc("c1", "X", "=[@a\"b; DROP]+1")];
    let input = TabInput {
        tab_name: "T",
        database: "main",
        source_sql: "SELECT * FROM src",
        schema: &schema,
        calculated: &defs,
        lookups: &[],
        now: NowContext {
            local_now: "2026-12-22 10:00:00".to_string(),
        },
    };
    let t = compile_tab(&input, Dialect::Trino);
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(t.sql.contains("t.\"a\"\"b; DROP\""), "{}", t.sql);
}

#[test]
fn m_sort_and_filter_helpers_put_errors_after_values_and_before_blanks() {
    let t = one("=[@Revenue]/[@Cost]");
    let c = &t.columns[0];
    assert_eq!(c.is_error_sql(), "\"c1__e\" IS NOT NULL");
    assert_eq!(
        c.sort_key_sql(),
        "CASE WHEN \"c1__e\" IS NOT NULL THEN 1 WHEN \"c1__v\" IS NULL THEN 2 ELSE 0 END, \"c1__v\""
    );
}

#[test]
fn d_a_row_equality_criterion_is_one_grouped_join_not_a_correlated_subquery() {
    let t = one("=COUNTIF(Sales[Region],[@Region])");
    assert_ok(&t);
    assert!(t.sql.contains("GROUP BY"), "{}", t.sql);
    assert!(t.sql.contains("LEFT JOIN"), "{}", t.sql);
    assert!(
        t.sql.contains("__kt0"),
        "keyed on the cell value: {}",
        t.sql
    );
    // A number key never carries an operator: no per-distinct-value pass at all.
    let n = one("=COUNTIF(Sales[Qty],[@Qty])");
    assert_ok(&n);
    assert!(n.sql.contains("__kt0"), "{}", n.sql);
    assert!(!n.sql.contains("SELECT DISTINCT"), "{}", n.sql);
}

#[test]
fn d_an_operator_read_from_a_cell_is_refused_over_the_row_cap() {
    let formula = "=COUNTIF(Sales[Revenue],\">\"&[@Revenue])";
    let schema = source_schema();
    let defs = [calc("c1", "C1", formula)];
    let input = TabInput {
        tab_name: "Sales",
        database: "main",
        source_sql: "SELECT * FROM sales_src",
        schema: &schema,
        calculated: &defs,
        lookups: &[],
        now: NowContext {
            local_now: "2026-12-22 10:00:00".to_string(),
        },
    };
    let small = compile_tab_with_limits(
        &input,
        Dialect::Trino,
        TabLimits {
            correlated_rows: 3,
            ..TabLimits::default()
        },
    );
    assert_ok(&small);
    assert!(small.sql.contains("too_many_rows"), "{}", small.sql);
    assert!(small.sql.contains("<= 3"), "{}", small.sql);
}
