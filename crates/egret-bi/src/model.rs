//! BI domain→wire conversions, `From<Row>` impls, and re-exports of the wire
//! DTOs (which now live in `egret-analytics-api::bi`).
//!
//! The pure-serde wire DTOs now live in the leaf contract crate
//! `egret-analytics-api` (module `bi`) and are re-exported below so every
//! `crate::model::…` reference across this crate keeps resolving unchanged. What
//! stays here are the pieces that reference `egret-bi`-local domain types and so
//! cannot move to the leaf: the `*_dto` domain→wire conversions, `validate_layout`,
//! the `From<CardInput>/From<NewTabInput>` conversions into the local `NewCard`/
//! `NewTab` rows, and `ChartDataBody` (its `QuerySpec` field is `egret-bi`-local).

use crate::chart::Chart;
use crate::chartquery::QuerySpec;
use crate::dashboard::{Dashboard, DashboardCard, NewCard};
use crate::dataset::{Dataset, DatasetColumn, Metric};

pub use egret_analytics_api::bi::{
    AddColumnBody, CardInput, ChartDataResponse, ChartDto, ChartRunResponse, ConfirmQuery,
    CreateChart, CreateDashboard, CreateDataset, CreateFolder, CreateSource, DashboardCardDto,
    DashboardDetailDto, DashboardRevisionDto, DashboardSummaryDto, DashboardTabDto,
    DatasetColumnDto, DatasetDashboardUsageDto, DatasetDetailDto, DatasetRefreshDto,
    DatasetSummaryDto, DatasetUsageDto, DatasetUsageResponse, DuplicateDataset, FolderDto,
    MetricBody, MetricDto, NewTabInput, RenameFolder, SaveQuery, SavedQueryDto, SchemaColumn,
    SearchHit, SetDashboardCertification, SetDatasetCertification, SetFolder, SnippetBody,
    SnippetDto, UpdateChart, UpdateColumnBody, UpdateDashboard, UpdateDataset,
};

pub fn folder_dto(f: crate::folder::Folder) -> FolderDto {
    FolderDto {
        id: f.id.to_string(),
        name: f.name,
    }
}

pub fn dataset_kind(ds: &Dataset) -> &'static str {
    if ds.sql.is_some() {
        "virtual"
    } else {
        "physical"
    }
}

pub fn metric_dto(m: Metric) -> MetricDto {
    MetricDto {
        id: m.id.to_string(),
        metric_name: m.metric_name,
        expression: m.expression,
        data_type: m.data_type,
        type_generic: m.type_generic,
        verbose_name: m.verbose_name,
        description: m.description,
        ordinal: m.ordinal,
        format: m.format,
        certified: m.certified,
        certified_by: m.certified_by,
        certification_details: m.certification_details,
    }
}

pub fn summary_dto(ds: Dataset, column_count: i64) -> DatasetSummaryDto {
    DatasetSummaryDto {
        kind: dataset_kind(&ds),
        id: ds.id.to_string(),
        name: ds.name,
        description: ds.description,
        database_id: ds.database_id.to_string(),
        catalog: ds.catalog,
        schema: ds.schema_name,
        table: ds.table_name,
        column_count,
        folder_id: ds.folder_id.map(|u| u.to_string()),
        updated_at: ds.updated_at,
        deleted_at: ds.deleted_at,
        certified: ds.certified,
        bookmarked: false,
    }
}

pub fn summary_dto_bm(ds: Dataset, column_count: i64, bookmarked: bool) -> DatasetSummaryDto {
    DatasetSummaryDto {
        kind: dataset_kind(&ds),
        id: ds.id.to_string(),
        name: ds.name,
        description: ds.description,
        database_id: ds.database_id.to_string(),
        catalog: ds.catalog,
        schema: ds.schema_name,
        table: ds.table_name,
        column_count,
        folder_id: ds.folder_id.map(|u| u.to_string()),
        updated_at: ds.updated_at,
        deleted_at: ds.deleted_at,
        certified: ds.certified,
        bookmarked,
    }
}

pub fn detail_dto(
    ds: Dataset,
    columns: Vec<DatasetColumn>,
    metrics: Vec<Metric>,
) -> DatasetDetailDto {
    DatasetDetailDto {
        kind: dataset_kind(&ds),
        id: ds.id.to_string(),
        name: ds.name,
        description: ds.description,
        database_id: ds.database_id.to_string(),
        catalog: ds.catalog,
        schema: ds.schema_name,
        table: ds.table_name,
        sql: ds.sql,
        updated_at: ds.updated_at,
        columns: columns
            .into_iter()
            .map(|c| {
                let is_calculated = c.expression.is_some();
                DatasetColumnDto {
                    is_calculated,
                    column_name: c.column_name,
                    data_type: c.data_type,
                    type_generic: c.type_generic,
                    is_temporal: c.is_temporal,
                    ordinal: c.ordinal,
                    expression: c.expression,
                    verbose_name: c.verbose_name,
                    description: c.description,
                    groupby: c.groupby,
                    filterable: c.filterable,
                    format: c.format,
                    semantic_type: c.semantic_type,
                }
            })
            .collect(),
        metrics: metrics.into_iter().map(metric_dto).collect(),
        certified: ds.certified,
        certified_by: ds.certified_by,
        certification_details: ds.certification_details,
        deleted_at: ds.deleted_at,
    }
}

