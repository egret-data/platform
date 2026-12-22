//! Excel criteria (`">10"`, `"<>x"`, `"=a*"`, `"east"`) as SQL predicates over one column.
//!
//! Two forms, same rules (spec §4.2), both case-insensitive:
//!
//! * a **literal** criterion is parsed here, at compile time, into a predicate whose only user text is one bound
//!   parameter ([`literal_predicate`]);
//! * a **row-dependent** criterion (`[@Threshold]` holding `">10"`) is parsed by the database, row by row, with a
//!   `CASE` over the six operators and `LIKE` for wildcards ([`runtime_predicate`]).
//!
//! Rules: a leading `=`, `<>`, `<`, `<=`, `>`, `>=` is the operator (default `=`); a number after it compares
//! numerically; otherwise it is text, compared case-insensitively, and with `=`/`<>` `*` `?` are wildcards and
//! `~` escapes them. `"="` matches blank cells, `"<>"` matches non-blank cells. `<>x` matches blanks too.

use crate::compile_row::{date_serial, timestamp_serial_seconds, Val};
use crate::params::Frag;
use crate::sql;
use crate::trino::double_literal;
use crate::SqlType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    /// Nothing after the operator: matches blank cells (`=`), non-blank cells (`<>`).
    Blank,
    Number(f64),
    Bool(bool),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Criterion {
    pub op: Op,
    pub operand: Operand,
}

/// Parses a criterion typed as text.
pub fn parse_text(s: &str) -> Criterion {
    let (op, rest) = split_operator(s);
    let operand = if rest.is_empty() {
        match op {
            Op::Eq | Op::Ne => Operand::Blank,
            _ => Operand::Text(String::new()),
        }
    } else if let Some(n) = parse_number(rest) {
        Operand::Number(n)
    } else {
        Operand::Text(rest.to_string())
    };
    Criterion { op, operand }
}

/// The criterion of a number typed in the formula.
pub fn from_number(n: f64) -> Criterion {
    Criterion {
        op: Op::Eq,
        operand: Operand::Number(n),
    }
}

pub fn from_bool(b: bool) -> Criterion {
    Criterion {
        op: Op::Eq,
        operand: Operand::Bool(b),
    }
}

fn split_operator(s: &str) -> (Op, &str) {
    for (prefix, op) in [
        ("<=", Op::Le),
        (">=", Op::Ge),
        ("<>", Op::Ne),
        ("<", Op::Lt),
        (">", Op::Gt),
        ("=", Op::Eq),
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return (op, rest);
        }
    }
    (Op::Eq, s)
}

fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let n: f64 = t.parse().ok()?;
    // `inf`, `nan` and `1e999` are words, not numbers, to a spreadsheet user.
    (n.is_finite() && !t.chars().any(|c| c.is_alphabetic() && c != 'e' && c != 'E')).then_some(n)
}

fn has_wildcard(s: &str) -> bool {
    s.contains(['*', '?', '~'])
}

/// Excel wildcard text → a SQL `LIKE` pattern (escape character `\`).
pub fn like_pattern(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '~' => match it.peek() {
                Some('*') | Some('?') | Some('~') => {
                    let lit = it.next().expect("peeked");
                    push_like_literal(&mut out, lit);
                }
                _ => push_like_literal(&mut out, '~'),
            },
            '*' => out.push('%'),
            '?' => out.push('_'),
            other => push_like_literal(&mut out, other),
        }
    }
    out
}

fn push_like_literal(out: &mut String, c: char) {
    if matches!(c, '%' | '_' | '\\') {
        out.push('\\');
    }
    out.push(c);
}

/// A cell's value as a DOUBLE (dates are Excel serials); `None` for types that hold no numbers.
pub(crate) fn number_of(x: &Frag, ty: SqlType) -> Option<Frag> {
    match ty {
        SqlType::Bigint | SqlType::Double | SqlType::Decimal { .. } => {
            Some(sql!["CAST(", x, " AS DOUBLE)"])
        }
        SqlType::Date => Some(sql!["CAST(", date_serial(x), " AS DOUBLE)"]),
        SqlType::Timestamp => Some(sql![
            "(CAST(",
            timestamp_serial_seconds(x),
            " AS DOUBLE) / 86400.0)"
        ]),
        SqlType::Varchar | SqlType::Boolean => None,
    }
}

