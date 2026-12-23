//! Charts from a sheet-tab range (S3 spec §6.4, S3-11): the values come from the viewer's own
//! IronCalc model (S2 sheet session) and are grouped and aggregated here, in Rust. No engine is
//! called and nothing evaluated is stored.
//!
//! Range cells are user text. They are only ever compared and summed as values here: no cell,
//! header or name reaches SQL or a formula.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::dto::VizWarningCode;
use crate::dto::{Cell, CellRange, ColumnType, RangeSource, SheetCell, VizColumn, VizWarning};
use crate::sheet::model::SheetModel;

use super::plan::check_zones;
use super::{parse_metric, Agg, MetricRef, SheetViz, VizError, CHART_TYPES, MAX_VALUES_ZONE};

/// Most cells a range source may hold (spec §5, Global Constraints).
pub const MAX_RANGE_CELLS: u64 = 10_000;

/// One value of a range cell as the chart reads it: the computed raw value (`v`), never the
/// formatted text (`f`).
#[derive(Debug, Clone, PartialEq)]
pub enum RangeValue {
    Blank,
    Num(f64),
    Text(String),
    /// A formula error (`#DIV/0!`, a refused function, a hidden sheet): left out.
    Error,
}

/// The range as a table: header names, inferred types, data rows (each `headers.len()` long).
#[derive(Debug, Clone, PartialEq)]
pub struct RangeTable {
    pub headers: Vec<String>,
    pub types: Vec<ColumnType>,
    pub rows: Vec<Vec<RangeValue>>,
}

/// What a range chart answers.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeAnswer {
    pub columns: Vec<VizColumn>,
    pub rows: Vec<Vec<Value>>,
    pub truncated: bool,
    pub warnings: Vec<VizWarning>,
}

