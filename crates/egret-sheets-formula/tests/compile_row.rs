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
        Column::new("Day", SqlType::Date),
        Column::new("Stamp", SqlType::Timestamp),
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

/// The value without its error guard: a column with an error expression emits
/// `CASE WHEN (<e_sql>) IS NULL THEN <value> END`, so an error cell has no value.
fn value(c: &CompiledColumn) -> &str {
    let guard = format!("CASE WHEN ({}) IS NULL THEN ", c.e_sql);
    match c.v_sql.strip_prefix(&guard) {
        Some(rest) => rest.strip_suffix(" END").expect("guard closes"),
        None => {
            assert_eq!(
                c.e_sql, "CAST(NULL AS VARCHAR)",
                "an error with an unguarded value"
            );
            &c.v_sql
        }
    }
}

#[test]
fn a_value_is_null_whenever_its_error_is_set() {
    let c = ok("=1e308*10");
    assert!(
        c.v_sql
            .starts_with(&format!("CASE WHEN ({}) IS NULL THEN ", c.e_sql)),
        "{}",
        c.v_sql
    );
    // No error expression, no guard.
    assert_eq!(ok("=[@Revenue]").v_sql, "t.\"Revenue\"");
}

#[test]
fn column_reference_is_a_quoted_identifier_with_no_error() {
    let c = ok("=[@Revenue]");
    assert_eq!(value(&c), "t.\"Revenue\"");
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
    assert_eq!(value(&c), "((COALESCE(CAST((t.\"Revenue\") AS DOUBLE), 0.0)) + (COALESCE(CAST((DOUBLE '1') AS DOUBLE), 0.0)))");
    // Only the overflow check: a blank is 0, not an error.
    assert_eq!(
        c.e_sql,
        "CASE WHEN NOT IS_FINITE((((COALESCE(CAST((t.\"Revenue\") AS DOUBLE), 0.0)) + (COALESCE(CAST((DOUBLE '1') AS DOUBLE), 0.0))))) THEN '#NUM!|out_of_range|' END"
    );
    assert_eq!(c.ty, SqlType::Double);
}

#[test]
fn blank_is_empty_text_in_concat() {
    let c = ok("=[@Region]&\"x\"");
    assert_eq!(
        value(&c),
        "((COALESCE((t.\"Region\"), '')) || (COALESCE((?), '')))"
    );
    assert_eq!(c.params, vec![text("x")]);
    assert_eq!(c.ty, SqlType::Varchar);
}

#[test]
fn numeric_text_coerces_in_arithmetic_and_bad_text_is_value_error() {
    let c = ok("=\"3\"+1");
    assert!(
        value(&c).contains("TRY_CAST(NULLIF(TRIM((?)), '') AS DOUBLE)"),
        "{}",
        value(&c)
    );
    assert!(c.e_sql.contains("'#VALUE!|bad_number|'"), "{}", c.e_sql);
    // The guard repeats the error expression in the value: its parameters bind twice.
    assert_eq!(c.params, vec![text("3"); 14]);
    // "a"+1 has the same shape; the text is a bound parameter either way.
    let a = ok("=\"a\"+1");
    assert!(a.e_sql.contains("'#VALUE!|bad_number|'"));
    assert!(a.params.iter().all(|p| *p == text("a")));
}

#[test]
fn division_by_zero_literal_names_no_column() {
    let c = ok("=1/0");
    assert!(
        c.e_sql.starts_with("COALESCE(CASE WHEN (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0)) = 0.0 THEN '#DIV/0!|div_zero|' END, "),
        "{}",
        c.e_sql
    );
    assert_eq!(value(&c), "CASE WHEN (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0)) = 0.0 THEN 0.0 ELSE ((COALESCE(CAST((DOUBLE '1') AS DOUBLE), 0.0)) / (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0))) END");
    assert!(c.params.is_empty());
}

#[test]
fn division_by_a_column_names_it_as_a_parameter() {
    let c = ok("=[@Revenue]/[@Cost]");
    assert!(c.e_sql.contains("THEN ? END"), "{}", c.e_sql);
    assert_eq!(c.params, vec![text("#DIV/0!|div_zero|Cost"); 2]);
    assert!(!c.e_sql.contains("div_zero|Cost"));
}

