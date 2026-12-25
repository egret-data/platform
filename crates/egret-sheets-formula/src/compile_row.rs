//! Row compiler: AST → Trino SQL for one calculated column.
//!
//! Every expression compiles to a value `v` (typed) and an optional error `e` (`varchar`, NULL = no error,
//! otherwise `CODE|reason|arg`). Errors propagate operand-first; `IF` propagates only the taken branch;
//! `IFERROR`/`IFNA` clear them. Value expressions never raise a Trino runtime error: every cast is `TRY_CAST`
//! or guarded, and a division by zero yields `e`, not an exception.
//!
//! Bounds that keep a source value from failing the query (documented here, pinned by tests):
//! - `ROUND`: digits are truncated toward zero and clamped to -26..30 on the DECIMAL(38,12) path (|x| < 1e25;
//!   Trino overflows below -26, and -26 already rounds every such x to 0, so the clamp changes no answer) and to -308..0 on the DOUBLE path (|x| >= 1e25 has no fraction).
//! - `ROUNDUP`/`ROUNDDOWN`: digits clamp to -308..292, and to 0 when |x| >= 1e15 (already an integer), so
//!   `x * 10^digits` cannot overflow.
//! - `LEFT`/`RIGHT`/`MID` counts and start positions clamp to 2147483647; a cell never holds that many characters.
//! - NaN and ±Infinity never reach a DECIMAL cast or an integer cast: the numeric argument of `ROUND*` and of
//!   `LEFT`/`RIGHT`/`MID` gives `#NUM!`; text built from a number uses the plain DOUBLE text when it is not finite
//!   or is >= 1e25.
//! - Text that parses to NaN or ±Infinity (`'NaN'`, `'Infinity'`) is not a number: `#VALUE!`, like Excel.
//! - `MIN`/`MAX`/`AVERAGE` skip blank arguments (SQL NULL); all blank gives 0 (`AVERAGE`: `#DIV/0!`).
//! - Date serials follow Excel's 1900 leap-day bug: SQL dates before 1900-03-01 are one day earlier in serial
//!   terms than the 1899-12-30 anchor gives (1900-01-01 = 1, 1900-02-28 = 59, 1900-03-01 = 61; 60 is never produced).
//!
//! Text enters SQL only through [`Frag::param`] (string literals, error arguments, the session time) and
//! names only through [`Frag::ident`].

use crate::ast::{Ast, BinOp, Expr, UnOp};
use crate::errors::{FormulaError, Limit};
use crate::params::Frag;
use crate::registry;
use crate::sql;
use crate::{ColumnSchema, CompiledColumn, NowContext, SqlType, MAX_SQL_BYTES};

pub(crate) const E_BAD_NUMBER: &str = "#VALUE!|bad_number|";
const E_BAD_VALUE: &str = "#VALUE!|bad_value|";
const E_BAD_DATE: &str = "#VALUE!|bad_date|";
pub(crate) const E_OUT_OF_RANGE: &str = "#NUM!|out_of_range|";
pub(crate) const E_DIV_ZERO: &str = "#DIV/0!|div_zero|";
pub(crate) const NULL_ERROR: &str = "CAST(NULL AS VARCHAR)";
pub(crate) const SERIAL_EPOCH: &str = "DATE '1899-12-30'";
pub(crate) const SERIAL_EPOCH_TS: &str = "TIMESTAMP '1899-12-30 00:00:00'";
const FIRST_REAL_MARCH_TS: &str = "TIMESTAMP '1900-03-01 00:00:00'";
/// Largest count/position `LEFT`/`RIGHT`/`MID` pass to `SUBSTR` (a BIGINT-safe bound far above any cell's length).
const MAX_TEXT_COUNT: &str = "2147483647.0";
/// `ROUND` digit bounds, see the module header.
const DEC_DIGITS: (&str, &str) = ("-26.0", "30.0");
const DBL_DIGITS_LOW: &str = "-308.0";
const UP_DIGITS: (&str, &str) = ("-308.0", "292.0");

pub(crate) struct Val {
    pub(crate) v: Frag,
    pub(crate) e: Option<Frag>,
    pub(crate) ty: SqlType,
}

pub(crate) fn paren(f: &Frag) -> Frag {
    sql!["(", f, ")"]
}

/// `x` when finite, else 0.0, so a DECIMAL or integer cast of it cannot raise.
pub(crate) fn finite(x: &Frag) -> Frag {
    sql!["CASE WHEN IS_FINITE((", x, ")) THEN (", x, ") ELSE 0.0 END"]
}

/// `#NUM!` when the (non-null) number is NaN or ±Infinity.
fn nonfinite_error(x: &Frag) -> Frag {
    own_error(sql!["NOT IS_FINITE((", x, "))"], E_OUT_OF_RANGE)
}

/// Text to a number that is finite; NULL when it is not a number or is NaN/±Infinity (`TRY_CAST` accepts those).
fn text_to_finite(trimmed: &Frag) -> Frag {
    sql![
        "CASE WHEN IS_FINITE(TRY_CAST(",
        trimmed,
        " AS DOUBLE)) THEN TRY_CAST(",
        trimmed,
        " AS DOUBLE) END"
    ]
}