/// Trimmed text as a finite DOUBLE; NULL when it is not a number, and for `NaN`, `Infinity` and `-Infinity`,
/// which `TRY_CAST` accepts but a spreadsheet user means as words (the literal path parses them as text).
pub(crate) fn finite_double(trimmed: &Frag) -> Frag {
    sql![
        "CASE WHEN IS_FINITE(TRY_CAST(",
        trimmed,
        " AS DOUBLE)) THEN TRY_CAST(",
        trimmed,
        " AS DOUBLE) END"
    ]
}

fn op_sql(op: Op) -> &'static str {
    match op {
        Op::Eq => "=",
        Op::Ne => "<>",
        Op::Lt => "<",
        Op::Le => "<=",
        Op::Gt => ">",
        Op::Ge => ">=",
    }
}

fn text_cell(x: &Frag, ty: SqlType) -> Option<Frag> {
    match ty {
        SqlType::Varchar => Some(sql!["UPPER(", x, ")"]),
        SqlType::Boolean => Some(sql!["(CASE WHEN ", x, " THEN 'TRUE' ELSE 'FALSE' END)"]),
        _ => None,
    }
}

/// `cell` is the column reference. The result is TRUE for matching rows and may be NULL for blank cells where the
/// criterion is not about blanks, so it is safe in a `WHERE`.
pub fn literal_predicate(cell: &Frag, ty: SqlType, c: &Criterion) -> Frag {
    let eq = match &c.operand {
        Operand::Blank => blank_cell(cell, ty),
        Operand::Number(n) => match (ty, number_of(cell, ty)) {
            (SqlType::Varchar, _) => sql![
                "(",
                finite_double(&sql!["TRIM(", cell, ")"]),
                " = ",
                Frag::trusted(double_literal(*n)),
                ")"
            ],
            (_, Some(x)) => sql!["(", x, " = ", Frag::trusted(double_literal(*n)), ")"],
            _ => Frag::lit("FALSE"),
        },
        Operand::Bool(b) => match ty {
            SqlType::Boolean => sql!["(", cell, " = ", if *b { "TRUE" } else { "FALSE" }, ")"],
            _ => Frag::lit("FALSE"),
        },
        Operand::Text(t) => match text_cell(cell, ty) {
            None => Frag::lit("FALSE"),
            Some(x) if has_wildcard(t) => {
                sql![
                    "(",
                    x,
                    " LIKE UPPER(",
                    Frag::param(like_pattern(t)),
                    ") ESCAPE '\\')"
                ]
            }
            Some(x) => sql!["(", x, " = UPPER(", Frag::param(t.clone()), "))"],
        },
    };
    match c.op {
        Op::Eq => eq,
        Op::Ne => match c.operand {
            Operand::Blank => non_blank_cell(cell, ty),
            _ => sql!["(NOT COALESCE(", eq, ", FALSE))"],
        },
        rel => {
            let rhs = match &c.operand {
                Operand::Number(n) => number_of(cell, ty).map(|x| {
                    sql![
                        "(",
                        x,
                        " ",
                        op_sql(rel),
                        " ",
                        Frag::trusted(double_literal(*n)),
                        ")"
                    ]
                }),
                Operand::Text(t) => {
                    if ty == SqlType::Varchar {
                        Some(sql![
                            "(UPPER(",
                            cell,
                            ") ",
                            op_sql(rel),
                            " UPPER(",
                            Frag::param(t.clone()),
                            "))"
                        ])
                    } else {
                        None
                    }
                }
                _ => None,
            };
            rhs.unwrap_or_else(|| Frag::lit("FALSE"))
        }
    }
}