/// `A`, `B`, … `Z`, `AA`, … for a zero-based column.
pub fn column_letters(mut c: u32) -> String {
    let mut out = Vec::new();
    loop {
        out.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The range is well formed and holds at most [`MAX_RANGE_CELLS`] cells.
pub fn check_range(r: &CellRange) -> Result<(), VizError> {
    if r.r1 < r.r0 || r.c1 < r.c0 {
        return Err(VizError::RangeInput(
            "The chart range must start before it ends.",
        ));
    }
    let cells = (u64::from(r.r1 - r.r0) + 1) * (u64::from(r.c1 - r.c0) + 1);
    if cells > MAX_RANGE_CELLS {
        return Err(VizError::RangeInput(
            "A chart range can hold at most 10,000 cells.",
        ));
    }
    Ok(())
}

fn value_of(cell: &Cell) -> RangeValue {
    match cell {
        Cell::Null => RangeValue::Blank,
        Cell::E { .. } => RangeValue::Error,
        Cell::N { v } => v
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            // `-0` is 0: one group and one distinct value, as the engine has it in Explore.
            .map(|n| RangeValue::Num(if n == 0.0 { 0.0 } else { n }))
            .unwrap_or_else(|| RangeValue::Text(v.clone())),
        Cell::S { v } if v.is_empty() => RangeValue::Blank,
        Cell::S { v } | Cell::D { v } | Cell::Ts { v } => RangeValue::Text(v.clone()),
        Cell::B { v } => RangeValue::Text(if *v { "TRUE" } else { "FALSE" }.into()),
    }
}

/// The cells of the viewer's model in `src`'s range as a table. `None` when the tab is not in
/// the model.
pub fn range_table(model: &SheetModel, src: &RangeSource) -> Option<RangeTable> {
    let cells = model.read(&src.tab, src.range)?;
    Some(table_from_cells(&cells, src))
}

/// [`range_table`] over cells already read. Cells outside the range are ignored; cells the
/// list does not hold (past the end of the sheet, never typed) are blanks.
pub fn table_from_cells(cells: &[SheetCell], src: &RangeSource) -> RangeTable {
    let r = src.range;
    let width = (r.c1 - r.c0 + 1) as usize;
    let height = (r.r1 - r.r0 + 1) as usize;
    let mut grid: HashMap<(u32, u32), RangeValue> = HashMap::new();
    for c in cells {
        if c.r >= r.r0 && c.r <= r.r1 && c.c >= r.c0 && c.c <= r.c1 {
            grid.insert((c.r, c.c), value_of(&c.v));
        }
    }
    let at = |row: u32, col: u32| grid.get(&(row, col)).cloned().unwrap_or(RangeValue::Blank);

    let mut headers: Vec<String> = Vec::with_capacity(width);
    for i in 0..width as u32 {
        let col = r.c0 + i;
        let fallback = format!("Column {}", column_letters(col));
        let name = if src.headers {
            match at(r.r0, col) {
                RangeValue::Text(t) if !t.trim().is_empty() => t,
                RangeValue::Num(n) => number_label(n),
                _ => fallback,
            }
        } else {
            fallback
        };
        headers.push(unique(&headers, name));
    }

    let first = if src.headers { 1 } else { 0 };
    let rows: Vec<Vec<RangeValue>> = (first..height as u32)
        .map(|i| (0..width as u32).map(|j| at(r.r0 + i, r.c0 + j)).collect())
        .collect();
    let types = (0..width)
        .map(|j| {
            if rows.iter().any(|row| matches!(row[j], RangeValue::Text(_))) {
                ColumnType::S
            } else {
                ColumnType::N
            }
        })
        .collect();
    RangeTable {
        headers,
        types,
        rows,
    }
}

fn number_label(n: f64) -> String {
    if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// `name`, or `name (2)`, `name (3)`… when it is already taken.
fn unique(taken: &[String], name: String) -> String {
    if !taken.contains(&name) {
        return name;
    }
    (2..)
        .map(|i| format!("{name} ({i})"))
        .find(|n| !taken.contains(n))
        .unwrap_or(name)
}

fn number_json(n: f64) -> Value {
    if n == n.trunc() && n.abs() < 9.0e15 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn cell_json(v: &RangeValue) -> Value {
    match v {
        RangeValue::Num(n) => number_json(*n),
        RangeValue::Text(t) => Value::String(t.clone()),
        RangeValue::Blank | RangeValue::Error => Value::Null,
    }
}

fn type_name(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::N => "double",
        _ => "varchar",
    }
}

/// A distinct-key form of a value: numbers and text never collide.
fn key_of(v: &RangeValue) -> String {
    match v {
        RangeValue::Num(n) => format!("n:{n}"),
        RangeValue::Text(t) => format!("s:{t}"),
        RangeValue::Blank | RangeValue::Error => "_".into(),
    }
}

#[derive(Default, Clone)]
struct Acc {
    rows: u64,
    count: u64,
    sum: f64,
    /// The exact sum as `units / 10^scale`, unless `inexact`: then `sum` answers.
    units: i128,
    scale: u32,
    inexact: bool,
    min: Option<f64>,
    max: Option<f64>,
    distinct: HashSet<String>,
}

impl Acc {
    /// A cell's number is the shortest text of its f64 (as the model spells it), so summing that
    /// text exactly makes 0.1 + 0.2 answer 0.3, as Explore's DECIMAL sum does. More than 18
    /// decimals, or a sum past i128, falls back to the f64 sum.
    fn add_exact(&mut self, n: f64) {
        let text = format!("{n}");
        let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
        let next = u32::try_from(frac.len())
            .ok()
            .filter(|&s| s <= 18)
            .and_then(|s| Some((format!("{int}{frac}").parse::<i128>().ok()?, s)))
            .and_then(|(v, s)| {
                let at = self.scale.max(s);
                let up = |v: i128, from: u32| v.checked_mul(10i128.checked_pow(at - from)?);
                Some((up(self.units, self.scale)?.checked_add(up(v, s)?)?, at))
            });
        match next {
            Some((units, scale)) => (self.units, self.scale) = (units, scale),
            None => self.inexact = true,
        }
    }

    fn total(&self) -> f64 {
        if self.inexact {
            return self.sum;
        }
        let digits = format!(
            "{:0>w$}",
            self.units.unsigned_abs(),
            w = self.scale as usize + 1
        );
        let (int, frac) = digits.split_at(digits.len() - self.scale as usize);
        let sign = if self.units < 0 { "-" } else { "" };
        format!("{sign}{int}.{frac}").parse().unwrap_or(self.sum)
    }

    /// The exact sum over the count, divided in decimal as a pivot's `avg` is (the engine's
    /// decimal quotient): three 0.1s average 0.1, not the f64 quotient 0.09999999999999999. The
    /// quotient is carried to 20 decimals and read as the nearest double. A sum that fell back
    /// to f64 (see [`Self::add_exact`]) divides in f64.
    fn average(&self) -> f64 {
        let count = self.count as f64;
        if self.inexact {
            return self.sum / count;
        }
        let exact = || -> Option<f64> {
            let denom = 10u128
                .checked_pow(self.scale)?
                .checked_mul(u128::from(self.count))?;
            let num = self.units.unsigned_abs();
            let mut rem = num % denom;
            let mut text = format!("{}{}.", if self.units < 0 { "-" } else { "" }, num / denom);
            for _ in 0..20 {
                rem = rem.checked_mul(10)?;
                text.push(char::from_digit(u32::try_from(rem / denom).ok()?, 10)?);
                rem %= denom;
            }
            text.parse().ok()
        };
        exact().unwrap_or(self.sum / count)
    }

    fn add(&mut self, v: &RangeValue) {
        match v {
            RangeValue::Blank | RangeValue::Error => {}
            RangeValue::Num(n) => {
                self.count += 1;
                self.sum += n;
                self.add_exact(*n);
                self.min = Some(self.min.map_or(*n, |m| m.min(*n)));
                self.max = Some(self.max.map_or(*n, |m| m.max(*n)));
                self.distinct.insert(key_of(v));
            }
            RangeValue::Text(_) => {
                self.count += 1;
                self.distinct.insert(key_of(v));
            }
        }
    }

    fn answer(&self, m: &MetricRef) -> Value {
        match m {
            MetricRef::Rows => Value::from(self.rows),
            MetricRef::Field { agg, .. } => match agg {
                Agg::Count => Value::from(self.count),
                Agg::CountDistinct => Value::from(self.distinct.len() as u64),
                // SQL semantics: no value in the group → NULL.
                _ if self.count == 0 => Value::Null,
                Agg::Sum => number_json(self.total()),
                Agg::Avg => number_json(self.average()),
                Agg::Min => self.min.map(number_json).unwrap_or(Value::Null),
                Agg::Max => self.max.map(number_json).unwrap_or(Value::Null),
            },
        }
    }
}

fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        // NULLS LAST, as Trino orders by default.
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        (Value::Number(x), Value::Number(y)) => x
            .as_f64()
            .partial_cmp(&y.as_f64())
            .unwrap_or(Ordering::Equal),
        (Value::Number(_), _) => Ordering::Less,
        (_, Value::Number(_)) => Ordering::Greater,
        (Value::String(x), Value::String(y)) => x.cmp(y),
        _ => Ordering::Equal,
    }
}

fn errors_message(label: &str, count: u64) -> String {
    if count == 1 {
        format!("1 row of {label} has an error and is left out")
    } else {
        format!("{count} rows of {label} have errors and are left out")
    }
}

/// Group and aggregate `table` as `viz` asks (spec §6.4). Field names are header names; metric
/// names are `sum:<header>` etc. An empty spec answers the header columns and no rows (what
/// the chart editor lists as fields).
pub fn aggregate(
    table: &RangeTable,
    viz: &SheetViz,
    max_rows: i64,
) -> Result<RangeAnswer, VizError> {
    let spec = &viz.params.spec;

    // 1. Shape: what a range chart can do.
    if !CHART_TYPES.contains(&viz.viz_type.as_str()) {
        return Err(VizError::BadVizType(viz.viz_type.clone()));
    }
    if !spec.filters.is_empty() {
        return Err(VizError::FiltersInSpec);
    }
    if !spec.temporal_units.is_empty() {
        return Err(VizError::RangeInput("Date grouping works on data tabs."));
    }
    if !viz.filters.is_empty() {
        return Err(VizError::RangeInput("Filters work on data tabs."));
    }
    if !spec.rollup_groups.is_empty() {
        return Err(VizError::RangeInput("Subtotals work on data tabs."));
    }
    if spec.boxplot.is_some() {
        return Err(VizError::RangeInput("Box plots work on data tabs."));
    }
    check_zones(spec)?;
    if spec.metrics.len() > MAX_VALUES_ZONE {
        return Err(VizError::TooManyFields {
            zone: "values",
            max: MAX_VALUES_ZONE,
        });
    }

    // 2. Names → columns of the table.
    let index = |name: &str| table.headers.iter().position(|h| h == name);
    let mut missing: Vec<String> = Vec::new();
    let need = |name: &str, missing: &mut Vec<String>| -> Option<usize> {
        let i = index(name);
        if i.is_none() && !missing.iter().any(|m| m == name) {
            missing.push(name.to_string());
        }
        i
    };
    let dims: Vec<Option<usize>> = spec
        .dimensions
        .iter()
        .map(|d| need(d, &mut missing))
        .collect();
    let raw: Vec<Option<usize>> = spec.columns.iter().map(|d| need(d, &mut missing)).collect();
    let mut metrics: Vec<MetricRef> = Vec::new();
    for name in &spec.metrics {
        let m = parse_metric(name)?;
        if let MetricRef::Field { field, .. } = &m {
            need(field, &mut missing);
        }
        if !metrics.contains(&m) {
            metrics.push(m);
        }
    }
    for o in &spec.orderby {
        let named = spec.dimensions.contains(&o.field)
            || spec.columns.contains(&o.field)
            || spec.metrics.contains(&o.field);
        if !named && !missing.contains(&o.field) {
            missing.push(o.field.clone());
        }
    }
    if !missing.is_empty() {
        return Err(VizError::FieldMissing(missing));
    }
    let dims: Vec<usize> = dims.into_iter().flatten().collect();
    let raw: Vec<usize> = raw.into_iter().flatten().collect();
    let metric_cols: Vec<Option<usize>> = metrics
        .iter()
        .map(|m| match m {
            MetricRef::Rows => None,
            MetricRef::Field { field, .. } => index(field),
        })
        .collect();
    for (m, col) in metrics.iter().zip(&metric_cols) {
        if let (MetricRef::Field { agg, field }, Some(i)) = (m, col) {
            let numeric_only = matches!(agg, Agg::Sum | Agg::Avg | Agg::Min | Agg::Max);
            if numeric_only && table.types[*i] != ColumnType::N {
                return Err(VizError::AggregateNotAllowed {
                    agg: *agg,
                    field: field.clone(),
                    ty: table.types[*i],
                });
            }
        }
    }

    // A row with every cell blank is not data (a range drawn past the filled cells): spreadsheet
    // charts skip it, so it neither forms a blank group nor counts toward `count:*`.
    let filled: Vec<&Vec<RangeValue>> = table
        .rows
        .iter()
        .filter(|r| r.iter().any(|v| *v != RangeValue::Blank))
        .collect();

    // 3. Error cells in a used column: counted per field, left out.
    let mut used: Vec<usize> = dims.clone();
    used.extend(raw.iter().copied());
    used.extend(metric_cols.iter().flatten().copied());
    used.sort_unstable();
    used.dedup();
    let mut error_counts: HashMap<usize, u64> = HashMap::new();
    for row in &filled {
        for &i in &used {
            if row[i] == RangeValue::Error {
                *error_counts.entry(i).or_default() += 1;
            }
        }
    }

    let mut columns: Vec<VizColumn> = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    if spec.dimensions.is_empty() && spec.columns.is_empty() && metrics.is_empty() {
        // The field list: every header, no rows.
        columns = table
            .headers
            .iter()
            .zip(&table.types)
            .map(|(h, t)| VizColumn {
                name: h.clone(),
                ty: type_name(*t).into(),
            })
            .collect();
    } else if metrics.is_empty() && spec.dimensions.is_empty() {
        // Raw records: the named columns, rows with an error in them left out.
        for &i in &raw {
            columns.push(VizColumn {
                name: table.headers[i].clone(),
                ty: type_name(table.types[i]).into(),
            });
        }
        for row in &filled {
            if raw.iter().any(|&i| row[i] == RangeValue::Error) {
                continue;
            }
            rows.push(raw.iter().map(|&i| cell_json(&row[i])).collect());
        }
    } else {
        if !raw.is_empty() {
            return Err(VizError::Unsupported(
                "raw columns with an aggregate".into(),
            ));
        }
        for &i in &dims {
            columns.push(VizColumn {
                name: table.headers[i].clone(),
                ty: type_name(table.types[i]).into(),
            });
        }
        for m in &metrics {
            let ty = match m {
                MetricRef::Rows
                | MetricRef::Field {
                    agg: Agg::Count | Agg::CountDistinct,
                    ..
                } => "bigint",
                _ => "double",
            };
            columns.push(VizColumn {
                name: m.name(),
                ty: ty.into(),
            });
        }
        // Groups in first-appearance order; a row with an error in a dimension is left out.
        let mut order: Vec<(Vec<Value>, Vec<Acc>)> = Vec::new();
        let mut at: HashMap<Vec<String>, usize> = HashMap::new();
        if dims.is_empty() {
            order.push((Vec::new(), vec![Acc::default(); metrics.len()]));
            at.insert(Vec::new(), 0);
        }
        for row in &filled {
            if dims.iter().any(|&i| row[i] == RangeValue::Error) {
                continue;
            }
            let key: Vec<String> = dims.iter().map(|&i| key_of(&row[i])).collect();
            let g = *at.entry(key).or_insert_with(|| {
                order.push((
                    dims.iter().map(|&i| cell_json(&row[i])).collect(),
                    vec![Acc::default(); metrics.len()],
                ));
                order.len() - 1
            });
            for (acc, col) in order[g].1.iter_mut().zip(&metric_cols) {
                acc.rows += 1;
                if let Some(i) = col {
                    acc.add(&row[*i]);
                }
            }
        }
        rows = order
            .into_iter()
            .map(|(mut keys, accs)| {
                keys.extend(accs.iter().zip(&metrics).map(|(a, m)| a.answer(m)));
                keys
            })
            .collect();
    }

    // 4. Order, then the row cap.
    if !spec.orderby.is_empty() {
        let keys: Vec<(usize, bool)> = spec
            .orderby
            .iter()
            .filter_map(|o| {
                let name = parse_metric(&o.field)
                    .map(|m| m.name())
                    .unwrap_or_else(|_| o.field.clone());
                columns
                    .iter()
                    .position(|c| c.name == name)
                    .map(|i| (i, o.desc))
            })
            .collect();
        rows.sort_by(|a, b| {
            for &(i, desc) in &keys {
                let ord = match (&a[i], &b[i], desc) {
                    // NULLS LAST either way.
                    (Value::Null, Value::Null, _) => Ordering::Equal,
                    (Value::Null, _, _) => Ordering::Greater,
                    (_, Value::Null, _) => Ordering::Less,
                    (x, y, false) => compare(x, y),
                    (x, y, true) => compare(y, x),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            Ordering::Equal
        });
    }
    let cap = max_rows.max(1) as usize;
    let truncated = rows.len() > cap;
    rows.truncate(cap);

    let mut warnings: Vec<VizWarning> = Vec::new();
    for &i in &used {
        if let Some(&count) = error_counts.get(&i) {
            let label = &table.headers[i];
            warnings.push(VizWarning {
                code: VizWarningCode::CalcErrors,
                message: errors_message(label, count),
                field: Some(label.clone()),
                count: Some(count),
            });
        }
    }
    if truncated {
        warnings.push(VizWarning {
            code: VizWarningCode::TooManyRows,
            message: format!(
                "This chart has more than {} rows. Add a filter or remove a field.",
                group_thousands(cap as u64)
            ),
            field: None,
            count: None,
        });
    }
    Ok(RangeAnswer {
        columns,
        rows,
        truncated,
        warnings,
    })
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
