//! Bounded keyset window SQL for data tabs (spec §6, S0 finding 1).
//!
//! The S0 spike measured two equivalent predicates on Trino 483: a row-value
//! comparison `(a, b) > (x, y)` stays in the scan filter and is evaluated per
//! row (~1.6 s CPU at 100M rows), while the expanded OR form
//! `a > x OR (a = x AND b > y)` is compiled to column filters (~0.4 s CPU).
//! Every builder here emits only the expanded OR form; a row-value predicate is
//! a regression (see the `never_emits_row_value` tests).
//!
//! Boundaries are rendered as literals, not bind parameters: the values come
//! from the boundary index the engine itself produced, and Trino cannot type a
//! `?` inside an `ORDER BY`-adjacent scan predicate. Filter *values* are bound
//! (`crate::filters`), never interpolated.

use std::fmt;

use serde::{Deserialize, Serialize};

/// One column of the window's total sort order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortKey {
    pub column: String,
    pub desc: bool,
    /// Whether the column can hold NULL; under `NULLS LAST` a nullable key needs
    /// an `OR column IS NULL` branch in every seek/upper predicate.
    pub nullable: bool,
}

/// A typed boundary value read from the boundary index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Literal {
    Null,
    Int(i64),
    /// Exact decimal kept as text; validated by [`is_valid_decimal`].
    Decimal(String),
    Text(String),
    /// `YYYY-MM-DD`.
    Date(String),
}

/// Why a window statement could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeekError {
    StepZero,
    EmptyKeys,
    BoundaryLengthMismatch { expected: usize, actual: usize },
    InvalidDecimal(String),
}

impl fmt::Display for SeekError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeekError::StepZero => write!(f, "step must be greater than 0"),
            SeekError::EmptyKeys => write!(f, "at least one sort key is required"),
            SeekError::BoundaryLengthMismatch { expected, actual } => {
                write!(f, "boundary has {actual} values for {expected} sort keys")
            }
            SeekError::InvalidDecimal(value) => write!(f, "invalid decimal literal: {value:?}"),
        }
    }
}

impl std::error::Error for SeekError {}

/// Quote an identifier for Trino/StarRocks, doubling embedded double quotes.
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn quote_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

const MAX_DECIMAL_LITERAL_LEN: usize = 40;

/// Whether `value` is an ASCII decimal (`-?[0-9]+(\.[0-9]+)?`, at most 40 chars).
pub(crate) fn is_valid_decimal(value: &str) -> bool {
    if value.len() > MAX_DECIMAL_LITERAL_LEN {
        return false;
    }
    let bytes = value.as_bytes();
    let mut index = 0;
    if bytes.first() == Some(&b'-') {
        index += 1;
    }
    let integer_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == integer_start {
        return false;
    }
    if index == bytes.len() {
        return true;
    }
    if bytes[index] != b'.' {
        return false;
    }
    index += 1;
    let fraction_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    index > fraction_start && index == bytes.len()
}

fn render_literal(literal: &Literal) -> String {
    match literal {
        Literal::Null => "NULL".to_string(),
        Literal::Int(value) => value.to_string(),
        Literal::Decimal(value) => value.clone(),
        Literal::Text(value) => quote_text(value),
        Literal::Date(value) => format!("DATE {}", quote_text(value)),
    }
}

