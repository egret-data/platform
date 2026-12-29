//! Cross-tab layout (G4 T2): a pivot's ROLLUP result laid out as cells from its anchor.
//!
//! Pure: no engine, no I/O. The order of rows, columns, totals and percentages matches the
//! browser's `buildPivot` (`engine.ts` of the chart pivot component); the golden
//! fixtures in `tests/fixtures/pivot` hold both sides to it.
//!
//! The grid, Excel's tabular form without merges:
//! - `header_rows` rows on top: one per column field, then a metric row when there is more
//!   than one metric, no column field, or a renamed metric. The last header row names the row
//!   fields. A column label sits in the first cell of its span; the rest stay empty.
//! - `label_cols` columns on the left, one per row field (at least one, for "Grand totals").
//!   A group label sits in the first row of its span.
//! - Value cells to the right, one column per (column path, metric), then the "Total" columns.
//!
//! Label order (`comparePivotValues`): null first; numbers and decimal text by value; other text
//! by the Unicode root collation (tertiary); ties by code point. Descending reverses a level.
//!
//! The size cap is `rows × cols` with headers, counted from the group trees before any cell or
//! sort exists.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{Collator, CollatorBorrowed};
use serde_json::Value;

use chrono::Datelike;

use super::{SheetViz, TEMPORAL_UNITS};
use crate::dto::{Cell, VizRunResponse};

/// Output cells a pivot may have, headers included (plan G4, Global Constraints).
pub const MAX_PIVOT_CELLS: u64 = 50_000;

/// What a percent cell shows when its denominator is zero or missing (`NO_SHARE`).
pub const NO_SHARE: &str = "—";

/// The row and column keys behind a value cell, as `VizDrillRequest.cell` takes them: a total
/// leaves out its rolled-up fields; `null` is the blank key.
pub type DrillCell = BTreeMap<String, Value>;

pub struct LayoutInput<'a> {
    pub viz: &'a SheetViz,
    pub result: &'a VizRunResponse,
    /// Whether the row group at this path is collapsed.
    pub collapsed: &'a dyn Fn(&[Value]) -> bool,
}

pub use crate::dto::PivotPart;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaidCell {
    pub r: u32,
    pub c: u32,
    pub v: Cell,
    /// The formatted value; `None` here, formats are applied by the model (T4).
    pub f: Option<String>,
    pub part: PivotPart,
    /// The metric of a value cell or a metric header.
    pub metric: Option<String>,
}

/// A collapse toggle on a group label, relative to the anchor.
#[derive(Debug, Clone, PartialEq)]
pub struct Toggle {
    pub r: u32,
    pub c: u32,
    pub collapsed: bool,
    pub path: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PivotLayout {
    pub rows: u32,
    pub cols: u32,
    pub header_rows: u32,
    pub label_cols: u32,
    /// Non-empty cells only, row by row.
    pub cells: Vec<LaidCell>,
    pub toggles: Vec<Toggle>,
    body: Vec<Vec<Value>>,
    leaves: Vec<Vec<Value>>,
    row_dims: Vec<String>,
    col_dims: Vec<String>,
    /// The metrics in the order of their columns, and whether each is shown as a share.
    metrics: Vec<(String, bool)>,
}

/// What [`PivotLayout::part_at`] says of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartAt<'a> {
    pub part: PivotPart,
    /// The metric of a value cell, a total's too.
    pub metric: Option<&'a str>,
    /// A share of a total, a number from 0 to 1.
    pub share: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    TooManyCells {
        rows: u64,
        cols: u64,
    },
    Truncated,
    /// The result has no `__grp_*` markers to place its rows by.
    MissingGroups(String),
}

/// The sentence for [`LayoutError::MissingGroups`], as the browser's `pivotProblem`.
pub const MISSING_GROUPS: &str = "These results are missing the grouping columns this pivot is laid out from, so its rows cannot be placed. Open the chart in the editor and save it again to rebuild its query.";

// ── settings ────────────────────────────────────────────────────────────────

