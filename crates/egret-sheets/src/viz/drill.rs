//! Drill-through (S3 spec §4.5, decision S3-10): the rows behind one pivot cell as a new data tab.
//!
//! The server owns bucket boundaries, so the browser does no date math: a date-grouped key becomes
//! `ge` the bucket start and `lt` the next bucket start (Trino's week is ISO, starting Monday;
//! quarters start in January, April, July and October). Every other key is `eq`, and a blank key
//! is `is_null` (`is_blank` on a calculated column, whose errors the pivot groups as blank).
//! Values only ever land in `FilterSpec.values`, which the S1 filter compiler binds as parameters; nothing here builds SQL, reads data or checks rights (the route does that).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use serde_json::Value;

use crate::dto::VizSource as DocVizSource;
use crate::dto::{
    Anchor, ColumnMeta, ColumnType, FilterOp, FilterSpec, SheetObject, SheetTab, TabKind,
    TableSize, WorkbookDoc,
};
use crate::filters;
use crate::sheet::model::fold_tab_name;

use super::{Labels, VizError, VizParams, MAX_COLUMNS_ZONE, MAX_ROWS_ZONE};

/// Audit action of a drill (spec §7.3): workbook, tab and field count, never a value.
pub const AUDIT_DRILL: &str = "sheet.drill";

/// A cell has at most this many keys: every row and column field of a pivot.
pub const MAX_KEYS: usize = MAX_ROWS_ZONE + MAX_COLUMNS_ZONE;

/// Longest key value accepted, in bytes. A pivot label longer than this is not a value a person
/// double-clicked; it only grows the doc the client saves.
pub const MAX_VALUE_BYTES: usize = 4096;

/// Longest tab name (Excel's limit, as for sheet tabs).
pub const MAX_NAME_CHARS: usize = 31;

/// Why a drill cannot be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrillError {
    /// A field the pivot or the cell names is not in the viewer's source tab.
    Viz(VizError),
    /// The tab is not a pivot tab.
    NotAPivot,
    /// The pivot's data tab is gone.
    SourceMissing,
    /// A key of the cell is a field of the source but not a row or column of the pivot.
    NotADimension(String),
    /// A key's value does not fit the field.
    BadValue(String),
    /// More keys than a pivot has rows and columns.
    TooManyKeys,
}

impl From<VizError> for DrillError {
    fn from(e: VizError) -> Self {
        DrillError::Viz(e)
    }
}

impl DrillError {
    /// The response `code` (spec §6.3).
    pub fn code(&self) -> &'static str {
        match self {
            DrillError::Viz(e) => e.code(),
            DrillError::SourceMissing => "viz_source_missing",
            _ => "invalid_input",
        }
    }

    /// The sentence for the user: labels and fixed words only, never a cell value.
    pub fn message(&self, columns: &[ColumnMeta], tab: &str) -> String {
        let labels = Labels::new("pivot", tab, columns);
        match self {
            DrillError::Viz(e) => e.message(&labels),
            DrillError::NotAPivot => "Drill-through works on pivot tabs.".to_string(),
            DrillError::SourceMissing => "The data tab this chart uses was deleted.".to_string(),
            DrillError::NotADimension(f) => {
                format!("{} is not a row or column of this pivot.", labels.label(f))
            }
            DrillError::BadValue(f) => format!("That value does not fit {}.", labels.label(f)),
            DrillError::TooManyKeys => {
                format!("A pivot cell has at most {MAX_KEYS} row and column fields.")
            }
        }
    }
}

