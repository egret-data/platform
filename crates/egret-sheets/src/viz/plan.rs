//! Plan a pivot or chart (S3 spec §4.3): validate, then ask Explore's `chartquery::build` for the SQL
//! over the source tab's compiled relation.
//!
//! No user text is ever written into SQL here. Names are resolved against the viewer's fields and
//! rendered by `quote_ident`; filter values are bound `?` params compiled by the S1 filter compiler;
//! units come from a fixed list.

use std::collections::HashMap;

use egret_bi::chartquery::{self, BoxplotSpec, OrderBy, QuerySpec, MAX_CHART_ROWS};
use egret_bi::SourceSpec;
use egret_query_api::{Engine, Param};
use sha2::{Digest, Sha256};

use crate::calc::CalcPlan;
use crate::dto::{ColumnMeta, ColumnType};
use crate::filters;

use super::fields::{self, Field};
use super::{
    parse_metric, MetricRef, SheetViz, VizError, CHART_TYPES, MAX_COLUMNS_ZONE, MAX_FILTERS_ZONE,
    MAX_ROWS_ZONE, MAX_VALUES_ZONE, PIVOT_TYPE, TEMPORAL_UNITS,
};

pub struct VizInput<'a> {
    /// S2 plan of the source tab (pinned `FROM`, calc `v`/`e` aliases).
    pub calc: &'a CalcPlan,
    /// The viewer's columns of the source tab.
    pub columns: &'a [ColumnMeta],
    pub viz: &'a SheetViz,
    pub max_rows: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VizPlan {
    pub sql: String,
    /// Bound values, in placeholder order: the relation's, then the viz filters'.
    pub params: Vec<Param>,
    /// `(field id, result column of count_if(<id>__e IS NOT NULL))` per calculated value column.
    pub error_probes: Vec<(String, String)>,
    /// The `LIMIT` sent: one past `max_rows` (capped at Explore's ceiling) so the caller can tell
    /// that rows were cut. Rows `>= row_limit` means "truncated".
    pub row_limit: i64,
    /// sha256 of the SQL and its params, for the cache key.
    pub fingerprint: String,
}

/// Most rollup groups a viz may carry: a pivot's `[rows, cols]` (spec §4.2). Each more group
/// multiplies the grouping sets the engine computes.
pub const MAX_ROLLUP_GROUPS: usize = 2;

/// The Rows/Columns caps (spec §4.3), read from the spec the engine runs and never from the
/// client's `settings`. Rows = the first rollup group plus every dimension in no group (a
/// chart has no groups, so all its dimensions); Columns = the second group. Raw-record
/// `columns` count against Columns too.
pub(crate) fn check_zones(spec: &super::VizSpec) -> Result<(), VizError> {
    fn distinct<'a>(it: impl Iterator<Item = &'a String>) -> Vec<&'a String> {
        let mut out: Vec<&String> = Vec::new();
        for s in it {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }
    let groups = &spec.rollup_groups;
    if groups.len() > MAX_ROLLUP_GROUPS {
        return Err(VizError::Unsupported(format!(
            "{} rollup groups",
            groups.len()
        )));
    }
    let empty = Vec::new();
    let first = groups.first().unwrap_or(&empty);
    let second = groups.get(1).unwrap_or(&empty);
    let ungrouped = spec
        .dimensions
        .iter()
        .filter(|d| !first.contains(d) && !second.contains(d));
    let rows = distinct(first.iter().chain(ungrouped));
    if rows.len() > MAX_ROWS_ZONE {
        return Err(VizError::TooManyFields {
            zone: "rows",
            max: MAX_ROWS_ZONE,
        });
    }
    let cols = distinct(second.iter());
    if cols.len() > MAX_COLUMNS_ZONE || distinct(spec.columns.iter()).len() > MAX_COLUMNS_ZONE {
        return Err(VizError::TooManyFields {
            zone: "columns",
            max: MAX_COLUMNS_ZONE,
        });
    }
    Ok(())
}

fn push_missing(missing: &mut Vec<String>, id: &str) {
    if !missing.iter().any(|m| m == id) {
        missing.push(id.to_string());
    }
}

