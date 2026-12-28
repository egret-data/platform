//! Bounded keyset window SQL for data tabs (spec §6, S0 finding 1).
//!
//! **Trino only for S1.** These builders emit Trino 483 SQL; StarRocks rendering
//! is out of scope for S1 and is not attempted here. If StarRocks is added later
//! it needs its own dialect module rather than branching this one.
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

use crate::window;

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
///
/// `Decimal` and `Double` keep their text so no floating-point rounding is
/// introduced; validation rejects anything that is not a plain numeric literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Literal {
    Null,
    Bool(bool),
    Int(i64),
    /// Exact decimal kept as text; validated by [`is_valid_decimal`].
    Decimal(String),
    /// Double, including scientific notation; validated by [`is_valid_double`].
    Double(String),
    Text(String),
    /// `YYYY-MM-DD`.
    Date(String),
    /// `YYYY-MM-DD HH:MM:SS[.fff]`.
    Timestamp(String),
    /// A value of an engine type with no literal syntax of its own (uuid,
    /// ipaddress, time), rendered `CAST('value' AS ty)`. `ty` is built from a
    /// whitelist by [`crate::window::cast_type`], never copied from engine text.
    Typed {
        ty: String,
        value: String,
    },
    /// Base64 text of a varbinary value, rendered `from_base64('…')`.
    Binary(String),
}

/// Why a window statement could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeekError {
    /// The boundary step must be at least 2 (a step of 1 would index every row).
    StepTooSmall(u64),
    EmptyKeys,
    BoundaryLengthMismatch {
        expected: usize,
        actual: usize,
    },
    InvalidDecimal(String),
    InvalidDouble(String),
    InvalidTyped(String),
}

impl fmt::Display for SeekError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeekError::StepTooSmall(step) => write!(f, "step must be at least 2, got {step}"),
            SeekError::EmptyKeys => write!(f, "at least one sort key is required"),
            SeekError::BoundaryLengthMismatch { expected, actual } => {
                write!(f, "boundary has {actual} values for {expected} sort keys")
            }
            SeekError::InvalidDecimal(value) => write!(f, "invalid decimal literal: {value:?}"),
            SeekError::InvalidDouble(value) => write!(f, "invalid double literal: {value:?}"),
            SeekError::InvalidTyped(value) => write!(f, "invalid typed literal: {value:?}"),
        }
    }
}

impl std::error::Error for SeekError {}

/// Quote an identifier for Trino, doubling embedded double quotes.
pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn quote_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

const MAX_DECIMAL_LITERAL_LEN: usize = 40;
const MAX_DOUBLE_LITERAL_LEN: usize = 40;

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

/// Whether `value` is an ASCII double literal, including scientific notation.
///
/// `NaN` and the infinities are rejected: Trino accepts the text, but a boundary
/// key can never be one and rendering it would make the predicate meaningless.
pub(crate) fn is_valid_double(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_DOUBLE_LITERAL_LEN {
        return false;
    }
    let lowered = value.to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "nan" | "+nan" | "-nan" | "inf" | "+inf" | "-inf" | "infinity" | "+infinity" | "-infinity"
    ) {
        return false;
    }
    let bytes = value.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        index += 1;
    }
    let integer_start = index;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    let integer_digits = index - integer_start;
    let mut fraction_digits = 0;
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        let fraction_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        fraction_digits = index - fraction_start;
    }
    if integer_digits == 0 && fraction_digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

fn render_literal(literal: &Literal) -> String {
    match literal {
        Literal::Null => "NULL".to_string(),
        Literal::Bool(true) => "TRUE".to_string(),
        Literal::Bool(false) => "FALSE".to_string(),
        Literal::Int(value) => value.to_string(),
        Literal::Decimal(value) => value.clone(),
        Literal::Double(value) => value.clone(),
        Literal::Text(value) => quote_text(value),
        Literal::Date(value) => format!("DATE {}", quote_text(value)),
        Literal::Timestamp(value) => format!("TIMESTAMP {}", quote_text(value)),
        Literal::Typed { ty, value } => format!("CAST({} AS {ty})", quote_text(value)),
        Literal::Binary(value) => format!("from_base64({})", quote_text(value)),
    }
}

