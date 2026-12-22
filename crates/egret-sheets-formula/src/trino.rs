//! Trino SQL building blocks. Identifiers are quoted here; user strings never pass through this module.

use crate::SqlType;

/// Quotes an identifier: `"` doubled, wrapped in `"`.
pub fn q_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A DOUBLE literal from a finite number. Non-finite numbers cannot come from the parser.
pub fn double_literal(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return "DOUBLE '0'".to_string();
    }
    format!("DOUBLE '{v}'")
}

/// Static SQL type name used in casts.
pub fn type_name(ty: SqlType) -> String {
    ty.sql_name()
}

/// Excel serial day 0 anchor. Serials below 61 sit one day later than the calendar offset (the 1900-02-29 bug);
/// we avoid it: serial 60 is an error, serials 1..59 map to 1900-01-01..1900-02-28.
pub const SERIAL_EPOCH: &str = "DATE '1899-12-30'";
pub const FIRST_REAL_MARCH: &str = "DATE '1900-03-01'";
