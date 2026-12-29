//! G6: the preview of Extract, Update extract and Explode, and how any of them is refused.
//! The write is an op of `POST …/cells` ([`crate::routes_cells`]).

use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::SubsecRound;
use egret_core::authz::require_object;
use egret_core::http::ErrorBody;
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit;
use crate::collab::lease::{self, LeaseCheck, WriteGuard};
use crate::collab::routes_edit::lease_refused;
use crate::dto::{
    CellOp, CellRange, ExtractBlock, ExtractBlockKind, ExtractLink, ExtractMode, ExtractPreview,
    ExtractPreviewRequest, SheetTab, ValidationError, Workbook,
};
use crate::extract::write::How;
use crate::extract::{self, links, Ask, Extracted};
use crate::routes_workbook::{
    domain, find_tab, parse_body, resolve, thousands, SheetsApiState, SheetsHttpError,
    SheetsResult, PERM_WRITE,
};
use crate::settings::SheetsSettings;
use crate::sheet::content::Grid;
use crate::sheet::objects::a1_range;

/// Why an extract is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractRefused {
    /// 403: no `sheet:export`.
    Forbidden,
    /// 403: `sheets.paste_from_data = block`.
    Blocked,
    /// 413: more than `limit` cells.
    TooLarge { cells: u64, limit: u64 },
    /// 413: the texts of the table are more than `max_bytes`.
    TooMuchText { max_bytes: usize },
    /// 409: something is in the way in `range`.
    TargetNotEmpty { range: CellRange },
    /// 409: what the person reviewed is no longer true.
    ReviewChanged,
    /// 409: the linked table is gone.
    SourceGone,
    /// 400: another op in the same request.
    NotAlone,
}