fn order_by_clause(keys: &[SortKey]) -> String {
    keys.iter()
        .map(|key| {
            let direction = if key.desc { "DESC" } else { "ASC" };
            format!("{} {direction} NULLS LAST", quote_ident(&key.column))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn column_list(columns: &[String]) -> String {
    columns
        .iter()
        .map(|column| quote_ident(column))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `SELECT <columns> FROM <source> LIMIT <limit>` for the unsorted first screen.
pub fn first_screen_sql(source: &str, columns: &[String], limit: u32) -> String {
    format!(
        "SELECT {} FROM {source} LIMIT {limit}",
        column_list(columns)
    )
}

/// Boundary-index SQL: every `step`-th sort key in the window's order.
pub fn boundary_index_sql(source: &str, keys: &[SortKey], step: u64) -> Result<String, SeekError> {
    if step == 0 {
        return Err(SeekError::StepZero);
    }
    if keys.is_empty() {
        return Err(SeekError::EmptyKeys);
    }
    let key_columns = keys
        .iter()
        .map(|key| quote_ident(&key.column))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "SELECT {key_columns}, rn FROM (SELECT {key_columns}, row_number() OVER (ORDER BY {}) AS rn FROM {source}) AS b WHERE rn % {step} = 1",
        order_by_clause(keys)
    ))
}

struct Predicate {
    sql: String,
    top_level_or: bool,
}

fn greater_than_term(key: &SortKey, literal: &Literal) -> Option<String> {
    if matches!(literal, Literal::Null) {
        return None;
    }
    let column = quote_ident(&key.column);
    let comparison = if key.desc { "<" } else { ">" };
    let value = render_literal(literal);
    if key.nullable {
        Some(format!(
            "({column} {comparison} {value} OR {column} IS NULL)"
        ))
    } else {
        Some(format!("{column} {comparison} {value}"))
    }
}

fn equality_term(key: &SortKey, literal: &Literal) -> String {
    let column = quote_ident(&key.column);
    if matches!(literal, Literal::Null) {
        format!("{column} IS NULL")
    } else {
        format!("{column} = {}", render_literal(literal))
    }
}

fn predicate_from(keys: &[SortKey], after: &[Literal], index: usize) -> Predicate {
    let key = &keys[index];
    let literal = &after[index];
    let greater = greater_than_term(key, literal);
    if index + 1 == keys.len() {
        return Predicate {
            sql: greater.unwrap_or_else(|| "FALSE".to_string()),
            top_level_or: false,
        };
    }
    let rest = predicate_from(keys, after, index + 1);
    if rest.sql == "FALSE" {
        return Predicate {
            sql: greater.unwrap_or_else(|| "FALSE".to_string()),
            top_level_or: false,
        };
    }
    let rest_sql = if rest.top_level_or {
        format!("({})", rest.sql)
    } else {
        rest.sql
    };
    let equality = equality_term(key, literal);
    match greater {
        Some(greater) => Predicate {
            sql: format!("{greater} OR ({equality} AND {rest_sql})"),
            top_level_or: true,
        },
        None => Predicate {
            sql: format!("{equality} AND {rest_sql}"),
            top_level_or: false,
        },
    }
}

fn less_or_equal_predicate_from(keys: &[SortKey], before: &[Literal], index: usize) -> Predicate {
    let key = &keys[index];
    let literal = &before[index];
    let column = quote_ident(&key.column);
    if matches!(literal, Literal::Null) {
        if index + 1 == keys.len() {
            return Predicate {
                sql: "TRUE".to_string(),
                top_level_or: false,
            };
        }
        let rest = less_or_equal_predicate_from(keys, before, index + 1);
        if rest.sql == "TRUE" {
            return Predicate {
                sql: "TRUE".to_string(),
                top_level_or: false,
            };
        }
        let rest_sql = if rest.top_level_or {
            format!("({})", rest.sql)
        } else {
            rest.sql
        };
        return Predicate {
            sql: format!("{column} IS NOT NULL OR ({column} IS NULL AND {rest_sql})"),
            top_level_or: true,
        };
    }
    let value = render_literal(literal);
    let direct = if key.desc {
        format!("{column} >= {value}")
    } else {
        format!("{column} <= {value}")
    };
    if index + 1 == keys.len() {
        return Predicate {
            sql: direct,
            top_level_or: false,
        };
    }
    let rest = less_or_equal_predicate_from(keys, before, index + 1);
    if rest.sql == "TRUE" {
        return Predicate {
            sql: direct,
            top_level_or: false,
        };
    }
    let rest_sql = if rest.top_level_or {
        format!("({})", rest.sql)
    } else {
        rest.sql
    };
    let less = if key.desc {
        format!("{column} > {value}")
    } else {
        format!("{column} < {value}")
    };
    Predicate {
        sql: format!("{less} OR ({column} = {value} AND {rest_sql})"),
        top_level_or: true,
    }
}

fn leading_key_range(
    keys: &[SortKey],
    after: Option<&[Literal]>,
    before: Option<&[Literal]>,
) -> Option<String> {
    let key = &keys[0];
    let column = quote_ident(&key.column);
    let low = after.map(|boundary| &boundary[0]);
    let high = before.map(|boundary| &boundary[0]);
    if matches!(low, Some(Literal::Null)) {
        return Some(format!("{column} IS NULL"));
    }
    let low = low.filter(|literal| !matches!(literal, Literal::Null));
    let high = high.filter(|literal| !matches!(literal, Literal::Null));
    match (low, high) {
        (Some(low), Some(high)) => {
            let low_op = if key.desc { "<=" } else { ">=" };
            let high_op = if key.desc { ">=" } else { "<=" };
            Some(format!(
                "{column} {low_op} {} AND {column} {high_op} {}",
                render_literal(low),
                render_literal(high)
            ))
        }
        (Some(low), None) => {
            let low_op = if key.desc { "<=" } else { ">=" };
            if key.nullable {
                Some(format!(
                    "{column} {low_op} {} OR {column} IS NULL",
                    render_literal(low)
                ))
            } else {
                Some(format!("{column} {low_op} {}", render_literal(low)))
            }
        }
        (None, Some(high)) => {
            let high_op = if key.desc { ">=" } else { "<=" };
            Some(format!("{column} {high_op} {}", render_literal(high)))
        }
        (None, None) => None,
    }
}

fn validate_boundary(keys: &[SortKey], boundary: &[Literal]) -> Result<(), SeekError> {
    if boundary.len() != keys.len() {
        return Err(SeekError::BoundaryLengthMismatch {
            expected: keys.len(),
            actual: boundary.len(),
        });
    }
    for literal in boundary {
        if let Literal::Decimal(value) = literal {
            if !is_valid_decimal(value) {
                return Err(SeekError::InvalidDecimal(value.clone()));
            }
        }
    }
    Ok(())
}

/// Bounded keyset window.
///
/// `after` is an exclusive lower boundary and `before` an inclusive upper
/// boundary, both in `keys` order. `filter_sql` is a compiled filter fragment
/// (already `?`-parameterised) ANDed in front of the boundary clauses; the
/// caller passes its params to `execute_as_with_params`.
pub fn window_sql(
    source: &str,
    keys: &[SortKey],
    after: Option<&[Literal]>,
    before: Option<&[Literal]>,
    skip: u64,
    limit: u32,
    filter_sql: Option<&str>,
) -> Result<String, SeekError> {
    if keys.is_empty() {
        return Err(SeekError::EmptyKeys);
    }
    if let Some(boundary) = after {
        validate_boundary(keys, boundary)?;
    }
    if let Some(boundary) = before {
        validate_boundary(keys, boundary)?;
    }
    let mut clauses = Vec::new();
    if let Some(fragment) = filter_sql.filter(|sql| !sql.is_empty()) {
        clauses.push(format!("({fragment})"));
    }
    if let Some(boundary) = after {
        clauses.push(format!("({})", predicate_from(keys, boundary, 0).sql));
    }
    if let Some(boundary) = before {
        let upper = less_or_equal_predicate_from(keys, boundary, 0).sql;
        if upper != "TRUE" {
            clauses.push(format!("({upper})"));
        }
    }
    if let Some(range) = leading_key_range(keys, after, before) {
        clauses.push(format!("({range})"));
    }
    let mut sql = format!("SELECT * FROM {source}");
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    sql.push_str(" ORDER BY ");
    sql.push_str(&order_by_clause(keys));
    if skip > 0 {
        sql.push_str(&format!(" OFFSET {skip}"));
    }
    sql.push_str(&format!(" LIMIT {limit}"));
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(column: &str, desc: bool, nullable: bool) -> SortKey {
        SortKey {
            column: column.to_string(),
            desc,
            nullable,
        }
    }

    fn cols(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn quote_ident_escapes_double_quotes_and_dollar_columns() {
        assert_eq!(quote_ident("l_orderkey"), "\"l_orderkey\"");
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_ident("$path"), "\"$path\"");
    }

    #[test]
    fn first_screen_selects_columns_without_sort() {
        let sql = first_screen_sql(
            "iceberg.sales.orders",
            &cols(&["l_orderkey", "l_comment"]),
            200,
        );
        assert_eq!(
            sql,
            "SELECT \"l_orderkey\", \"l_comment\" FROM iceberg.sales.orders LIMIT 200"
        );
    }

    #[test]
    fn boundary_index_uses_row_number_and_step_filter() {
        let sql = boundary_index_sql(
            "iceberg.spike_r5.lineitem_100m",
            &[
                key("l_orderkey", false, false),
                key("l_linenumber", false, false),
            ],
            10_000,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT \"l_orderkey\", \"l_linenumber\", rn FROM (SELECT \"l_orderkey\", \"l_linenumber\", row_number() OVER (ORDER BY \"l_orderkey\" ASC NULLS LAST, \"l_linenumber\" ASC NULLS LAST) AS rn FROM iceberg.spike_r5.lineitem_100m) AS b WHERE rn % 10000 = 1"
        );
    }

    #[test]
    fn boundary_index_errors_on_step_zero_and_empty_keys() {
        let keys = [key("k1", false, false)];
        assert_eq!(boundary_index_sql("t", &keys, 0), Err(SeekError::StepZero));
        assert_eq!(boundary_index_sql("t", &[], 10), Err(SeekError::EmptyKeys));
    }

    #[test]
    fn window_one_key_ascending_has_bounds_and_never_row_value() {
        let keys = [key("k1", false, false)];
        let sql = window_sql("t", &keys, Some(&[Literal::Int(100)]), None, 0, 50, None).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"k1\" > 100) AND (\"k1\" >= 100) ORDER BY \"k1\" ASC NULLS LAST LIMIT 50"
        );
        assert!(!sql.contains("ROW("), "row-value comparison leaked: {sql}");
    }

    #[test]
    fn window_two_keys_ascending_uses_expanded_or_with_upper_bound() {
        let keys = [
            key("l_orderkey", false, false),
            key("l_linenumber", false, false),
        ];
        let sql = window_sql(
            "iceberg.spike_r5.lineitem_100m",
            &keys,
            Some(&[Literal::Int(10), Literal::Int(20)]),
            Some(&[Literal::Int(20), Literal::Int(30)]),
            5,
            200,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM iceberg.spike_r5.lineitem_100m WHERE (\"l_orderkey\" > 10 OR (\"l_orderkey\" = 10 AND \"l_linenumber\" > 20)) AND (\"l_orderkey\" < 20 OR (\"l_orderkey\" = 20 AND \"l_linenumber\" <= 30)) AND (\"l_orderkey\" >= 10 AND \"l_orderkey\" <= 20) ORDER BY \"l_orderkey\" ASC NULLS LAST, \"l_linenumber\" ASC NULLS LAST OFFSET 5 LIMIT 200"
        );
        assert!(!sql.contains("ROW("), "row-value comparison leaked: {sql}");
        assert!(
            !sql.contains("(\"l_orderkey\", \"l_linenumber\")"),
            "row-value comparison leaked: {sql}"
        );
    }

    #[test]
    fn window_three_keys_ascending_uses_expanded_or() {
        let keys = [
            key("k1", false, false),
            key("k2", false, false),
            key("k3", false, false),
        ];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(1), Literal::Int(2), Literal::Int(3)]),
            Some(&[Literal::Int(4), Literal::Int(5), Literal::Int(6)]),
            0,
            200,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"k1\" > 1 OR (\"k1\" = 1 AND (\"k2\" > 2 OR (\"k2\" = 2 AND \"k3\" > 3)))) AND (\"k1\" < 4 OR (\"k1\" = 4 AND (\"k2\" < 5 OR (\"k2\" = 5 AND \"k3\" <= 6)))) AND (\"k1\" >= 1 AND \"k1\" <= 4) ORDER BY \"k1\" ASC NULLS LAST, \"k2\" ASC NULLS LAST, \"k3\" ASC NULLS LAST LIMIT 200"
        );
        assert!(!sql.contains("ROW("), "row-value comparison leaked: {sql}");
    }

    #[test]
    fn window_mixed_directions_flip_comparisons_and_leading_range() {
        let keys = [key("k1", true, false), key("k2", false, false)];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(10), Literal::Int(5)]),
            Some(&[Literal::Int(4), Literal::Int(9)]),
            0,
            200,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"k1\" < 10 OR (\"k1\" = 10 AND \"k2\" > 5)) AND (\"k1\" > 4 OR (\"k1\" = 4 AND \"k2\" <= 9)) AND (\"k1\" <= 10 AND \"k1\" >= 4) ORDER BY \"k1\" DESC NULLS LAST, \"k2\" ASC NULLS LAST LIMIT 200"
        );
        assert!(!sql.contains("ROW("), "row-value comparison leaked: {sql}");
    }

    #[test]
    fn window_three_keys_mixed_directions() {
        let keys = [
            key("k1", true, false),
            key("k2", false, false),
            key("k3", true, false),
        ];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(10), Literal::Int(20), Literal::Int(30)]),
            Some(&[Literal::Int(5), Literal::Int(6), Literal::Int(7)]),
            0,
            200,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"k1\" < 10 OR (\"k1\" = 10 AND (\"k2\" > 20 OR (\"k2\" = 20 AND \"k3\" < 30)))) AND (\"k1\" > 5 OR (\"k1\" = 5 AND (\"k2\" < 6 OR (\"k2\" = 6 AND \"k3\" >= 7)))) AND (\"k1\" <= 10 AND \"k1\" >= 5) ORDER BY \"k1\" DESC NULLS LAST, \"k2\" ASC NULLS LAST, \"k3\" DESC NULLS LAST LIMIT 200"
        );
        assert!(!sql.contains("ROW("), "row-value comparison leaked: {sql}");
    }

    #[test]
    fn window_last_interval_admits_nulls_on_nullable_leading_key() {
        let keys = [key("k1", false, true), key("k2", false, false)];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(10), Literal::Int(20)]),
            None,
            0,
            100,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE ((\"k1\" > 10 OR \"k1\" IS NULL) OR (\"k1\" = 10 AND \"k2\" > 20)) AND (\"k1\" >= 10 OR \"k1\" IS NULL) ORDER BY \"k1\" ASC NULLS LAST, \"k2\" ASC NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn window_before_only_nullable_leading_key() {
        let keys = [key("k1", false, true)];
        let sql = window_sql("t", &keys, None, Some(&[Literal::Int(10)]), 0, 200, None).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"k1\" <= 10) AND (\"k1\" <= 10) ORDER BY \"k1\" ASC NULLS LAST LIMIT 200"
        );
    }

    #[test]
    fn window_unbounded_has_no_where() {
        let keys = [key("k1", false, false)];
        let sql = window_sql("t", &keys, None, None, 0, 10, None).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t ORDER BY \"k1\" ASC NULLS LAST LIMIT 10"
        );
    }

    #[test]
    fn window_places_compiled_filter_before_boundary_clauses() {
        let keys = [key("k1", false, false)];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(100)]),
            None,
            0,
            50,
            Some("\"status\" = ?"),
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"status\" = ?) AND (\"k1\" > 100) AND (\"k1\" >= 100) ORDER BY \"k1\" ASC NULLS LAST LIMIT 50"
        );
    }

    #[test]
    fn window_filter_without_boundary_is_the_only_clause() {
        let keys = [key("k1", false, false)];
        let sql = window_sql("t", &keys, None, None, 0, 10, Some("\"status\" = ?")).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"status\" = ?) ORDER BY \"k1\" ASC NULLS LAST LIMIT 10"
        );
    }

    #[test]
    fn window_renders_every_literal_kind() {
        let keys = [
            key("d", false, false),
            key("n", false, false),
            key("t", false, false),
        ];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[
                Literal::Date("1995-03-14".to_string()),
                Literal::Decimal("17.5".to_string()),
                Literal::Text("MAIL".to_string()),
            ]),
            None,
            0,
            10,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"d\" > DATE '1995-03-14' OR (\"d\" = DATE '1995-03-14' AND (\"n\" > 17.5 OR (\"n\" = 17.5 AND \"t\" > 'MAIL')))) AND (\"d\" >= DATE '1995-03-14') ORDER BY \"d\" ASC NULLS LAST, \"n\" ASC NULLS LAST, \"t\" ASC NULLS LAST LIMIT 10"
        );
    }

    #[test]
    fn window_errors_on_bad_lengths_empty_keys_and_invalid_decimal() {
        let keys = [key("k1", false, false), key("k2", false, false)];
        assert_eq!(
            window_sql("t", &[], None, None, 0, 10, None),
            Err(SeekError::EmptyKeys)
        );
        assert_eq!(
            window_sql("t", &keys, Some(&[Literal::Int(1)]), None, 0, 10, None),
            Err(SeekError::BoundaryLengthMismatch {
                expected: 2,
                actual: 1
            })
        );
        assert_eq!(
            window_sql(
                "t",
                &keys,
                None,
                Some(&[
                    Literal::Decimal("1; DROP TABLE x".to_string()),
                    Literal::Int(2)
                ]),
                0,
                10,
                None
            ),
            Err(SeekError::InvalidDecimal("1; DROP TABLE x".to_string()))
        );
    }

    #[test]
    fn decimal_validation_is_ascii_and_bounded() {
        for valid in ["0", "-17.5", "42", "0.0001"] {
            assert!(is_valid_decimal(valid), "{valid:?} must be accepted");
        }
        for invalid in [
            "1; DROP TABLE x",
            "1 OR 1=1",
            "1e5",
            "1.",
            ".5",
            "",
            "1\nDROP",
            "1.2.3",
            "-",
            "+1",
            "１２",
            "٣",
        ] {
            assert!(!is_valid_decimal(invalid), "{invalid:?} must be rejected");
        }
        assert!(is_valid_decimal(&"1".repeat(40)));
        assert!(!is_valid_decimal(&"1".repeat(41)));
    }
}
