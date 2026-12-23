//! Compile a tab's filters to a `?`-parameterised SQL fragment (spec §5, §6;
//! decision S1-9).
//!
//! Filter values are caller data, so they are always bound parameters — the
//! statement carries placeholders and the values travel beside it to
//! `QueryExecPort::execute_as_with_params`. No filter value is ever rendered
//! into SQL text, so quotes, `;`, comments and wildcards cannot change the
//! statement. (The boundary literals in `crate::seek` are engine-produced index
//! keys, not caller text, and are validated separately.)

use std::collections::HashMap;

use egret_query_api::Param;

use crate::dto::{ColumnType, FilterOp, FilterSpec, StaleKind, ValidationError};
use crate::seek::quote_ident;
use crate::stale::{skipped, Compiled};

/// A compiled filter fragment and the values bound to its placeholders.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FilterClause {
    /// Predicates joined with ` AND `; each placeholder is `?`. Empty when there
    /// are no filters.
    pub sql: String,
    /// One value per `?`, in placeholder order.
    pub params: Vec<Param>,
}

impl FilterClause {
    pub fn is_empty(&self) -> bool {
        self.sql.is_empty()
    }
}

/// Compile `filters` against the tab's known columns and their types.
///
/// `columns` maps a source column id to its [`ColumnType`]. An unknown column,
/// a wrong value count, or a value that does not parse for the column type is a
/// 400 `invalid_input` naming the filter field (strict: a tab's read path uses
/// [`compile_with_calc`], which skips unknown columns).
pub fn compile(
    filters: &[FilterSpec],
    columns: &HashMap<String, ColumnType>,
) -> Result<FilterClause, ValidationError> {
    compile_strict_with_calc(filters, columns, &HashMap::new())
}