/// The unsaved data tab behind one cell of pivot `pivot_key`.
///
/// `cell` maps the cell's row and column field ids to their values (`null` = blank); a total
/// leaves out the rolled-up fields. `columns` are the viewer's columns of the pivot's source tab
/// (types, labels, broken calculated columns). `tz` is the session's zone: a zoned timestamp key
/// is read as local time there before it is bucketed.
pub fn drill_tab(
    doc: &WorkbookDoc,
    pivot_key: &str,
    cell: &BTreeMap<String, Value>,
    columns: &[ColumnMeta],
    tz: Tz,
) -> Result<SheetTab, DrillError> {
    let (_, viz) = crate::doc::resolve_viz(doc, pivot_key)
        .filter(|(_, v)| v.viz_type == "pivot_table")
        .ok_or(DrillError::NotAPivot)?;
    let source = match &viz.source {
        DocVizSource::Tab(k) => crate::doc::resolve_source(doc, k).map(|s| s.to_data_tab()),
        _ => None,
    }
    .ok_or(DrillError::SourceMissing)?;
    let source = &source;
    let params: VizParams = serde_json::from_value(viz.params.clone())
        .map_err(|_| VizError::Unsupported("pivot params".into()))?;
    let spec = &params.spec;

    if cell.len() > MAX_KEYS {
        return Err(DrillError::TooManyKeys);
    }
    let mut dims: Vec<&str> = Vec::new();
    for d in spec.dimensions.iter().chain(&spec.columns) {
        if !dims.contains(&d.as_str()) {
            dims.push(d);
        }
    }
    let field = |id: &str| {
        columns
            .iter()
            .find(|c| c.id == id && !(c.calc && c.error.is_some()))
    };
    // A key or a pivot filter no field has first (a stale pivot is the likelier story), then a
    // real field that is not a row or column of this pivot. The pivot's own filters are strict,
    // as in its run (`plan::compile`): the drill tab opens through `plan_tab`, which skips a stale
    // filter (S4 §4.7), so copying one would open more rows than the cell counts.
    let mut missing: Vec<String> = Vec::new();
    for id in cell.keys().chain(viz.filters.iter().map(|f| &f.column)) {
        if field(id).is_none() && !missing.contains(id) {
            missing.push(id.clone());
        }
    }
    if !missing.is_empty() {
        return Err(VizError::FieldMissing(missing).into());
    }
    if let Some(key) = cell.keys().find(|k| !dims.contains(&k.as_str())) {
        return Err(DrillError::NotADimension(key.clone()));
    }
    let types = |calc: bool| -> HashMap<String, ColumnType> {
        columns
            .iter()
            .filter(|c| c.calc == calc && c.error.is_none())
            .map(|c| (c.id.clone(), c.ty))
            .collect()
    };
    filters::compile_strict_with_calc(&viz.filters, &types(false), &types(true))
        .map_err(|e| VizError::Unsupported(format!("{}: {}", e.field, e.message)))?;

    let mut filters = viz.filters.clone();
    let mut parts: Vec<String> = Vec::new();
    for dim in &dims {
        let Some(value) = cell.get(*dim) else {
            continue;
        };
        let col = field(dim).expect("checked above");
        if value.is_null() {
            // The pivot projects a calculated dimension's error as NULL, so its `(blank)` group
            // holds the error rows too: `is_blank` takes both, `is_null` would drop the errors.
            let op = if col.calc {
                FilterOp::IsBlank
            } else {
                FilterOp::IsNull
            };
            filters.push(FilterSpec {
                column: dim.to_string(),
                op,
                values: None,
            });
            parts.push("(blank)".to_string());
            continue;
        }
        let bad = || DrillError::BadValue(dim.to_string());
        let raw = scalar(value).ok_or_else(bad)?;
        if raw.len() > MAX_VALUE_BYTES {
            return Err(bad());
        }
        match spec.temporal_units.get(*dim) {
            Some(unit) => {
                if !matches!(col.ty, ColumnType::D | ColumnType::Ts) {
                    return Err(VizError::BadTemporalUnit(unit.clone()).into());
                }
                let unit =
                    Unit::parse(unit).ok_or_else(|| VizError::BadTemporalUnit(unit.clone()))?;
                let point = parse_point(&raw, tz).ok_or_else(bad)?;
                let start = unit.start(point.date());
                let next = unit.next(start).ok_or_else(bad)?;
                let fmt = |d: NaiveDate| match col.ty {
                    ColumnType::Ts => format!("{} 00:00:00", d.format("%Y-%m-%d")),
                    _ => d.format("%Y-%m-%d").to_string(),
                };
                filters.push(bound(dim, FilterOp::Ge, fmt(start)));
                filters.push(bound(dim, FilterOp::Lt, fmt(next)));
                parts.push(unit.label(start));
            }
            None => {
                if !fits(col.ty, &raw, tz) {
                    return Err(bad());
                }
                parts.push(display(&raw));
                filters.push(bound(dim, FilterOp::Eq, raw));
            }
        }
    }

    let base = if parts.is_empty() {
        format!("{} – All", source.name)
    } else {
        format!("{} – {}", source.name, parts.join(", "))
    };
    let key = fresh_key(doc);
    let name = unique_name(doc, &base);
    if doc.schema == 2 {
        // G3 C5: the same `SheetTab` DTO, but a sheet that holds one table filling it, so the
        // reply can be added to a schema-2 document as it is.
        let id = fresh_key_after(doc, &key);
        let shown = source.columns.iter().filter(|c| !c.hidden).count();
        return Ok(SheetTab {
            key,
            name: name.clone(),
            kind: TabKind::Sheet,
            source: None,
            calculated: Vec::new(),
            content: None,
            columns: Vec::new(),
            order: Vec::new(),
            frozen: Default::default(),
            sort: Vec::new(),
            filters: Vec::new(),
            viz: None,
            objects: vec![SheetObject::Table {
                id,
                name,
                anchor: Anchor { r: 0, c: 0 },
                size: TableSize {
                    rows: 15,
                    cols: shown.max(1) as u32,
                },
                fill_sheet: true,
                source: source.source.clone().ok_or(DrillError::SourceMissing)?,
                columns: source.columns.clone(),
                order: source.order.clone(),
                sort: source.sort.clone(),
                filters,
                calculated: source.calculated.clone(),
                frozen: source.frozen.clone(),
                styles: None,
                cond_formats: Vec::new(),
            }],
        });
    }
    Ok(SheetTab {
        key,
        name,
        kind: TabKind::Data,
        source: source.source.clone(),
        calculated: source.calculated.clone(),
        content: None,
        columns: source.columns.clone(),
        order: source.order.clone(),
        frozen: source.frozen.clone(),
        sort: source.sort.clone(),
        filters,
        viz: None,
        objects: Vec::new(),
    })
}