/// The `pivot.*` settings the browser reads (`PivotPane`), with its defaults.
struct Plan {
    row_dims: Vec<String>,
    col_dims: Vec<String>,
    metrics: Vec<String>,
    show_row_totals: bool,
    show_col_totals: bool,
    condense: bool,
    desc: Vec<bool>,
    dim_totals: Vec<bool>,
    share: Vec<Option<Share>>,
    titles: Vec<Option<String>>,
    /// The temporal unit of each row field, then of each column field.
    units: Vec<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Share {
    Total,
    Row,
    Col,
}

fn names(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The title `viz` gives a field or a value, when it has one.
fn column_title(viz: &SheetViz, name: &str) -> Option<String> {
    let settings = viz.params.settings.get("column_settings");
    settings
        .and_then(|o| o.get(name))
        .and_then(|o| o.get("column_title"))
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

impl Plan {
    fn of(viz: &SheetViz) -> Self {
        let s = &viz.params.settings;
        let flag = |k: &str, d: bool| s.get(k).and_then(Value::as_bool).unwrap_or(d);
        let row_dims = names(s.get("pivot.rows"));
        let col_dims = names(s.get("pivot.cols"));
        let metrics = names(s.get("pivot.metrics"));
        let sort = s.get("pivot.sort");
        let desc = row_dims
            .iter()
            .map(|d| sort.and_then(|o| o.get(d)).and_then(Value::as_str) == Some("desc"))
            .collect();
        let totals = s.get("pivot.dimTotals");
        let m = row_dims.len();
        let dim_totals = row_dims
            .iter()
            .enumerate()
            .map(|(i, d)| {
                totals
                    .and_then(|o| o.get(d))
                    .and_then(Value::as_bool)
                    .unwrap_or(i + 1 < m)
            })
            .collect();
        let modes = s.get("pivot.showValuesAs");
        let share = metrics
            .iter()
            .map(
                |mn| match modes.and_then(|o| o.get(mn)).and_then(Value::as_str) {
                    Some("pct_total") => Some(Share::Total),
                    Some("pct_row") => Some(Share::Row),
                    Some("pct_col") => Some(Share::Col),
                    _ => None,
                },
            )
            .collect();
        let titles = metrics.iter().map(|mn| column_title(viz, mn)).collect();
        let units = &viz.params.spec.temporal_units;
        let units = row_dims
            .iter()
            .chain(&col_dims)
            .map(|d| {
                let unit = units.get(d).map(String::as_str);
                unit.filter(|u| TEMPORAL_UNITS.contains(u))
                    .map(str::to_string)
            })
            .collect();
        Plan {
            show_row_totals: flag("pivot.showRowTotals", true),
            show_col_totals: flag("pivot.showColTotals", true),
            condense: flag("pivot.condense", false),
            row_dims,
            col_dims,
            metrics,
            desc,
            dim_totals,
            share,
            titles,
            units,
        }
    }
}

/// How many columns the pivot takes whatever its data is: it has no column field. `None`: that
/// depends on the data.
pub fn columns_by_definition(viz: &SheetViz) -> Option<u32> {
    let plan = Plan::of(viz);
    let cols = plan.row_dims.len().max(1) + plan.metrics.len();
    plan.col_dims.is_empty().then_some(cols as u32)
}

// ── keys and trees ──────────────────────────────────────────────────────────

/// A label as the browser's `JSON.stringify` / `Map` keys tell labels apart (`-0` is `0`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Null,
    Bool(bool),
    Num(u64),
    Str(String),
    Other(String),
}

fn key(v: &Value) -> Key {
    match v {
        Value::Null => Key::Null,
        Value::Bool(b) => Key::Bool(*b),
        Value::Number(n) => match n.as_f64() {
            // `-0.0 + 0.0` is `0.0`: the browser keys both zeros alike.
            Some(f) => Key::Num((f + 0.0).to_bits()),
            None => Key::Other(n.to_string()),
        },
        Value::String(s) => Key::Str(s.clone()),
        other => Key::Other(other.to_string()),
    }
}

fn keys(path: &[Value]) -> Vec<Key> {
    path.iter().map(key).collect()
}

struct Node {
    value: Value,
    children: Vec<Node>,
    index: HashMap<Key, usize>,
}

impl Node {
    fn new(value: Value) -> Self {
        Node {
            value,
            children: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn insert(&mut self, path: &[Value]) {
        let mut cur = self;
        for v in path {
            let k = key(v);
            let i = match cur.index.get(&k) {
                Some(&i) => i,
                None => {
                    cur.children.push(Node::new(v.clone()));
                    cur.index.insert(k, cur.children.len() - 1);
                    cur.children.len() - 1
                }
            };
            cur = &mut cur.children[i];
        }
    }

    fn sort(&mut self, depth: usize, desc: &[bool]) {
        let down = desc.get(depth).copied().unwrap_or(false);
        self.children.sort_by(|a, b| {
            let o = compare_labels(&a.value, &b.value);
            if down {
                o.reverse()
            } else {
                o
            }
        });
        self.index.clear();
        for ch in &mut self.children {
            ch.sort(depth + 1, desc);
        }
    }

    fn leaf_paths(&self, path: &mut Vec<Value>, out: &mut Vec<Vec<Value>>) {
        if self.children.is_empty() {
            if !path.is_empty() {
                out.push(path.clone());
            }
            return;
        }
        for ch in &self.children {
            path.push(ch.value.clone());
            ch.leaf_paths(path, out);
            path.pop();
        }
    }

    fn leaf_count(&self) -> u64 {
        if self.children.is_empty() {
            return 1;
        }
        self.children.iter().map(Node::leaf_count).sum()
    }
}

// ── the result's rows ───────────────────────────────────────────────────────

/// JavaScript's `Number(v)`, for the `__grp_*` markers and percent operands.
fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = js_trim(s);
            if t.is_empty() {
                return 0.0;
            }
            if is_decimal_text(t) {
                return t.parse().unwrap_or(f64::NAN);
            }
            let radix = |p: &str, r: u32| {
                t.strip_prefix(p)
                    .or_else(|| t.strip_prefix(&p.to_uppercase()))
                    .filter(|d| !d.is_empty())
                    .and_then(|d| u128::from_str_radix(d, r).ok())
                    .map(|n| n as f64)
            };
            if let Some(n) = radix("0x", 16)
                .or_else(|| radix("0b", 2))
                .or_else(|| radix("0o", 8))
            {
                return n;
            }
            match t {
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ => f64::NAN,
            }
        }
        Some(_) => f64::NAN,
    }
}

/// `asNumber`: a percent operand, `None` when blank or not a finite number.
fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Null => None,
        Value::String(s) if js_trim(s).is_empty() => None,
        _ => Some(js_number(Some(v))).filter(|n| n.is_finite()),
    }
}