/// What a filter reads: a source column, or a calculated column's value, rank and error
/// (`<id>__v`, `<id>__s`, `<id>__e`; see `crate::calc`).
#[derive(Clone, Copy)]
enum Target<'a> {
    Source(&'a str),
    Calc(&'a str),
}

/// [`compile`] for a tab with calculated columns: `calc` maps a calculated column id to its type.
/// A source column of the same name wins. On a calculated column, value operators read the
/// value, `is_null`/`not_null` mean a blank cell (no value and no error) and `is_error` reads
/// the error (spec §4.3).
///
/// A filter naming neither a source nor a calculated column is **skipped** and reported in
/// `stale` (S4 spec §4.7): rows are not filtered by it and no SQL names its column. A wrong
/// value count or a value that does not parse is still a 400.
pub fn compile_with_calc(
    filters: &[FilterSpec],
    columns: &HashMap<String, ColumnType>,
    calc: &HashMap<String, ColumnType>,
) -> Result<Compiled<FilterClause>, ValidationError> {
    compile_inner(filters, columns, calc, true)
}

/// [`compile_with_calc`] that refuses an unknown column with a 400 naming `filters[i].column`
/// instead of skipping it: a viz's own filters keep the S3 behaviour.
pub fn compile_strict_with_calc(
    filters: &[FilterSpec],
    columns: &HashMap<String, ColumnType>,
    calc: &HashMap<String, ColumnType>,
) -> Result<FilterClause, ValidationError> {
    compile_inner(filters, columns, calc, false).map(|c| c.value)
}

fn compile_inner(
    filters: &[FilterSpec],
    columns: &HashMap<String, ColumnType>,
    calc: &HashMap<String, ColumnType>,
    skip_unknown: bool,
) -> Result<Compiled<FilterClause>, ValidationError> {
    let mut clauses = Vec::with_capacity(filters.len());
    let mut params = Vec::new();
    let mut stale = Vec::new();
    for (index, filter) in filters.iter().enumerate() {
        let (target, ty) = match columns.get(&filter.column) {
            Some(ty) => (Target::Source(&filter.column), *ty),
            None => match calc.get(&filter.column) {
                Some(ty) => (Target::Calc(&filter.column), *ty),
                None if skip_unknown => {
                    stale.push(skipped(StaleKind::Filter, &filter.column, index));
                    continue;
                }
                None => {
                    return Err(ValidationError::new(
                        format!("filters[{index}].column"),
                        format!("unknown column {:?}", filter.column),
                    ))
                }
            },
        };
        let (sql, mut bound) = compile_one(index, filter, target, ty)?;
        clauses.push(sql);
        params.append(&mut bound);
    }
    Ok(Compiled {
        value: FilterClause {
            sql: clauses.join(" AND "),
            params,
        },
        stale,
    })
}

fn compile_one(
    index: usize,
    filter: &FilterSpec,
    target: Target<'_>,
    ty: ColumnType,
) -> Result<(String, Vec<Param>), ValidationError> {
    let column = match target {
        Target::Source(name) => quote_ident(name),
        Target::Calc(id) => quote_ident(&crate::calc::value_alias(id)),
    };
    let values = filter.values.as_deref().unwrap_or(&[]);
    let wrong_count = || {
        ValidationError::new(
            format!("filters[{index}].values"),
            "wrong number of values for this operator",
        )
    };
    match filter.op {
        FilterOp::IsBlank => {
            if !values.is_empty() {
                return Err(wrong_count());
            }
            match target {
                // Rank 0 is a value; blanks (2) and errors (1) are the pivot's `(blank)` group.
                Target::Calc(id) => Ok((
                    format!("{} <> 0", quote_ident(&crate::calc::rank_alias(id))),
                    Vec::new(),
                )),
                Target::Source(_) => Ok((format!("{column} IS NULL"), Vec::new())),
            }
        }
        FilterOp::IsNull | FilterOp::NotNull => {
            if !values.is_empty() {
                return Err(wrong_count());
            }
            if let Target::Calc(id) = target {
                // Blank = rank 2: no value and no error.
                let rank = quote_ident(&crate::calc::rank_alias(id));
                let op = if filter.op == FilterOp::IsNull {
                    "="
                } else {
                    "<>"
                };
                return Ok((format!("{rank} {op} 2"), Vec::new()));
            }
            let keyword = if filter.op == FilterOp::IsNull {
                "IS NULL"
            } else {
                "IS NOT NULL"
            };
            Ok((format!("{column} {keyword}"), Vec::new()))
        }
        FilterOp::Contains | FilterOp::StartsWith => {
            if ty != ColumnType::S {
                return Err(ValidationError::new(
                    format!("filters[{index}].op"),
                    "contains/starts_with require a text column",
                ));
            }
            if values.len() != 1 {
                return Err(wrong_count());
            }
            let escaped = escape_like(&values[0]);
            let pattern = if filter.op == FilterOp::Contains {
                format!("%{escaped}%")
            } else {
                format!("{escaped}%")
            };
            Ok((
                format!("{column} LIKE ? ESCAPE '\\'"),
                vec![Param::Str(pattern)],
            ))
        }
        FilterOp::Eq | FilterOp::Ne | FilterOp::Lt | FilterOp::Le | FilterOp::Gt | FilterOp::Ge => {
            if values.len() != 1 {
                return Err(wrong_count());
            }
            let symbol = match filter.op {
                FilterOp::Eq => "=",
                FilterOp::Ne => "<>",
                FilterOp::Lt => "<",
                FilterOp::Le => "<=",
                FilterOp::Gt => ">",
                FilterOp::Ge => ">=",
                _ => unreachable!("matched above"),
            };
            let param = typed_value(index, 0, ty, &values[0])?;
            Ok((format!("{column} {symbol} ?"), vec![param]))
        }
        FilterOp::In | FilterOp::NotIn => {
            if values.is_empty() {
                return Err(wrong_count());
            }
            let placeholders = vec!["?"; values.len()].join(", ");
            let mut params = Vec::with_capacity(values.len());
            for (position, raw) in values.iter().enumerate() {
                params.push(typed_value(index, position, ty, raw)?);
            }
            let keyword = if filter.op == FilterOp::In {
                "IN"
            } else {
                "NOT IN"
            };
            Ok((format!("{column} {keyword} ({placeholders})"), params))
        }
        FilterOp::Between => {
            if values.len() != 2 {
                return Err(wrong_count());
            }
            let low = typed_value(index, 0, ty, &values[0])?;
            let high = typed_value(index, 1, ty, &values[1])?;
            Ok((format!("{column} BETWEEN ? AND ?"), vec![low, high]))
        }
        FilterOp::IsError => {
            if !values.is_empty() {
                return Err(wrong_count());
            }
            match target {
                Target::Calc(id) => Ok((
                    format!("{} IS NOT NULL", quote_ident(&crate::calc::error_alias(id))),
                    Vec::new(),
                )),
                // A source cell never holds an error value.
                Target::Source(_) => Ok(("FALSE".to_string(), Vec::new())),
            }
        }
    }
}

fn typed_value(
    index: usize,
    position: usize,
    ty: ColumnType,
    raw: &str,
) -> Result<Param, ValidationError> {
    let invalid = |message: &str| {
        ValidationError::new(format!("filters[{index}].values[{position}]"), message)
    };
    match ty {
        ColumnType::N => {
            if !crate::seek::is_valid_decimal(raw) {
                return Err(invalid("not a decimal number"));
            }
            Ok(Param::Decimal(raw.to_string()))
        }
        ColumnType::S => Ok(Param::Str(raw.to_string())),
        ColumnType::B => match raw {
            "true" | "1" => Ok(Param::Bool(true)),
            "false" | "0" => Ok(Param::Bool(false)),
            _ => Err(invalid("not a boolean")),
        },
        ColumnType::D => Ok(Param::Date(raw.to_string())),
        ColumnType::Ts => Ok(Param::Timestamp(raw.to_string())),
    }
}

fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns(pairs: &[(&str, ColumnType)]) -> HashMap<String, ColumnType> {
        pairs
            .iter()
            .map(|(name, ty)| (name.to_string(), *ty))
            .collect()
    }

    fn spec(column: &str, op: FilterOp, values: Option<&[&str]>) -> FilterSpec {
        FilterSpec {
            column: column.to_string(),
            op,
            values: values.map(|v| v.iter().map(|s| s.to_string()).collect()),
        }
    }

    #[test]
    fn is_blank_is_null_for_a_source_and_not_a_value_for_a_calculated_column() {
        let cols = columns(&[("s", ColumnType::S)]);
        let calc = columns(&[("c", ColumnType::S)]);
        let f = |column: &str| [spec(column, FilterOp::IsBlank, None)];
        assert_eq!(compile(&f("s"), &cols).unwrap().sql, "\"s\" IS NULL");
        // Rank 0 is a value; 1 (error) and 2 (blank) are both the pivot's blank group.
        let clause = compile_with_calc(&f("c"), &cols, &calc).unwrap().value;
        assert_eq!(clause.sql, "\"c__s\" <> 0");
        let with_value = [spec("s", FilterOp::IsBlank, Some(&["x"]))];
        assert!(compile(&with_value, &cols).is_err());
    }

    #[test]
    fn empty_filters_produce_an_empty_clause() {
        let clause = compile(&[], &columns(&[("c", ColumnType::S)])).unwrap();
        assert!(clause.is_empty());
        assert!(clause.params.is_empty());
    }

    #[test]
    fn equality_and_comparison_ops_bind_one_parameter() {
        let cols = columns(&[("s", ColumnType::S), ("n", ColumnType::N)]);
        let cases = [
            (FilterOp::Eq, "="),
            (FilterOp::Ne, "<>"),
            (FilterOp::Lt, "<"),
            (FilterOp::Le, "<="),
            (FilterOp::Gt, ">"),
            (FilterOp::Ge, ">="),
        ];
        for (op, symbol) in cases {
            let clause = compile(&[spec("n", op, Some(&["10"]))], &cols).unwrap();
            assert_eq!(clause.sql, format!("\"n\" {symbol} ?"), "op {op:?}");
            assert_eq!(
                clause.params,
                vec![Param::Decimal("10".into())],
                "op {op:?}"
            );
        }
    }

    #[test]
    fn in_and_not_in_bind_every_value() {
        let cols = columns(&[("s", ColumnType::S)]);
        let clause = compile(&[spec("s", FilterOp::In, Some(&["R", "A"]))], &cols).unwrap();
        assert_eq!(clause.sql, "\"s\" IN (?, ?)");
        assert_eq!(
            clause.params,
            vec![Param::Str("R".into()), Param::Str("A".into())]
        );

        let clause = compile(&[spec("s", FilterOp::NotIn, Some(&["R", "A", "N"]))], &cols).unwrap();
        assert_eq!(clause.sql, "\"s\" NOT IN (?, ?, ?)");
        assert_eq!(clause.params.len(), 3);
    }

    #[test]
    fn contains_and_starts_with_are_like_with_an_escaped_pattern() {
        let cols = columns(&[("s", ColumnType::S)]);
        let clause = compile(&[spec("s", FilterOp::Contains, Some(&["50%_x"]))], &cols).unwrap();
        assert_eq!(clause.sql, "\"s\" LIKE ? ESCAPE '\\'");
        assert_eq!(clause.params, vec![Param::Str("%50\\%\\_x%".into())]);

        let clause = compile(&[spec("s", FilterOp::StartsWith, Some(&["MAIL"]))], &cols).unwrap();
        assert_eq!(clause.sql, "\"s\" LIKE ? ESCAPE '\\'");
        assert_eq!(clause.params, vec![Param::Str("MAIL%".into())]);
    }

    #[test]
    fn contains_and_starts_with_reject_non_text_columns() {
        let cols = columns(&[
            ("n", ColumnType::N),
            ("d", ColumnType::D),
            ("ts", ColumnType::Ts),
            ("b", ColumnType::B),
        ]);
        for column in ["n", "d", "ts", "b"] {
            for op in [FilterOp::Contains, FilterOp::StartsWith] {
                let err = compile(&[spec(column, op, Some(&["x"]))], &cols).unwrap_err();
                assert_eq!(err.field, "filters[0].op", "column {column} op {op:?}");
                assert_eq!(err.code(), "invalid_input");
            }
        }
    }

    #[test]
    fn null_ops_carry_no_parameters() {
        let cols = columns(&[("s", ColumnType::S)]);
        let clause = compile(&[spec("s", FilterOp::IsNull, None)], &cols).unwrap();
        assert_eq!(clause.sql, "\"s\" IS NULL");
        assert!(clause.params.is_empty());

        let clause = compile(&[spec("s", FilterOp::NotNull, None)], &cols).unwrap();
        assert_eq!(clause.sql, "\"s\" IS NOT NULL");
        assert!(clause.params.is_empty());
    }

    #[test]
    fn is_error_on_a_source_column_is_false_with_no_parameters() {
        let cols = columns(&[("s", ColumnType::S), ("n", ColumnType::N)]);
        for column in ["s", "n"] {
            let clause = compile(&[spec(column, FilterOp::IsError, None)], &cols).unwrap();
            assert_eq!(clause.sql, "FALSE", "a source cell never holds an error");
            assert!(clause.params.is_empty());
        }
        let err = compile(&[spec("s", FilterOp::IsError, Some(&["x"]))], &cols).unwrap_err();
        assert_eq!(err.field, "filters[0].values");
    }

    #[test]
    fn between_binds_two_parameters() {
        let cols = columns(&[("n", ColumnType::N)]);
        let clause = compile(&[spec("n", FilterOp::Between, Some(&["1", "9"]))], &cols).unwrap();
        assert_eq!(clause.sql, "\"n\" BETWEEN ? AND ?");
        assert_eq!(
            clause.params,
            vec![Param::Decimal("1".into()), Param::Decimal("9".into())]
        );
    }

    #[test]
    fn values_are_typed_by_the_column() {
        let cols = columns(&[
            ("n", ColumnType::N),
            ("s", ColumnType::S),
            ("b", ColumnType::B),
            ("d", ColumnType::D),
            ("ts", ColumnType::Ts),
        ]);
        assert_eq!(
            compile(&[spec("n", FilterOp::Eq, Some(&["1.25"]))], &cols)
                .unwrap()
                .params,
            vec![Param::Decimal("1.25".into())]
        );
        assert_eq!(
            compile(&[spec("s", FilterOp::Eq, Some(&["MAIL"]))], &cols)
                .unwrap()
                .params,
            vec![Param::Str("MAIL".into())]
        );
        assert_eq!(
            compile(&[spec("b", FilterOp::Eq, Some(&["true"]))], &cols)
                .unwrap()
                .params,
            vec![Param::Bool(true)]
        );
        assert_eq!(
            compile(&[spec("d", FilterOp::Eq, Some(&["2026-12-22"]))], &cols)
                .unwrap()
                .params,
            vec![Param::Date("2026-12-22".into())]
        );
        assert_eq!(
            compile(
                &[spec("ts", FilterOp::Eq, Some(&["2026-12-22 10:00:00"]))],
                &cols
            )
            .unwrap()
            .params,
            vec![Param::Timestamp("2026-12-22 10:00:00".into())]
        );
    }

    #[test]
    fn multiple_filters_are_anded_in_document_order() {
        let cols = columns(&[("s", ColumnType::S), ("n", ColumnType::N)]);
        let clause = compile(
            &[
                spec("s", FilterOp::Eq, Some(&["MAIL"])),
                spec("n", FilterOp::Gt, Some(&["5"])),
            ],
            &cols,
        )
        .unwrap();
        assert_eq!(clause.sql, "\"s\" = ? AND \"n\" > ?");
        assert_eq!(
            clause.params,
            vec![Param::Str("MAIL".into()), Param::Decimal("5".into())]
        );
    }

    #[test]
    fn an_injection_shaped_value_stays_a_bound_parameter() {
        let cols = columns(&[("s", ColumnType::S)]);
        let clause = compile(
            &[spec("s", FilterOp::Eq, Some(&["'; DROP TABLE x; --"]))],
            &cols,
        )
        .unwrap();
        assert_eq!(clause.sql, "\"s\" = ?");
        assert!(
            !clause.sql.contains("DROP"),
            "value leaked into SQL: {}",
            clause.sql
        );
        assert_eq!(
            clause.params,
            vec![Param::Str("'; DROP TABLE x; --".into())]
        );
    }

    #[test]
    fn an_unknown_column_is_skipped_and_reported_and_the_rest_still_apply() {
        let cols = columns(&[("s", ColumnType::S)]);
        let filters = [
            spec("region", FilterOp::Eq, Some(&["N"])),
            spec("s", FilterOp::Eq, Some(&["keep"])),
        ];
        let out = compile_with_calc(&filters, &cols, &HashMap::new()).unwrap();
        assert_eq!(out.value.sql, "\"s\" = ?");
        assert_eq!(out.value.params, vec![Param::Str("keep".into())]);
        let stale: Vec<_> = out
            .stale
            .iter()
            .map(|r| (r.kind, r.column.as_str(), r.index))
            .collect();
        assert_eq!(stale, vec![(StaleKind::Filter, "region", Some(0))]);
        // A known column with a bad value is still a 400, never skipped.
        let bad = [spec("s", FilterOp::Eq, None)];
        assert!(compile_with_calc(&bad, &cols, &HashMap::new()).is_err());
        // The strict form keeps refusing the unknown column.
        let err = compile_strict_with_calc(&filters, &cols, &HashMap::new()).unwrap_err();
        assert_eq!(err.field, "filters[0].column");
    }

    #[test]
    fn unknown_column_is_invalid_input_naming_the_filter() {
        let cols = columns(&[("s", ColumnType::S)]);
        let err = compile(&[spec("nope", FilterOp::Eq, Some(&["x"]))], &cols).unwrap_err();
        assert_eq!(err.field, "filters[0].column");
        assert_eq!(err.code(), "invalid_input");
    }

    #[test]
    fn wrong_value_count_is_invalid_input() {
        let cols = columns(&[("s", ColumnType::S)]);
        assert!(compile(&[spec("s", FilterOp::Eq, None)], &cols).is_err());
        assert!(compile(&[spec("s", FilterOp::Eq, Some(&["a", "b"]))], &cols).is_err());
        assert!(compile(&[spec("s", FilterOp::In, Some(&[]))], &cols).is_err());
        assert!(compile(&[spec("s", FilterOp::Between, Some(&["a"]))], &cols).is_err());
        assert!(compile(
            &[spec("s", FilterOp::Between, Some(&["a", "b", "c"]))],
            &cols
        )
        .is_err());
        assert!(compile(&[spec("s", FilterOp::IsNull, Some(&["a"]))], &cols).is_err());
    }

    #[test]
    fn invalid_decimal_value_is_invalid_input() {
        let cols = columns(&[("n", ColumnType::N)]);
        let err = compile(&[spec("n", FilterOp::Gt, Some(&["1 OR 1=1"]))], &cols).unwrap_err();
        assert_eq!(err.field, "filters[0].values[0]");
        assert_eq!(err.code(), "invalid_input");
    }

    #[test]
    fn invalid_boolean_value_is_invalid_input() {
        let cols = columns(&[("b", ColumnType::B)]);
        assert!(compile(&[spec("b", FilterOp::Eq, Some(&["maybe"]))], &cols).is_err());
    }
}
