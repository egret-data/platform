//! SQL injection: user text only in `params`, identifiers only as quoted identifiers, always one statement.

use egret_sheets_formula::ast::{Ast, BinOp, Expr, UnOp};
use egret_sheets_formula::registry;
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

/// Column names are arbitrary text (quotes, semicolons, comment markers, unicode), but must be findable:
/// non-empty with no surrounding whitespace, because the schema lookup trims.
fn arb_names() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(
        prop_oneof![
            ".{1,10}".prop_filter("trimmed", |n| !n.is_empty() && n.trim() == n),
            prop::sample::select(vec![
                "select".to_string(),
                "b\"c".to_string(),
                "d'e;--".to_string(),
                "x/*y".to_string(),
                "\u{2019}q".to_string(),
            ]),
        ],
        4..8,
    )
}

fn arb_leaf(names: Vec<String>) -> impl Strategy<Value = Expr> {
    prop_oneof![
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Expr::Number),
        Just(Expr::Number(1e30)),
        Just(Expr::Number(-1e30)),
        ".{0,12}".prop_map(Expr::Text),
        any::<bool>().prop_map(Expr::Bool),
        Just(Expr::Blank),
        prop::sample::select(names).prop_map(Expr::RowCol),
    ]
}

/// A call to ANY published function with an arity it accepts (and one it does not: errors must be clean).
fn arb_call(inner: BoxedStrategy<Expr>) -> impl Strategy<Value = Expr> {
    let fns: Vec<(&'static str, usize, usize)> = registry::all()
        .iter()
        .map(|d| {
            let (min, max) = registry::arity(d);
            (d.name, min, max.unwrap_or(min + 2).max(min))
        })
        .collect();
    prop::sample::select(fns).prop_flat_map(move |(name, min, max)| {
        prop::collection::vec(inner.clone(), min..=max)
            .prop_map(move |args| Expr::Call { func: name, args })
    })
}

fn arb_expr(names: Vec<String>) -> BoxedStrategy<Expr> {
    arb_leaf(names)
        .boxed()
        .prop_recursive(4, 40, 4, |inner| {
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
                arb_call(inner.clone()),
                arb_call(inner),
            ]
        })
        .boxed()
}

fn schema_of(names: &[String]) -> ColumnSchema {
    let types = [
        SqlType::Varchar,
        SqlType::Double,
        SqlType::Boolean,
        SqlType::Bigint,
        SqlType::Date,
        SqlType::Timestamp,
    ];
    let mut seen: Vec<String> = Vec::new();
    let mut cols = Vec::new();
    for (i, n) in names.iter().enumerate() {
        // The schema lookup is case-insensitive: skip a name that collides with an earlier one.
        if seen.contains(&n.to_lowercase()) {
            continue;
        }
        seen.push(n.to_lowercase());
        cols.push(Column::new(n.clone(), types[i % types.len()]));
    }
    ColumnSchema::new(cols)
}

fn check_compiled(c: &CompiledColumn) -> Result<(), TestCaseError> {
    assert_one_statement(c);
    let placeholders =
        skeleton(&c.v_sql).matches('?').count() + skeleton(&c.e_sql).matches('?').count();
    prop_assert_eq!(placeholders, c.params.len());
    for sql in [&c.v_sql, &c.e_sql] {
        let sk = skeleton(sql);
        prop_assert!(!sk.contains(';') && !sk.contains("--") && !sk.contains("/*"));
    }
    Ok(())
}

fn arb_case() -> impl Strategy<Value = (Vec<String>, Expr)> {
    arb_names().prop_flat_map(|names| {
        let e = arb_expr(names.clone());
        (Just(names), e)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn random_asts_compile_to_one_statement_with_matching_params((names, root) in arb_case()) {
        let s = schema_of(&names);
        let ast = Ast { root, refs: vec![], nodes: 0 };
        // Over-large output or a not-yet-compiled function is a clean error, never a panic or a partial statement.
        if let Ok(c) = compile_row(&ast, &s, &now()) {
            check_compiled(&c)?;
        }
    }

    #[test]
    fn every_published_function_with_hostile_names_and_args_stays_in_params(
        names in arb_names(),
        idx in 0usize..registry::all().len(),
        arg_seed in prop::collection::vec(any::<u8>(), 6),
        hostile in prop::sample::select(HOSTILE.to_vec()),
    ) {
        let s = schema_of(&names);
        let doc = &registry::all()[idx];
        let (min, max) = registry::arity(doc);
        let n = max.unwrap_or(min + 2).max(min).min(min + 2);
        let args: Vec<Expr> = (0..n)
            .map(|i| match arg_seed[i % arg_seed.len()] % 3 {
                0 => Expr::Text(hostile.to_string()),
                1 => Expr::RowCol(s.columns[arg_seed[i % arg_seed.len()] as usize % s.columns.len()].name.clone()),
                _ => Expr::Number(1e30),
            })
            .collect();
        let ast = Ast { root: Expr::Call { func: doc.name, args }, refs: vec![], nodes: 0 };
        if let Ok(c) = compile_row(&ast, &s, &now()) {
            check_compiled(&c)?;
            if hostile.len() > 3 {
                prop_assert!(!c.v_sql.contains(hostile) && !c.e_sql.contains(hostile));
            }
        }
    }
}

#[test]
fn the_sweep_reaches_every_function_the_row_compiler_knows() {
    // Guards the proptest above from silently compiling nothing: each function the row compiler handles must
    // compile with plain column arguments, so the generators above do exercise it.
    let s = schema_of(&[
        "a".into(),
        "b".into(),
        "c".into(),
        "d".into(),
        "e".into(),
        "f".into(),
    ]);
    let mut compiled = 0;
    for d in registry::all() {
        let (min, _) = registry::arity(d);
        let args = (0..min.clamp(1, 3))
            .map(|i| Expr::RowCol(s.columns[i].name.clone()))
            .collect();
        let ast = Ast {
            root: Expr::Call { func: d.name, args },
            refs: vec![],
            nodes: 0,
        };
        if compile_row(&ast, &s, &now()).is_ok() {
            compiled += 1;
        }
    }
    assert!(compiled >= 25, "only {compiled} functions compiled");
}
