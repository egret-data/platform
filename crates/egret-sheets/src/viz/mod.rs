//! Pivot and chart tabs (S3 spec §4–§6): a doc `SheetViz` becomes Explore SQL.
//!
//! This module holds the doc-shaped types the planner reads, the metric-name grammar and the error
//! type. [`fields`] makes the synthetic dataset columns and metrics, [`plan`] builds the SQL through
//! `egret_bi::chartquery::build`. Nothing here reads data or checks rights: the caller runs the
//! plan as the viewer (B3).
//!
//! `SheetViz`/`VizSource`/`VizParams`/`VizSpec` are the internal mirror of spec §5's `viz` object
//! (serde-compatible with the doc JSON). B1's OpenAPI DTOs map onto them field for field; B3
//! connects the two.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::dto::{ColumnMeta, ColumnType, FilterSpec};

pub mod cache;
pub mod drill;
pub mod fields;
pub mod layout;
pub mod plan;
pub mod port;
pub mod range;
pub mod run;

/// Allowed `viz_type` of a chart tab (spec §6.1): `chartparams::VIZ_TYPES` minus `table`,
/// `pivot_table` (use a pivot tab), `object` and `map`.
pub const CHART_TYPES: &[&str] = &[
    "bar",
    "row",
    "line",
    "area",
    "scatter",
    "combo",
    "pie",
    "scalar",
    "smartscalar",
    "progress",
    "gauge",
    "funnel",
    "waterfall",
    "boxplot",
    "sankey",
];

/// `viz_type` of a pivot tab.
pub const PIVOT_TYPE: &str = "pivot_table";

/// Spec §4.3 limits.
pub const MAX_ROWS_ZONE: usize = 4;
pub const MAX_COLUMNS_ZONE: usize = 3;
pub const MAX_VALUES_ZONE: usize = 10;
pub const MAX_FILTERS_ZONE: usize = 10;

/// Temporal units a pivot or chart may group by (spec §4.1).
pub const TEMPORAL_UNITS: &[&str] = &["day", "week", "month", "quarter", "year"];

// ── doc shapes (spec §5) ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetViz {
    pub source: VizSource,
    pub viz_type: String,
    pub params: VizParams,
    #[serde(default)]
    pub filters: Vec<FilterSpec>,
}

/// Exactly one of the three is set in a valid doc (B4 checks); the planner never reads it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VizSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VizParams {
    pub version: u32,
    pub spec: VizSpec,
    #[serde(default)]
    pub settings: serde_json::Value,
}

/// Explore's `QuerySpec` as saved in a doc. `filters` must be `[]` (user filters live in
/// `SheetViz::filters`); it is typed loosely so any stray content is reported, not dropped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VizSpec {
    #[serde(default)]
    pub metrics: Vec<String>,
    #[serde(default)]
    pub dimensions: Vec<String>,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub filters: Vec<serde_json::Value>,
    #[serde(default)]
    pub orderby: Vec<VizOrderBy>,
    #[serde(default)]
    pub row_limit: i64,
    #[serde(default)]
    pub rollup_groups: Vec<Vec<String>>,
    #[serde(default)]
    pub temporal_units: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boxplot: Option<VizBoxplot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VizOrderBy {
    pub field: String,
    #[serde(default)]
    pub desc: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VizBoxplot {
    pub category: String,
    pub value: String,
}

// ── metrics ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Agg {
    Sum,
    Avg,
    Min,
    Max,
    Count,
    CountDistinct,
}