fn blank_cell(cell: &Frag, ty: SqlType) -> Frag {
    if ty == SqlType::Varchar {
        sql!["(", cell, " IS NULL OR ", cell, " = '')"]
    } else {
        sql!["(", cell, " IS NULL)"]
    }
}

fn non_blank_cell(cell: &Frag, ty: SqlType) -> Frag {
    if ty == SqlType::Varchar {
        sql!["(", cell, " IS NOT NULL AND ", cell, " <> '')"]
    } else {
        sql!["(", cell, " IS NOT NULL)"]
    }
}

/// TRUE for a criterion value that carries an operator or a wildcard (`>5`, `=x`, `a*`, `~*`): the database has
/// to parse it per row. A plain value is an equality and can be matched by a join key (see [`crit_key`]).
pub(crate) fn is_special_text(raw: &Frag) -> Frag {
    sql!["REGEXP_LIKE(COALESCE(", raw, ", '0'), '^[<>=]|[*~\\x3F]')"]
}

/// `(kind, number)` join key of a plain criterion value; `None` for a type with no key (booleans).
/// Kinds: `b` blank, `n` finite number (in the second part), `t<TEXT>` upper-cased text, `z` non-finite.
pub(crate) fn crit_key(crit: &Val) -> Option<(Frag, Frag)> {
    match crit.ty {
        SqlType::Boolean => None,
        SqlType::Varchar => {
            let cs = sql!["COALESCE(", &crit.v, ", '0')"];
            let num = finite_double(&sql!["TRIM(", &cs, ")"]);
            Some((
                sql![
                    "CASE WHEN ",
                    &cs,
                    " = '' THEN 'b' WHEN ",
                    &num,
                    " IS NOT NULL THEN 'n' ELSE 't' || UPPER(",
                    &cs,
                    ") END"
                ],
                sql!["(COALESCE(", num, ", 0.0) + 0.0)"],
            ))
        }
        other => {
            let want = sql![
                "COALESCE(",
                number_of(&crit.v, other).expect("numeric criterion"),
                ", 0.0)"
            ];
            Some((
                sql!["CASE WHEN IS_FINITE(", &want, ") THEN 'n' ELSE 'z' END"],
                sql![
                    "CASE WHEN IS_FINITE(",
                    &want,
                    ") THEN ",
                    want,
                    " + 0.0 ELSE 0.0 END"
                ],
            ))
        }
    }
}

/// The join key of a source cell, in the same kinds as [`crit_key`]; two keys are equal exactly when the
/// criterion value `=` matches the cell (non-finite cells use `y`, which no criterion produces).
pub(crate) fn cell_key(cell: &Frag, ty: SqlType) -> (Frag, Frag) {
    match ty {
        SqlType::Varchar => {
            let num = finite_double(&sql!["TRIM(", cell, ")"]);
            (
                sql![
                    "CASE WHEN ",
                    cell,
                    " IS NULL OR ",
                    cell,
                    " = '' THEN 'b' WHEN ",
                    &num,
                    " IS NOT NULL THEN 'n' ELSE 't' || UPPER(",
                    cell,
                    ") END"
                ],
                sql!["(COALESCE(", num, ", 0.0) + 0.0)"],
            )
        }
        SqlType::Boolean => (
            sql![
                "CASE WHEN ",
                cell,
                " IS NULL THEN 'b' WHEN ",
                cell,
                " THEN 'tTRUE' ELSE 'tFALSE' END"
            ],
            Frag::lit("0.0"),
        ),
        other => {
            let x = number_of(cell, other).expect("numeric cell");
            (
                sql![
                    "CASE WHEN ",
                    cell,
                    " IS NULL THEN 'b' WHEN IS_FINITE(",
                    &x,
                    ") THEN 'n' ELSE 'y' END"
                ],
                sql![
                    "CASE WHEN IS_FINITE(",
                    &x,
                    ") THEN ",
                    &x,
                    " + 0.0 ELSE 0.0 END"
                ],
            )
        }
    }
}