#[test]
fn comparison_treats_blank_as_zero_and_empty_text() {
    let n = ok("=[@Revenue]=0");
    assert_eq!(
        value(&n),
        "((COALESCE(CAST((t.\"Revenue\") AS DOUBLE), 0.0)) = (COALESCE(CAST((DOUBLE '0') AS DOUBLE), 0.0)))"
    );
    assert_eq!(n.ty, SqlType::Boolean);
    let s = ok("=[@Region]=\"\"");
    assert_eq!(
        value(&s),
        "((UPPER(COALESCE((t.\"Region\"), ''))) = (UPPER(COALESCE((?), ''))))"
    );
    // Blank number against text compares as empty text.
    let m = ok("=[@Revenue]=[@Region]");
    assert!(
        value(&m).contains("(t.\"Revenue\") IS NULL THEN"),
        "{}",
        value(&m)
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
        value(&c).starts_with("CASE WHEN (COALESCE((t.\"Ok\"), FALSE)) THEN "),
        "{}",
        value(&c)
    );
    // Not-taken branch error never leaks into a flat COALESCE.
    assert!(!c.e_sql.starts_with("COALESCE("));
}

#[test]
fn iferror_clears_the_error() {
    let c = ok("=IFERROR([@Revenue]/[@Cost],0)");
    assert_eq!(c.e_sql, "CAST(NULL AS VARCHAR)");
    assert!(value(&c).starts_with("CASE WHEN ("), "{}", value(&c));
    assert!(value(&c).contains("IS NOT NULL THEN"), "{}", value(&c));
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
    assert!(
        value(&c).starts_with("CASE WHEN ABS(CASE WHEN IS_FINITE(("),
        "{}",
        value(&c)
    );
    assert!(
        value(&c).contains(") >= 1e25 THEN CAST(ROUND("),
        "{}",
        value(&c)
    );
    assert!(value(&c).contains("ELSE CAST(ROUND(CAST("), "{}", value(&c));
    assert!(
        value(&c).contains(" AS DECIMAL(38,12)), CAST(LEAST(GREATEST("),
        "{}",
        value(&c)
    );
    assert!(value(&c).ends_with(" AS DOUBLE) END"), "{}", value(&c));
    assert!(!value(&c).contains("TRUNCATE"));
    // Exactly one rounding CASE and no halving trick: a half-even or rescaled variant must not slip in.
    assert_eq!(
        value(&c).matches(") >= 1e25 THEN").count(),
        1,
        "{}",
        value(&c)
    );
    assert!(!value(&c).contains("/ 2.0"), "{}", value(&c));
    assert!(!value(&c).contains("POWER("), "{}", value(&c));
    assert_eq!(value(&c).matches("ROUND(").count(), 2, "{}", value(&c));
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
    let placeholders = value(&c).matches('?').count() + c.e_sql.matches('?').count();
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

// ----- hostile source values: bounds and guards (each pinned; the live Trino sweep proves them on a real engine) -----

/// `e_sql` or `v_sql` with the raising-cast forms removed: nothing may be left that can throw on a bad text.
fn without_safe_casts(sql: &str) -> String {
    sql.replace("TRY_CAST(", "")
        .replace("CAST(NULL AS VARCHAR)", "")
        // A numeric literal widened to DOUBLE (the overflow check repeats the operands).
        .replace("CAST((DOUBLE '1') AS DOUBLE)", "")
}

#[test]
fn round_digits_are_clamped_before_the_integer_cast() {
    let r = ok("=ROUND([@Revenue],[@Cost])").v_sql;
    assert!(r.contains("CAST(LEAST(GREATEST("), "{r}");
    assert!(r.contains("-26.0), 30.0) AS INTEGER)"), "{r}");
    assert!(r.contains("-308.0), 0.0) AS INTEGER)"), "{r}");
    for f in ["ROUNDUP", "ROUNDDOWN"] {
        let v = ok(&format!("={f}([@Revenue],[@Cost])")).v_sql;
        assert!(v.contains("-308.0), CASE WHEN ABS("), "{f}: {v}");
        assert!(
            v.contains("THEN 0.0 ELSE 292.0 END) AS INTEGER)"),
            "{f}: {v}"
        );
    }
}

#[test]
fn rounding_a_non_finite_number_is_a_num_error_not_a_decimal_cast() {
    for f in ["ROUND", "ROUNDUP", "ROUNDDOWN"] {
        let c = ok(&format!("={f}([@Revenue],[@Cost])"));
        assert!(
            value(&c).contains("CASE WHEN IS_FINITE(("),
            "{f}: {}",
            value(&c)
        );
        assert!(c.e_sql.contains("NOT IS_FINITE(("), "{f}: {}", c.e_sql);
        assert!(
            c.e_sql.contains("'#NUM!|out_of_range|'"),
            "{f}: {}",
            c.e_sql
        );
        // The DECIMAL cast only ever sees the guarded value.
        assert!(
            !value(&c).contains("DECIMAL(38,12)")
                || value(&c).contains("CAST(CASE WHEN IS_FINITE((")
        );
    }
}

#[test]
fn text_counts_and_positions_are_clamped_and_guarded() {
    for f in [
        "LEFT([@Region],[@Revenue])",
        "RIGHT([@Region],[@Revenue])",
        "MID([@Region],[@Revenue],[@Cost])",
    ] {
        let c = ok(&format!("={f}"));
        assert!(value(&c).contains("LEAST("), "{f}: {}", value(&c));
        assert!(value(&c).contains("2147483647.0"), "{f}: {}", value(&c));
        assert!(value(&c).contains("IS_FINITE(("), "{f}: {}", value(&c));
        assert!(
            c.e_sql.contains("'#NUM!|out_of_range|'"),
            "{f}: {}",
            c.e_sql
        );
        // Every BIGINT cast sits directly on a clamped FLOOR.
        assert_eq!(
            value(&c).matches("AS BIGINT)").count(),
            value(&c).matches("CAST(FLOOR(LEAST(").count(),
            "{f}: {}",
            value(&c)
        );
    }
}

#[test]
fn text_that_parses_to_nan_or_infinity_is_not_a_number() {
    let c = ok("=[@Region]+1");
    assert!(value(&c).contains("IS_FINITE(TRY_CAST("), "{}", value(&c));
    assert!(c.e_sql.contains("IS_FINITE(TRY_CAST("), "{}", c.e_sql);
    assert!(c.e_sql.contains("#VALUE!|bad_number|"), "{}", c.e_sql);
}

#[test]
fn error_detection_never_uses_a_raising_cast() {
    // QA M5: swapping TRY_CAST for CAST in the error branch made 'abc' a query failure.
    for f in [
        "=[@Region]+1",
        "=ROUND([@Region],[@Region])",
        "=LEFT([@Region],[@Region])",
        "=MIN([@Region],1)",
    ] {
        let c = ok(f);
        let left = without_safe_casts(&c.e_sql);
        assert!(!left.contains("CAST("), "{f}: {}", c.e_sql);
    }
}

#[test]
fn text_from_a_number_never_casts_nan_or_huge_values_to_decimal() {
    let c = ok("=[@Revenue]&\"x\"");
    assert!(value(&c).contains("IS_FINITE(("), "{}", value(&c));
    assert!(value(&c).contains(")) < 1e25 THEN"), "{}", value(&c));
}

#[test]
fn min_max_average_skip_blank_arguments() {
    for f in ["MIN", "MAX", "AVERAGE"] {
        let c = ok(&format!("={f}([@Revenue],[@Cost])"));
        assert!(value(&c).contains("FILTER(ARRAY["), "{f}: {}", value(&c));
        assert!(
            value(&c).contains("IS NULL THEN CAST(NULL AS DOUBLE)"),
            "{f}: {}",
            value(&c)
        );
        assert!(
            !value(&c).contains("LEAST(") && !value(&c).contains("GREATEST("),
            "{f}: {}",
            value(&c)
        );
    }
    assert!(ok("=AVERAGE([@Revenue])")
        .e_sql
        .contains("#DIV/0!|div_zero|"));
    assert!(!ok("=MIN([@Revenue])").e_sql.contains("div_zero"));
}

#[test]
fn dates_before_march_1900_drop_the_phantom_leap_day() {
    let d = ok("=[@Day]+0").v_sql;
    assert!(d.contains("< DATE '1900-03-01' THEN 1 ELSE 0 END"), "{d}");
    let t = ok("=[@Stamp]+0").v_sql;
    assert!(
        t.contains("< TIMESTAMP '1900-03-01 00:00:00' THEN 86400 ELSE 0 END"),
        "{t}"
    );
    let s = ok("=[@Day]&\"\"").v_sql;
    assert!(s.contains("< DATE '1900-03-01' THEN 1 ELSE 0 END"), "{s}");
}
