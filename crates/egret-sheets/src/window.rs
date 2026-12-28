//! First-screen window SQL and engine-value → cell tagging (spec §5, S0 §4.1).
//!
//! Numbers never pass through `f64` here: an engine decimal arrives as a JSON
//! string and is forwarded verbatim (scale kept), and a JSON number is written
//! from its own textual form.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use egret_core::ColumnMeta as EngineColumn;
use egret_query_api::{quote_ident, Engine};
use serde_json::Value;

use crate::dto::{Cell, ColumnMeta, ColumnType, SheetTab};

/// Offsets below this are the first screen, read without the boundary index.
///
/// Where the tab can be ordered (Trino, any orderable column) they are the first rows of the same
/// order as every later window. Otherwise they have none, so two statements over them may return
/// different rows (#1365): a client has to read them all with one `limit`, and no row follows them.
pub const FIRST_SCREEN_ROWS: u64 = 500;

/// The first screen of a source that cannot be ordered:
/// `SELECT <quoted columns> FROM <from>` with the dialect's LIMIT/OFFSET form.
pub fn first_window_sql(
    engine: Engine,
    from: &str,
    columns: &[String],
    offset: u64,
    limit: u32,
) -> String {
    let list = if columns.is_empty() {
        "*".to_string()
    } else {
        columns
            .iter()
            .map(|c| quote_ident(engine, c))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut sql = format!("SELECT {list} FROM {from}");
    match (engine, offset) {
        (_, 0) => sql.push_str(&format!("\nLIMIT {limit}")),
        (Engine::Trino, o) => sql.push_str(&format!("\nOFFSET {o}\nLIMIT {limit}")),
        (Engine::StarRocks, o) => sql.push_str(&format!("\nLIMIT {limit} OFFSET {o}")),
    }
    sql
}

pub(crate) fn base_type(engine_type: &str) -> String {
    let t = engine_type.trim().to_ascii_lowercase();
    match t.find('(') {
        Some(i) => {
            // `timestamp(3) with time zone` → `timestamp with time zone`
            let close = t[i..].find(')').map(|j| i + j + 1).unwrap_or(t.len());
            format!("{}{}", &t[..i], &t[close..]).trim().to_string()
        }
        None => t,
    }
}

/// Whether the engine can `ORDER BY` a column of this type, and a boundary
/// literal can carry it. Map, json, array, row and the sketch types cannot.
pub fn is_orderable(engine_type: &str) -> bool {
    let t = base_type(engine_type);
    ![
        "map",
        "json",
        "array",
        "row",
        "hyperloglog",
        "p4hyperloglog",
        "khyperloglog",
        "setdigest",
        "qdigest",
        "tdigest",
        // No literal can carry these safely: interval has two incompatible
        // families, the geo and prefix types have no ordering.
        "geometry",
        "sphericalgeography",
        "ipprefix",
        "interval year to month",
        "interval day to second",
    ]
    .iter()
    .any(|p| t == *p || t.starts_with(&format!("{p}(")) || t.starts_with(&format!("{p} ")))
}

/// The exact engine type a typed boundary literal is cast to, or `None` when
/// the type needs no cast. Built from a whitelist (`uuid`, `ipaddress`,
/// `time[(p)] [with time zone]`), never echoed from engine text.
pub(crate) fn cast_type(engine_type: &str) -> Option<String> {
    let t = engine_type.trim().to_ascii_lowercase();
    match base_type(&t).as_str() {
        "uuid" => return Some("uuid".into()),
        "ipaddress" => return Some("ipaddress".into()),
        _ => {}
    }
    let tz = match base_type(&t).as_str() {
        "time" => "",
        "time with time zone" => " with time zone",
        _ => return None,
    };
    match t.find('(') {
        None => Some(format!("time{tz}")),
        Some(i) => {
            let p = t[i + 1..].split(')').next()?;
            (!p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| format!("time({p}){tz}"))
        }
    }
}

/// A typed literal is renderable only for a whitelisted cast type and a value
/// made of the characters that type can contain.
pub(crate) fn typed_literal_is_safe(ty: &str, value: &str) -> bool {
    if cast_type(ty).as_deref() != Some(ty) || value.len() > 64 {
        return false;
    }
    let ok: fn(u8) -> bool = if ty == "uuid" {
        |b| b.is_ascii_hexdigit() || b == b'-'
    } else if ty == "ipaddress" {
        |b| b.is_ascii_hexdigit() || b == b':' || b == b'.'
    } else {
        |b| b.is_ascii_digit() || matches!(b, b':' | b'.' | b'+' | b'-' | b' ' | b'Z')
    };
    !value.is_empty() && value.bytes().all(ok)
}

/// Whether `value` is plain base64 text (no quote can hide in it).
pub(crate) fn is_base64(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

/// Map an engine type name to the S0 cell tag.
pub fn column_type(engine_type: &str) -> ColumnType {
    let t = base_type(engine_type);
    match t.as_str() {
        "tinyint" | "smallint" | "integer" | "int" | "bigint" | "largeint" | "decimal"
        | "decimalv2" | "decimal32" | "decimal64" | "decimal128" | "decimal256" | "numeric"
        | "real" | "float" | "double" => ColumnType::N,
        "date" => ColumnType::D,
        "boolean" | "bool" => ColumnType::B,
        _ if t.starts_with("timestamp") || t == "datetime" => ColumnType::Ts,
        _ => ColumnType::S,
    }
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn number_cell(value: &Value) -> Cell {
    match value {
        Value::Number(n) => Cell::N {
            v: canonical_number(&n.to_string()),
        },
        Value::String(s) => {
            let t = s.trim();
            if matches!(t, "NaN" | "Infinity" | "-Infinity" | "+Infinity") {
                Cell::E {
                    v: "#NUM!".into(),
                    m: None,
                }
            } else if is_decimal_text(t) {
                Cell::N {
                    v: canonical_number(t),
                }
            } else {
                Cell::S { v: s.clone() }
            }
        }
        other => Cell::S { v: text_of(other) },
    }
}

/// Drop a leading `+`: `+5` and `5` are the same cell value.
fn canonical_number(t: &str) -> String {
    t.strip_prefix('+').unwrap_or(t).to_string()
}

/// `-?digits(.digits)?([eE][+-]?digits)?` — what an engine writes for a number.
fn is_decimal_text(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        i += 1;
    }
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - int_start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - f;
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
            i += 1;
        }
        let e = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == e {
            return false;
        }
    }
    i == b.len()
}