/// A criterion whose value is only known per row. A number (or date, boolean) is plain equality; text is parsed
/// by the database.
pub(crate) fn runtime_predicate(cell: &Frag, ty: SqlType, crit: &Val) -> Frag {
    match crit.ty {
        SqlType::Varchar => runtime_text(cell, ty, &crit.v),
        SqlType::Boolean => match ty {
            SqlType::Boolean => sql!["(", cell, " = COALESCE(", &crit.v, ", FALSE))"],
            _ => Frag::lit("FALSE"),
        },
        other => {
            // Blank behaves as 0 (spec §4.2).
            let want = number_of(&crit.v, other).expect("numeric criterion");
            let want = sql!["COALESCE(", want, ", 0.0)"];
            match (ty, number_of(cell, ty)) {
                (SqlType::Varchar, _) => {
                    sql![
                        "(",
                        finite_double(&sql!["TRIM(", cell, ")"]),
                        " = ",
                        want,
                        ")"
                    ]
                }
                (_, Some(x)) => sql!["(", x, " = ", want, ")"],
                _ => Frag::lit("FALSE"),
            }
        }
    }
}

fn starts(cs: &Frag, p: &'static str) -> Frag {
    sql!["STARTS_WITH(", cs, ", '", p, "')"]
}

fn runtime_text(cell: &Frag, ty: SqlType, raw: &Frag) -> Frag {
    // A blank criterion cell reads as 0, like a blank number.
    let cs = sql!["COALESCE(", raw, ", '0')"];
    let op = sql![
        "CASE WHEN ",
        starts(&cs, "<="),
        " THEN '<=' WHEN ",
        starts(&cs, ">="),
        " THEN '>=' WHEN ",
        starts(&cs, "<>"),
        " THEN '<>' WHEN ",
        starts(&cs, "<"),
        " THEN '<' WHEN ",
        starts(&cs, ">"),
        " THEN '>' ELSE '=' END"
    ];
    let op_len = sql![
        "CASE WHEN ",
        starts(&cs, "<="),
        " OR ",
        starts(&cs, ">="),
        " OR ",
        starts(&cs, "<>"),
        " THEN 2 WHEN ",
        starts(&cs, "<"),
        " OR ",
        starts(&cs, ">"),
        " OR ",
        starts(&cs, "="),
        " THEN 1 ELSE 0 END"
    ];
    let rest = sql!["SUBSTR(", &cs, ", ", op_len, " + 1)"];
    let num = finite_double(&sql!["TRIM(", &rest, ")"]);
    let like = like_sql(&rest);

    // `=`: the answer for one row, NULL when the cell is blank and the criterion is not about blanks.
    let blank = blank_cell(cell, ty);
    let by_number = match (ty, number_of(cell, ty)) {
        (SqlType::Varchar, _) => sql![
            "(",
            finite_double(&sql!["TRIM(", cell, ")"]),
            " = ",
            &num,
            ")"
        ],
        (_, Some(x)) => sql!["(", x, " = ", &num, ")"],
        _ => Frag::lit("FALSE"),
    };
    let by_text = match text_cell(cell, ty) {
        Some(x) => sql!["(", x, " LIKE UPPER(", like, ") ESCAPE '\\')"],
        None => Frag::lit("FALSE"),
    };
    let eq = sql![
        "COALESCE(CASE WHEN ",
        &rest,
        " = '' THEN ",
        blank,
        " WHEN ",
        &num,
        " IS NOT NULL THEN ",
        by_number,
        " ELSE ",
        by_text,
        " END, FALSE)"
    ];
    let relational = |sym: &'static str| -> Frag {
        let n = match number_of(cell, ty) {
            Some(x) => sql!["(", x, " ", sym, " ", &num, ")"],
            None => Frag::lit("FALSE"),
        };
        let t = if ty == SqlType::Varchar {
            sql!["(UPPER(", cell, ") ", sym, " UPPER(", &rest, "))"]
        } else {
            Frag::lit("FALSE")
        };
        sql![
            "COALESCE(CASE WHEN ",
            &num,
            " IS NOT NULL THEN ",
            n,
            " ELSE ",
            t,
            " END, FALSE)"
        ]
    };
    sql![
        "(CASE ",
        op,
        " WHEN '=' THEN ",
        &eq,
        " WHEN '<>' THEN ",
        sql![
            "(CASE WHEN ",
            &rest,
            " = '' THEN ",
            non_blank_cell(cell, ty),
            " ELSE NOT ",
            &eq,
            " END)"
        ],
        " WHEN '<=' THEN ",
        relational("<="),
        " WHEN '>=' THEN ",
        relational(">="),
        " WHEN '<' THEN ",
        relational("<"),
        " WHEN '>' THEN ",
        relational(">"),
        " ELSE FALSE END)"
    ]
}

