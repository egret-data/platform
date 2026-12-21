//! KI-394 (S4): an automation that targets a chart, dashboard or dataset in the trash is
//! refused, following the interactive routes that hide trashed objects. A schedule reads its
//! target as its OWNER on a timer, so the check runs before any query, render or delivery; a
//! render payload refuses a trashed object with `NotFound` (404), the error used elsewhere for
//! trashed items.

use egret_bi::{ChartRepo, DashboardRepo, DatasetRepo};
use uuid::Uuid;

/// Whether the chart's dataset exists in `workspace_id` and is soft-deleted.
pub async fn chart_dataset_trashed(
    datasets: &DatasetRepo,
    workspace_id: Uuid,
    chart: &egret_bi::Chart,
) -> Result<bool, String> {
    let Some(ds) = datasets
        .get(chart.dataset_id)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(false);
    };
    Ok(ds.workspace_id == workspace_id && ds.deleted_at.is_some())
}

/// Whether any chart or dashboard in `objects` (a dashboard through its chart cards) is
/// trashed, or a chart behind them reads a trashed dataset. A missing object is skipped: the
/// callers' existence checks report it.
pub async fn targets_trashed(
    charts: &ChartRepo,
    dashboards: &DashboardRepo,
    datasets: &DatasetRepo,
    workspace_id: Uuid,
    objects: &[(&str, Uuid)],
) -> Result<bool, String> {
    let mut chart_ids: Vec<Uuid> = Vec::new();
    let mut seen_dash = std::collections::HashSet::new();
    for (kind, id) in objects {
        match *kind {
            "chart" => chart_ids.push(*id),
            _ => {
                if !seen_dash.insert(*id) {
                    continue;
                }
                let Some(d) = dashboards
                    .get(*id, workspace_id)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    continue;
                };
                if d.deleted_at.is_some() {
                    return Ok(true);
                }
                for card in dashboards.cards(d.id).await.map_err(|e| e.to_string())? {
                    if card.card_type == "chart" {
                        if let Some(chart_id) = card.chart_id {
                            chart_ids.push(chart_id);
                        }
                    }
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    for chart_id in chart_ids {
        if !seen.insert(chart_id) {
            continue;
        }
        let Some(chart) = charts
            .get(chart_id, workspace_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        if chart.deleted_at.is_some()
            || chart_dataset_trashed(datasets, workspace_id, &chart).await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