fn bool_cell(value: &Value) -> Cell {
    match value {
        Value::Bool(b) => Cell::B { v: *b },
        Value::Number(n) if n.as_i64() == Some(0) => Cell::B { v: false },
        Value::Number(n) if n.as_i64() == Some(1) => Cell::B { v: true },
        Value::String(s) if s.eq_ignore_ascii_case("true") => Cell::B { v: true },
        Value::String(s) if s.eq_ignore_ascii_case("false") => Cell::B { v: false },
        other => Cell::S { v: text_of(other) },
    }
}

fn date_cell(value: &Value) -> Cell {
    match value {
        Value::String(s) if NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() => {
            Cell::D { v: s.clone() }
        }
        other => Cell::S { v: text_of(other) },
    }
}

/// Engine timestamp text → RFC 3339 UTC. Zoneless values are read as UTC.
/// Accepts `YYYY-MM-DD[ T]HH:MM:SS[.f…]` then nothing, `Z`, `UTC`, an offset
/// (`+07:00`, `+0700`, attached or after a space) or an IANA zone name.
fn parse_timestamp(s: &str) -> Option<String> {
    let s = s.trim();
    if s.len() < 19 || !s.is_char_boundary(10) {
        return None;
    }
    let (date, rest) = s.split_at(10);
    let rest = rest.strip_prefix(' ').or_else(|| rest.strip_prefix('T'))?;
    let time_len = rest
        .find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.'))
        .unwrap_or(rest.len());
    let (time, zone) = rest.split_at(time_len);
    // chrono reads at most nanoseconds; Trino may send up to picoseconds.
    let time = match time.split_once('.') {
        Some((hms, frac)) if frac.len() > 9 => format!("{hms}.{}", &frac[..9]),
        _ => time.to_string(),
    };
    let naive =
        NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%Y-%m-%d %H:%M:%S%.f").ok()?;
    let zone = zone.trim();
    let utc: DateTime<Utc> = if zone.is_empty() || zone == "Z" || zone == "UTC" {
        Utc.from_utc_datetime(&naive)
    } else if zone.starts_with('+') || zone.starts_with('-') {
        let offset = parse_offset(zone)?;
        offset
            .from_local_datetime(&naive)
            .single()?
            .with_timezone(&Utc)
    } else {
        let tz: chrono_tz::Tz = zone.parse().ok()?;
        tz.from_local_datetime(&naive)
            .earliest()?
            .with_timezone(&Utc)
    };
    Some(utc.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

fn parse_offset(z: &str) -> Option<FixedOffset> {
    let sign = if z.starts_with('-') { -1 } else { 1 };
    let digits: String = z[1..].chars().filter(|c| *c != ':').collect();
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (h, m) = match digits.len() {
        2 => (digits.parse::<i32>().ok()?, 0),
        4 => (
            digits[..2].parse::<i32>().ok()?,
            digits[2..].parse::<i32>().ok()?,
        ),
        _ => return None,
    };
    if h > 23 || m > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (h * 3600 + m * 60))
}

fn timestamp_cell(value: &Value) -> Cell {
    match value {
        Value::String(s) => match parse_timestamp(s) {
            Some(v) => Cell::Ts { v },
            None => Cell::S { v: s.clone() },
        },
        other => Cell::S { v: text_of(other) },
    }
}

/// Tag one engine value for a column of `engine_type`.
pub fn cell_for(engine_type: &str, value: &Value) -> Cell {
    if value.is_null() {
        return Cell::Null;
    }
    match column_type(engine_type) {
        ColumnType::N => number_cell(value),
        ColumnType::B => bool_cell(value),
        ColumnType::D => date_cell(value),
        ColumnType::Ts => timestamp_cell(value),
        ColumnType::S => Cell::S { v: text_of(value) },
    }
}

/// Tag one row, padding short rows with NULL and ignoring extra cells.
pub fn row_cells(columns: &[EngineColumn], row: &[Value]) -> Vec<Cell> {
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| row.get(i).map_or(Cell::Null, |v| cell_for(&c.ty, v)))
        .collect()
}