impl Agg {
    pub fn token(self) -> &'static str {
        match self {
            Agg::Sum => "sum",
            Agg::Avg => "avg",
            Agg::Min => "min",
            Agg::Max => "max",
            Agg::Count => "count",
            Agg::CountDistinct => "count_distinct",
        }
    }

    fn from_token(t: &str) -> Option<Self> {
        Some(match t {
            "sum" => Agg::Sum,
            "avg" => Agg::Avg,
            "min" => Agg::Min,
            "max" => Agg::Max,
            "count" => Agg::Count,
            "count_distinct" => Agg::CountDistinct,
            _ => return None,
        })
    }

    /// The name a person sees ("Sum", "Count distinct").
    pub fn label(self) -> &'static str {
        match self {
            Agg::Sum => "Sum",
            Agg::Avg => "Average",
            Agg::Min => "Min",
            Agg::Max => "Max",
            Agg::Count => "Count",
            Agg::CountDistinct => "Count distinct",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetricRef {
    /// `count:*`: the number of rows.
    Rows,
    Field {
        agg: Agg,
        field: String,
    },
}

impl MetricRef {
    /// The metric's name, which is also its column in the result.
    pub fn name(&self) -> String {
        match self {
            MetricRef::Rows => "count:*".to_string(),
            MetricRef::Field { agg, field } => format!("{}:{field}", agg.token()),
        }
    }
}

/// `"sum:revenue"`, `"count:*"`. The split is at the first `:`; the field is everything after it.
/// Whether the field exists is checked against the viewer's columns by the planner, never here.
pub fn parse_metric(name: &str) -> Result<MetricRef, VizError> {
    let bad = || VizError::Unsupported(format!("metric {name:?}"));
    let (a, f) = name.split_once(':').ok_or_else(bad)?;
    let agg = Agg::from_token(a).ok_or_else(bad)?;
    if f.is_empty() {
        return Err(bad());
    }
    if f == "*" {
        return if agg == Agg::Count {
            Ok(MetricRef::Rows)
        } else {
            Err(bad())
        };
    }
    Ok(MetricRef::Field {
        agg,
        field: f.to_string(),
    })
}

// ── errors (spec §6.3) ──────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VizError {
    /// Field ids the viewer's source tab does not have (or whose calculated column is broken).
    FieldMissing(Vec<String>),
    AggregateNotAllowed {
        agg: Agg,
        field: String,
        ty: ColumnType,
    },
    FiltersInSpec,
    TooManyFields {
        zone: &'static str,
        max: usize,
    },
    BadVizType(String),
    BadTemporalUnit(String),
    Unsupported(String),
    /// The data tab (or pivot) the viz reads was deleted (`viz_source_missing`).
    SourceMissing,
    /// The cells a chart reads were deleted (`viz_source_missing`).
    CellsGone,
    /// A sheet-range source reached a path that reads data tabs (the run branches before).
    RangeSource,
    /// Something a sheet-range chart cannot do (`invalid_input`); the sentence is the message.
    RangeInput(&'static str),
}

/// What error sentences call things: built from the viewer's columns by the caller.
#[derive(Debug, Clone, Default)]
pub struct Labels {
    /// "pivot" or "chart".
    pub noun: String,
    /// The source data tab's name.
    pub tab: String,
    titles: HashMap<String, String>,
    /// Calculated columns that cannot be computed → the S2 sentence.
    broken: HashMap<String, String>,
}

impl Labels {
    pub fn new(noun: &str, tab: &str, columns: &[ColumnMeta]) -> Self {
        let mut titles = HashMap::new();
        let mut broken = HashMap::new();
        for c in columns {
            titles
                .entry(c.id.clone())
                .or_insert_with(|| c.title.clone());
            if let Some(e) = &c.error {
                broken.insert(c.id.clone(), e.message.clone());
            }
        }
        Labels {
            noun: noun.to_string(),
            tab: tab.to_string(),
            titles,
            broken,
        }
    }

    /// Titles for ids the viewer's columns no longer have (a column dropped upstream keeps the
    /// label the tab gave it). Never replaces a title already known.
    pub fn with_titles(mut self, extra: impl IntoIterator<Item = (String, String)>) -> Self {
        for (id, title) in extra {
            self.titles.entry(id).or_insert(title);
        }
        self
    }

    pub fn label(&self, id: &str) -> String {
        self.titles
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }
}

fn type_phrase(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::N => "a number",
        ColumnType::S => "text",
        ColumnType::B => "true/false",
        ColumnType::D => "a date",
        ColumnType::Ts => "a timestamp",
    }
}

fn join_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

impl VizError {
    /// The response `code` (spec §6.3); everything else is `invalid_input`.
    pub fn code(&self) -> &'static str {
        match self {
            VizError::FieldMissing(_) => "viz_field_missing",
            VizError::AggregateNotAllowed { .. } => "viz_aggregate_not_allowed",
            VizError::SourceMissing | VizError::CellsGone => "viz_source_missing",
            _ => "invalid_input",
        }
    }

    /// The sentence for the user. No engine text and no SQL: only labels and fixed words.
    pub fn message(&self, labels: &Labels) -> String {
        let noun = if labels.noun.is_empty() {
            "pivot"
        } else {
            labels.noun.as_str()
        };
        match self {
            VizError::FieldMissing(ids) => {
                let (broken, gone): (Vec<&String>, Vec<&String>) = ids
                    .iter()
                    .partition(|i| labels.broken.contains_key(i.as_str()));
                let mut parts = Vec::new();
                if !gone.is_empty() {
                    let names: Vec<String> = gone.iter().map(|i| labels.label(i)).collect();
                    let verb = if names.len() == 1 { "is" } else { "are" };
                    parts.push(format!(
                        "This {noun} uses {}, which {verb} no longer in {}. Remove {} or pick another field.",
                        join_and(&names),
                        labels.tab,
                        if names.len() == 1 { "it" } else { "them" },
                    ));
                }
                for id in broken {
                    parts.push(format!(
                        "This {noun} uses {}, which cannot be calculated: {} Remove it or pick another field.",
                        labels.label(id),
                        labels.broken[id.as_str()],
                    ));
                }
                parts.join(" ")
            }
            VizError::AggregateNotAllowed { agg, field, ty } => {
                let works = match agg {
                    Agg::Min | Agg::Max => "numbers and dates",
                    _ => "numbers",
                };
                let alt = match ty {
                    ColumnType::S | ColumnType::B => "Count or Count distinct",
                    _ => "Count, Count distinct, Min or Max",
                };
                format!(
                    "{} works on {works}; {} is {}. Use {alt}.",
                    agg.label(),
                    labels.label(field),
                    match ty {
                        ColumnType::N => "a number",
                        t => type_phrase(*t),
                    }
                )
            }
            VizError::FiltersInSpec => "Filters belong in the Filters zone.".to_string(),
            VizError::TooManyFields { zone, max } => {
                let z = match *zone {
                    "rows" => "Rows",
                    "columns" => "Columns",
                    "values" => "Values",
                    _ => "Filters",
                };
                format!("{z} can hold at most {max} fields.")
            }
            VizError::BadVizType(_) => "This chart type is not available in Sheets.".to_string(),
            VizError::BadTemporalUnit(_) => {
                "Dates can be grouped by day, week, month, quarter or year.".to_string()
            }
            VizError::Unsupported(_) | VizError::RangeSource => {
                format!("This {noun} cannot be calculated.")
            }
            VizError::SourceMissing => "The data tab this chart uses was deleted.".to_string(),
            VizError::CellsGone => {
                "The cells this chart uses were deleted. Pick another source.".to_string()
            }
            VizError::RangeInput(sentence) => (*sentence).to_string(),
        }
    }
}
