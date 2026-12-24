//! IFS, SWITCH and TEXT (the B2 gaps that belong to the data-tab compiler).

use crate::ast::Expr;
use crate::compile_row::{
    boolean, cast_to, finite, merge, num, own_error, reconcile, Compiler, Val, E_OUT_OF_RANGE,
    NULL_ERROR, SERIAL_EPOCH_TS,
};
use crate::errors::FormulaError;
use crate::params::Frag;
use crate::sql;
use crate::SqlType;

const E_NA: &str = "#N/A|not_found|";

/// How TEXT renders: a number with fixed decimals, or a date/time pattern in Joda syntax.
enum Format {
    Number {
        decimals: usize,
        grouping: bool,
        percent: bool,
    },
    Date(String),
}

/// Parses the supported subset of Excel format codes. Anything else is `None`.
fn parse_format(code: &str) -> Option<Format> {
    // Numbers: [#,##]0[.0…][%]
    let (body, percent) = match code.strip_suffix('%') {
        Some(b) => (b, true),
        None => (code, false),
    };
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    if (int == "0" || int == "#,##0")
        && frac.is_none_or(|f| !f.is_empty() && f.chars().all(|c| c == '0'))
    {
        return Some(Format::Number {
            decimals: frac.map_or(0, str::len),
            grouping: int == "#,##0",
            percent,
        });
    }
    // Dates: tokens in the Excel letters, separators from a short list.
    let lower = code.to_lowercase();
    let b: Vec<char> = lower.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut seen_hour = false;
    let mut any = false;
    while i < b.len() {
        let c = b[i];
        let run = b[i..].iter().take_while(|&&x| x == c).count();
        if lower[lower.char_indices().nth(i)?.0..].starts_with("am/pm") {
            out.push('a');
            i += 5;
            any = true;
            continue;
        }
        match (c, run) {
            ('y', 4) => out.push_str("yyyy"),
            ('y', 2) => out.push_str("yy"),
            ('m', 4) => out.push_str("MMMM"),
            ('m', 3) => out.push_str("MMM"),
            ('m', 1 | 2) => {
                // Minutes right after an hour or before seconds; months otherwise.
                let after_h = seen_hour;
                let before_s = b[i + run..].iter().find(|x| !":.".contains(**x)) == Some(&'s');
                let letter = if after_h || before_s { 'm' } else { 'M' };
                out.extend(std::iter::repeat_n(letter, run));
            }
            ('d', 4) => out.push_str("EEEE"),
            ('d', 3) => out.push_str("EEE"),
            ('d', 1 | 2) => out.extend(std::iter::repeat_n('d', run)),
            ('h', 1 | 2) => {
                seen_hour = true;
                let twelve = lower.contains("am/pm");
                out.extend(std::iter::repeat_n(if twelve { 'h' } else { 'H' }, run));
            }
            ('s', 1 | 2) => out.extend(std::iter::repeat_n('s', run)),
            ('-' | '/' | ':' | '.' | ',' | ' ', _) => {
                for _ in 0..run {
                    out.push(c);
                }
                i += run;
                continue;
            }
            _ => return None,
        }
        any = true;
        i += run;
    }
    any.then_some(Format::Date(out))
}