/// Columns of `open`: engine columns with their display label from the tab doc
/// and the viewer's mask flag (`masked[i]` for `columns[i]`; missing is unknown).
pub fn open_columns(
    columns: &[EngineColumn],
    tab: &SheetTab,
    masked: &[Option<bool>],
) -> Vec<ColumnMeta> {
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let label = tab
                .columns
                .iter()
                .find(|tc| tc.id == c.name)
                .and_then(|tc| tc.label.clone())
                .filter(|l| !l.trim().is_empty());
            ColumnMeta {
                id: c.name.clone(),
                title: label.unwrap_or_else(|| c.name.clone()),
                ty: column_type(&c.ty),
                key: false,
                masked: masked.get(i).copied().flatten(),
                calc: false,
                formula: None,
                error: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{ColumnFormat, FrozenConfig, TabColumn, TabKind, TabSource};
    use egret_core::ColumnMeta as EngineColumn;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn types_with_no_safe_boundary_literal_are_unorderable() {
        for t in [
            "interval day to second",
            "interval year to month",
            "geometry",
            "sphericalgeography",
            "ipprefix",
            "map(varchar, integer)",
        ] {
            assert!(!is_orderable(t), "{t}");
        }
        for t in [
            "uuid",
            "ipaddress",
            "time(3)",
            "time(6) with time zone",
            "varbinary",
            "bigint",
            "varchar(5)",
        ] {
            assert!(is_orderable(t), "{t}");
        }
    }

    #[test]
    fn cast_types_come_from_a_whitelist() {
        assert_eq!(cast_type("uuid").as_deref(), Some("uuid"));
        assert_eq!(cast_type("ipaddress").as_deref(), Some("ipaddress"));
        assert_eq!(cast_type("time(3)").as_deref(), Some("time(3)"));
        assert_eq!(cast_type("time").as_deref(), Some("time"));
        assert_eq!(
            cast_type("time(6) with time zone").as_deref(),
            Some("time(6) with time zone")
        );
        assert_eq!(cast_type("time(x)"), None);
        assert_eq!(cast_type("varchar"), None);
        assert_eq!(cast_type("timestamp(3)"), None);
    }

    #[test]
    fn first_window_sql_quotes_columns_and_orders_limit_offset_per_dialect() {
        let cols = vec!["select".to_string(), "a\"b".to_string()];
        let trino0 = first_window_sql(
            Engine::Trino,
            "\"iceberg\".\"sales\".\"orders\"",
            &cols,
            0,
            50,
        );
        assert_eq!(
            trino0,
            "SELECT \"select\", \"a\"\"b\" FROM \"iceberg\".\"sales\".\"orders\"\nLIMIT 50"
        );
        assert!(!trino0.contains("ORDER BY"));
        assert!(!trino0.contains("WHERE"));
        let trino100 = first_window_sql(Engine::Trino, "\"t\"", &["c".into()], 100, 25);
        assert_eq!(trino100, "SELECT \"c\" FROM \"t\"\nOFFSET 100\nLIMIT 25");
        let sr = first_window_sql(Engine::StarRocks, "`db`.`t`", &["c".into()], 30, 20);
        assert_eq!(sr, "SELECT `c` FROM `db`.`t`\nLIMIT 20 OFFSET 30");
    }

    #[test]
    fn engine_types_map_to_column_tags() {
        assert_eq!(column_type("bigint"), ColumnType::N);
        assert_eq!(column_type("decimal(12, 2)"), ColumnType::N);
        assert_eq!(column_type("double"), ColumnType::N);
        assert_eq!(column_type("date"), ColumnType::D);
        assert_eq!(column_type("timestamp(3) with time zone"), ColumnType::Ts);
        assert_eq!(column_type("datetime"), ColumnType::Ts);
        assert_eq!(column_type("boolean"), ColumnType::B);
        assert_eq!(column_type("varchar"), ColumnType::S);
    }

    #[test]
    fn decimal_string_keeps_exact_scale() {
        assert_eq!(
            cell_for("decimal(10, 2)", &json!("-0.10")),
            Cell::N { v: "-0.10".into() }
        );
        assert_eq!(cell_for("bigint", &json!(42)), Cell::N { v: "42".into() });
        assert_eq!(
            cell_for("double", &json!(-0.1)),
            Cell::N { v: "-0.1".into() }
        );
    }

    #[test]
    fn date_and_zoned_timestamps_are_tagged() {
        assert_eq!(
            cell_for("date", &json!("1995-03-14")),
            Cell::D {
                v: "1995-03-14".into()
            }
        );
        assert_eq!(
            cell_for(
                "timestamp(3) with time zone",
                &json!("2024-01-02 03:04:05.000 UTC")
            ),
            Cell::Ts {
                v: "2024-01-02T03:04:05Z".into()
            }
        );
        assert_eq!(
            cell_for("timestamp(3)", &json!("2024-01-02 03:04:05.123")),
            Cell::Ts {
                v: "2024-01-02T03:04:05.123Z".into()
            }
        );
        assert_eq!(
            cell_for(
                "timestamp with time zone",
                &json!("2024-01-02 10:04:05+07:00")
            ),
            Cell::Ts {
                v: "2024-01-02T03:04:05Z".into()
            }
        );
    }

    #[test]
    fn null_bool_and_text_cells() {
        assert_eq!(cell_for("bigint", &json!(null)), Cell::Null);
        assert_eq!(cell_for("boolean", &json!(true)), Cell::B { v: true });
        assert_eq!(
            cell_for("varchar", &json!("hi")),
            Cell::S { v: "hi".into() }
        );
    }

    #[test]
    fn rows_align_and_pad_missing_as_null() {
        let cols = vec![
            EngineColumn {
                name: "a".into(),
                ty: "bigint".into(),
            },
            EngineColumn {
                name: "b".into(),
                ty: "date".into(),
            },
        ];
        assert_eq!(
            row_cells(&cols, &[json!(7)]),
            vec![Cell::N { v: "7".into() }, Cell::Null]
        );
    }

    #[test]
    fn open_columns_apply_doc_labels_and_types() {
        let tab = SheetTab {
            key: "t1".into(),
            name: "Orders".into(),
            kind: TabKind::Data,
            source: Some(TabSource::Table {
                database_id: Uuid::nil(),
                catalog: "iceberg".into(),
                schema: "sales".into(),
                table: "orders".into(),
            }),
            calculated: Vec::new(),
            content: None,
            viz: None,
            objects: Vec::new(),
            columns: vec![TabColumn {
                id: "a".into(),
                label: Some("Amount".into()),
                hidden: false,
                width: 120,
                format: ColumnFormat::General,
            }],
            order: Vec::new(),
            frozen: FrozenConfig::default(),
            sort: Vec::new(),
            filters: Vec::new(),
        };
        let cols = vec![
            EngineColumn {
                name: "a".into(),
                ty: "decimal(12, 2)".into(),
            },
            EngineColumn {
                name: "email".into(),
                ty: "varchar".into(),
            },
        ];
        let meta = |id: &str, title: &str, ty, masked| ColumnMeta {
            id: id.into(),
            title: title.into(),
            ty,
            key: false,
            masked,
            calc: false,
            formula: None,
            error: None,
        };
        assert_eq!(
            open_columns(&cols, &tab, &[Some(false), Some(true)]),
            vec![
                meta("a", "Amount", ColumnType::N, Some(false)),
                meta("email", "email", ColumnType::S, Some(true)),
            ]
        );
        // A flag the caller could not give is unknown, never a guessed false.
        assert_eq!(
            open_columns(&cols, &tab, &[Some(false)]),
            vec![
                meta("a", "Amount", ColumnType::N, Some(false)),
                meta("email", "email", ColumnType::S, None),
            ]
        );
    }

    #[test]
    fn non_finite_and_odd_numbers_are_not_passed_as_n() {
        assert_eq!(
            cell_for("double", &json!("NaN")),
            Cell::E {
                v: "#NUM!".into(),
                m: None
            }
        );
        assert_eq!(
            cell_for("double", &json!("-Infinity")),
            Cell::E {
                v: "#NUM!".into(),
                m: None
            }
        );
        assert_eq!(
            cell_for("double", &json!("1.5E10")),
            Cell::N { v: "1.5E10".into() }
        );
        assert_eq!(
            cell_for(
                "decimal(38,0)",
                &json!("12345678901234567890123456789012345678")
            ),
            Cell::N {
                v: "12345678901234567890123456789012345678".into()
            }
        );
        // A string that is not a number is shown as text, never coerced.
        assert_eq!(
            cell_for("bigint", &json!("abc")),
            Cell::S { v: "abc".into() }
        );
        assert_eq!(cell_for("bigint", &json!("")), Cell::S { v: "".into() });
        assert_eq!(
            cell_for("decimal(5,2)", &json!("1.")),
            Cell::N { v: "1.".into() }
        );
        assert_eq!(
            cell_for("decimal(5,2)", &json!("1e")),
            Cell::S { v: "1e".into() }
        );
        // A leading `+` is dropped: `+5` and `5` are one value.
        assert_eq!(cell_for("bigint", &json!("+5")), Cell::N { v: "5".into() });
        assert_eq!(
            cell_for("double", &json!(" +1.5e+3 ")),
            Cell::N { v: "1.5e+3".into() }
        );
        assert_eq!(cell_for("double", &json!("-5")), Cell::N { v: "-5".into() });
        assert_eq!(
            cell_for("double", &json!("+Infinity")),
            Cell::E {
                v: "#NUM!".into(),
                m: None
            }
        );
    }

    #[test]
    fn named_zones_picoseconds_and_bad_timestamps() {
        assert_eq!(
            cell_for(
                "timestamp(3) with time zone",
                &json!("2024-01-02 10:04:05.000 Asia/Bangkok")
            ),
            Cell::Ts {
                v: "2024-01-02T03:04:05Z".into()
            }
        );
        assert_eq!(
            cell_for("timestamp(12)", &json!("2024-01-02 03:04:05.123456789012")),
            Cell::Ts {
                v: "2024-01-02T03:04:05.123456789Z".into()
            }
        );
        assert_eq!(
            cell_for("datetime", &json!("2024-01-02 03:04:05")),
            Cell::Ts {
                v: "2024-01-02T03:04:05Z".into()
            }
        );
        assert_eq!(
            cell_for(
                "timestamp with time zone",
                &json!("2024-01-02 03:04:05 -0130")
            ),
            Cell::Ts {
                v: "2024-01-02T04:34:05Z".into()
            }
        );
        assert_eq!(
            cell_for("timestamp", &json!("not a time")),
            Cell::S {
                v: "not a time".into()
            }
        );
        assert_eq!(
            cell_for(
                "timestamp with time zone",
                &json!("2024-01-02 03:04:05 Mars/Base")
            ),
            Cell::S {
                v: "2024-01-02 03:04:05 Mars/Base".into()
            }
        );
        assert_eq!(
            cell_for("date", &json!("1995-13-40")),
            Cell::S {
                v: "1995-13-40".into()
            }
        );
    }
}