pub fn plan(input: &VizInput) -> Result<VizPlan, VizError> {
    let viz = input.viz;
    let spec = &viz.params.spec;

    // 1. Shape.
    let is_pivot = viz.viz_type == PIVOT_TYPE;
    if !is_pivot && !CHART_TYPES.contains(&viz.viz_type.as_str()) {
        return Err(VizError::BadVizType(viz.viz_type.clone()));
    }
    if !spec.filters.is_empty() {
        return Err(VizError::FiltersInSpec);
    }
    check_zones(spec)?;
    if spec.metrics.len() > MAX_VALUES_ZONE {
        return Err(VizError::TooManyFields {
            zone: "values",
            max: MAX_VALUES_ZONE,
        });
    }
    if viz.filters.len() > MAX_FILTERS_ZONE {
        return Err(VizError::TooManyFields {
            zone: "filters",
            max: MAX_FILTERS_ZONE,
        });
    }

    // 2. Names → fields.
    let fs = fields::fields(input.calc, input.columns);
    let mut metrics: Vec<MetricRef> = Vec::new();
    for name in &spec.metrics {
        let m = parse_metric(name)?;
        if !metrics.contains(&m) {
            metrics.push(m);
        }
    }
    let mut missing: Vec<String> = Vec::new();
    for id in spec.dimensions.iter().chain(&spec.columns) {
        if fields::find(&fs, id).is_none() {
            push_missing(&mut missing, id);
        }
    }
    for m in &metrics {
        if let MetricRef::Field { field, .. } = m {
            if fields::find(&fs, field).is_none() {
                push_missing(&mut missing, field);
            }
        }
    }
    for g in spec.rollup_groups.iter().flatten() {
        if fields::find(&fs, g).is_none() {
            push_missing(&mut missing, g);
        }
    }
    for o in &spec.orderby {
        let named = spec.dimensions.contains(&o.field)
            || spec.columns.contains(&o.field)
            || spec.metrics.contains(&o.field)
            || boxplot_category(spec) == Some(&o.field);
        if !named {
            push_missing(&mut missing, &o.field);
        }
    }
    for f in &viz.filters {
        if fields::find(&fs, &f.column).is_none() {
            push_missing(&mut missing, &f.column);
        }
    }
    if let Some(b) = &spec.boxplot {
        for id in [&b.category, &b.value] {
            if fields::find(&fs, id).is_none() {
                push_missing(&mut missing, id);
            }
        }
    }
    for key in spec.temporal_units.keys() {
        if fields::find(&fs, key).is_none() {
            push_missing(&mut missing, key);
        }
    }
    if !missing.is_empty() {
        return Err(VizError::FieldMissing(missing));
    }

    // 3. Temporal units: a fixed list, on date fields that the query selects.
    for (key, unit) in &spec.temporal_units {
        let ty = fields::find(&fs, key).map(|f| f.ty);
        if !TEMPORAL_UNITS.contains(&unit.as_str())
            || !matches!(ty, Some(ColumnType::D | ColumnType::Ts))
        {
            return Err(VizError::BadTemporalUnit(unit.clone()));
        }
        if !spec.dimensions.contains(key)
            && !spec.columns.contains(key)
            && boxplot_category(spec) != Some(key)
        {
            return Err(VizError::Unsupported(format!(
                "temporal unit on unselected field {key:?}"
            )));
        }
    }

    // 4. Synthetic columns and metrics; calculated value columns get an error probe (S3-8).
    let columns = fields::synth_columns(input.calc, input.columns);
    let mut synth = Vec::new();
    let mut probes: Vec<(String, String)> = Vec::new();
    for (i, m) in metrics.iter().enumerate() {
        synth.push(fields::synth_metric_in(m, &fs, i as i32)?);
        if let MetricRef::Field { field, .. } = m {
            let is_calc = fields::find(&fs, field).is_some_and(|f: &Field| f.calc);
            if is_calc && !probes.iter().any(|(id, _)| id == field) {
                synth.push(fields::probe_metric(
                    field,
                    (metrics.len() + probes.len()) as i32,
                ));
                probes.push((field.clone(), fields::probe_name(field)));
            }
        }
    }
    if let Some(b) = &spec.boxplot {
        let v = fields::find(&fs, &b.value).map(|f| f.ty);
        if v != Some(ColumnType::N) {
            return Err(VizError::Unsupported(
                "boxplot value must be a number".into(),
            ));
        }
    }

    // 5. Virtual source: the tab's relation, calculated columns projected under their ids, the
    //    viz filters as bound predicates (spec §4.3 step 4).
    let source_types: HashMap<String, ColumnType> = fs
        .iter()
        .filter(|f| !f.calc)
        .map(|f| (f.id.clone(), f.ty))
        .collect();
    let clause =
        filters::compile_strict_with_calc(&viz.filters, &source_types, &input.calc.calc_types())
            .map_err(|e| VizError::Unsupported(format!("{}: {}", e.field, e.message)))?;
    let mut select = String::from("SELECT *");
    for f in fs.iter().filter(|f| f.calc) {
        select.push_str(", ");
        select.push_str(&fields::calc_projection(&f.id));
    }
    let mut source_sql = format!("{select} FROM {}", input.calc.relation);
    if !clause.is_empty() {
        source_sql.push_str(" WHERE ");
        source_sql.push_str(&clause.sql);
    }
    let mut params = input.calc.params.clone();
    params.extend(clause.params);

    // 6. Explore builds the statement. `spec.filters` is empty, so it renders no user value.
    let row_limit = input.max_rows.saturating_add(1).clamp(1, MAX_CHART_ROWS);
    let mut query_metrics: Vec<String> = metrics.iter().map(|m| m.name()).collect();
    query_metrics.extend(probes.iter().map(|(_, alias)| alias.clone()));
    let q = QuerySpec {
        metrics: query_metrics,
        dimensions: spec.dimensions.clone(),
        columns: spec.columns.clone(),
        filters: Vec::new(),
        orderby: spec
            .orderby
            .iter()
            .map(|o| OrderBy {
                field: o.field.clone(),
                desc: o.desc,
            })
            .collect(),
        row_limit,
        rollup_groups: spec.rollup_groups.clone(),
        temporal_units: spec.temporal_units.clone().into_iter().collect(),
        boxplot: spec.boxplot.as_ref().map(|b| BoxplotSpec {
            category: b.category.clone(),
            value: b.value.clone(),
        }),
    };
    let sql = chartquery::build(
        Engine::Trino,
        &SourceSpec::Virtual { sql: source_sql },
        &columns,
        &synth,
        &q,
    )
    .map_err(|e| VizError::Unsupported(e.to_string()))?;

    let mut h = Sha256::new();
    h.update(sql.as_bytes());
    h.update(format!("{params:?}").as_bytes());
    let fingerprint = hex::encode(h.finalize());
    Ok(VizPlan {
        sql,
        params,
        error_probes: probes,
        row_limit,
        fingerprint,
    })
}

/// A box plot's category: the one field it groups by, outside `dimensions`.
pub(crate) fn boxplot_category(spec: &super::VizSpec) -> Option<&String> {
    spec.boxplot.as_ref().map(|b| &b.category)
}
