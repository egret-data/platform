//! Data-tab compiler: criteria edge cases, IFS/SWITCH/TEXT, and tab-level SQL injection.

use egret_sheets_formula::errors::Reason;
use egret_sheets_formula::{
    compile_tab, CalcColumnDef, Column, ColumnSchema, CompiledTab, Dialect, LookupTabInput,
    NowContext, SqlParam, SqlType, TabInput,
};
use proptest::prelude::*;
use sqlparser::ast::Statement;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

fn schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Revenue", SqlType::Double),
        Column::new("Region", SqlType::Varchar),
        Column::new("When", SqlType::Date),
    ])
}

fn prices() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Key", SqlType::Varchar),
        Column::new("Price", SqlType::Double),
    ])
}

fn compile(formula: &str) -> CompiledTab {
    let s = schema();
    let p = prices();
    let lookups = [LookupTabInput {
        name: "Prices",
        source_sql: "SELECT * FROM prices_src",
        schema: &p,
        database: "main",
    }];
    let defs = [CalcColumnDef {
        id: "c1".into(),
        name: "X".into(),
        formula: formula.into(),
    }];
    compile_tab(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: "SELECT * FROM sales_src",
            schema: &s,
            calculated: &defs,
            lookups: &lookups,
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    )
}

fn text(s: &str) -> SqlParam {
    SqlParam::Text(s.to_string())
}

#[test]
fn criteria_not_blank_and_blank() {
    let ne = compile("=COUNTIF(Sales[Region],\"<>\")");
    assert!(ne.broken.is_empty(), "{:?}", ne.broken);
    assert!(
        ne.sql.contains("IS NOT NULL") && ne.sql.contains("<> ''"),
        "{}",
        ne.sql
    );
    let eq = compile("=COUNTIF(Sales[Region],\"=\")");
    assert!(eq.broken.is_empty());
    assert!(eq.sql.contains("IS NULL"), "{}", eq.sql);
}

#[test]
fn criteria_text_is_case_insensitive_and_bound() {
    let t = compile("=COUNTIF(Sales[Region],\"EAST\")");
    assert!(
        t.sql.contains("UPPER(s.\"Region\") = UPPER(?)"),
        "{}",
        t.sql
    );
    assert_eq!(t.params, vec![text("EAST")]);
}

#[test]
fn criteria_escaped_star_is_literal_and_star_is_a_wildcard() {
    let lit = compile("=COUNTIF(Sales[Region],\"~*\")");
    assert_eq!(lit.params, vec![text("*")]);
    assert!(
        lit.sql.contains("= UPPER(?)") || lit.sql.contains("LIKE"),
        "{}",
        lit.sql
    );
    let wild = compile("=COUNTIF(Sales[Region],\"E*\")");
    assert!(
        wild.sql.contains("LIKE") && wild.sql.contains("ESCAPE"),
        "{}",
        wild.sql
    );
    assert!(wild.params.contains(&text("E%")), "{:?}", wild.params);
}

#[test]
fn lookup_blank_value_is_a_not_found_not_a_match_on_blank_keys() {
    let t = compile("=XLOOKUP(\"\",Prices[Key],Prices[Price])");
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(t.sql.contains("#N/A|not_found|"), "{}", t.sql);
}

#[test]
fn text_with_a_supported_code_compiles() {
    for code in [
        "0",
        "0.00",
        "#,##0.00",
        "0%",
        "0.0%",
        "yyyy-mm-dd",
        "dd/mm/yyyy",
        "mmm yyyy",
        "hh:mm:ss",
    ] {
        let t = compile(&format!("=TEXT([@Revenue],\"{code}\")"));
        assert!(t.broken.is_empty(), "{code}: {:?}", t.broken);
    }
}

#[test]
fn text_with_an_unsupported_code_is_value_unsupported_format() {
    for code in ["[Red]0", "0.0E+00", "@", "# ?/?", "bogus"] {
        let t = compile(&format!("=TEXT([@Revenue],\"{code}\")"));
        assert_eq!(t.broken.len(), 1, "{code}");
        assert_eq!(
            t.broken[0].error.reason(),
            Reason::UnsupportedFormat,
            "{code}"
        );
        assert!(
            t.broken[0]
                .error
                .encoded()
                .starts_with("#VALUE!|unsupported_format|"),
            "{code}"
        );
    }
}

#[test]
fn text_with_a_non_literal_code_is_unsupported_format() {
    let t = compile("=TEXT([@Revenue],[@Region])");
    assert_eq!(t.broken[0].error.reason(), Reason::UnsupportedFormat);
}

#[test]
fn ifs_and_switch_compile_and_miss_is_na() {
    let t = compile("=IFS([@Revenue]>10,\"big\",[@Revenue]>1,\"mid\")");
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(t.sql.contains("#N/A|not_found|"), "{}", t.sql);
    let s = compile("=SWITCH([@Region],\"E\",1,\"W\",2)");
    assert!(s.broken.is_empty(), "{:?}", s.broken);
    assert!(s.sql.contains("#N/A|not_found|"));
    let d = compile("=SWITCH([@Region],\"E\",1,\"W\",2,0)");
    assert!(!d.sql.contains("#N/A|not_found|"), "{}", d.sql);
}