/// Excel serial day of a DATE value (NULL stays NULL): 1900-02-29 does not exist in SQL, so dates before
/// 1900-03-01 sit one day below the 1899-12-30 anchor's count.
pub(crate) fn date_serial(v: &Frag) -> Frag {
    sql![
        "(DATE_DIFF('day', ",
        SERIAL_EPOCH,
        ", (",
        v,
        ")) - CASE WHEN (",
        v,
        ") < ",
        crate::trino::FIRST_REAL_MARCH,
        " THEN 1 ELSE 0 END)"
    ]
}

pub(crate) fn timestamp_serial_seconds(v: &Frag) -> Frag {
    sql![
        "(DATE_DIFF('second', ",
        SERIAL_EPOCH_TS,
        ", (",
        v,
        ")) - CASE WHEN (",
        v,
        ") < ",
        FIRST_REAL_MARCH_TS,
        " THEN 86400 ELSE 0 END)"
    ]
}

/// `lo <= trunc(x) <= hi` as an INTEGER; `x` must be finite.
fn int_digits(x: &Frag, lo: &str, hi: Frag) -> Frag {
    sql![
        "CAST(LEAST(GREATEST(CASE WHEN (",
        x,
        ") > 0.0 THEN FLOOR((",
        x,
        ")) ELSE CEIL((",
        x,
        ")) END, ",
        Frag::trusted(lo.to_string()),
        "), ",
        hi,
        ") AS INTEGER)"
    ]
}

pub(crate) fn merge(list: Vec<Option<Frag>>) -> Option<Frag> {
    let mut parts: Vec<Frag> = list.into_iter().flatten().collect();
    match parts.len() {
        0 => None,
        1 => parts.pop(),
        _ => Some(sql!["COALESCE(", Frag::join(&parts, ", "), ")"]),
    }
}

fn err_lit(code: &'static str) -> Frag {
    sql!["'", code, "'"]
}

/// `CASE WHEN cond THEN 'CODE|reason|' END`
pub(crate) fn own_error(cond: Frag, code: &'static str) -> Frag {
    sql!["CASE WHEN ", cond, " THEN ", err_lit(code), " END"]
}

fn is_numeric_like(ty: SqlType) -> bool {
    ty.is_numeric()
}

/// Coerces to a DOUBLE with blank = 0. Returns the value and the error the coercion itself can raise.
pub(crate) fn num(x: &Val) -> (Frag, Option<Frag>) {
    let v = &x.v;
    match x.ty {
        SqlType::Bigint | SqlType::Double | SqlType::Decimal { .. } => {
            (sql!["COALESCE(CAST((", v, ") AS DOUBLE), 0.0)"], None)
        }
        SqlType::Boolean => (
            sql!["CASE WHEN COALESCE((", v, "), FALSE) THEN 1.0 ELSE 0.0 END"],
            None,
        ),
        SqlType::Varchar => (
            sql![
                "COALESCE(",
                text_to_finite(&sql!["NULLIF(TRIM((", v, ")), '')"]),
                ", 0.0)"
            ],
            Some(own_error(
                sql![
                    "(",
                    v,
                    ") IS NOT NULL AND TRIM((",
                    v,
                    ")) <> '' AND ",
                    text_to_finite(&sql!["TRIM((", v, "))"]),
                    " IS NULL"
                ],
                E_BAD_NUMBER,
            )),
        ),
        SqlType::Date => (
            sql!["COALESCE(CAST(", date_serial(v), " AS DOUBLE), 0.0)"],
            None,
        ),
        SqlType::Timestamp => (
            sql![
                "COALESCE(CAST(",
                timestamp_serial_seconds(v),
                " AS DOUBLE) / 86400.0, 0.0)"
            ],
            None,
        ),
    }
}

pub(crate) fn number_to_text(x: &Frag) -> Frag {
    // DECIMAL(38,12) holds |x| < 1e26 and no NaN/Infinity: those fall back to the DOUBLE's own text.
    sql![
        "CASE WHEN IS_FINITE((",
        x,
        ")) AND ABS((",
        x,
        ")) < 1e25 THEN TRIM(TRAILING '.' FROM TRIM(TRAILING '0' FROM CAST(CAST(ROUND((",
        x,
        "), 10) AS DECIMAL(38, 12)) AS VARCHAR))) ELSE CAST((",
        x,
        ") AS VARCHAR) END"
    ]
}

/// Coerces to text with blank = ''.
pub(crate) fn text(x: &Val) -> Frag {
    let v = &x.v;
    match x.ty {
        SqlType::Varchar => sql!["COALESCE((", v, "), '')"],
        SqlType::Double | SqlType::Decimal { .. } => {
            sql![
                "CASE WHEN (",
                v,
                ") IS NULL THEN '' ELSE ",
                number_to_text(&sql!["CAST((", v, ") AS DOUBLE)"]),
                " END"
            ]
        }
        SqlType::Bigint => sql![
            "CASE WHEN (",
            v,
            ") IS NULL THEN '' ELSE CAST((",
            v,
            ") AS VARCHAR) END"
        ],
        SqlType::Boolean => sql![
            "CASE WHEN (",
            v,
            ") IS NULL THEN '' WHEN (",
            v,
            ") THEN 'TRUE' ELSE 'FALSE' END"
        ],
        SqlType::Date => sql![
            "CASE WHEN (",
            v,
            ") IS NULL THEN '' ELSE CAST(",
            date_serial(v),
            " AS VARCHAR) END"
        ],
        SqlType::Timestamp => sql!["COALESCE(CAST((", v, ") AS VARCHAR), '')"],
    }
}