/// White space as `String.prototype.trim` strips it (no U+0085; U+FEFF too).
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(js_space)
}

/// `DECIMAL_TEXT`: `^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$`, ASCII digits.
fn is_decimal_text(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - start
    };
    let int = digits(&mut i);
    let mut frac = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        frac = digits(&mut i);
    }
    if int == 0 && frac == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

/// The result's rows by (row path, column path): which row, last one wins, as `indexResult`.
struct Indexed<'a> {
    rows: &'a [Vec<Value>],
    metric_idx: Vec<Option<usize>>,
    by_path: HashMap<(Vec<Key>, Vec<Key>), usize>,
}

impl Indexed<'_> {
    fn cell(&self, row: &[Value], col: &[Value], metric: usize) -> Value {
        self.by_path
            .get(&(keys(row), keys(col)))
            .and_then(|&r| self.metric_idx[metric].and_then(|i| self.rows[r].get(i)))
            .cloned()
            .unwrap_or(Value::Null)
    }
}

// ── labels ──────────────────────────────────────────────────────────────────

static ROOT: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| {
    let mut options = CollatorOptions::default();
    options.strength = Some(Strength::Tertiary);
    Collator::try_new(Default::default(), options).expect("compiled root collation data")
});

/// `numericOf`: a finite number, or decimal text after a JavaScript trim.
fn numeric_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = js_trim(s);
            if !is_decimal_text(t) {
                return None;
            }
            t.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