impl Compiler<'_> {
    /// `None` = not one of these functions.
    pub(crate) fn extra_call(
        &self,
        name: &'static str,
        args: &[Expr],
    ) -> Option<Result<Val, FormulaError>> {
        match name {
            "IFS" => Some(self.ifs(args)),
            "SWITCH" => Some(self.switch(args)),
            "TEXT" => Some(self.text_format(args)),
            _ => None,
        }
    }

    fn ifs(&self, args: &[Expr]) -> Result<Val, FormulaError> {
        if args.len() < 2 || !args.len().is_multiple_of(2) {
            return Err(FormulaError::WrongArgs {
                func: "IFS".to_string(),
                min: 2,
                max: None,
                got: args.len(),
            });
        }
        let mut arms = Vec::new();
        let mut ty: Option<SqlType> = None;
        for pair in args.chunks(2) {
            let c = self.expr(&pair[0])?;
            let v = self.expr(&pair[1])?;
            ty = Some(match ty {
                Some(t) => reconcile("IFS", t, v.ty)?,
                None => v.ty,
            });
            arms.push((c, v));
        }
        let ty = ty.expect("at least one arm");
        let mut v_arms = Vec::new();
        let mut e_arms = Vec::new();
        for (c, v) in &arms {
            let (cond, own_c) = boolean(c);
            if let Some(ce) = merge(vec![c.e.clone(), own_c]) {
                e_arms.push(sql!["WHEN (", &ce, ") IS NOT NULL THEN ", ce]);
            }
            v_arms.push(sql!["WHEN (", &cond, ") THEN ", cast_to(v, ty)]);
            e_arms.push(sql![
                "WHEN (",
                &cond,
                ") THEN ",
                v.e.clone().unwrap_or_else(|| Frag::lit(NULL_ERROR))
            ]);
        }
        Ok(Val {
            v: sql!["CASE ", Frag::join(&v_arms, " "), " END"],
            e: Some(sql![
                "CASE ",
                Frag::join(&e_arms, " "),
                " ELSE '",
                E_NA,
                "' END"
            ]),
            ty,
        })
    }

    fn switch(&self, args: &[Expr]) -> Result<Val, FormulaError> {
        if args.len() < 3 {
            return Err(FormulaError::WrongArgs {
                func: "SWITCH".to_string(),
                min: 3,
                max: None,
                got: args.len(),
            });
        }
        let subject = self.expr(&args[0])?;
        let rest = &args[1..];
        let (pairs, default) = if rest.len() % 2 == 1 {
            (&rest[..rest.len() - 1], Some(&rest[rest.len() - 1]))
        } else {
            (rest, None)
        };
        let default = default.map(|d| self.expr(d)).transpose()?;
        let mut arms = Vec::new();
        let mut ty = default.as_ref().map(|d| d.ty);
        for pair in pairs.chunks(2) {
            let m = self.expr(&pair[0])?;
            let r = self.expr(&pair[1])?;
            ty = Some(match ty {
                Some(t) => reconcile("SWITCH", t, r.ty)?,
                None => r.ty,
            });
            arms.push((m, r));
        }
        let ty = ty.expect("at least one result");
        let mut v_arms = Vec::new();
        let mut e_arms = Vec::new();
        for (m, r) in &arms {
            let eq = self.equals(&subject, m);
            v_arms.push(sql!["WHEN (", &eq, ") THEN ", cast_to(r, ty)]);
            e_arms.push(sql![
                "WHEN (",
                &eq,
                ") THEN ",
                r.e.clone().unwrap_or_else(|| Frag::lit(NULL_ERROR))
            ]);
        }
        let (v_else, e_else) = match &default {
            Some(d) => (
                cast_to(d, ty),
                d.e.clone().unwrap_or_else(|| Frag::lit(NULL_ERROR)),
            ),
            None => (
                sql!["CAST(NULL AS ", Frag::trusted(ty.sql_name()), ")"],
                sql!["'", E_NA, "'"],
            ),
        };
        Ok(Val {
            v: sql!["CASE ", Frag::join(&v_arms, " "), " ELSE ", v_else, " END"],
            e: merge(vec![
                subject.e.clone(),
                Some(sql![
                    "CASE ",
                    Frag::join(&e_arms, " "),
                    " ELSE ",
                    e_else,
                    " END"
                ]),
            ]),
            ty,
        })
    }

    /// SWITCH equality: same kind, text without case; a blank text is "" (spec §4.2).
    fn equals(&self, a: &Val, b: &Val) -> Frag {
        match (a.ty == SqlType::Varchar, b.ty == SqlType::Varchar) {
            (true, true) => sql![
                "UPPER(COALESCE((",
                &a.v,
                "), '')) = UPPER(COALESCE((",
                &b.v,
                "), ''))"
            ],
            (false, false) if a.ty == SqlType::Boolean || b.ty == SqlType::Boolean => {
                if a.ty == b.ty {
                    sql!["COALESCE((", &a.v, ") = (", &b.v, "), FALSE)"]
                } else {
                    Frag::lit("FALSE")
                }
            }
            (false, false) => {
                let (x, _) = num(a);
                let (y, _) = num(b);
                sql!["COALESCE((", x, ") = (", y, "), FALSE)"]
            }
            _ => Frag::lit("FALSE"),
        }
    }

    fn text_format(&self, args: &[Expr]) -> Result<Val, FormulaError> {
        let unsupported = || FormulaError::UnsupportedFormat {
            func: "TEXT".to_string(),
        };
        if args.len() != 2 {
            return Err(FormulaError::WrongArgs {
                func: "TEXT".to_string(),
                min: 2,
                max: Some(2),
                got: args.len(),
            });
        }
        // Only a literal format code is supported: a code read from a cell would be parsed at run time.
        let Expr::Text(code) = &args[1] else {
            return Err(unsupported());
        };
        let fmt = parse_format(code).ok_or_else(unsupported)?;
        let x = self.expr(&args[0])?;
        match fmt {
            Format::Number {
                decimals,
                grouping,
                percent,
            } => {
                let (n, own) = num(&x);
                let scaled = if percent {
                    sql!["(", n, ") * 100.0"]
                } else {
                    n
                };
                let pattern = format!("%{}.{decimals}f", if grouping { "," } else { "" });
                let formatted = sql![
                    "FORMAT('",
                    Frag::trusted(pattern),
                    "', ROUND(",
                    scaled,
                    ", ",
                    Frag::trusted(decimals.to_string()),
                    "))"
                ];
                let v = if percent {
                    sql!["(", formatted, ") || '%'"]
                } else {
                    formatted
                };
                Ok(Val {
                    v,
                    e: merge(vec![x.e.clone(), own]),
                    ty: SqlType::Varchar,
                })
            }
            Format::Date(pattern) => {
                let ts = match x.ty {
                    SqlType::Date | SqlType::Timestamp => sql!["CAST((", &x.v, ") AS TIMESTAMP)"],
                    _ => {
                        // A serial maps back through Excel's 1900 leap-day bug (serials below 60 sit one day
                        // later than the anchor); it is clamped to Excel's date range so the cast cannot raise.
                        let (n, _) = num(&x);
                        let n = sql!["LEAST(GREATEST(", finite(&n), ", 0.0), 2958465.0)"];
                        sql![
                            "DATE_ADD('second', CAST(ROUND((",
                            n.clone(),
                            ") * 86400.0) AS BIGINT) + CASE WHEN (",
                            n,
                            ") < 60.0 THEN 86400 ELSE 0 END, ",
                            SERIAL_EPOCH_TS,
                            ")"
                        ]
                    }
                };
                let (n, own) = num(&x);
                // A number NaN, infinite or outside Excel's date range (0 ..= 2958465) is `#NUM!`, not a
                // clamped year; the clamp above only keeps the cast from raising.
                let range = (x.ty != SqlType::Date && x.ty != SqlType::Timestamp).then(|| {
                    own_error(
                        sql![
                            "NOT IS_FINITE((",
                            n.clone(),
                            ")) OR (",
                            n.clone(),
                            ") < 0.0 OR (",
                            n,
                            ") >= 2958466.0"
                        ],
                        E_OUT_OF_RANGE,
                    )
                });
                let blank = sql!["(", &x.v, ") IS NULL"];
                Ok(Val {
                    v: sql![
                        "CASE WHEN ",
                        blank,
                        " THEN '' ELSE FORMAT_DATETIME(",
                        ts,
                        ", ",
                        Frag::param(pattern),
                        ") END"
                    ],
                    e: merge(vec![
                        x.e.clone(),
                        own.filter(|_| x.ty == SqlType::Varchar),
                        range,
                    ]),
                    ty: SqlType::Varchar,
                })
            }
        }
    }
}