pub fn chart_dto(c: Chart) -> ChartDto {
    ChartDto {
        id: c.id.to_string(),
        dataset_id: c.dataset_id.to_string(),
        name: c.name,
        description: c.description,
        viz_type: c.viz_type,
        params: c.params,
        created_by: c.created_by.map(|u| u.to_string()),
        folder_id: c.folder_id.map(|u| u.to_string()),
        updated_at: c.updated_at,
        deleted_at: c.deleted_at,
        bookmarked: false,
    }
}

pub fn chart_dto_bm(c: Chart, bookmarked: bool) -> ChartDto {
    ChartDto {
        id: c.id.to_string(),
        dataset_id: c.dataset_id.to_string(),
        name: c.name,
        description: c.description,
        viz_type: c.viz_type,
        params: c.params,
        created_by: c.created_by.map(|u| u.to_string()),
        folder_id: c.folder_id.map(|u| u.to_string()),
        updated_at: c.updated_at,
        deleted_at: c.deleted_at,
        bookmarked,
    }
}

/// Build-only data request: produce SQL for a dataset + QuerySpec; the client submits it
/// to the existing /queries endpoint and polls.
///
/// Stays in `egret-bi` (not the leaf contract crate): its `query_spec` field is the
/// `egret-bi`-local [`QuerySpec`] query builder, which references `egret-query-api`
/// and other in-crate types and so cannot move to the leaf.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
pub struct ChartDataBody {
    pub dataset_id: uuid::Uuid,
    pub query_spec: QuerySpec,
}

/// `CardInput` → local `NewCard` row. Lives here (not the leaf) because `NewCard`
/// is an `egret-bi`-local type; the orphan rule allows `impl From<ForeignDto> for
/// LocalRow` to stay in this crate.
impl From<CardInput> for NewCard {
    fn from(v: CardInput) -> Self {
        NewCard {
            id: v.id,
            chart_id: v.chart_id,
            card_type: v.card_type,
            grid_col: v.grid_col,
            grid_row: v.grid_row,
            size_x: v.size_x,
            size_y: v.size_y,
            options: v.options,
            tab_index: v.tab_index,
        }
    }
}

/// `NewTabInput` → local `NewTab` row (see [`From<CardInput> for NewCard`]).
impl From<NewTabInput> for crate::dashboard::NewTab {
    fn from(v: NewTabInput) -> Self {
        crate::dashboard::NewTab {
            id: v.id,
            name: v.name,
            position: v.position,
        }
    }
}