/// Coerces to BOOLEAN with blank = FALSE. Text must be TRUE/FALSE or it is a `#VALUE!`.
pub(crate) fn boolean(x: &Val) -> (Frag, Option<Frag>) {
    let v = &x.v;
    match x.ty {
        SqlType::Boolean => (sql!["COALESCE((", v, "), FALSE)"], None),
        SqlType::Bigint | SqlType::Double | SqlType::Decimal { .. } => (
            sql!["COALESCE(CAST((", v, ") AS DOUBLE) <> 0.0, FALSE)"],
            None,
        ),
        SqlType::Varchar => (
            sql![
                "CASE WHEN (",
                v,
                ") IS NULL THEN FALSE WHEN UPPER((",
                v,
                ")) = 'TRUE' THEN TRUE ELSE FALSE END"
            ],
            Some(own_error(
                sql![
                    "(",
                    v,
                    ") IS NOT NULL AND UPPER((",
                    v,
                    ")) NOT IN ('TRUE', 'FALSE')"
                ],
                E_BAD_VALUE,
            )),
        ),
        SqlType::Date | SqlType::Timestamp => {
            (sql!["COALESCE((", v, ") IS NOT NULL, FALSE)"], None)
        }
    }
}

pub(crate) fn cast_to(x: &Val, target: SqlType) -> Frag {
    if x.ty == target {
        return x.v.clone();
    }
    match target {
        SqlType::Double if x.ty.is_numeric() => sql!["CAST((", &x.v, ") AS DOUBLE)"],
        SqlType::Varchar => text(x),
        other => sql![
            "CAST((",
            &x.v,
            ") AS ",
            Frag::trusted(other.sql_name()),
            ")"
        ],
    }
}

/// The one type two branches share (S2-12): equal types, or both numbers. Anything else is a compile error.
pub(crate) fn reconcile(func: &str, a: SqlType, b: SqlType) -> Result<SqlType, FormulaError> {
    if a == b {
        Ok(a)
    } else if a.is_numeric() && b.is_numeric() {
        Ok(SqlType::Double)
    } else {
        Err(FormulaError::Type {
            message: match func {
                "IF" => "Both results of IF must be numbers, or both text",
                "IFERROR" => "Both results of IFERROR must be numbers, or both text",
                "IFNA" => "Both results of IFNA must be numbers, or both text",
                "IFS" => "All results of IFS must be numbers, or all text",
                "SWITCH" => "All results of SWITCH must be numbers, or all text",
                "XLOOKUP" | "INDEX" => {
                    "The found value and the fallback must both be numbers, or both text"
                }
                _ => "All results must be numbers, or all text",
            },
        })
    }
}

fn op_sql(op: BinOp) -> &'static str {
    match op {
        BinOp::Eq => "=",
        BinOp::Ne => "<>",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        _ => "=",
    }
}

fn ord(op: BinOp, a: Frag, b: Frag) -> Frag {
    sql!["((", a, ") ", op_sql(op), " (", b, "))"]
}

fn rank(ty: SqlType) -> u8 {
    match ty {
        SqlType::Varchar => 1,
        SqlType::Boolean => 2,
        _ => 0,
    }
}

fn const_by_rank(op: BinOp, left_rank: u8, right_rank: u8) -> Frag {
    let less = left_rank < right_rank;
    let eq = left_rank == right_rank;
    let t = match op {
        BinOp::Eq => eq,
        BinOp::Ne => !eq,
        BinOp::Lt => less,
        BinOp::Le => less || eq,
        BinOp::Gt => !less && !eq,
        _ => !less || eq,
    };
    Frag::lit(if t { "TRUE" } else { "FALSE" })
}

fn compare(op: BinOp, l: &Val, r: &Val) -> Frag {
    let (rl, rr) = (rank(l.ty), rank(r.ty));
    if rl == rr {
        return match rl {
            0 => ord(op, num(l).0, num(r).0),
            1 => ord(
                op,
                sql!["UPPER(", text(l), ")"],
                sql!["UPPER(", text(r), ")"],
            ),
            _ => {
                let a = sql!["COALESCE((", &l.v, "), FALSE)"];
                let b = sql!["COALESCE((", &r.v, "), FALSE)"];
                match op {
                    BinOp::Eq | BinOp::Ne => ord(op, a, b),
                    BinOp::Lt => sql!["((NOT (", a, ")) AND (", b, "))"],
                    BinOp::Le => sql!["((NOT (", a, ")) OR (", b, "))"],
                    BinOp::Gt => sql!["((", a, ") AND (NOT (", b, ")))"],
                    _ => sql!["((", a, ") OR (NOT (", b, ")))"],
                }
            }
        };
    }
    // number vs text: a blank number compares as '', a blank text as 0; otherwise number < text.
    if (rl == 0 && rr == 1) || (rl == 1 && rr == 0) {
        let (n, s, n_left) = if rl == 0 { (l, r, true) } else { (r, l, false) };
        let s_text = sql!["UPPER(", text(s), ")"];
        let blank_n = if n_left {
            ord(op, Frag::lit("''"), s_text)
        } else {
            ord(op, s_text, Frag::lit("''"))
        };
        let blank_s = if n_left {
            ord(op, num(n).0, Frag::lit("0.0"))
        } else {
            ord(op, Frag::lit("0.0"), num(n).0)
        };
        return sql![
            "CASE WHEN (",
            &n.v,
            ") IS NULL THEN ",
            blank_n,
            " WHEN (",
            &s.v,
            ") IS NULL THEN ",
            blank_s,
            " ELSE ",
            const_by_rank(op, rl, rr),
            " END"
        ];
    }
    const_by_rank(op, rl, rr)
}