#[test]
fn ifs_with_mixed_result_types_is_a_type_error() {
    let t = compile("=IFS([@Revenue]>1,1,TRUE,\"a\")");
    assert_eq!(t.broken[0].error.reason(), Reason::TypeMismatch);
}

#[test]
fn today_is_the_bound_now_context() {
    let t = compile("=TODAY()");
    assert!(t.params.contains(&text("2026-12-22 10:00:00")));
    let l = t.sql.to_lowercase();
    assert!(
        !l.contains("current_date") && !l.contains("current_timestamp"),
        "{}",
        t.sql
    );
}

fn one_statement(t: &CompiledTab) {
    let stmts =
        Parser::parse_sql(&GenericDialect {}, &t.sql).unwrap_or_else(|e| panic!("{e}\n{}", t.sql));
    assert_eq!(stmts.len(), 1, "{}", t.sql);
    assert!(matches!(stmts[0], Statement::Query(_)), "{}", t.sql);
}

const HOSTILE: &[&str] = &[
    "'",
    ";",
    "--",
    "/*",
    "\\",
    "'; DROP TABLE x; --",
    "a'b",
    "%",
    "\n",
    "\u{2019}",
];

#[test]
fn hostile_text_reaches_tab_sql_only_as_params() {
    for h in HOSTILE {
        let lit = h.replace('"', "\"\"");
        for f in [
            format!("=COUNTIF(Sales[Region],\"{lit}\")"),
            format!("=SUMIFS(Sales[Revenue],Sales[Region],\"={lit}\")"),
            format!("=XLOOKUP(\"{lit}\",Prices[Key],Prices[Price],\"{lit}\")"),
            format!("=IFS([@Revenue]>1,\"{lit}\",TRUE,\"z\")"),
        ] {
            let t = compile(&f);
            if t.broken.is_empty() {
                if h.len() > 3 {
                    assert!(!t.sql.contains(h), "{h:?} leaked: {}", t.sql);
                }
                one_statement(&t);
                assert_eq!(t.sql.matches('?').count(), t.params.len(), "{}", t.sql);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn arbitrary_criteria_never_inject(c in ".{0,24}") {
        let lit = c.replace('"', "\"\"");
        for f in [
            format!("=COUNTIF(Sales[Region],\"{lit}\")"),
            format!("=AVERAGEIF(Sales[Region],\"{lit}\",Sales[Revenue])"),
        ] {
            let t = compile(&f);
            if t.broken.is_empty() {
                one_statement(&t);
                prop_assert_eq!(t.sql.matches('?').count(), t.params.len());
                prop_assert!(!t.sql.contains("DROP TABLE"));
            }
        }
    }

    #[test]
    fn arbitrary_names_never_inject(name in ".{1,12}") {
        let s = ColumnSchema::new(vec![Column::new(name.clone(), SqlType::Double)]);
        let defs = [CalcColumnDef { id: "c1".into(), name: "X".into(), formula: "=SUM(Sales[a])".into() }];
        let t = compile_tab(
            &TabInput {
                tab_name: "Sales", database: "main", source_sql: "SELECT * FROM s", schema: &s,
                calculated: &defs, lookups: &[], now: NowContext { local_now: "2026-12-22 10:00:00".into() },
            },
            Dialect::Trino,
        );
        if t.broken.is_empty() { one_statement(&t); }
    }
}

#[test]
fn criteria_not_equal_text_matches_blanks_too() {
    let t = compile("=COUNTIF(Sales[Region],\"<>East\")");
    assert!(
        t.sql.contains("NOT COALESCE("),
        "a NULL cell is <> East: {}",
        t.sql
    );
}

#[test]
fn conditional_aggregate_over_a_calculated_column_carries_its_errors() {
    let s = schema();
    let defs = [
        CalcColumnDef {
            id: "c1".into(),
            name: "Ratio".into(),
            formula: "=[@Revenue]/0".into(),
        },
        CalcColumnDef {
            id: "c2".into(),
            name: "Total".into(),
            formula: "=SUMIF(Sales[Region],\"East\",Sales[Ratio])".into(),
        },
    ];
    let t = compile_tab(
        &TabInput {
            tab_name: "Sales",
            database: "main",
            source_sql: "SELECT * FROM s",
            schema: &s,
            calculated: &defs,
            lookups: &[],
            now: NowContext {
                local_now: "2026-12-22 10:00:00".into(),
            },
        },
        Dialect::Trino,
    );
    assert!(t.broken.is_empty(), "{:?}", t.broken);
    assert!(t.sql.contains("MIN(s.\"c1__e\")"), "{}", t.sql);
    assert!(
        t.sql.contains("j1.\"e\""),
        "the aggregate's error reaches the column: {}",
        t.sql
    );
}
