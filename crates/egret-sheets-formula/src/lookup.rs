//! Lookups between data tabs (spec §4.3, §8): exact match only (XLOOKUP, INDEX/MATCH and VLOOKUP with FALSE).
//!
//! `XLOOKUP(x, Tab[key], Tab[value], [if_not_found])` and `INDEX(Tab[value], MATCH(x, Tab[key], 0))` compile to a
//! `LEFT JOIN` on a normalised key against a sub-select that keeps only the first row per key by the order
//! column `__ord`, so duplicate keys never multiply the rows of the tab.

use crate::ast::Expr;
use crate::compile_row::{cast_to, merge, reconcile, Compiler, Val};
use crate::compile_tab::{qa, Join, KeyNorm};
use crate::errors::FormulaError;
use crate::params::Frag;
use crate::sql;
use crate::SqlType;

const E_NOT_FOUND: &str = "#N/A|not_found|";

fn unsupported(message: &'static str) -> FormulaError {
    FormulaError::Unsupported { message }
}

fn key_norm(ty: SqlType) -> KeyNorm {
    match ty {
        SqlType::Varchar => KeyNorm::Text,
        SqlType::Boolean => KeyNorm::Bool,
        other => KeyNorm::Number(other),
    }
}

fn same_kind(a: KeyNorm, b: KeyNorm) -> bool {
    matches!(
        (a, b),
        (KeyNorm::Number(_), KeyNorm::Number(_))
            | (KeyNorm::Text, KeyNorm::Text)
            | (KeyNorm::Bool, KeyNorm::Bool)
    )
}

fn is_number(e: &Expr, n: f64) -> bool {
    matches!(e, Expr::Number(x) if *x == n)
}