fn bound(column: &str, op: FilterOp, value: String) -> FilterSpec {
    FilterSpec {
        column: column.to_string(),
        op,
        values: Some(vec![value]),
    }
}

/// A JSON scalar as the text a filter value holds; objects and arrays are not keys.
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Whether `raw` is a value the S1 filter compiler accepts for `ty` (and one a key can hold).
fn fits(ty: ColumnType, raw: &str, tz: Tz) -> bool {
    match ty {
        ColumnType::S => true,
        ColumnType::N => crate::seek::is_valid_decimal(raw),
        ColumnType::B => matches!(raw, "true" | "false" | "1" | "0"),
        ColumnType::D => NaiveDate::parse_from_str(raw, "%Y-%m-%d").is_ok(),
        ColumnType::Ts => parse_point(raw, tz).is_some(),
    }
}

/// A key value as part of a tab name: control characters become spaces.
fn display(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A date or timestamp key as local time in `tz`. Accepts `YYYY-MM-DD`, a space- or
/// `T`-separated time with optional fraction, and an optional `Z`, offset or zone name.
fn parse_point(raw: &str, tz: Tz) -> Option<NaiveDateTime> {
    let raw = raw.trim();
    if let Ok(d) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&tz).naive_local());
    }
    for f in ["%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%.f%z"] {
        if let Ok(dt) = DateTime::parse_from_str(raw, f) {
            return Some(dt.with_timezone(&tz).naive_local());
        }
    }
    let naive = |s: &str| {
        [
            "%Y-%m-%d %H:%M:%S%.f",
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%d %H:%M",
        ]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
    };
    if let Some(n) = naive(raw) {
        return Some(n);
    }
    // `2026-03-01 00:00:00.000 UTC` / `… Asia/Bangkok` (Trino's TIMESTAMP WITH TIME ZONE text).
    let (time, zone) = raw.rsplit_once(' ')?;
    let zone: Tz = zone.parse().ok()?;
    let n = naive(time)?;
    let at = zone.from_local_datetime(&n).earliest()?;
    Some(at.with_timezone(&tz).naive_local())
}

