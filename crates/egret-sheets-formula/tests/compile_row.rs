//! Golden SQL + params for operators and row functions (spec §4.2).

use egret_sheets_formula::{
    compile_row, parse, Column, ColumnSchema, CompiledColumn, FormulaError, NowContext,
    ParseContext, SqlParam, SqlType,
};

fn schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Cost", SqlType::Double),
        Column::new("Region", SqlType::Varchar),
        Column::new("Qty", SqlType::Bigint),
        Column::new("Ok", SqlType::Boolean),
    ])
}

fn now() -> NowContext {
    NowContext {
        local_now: "2026-12-22 10:00:00".to_string(),
    }
}

fn compile(formula: &str) -> Result<CompiledColumn, FormulaError> {
    let schema = schema();
    let ctx = ParseContext {
        schema: &schema,
        tables: &[],
    };
    let ast = parse(formula, &ctx)?;
    compile_row(&ast, &schema, &now())
}

fn ok(formula: &str) -> CompiledColumn {
    compile(formula).unwrap_or_else(|e| panic!("{formula}: {e}"))
}

fn text(s: &str) -> SqlParam {
    SqlParam::Text(s.to_string())
}

#[test]
fn column_reference_is_a_quoted_identifier_with_no_error() {
    let c = ok("=[@Revenue]");
    assert_eq!(c.v_sql, "t.\"Revenue\"");
    assert_eq!(c.e_sql, "CAST(NULL AS VARCHAR)");
    assert_eq!(c.ty, SqlType::Double);
    assert_eq!(c.deps, vec!["Revenue".to_string()]);
    assert!(c.params.is_empty());
}

#[test]
fn short_form_column_means_this_row() {
    assert_eq!(ok("=[revenue]").deps, vec!["Revenue".to_string()]);
}

#[test]
fn blank_is_zero_in_arithmetic() {
    let c = ok("=[@Revenue]+1");
    assert_eq!(c.v_sql, "((COALESCE(CAST((t.\"Revenue\") AS DOUBLE), 0.0)) + (COALESCE(CAST((DOUBLE '1') AS DOUBLE), 0.0)))");
    assert_eq!(c.e_sql, "CAST(NULL AS VARCHAR)");
    assert_eq!(c.ty, SqlType::Double);
}

#[test]
fn blank_is_empty_text_in_concat() {
    let c = ok("=[@Region]&\"x\"");
    assert_eq!(
        c.v_sql,
        "((COALESCE((t.\"Region\"), '')) || (COALESCE((?), '')))"
    );
    assert_eq!(c.params, vec![text("x")]);
    assert_eq!(c.ty, SqlType::Varchar);
}

#[test]
fn numeric_text_coerces_in_arithmetic_and_bad_text_is_value_error() {
    let c = ok("=\"3\"+1");
    assert!(
        c.v_sql
            .contains("TRY_CAST(NULLIF(TRIM((?)), '') AS DOUBLE)"),
        "{}",
        c.v_sql
    );
    assert!(c.e_sql.contains("'#VALUE!|bad_number|'"), "{}", c.e_sql);
    assert_eq!(c.params, vec![text("3"), text("3"), text("3"), text("3")]);
    // "a"+1 has the same shape; the text is a bound parameter either way.
    let a = ok("=\"a\"+1");
    assert!(a.e_sql.contains("'#VALUE!|bad_number|'"));
    assert!(a.params.iter().all(|p| *p == text("a")));
}

#[test]
fn division_by_zero_literal_names_no_column() {
    let c = ok("=1/0");
    assert_eq!(
        c.e_sql,
        "CASE WHEN (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0)) = 0.0 THEN '#DIV/0!|div_zero|' END"
    );
    assert_eq!(c.v_sql, "CASE WHEN (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0)) = 0.0 THEN 0.0 ELSE ((COALESCE(CAST((DOUBLE '1') AS DOUBLE), 0.0)) / (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0))) END");
    assert!(c.params.is_empty());
}