pub(crate) struct Compiler<'a> {
    pub(crate) schema: &'a ColumnSchema,
    pub(crate) now: &'a NowContext,
    /// Set when compiling a data-tab column: whole-column aggregates and lookups are available.
    pub(crate) tab: Option<&'a crate::compile_tab::TabCtx<'a>>,
}

impl Compiler<'_> {
    pub(crate) fn expr(&self, e: &Expr) -> Result<Val, FormulaError> {
        match e {
            Expr::Number(n) => Ok(Val {
                v: Frag::trusted(crate::trino::double_literal(*n)),
                e: None,
                ty: SqlType::Double,
            }),
            Expr::Text(s) => Ok(Val {
                v: Frag::param(s.clone()),
                e: None,
                ty: SqlType::Varchar,
            }),
            Expr::Bool(b) => Ok(Val {
                v: Frag::lit(if *b { "TRUE" } else { "FALSE" }),
                e: None,
                ty: SqlType::Boolean,
            }),
            Expr::Blank => Ok(Val {
                v: Frag::lit("CAST(NULL AS DOUBLE)"),
                e: None,
                ty: SqlType::Double,
            }),
            Expr::RowCol(name) => {
                let col = self
                    .schema
                    .find(name)
                    .ok_or_else(|| FormulaError::UnknownColumn {
                        name: name.clone(),
                        start: 0,
                        end: 0,
                    })?;
                Ok(Val {
                    v: sql!["t.", Frag::ident(col.sql_name())],
                    e: col
                        .error_column
                        .as_ref()
                        .map(|c| sql!["t.", Frag::ident(c)]),
                    ty: col.ty,
                })
            }
            Expr::TableCol { .. } => Err(FormulaError::NeedsAggregate {
                func: "A whole column".to_string(),
            }),
            Expr::Unary { op, expr } => {
                let x = self.expr(expr)?;
                let (n, own) = num(&x);
                let v = match op {
                    UnOp::Minus => sql!["(-(", n, "))"],
                    UnOp::Percent => sql!["((", n, ") / 100.0)"],
                };
                Ok(Val {
                    v,
                    e: merge(vec![x.e, own]),
                    ty: SqlType::Double,
                })
            }
            Expr::Binary { op, left, right } => self.binary(*op, left, right),
            Expr::Call { func, args } => self.call(func, args),
        }
    }

    fn binary(&self, op: BinOp, left: &Expr, right: &Expr) -> Result<Val, FormulaError> {
        let l = self.expr(left)?;
        let r = self.expr(right)?;
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Power => {
                let (a, own_a) = num(&l);
                let (b, own_b) = num(&r);
                let mut own = vec![l.e.clone(), own_a, r.e.clone(), own_b];
                let v = match op {
                    BinOp::Add => sql!["((", a, ") + (", b, "))"],
                    BinOp::Sub => sql!["((", a, ") - (", b, "))"],
                    BinOp::Mul => sql!["((", a, ") * (", b, "))"],
                    BinOp::Div => {
                        let zero = sql!["(", b.clone(), ") = 0.0"];
                        let own_div = match right {
                            Expr::RowCol(name) => sql![
                                "CASE WHEN ",
                                zero.clone(),
                                " THEN ",
                                Frag::param(format!("{E_DIV_ZERO}{name}")),
                                " END"
                            ],
                            _ => own_error(zero.clone(), E_DIV_ZERO),
                        };
                        own.push(Some(own_div));
                        sql![
                            "CASE WHEN ",
                            zero,
                            " THEN 0.0 ELSE ((",
                            a,
                            ") / (",
                            b,
                            ")) END"
                        ]
                    }
                    _ => {
                        let bad = sql![
                            "((",
                            a.clone(),
                            ") = 0.0 AND (",
                            b.clone(),
                            ") = 0.0) OR NOT IS_FINITE(POWER((",
                            a.clone(),
                            "), (",
                            b.clone(),
                            ")))"
                        ];
                        own.push(Some(own_error(bad.clone(), E_OUT_OF_RANGE)));
                        sql![
                            "CASE WHEN ",
                            bad,
                            " THEN 0.0 ELSE POWER((",
                            a,
                            "), (",
                            b,
                            ")) END"
                        ]
                    }
                };
                // The result overflowed to ±Infinity (1e308*10): `#NUM!`, so ISERROR/IFERROR see it.
                if op != BinOp::Power {
                    own.push(Some(nonfinite_error(&v)));
                }
                Ok(Val {
                    v,
                    e: merge(own),
                    ty: SqlType::Double,
                })
            }
            BinOp::Concat => Ok(Val {
                v: sql!["((", text(&l), ") || (", text(&r), "))"],
                // NaN/±Infinity has no text form: an error, not the word 'NaN'.
                e: merge(vec![
                    l.e.clone(),
                    (l.ty == SqlType::Double).then(|| nonfinite_error(&l.v)),
                    r.e.clone(),
                    (r.ty == SqlType::Double).then(|| nonfinite_error(&r.v)),
                ]),
                ty: SqlType::Varchar,
            }),
            _ => Ok(Val {
                v: compare(op, &l, &r),
                e: merge(vec![l.e.clone(), r.e.clone()]),
                ty: SqlType::Boolean,
            }),
        }
    }

    fn args(&self, args: &[Expr]) -> Result<Vec<Val>, FormulaError> {
        args.iter().map(|a| self.expr(a)).collect()
    }

    fn num_fn(&self, args: &[Expr], f: impl Fn(&[Frag]) -> Frag) -> Result<Val, FormulaError> {
        let vals = self.args(args)?;
        let mut errs = Vec::new();
        let mut nums = Vec::new();
        for v in &vals {
            errs.push(v.e.clone());
            let (n, own) = num(v);
            errs.push(own);
            nums.push(n);
        }
        Ok(Val {
            v: f(&nums),
            e: merge(errs),
            ty: SqlType::Double,
        })
    }

    fn text_fn(
        &self,
        args: &[Expr],
        ty: SqlType,
        f: impl Fn(&[Frag]) -> Frag,
    ) -> Result<Val, FormulaError> {
        let vals = self.args(args)?;
        let mut errs = Vec::new();
        let mut parts = Vec::new();
        for (i, v) in vals.iter().enumerate() {
            errs.push(v.e.clone());
            if i == 0 {
                parts.push(text(v));
            } else {
                let (n, own) = num(v);
                errs.push(own);
                parts.push(n);
            }
        }
        Ok(Val {
            v: f(&parts),
            e: merge(errs),
            ty,
        })
    }

    fn round(&self, name: &str, args: &[Expr]) -> Result<Val, FormulaError> {
        let vals = self.args(args)?;
        let (x, own_x) = num(&vals[0]);
        let (d, own_d) = num(&vals[1]);
        let (xs, ds) = (finite(&x), finite(&d));
        let v = match name {
            "ROUND" => {
                let dec = int_digits(&ds, DEC_DIGITS.0, Frag::lit(DEC_DIGITS.1));
                let dbl = int_digits(&ds, DBL_DIGITS_LOW, Frag::lit("0.0"));
                sql![
                    "CASE WHEN ABS(",
                    xs.clone(),
                    ") >= 1e25 THEN CAST(ROUND(",
                    xs.clone(),
                    ", ",
                    dbl,
                    ") AS DOUBLE) ELSE CAST(ROUND(CAST(",
                    xs,
                    " AS DECIMAL(38,12)), ",
                    dec,
                    ") AS DOUBLE) END"
                ]
            }
            _ => {
                // An |x| >= 1e15 is already an integer: positive digits would only overflow `x * 10^digits`.
                let hi = sql![
                    "CASE WHEN ABS(",
                    xs.clone(),
                    ") >= 1e15 THEN 0.0 ELSE ",
                    Frag::lit(UP_DIGITS.1),
                    " END"
                ];
                let digits = int_digits(&ds, UP_DIGITS.0, hi);
                let f = if name == "ROUNDUP" { "CEIL" } else { "FLOOR" };
                sql![
                    "(SIGN(",
                    xs.clone(),
                    ") * ",
                    Frag::trusted(f.to_string()),
                    "(ABS(",
                    xs,
                    ") * POWER(10.0, ",
                    digits.clone(),
                    ")) / POWER(10.0, ",
                    digits,
                    "))"
                ]
            }
        };
        Ok(Val {
            v,
            e: merge(vec![
                vals[0].e.clone(),
                own_x,
                vals[1].e.clone(),
                own_d,
                Some(nonfinite_error(&x)),
                Some(nonfinite_error(&d)),
            ]),
            ty: SqlType::Double,
        })
    }

    pub(crate) fn call(&self, name: &'static str, args: &[Expr]) -> Result<Val, FormulaError> {
        let doc = registry::lookup(name).ok_or_else(|| FormulaError::UnknownFunction {
            name: name.to_string(),
            start: 0,
            end: 0,
        })?;
        if !doc.paths.contains(&registry::Path::Data) {
            return Err(FormulaError::CellOnlyFunction {
                name: doc.name.to_string(),
                start: 0,
                end: 0,
            });
        }
        let (min, max) = registry::arity(doc);
        if args.len() < min || max.is_some_and(|m| args.len() > m) {
            return Err(FormulaError::WrongArgs {
                func: name.to_string(),
                min,
                max,
                got: args.len(),
            });
        }
        if let Some(r) = self.tab_call(name, args) {
            return r;
        }
        if let Some(r) = self.extra_call(name, args) {
            return r;
        }
        match name {
            "IF" => {
                let c = self.expr(&args[0])?;
                let (cond, own_c) = boolean(&c);
                let t = self.expr(&args[1])?;
                let f = match args.get(2) {
                    Some(a) => self.expr(a)?,
                    None => Val {
                        v: Frag::lit("FALSE"),
                        e: None,
                        ty: SqlType::Boolean,
                    },
                };
                let (f, ty) = if args.len() == 2 && t.ty != SqlType::Boolean {
                    // No else branch: Excel shows FALSE; a typed column shows blank instead.
                    let blank = Val {
                        v: sql!["CAST(NULL AS ", Frag::trusted(t.ty.sql_name()), ")"],
                        e: None,
                        ty: t.ty,
                    };
                    (blank, t.ty)
                } else {
                    let ty = reconcile("IF", t.ty, f.ty)?;
                    (f, ty)
                };
                let branch_e = match (t.e.clone(), f.e.clone()) {
                    (None, None) => None,
                    (te, fe) => Some(sql![
                        "CASE WHEN (",
                        cond.clone(),
                        ") THEN ",
                        te.unwrap_or_else(|| Frag::lit(NULL_ERROR)),
                        " ELSE ",
                        fe.unwrap_or_else(|| Frag::lit(NULL_ERROR)),
                        " END"
                    ]),
                };
                Ok(Val {
                    v: sql![
                        "CASE WHEN (",
                        cond,
                        ") THEN ",
                        cast_to(&t, ty),
                        " ELSE ",
                        cast_to(&f, ty),
                        " END"
                    ],
                    e: merge(vec![c.e.clone(), own_c, branch_e]),
                    ty,
                })
            }
            "IFERROR" | "IFNA" => {
                let x = self.expr(&args[0])?;
                let fb = self.expr(&args[1])?;
                let Some(xe) = x.e.clone() else {
                    return Ok(x);
                };
                let caught = if name == "IFERROR" {
                    sql!["(", xe, ") IS NOT NULL"]
                } else {
                    sql!["STARTS_WITH((", xe, "), '#N/A')"]
                };
                let ty = reconcile(name, x.ty, fb.ty)?;
                let e = match (name, fb.e.clone()) {
                    ("IFERROR", None) => None,
                    ("IFERROR", Some(fe)) => {
                        Some(sql!["CASE WHEN ", caught.clone(), " THEN ", fe, " END"])
                    }
                    (_, fe) => Some(sql![
                        "CASE WHEN ",
                        caught.clone(),
                        " THEN ",
                        fe.unwrap_or_else(|| Frag::lit(NULL_ERROR)),
                        " ELSE ",
                        x.e.clone().unwrap_or_else(|| Frag::lit(NULL_ERROR)),
                        " END"
                    ]),
                };
                Ok(Val {
                    v: sql![
                        "CASE WHEN ",
                        caught,
                        " THEN ",
                        cast_to(&fb, ty),
                        " ELSE ",
                        cast_to(&x, ty),
                        " END"
                    ],
                    e,
                    ty,
                })
            }
            "ROUND" | "ROUNDUP" | "ROUNDDOWN" => self.round(name, args),
            "ABS" => self.num_fn(args, |n| sql!["ABS(", &n[0], ")"]),
            "INT" => self.num_fn(args, |n| sql!["FLOOR(", &n[0], ")"]),
            "MOD" => {
                let vals = self.args(args)?;
                let (a, own_a) = num(&vals[0]);
                let (b, own_b) = num(&vals[1]);
                let zero = sql!["(", b.clone(), ") = 0.0"];
                Ok(Val {
                    v: sql![
                        "CASE WHEN ",
                        zero.clone(),
                        " THEN 0.0 ELSE ((",
                        a.clone(),
                        ") - (",
                        b.clone(),
                        ") * FLOOR((",
                        a,
                        ") / (",
                        b,
                        "))) END"
                    ],
                    e: merge(vec![
                        vals[0].e.clone(),
                        own_a,
                        vals[1].e.clone(),
                        own_b,
                        Some(own_error(zero, E_DIV_ZERO)),
                    ]),
                    ty: SqlType::Double,
                })
            }
            "SUM" | "AVERAGE" | "MIN" | "MAX" => {
                if args.iter().any(|a| matches!(a, Expr::TableCol { .. })) {
                    return Err(FormulaError::NeedsAggregate {
                        func: name.to_string(),
                    });
                }
                if name == "SUM" {
                    return self.num_fn(args, |n| {
                        sql![
                            "(",
                            Frag::join(&n.iter().map(paren).collect::<Vec<_>>(), " + "),
                            ")"
                        ]
                    });
                }
                // Excel ignores blank arguments here (a blank is not 0 for a minimum or an average).
                let vals = self.args(args)?;
                let mut errs = Vec::new();
                let mut items = Vec::new();
                for v in &vals {
                    errs.push(v.e.clone());
                    let (n, own) = num(v);
                    errs.push(own);
                    items.push(sql![
                        "CASE WHEN (",
                        &v.v,
                        ") IS NULL THEN CAST(NULL AS DOUBLE) ELSE ",
                        n,
                        " END"
                    ]);
                }
                let present = sql![
                    "FILTER(ARRAY[",
                    Frag::join(&items, ", "),
                    "], x -> x IS NOT NULL)"
                ];
                let v = match name {
                    "MIN" => sql!["COALESCE(ARRAY_MIN(", present, "), 0.0)"],
                    "MAX" => sql!["COALESCE(ARRAY_MAX(", present, "), 0.0)"],
                    _ => {
                        errs.push(Some(own_error(
                            sql!["CARDINALITY(", present.clone(), ") = 0"],
                            E_DIV_ZERO,
                        )));
                        sql![
                            "COALESCE(REDUCE(",
                            present.clone(),
                            ", CAST(0 AS DOUBLE), (s, x) -> s + x, s -> s) / NULLIF(CARDINALITY(",
                            present,
                            "), 0), 0.0)"
                        ]
                    }
                };
                Ok(Val {
                    v,
                    e: merge(errs),
                    ty: SqlType::Double,
                })
            }
            "AND" | "OR" => {
                let vals = self.args(args)?;
                let mut errs = Vec::new();
                let mut bools = Vec::new();
                for v in &vals {
                    errs.push(v.e.clone());
                    let (b, own) = boolean(v);
                    errs.push(own);
                    // A blank logical cell is ignored (the neutral element), not FALSE.
                    let b = if v.ty == SqlType::Boolean {
                        let neutral = if name == "AND" { "TRUE" } else { "FALSE" };
                        sql!["COALESCE((", &v.v, "), ", Frag::lit(neutral), ")"]
                    } else {
                        b
                    };
                    bools.push(paren(&b));
                }
                let sep = if name == "AND" { " AND " } else { " OR " };
                Ok(Val {
                    v: sql!["(", Frag::join(&bools, sep), ")"],
                    e: merge(errs),
                    ty: SqlType::Boolean,
                })
            }
            "NOT" => {
                let x = self.expr(&args[0])?;
                let (b, own) = boolean(&x);
                Ok(Val {
                    v: sql!["(NOT (", b, "))"],
                    e: merge(vec![x.e.clone(), own]),
                    ty: SqlType::Boolean,
                })
            }
            "LEN" => self.text_fn(args, SqlType::Bigint, |p| {
                sql!["CAST(LENGTH(", &p[0], ") AS BIGINT)"]
            }),
            "UPPER" => self.text_fn(args, SqlType::Varchar, |p| sql!["UPPER(", &p[0], ")"]),
            "LOWER" => self.text_fn(args, SqlType::Varchar, |p| sql!["LOWER(", &p[0], ")"]),
            "TRIM" => self.text_fn(args, SqlType::Varchar, |p| {
                sql![
                    "REGEXP_REPLACE(REGEXP_REPLACE(REGEXP_REPLACE(",
                    &p[0],
                    ", ' +', ' '), '^ +', ''), ' +$', '')"
                ]
            }),
            "CONCAT" | "CONCATENATE" => {
                let vals = self.args(args)?;
                let parts: Vec<Frag> = vals.iter().map(|v| paren(&text(v))).collect();
                Ok(Val {
                    v: sql!["(", Frag::join(&parts, " || "), ")"],
                    e: merge(vals.iter().map(|v| v.e.clone()).collect()),
                    ty: SqlType::Varchar,
                })
            }
            "LEFT" | "RIGHT" => {
                let vals = self.args(args)?;
                let t = text(&vals[0]);
                let (raw, own) = match vals.get(1) {
                    Some(c) => num(c),
                    None => (Frag::lit("1.0"), None),
                };
                let n = finite(&raw);
                let neg = sql!["(", n.clone(), ") < 0.0"];
                let cnt = sql![
                    "CAST(FLOOR(LEAST(",
                    n,
                    ", ",
                    Frag::lit(MAX_TEXT_COUNT),
                    ")) AS BIGINT)"
                ];
                let v = if name == "LEFT" {
                    sql![
                        "CASE WHEN ",
                        neg.clone(),
                        " THEN '' ELSE SUBSTR(",
                        t,
                        ", 1, ",
                        cnt,
                        ") END"
                    ]
                } else {
                    sql![
                        "CASE WHEN ",
                        neg.clone(),
                        " THEN '' WHEN ",
                        cnt.clone(),
                        " = 0 THEN '' WHEN ",
                        cnt.clone(),
                        " >= LENGTH(",
                        t.clone(),
                        ") THEN ",
                        t.clone(),
                        " ELSE SUBSTR(",
                        t,
                        ", LENGTH(",
                        text(&vals[0]),
                        ") - ",
                        cnt,
                        " + 1) END"
                    ]
                };
                Ok(Val {
                    v,
                    e: merge(vec![
                        vals[0].e.clone(),
                        vals.get(1).and_then(|c| c.e.clone()),
                        own,
                        Some(nonfinite_error(&raw)),
                        Some(own_error(neg, E_BAD_VALUE)),
                    ]),
                    ty: SqlType::Varchar,
                })
            }
            "MID" => {
                let vals = self.args(args)?;
                let t = text(&vals[0]);
                let (raw_s, own_s) = num(&vals[1]);
                let (raw_l, own_l) = num(&vals[2]);
                let (s, l) = (finite(&raw_s), finite(&raw_l));
                let bad = sql!["(", s.clone(), ") < 1.0 OR (", l.clone(), ") < 0.0"];
                Ok(Val {
                    v: sql![
                        "CASE WHEN ",
                        bad.clone(),
                        " THEN '' ELSE SUBSTR(",
                        t,
                        ", CAST(FLOOR(LEAST(",
                        s,
                        ", ",
                        Frag::lit(MAX_TEXT_COUNT),
                        ")) AS BIGINT), CAST(FLOOR(LEAST(",
                        l,
                        ", ",
                        Frag::lit(MAX_TEXT_COUNT),
                        ")) AS BIGINT)) END"
                    ],
                    e: merge(vec![
                        vals[0].e.clone(),
                        vals[1].e.clone(),
                        vals[2].e.clone(),
                        own_s,
                        own_l,
                        Some(nonfinite_error(&raw_s)),
                        Some(nonfinite_error(&raw_l)),
                        Some(own_error(bad, E_BAD_VALUE)),
                    ]),
                    ty: SqlType::Varchar,
                })
            }
            "ISBLANK" | "ISNUMBER" | "ISTEXT" | "ISERROR" | "ISNA" => {
                let x = self.expr(&args[0])?;
                let v = match name {
                    "ISBLANK" => sql!["((", &x.v, ") IS NULL)"],
                    "ISNUMBER"
                        if x.ty.is_numeric()
                            || x.ty == SqlType::Date
                            || x.ty == SqlType::Timestamp =>
                    {
                        sql!["((", &x.v, ") IS NOT NULL)"]
                    }
                    "ISTEXT" if x.ty == SqlType::Varchar => sql!["((", &x.v, ") IS NOT NULL)"],
                    "ISERROR" => match &x.e {
                        Some(e) => sql!["((", e.clone(), ") IS NOT NULL)"],
                        None => Frag::lit("FALSE"),
                    },
                    "ISNA" => match &x.e {
                        Some(e) => sql!["COALESCE(STARTS_WITH((", e.clone(), "), '#N/A'), FALSE)"],
                        None => Frag::lit("FALSE"),
                    },
                    _ => Frag::lit("FALSE"),
                };
                // An error value is none of blank, number or text.
                let v = match (&x.e, name) {
                    (Some(e), "ISBLANK" | "ISNUMBER" | "ISTEXT") => {
                        sql!["((", e.clone(), ") IS NULL AND ", v, ")"]
                    }
                    _ => v,
                };
                let _ = is_numeric_like(x.ty);
                Ok(Val {
                    v,
                    e: None,
                    ty: SqlType::Boolean,
                })
            }
            "YEAR" | "MONTH" | "DAY" => {
                let x = self.expr(&args[0])?;
                let (func, blank) = match name {
                    "YEAR" => ("YEAR", "1900"),
                    "MONTH" => ("MONTH", "1"),
                    _ => ("DAY", "0"),
                };
                let blank = Frag::trusted(blank.to_string());
                match x.ty {
                    SqlType::Date | SqlType::Timestamp => Ok(Val {
                        v: sql![
                            "COALESCE(CAST(",
                            Frag::trusted(func.to_string()),
                            "(",
                            &x.v,
                            ") AS BIGINT), ",
                            blank,
                            ")"
                        ],
                        e: x.e.clone(),
                        ty: SqlType::Bigint,
                    }),
                    _ => Ok(Val {
                        v: sql!["CAST(0 AS BIGINT)"],
                        e: merge(vec![x.e.clone(), Some(sql!["'", E_BAD_DATE, "'"])]),
                        ty: SqlType::Bigint,
                    }),
                }
            }
            "TODAY" => Ok(Val {
                v: sql![
                    "CAST(CAST(",
                    Frag::param(self.now.local_now.clone()),
                    " AS TIMESTAMP) AS DATE)"
                ],
                e: None,
                ty: SqlType::Date,
            }),
            "NOW" => Ok(Val {
                v: sql![
                    "CAST(",
                    Frag::param(self.now.local_now.clone()),
                    " AS TIMESTAMP)"
                ],
                e: None,
                ty: SqlType::Timestamp,
            }),
            // Published, but compiled by a later task (aggregates, lookups, remaining text/date functions).
            other => Err(FormulaError::UnknownFunction {
                name: other.to_string(),
                start: 0,
                end: 0,
            }),
        }
    }
}