/// JavaScript's `Number.prototype.toString` for a finite number.
fn js_number_text(f: f64) -> String {
    if f == 0.0 {
        return "0".into();
    }
    let sci = format!("{:e}", f.abs());
    let (mant, exp) = sci.split_once('e').expect("{:e} has an exponent");
    let exp: i32 = exp.parse().expect("integer exponent");
    let digits: String = mant.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i32;
    let n = exp + 1;
    let sign = if f < 0.0 { "-" } else { "" };
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let es = if e >= 0 {
            format!("+{e}")
        } else {
            e.to_string()
        };
        if k == 1 {
            format!("{digits}e{es}")
        } else {
            format!("{}.{}e{es}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

/// `String(v)` for a label.
fn label_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n
            .as_f64()
            .map(js_number_text)
            .unwrap_or_else(|| n.to_string()),
        other => other.to_string(),
    }
}

/// `comparePivotValues`: null first; numbers and decimal text by value, before other text;
/// other text by the root collation; ties by code point.
pub fn compare_labels(a: &Value, b: &Value) -> Ordering {
    match (a.is_null(), b.is_null()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    let (sa, sb) = (label_text(a), label_text(b));
    match (numeric_of(a), numeric_of(b)) {
        (Some(x), Some(y)) => x
            .partial_cmp(&y)
            .unwrap_or(Ordering::Equal)
            .then_with(|| sa.cmp(&sb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => ROOT.compare(&sa, &sb).then_with(|| sa.cmp(&sb)),
    }
}

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// The period a date bucket (its first day) stands for under `unit`, worded as in Explore.
fn period_name(unit: &str, day: &str) -> Option<String> {
    let day = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    let format = match unit {
        "year" => "%Y",
        "quarter" => return Some(format!("Q{} {}", day.month0() / 3 + 1, day.year())),
        "month" => "%B %Y",
        _ => "%B %-d, %Y",
    };
    Some(day.format(format).to_string())
}

/// The period of a label, when it is a date bucket.
fn label_period(v: &Value, unit: Option<&str>) -> Option<String> {
    let day = v.as_str().filter(|s| is_iso_date(s))?;
    period_name(unit?, day)
}

/// A label as a cell: a date bucket under a temporal unit is a date.
fn label_cell(v: &Value, unit: Option<&str>) -> Cell {
    let temporal = unit.is_some();
    match v {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::B { v: *b },
        Value::Number(n) => Cell::N { v: n.to_string() },
        Value::String(s) if temporal && is_iso_date(s) => Cell::D { v: s.clone() },
        other => Cell::S {
            v: label_text(other),
        },
    }
}

/// A value as a cell; decimal text keeps its exact digits.
fn value_cell(v: &Value) -> Option<Cell> {
    Some(match v {
        Value::Null => return None,
        Value::Bool(b) => Cell::B { v: *b },
        Value::Number(n) => Cell::N { v: n.to_string() },
        Value::String(s) if is_decimal_text(s) => Cell::N { v: s.clone() },
        Value::String(s) => Cell::S { v: s.clone() },
        other => Cell::S {
            v: other.to_string(),
        },
    })
}

fn share(num: &Value, den: &Value) -> Option<Cell> {
    let n = as_number(num)?;
    let d = as_number(den).filter(|d| *d != 0.0);
    let q = d.map(|d| n / d).filter(|q| q.is_finite());
    Some(match q {
        Some(q) => Cell::N {
            v: js_number_text(q),
        },
        None => Cell::S { v: NO_SHARE.into() },
    })
}

// ── body rows ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Leaf,
    Subtotal,
    Grand,
}

struct Label {
    depth: u32,
    v: Cell,
    f: Option<String>,
    part: PivotPart,
    toggle: Option<(bool, Vec<Value>)>,
}

struct BodyRow {
    path: Vec<Value>,
    kind: Kind,
    labels: Vec<Label>,
}

struct Body<'a> {
    plan: &'a Plan,
    collapsed: &'a dyn Fn(&[Value]) -> bool,
}

impl Body<'_> {
    fn has_subtotal(&self, ch: &Node, depth: usize) -> bool {
        self.plan.show_col_totals
            && self.plan.dim_totals.get(depth).copied().unwrap_or(false)
            && !ch.children.is_empty()
            && (!self.plan.condense || ch.children.len() > 1)
    }

    /// How many body rows `emit` would write: the cap is checked from this, before any sort.
    fn count(&self, node: &Node, path: &mut Vec<Value>, depth: usize) -> u64 {
        let mut n = 0;
        for ch in &node.children {
            if ch.children.is_empty() {
                n += 1;
                continue;
            }
            path.push(ch.value.clone());
            let sub = self.has_subtotal(ch, depth);
            if sub && (self.collapsed)(path) {
                n += 1;
            } else {
                n += self.count(ch, path, depth + 1) + u64::from(sub);
            }
            path.pop();
        }
        n
    }

    fn emit(&self, node: &Node, path: &mut Vec<Value>, depth: usize, out: &mut Vec<BodyRow>) {
        let m = self.plan.row_dims.len();
        let unit = self.plan.units.get(depth).and_then(Option::as_deref);
        for ch in &node.children {
            path.push(ch.value.clone());
            let d = depth as u32;
            if ch.children.is_empty() {
                out.push(BodyRow {
                    path: path.clone(),
                    kind: Kind::Leaf,
                    labels: vec![Label {
                        depth: d,
                        v: label_cell(&ch.value, unit),
                        f: label_period(&ch.value, unit),
                        part: PivotPart::RowLabels,
                        toggle: None,
                    }],
                });
                path.pop();
                continue;
            }
            let sub = self.has_subtotal(ch, depth);
            if sub && (self.collapsed)(path) {
                out.push(BodyRow {
                    path: path.clone(),
                    kind: Kind::Subtotal,
                    labels: vec![Label {
                        depth: d,
                        v: label_cell(&ch.value, unit),
                        f: label_period(&ch.value, unit),
                        part: PivotPart::Subtotal,
                        toggle: Some((true, path.clone())),
                    }],
                });
                path.pop();
                continue;
            }
            let start = out.len();
            self.emit(ch, path, depth + 1, out);
            out[start].labels.push(Label {
                depth: d,
                v: label_cell(&ch.value, unit),
                f: label_period(&ch.value, unit),
                part: PivotPart::RowLabels,
                toggle: sub.then(|| (false, path.clone())),
            });
            if sub {
                out.push(BodyRow {
                    path: path.clone(),
                    kind: Kind::Subtotal,
                    labels: vec![Label {
                        depth: d,
                        v: Cell::S {
                            v: format!(
                                "Totals for {}",
                                label_period(&ch.value, unit)
                                    .unwrap_or_else(|| label_text(&ch.value))
                            ),
                        },
                        f: None,
                        part: PivotPart::Subtotal,
                        toggle: None,
                    }],
                });
            }
            path.pop();
        }
        debug_assert!(depth <= m);
    }
}

// ── layout ──────────────────────────────────────────────────────────────────

fn empty() -> PivotLayout {
    PivotLayout {
        rows: 0,
        cols: 0,
        header_rows: 0,
        label_cols: 0,
        cells: Vec::new(),
        toggles: Vec::new(),
        body: Vec::new(),
        leaves: Vec::new(),
        row_dims: Vec::new(),
        col_dims: Vec::new(),
        metrics: Vec::new(),
    }
}

fn to_u32(n: u64) -> u32 {
    u32::try_from(n).expect("within the cap")
}

/// Lays out a pivot's ROLLUP result. Empty when it has no metric or no field; refused when the
/// result was truncated, has no grouping markers, or would exceed `max_cells` cells.
pub fn layout(input: &LayoutInput<'_>, max_cells: u64) -> Result<PivotLayout, LayoutError> {
    let res = input.result;
    if res.truncated {
        return Err(LayoutError::Truncated);
    }
    let plan = Plan::of(input.viz);
    let (m, n, nm) = (plan.row_dims.len(), plan.col_dims.len(), plan.metrics.len());
    if nm == 0 || (m == 0 && n == 0) {
        return Ok(empty());
    }
    let idx = |name: &str| res.columns.iter().position(|c| c.name == name);
    if idx("__grp_0").is_none() {
        return Err(LayoutError::MissingGroups(MISSING_GROUPS.into()));
    }
    let row_idx: Vec<_> = plan.row_dims.iter().map(|d| idx(d)).collect();
    let col_idx: Vec<_> = plan.col_dims.iter().map(|d| idx(d)).collect();
    let row_grp: Vec<_> = (0..m).map(|k| idx(&format!("__grp_{k}"))).collect();
    let col_grp: Vec<_> = (0..n).map(|k| idx(&format!("__grp_{}", m + k))).collect();
    let at =
        |r: &[Value], i: Option<usize>| i.and_then(|i| r.get(i)).cloned().unwrap_or(Value::Null);
    let active = |r: &[Value], grp: &[Option<usize>]| {
        grp.iter()
            .take_while(|g| js_number(g.and_then(|i| r.get(i))) == 0.0)
            .count()
    };

    // Classify each row and collect leaf paths: no value map yet.
    let mut classified = Vec::with_capacity(res.rows.len());
    let (mut row_tree, mut col_tree) = (Node::new(Value::Null), Node::new(Value::Null));
    for r in &res.rows {
        let (i, j) = (active(r, &row_grp), active(r, &col_grp));
        let rp: Vec<Value> = row_idx[..i].iter().map(|&c| at(r, c)).collect();
        let cp: Vec<Value> = col_idx[..j].iter().map(|&c| at(r, c)).collect();
        if i == m && j == n {
            row_tree.insert(&rp);
            col_tree.insert(&cp);
        }
        classified.push((rp, cp));
    }

    // The cap, from the trees alone.
    let renamed = plan.titles.iter().any(Option::is_some);
    let header_rows = n as u64 + u64::from(nm > 1 || n == 0 || renamed);
    let label_cols = m.max(1) as u64;
    let col_paths = if col_tree.children.is_empty() {
        1
    } else {
        col_tree.leaf_count()
    };
    let with_total = plan.show_row_totals && n > 0;
    let value_cols = (col_paths + u64::from(with_total)) * nm as u64;
    let body = Body {
        plan: &plan,
        collapsed: input.collapsed,
    };
    let body_rows = body.count(&row_tree, &mut Vec::new(), 0) + u64::from(plan.show_col_totals);
    let (rows, cols) = (header_rows + body_rows, label_cols + value_cols);
    if rows.saturating_mul(cols) > max_cells {
        return Err(LayoutError::TooManyCells { rows, cols });
    }

    row_tree.sort(0, &plan.desc);
    col_tree.sort(0, &[]);
    let mut by_path = HashMap::with_capacity(classified.len());
    for (r, (rp, cp)) in classified.iter().enumerate() {
        by_path.insert((keys(rp), keys(cp)), r);
    }
    let ix = Indexed {
        rows: &res.rows,
        metric_idx: plan.metrics.iter().map(|mn| idx(mn)).collect(),
        by_path,
    };

    let mut paths = Vec::new();
    col_tree.leaf_paths(&mut Vec::new(), &mut paths);
    if paths.is_empty() {
        paths.push(Vec::new());
    }
    // One entry per value column: (column path, metric, is the Total column).
    let mut leaves: Vec<(Vec<Value>, usize, bool)> = Vec::new();
    for p in &paths {
        leaves.extend((0..nm).map(|k| (p.clone(), k, false)));
    }
    if with_total {
        leaves.extend((0..nm).map(|k| (Vec::new(), k, true)));
    }

    let (h, l) = (to_u32(header_rows), to_u32(label_cols));
    let mut cells = Vec::new();
    let mut toggles = Vec::new();
    let title = |k: usize| {
        plan.titles[k]
            .clone()
            .unwrap_or_else(|| plan.metrics[k].clone())
    };
    let header = |r: u32, c: u32, v: Cell, metric: Option<String>| LaidCell {
        r,
        c,
        v,
        f: None,
        part: PivotPart::Header,
        metric,
    };

    for d in 0..n {
        let unit = plan.units[m + d].as_deref();
        let mut g = 0;
        while g < paths.len() {
            let prefix = |p: &[Value]| keys(&p[..p.len().min(d + 1)]);
            let span = paths[g..]
                .iter()
                .take_while(|p| prefix(p) == prefix(&paths[g]))
                .count();
            let c = l + to_u32((g * nm) as u64);
            // No column path at all (no rows): its one leaf has a blank head.
            let label = paths[g].get(d);
            let v = label.map_or(Cell::Null, |v| label_cell(v, unit));
            cells.push(LaidCell {
                f: label.and_then(|v| label_period(v, unit)),
                ..header(d as u32, c, v, None)
            });
            g += span;
        }
        if d == 0 && with_total {
            cells.push(header(
                0,
                l + to_u32((paths.len() * nm) as u64),
                Cell::S { v: "Total".into() },
                None,
            ));
        }
    }
    if header_rows > n as u64 {
        for (i, (_, k, _)) in leaves.iter().enumerate() {
            cells.push(header(
                n as u32,
                l + i as u32,
                Cell::S { v: title(*k) },
                Some(plan.metrics[*k].clone()),
            ));
        }
    }
    let last_header: Vec<LaidCell> = plan
        .row_dims
        .iter()
        .enumerate()
        .map(|(i, dn)| {
            let v = column_title(input.viz, dn).unwrap_or_else(|| dn.clone());
            header(h - 1, i as u32, Cell::S { v }, None)
        })
        .collect();
    // Row field names share the last header row with metric names to their right.
    let split = cells
        .iter()
        .position(|c| c.r == h - 1)
        .unwrap_or(cells.len());
    cells.splice(split..split, last_header);

    let mut out = Vec::new();
    body.emit(&row_tree, &mut Vec::new(), 0, &mut out);
    if plan.show_col_totals {
        out.push(BodyRow {
            path: Vec::new(),
            kind: Kind::Grand,
            labels: vec![Label {
                depth: 0,
                v: Cell::S {
                    v: "Grand totals".into(),
                },
                f: None,
                part: PivotPart::GrandTotal,
                toggle: None,
            }],
        });
    }
    for (bi, br) in out.iter_mut().enumerate() {
        let r = h + bi as u32;
        br.labels.sort_by_key(|x| x.depth);
        for lab in br.labels.drain(..) {
            if let Some((collapsed, path)) = lab.toggle {
                toggles.push(Toggle {
                    r,
                    c: lab.depth,
                    collapsed,
                    path,
                });
            }
            cells.push(LaidCell {
                r,
                c: lab.depth,
                v: lab.v,
                f: lab.f,
                part: lab.part,
                metric: None,
            });
        }
        for (li, (cp, k, total)) in leaves.iter().enumerate() {
            let v = ix.cell(&br.path, cp, *k);
            let cell = match plan.share[*k] {
                None => value_cell(&v),
                Some(Share::Total) => share(&v, &ix.cell(&[], &[], *k)),
                Some(Share::Row) => share(&v, &ix.cell(&br.path, &[], *k)),
                Some(Share::Col) => share(&v, &ix.cell(&[], cp, *k)),
            };
            let Some(v) = cell else { continue };
            let part = match (br.kind, total) {
                (Kind::Grand, _) | (_, true) => PivotPart::GrandTotal,
                (Kind::Subtotal, false) => PivotPart::Subtotal,
                (Kind::Leaf, false) => PivotPart::Values,
            };
            cells.push(LaidCell {
                r,
                c: l + li as u32,
                v,
                f: None,
                part,
                metric: Some(plan.metrics[*k].clone()),
            });
        }
    }
    cells.sort_by_key(|c| (c.r, c.c));
    toggles.sort_by_key(|t| (t.r, t.c));

    Ok(PivotLayout {
        rows: to_u32(rows),
        cols: to_u32(cols),
        header_rows: h,
        label_cols: l,
        cells,
        toggles,
        body: out.into_iter().map(|b| b.path).collect(),
        leaves: leaves.into_iter().map(|(p, _, _)| p).collect(),
        row_dims: plan.row_dims,
        col_dims: plan.col_dims,
        metrics: plan
            .metrics
            .into_iter()
            .zip(plan.share.iter().map(Option::is_some))
            .collect(),
    })
}

impl PivotLayout {
    /// Which part the cell at (`r`, `c`) from the anchor belongs to, blanks included.
    pub fn part_at(&self, r: u32, c: u32) -> PartAt<'_> {
        let of = |part| PartAt {
            part,
            metric: None,
            share: false,
        };
        let Some(row) = r.checked_sub(self.header_rows) else {
            return of(PivotPart::Header);
        };
        let depth = self.body.get(row as usize).map_or(0, Vec::len);
        let (leaf, grand) = (depth == self.row_dims.len(), depth == 0);
        let Some(col) = c.checked_sub(self.label_cols) else {
            return of(match (grand, leaf) {
                (true, _) => PivotPart::GrandTotal,
                (_, true) => PivotPart::RowLabels,
                _ => PivotPart::Subtotal,
            });
        };
        let path = self.leaves.get(col as usize).map_or(0, Vec::len);
        let metric = self.metrics.get(col as usize % self.metrics.len().max(1));
        PartAt {
            part: match (grand || path < self.col_dims.len(), leaf) {
                (true, _) => PivotPart::GrandTotal,
                (_, true) => PivotPart::Values,
                _ => PivotPart::Subtotal,
            },
            metric: metric.map(|m| m.0.as_str()),
            share: metric.is_some_and(|m| m.1),
        }
    }

    /// The keys behind the value cell at (`r`, `c`) from the anchor; `None` off the values.
    pub fn paths(&self, r: u32, c: u32) -> Option<DrillCell> {
        let row = self.body.get(r.checked_sub(self.header_rows)? as usize)?;
        let col = self.leaves.get(c.checked_sub(self.label_cols)? as usize)?;
        let mut out = DrillCell::new();
        out.extend(self.row_dims.iter().cloned().zip(row.iter().cloned()));
        out.extend(self.col_dims.iter().cloned().zip(col.iter().cloned()));
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn number_text_matches_javascript_string() {
        // Each right-hand side is Node's `String(x)`.
        for (x, js) in [
            (1e21, "1e+21"),
            (1.5e-7, "1.5e-7"),
            (0.000001, "0.000001"),
            (123456789012345680000.0, "123456789012345680000"),
            (-0.5, "-0.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0 / 3.0, "0.3333333333333333"),
            (-1e-7, "-1e-7"),
            (9007199254740992.0, "9007199254740992"),
            (5e-324, "5e-324"),
            (-0.0, "0"),
        ] {
            assert_eq!(js_number_text(x), js, "{x:e}");
        }
    }

    #[test]
    fn decimal_text_is_the_browser_pattern() {
        for ok in ["0", "-0", "+5", "5.", ".5", "+.5e1", "1e3", "1E-3", "007"] {
            assert!(is_decimal_text(ok), "{ok}");
        }
        for no in [
            "", ".", "+", "e3", "1e", "1e+", "0x10", "1_000", "1,5", "--1", " 1", "Infinity", "٣",
        ] {
            assert!(!is_decimal_text(no), "{no}");
        }
    }

    #[test]
    fn markers_read_as_javascript_number() {
        assert_eq!(js_number(Some(&json!(null))), 0.0);
        assert_eq!(js_number(Some(&json!(" 0 "))), 0.0);
        assert_eq!(js_number(Some(&json!(""))), 0.0);
        assert_eq!(js_number(Some(&json!(false))), 0.0);
        assert_eq!(js_number(Some(&json!("0x0"))), 0.0);
        assert!(js_number(None).is_nan());
        assert!(js_number(Some(&json!("zero"))).is_nan());
        assert_eq!(js_number(Some(&json!(1))), 1.0);
    }

    #[test]
    fn javascript_trim_keeps_nel_and_strips_bom() {
        assert_eq!(js_trim("\u{feff}\u{a0} 7\t\n"), "7");
        assert_eq!(js_trim("\u{85}7"), "\u{85}7");
    }
}
