//! SQL injection: user text only in `params`, identifiers only as quoted identifiers, always one statement.

use egret_sheets_formula::ast::{Ast, BinOp, Expr, UnOp};
use egret_sheets_formula::trino::q_ident;
use egret_sheets_formula::{
    compile_row, parse, Column, ColumnSchema, CompiledColumn, NowContext, ParseContext, SqlParam,
    SqlType,
};
use proptest::prelude::*;
use sqlparser::ast::Statement;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

fn now() -> NowContext {
    NowContext {
        local_now: "2026-12-22 10:00:00".to_string(),
    }
}

fn schema(names: &[&str]) -> ColumnSchema {
    ColumnSchema::new(
        names
            .iter()
            .map(|n| Column::new(*n, SqlType::Varchar))
            .collect(),
    )
}

fn full_sql(c: &CompiledColumn) -> String {
    format!("SELECT {} AS v, {} AS e FROM src t", c.v_sql, c.e_sql)
}

fn assert_one_statement(c: &CompiledColumn) {
    let sql = full_sql(c);
    let stmts =
        Parser::parse_sql(&GenericDialect {}, &sql).unwrap_or_else(|e| panic!("{e}\n{sql}"));
    assert_eq!(stmts.len(), 1, "{sql}");
    assert!(matches!(stmts[0], Statement::Query(_)), "{sql}");
}

