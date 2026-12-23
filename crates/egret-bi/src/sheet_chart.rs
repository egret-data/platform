//! Dashboard tiles backed by a workbook chart tab (R5 Sheets S3 B7).
//!
//! `egret-bi` owns the card; `egret-sheets` owns the workbook and the run. The two meet at
//! [`SheetChartPort`], which the server injects as an `Extension` on the dashboard routes. A
//! build without the sheets module simply has no port: adding a tile and running one then answer
//! `503 sheets_not_enabled`, and every other card type is unaffected.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::{request::Parts, StatusCode};
use egret_analytics_api::{SheetChartError, SheetChartPort};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{BiApiError, BiError};

/// Card type of a tile that shows a workbook chart tab.
pub(crate) const CARD_TYPE: &str = "sheet_chart";

/// Audit action for adding a workbook chart to a dashboard; the resource is the workbook.
pub(crate) const AUDIT_DASHBOARD_ADD: &str = "sheet.dashboard_add";

const NOT_ENABLED: &str = "Workbook charts are not available in this workspace";

/// The injected port, if the server wired one. Never rejects.
pub(crate) struct SheetPort(pub Option<Arc<dyn SheetChartPort>>);

impl<S: Send + Sync> FromRequestParts<S> for SheetPort {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(SheetPort(
            parts.extensions.get::<Arc<dyn SheetChartPort>>().cloned(),
        ))
    }
}

impl SheetPort {
    /// The port, or `503 sheets_not_enabled`.
    pub(crate) fn require(&self) -> Result<&Arc<dyn SheetChartPort>, BiApiError> {
        self.0.as_ref().ok_or_else(|| {
            BiError::Coded {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({ "error": "Workbook charts are not available on this server", "code": "sheets_not_enabled" }),
            }
            .into()
        })
    }
}

/// Where a `sheet_chart` card points, read from its `options`.
pub(crate) fn target(options: &Value) -> Option<(Uuid, String)> {
    let wb = options.get("workbook_id")?.as_str()?.parse().ok()?;
    let tab = options.get("tab_key")?.as_str()?;
    (!tab.is_empty()).then(|| (wb, tab.to_owned()))
}

fn coded(status: StatusCode, msg: &str, code: &str) -> BiApiError {
    BiError::Coded {
        status,
        body: json!({ "error": msg, "code": code }),
    }
    .into()
}

/// The sentence a viewer reads on a removed chart.
fn gone_sentence(workbook: &Option<String>) -> String {
    match workbook {
        Some(name) => format!("This chart was removed from the workbook {name}"),
        None => "This chart was removed from its workbook".to_owned(),
    }
}

/// Port refusal → HTTP, for adding a tile and for viewing one.
pub(crate) fn http_error(e: SheetChartError) -> BiApiError {
    match e {
        SheetChartError::NotFound => coded(
            StatusCode::NOT_FOUND,
            "workbook or chart tab not found",
            "not_found",
        ),
        SheetChartError::NotAChart => coded(
            StatusCode::BAD_REQUEST,
            "This tab is not a chart",
            "invalid_input",
        ),
        SheetChartError::Forbidden => coded(
            StatusCode::FORBIDDEN,
            "You do not have access to the data behind this chart",
            "source_forbidden",
        ),
        SheetChartError::Gone { workbook } => coded(
            StatusCode::GONE,
            &gone_sentence(&workbook),
            "sheet_chart_gone",
        ),
        SheetChartError::NotEnabled => coded(
            StatusCode::SERVICE_UNAVAILABLE,
            NOT_ENABLED,
            "sheets_not_enabled",
        ),
        SheetChartError::Invalid(m) => coded(StatusCode::BAD_REQUEST, &m, "invalid_input"),
        SheetChartError::Engine(m) => coded(StatusCode::BAD_GATEWAY, &m, "engine_error"),
        e @ SheetChartError::TooHeavy => coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            &e.to_string(),
            "viz_too_heavy",
        ),
    }
}

/// Port refusal → the `400` a layout save answers, naming the card.
fn save_error(i: usize, e: SheetChartError) -> BiApiError {
    let why = match e {
        SheetChartError::NotFound => "the workbook or chart tab was not found".to_owned(),
        SheetChartError::NotAChart => "this tab is not a chart".to_owned(),
        SheetChartError::Forbidden => "you cannot read this workbook".to_owned(),
        SheetChartError::Gone { workbook } => gone_sentence(&workbook),
        SheetChartError::NotEnabled => NOT_ENABLED.to_owned(),
        SheetChartError::Invalid(m) | SheetChartError::Engine(m) => m,
        e @ SheetChartError::TooHeavy => e.to_string(),
    };
    egret_core::Error::InvalidInput(format!("cards[{i}]: {why}")).into()
}

/// Validate the `sheet_chart` cards of a layout save. A card that is already on the dashboard
/// with the same target is left alone, so a tile whose workbook was trashed (or whose access was
/// lost) never stops the rest of the dashboard being saved; a new or re-pointed one must pass
/// [`SheetChartPort::check`] as the caller, which also keeps another workspace's workbook out.
///
/// `options.workbook_id` is rewritten to the canonical lowercase-hyphenated spelling: `Uuid::parse`
/// also takes uppercase, braced and hyphenless ids, and the usage list compares the stored text
/// (so it can use the 0305 index), so a tile stored as sent would be missed there.
///
/// `restoring` is a revert: its tiles were checked when that revision was saved, so a workbook
/// trashed, a tab deleted or a chart tab turned into another kind since (`Gone`, `NotFound`,
/// `NotAChart`) does not stop the revert; the tile is stored and renders the answer a live tile in
/// that state renders. Every other refusal, `Forbidden` above all, still
/// applies to the reverting editor exactly as it does to a live save.
pub(crate) async fn validate_cards(
    port: &SheetPort,
    ctx: &egret_core::WorkspaceContext,
    existing: &[crate::dashboard::DashboardCard],
    cards: &mut [crate::model::CardInput],
    restoring: bool,
) -> Result<(), BiApiError> {
    for (i, c) in cards.iter_mut().enumerate() {
        if c.card_type != CARD_TYPE {
            continue;
        }
        let (wb, tab) = target(&c.options).ok_or_else(|| {
            BiApiError::from(egret_core::Error::InvalidInput(format!(
                "cards[{i}]: a sheet chart needs options.workbook_id and options.tab_key"
            )))
        })?;
        c.options["workbook_id"] = Value::String(wb.to_string());
        let unchanged = c.id.is_some_and(|id| {
            existing.iter().any(|e| {
                e.id == id
                    && e.card_type == CARD_TYPE
                    && target(&e.options) == Some((wb, tab.clone()))
            })
        });
        if unchanged {
            continue;
        }
        match port.require()?.check(ctx, wb, &tab).await {
            Ok(()) => {}
            Err(
                SheetChartError::Gone { .. }
                | SheetChartError::NotFound
                | SheetChartError::NotAChart,
            ) if restoring => {}
            Err(e) => return Err(save_error(i, e)),
        }
    }
    Ok(())
}