/// Compiles one row formula. `params` binds `v_sql`'s placeholders followed by `e_sql`'s: emit `v` before `e`.
pub fn compile_row(
    ast: &Ast,
    schema: &ColumnSchema,
    now: &NowContext,
) -> Result<CompiledColumn, FormulaError> {
    let c = compile_frag(ast, schema, now, None)?;
    let mut params = c.v.params().to_vec();
    params.extend(c.e.params().iter().cloned());
    Ok(CompiledColumn {
        v_sql: c.v.sql().to_string(),
        e_sql: c.e.sql().to_string(),
        params,
        ty: c.ty,
        deps: c.deps,
    })
}

/// A compiled column as fragments, so a layer can splice it in with its parameters in text order.
pub(crate) struct RowFrag {
    pub(crate) v: Frag,
    pub(crate) e: Frag,
    pub(crate) ty: SqlType,
    pub(crate) deps: Vec<String>,
}

pub(crate) fn compile_frag(
    ast: &Ast,
    schema: &ColumnSchema,
    now: &NowContext,
    tab: Option<&crate::compile_tab::TabCtx<'_>>,
) -> Result<RowFrag, FormulaError> {
    let c = Compiler { schema, now, tab };
    let val = c.expr(&ast.root)?;
    // A cell with an error has no value: `1e308*10` is `#NUM!`, not `Infinity` beside it.
    let (v, e) = match val.e {
        Some(e) => (sql!["CASE WHEN (", &e, ") IS NULL THEN ", val.v, " END"], e),
        None => (val.v, Frag::lit(NULL_ERROR)),
    };
    if v.len() + e.len() > MAX_SQL_BYTES {
        return Err(FormulaError::TooLarge(Limit::SqlBytes));
    }
    let mut deps: Vec<String> = Vec::new();
    let own = tab.map(|t| t.input.tab_name.to_lowercase());
    ast.root.walk(&mut |x| match x {
        Expr::RowCol(name) => {
            if let Some(col) = schema.find(name) {
                if !deps.contains(&col.name) {
                    deps.push(col.name.clone());
                }
            }
        }
        Expr::TableCol { tab: t, col } if own.as_deref() == Some(&t.to_lowercase()) => {
            if let Some(col) = schema.find(col) {
                if !deps.contains(&col.name) {
                    deps.push(col.name.clone());
                }
            }
        }
        _ => {}
    });
    Ok(RowFrag {
        v,
        e,
        ty: val.ty,
        deps,
    })
}