impl IntoResponse for ExtractRefused {
    fn into_response(self) -> Response {
        let (status, code, error, details) = match self {
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                "extract_forbidden",
                "You can edit this workbook but not copy its data into cells. Ask a workspace \
                 admin for export access."
                    .to_string(),
                None,
            ),
            Self::Blocked => (
                StatusCode::FORBIDDEN,
                "extract_blocked",
                "This workspace does not allow copying table data into cells.".into(),
                None,
            ),
            Self::TooLarge { cells, limit } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "extract_too_large",
                format!(
                    "This table has {} cells. You can extract up to {}; add a filter or hide \
                     columns.",
                    thousands(cells),
                    thousands(limit)
                ),
                Some(json!({ "cells": cells, "limit": limit })),
            ),
            Self::TooMuchText { max_bytes } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "extract_too_large",
                format!(
                    "This table has more than {} MB of text. Add a filter or hide columns.",
                    max_bytes / 1024 / 1024
                ),
                Some(json!({ "max_bytes": max_bytes })),
            ),
            Self::TargetNotEmpty { range } => (
                StatusCode::CONFLICT,
                "extract_target_not_empty",
                format!(
                    "{} is not empty. Choose another cell or clear it first.",
                    a1_range(&range)
                ),
                Some(json!({ "range": range })),
            ),
            Self::ReviewChanged => (
                StatusCode::CONFLICT,
                "extract_review_changed",
                "Masked columns changed since you opened this dialog. Review them again.".into(),
                None,
            ),
            Self::SourceGone => (
                StatusCode::CONFLICT,
                "extract_source_gone",
                "The table this block came from is no longer in the workbook.".into(),
                None,
            ),
            Self::NotAlone => (
                StatusCode::BAD_REQUEST,
                "extract_not_alone",
                "Extract must be the only change in the request.".into(),
                None,
            ),
        };
        (
            status,
            Json(ErrorBody {
                error,
                code: Some(code.into()),
                details,
            }),
        )
            .into_response()
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/extract/preview",
    summary = "Preview an extract",
    description = "What copying a table's rows into cells of this sheet would write, read as the caller with the checks of the write: size, target, masked columns, and what is in the way. Writes nothing and is not audited. The extract op sends `review` back.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Key of the sheet the cells go to"),
    ),
    request_body = ExtractPreviewRequest,
    responses(
        (status = 200, description = "What would be written; over the limit `cells` is more than `max_cells`", body = ExtractPreview),
        (status = 400, description = "`invalid_input`; `invalid_op` (not a sheet tab, the object is not a table of this sheet, or no such link on it); `invalid_session`; `unsupported_engine` (not a Trino connection)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook; `extract_forbidden` (no `sheet:export`); `extract_blocked` (`sheets.paste_from_data = block`); `source_forbidden`; `session_forbidden` (the session belongs to another user)", body = ErrorBody),
        (status = 404, description = "No such workbook, tab or table", body = ErrorBody),
        (status = 409, description = "`extract_source_gone`: the linked table is no longer in the workbook", body = ErrorBody),
        (status = 410, description = "`session_expired`: open the table again", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn preview_extract(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(settings): Extension<SheetsSettings>,
    Path((_workspace, id, tab)): Path<(String, Uuid, String)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<ExtractPreview>> {
    // Who may not write learns nothing more than from the write itself.
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    if wb.deleted_at.is_some() {
        return Err(Error::NotFound("sheet".into()).into());
    }
    let req: ExtractPreviewRequest = parse_body(body)?;
    let target = find_tab(&wb.doc, &tab)?.into_owned();
    let grids = crate::routes_cells::load_grids(&st, &ctx, &wb).await?;
    let session = req.source_session.as_deref();
    let link = match (req.mode, &req.extract_id) {
        (ExtractMode::Update, Some(id)) => Some(link_on(&grids, &target.key, id)?),
        (ExtractMode::Update, None) => {
            return Err(ValidationError::new("extract_id", "an update names its link").into())
        }
        _ => None,
    };
    let ask = match &link {
        Some(link) => Ask::update(link, session),
        None => Ask {
            mode: req.mode,
            object: &req.object,
            session,
            at: req.at.map(|a| (a.r, a.c)),
            header: req.header,
            link: None,
        },
    };
    let r = extract::authorize(&st, &ctx, &wb, &target, &ask, &settings).await?;
    let range = r.range(r.columns());
    let explode = (req.mode == ExtractMode::Explode).then_some(req.object.as_str());
    let grid = grids.iter().find(|(k, _, _)| *k == target.key);
    let blocked_by = range.zip(grid).and_then(|(range, (_, _, grid))| {
        extract::write::blocked_by(
            grid,
            &target.objects,
            &range,
            explode,
            link.as_ref(),
            settings.max_sheet_rows,
            &crate::pivot_engine::last_seen(&st, &ctx, wb.id),
        )
    });
    Ok(Json(ExtractPreview {
        rows: r.rows,
        columns: r.columns() as u32,
        cells: r.cells(r.columns()),
        max_cells: extract::max_cells(&st),
        range,
        masked: r.masked(),
        unknown: r.unknown(),
        blank: r.blank(),
        blocked_by,
        used_by: explode.map_or_else(Vec::new, |id| extract::plan::used_by(&wb, &grids, id)),
        review: r.review,
    }))
}

/// Link `id` of sheet `tab` as it is stored.
fn link_on(grids: &[(String, String, Grid)], tab: &str, id: &str) -> SheetsResult<ExtractLink> {
    let grid = grids.iter().find(|(k, _, _)| k == tab).map(|(_, _, g)| g);
    let found = grid.map_or_else(
        || Err("Cells can only be written to a sheet".to_string()),
        |g| links::find(g, id).cloned(),
    );
    found.map_err(|reason| domain(SheetsHttpError::InvalidOp { index: 0, reason }))
}

/// An extract op whose checks passed and whose rows are read, waiting for the workbook's model.
#[derive(Clone)]
pub(crate) struct Prepared {
    pub cells: Extracted,
    pub how: How,
    object: String,
}

impl Prepared {
    /// For rows read before the write had its turn: the caller's rights, asked again.
    pub(crate) async fn still_allowed(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        wb: &Workbook,
        settings: &SheetsSettings,
    ) -> SheetsResult<()> {
        extract::still_allowed(st, ctx, wb, &self.object, settings).await
    }

    /// The audit action and its detail: ids and counts, never a value or a column.
    pub fn audit(&self, tab: &str) -> (&'static str, Value) {
        let r = &self.cells.report;
        let action = match &self.how {
            How {
                explode: Some(_), ..
            } => audit::EXPLODE,
            How {
                replaces: Some(_), ..
            } => audit::EXTRACT_UPDATE,
            _ => audit::EXTRACT,
        };
        let range = &self.cells.range;
        let rows = u64::from(range.r1 - range.r0) + 1;
        let detail = json!({
            "tab": tab,
            "object": self.object,
            "rows": r.rows,
            "columns": r.columns,
            "cells": rows * u64::from(r.columns),
            "skipped": r.skipped.len(),
            "unknown": self.cells.unknown,
            "linked": self.how.link.is_some(),
        });
        (action, detail)
    }
}

/// The checks and the read of extract op `op` to sheet `target`, all as `ctx` and all before the
/// workbook's model is taken.
pub(crate) async fn prepare(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    target: &SheetTab,
    op: &CellOp,
    guard: &WriteGuard,
    settings: &SheetsSettings,
) -> SheetsResult<Prepared> {
    // The save asks for the lease again; asked here, a locked workbook costs no query.
    let (check, row) = lease::peek(&st.db, wb.id, guard).await?;
    if !check.accepts() {
        return Err(lease_refused(st, ctx, wb.id, row, check == LeaseCheck::Lost).await);
    }
    let mut how = How::default();
    let ask = match op {
        CellOp::ExtractUpdate {
            id, source_session, ..
        } => {
            // The save compares the rev, so this is the link the write finds too.
            let grids = crate::routes_cells::load_grids(st, ctx, wb).await?;
            let old = how.replaces.insert(link_on(&grids, &target.key, id)?);
            Some(Ask::update(old, source_session.as_deref()))
        }
        _ => Ask::of(op),
    };
    let ask =
        ask.ok_or_else(|| Error::Internal(anyhow::anyhow!("not an op that reads a table")))?;
    let reviewed = extract::authorize(st, ctx, wb, target, &ask, settings).await?;
    let skip = reviewed
        .check_accepted(op)
        .map_err(|e| domain(SheetsHttpError::Extract(e)))?;
    let cells = extract::read(st, ctx, &reviewed, skip).await?;
    let object = ask.object.to_string();
    let id = match op {
        CellOp::Extract { link: true, .. } => Some(links::new_id()),
        _ => ask.link.map(|l| l.id.clone()),
    };
    let link = id.map(|id| ExtractLink {
        id,
        object: object.clone(),
        range: cells.range,
        header: ask.header,
        columns: cells.columns.clone(),
        at: chrono::Utc::now().trunc_subsecs(3),
    });
    if ask.mode == ExtractMode::Explode {
        how.explode = Some(object.clone());
    }
    how.link = link;
    Ok(Prepared { cells, how, object })
}

/// What a blocked write answers.
pub(crate) fn blocked(b: &ExtractBlock) -> SheetsHttpError {
    match b.kind {
        ExtractBlockKind::SheetEdge => SheetsHttpError::InvalidOp {
            index: 0,
            reason: format!("{} does not fit on this sheet", a1_range(&b.range)),
        },
        _ => SheetsHttpError::Extract(ExtractRefused::TargetNotEmpty { range: b.range }),
    }
}