/// SQL that turns Excel wildcard text into a `LIKE` pattern (escape `\`), mirroring [`like_pattern`].
fn like_sql(rest: &Frag) -> Frag {
    // Protect LIKE's own characters, park `~~`, `~*`, `~?` on control characters, map `*` and `?`, then put the
    // parked characters back as literals.
    sql![
        "REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(",
        rest,
        ", '\\', '\\\\'), '%', '\\%'), '_', '\\_'), '~~', CHR(3)), '~*', CHR(1)), '~?', CHR(2)), '*', '%'), '?', '_'), CHR(1), '*'), CHR(2), '?'), CHR(3), '~')"
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operators_numbers_and_text() {
        assert_eq!(
            parse_text(">10"),
            Criterion {
                op: Op::Gt,
                operand: Operand::Number(10.0)
            }
        );
        assert_eq!(
            parse_text(">=1.5"),
            Criterion {
                op: Op::Ge,
                operand: Operand::Number(1.5)
            }
        );
        assert_eq!(
            parse_text("<>x"),
            Criterion {
                op: Op::Ne,
                operand: Operand::Text("x".into())
            }
        );
        assert_eq!(
            parse_text("=a*"),
            Criterion {
                op: Op::Eq,
                operand: Operand::Text("a*".into())
            }
        );
        assert_eq!(
            parse_text("EAST"),
            Criterion {
                op: Op::Eq,
                operand: Operand::Text("EAST".into())
            }
        );
        assert_eq!(
            parse_text("5"),
            Criterion {
                op: Op::Eq,
                operand: Operand::Number(5.0)
            }
        );
    }

    #[test]
    fn blank_criteria() {
        assert_eq!(
            parse_text("<>"),
            Criterion {
                op: Op::Ne,
                operand: Operand::Blank
            }
        );
        assert_eq!(
            parse_text("="),
            Criterion {
                op: Op::Eq,
                operand: Operand::Blank
            }
        );
        assert_eq!(
            parse_text(""),
            Criterion {
                op: Op::Eq,
                operand: Operand::Blank
            }
        );
    }

    #[test]
    fn words_that_parse_as_floats_are_text() {
        for w in ["inf", "NaN", "infinity", "1e999"] {
            assert_eq!(parse_text(w).operand, Operand::Text(w.to_string()), "{w}");
        }
        assert_eq!(parse_text("1e3").operand, Operand::Number(1000.0));
    }

    #[test]
    fn like_patterns_escape_sql_wildcards_and_honour_tilde() {
        assert_eq!(like_pattern("a*"), "a%");
        assert_eq!(like_pattern("a?c"), "a_c");
        assert_eq!(like_pattern("~*"), "*");
        assert_eq!(like_pattern("~?x"), "?x");
        assert_eq!(like_pattern("~~"), "~");
        assert_eq!(like_pattern("50%_\\"), "50\\%\\_\\\\");
        assert_eq!(like_pattern("a~b"), "a~b");
    }

    #[test]
    fn literal_text_is_a_bound_parameter() {
        let cell = Frag::ident("Region");
        let p = literal_predicate(&cell, SqlType::Varchar, &parse_text("it's; DROP"));
        assert!(!p.sql().contains("DROP"));
        assert_eq!(p.params().len(), 1);
    }
}