#[test]
fn division_by_a_column_names_it_as_a_parameter() {
    let c = ok("=[@Revenue]/[@Cost]");
    assert!(c.e_sql.contains("THEN ? END"), "{}", c.e_sql);
    assert_eq!(c.params, vec![text("#DIV/0!|div_zero|Cost")]);
    assert!(!c.e_sql.contains("div_zero|Cost"));
}

#[test]
fn comparison_treats_blank_as_zero_and_empty_text() {
    let n = ok("=[@Revenue]=0");
    assert_eq!(
        n.v_sql,
        "((COALESCE(CAST((t.\"Revenue\") AS DOUBLE), 0.0)) = (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0)))"
    );
    assert_eq!(n.ty, SqlType::Boolean);
    let s = ok("=[@Region]=\"\"");
    assert_eq!(
        s.v_sql,
        "((UPPER(COALESCE((t.\"Region\"), ''))) = (UPPER(COALESCE((?), ''))))"
    );
    // Blank number against text compares as empty text.
    let m = ok("=[@Revenue]=[@Region]");
    assert!(
        m.v_sql.contains("(t.\"Revenue\") IS NULL THEN"),
        "{}",
        m.v_sql
    );
}

#[test]
fn if_propagates_only_the_taken_branch_error() {
    let c = ok("=IF([@Ok],[@Revenue]/[@Cost],1)");
    assert!(
        c.e_sql
            .starts_with("CASE WHEN (COALESCE((t.\"Ok\"), FALSE)) THEN "),
        "{}",
        c.e_sql
    );
    assert!(
        c.e_sql.contains("ELSE CAST(NULL AS VARCHAR) END"),
        "{}",
        c.e_sql
    );
    assert!(
        c.v_sql
            .starts_with("CASE WHEN (COALESCE((t.\"Ok\"), FALSE)) THEN "),
        "{}",
        c.v_sql
    );
    // Not-taken branch error never leaks into a flat COALESCE.
    assert!(!c.e_sql.starts_with("COALESCE("));
}

#[test]
fn iferror_clears_the_error() {
    let c = ok("=IFERROR([@Revenue]/[@Cost],0)");
    assert_eq!(c.e_sql, "CAST(NULL AS VARCHAR)");
    assert!(c.v_sql.starts_with("CASE WHEN ("), "{}", c.v_sql);
    assert!(c.v_sql.contains("IS NOT NULL THEN"), "{}", c.v_sql);
    assert_eq!(c.ty, SqlType::Double);
}

#[test]
fn iferror_keeps_the_fallback_error() {
    let c = ok("=IFERROR([@Revenue]/[@Cost],1/0)");
    assert!(c.e_sql.contains("div_zero"), "{}", c.e_sql);
}

#[test]
fn round_is_half_away_from_zero_with_a_double_path_above_1e25() {
    let c = ok("=ROUND(-2.5,0)");
    // DECIMAL(38,12) path rounds half away from zero; at or above 1e25 the DOUBLE path takes over.
    assert!(c.v_sql.starts_with("CASE WHEN ABS(("), "{}", c.v_sql);
    assert!(
        c.v_sql.contains(") >= 1e25 THEN CAST(ROUND(("),
        "{}",
        c.v_sql
    );
    assert!(c.v_sql.contains("ELSE CAST(ROUND(CAST(("), "{}", c.v_sql);
    assert!(
        c.v_sql.contains(" AS DECIMAL(38,12)), CAST(CASE WHEN "),
        "{}",
        c.v_sql
    );
    assert!(c.v_sql.ends_with(" AS DOUBLE) END"), "{}", c.v_sql);
    assert!(!c.v_sql.contains("TRUNCATE"));
    // Exactly one CASE and no halving trick: a half-even or rescaled variant must not slip in.
    assert_eq!(c.v_sql.matches("CASE WHEN ABS((").count(), 1, "{}", c.v_sql);
    assert!(!c.v_sql.contains("/ 2.0"), "{}", c.v_sql);
    assert!(!c.v_sql.contains("POWER("), "{}", c.v_sql);
    assert_eq!(c.v_sql.matches("ROUND(").count(), 2, "{}", c.v_sql);
    assert_eq!(c.ty, SqlType::Double);
}

