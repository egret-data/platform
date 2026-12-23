//! The fields of a pivot or chart: the source data tab's columns as the viewer sees them, turned
//! into the synthetic `DatasetColumn`s and `Metric`s `chartquery::build` expects (spec §4.3 steps 2–3).
//!
//! Every synthetic column is *physical* (`expression: None`) and named by its field id. A source
//! column is already a column of the relation. A calculated column is projected under its id by
//! the virtual source SQL (`CASE WHEN "<id>__e" IS NULL THEN "<id>__v" END AS "<id>"`, see
//! [`calc_projection`]). The spec sketched `expression: Some(quote_ident(id))`, but
//! `egret_bi::calc::expand_calc_column` expands every quoted name that matches an expression
//! column and reports a self-reference as a cycle, so physical columns are the way to feed it
//! identifiers without changing its behaviour.

use egret_bi::{DatasetColumn, Metric};
use uuid::Uuid;

use crate::calc::{error_alias, value_alias, CalcPlan};
use crate::dto::{ColumnMeta, ColumnType};
use crate::seek::quote_ident;

use super::{Agg, MetricRef, VizError};

/// One usable field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub id: String,
    pub title: String,
    pub ty: ColumnType,
    /// A calculated column that compiled (not shadowed by a source column).
    pub calc: bool,
}

/// The fields a viz may use. A calculated column that cannot be computed, or one that is not in
/// the compiled plan, is not a field: using it is `FieldMissing`.
pub fn fields(calc: &CalcPlan, cols: &[ColumnMeta]) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    for c in cols {
        if out.iter().any(|f| f.id == c.id) {
            continue;
        }
        if c.calc && (c.error.is_some() || calc.calc(&c.id).is_none()) {
            continue;
        }
        out.push(Field {
            id: c.id.clone(),
            title: c.title.clone(),
            ty: c.ty,
            calc: c.calc,
        });
    }
    out
}

pub fn find<'a>(fields: &'a [Field], id: &str) -> Option<&'a Field> {
    fields.iter().find(|f| f.id == id)
}

/// Spec §4.1: which aggregates a field type allows.
pub fn allowed(agg: Agg, ty: ColumnType) -> bool {
    matches!(
        (agg, ty),
        (Agg::Count | Agg::CountDistinct, _)
            | (_, ColumnType::N)
            | (Agg::Min | Agg::Max, ColumnType::D | ColumnType::Ts)
    )
}

fn generic(ty: ColumnType) -> (&'static str, &'static str) {
    match ty {
        ColumnType::N => ("double", "numeric"),
        ColumnType::S => ("varchar", "string"),
        ColumnType::B => ("boolean", "boolean"),
        ColumnType::D => ("date", "temporal"),
        ColumnType::Ts => ("timestamp", "temporal"),
    }
}

/// `<id>` as the value of a calculated column: its value, or NULL where the cell is an error.
pub fn guarded_value(id: &str) -> String {
    format!(
        "CASE WHEN {} IS NULL THEN {} END",
        quote_ident(&error_alias(id)),
        quote_ident(&value_alias(id))
    )
}

/// The select item that exposes a calculated column under its id.
pub fn calc_projection(id: &str) -> String {
    format!("{} AS {}", guarded_value(id), quote_ident(id))
}

/// One `DatasetColumn` per usable field.
pub fn synth_columns(calc: &CalcPlan, cols: &[ColumnMeta]) -> Vec<DatasetColumn> {
    fields(calc, cols)
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let (data_type, type_generic) = generic(f.ty);
            DatasetColumn {
                column_name: f.id.clone(),
                data_type: data_type.into(),
                type_generic: type_generic.into(),
                is_temporal: matches!(f.ty, ColumnType::D | ColumnType::Ts),
                ordinal: i as i32,
                expression: None,
                verbose_name: f.title.clone(),
                description: String::new(),
                groupby: true,
                filterable: true,
                format: String::new(),
                semantic_type: String::new(),
            }
        })
        .collect()
}

/// The error probe metric of a calculated column: how many rows hold an error.
pub fn probe_name(id: &str) -> String {
    format!("__err:{id}")
}

pub fn probe_metric(id: &str, ordinal: i32) -> Metric {
    metric(
        &probe_name(id),
        format!("count_if({} IS NOT NULL)", quote_ident(&error_alias(id))),
        "bigint",
        "numeric",
        ordinal,
    )
}

fn metric(
    name: &str,
    expression: String,
    data_type: &str,
    type_generic: &str,
    ordinal: i32,
) -> Metric {
    Metric {
        id: Uuid::nil(),
        metric_name: name.to_string(),
        expression,
        data_type: data_type.into(),
        type_generic: type_generic.into(),
        verbose_name: name.to_string(),
        description: String::new(),
        ordinal,
        format: String::new(),
        certified: false,
        certified_by: String::new(),
        certification_details: String::new(),
    }
}

/// The `Metric` for `m`. Identifiers are quoted with [`quote_ident`]; the field must be a usable
/// field (`FieldMissing` otherwise) and the aggregate allowed for its type.
pub fn synth_metric(
    m: &MetricRef,
    calc: &CalcPlan,
    cols: &[ColumnMeta],
) -> Result<Metric, VizError> {
    let fs = fields(calc, cols);
    synth_metric_in(m, &fs, 0)
}

pub(crate) fn synth_metric_in(
    m: &MetricRef,
    fs: &[Field],
    ordinal: i32,
) -> Result<Metric, VizError> {
    match m {
        MetricRef::Rows => Ok(metric(
            &m.name(),
            "count(*)".into(),
            "bigint",
            "numeric",
            ordinal,
        )),
        MetricRef::Field { agg, field } => {
            let f = find(fs, field).ok_or_else(|| VizError::FieldMissing(vec![field.clone()]))?;
            if !allowed(*agg, f.ty) {
                return Err(VizError::AggregateNotAllowed {
                    agg: *agg,
                    field: field.clone(),
                    ty: f.ty,
                });
            }
            let x = if f.calc {
                guarded_value(&f.id)
            } else {
                quote_ident(&f.id)
            };
            let expression = match agg {
                Agg::CountDistinct => format!("count(DISTINCT {x})"),
                a => format!("{}({x})", a.token().split('_').next().unwrap_or("count")),
            };
            let (data_type, type_generic) = match agg {
                Agg::Count | Agg::CountDistinct => ("bigint", "numeric"),
                Agg::Min | Agg::Max => generic(f.ty),
                _ => ("double", "numeric"),
            };
            Ok(metric(
                &m.name(),
                expression,
                data_type,
                type_generic,
                ordinal,
            ))
        }
    }
}