impl Compiler<'_> {
    pub(crate) fn lookup_call(
        &self,
        name: &'static str,
        args: &[Expr],
    ) -> Result<Val, FormulaError> {
        match name {
            "XLOOKUP" => {
                // match_mode 0 (exact) and search_mode 1 (first to last) are the only ones data tabs do.
                let plain = |i: usize, want: f64| {
                    args.get(i)
                        .is_none_or(|a| matches!(a, Expr::Blank) || is_number(a, want))
                };
                if !plain(4, 0.0) || !plain(5, 1.0) {
                    return Err(unsupported(
                        "On data tabs XLOOKUP finds exact matches only, first to last",
                    ));
                }
                let fallback = args.get(3).filter(|a| !matches!(a, Expr::Blank));
                self.exact_lookup(name, &args[0], &args[1], &args[2], fallback)
            }
            "INDEX" => {
                let shape = || {
                    unsupported(
                        "On data tabs INDEX works only as INDEX(Tab[column], MATCH(value, Tab[key], 0))",
                    )
                };
                let [ret, Expr::Call {
                    func: "MATCH",
                    args: m,
                }] = args
                else {
                    return Err(shape());
                };
                if m.len() != 3 || !is_number(&m[2], 0.0) {
                    return Err(shape());
                }
                self.exact_lookup(name, &m[0], &m[1], ret, None)
            }
            "MATCH" => Err(unsupported("On data tabs MATCH works only inside INDEX(…)")),
            "VLOOKUP" => {
                // A data-tab range is one column, so VLOOKUP(x, Tab[Key], 1, FALSE) returns the key itself;
                // it compiles exactly like XLOOKUP(x, Tab[Key], Tab[Key]).
                let exact = matches!(args.get(3), Some(a) if is_number(a, 0.0) || matches!(a, Expr::Bool(false)));
                if args.len() != 4 || !exact {
                    return Err(unsupported(
                        "On data tabs VLOOKUP finds exact matches only: end it with FALSE (or 0)",
                    ));
                }
                if !is_number(&args[2], 1.0) {
                    return Err(unsupported(
                        "On data tabs VLOOKUP looks in one column, so the column number must be 1; use XLOOKUP to return another column",
                    ));
                }
                self.exact_lookup(name, &args[0], &args[1], &args[1], None)
            }
            _ => Err(unsupported("This lookup is not available on data tabs")),
        }
    }

    fn exact_lookup(
        &self,
        func: &'static str,
        value: &Expr,
        key: &Expr,
        ret: &Expr,
        fallback: Option<&Expr>,
    ) -> Result<Val, FormulaError> {
        let ctx = self.tab_ctx().expect("tab context");
        let lv = self.expr(value)?;
        let key_r = self.range(key, func)?;
        let ret_r = self.range(ret, func)?;
        if key_r.own || ret_r.own {
            return Err(unsupported("Lookups need another data tab"));
        }
        if key_r.tab != ret_r.tab {
            return Err(FormulaError::Type {
                message: "The lookup column and the returned column must come from the same tab",
            });
        }
        let fb = fallback.map(|f| self.expr(f)).transpose()?;
        let ty = match &fb {
            Some(f) => reconcile(func, ret_r.col.ty, f.ty)?,
            None => ret_r.col.ty,
        };

        let kn = key_norm(key_r.col.ty);
        let outer_kn = key_norm(lv.ty);
        // Value and key of different kinds (text against numbers) never match.
        let matched: Option<(String, String)> = if same_kind(kn, outer_kn) {
            let outer = outer_kn.apply(&lv.v);
            let k = format!(
                "{}|{}|{}|{:?}",
                key_r.tab,
                key_r.col.name,
                outer.sql(),
                outer.params()
            );
            let mut joins = ctx.joins.borrow_mut();
            let found = joins.iter_mut().find_map(|j| match j {
                Join::Lookup {
                    alias,
                    key: jk,
                    returns,
                    ..
                } if *jk == k => Some((alias.clone(), returns)),
                _ => None,
            });
            let (alias, idx) = match found {
                Some((alias, returns)) => {
                    let idx = match returns.iter().position(|r| *r == ret_r.col.name) {
                        Some(i) => i,
                        None => {
                            returns.push(ret_r.col.name.clone());
                            returns.len() - 1
                        }
                    };
                    (alias, idx)
                }
                None => {
                    let alias = format!("j{}", joins.len() + 1);
                    let source = self.other_source(&key_r.tab).sql().to_string();
                    joins.push(Join::Lookup {
                        alias: alias.clone(),
                        key: k,
                        source,
                        key_cell: key_r.col.name.clone(),
                        key_norm: kn,
                        outer,
                        returns: vec![ret_r.col.name.clone()],
                    });
                    (alias, 0)
                }
            };
            Some((alias, format!("r{idx}")))
        } else {
            None
        };

        let found_v = |t: SqlType| -> Frag {
            let raw = match &matched {
                Some((a, c)) => qa(a, c),
                None => sql!["CAST(NULL AS ", Frag::trusted(ret_r.col.ty.sql_name()), ")"],
            };
            let tmp = Val {
                v: raw,
                e: None,
                ty: ret_r.col.ty,
            };
            cast_to(&tmp, t)
        };
        let miss = match &matched {
            Some((a, _)) => sql![qa(a, "__m"), " IS NULL"],
            None => Frag::lit("TRUE"),
        };
        let (v, e) = match fb {
            Some(f) => (
                sql![
                    "CASE WHEN ",
                    miss.clone(),
                    " THEN ",
                    cast_to(&f, ty),
                    " ELSE ",
                    found_v(ty),
                    " END"
                ],
                merge(vec![
                    lv.e.clone(),
                    f.e.clone()
                        .map(|fe| sql!["CASE WHEN ", miss, " THEN ", fe, " END"]),
                ]),
            ),
            None => (
                found_v(ty),
                merge(vec![
                    lv.e.clone(),
                    Some(sql!["CASE WHEN ", miss, " THEN '", E_NOT_FOUND, "' END"]),
                ]),
            ),
        };
        Ok(Val { v, e, ty })
    }
}