#[test]
fn round_up_and_down_use_ceil_and_floor_of_the_magnitude() {
    assert!(ok("=ROUNDUP(2.1,0)").v_sql.contains("CEIL(ABS("));
    assert!(ok("=ROUNDDOWN(2.9,0)").v_sql.contains("FLOOR(ABS("));
}

#[test]
fn text_functions_and_info_functions_compile() {
    assert_eq!(ok("=LEN([@Region])").ty, SqlType::Bigint);
    assert_eq!(ok("=UPPER([@Region])").ty, SqlType::Varchar);
    assert_eq!(ok("=ISBLANK([@Region])").v_sql, "((t.\"Region\") IS NULL)");
    assert_eq!(ok("=ISBLANK([@Region])").e_sql, "CAST(NULL AS VARCHAR)");
    assert_eq!(
        ok("=ISNUMBER([@Revenue])").v_sql,
        "((t.\"Revenue\") IS NOT NULL)"
    );
    assert_eq!(ok("=ISTEXT([@Revenue])").v_sql, "FALSE");
}

#[test]
fn today_and_now_bind_the_session_time() {
    let t = ok("=TODAY()");
    assert_eq!(t.ty, SqlType::Date);
    assert_eq!(t.params, vec![text("2026-12-22 10:00:00")]);
    assert_eq!(ok("=NOW()").ty, SqlType::Timestamp);
}

#[test]
fn value_and_error_params_keep_placeholder_order() {
    // v then e: a repeated text keeps one parameter per placeholder.
    let c = ok("=IF([@Region]=\"a\",\"b\",\"c\")");
    let placeholders = c.v_sql.matches('?').count() + c.e_sql.matches('?').count();
    assert_eq!(placeholders, c.params.len());
}

// ----- plan edge cases -----

#[test]
fn lone_equals_is_a_parse_error_with_a_span() {
    match compile("=") {
        Err(FormulaError::Parse { start, end }) => assert!(start < end || start == 0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn spaces_inside_the_brackets_still_resolve() {
    assert_eq!(ok("=[@ Revenue ]").deps, vec!["Revenue".to_string()]);
}

#[test]
fn unknown_column_is_ref_error_naming_it() {
    let e = compile("=[@Nope]+1").unwrap_err();
    assert_eq!(e.code().as_str(), "#REF!");
    assert_eq!(e.reason().as_str(), "unknown_column");
    assert_eq!(e.arg(), "Nope");
    assert_eq!(e.to_string(), "There is no column named Nope");
    assert_eq!(e.encoded(), "#REF!|unknown_column|Nope");
}

#[test]
fn unregistered_function_is_name_error() {
    let e = compile("=FOO(1)").unwrap_err();
    assert_eq!(e.code().as_str(), "#NAME?");
    assert_eq!(e.to_string(), "Egret does not support FOO yet");
}

#[test]
fn refused_functions_are_name_errors_even_if_ironcalc_knows_them() {
    for f in [
        "HYPERLINK(\"x\",\"y\")",
        "INDIRECT(\"A1\")",
        "OFFSET([@Revenue],1,1)",
        "WEBSERVICE(\"u\")",
    ] {
        let e = compile(&format!("={f}")).unwrap_err();
        assert_eq!(e.code().as_str(), "#NAME?", "{f}: {e}");
    }
}

#[test]
fn unterminated_call_points_at_the_end() {
    match compile("=SUM(") {
        Err(FormulaError::Parse { start, end }) => {
            assert!(end <= 5 && start >= 4, "span {start}..{end}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn formula_of_8193_chars_is_too_large() {
    let f = format!("=1{}", "+1".repeat(4096));
    assert_eq!(f.chars().count(), 8194);
    assert!(matches!(compile(&f), Err(FormulaError::TooLarge(_))));
    let at_limit = format!("={}", "1".repeat(8191));
    assert!(!matches!(
        compile(&at_limit),
        Err(FormulaError::TooLarge(
            egret_sheets_formula::errors::Limit::Chars
        ))
    ));
}

#[test]
fn deep_nesting_is_too_large() {
    let f = format!("={}1{}", "(".repeat(70), ")".repeat(70));
    assert!(matches!(compile(&f), Err(FormulaError::TooLarge(_))));
}