pub(crate) fn order_by_clause(keys: &[SortKey]) -> String {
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

/// Boundary-index SQL: every `step`-th sort key of the **filtered** window,
/// as `<keys…>, rn, total, dup`.
///
/// `dup` is how many rows tying the boundary row on every key come **before** it
/// (`row_number() - rank()` over the same ORDER BY, one sort pass): the window
/// seek reads from the first row of the tie run (`>= key`) and skips `dup` more.
///
/// The filter is applied inside the subquery, before `row_number()` and
/// `count(*) OVER ()`, so both the ordinal and the total are over the rows the
/// viewer actually sees. `filter_sql` carries `?` placeholders; the caller binds
/// its params when it runs the statement.
pub fn boundary_index_sql(
    source: &str,
    keys: &[SortKey],
    step: u64,
    filter_sql: Option<&str>,
) -> Result<String, SeekError> {
    boundary_index_sql_typed(source, keys, &[], step, filter_sql)
}

/// True for a temporal key whose value the engine client may round on the wire.
/// Trino answers `timestamp(6)`/`time(6)` cells at 3 digits (rounded) unless the
/// client sends `PARAMETRIC_DATETIME`; the shared connector does not, so those
/// keys are read back as text, which always carries the full precision.
fn is_temporal_key(engine_type: &str) -> bool {
    let t = engine_type.trim().to_ascii_lowercase();
    t.starts_with("timestamp") || t.starts_with("time")
}

/// [`boundary_index_sql`] that also reads each temporal key as `varchar`
/// (`key_types[i]` is the engine type of `keys[i]`; a missing type is left as is).
pub fn boundary_index_sql_typed(
    source: &str,
    keys: &[SortKey],
    key_types: &[String],
    step: u64,
    filter_sql: Option<&str>,
) -> Result<String, SeekError> {
    if step <= 1 {
        return Err(SeekError::StepTooSmall(step));
    }
    if keys.is_empty() {
        return Err(SeekError::EmptyKeys);
    }
    let key_columns = keys
        .iter()
        .map(|key| quote_ident(&key.column))
        .collect::<Vec<_>>()
        .join(", ");
    let mut inner = format!(
        "SELECT {key_columns}, row_number() OVER (ORDER BY {order}) AS rn, rank() OVER (ORDER BY {order}) AS rk, count(*) OVER () AS total FROM {source}",
        order = order_by_clause(keys)
    );
    if let Some(fragment) = filter_sql.filter(|sql| !sql.is_empty()) {
        inner.push_str(" WHERE (");
        inner.push_str(fragment);
        inner.push(')');
    }
    let projected = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            let column = quote_ident(&key.column);
            match key_types.get(i) {
                Some(ty) if is_temporal_key(ty) => format!("CAST({column} AS varchar) AS {column}"),
                _ => column,
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        "SELECT {projected}, rn, total, rn - rk AS dup FROM ({inner}) AS b WHERE rn % {step} = 1"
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

/// `col >= K` (`<=` descending) for the last key of an inclusive lower bound;
/// a NULL bound is exactly the NULL rows (NULLS LAST: nothing follows them).
fn at_or_after_term(key: &SortKey, literal: &Literal) -> String {
    let column = quote_ident(&key.column);
    if matches!(literal, Literal::Null) {
        return format!("{column} IS NULL");
    }
    let comparison = if key.desc { "<=" } else { ">=" };
    let value = render_literal(literal);
    if key.nullable {
        format!("({column} {comparison} {value} OR {column} IS NULL)")
    } else {
        format!("{column} {comparison} {value}")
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
        // The last key is inclusive: the bound row and its tie run are read, and
        // the caller skips the rows of the run that come before the window.
        return Predicate {
            sql: at_or_after_term(key, literal),
            top_level_or: false,
        };
    }
    let rest = predicate_from(keys, after, index + 1);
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

/// The first `limit` values of the leading key, in its order, reading no other column.
pub fn leading_values_sql(
    source: &str,
    leading: &SortKey,
    limit: usize,
    filter_sql: Option<&str>,
) -> String {
    let filter = match filter_sql.filter(|sql| !sql.is_empty()) {
        Some(filter) => format!(" WHERE ({filter})"),
        None => String::new(),
    };
    format!(
        "SELECT {} FROM {source}{filter} ORDER BY {} LIMIT {limit}",
        quote_ident(&leading.column),
        order_by_clause(std::slice::from_ref(leading))
    )
}

/// The rows whose leading key is not after `last`, in `keys` order. `last` is a value of that
/// column, never NULL (NULLs come last, so nothing is before them only).
pub fn up_to_leading(keys: &[SortKey], last: &Literal) -> Result<String, SeekError> {
    let leading = keys.get(..1).ok_or(SeekError::EmptyKeys)?;
    let last = std::slice::from_ref(last);
    validate_boundary(leading, last)?;
    Ok(leading_key_range(leading, None, Some(last)).unwrap_or_else(|| "TRUE".into()))
}

fn validate_boundary(keys: &[SortKey], boundary: &[Literal]) -> Result<(), SeekError> {
    if boundary.len() != keys.len() {
        return Err(SeekError::BoundaryLengthMismatch {
            expected: keys.len(),
            actual: boundary.len(),
        });
    }
    for literal in boundary {
        match literal {
            Literal::Decimal(value) if !is_valid_decimal(value) => {
                return Err(SeekError::InvalidDecimal(value.clone()));
            }
            Literal::Double(value) if !is_valid_double(value) => {
                return Err(SeekError::InvalidDouble(value.clone()));
            }
            Literal::Typed { ty, value } if !window::typed_literal_is_safe(ty, value) => {
                return Err(SeekError::InvalidTyped(value.clone()));
            }
            Literal::Binary(value) if !window::is_base64(value) => {
                return Err(SeekError::InvalidTyped(value.clone()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Bounded keyset window.
///
/// `from` is an **inclusive** lower boundary (the tie run it belongs to is read
/// whole, so a caller skips the run's earlier rows with `skip`) and `before` an
/// inclusive upper boundary, both in `keys` order. `filter_sql` is a compiled filter fragment
/// (already `?`-parameterised) ANDed in front of the boundary clauses; the
/// caller passes its params to `execute_as_with_params`.
pub fn window_sql(
    source: &str,
    keys: &[SortKey],
    from: Option<&[Literal]>,
    before: Option<&[Literal]>,
    skip: u64,
    limit: u32,
    filter_sql: Option<&str>,
) -> Result<String, SeekError> {
    if keys.is_empty() {
        return Err(SeekError::EmptyKeys);
    }
    if let Some(boundary) = from {
        validate_boundary(keys, boundary)?;
    }
    if let Some(boundary) = before {
        validate_boundary(keys, boundary)?;
    }
    let mut clauses = Vec::new();
    if let Some(fragment) = filter_sql.filter(|sql| !sql.is_empty()) {
        clauses.push(format!("({fragment})"));
    }
    if let Some(boundary) = from {
        clauses.push(format!("({})", predicate_from(keys, boundary, 0).sql));
    }
    if let Some(boundary) = before {
        let upper = less_or_equal_predicate_from(keys, boundary, 0).sql;
        if upper != "TRUE" {
            clauses.push(format!("({upper})"));
        }
    }
    if let Some(range) = leading_key_range(keys, from, before) {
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

    #[test]
    fn typed_boundaries_render_a_cast_to_the_exact_engine_type() {
        let keys = [key("id", false, false)];
        let uuid = Literal::Typed {
            ty: "uuid".into(),
            value: "123e4567-e89b-12d3-a456-426614174000".into(),
        };
        let sql = window_sql("t", &keys, Some(&[uuid]), None, 0, 10, None).unwrap();
        assert!(
            sql.contains("\"id\" >= CAST('123e4567-e89b-12d3-a456-426614174000' AS uuid)"),
            "{sql}"
        );
        let time = Literal::Typed {
            ty: "time(3)".into(),
            value: "12:34:56.789".into(),
        };
        let sql = window_sql("t", &keys, Some(&[time]), None, 0, 10, None).unwrap();
        assert!(sql.contains("CAST('12:34:56.789' AS time(3))"), "{sql}");
        let bin = Literal::Binary("AQID".into());
        let sql = window_sql("t", &keys, Some(&[bin]), None, 0, 10, None).unwrap();
        assert!(sql.contains("from_base64('AQID')"), "{sql}");
    }

    #[test]
    fn a_typed_boundary_that_could_carry_sql_is_refused() {
        let keys = [key("id", false, false)];
        for bad in [
            Literal::Typed {
                ty: "uuid".into(),
                value: "x') OR 1=1 --".into(),
            },
            Literal::Typed {
                ty: "uuid) OR 1=1 --".into(),
                value: "abc".into(),
            },
            Literal::Binary("QQ=='); DROP".into()),
        ] {
            assert!(
                matches!(
                    window_sql("t", &keys, Some(&[bad]), None, 0, 10, None),
                    Err(SeekError::InvalidTyped(_))
                ),
                "must refuse"
            );
        }
    }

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
    fn boundary_index_uses_row_number_step_and_filtered_total() {
        let sql = boundary_index_sql(
            "iceberg.sales.lineitem",
            &[
                key("l_orderkey", false, false),
                key("l_linenumber", false, false),
            ],
            10_000,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT \"l_orderkey\", \"l_linenumber\", rn, total, rn - rk AS dup FROM (SELECT \"l_orderkey\", \"l_linenumber\", row_number() OVER (ORDER BY \"l_orderkey\" ASC NULLS LAST, \"l_linenumber\" ASC NULLS LAST) AS rn, rank() OVER (ORDER BY \"l_orderkey\" ASC NULLS LAST, \"l_linenumber\" ASC NULLS LAST) AS rk, count(*) OVER () AS total FROM iceberg.sales.lineitem) AS b WHERE rn % 10000 = 1"
        );
    }

    #[test]
    fn temporal_boundary_keys_are_read_back_as_text_so_no_precision_is_lost() {
        let keys = [key("ts", false, false), key("id", false, false)];
        let types = ["timestamp(6)".to_string(), "bigint".to_string()];
        let sql = boundary_index_sql_typed("t", &keys, &types, 10, None).unwrap();
        assert!(
            sql.starts_with("SELECT CAST(\"ts\" AS varchar) AS \"ts\", \"id\", rn,"),
            "{sql}"
        );
        // The window ORDER BY inside still sorts the real column, not the text.
        assert!(
            sql.contains("ORDER BY \"ts\" ASC NULLS LAST, \"id\""),
            "{sql}"
        );
        for ty in [
            "time(6)",
            "time(6) with time zone",
            "timestamp(9) with time zone",
        ] {
            let sql =
                boundary_index_sql_typed("t", &keys[..1], &[ty.to_string()], 10, None).unwrap();
            assert!(sql.contains("CAST(\"ts\" AS varchar)"), "{ty}: {sql}");
        }
        let plain =
            boundary_index_sql_typed("t", &keys, &["date".into(), "bigint".into()], 10, None)
                .unwrap();
        assert!(!plain.contains("CAST("), "{plain}");
    }

    #[test]
    fn boundary_index_applies_the_filter_before_row_number_and_count() {
        let sql = boundary_index_sql(
            "iceberg.sales.orders",
            &[key("l_orderkey", false, false)],
            10_000,
            Some("\"status\" = ?"),
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT \"l_orderkey\", rn, total, rn - rk AS dup FROM (SELECT \"l_orderkey\", row_number() OVER (ORDER BY \"l_orderkey\" ASC NULLS LAST) AS rn, rank() OVER (ORDER BY \"l_orderkey\" ASC NULLS LAST) AS rk, count(*) OVER () AS total FROM iceberg.sales.orders WHERE (\"status\" = ?)) AS b WHERE rn % 10000 = 1"
        );
        let subquery_end = sql.find(") AS b").expect("subquery end");
        let filter_at = sql.find("WHERE (\"").expect("filter WHERE");
        let row_number_at = sql.find("row_number()").expect("row_number");
        assert!(
            filter_at > sql.find("FROM iceberg.sales.orders").expect("source"),
            "filter must constrain the source inside the subquery: {sql}"
        );
        assert!(
            filter_at < subquery_end && row_number_at < subquery_end,
            "the filter and row_number must be in the same subquery: {sql}"
        );
        assert!(
            sql.rfind(" WHERE ").expect("outer WHERE") > subquery_end,
            "only the outer step filter may follow the subquery: {sql}"
        );
        assert!(
            sql.contains("count(*) OVER () AS total"),
            "total must count the filtered rows: {sql}"
        );
    }

    #[test]
    fn boundary_index_rejects_step_one_and_zero_and_empty_keys() {
        let keys = [key("k1", false, false)];
        assert_eq!(
            boundary_index_sql("t", &keys, 0, None),
            Err(SeekError::StepTooSmall(0))
        );
        assert_eq!(
            boundary_index_sql("t", &keys, 1, None),
            Err(SeekError::StepTooSmall(1))
        );
        assert_eq!(
            boundary_index_sql("t", &[], 10, None),
            Err(SeekError::EmptyKeys)
        );
    }

    #[test]
    fn window_one_key_ascending_has_bounds_and_never_row_value() {
        let keys = [key("k1", false, false)];
        let sql = window_sql("t", &keys, Some(&[Literal::Int(100)]), None, 0, 50, None).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"k1\" >= 100) AND (\"k1\" >= 100) ORDER BY \"k1\" ASC NULLS LAST LIMIT 50"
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
            "iceberg.sales.lineitem",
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
            "SELECT * FROM iceberg.sales.lineitem WHERE (\"l_orderkey\" > 10 OR (\"l_orderkey\" = 10 AND \"l_linenumber\" >= 20)) AND (\"l_orderkey\" < 20 OR (\"l_orderkey\" = 20 AND \"l_linenumber\" <= 30)) AND (\"l_orderkey\" >= 10 AND \"l_orderkey\" <= 20) ORDER BY \"l_orderkey\" ASC NULLS LAST, \"l_linenumber\" ASC NULLS LAST OFFSET 5 LIMIT 200"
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
            "SELECT * FROM t WHERE (\"k1\" > 1 OR (\"k1\" = 1 AND (\"k2\" > 2 OR (\"k2\" = 2 AND \"k3\" >= 3)))) AND (\"k1\" < 4 OR (\"k1\" = 4 AND (\"k2\" < 5 OR (\"k2\" = 5 AND \"k3\" <= 6)))) AND (\"k1\" >= 1 AND \"k1\" <= 4) ORDER BY \"k1\" ASC NULLS LAST, \"k2\" ASC NULLS LAST, \"k3\" ASC NULLS LAST LIMIT 200"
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
            "SELECT * FROM t WHERE (\"k1\" < 10 OR (\"k1\" = 10 AND \"k2\" >= 5)) AND (\"k1\" > 4 OR (\"k1\" = 4 AND \"k2\" <= 9)) AND (\"k1\" <= 10 AND \"k1\" >= 4) ORDER BY \"k1\" DESC NULLS LAST, \"k2\" ASC NULLS LAST LIMIT 200"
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
            "SELECT * FROM t WHERE (\"k1\" < 10 OR (\"k1\" = 10 AND (\"k2\" > 20 OR (\"k2\" = 20 AND \"k3\" <= 30)))) AND (\"k1\" > 5 OR (\"k1\" = 5 AND (\"k2\" < 6 OR (\"k2\" = 6 AND \"k3\" >= 7)))) AND (\"k1\" <= 10 AND \"k1\" >= 5) ORDER BY \"k1\" DESC NULLS LAST, \"k2\" ASC NULLS LAST, \"k3\" DESC NULLS LAST LIMIT 200"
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
            "SELECT * FROM t WHERE ((\"k1\" > 10 OR \"k1\" IS NULL) OR (\"k1\" = 10 AND \"k2\" >= 20)) AND (\"k1\" >= 10 OR \"k1\" IS NULL) ORDER BY \"k1\" ASC NULLS LAST, \"k2\" ASC NULLS LAST LIMIT 100"
        );
    }

    #[test]
    fn window_lower_bound_on_the_last_key_is_inclusive_and_exactly_null_rows_for_null() {
        let keys = [key("a", false, false), key("b", true, true)];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(1), Literal::Int(5)]),
            None,
            3,
            10,
            None,
        )
        .unwrap();
        assert!(sql.contains("(\"b\" <= 5 OR \"b\" IS NULL)"), "{sql}");
        assert!(!sql.contains("\"b\" < 5"), "{sql}");
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Int(1), Literal::Null]),
            None,
            0,
            10,
            None,
        )
        .unwrap();
        assert!(sql.contains("\"a\" = 1 AND \"b\" IS NULL"), "{sql}");
    }

    #[test]
    fn window_nullable_key_null_boundary_keeps_later_keys() {
        let keys = [key("id", false, true), key("k2", false, false)];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[Literal::Null, Literal::Int(20)]),
            None,
            0,
            10,
            None,
        )
        .unwrap();
        assert!(
            sql.contains("\"id\" IS NULL AND \"k2\" >= 20"),
            "a NULL key boundary must stay NULL-safe: {sql}"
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
            "SELECT * FROM t WHERE (\"status\" = ?) AND (\"k1\" >= 100) AND (\"k1\" >= 100) ORDER BY \"k1\" ASC NULLS LAST LIMIT 50"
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
            "SELECT * FROM t WHERE (\"d\" > DATE '1995-03-14' OR (\"d\" = DATE '1995-03-14' AND (\"n\" > 17.5 OR (\"n\" = 17.5 AND \"t\" >= 'MAIL')))) AND (\"d\" >= DATE '1995-03-14') ORDER BY \"d\" ASC NULLS LAST, \"n\" ASC NULLS LAST, \"t\" ASC NULLS LAST LIMIT 10"
        );
    }

    #[test]
    fn window_renders_bool_timestamp_and_double_literals() {
        let keys = [
            key("b", false, false),
            key("ts", false, false),
            key("x", false, false),
        ];
        let sql = window_sql(
            "t",
            &keys,
            Some(&[
                Literal::Bool(true),
                Literal::Timestamp("2026-12-22 10:00:00".to_string()),
                Literal::Double("1.2e5".to_string()),
            ]),
            None,
            0,
            10,
            None,
        )
        .unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM t WHERE (\"b\" > TRUE OR (\"b\" = TRUE AND (\"ts\" > TIMESTAMP '2026-12-22 10:00:00' OR (\"ts\" = TIMESTAMP '2026-12-22 10:00:00' AND \"x\" >= 1.2e5)))) AND (\"b\" >= TRUE) ORDER BY \"b\" ASC NULLS LAST, \"ts\" ASC NULLS LAST, \"x\" ASC NULLS LAST LIMIT 10"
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
    fn window_rejects_nan_and_infinite_double_boundaries() {
        let keys = [key("x", false, false)];
        for invalid in ["NaN", "Inf", "-Infinity", "infinity"] {
            assert_eq!(
                window_sql(
                    "t",
                    &keys,
                    Some(&[Literal::Double(invalid.to_string())]),
                    None,
                    0,
                    10,
                    None
                ),
                Err(SeekError::InvalidDouble(invalid.to_string())),
                "{invalid:?} must be rejected"
            );
        }
        assert!(window_sql(
            "t",
            &keys,
            Some(&[Literal::Double("1.2e5".to_string())]),
            None,
            0,
            10,
            None
        )
        .is_ok());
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

    #[test]
    fn double_validation_accepts_scientific_and_rejects_specials() {
        for valid in ["0", "-1.5", "+2", "1.2e5", "-3E-2", ".5", "1."] {
            assert!(is_valid_double(valid), "{valid:?} must be accepted");
        }
        for invalid in [
            "NaN", "nan", "+NaN", "Inf", "-inf", "Infinity", "infinity", "", "1e", "e5", "1.2.3",
            "+", "1 OR 1=1", "１２",
        ] {
            assert!(!is_valid_double(invalid), "{invalid:?} must be rejected");
        }
        assert!(is_valid_double(&format!("1e{}", "1".repeat(30))));
        assert!(!is_valid_double(&"1".repeat(41)));
    }
}
