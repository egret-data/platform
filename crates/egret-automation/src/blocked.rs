//! KI-389 (S2): a **Blocked** dataset (an explicit `deny` object grant) also stops scheduled
//! reports and alerts. A schedule reads the dataset as its OWNER on a timer, so the block that
//! the interactive routes enforce for a caller has to be enforced for the owner too: at save
//! time (403, nothing is written) and at run time (the run fails with a clear reason, nothing is
//! rendered, queried or delivered).
//!
//! The decision is [`egret_bi::blocked::dataset_blocked_for_user`], the same one the chart and
//! dashboard routes use, so the two can not drift. Fail closed: an error while deciding is an
//! error, never "allowed".

use egret_bi::{ChartRepo, DashboardRepo};
use egret_metastore::Db;
use uuid::Uuid;

/// The chart and dashboard objects a schedule reads, as `(kind, id)` with kind `chart` or
/// `dashboard`.
pub type Objects = Vec<(&'static str, Uuid)>;

/// The first dataset behind `objects` that is Blocked for `owner`, if any. A dashboard counts
/// through its chart cards. An object that no longer exists is skipped: its absence is reported
/// by the existence checks, not here.
pub async fn blocked_dataset(
    db: &Db,
    pdp: &dyn egret_core::authz::Pdp,
    charts: &ChartRepo,
    dashboards: &DashboardRepo,
    workspace_id: Uuid,
    owner: Uuid,
    objects: &[(&str, Uuid)],
) -> Result<Option<Uuid>, String> {
    let mut chart_ids: Vec<Uuid> = Vec::new();
    for (kind, id) in objects {
        match *kind {
            "chart" => chart_ids.push(*id),
            _ => {
                let Some(d) = dashboards
                    .get(*id, workspace_id)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    continue;
                };
                for card in dashboards.cards(d.id).await.map_err(|e| e.to_string())? {
                    if card.card_type == "chart" {
                        chart_ids.extend(card.chart_id);
                    }
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    for chart_id in chart_ids {
        let Some(chart) = charts
            .get(chart_id, workspace_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        if !seen.insert(chart.dataset_id) {
            continue;
        }
        if egret_bi::blocked::dataset_blocked_for_user(
            db,
            pdp,
            workspace_id,
            owner,
            chart.dataset_id,
        )
        .await
        .map_err(|e| e.to_string())?
        {
            return Ok(Some(chart.dataset_id));
        }
    }
    Ok(None)
}