#[derive(Debug, Clone, Copy)]
enum Unit {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Unit {
    fn parse(u: &str) -> Option<Self> {
        Some(match u {
            "day" => Unit::Day,
            "week" => Unit::Week,
            "month" => Unit::Month,
            "quarter" => Unit::Quarter,
            "year" => Unit::Year,
            _ => return None,
        })
    }

    /// The first day of the bucket holding `d` (Trino `date_trunc`).
    fn start(self, d: NaiveDate) -> NaiveDate {
        match self {
            Unit::Day => d,
            Unit::Week => d - Days::new(u64::from(d.weekday().num_days_from_monday())),
            Unit::Month => d.with_day(1).expect("day 1"),
            Unit::Quarter => {
                let m = (d.month0() / 3) * 3 + 1;
                NaiveDate::from_ymd_opt(d.year(), m, 1).expect("quarter start")
            }
            Unit::Year => NaiveDate::from_ymd_opt(d.year(), 1, 1).expect("year start"),
        }
    }

    /// The first day of the next bucket.
    fn next(self, start: NaiveDate) -> Option<NaiveDate> {
        match self {
            Unit::Day => start.checked_add_days(Days::new(1)),
            Unit::Week => start.checked_add_days(Days::new(7)),
            Unit::Month => start.checked_add_months(Months::new(1)),
            Unit::Quarter => start.checked_add_months(Months::new(3)),
            Unit::Year => start.checked_add_months(Months::new(12)),
        }
    }

    fn label(self, start: NaiveDate) -> String {
        match self {
            Unit::Day => start.format("%Y-%m-%d").to_string(),
            Unit::Week => format!("Week of {}", start.format("%Y-%m-%d")),
            Unit::Month => start.format("%b %Y").to_string(),
            Unit::Quarter => format!("Q{} {}", start.month0() / 3 + 1, start.year()),
            Unit::Year => start.year().to_string(),
        }
    }
}

/// `s` cut to `max` characters, without a trailing space.
fn fit(s: &str, max: usize) -> String {
    let cut: String = s.chars().take(max).collect();
    cut.trim_end().to_string()
}

/// `base` trimmed to 31 characters, then " (2)", " (3)"… until no tab of the doc has the name
/// (compared as tab names are: trimmed and case-folded).
fn unique_name(doc: &WorkbookDoc, base: &str) -> String {
    let taken: HashSet<String> = doc
        .tabs
        .iter()
        .flat_map(|t| {
            std::iter::once(t.name.as_str()).chain(t.objects.iter().map(SheetObject::name))
        })
        .map(fold_tab_name)
        .collect();
    let first = fit(base, MAX_NAME_CHARS);
    if !taken.contains(&fold_tab_name(&first)) {
        return first;
    }
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            format!(
                "{}{suffix}",
                fit(base, MAX_NAME_CHARS - suffix.chars().count())
            )
        })
        .find(|name| !taken.contains(&fold_tab_name(name)))
        .expect("a free name")
}

/// `d1`, `d2`… : the first key no tab of the doc has.
fn fresh_key(doc: &WorkbookDoc) -> String {
    fresh_key_after(doc, "")
}

/// The first `d<n>` that no tab key and no object id has, and that is not `also`.
fn fresh_key_after(doc: &WorkbookDoc, also: &str) -> String {
    (1..)
        .map(|n| format!("d{n}"))
        .find(|k| {
            k != also
                && !doc
                    .tabs
                    .iter()
                    .any(|t| &t.key == k || t.objects.iter().any(|o| o.id() == k))
        })
        .expect("a free key")
}