/// Strips quoted identifiers and `'literal'` blocks, leaving only structural SQL.
fn skeleton(sql: &str) -> String {
    let mut out = String::new();
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' || c == '\'' {
            while let Some(n) = chars.next() {
                if n == c {
                    if chars.peek() == Some(&c) {
                        chars.next();
                        continue;
                    }
                    break;
                }
            }
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

const HOSTILE: &[&str] = &[
    "'",
    "\"",
    ";",
    "--",
    "/*",
    "*/",
    "\\",
    "\u{2019}",
    "'; DROP TABLE x; --",
    "\" OR 1=1 --",
    "a'b",
    "x\"y",
    "\u{201C}q\u{201D}",
    "%",
    "\n",
    "\0",
];

#[test]
fn hostile_string_literals_only_appear_in_params() {
    let s = schema(&["a"]);
    let ctx = ParseContext {
        schema: &s,
        tables: &[],
    };
    for h in HOSTILE {
        let literal = h.replace('"', "\"\"");
        for f in [
            format!("=\"{literal}\""),
            format!("=[@a]&\"{literal}\""),
            format!("=IF([@a]=\"{literal}\",\"{literal}\",\"z\")"),
        ] {
            let ast = parse(&f, &ctx).unwrap_or_else(|e| panic!("{f}: {e}"));
            let c = compile_row(&ast, &s, &now()).unwrap();
            for sql in [&c.v_sql, &c.e_sql] {
                if h.len() > 3 {
                    assert!(!sql.contains(h), "{h:?} leaked into {sql}");
                }
                let sk = skeleton(sql);
                assert!(
                    !sk.contains(';') && !sk.contains("--") && !sk.contains("/*"),
                    "{sk}"
                );
            }
            assert!(
                c.params.contains(&SqlParam::Text((*h).to_string())),
                "{h:?} missing from params"
            );
            assert_one_statement(&c);
        }
    }
}

#[test]
fn hostile_column_names_are_quoted_identifiers() {
    for name in [
        "select",
        "a\"b",
        "x; DROP TABLE y",
        "--",
        "a b",
        "it's",
        "from",
        "\u{2019}q",
    ] {
        let s = schema(&[name]);
        let ctx = ParseContext {
            schema: &s,
            tables: &[],
        };
        let esc = name.replace('\'', "'\'");
        let ast =
            parse(&format!("=[@{esc}]&\"z\""), &ctx).unwrap_or_else(|e| panic!("{name}: {e}"));
        let c = compile_row(&ast, &s, &now()).unwrap();
        assert!(
            c.v_sql.contains(&format!("t.{}", q_ident(name))),
            "{}",
            c.v_sql
        );
        let sk = skeleton(&c.v_sql);
        assert!(!sk.contains(';') && !sk.contains("--"), "{sk}");
        assert_one_statement(&c);
    }
}

#[test]
fn division_by_hostile_column_name_binds_it() {
    let name = "x'; DROP TABLE y; --";
    let s = ColumnSchema::new(vec![
        Column::new("n", SqlType::Double),
        Column::new(name, SqlType::Double),
    ]);
    let ctx = ParseContext {
        schema: &s,
        tables: &[],
    };
    let esc = name.replace('\'', "''");
    let ast = parse(&format!("=[@n]/[@{esc}]"), &ctx).unwrap();
    let c = compile_row(&ast, &s, &now()).unwrap();
    assert!(c
        .params
        .contains(&SqlParam::Text(format!("#DIV/0!|div_zero|{name}"))));
    assert!(!skeleton(&c.e_sql).contains("DROP"));
    assert_one_statement(&c);
}

#[test]
fn now_context_is_bound_not_inlined() {
    let s = schema(&["a"]);
    let ctx = ParseContext {
        schema: &s,
        tables: &[],
    };
    let ast = parse("=NOW()", &ctx).unwrap();
    let hostile = NowContext {
        local_now: "2026'; DROP TABLE t; --".to_string(),
    };
    let c = compile_row(&ast, &s, &hostile).unwrap();
    assert!(!c.v_sql.contains("DROP") && !c.e_sql.contains("DROP"));
    assert_eq!(c.params, vec![SqlParam::Text(hostile.local_now.clone())]);
}

// ----- proptest over random ASTs -----

fn arb_expr() -> impl Strategy<Value = Expr> {
    let leaf = prop_oneof![
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Expr::Number),
        ".{0,12}".prop_map(Expr::Text),
        any::<bool>().prop_map(Expr::Bool),
        Just(Expr::Blank),
        prop::sample::select(vec!["a", "select", "b\"c", "d'e;--"])
            .prop_map(|n| Expr::RowCol(n.to_string())),
    ];
    leaf.prop_recursive(5, 48, 4, |inner| {
        prop_oneof![
            (
                prop::sample::select(vec![UnOp::Minus, UnOp::Percent]),
                inner.clone()
            )
                .prop_map(|(op, e)| Expr::Unary {
                    op,
                    expr: Box::new(e)
                }),
            (
                prop::sample::select(vec![
                    BinOp::Add,
                    BinOp::Sub,
                    BinOp::Mul,
                    BinOp::Div,
                    BinOp::Power,
                    BinOp::Concat,
                    BinOp::Eq,
                    BinOp::Ne,
                    BinOp::Lt,
                    BinOp::Le,
                    BinOp::Gt,
                    BinOp::Ge
                ]),
                inner.clone(),
                inner.clone()
            )
                .prop_map(|(op, l, r)| Expr::Binary {
                    op,
                    left: Box::new(l),
                    right: Box::new(r)
                }),
            (inner.clone(), inner.clone(), inner.clone()).prop_map(|(a, b, c)| Expr::Call {
                func: "IF",
                args: vec![a, b, c]
            }),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::Call {
                func: "IFERROR",
                args: vec![a, b]
            }),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::Call {
                func: "ROUND",
                args: vec![a, b]
            }),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::Call {
                func: "MOD",
                args: vec![a, b]
            }),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::Call {
                func: "AND",
                args: vec![a, b]
            }),
            inner.clone().prop_map(|a| Expr::Call {
                func: "LEN",
                args: vec![a]
            }),
            inner.clone().prop_map(|a| Expr::Call {
                func: "UPPER",
                args: vec![a]
            }),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::Call {
                func: "LEFT",
                args: vec![a, b]
            }),
            inner.prop_map(|a| Expr::Call {
                func: "ISERROR",
                args: vec![a]
            }),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn random_asts_compile_to_one_statement_with_matching_params(root in arb_expr()) {
        let s = ColumnSchema::new(vec![
            Column::new("a", SqlType::Varchar),
            Column::new("select", SqlType::Double),
            Column::new("b\"c", SqlType::Boolean),
            Column::new("d'e;--", SqlType::Bigint),
        ]);
        let ast = Ast { root, refs: vec![], nodes: 0 };
        // Over-large output is a clean error, never a panic or a partial statement.
        if let Ok(c) = compile_row(&ast, &s, &now()) {
            assert_one_statement(&c);
            let placeholders = skeleton(&c.v_sql).matches('?').count() + skeleton(&c.e_sql).matches('?').count();
            prop_assert_eq!(placeholders, c.params.len());
            for sql in [&c.v_sql, &c.e_sql] {
                let sk = skeleton(sql);
                prop_assert!(!sk.contains(';') && !sk.contains("--") && !sk.contains("/*"));
            }
        }
    }
}