/// Mirror Metabase's "can't mix tabs and null-tab cards": with tabs, every card needs an
/// in-range `tab_index`; without tabs, no card may carry one.
pub fn validate_layout(tabs: &[NewTabInput], cards: &[CardInput]) -> Result<(), egret_core::Error> {
    for c in cards {
        match c.tab_index {
            Some(i) if i >= tabs.len() => {
                return Err(egret_core::Error::InvalidInput(format!(
                    "card tab_index {i} out of range (0..{})",
                    tabs.len()
                )));
            }
            None if !tabs.is_empty() => {
                return Err(egret_core::Error::InvalidInput(
                    "every card needs a tab_index when the dashboard has tabs".into(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Server-managed fields that may ride along in a dashboard body or snapshot but are not part of
/// the layout a user edits. Changing only these is not a change.
const SERVER_MANAGED_DASHBOARD_FIELDS: [&str; 8] = [
    "updated_at",
    "updated_by",
    "created_at",
    "created_by",
    "revision",
    "revision_id",
    "revisions",
    "id",
];

/// Canonical form of a dashboard PUT body (or its stored equivalent) for no-op detection.
///
/// Key order does not matter, numbers compare numerically (`1.0 == 1`), and server-managed fields
/// plus card/tab ids are dropped: ids are client hints that `replace_layout` reconciles, and a
/// re-sent body from a seed script carries none while the stored snapshot carries the generated
/// ones. Arrays are NOT sorted — card order and array order inside options are real state.
pub fn normalise_dashboard_snapshot(value: &serde_json::Value) -> serde_json::Value {
    let Some(obj) = value.as_object() else {
        return normalise_json(value);
    };
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        if SERVER_MANAGED_DASHBOARD_FIELDS.contains(&k.as_str()) {
            continue;
        }
        let norm = match k.as_str() {
            "tabs" | "cards" => normalise_layout_items(v),
            _ => normalise_json(v),
        };
        out.insert(k.clone(), norm);
    }
    sorted_object(out)
}

/// True when two dashboard bodies describe the same layout.
pub fn dashboards_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    normalise_dashboard_snapshot(a) == normalise_dashboard_snapshot(b)
}

fn normalise_layout_items(value: &serde_json::Value) -> serde_json::Value {
    let Some(items) = value.as_array() else {
        return normalise_json(value);
    };
    serde_json::Value::Array(
        items
            .iter()
            .map(|item| match item.as_object() {
                Some(obj) => {
                    let mut out = serde_json::Map::new();
                    for (k, v) in obj {
                        if k == "id" {
                            continue;
                        }
                        out.insert(k.clone(), normalise_json(v));
                    }
                    sorted_object(out)
                }
                None => normalise_json(item),
            })
            .collect(),
    )
}

fn normalise_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(normalise_json).collect())
        }
        serde_json::Value::Object(obj) => {
            let mut out = serde_json::Map::new();
            for (k, v) in obj {
                out.insert(k.clone(), normalise_json(v));
            }
            sorted_object(out)
        }
        serde_json::Value::Number(n) => normalise_number(n),
        other => other.clone(),
    }
}

fn normalise_number(n: &serde_json::Number) -> serde_json::Value {
    if let Some(i) = n.as_i64() {
        return serde_json::Value::from(i);
    }
    if let Some(u) = n.as_u64() {
        return serde_json::Value::from(u);
    }
    let f = n.as_f64().unwrap_or(0.0);
    if f == 0.0 {
        return serde_json::Value::from(0);
    }
    if f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_992.0 {
        return serde_json::Value::from(f as i64);
    }
    serde_json::Value::from(f)
}

fn sorted_object(map: serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
    let mut pairs: Vec<(String, serde_json::Value)> = map.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = serde_json::Map::new();
    for (k, v) in pairs {
        out.insert(k, v);
    }
    serde_json::Value::Object(out)
}

pub fn dashboard_tab_dto(t: crate::dashboard::DashboardTab) -> DashboardTabDto {
    DashboardTabDto {
        id: t.id.to_string(),
        name: t.name,
        position: t.position,
    }
}

pub fn dashboard_summary_dto(
    d: Dashboard,
    card_count: i64,
    bookmarked: bool,
    can_manage: bool,
) -> DashboardSummaryDto {
    DashboardSummaryDto {
        id: d.id.to_string(),
        name: d.name,
        description: d.description,
        created_by: d.created_by.map(|u| u.to_string()),
        folder_id: d.folder_id.map(|u| u.to_string()),
        card_count,
        updated_at: d.updated_at,
        bookmarked,
        certified: d.certified,
        can_manage,
    }
}

pub fn dashboard_card_dto(c: DashboardCard) -> DashboardCardDto {
    DashboardCardDto {
        id: c.id.to_string(),
        chart_id: c.chart_id.map(|i| i.to_string()),
        card_type: c.card_type,
        grid_col: c.grid_col,
        grid_row: c.grid_row,
        size_x: c.size_x,
        size_y: c.size_y,
        options: c.options,
        tab_id: c.tab_id.map(|i| i.to_string()),
    }
}

/// `names` is `(created_by_name, updated_by_name)` from `DashboardRepo::attribution_names` —
/// passed in rather than fetched here so this stays a pure domain→wire conversion.
pub fn dashboard_detail_dto(
    d: Dashboard,
    tabs: Vec<crate::dashboard::DashboardTab>,
    cards: Vec<DashboardCard>,
    bookmarked: bool,
    names: (Option<String>, Option<String>),
    can_manage: bool,
) -> DashboardDetailDto {
    DashboardDetailDto {
        id: d.id.to_string(),
        name: d.name,
        description: d.description,
        parameters: d.parameters,
        created_by: d.created_by.map(|u| u.to_string()),
        created_by_name: names.0,
        created_at: d.created_at,
        updated_by: d.updated_by.map(|u| u.to_string()),
        updated_by_name: names.1,
        updated_at: d.updated_at,
        folder_id: d.folder_id.map(|u| u.to_string()),
        width: d.width,
        certified: d.certified,
        certified_by: d.certified_by,
        certification_details: d.certification_details,
        can_manage,
        deleted_at: d.deleted_at,
        bookmarked,
        tabs: tabs.into_iter().map(dashboard_tab_dto).collect(),
        cards: cards.into_iter().map(dashboard_card_dto).collect(),
    }
}

pub fn dashboard_revision_dto(
    r: crate::dashboard::DashboardRevision,
    name: Option<String>,
    is_current: bool,
) -> DashboardRevisionDto {
    DashboardRevisionDto {
        id: r.id.to_string(),
        kind: r.kind,
        created_at: r.created_at,
        created_by: r.created_by.map(|u| u.to_string()),
        created_by_name: name,
        is_current,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn validate_layout_rejects_mixed_and_out_of_range() {
        use super::{validate_layout, CardInput, NewTabInput};
        let tab = || NewTabInput {
            id: None,
            name: "T".into(),
            position: 0,
        };
        let card = |ti: Option<usize>| CardInput {
            id: None,
            chart_id: None,
            card_type: "chart".into(),
            grid_col: 0,
            grid_row: 0,
            size_x: 6,
            size_y: 4,
            options: serde_json::json!({}),
            tab_index: ti,
        };
        assert!(validate_layout(&[tab()], &[card(None)]).is_err()); // tabs but card has no index
        assert!(validate_layout(&[], &[card(Some(0))]).is_err()); // no tabs but card has index
        assert!(validate_layout(&[tab()], &[card(Some(1))]).is_err()); // out of range
        assert!(validate_layout(&[tab()], &[card(Some(0))]).is_ok()); // valid with tabs
        assert!(validate_layout(&[], &[card(None)]).is_ok()); // valid tabless
    }

    #[test]
    fn normalise_ignores_key_order_and_number_spelling() {
        use super::dashboards_equal;
        let a = serde_json::json!({
            "name": "D", "description": "", "parameters": [],
            "width": "fixed", "tabs": [], "cards": [{
                "chart_id": null, "card_type": "text", "grid_col": 0, "grid_row": 0,
                "size_x": 6, "size_y": 4, "options": {"b": 1, "a": {"y": 2, "x": 1.0}},
                "tab_index": null
            }]
        });
        let b = serde_json::json!({
            "width": "fixed", "cards": [{
                "tab_index": null, "options": {"a": {"x": 1, "y": 2.0}, "b": 1.0},
                "size_y": 4, "size_x": 6, "grid_row": 0, "grid_col": 0,
                "card_type": "text", "chart_id": null
            }],
            "tabs": [], "parameters": [], "description": "", "name": "D"
        });
        assert!(dashboards_equal(&a, &b));
    }

    #[test]
    fn normalise_keeps_array_order() {
        use super::dashboards_equal;
        let a = serde_json::json!({ "options": {"cols": [1, 2]} });
        let b = serde_json::json!({ "options": {"cols": [2, 1]} });
        assert!(!dashboards_equal(&a, &b), "array order is state");
        let cards_a = serde_json::json!({ "cards": [{"grid_col": 0}, {"grid_col": 6}] });
        let cards_b = serde_json::json!({ "cards": [{"grid_col": 6}, {"grid_col": 0}] });
        assert!(!dashboards_equal(&cards_a, &cards_b), "card order is state");
    }

    #[test]
    fn normalise_ignores_server_fields_and_layout_ids() {
        use super::dashboards_equal;
        let stored = serde_json::json!({
            "name": "D",
            "tabs": [{"id": "t1", "name": "A", "position": 0}],
            "cards": [{"id": "c1", "card_type": "text", "grid_col": 0}]
        });
        let incoming = serde_json::json!({
            "updated_at": "2026-01-01T00:00:00Z",
            "updated_by": "u1",
            "revision": 7,
            "revision_id": "r1",
            "name": "D",
            "tabs": [{"name": "A", "position": 0}],
            "cards": [{"card_type": "text", "grid_col": 0}]
        });
        assert!(dashboards_equal(&stored, &incoming));
    }

    #[test]
    fn normalise_treats_missing_and_null_as_different() {
        use super::dashboards_equal;
        assert!(!dashboards_equal(
            &serde_json::json!({ "a": null }),
            &serde_json::json!({})
        ));
    }

    #[test]
    fn normalise_keeps_u64_above_i64_max_exact() {
        use super::dashboards_equal;
        let a = serde_json::json!({ "n": 18446744073709551615u64 });
        let b = serde_json::json!({ "n": 18446744073709551614u64 });
        assert!(
            !dashboards_equal(&a, &b),
            "u64 above i64::MAX must not lose precision through f64"
        );
        assert!(dashboards_equal(
            &a,
            &serde_json::json!({ "n": 18446744073709551615u64 })
        ));

        let p: serde_json::Value = serde_json::from_str(r#"{"n":18446744073709551615}"#).unwrap();
        let q: serde_json::Value = serde_json::from_str(r#"{"n":18446744073709551614}"#).unwrap();
        assert!(!dashboards_equal(&p, &q), "the raw JSON path keeps u64 too");
        assert!(dashboards_equal(&p, &a));
    }
}
