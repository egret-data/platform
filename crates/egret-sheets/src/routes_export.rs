//! S4 export routes: start a CSV/XLSX export job, read its progress, download the file
//! once, cancel (spec 2026-12-23-r5-sheets-s4-design.md §6, §7.1).
//!
//! Order of checks on start: `sheet:export` first (403 `export_forbidden`, no job, no audit),
//! then read on the workbook (404 hides a workbook the caller cannot read), then the tab and the
//! session. Job routes answer 404 to anyone but the job's creator, a workspace admin included.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::authz::require;
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspaceContext};
use egret_storage::ObjectStore;
use egret_workspace::context::WsContext;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use crate::dto::{
    Cell, CellRange, ColumnType, ExportFormat, ExportJob, ExportRequest, ExportScope, ExportState,
    ExportWarning, ExportWarningCode, SheetObject, SheetTab, TabKind, VizColumn, VizRunRequest,
    Workbook,
};
use crate::export::job::{self, InsertError, JobRow};
use crate::export::run::{run_job, AuditInfo, ExportPlan, JobInput, RowMap};
use crate::export::styled::{has_formats, rules_on, StyledSheet};
use crate::export::tables::{self, RowQuery, SheetRead};
use crate::export::{safe_file_name, ExportColumn, XLSX_MAX_DATA_ROWS};
use crate::pivot_engine::{self, Wait, Want};
use crate::routes_cells::{check_session, with_model};
use crate::routes_format_view::{around, under_tables};
use crate::routes_workbook::{
    domain, find_tab, readable_workbook, session_error, tab_context, SheetsApiState,
    SheetsHttpError, SheetsResult,
};
use crate::session::SessionError;
use crate::sheet::cache::CacheKey;
use crate::sheet::{content, objects};
use crate::{seek, settings, window};

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/tabs/{tab}/export",
    summary = "Export a tab as CSV or XLSX",
    description = "Starts a job that writes the tab as the caller sees it (filters, sort, visible columns, masks), at the session's snapshot. Needs read on the workbook and `sheet:export`. An XLSX of a sheet tab keeps its formats, merged cells, sizes and conditional formatting rules (alternating colours as fills), and every cell stays at its own address, in a selection too; a CSV holds values only. A pivot in the sheet is written as the caller sees it; one without a result leaves its error in the file and a `pivot_without_result` warning on the job. A connected table on the sheet is read as the caller, at the data the sheet's formulas use. An XLSX shows it in its place, and one that is longer or wider than its place has a worksheet with all its rows; `export_max_rows` counts the rows of the sheet and of its tables together. A CSV does not have its rows, which a `table_not_exported` warning says. That warning also names a table the caller may not read, of which the file has only the name; `table_latest_data` names one read at later data than the session's. Pivot and chart tabs export their flat result and offer no `selection`.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("tab" = String, Path, description = "Tab key"),
    ),
    request_body = ExportRequest,
    responses(
        (status = 202, description = "The job, queued", body = ExportJob),
        (status = 400, description = "`invalid_input` (a selection on a pivot or chart tab, a range outside the tab) or `invalid_session`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook or its source (`source_forbidden`), or `export_forbidden`: you can open this workbook but not download its data", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 410, description = "The session expired (`session_expired`); open the tab again", body = ErrorBody),
        (status = 429, description = "`too_many_exports`: 2 downloads are already in progress for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn start_export(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, tab_key)): Path<(String, Uuid, String)>,
    Json(req): Json<ExportRequest>,
) -> SheetsResult<(StatusCode, Json<ExportJob>)> {
    // The export right first: a caller without it learns nothing about the workbook.
    let action = egret_bi::shares::export_action("sheet").expect("sheets carry an export action");
    require(&*st.pdp, &ctx, action).await.map_err(|e| match e {
        Error::Forbidden => domain(SheetsHttpError::ExportForbidden),
        other => other.into(),
    })?;
    let wb = readable_workbook(&st, &ctx, id).await?;
    let tab = find_tab(&wb.doc, &tab_key)?.clone();
    let svc = &st.sheets.exports;
    if svc.storage().is_none() {
        return Err(domain(SheetsHttpError::ExportUnavailable));
    }
    let selection = match (req.scope, req.selection) {
        (ExportScope::Tab, _) => None,
        (ExportScope::Selection, None) => {
            return Err(invalid("selection", "a selection export needs a range"))
        }
        (ExportScope::Selection, Some(r)) => {
            if matches!(tab.kind, TabKind::Pivot | TabKind::Chart) {
                return Err(invalid(
                    "scope",
                    "pivot and chart tabs export their whole result",
                ));
            }
            if r.r1 < r.r0 || r.c1 < r.c0 {
                return Err(invalid(
                    "selection",
                    "range must have r0 <= r1 and c0 <= c1",
                ));
            }
            Some(r)
        }
    };
    let cap = export_cap(req.format, limits.export_max_rows);
    let now = svc.now();
    let row = JobRow {
        id: Uuid::new_v4(),
        workspace_id: ctx.workspace_id.0,
        workbook_id: wb.id,
        tab_key: tab.key.clone(),
        created_by: ctx.principal.user_id.0,
        format: job::format_str(req.format).into(),
        state: job::state_str(ExportState::Queued).into(),
        rows_written: 0,
        truncated: false,
        object_key: None,
        file_name: safe_file_name(&wb.name, &tab.name, job::format_str(req.format)),
        bytes: None,
        error: None,
        warnings: None,
        created_at: now,
        expires_at: now + svc.ttl,
    };
    // Claim the download slot before planning or querying anything: a start over the limit
    // (429) must cost no engine query and no memory.
    job::insert_queued(&st.db, &row)
        .await
        .map_err(|e| match e {
            InsertError::TooMany => domain(SheetsHttpError::TooManyExports),
            InsertError::Db(e) => e.into(),
        })?;
    // From here until the job is spawned, a dropped handler (the client went away) or a panic
    // must give the slot back: the guard does it, and is disarmed once `run_job` owns the row.
    let mut slot = job::QueuedSlot::new(&st.db, row.id);
    let mut notices = Vec::new();
    let planned: SheetsResult<(Vec<ExportColumn>, ExportPlan, &'static str)> = async {
        Ok(match tab.kind {
            TabKind::Data => {
                let (c, p) = data_plan(&st, &ctx, &wb, &tab, &req, selection, &limits).await?;
                (c, p, "data")
            }
            TabKind::Sheet => {
                let (c, p, n) =
                    sheet_plan(&st, &ctx, &wb, &tab, &req, selection, cap, &limits).await?;
                notices = n;
                (c, p, "sheet")
            }
            TabKind::Pivot | TabKind::Chart => {
                // The app sends no session for these tabs; the run then reads the refresh point,
                // or the latest data in a workbook without one, as an open would.
                let session = req.session.clone().unwrap_or_default();
                let run = crate::viz::run::run_viz(
                    &st,
                    &ctx,
                    id,
                    &tab_key,
                    VizRunRequest {
                        session,
                        draft: None,
                    },
                    &limits,
                )
                .await?;
                let (cols, rows) = flatten_viz(&run.columns, run.rows);
                let kind = if tab.kind == TabKind::Pivot {
                    "pivot"
                } else {
                    "chart"
                };
                (
                    cols,
                    ExportPlan::Viz {
                        rows,
                        truncated: run.truncated,
                    },
                    kind,
                )
            }
        })
    }
    .await;
    let (columns, plan, kind) = match planned {
        Ok(p) => p,
        Err(e) => {
            // The plan failed: give the slot back, leave no queued job behind.
            slot.disarm();
            if let Err(db) = job::discard_queued(&st.db, row.id).await {
                tracing::warn!(error = %db, "sheets export: releasing a slot failed");
            }
            return Err(e);
        }
    };
    let dto = row.to_dto();
    let input = JobInput {
        audit: AuditInfo {
            ctx: ctx.clone(),
            version: wb.version,
            tab: tab.key.clone(),
            kind,
            scope: if selection.is_some() {
                "selection"
            } else {
                "tab"
            },
        },
        sheet_name: tab.name.clone(),
        job: row,
        columns,
        plan,
        cap,
        notices,
    };
    let token = svc.track(dto.id);
    tokio::spawn(run_job(st.clone(), input, token));
    slot.disarm();
    Ok((StatusCode::ACCEPTED, Json(dto)))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/exports/{job}",
    summary = "Read an export job",
    description = "Only the job's creator sees it; anyone else gets 404, a workspace admin included.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("job" = Uuid, Path, description = "Export job id"),
    ),
    responses(
        (status = 200, description = "The job's state and progress; `export_timeout` arrives as the job's `error`", body = ExportJob),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such job for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn get_export(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, job_id)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<Json<ExportJob>> {
    Ok(Json(own_job(&st, &ctx, id, job_id).await?.to_dto()))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/exports/{job}/file",
    summary = "Download an export's file",
    description = "Streams the file once, then deletes it. Only the job's creator may download it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("job" = Uuid, Path, description = "Export job id"),
    ),
    responses(
        (status = 200, description = "The file, with a `Content-Disposition: attachment` header naming it",
            content(
                (String = "text/csv"),
                (Vec<u8> = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            )),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such job for you", body = ErrorBody),
        (status = 409, description = "The job is not `done` yet", body = ErrorBody),
        (status = 410, description = "`export_gone`: this download has expired or was already used", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn download_export(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, job_id)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<Response> {
    let row = own_job(&st, &ctx, id, job_id).await?;
    let svc = &st.sheets.exports;
    match row.state() {
        ExportState::Queued | ExportState::Running => {
            return Err(domain(SheetsHttpError::ExportNotReady))
        }
        ExportState::Done => {}
        _ => return Err(domain(SheetsHttpError::ExportGone)),
    }
    let storage = svc
        .storage()
        .cloned()
        .ok_or_else(|| domain(SheetsHttpError::ExportUnavailable))?;
    // One download: the claim clears the key in the same statement that checks it.
    let uri = job::claim_download(&st.db, row.id, svc.now())
        .await?
        .ok_or_else(|| domain(SheetsHttpError::ExportGone))?;
    let reader = match storage.get_stream(&uri).await {
        Ok(r) => r,
        Err(egret_storage::StorageError::Unsupported(_)) => match storage.get(&uri).await {
            Ok(bytes) => Box::new(std::io::Cursor::new(bytes))
                as Box<dyn tokio::io::AsyncBufRead + Send + Unpin>,
            Err(e) => return Err(gone_after(&storage, uri, e)),
        },
        Err(e) => return Err(gone_after(&storage, uri, e)),
    };
    let guard = DeleteOnDrop {
        storage,
        uri: Some(uri),
    };
    let body = futures_util::stream::unfold((reader, guard), |(mut r, g)| async move {
        let mut buf = vec![0u8; 64 * 1024];
        match r.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(buf), (r, g)))
            }
            Err(e) => Some((Err(e), (r, g))),
        }
    });
    let mut resp = Body::from_stream(body).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(row.format())),
    );
    if let Ok(v) = HeaderValue::from_str(&content_disposition(&row.file_name)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(b) = row.bytes {
        if let Ok(v) = HeaderValue::from_str(&b.to_string()) {
            h.insert(header::CONTENT_LENGTH, v);
        }
    }
    Ok(resp)
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/exports/{job}",
    summary = "Cancel an export",
    description = "Stops a running job (and its engine query) or deletes a finished job's file. Only the job's creator may cancel it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("job" = Uuid, Path, description = "Export job id"),
    ),
    responses(
        (status = 204, description = "Cancelled"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such job for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn cancel_export(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, job_id)): Path<(String, Uuid, Uuid)>,
) -> SheetsResult<StatusCode> {
    let row = own_job(&st, &ctx, id, job_id).await?;
    let svc = &st.sheets.exports;
    if job::mark_cancelled(&st.db, row.id).await? {
        // The runner sees the token, drops the engine stream and deletes its files.
        svc.cancel(row.id);
    } else if let Some(uri) = job::take_object(&st.db, row.id).await? {
        if let Some(s) = svc.storage() {
            let _ = s.delete(&uri).await;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

// ── helpers ─────────────────────────────────────────────────────────────────

fn invalid(field: &str, msg: &str) -> ApiError<SheetsHttpError> {
    crate::dto::ValidationError::new(field, msg).into()
}

/// The job, only for its creator in this workspace and workbook; 404 otherwise.
async fn own_job(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    workbook: Uuid,
    id: Uuid,
) -> SheetsResult<JobRow> {
    job::get_own(
        &st.db,
        ctx.workspace_id.0,
        workbook,
        id,
        ctx.principal.user_id.0,
    )
    .await?
    .ok_or_else(|| Error::NotFound("export".into()).into())
}

/// Rows one export may write: the workspace setting, and never more than an XLSX sheet holds.
pub(crate) fn export_cap(format: ExportFormat, export_max_rows: u32) -> u64 {
    let cap = u64::from(export_max_rows.max(1));
    match format {
        ExportFormat::Csv => cap,
        ExportFormat::Xlsx => cap.min(XLSX_MAX_DATA_ROWS),
    }
}

fn content_type(f: ExportFormat) -> &'static str {
    match f {
        ExportFormat::Csv => "text/csv; charset=utf-8",
        ExportFormat::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    }
}

/// `attachment; filename="<ascii>"; filename*=UTF-8''<percent-encoded>` (RFC 6266 / 5987).
pub(crate) fn content_disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::new();
    for b in name.as_bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(b) {
            encoded.push(*b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// The object could not be read after the claim: delete what is left; the download is gone.
fn gone_after(
    storage: &Arc<dyn ObjectStore>,
    uri: String,
    e: egret_storage::StorageError,
) -> ApiError<SheetsHttpError> {
    tracing::warn!(error = %e, "sheets export: reading a file failed");
    let s = storage.clone();
    tokio::spawn(async move {
        let _ = s.delete(&uri).await;
    });
    domain(SheetsHttpError::ExportGone)
}

/// Deletes the downloaded object once the body is sent, or the client went away.
struct DeleteOnDrop {
    storage: Arc<dyn ObjectStore>,
    uri: Option<String>,
}

impl Drop for DeleteOnDrop {
    fn drop(&mut self) {
        if let Some(uri) = self.uri.take() {
            let s = self.storage.clone();
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                h.spawn(async move {
                    let _ = s.delete(&uri).await;
                });
            }
        }
    }
}

/// A session for another tab of this workbook is a stale session (`410 session_expired`), as on
/// every S1 route; anything else maps as usual.
fn check_tab_session(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    token: &str,
) -> SheetsResult<()> {
    let viewer = ctx.principal.user_id.0;
    match st
        .signer
        .validate(token, wb.id, tab, viewer, chrono::Utc::now())
    {
        Ok(_) => Ok(()),
        Err(SessionError::Invalid)
            if st
                .signer
                .decode(token)
                .is_ok_and(|c| c.wb == wb.id && c.tab != tab) =>
        {
            Err(domain(SheetsHttpError::SessionExpired))
        }
        Err(e) => Err(session_error(e)),
    }
}

/// The data tab's compiled read at the session's pins: the window's relation, filters and total
/// order, every engine column (calc triples included), then only the visible columns in order.
async fn data_plan(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    req: &ExportRequest,
    selection: Option<CellRange>,
    limits: &settings::SheetsSettings,
) -> SheetsResult<(Vec<ExportColumn>, ExportPlan)> {
    if let Some(token) = req.session.as_deref() {
        check_tab_session(st, ctx, wb, &tab.key, token)?;
    }
    let rules = crate::cond_view::rules_of(&wb.doc, &tab.key).len() as u64;
    let tc = tab_context(
        st,
        ctx,
        wb.id,
        &tab.key,
        req.session.as_deref(),
        limits.max_calc_columns,
    )
    .await?;
    let mut picked = visible_columns(tab, &tc.calc);
    if let Some(r) = selection {
        let c0 = r.c0 as usize;
        if c0 >= picked.len() {
            return Err(invalid("selection", "the range is outside the tab"));
        }
        picked.truncate((r.c1 as usize).saturating_add(1));
        picked.drain(..c0);
    }
    let map = row_map(&tc.calc, picked.iter().map(|c| c.at).collect());
    let columns: Vec<ExportColumn> = picked.into_iter().map(|c| c.column).collect();
    let resolved = &tc.plan.resolved;
    let mut sql = rows_sql(&tc.calc, resolved);
    if let Some(r) = selection {
        sql.push_str(&format!(
            "\nOFFSET {}\nLIMIT {}",
            r.r0,
            u64::from(r.r1 - r.r0) + 1
        ));
    }
    Ok((
        columns,
        ExportPlan::Data {
            query: RowQuery {
                sql,
                params: resolved.filters.params.clone(),
                database_id: tc.src.database_id,
                map,
            },
            rules,
        },
    ))
}

/// A column of a table's file.
pub(crate) struct VisibleColumn {
    /// Its index in [`crate::calc::CalcPlan::row_cells`].
    pub at: usize,
    pub column: ExportColumn,
    /// Pixels.
    pub width: u32,
}

/// The visible columns of `tab` in their order, source and calculated ones.
pub(crate) fn visible_columns(tab: &SheetTab, calc: &crate::calc::CalcPlan) -> Vec<VisibleColumn> {
    let meta = |id: &str| tab.columns.iter().find(|m| m.id == id);
    let source = calc.source_columns().iter().map(|c| {
        let label = meta(&c.name).and_then(|m| m.label.clone());
        (&c.name, label.unwrap_or_else(|| c.name.clone()), &c.ty)
    });
    let calculated = calc
        .calcs
        .iter()
        .map(|c| (&c.id, c.name.clone(), &c.engine_ty));
    let all: Vec<(&String, String, &String)> = source.chain(calculated).collect();
    let ids: Vec<&str> = all.iter().map(|a| a.0.as_str()).collect();
    let column = |at: usize| {
        let (id, label, ty) = &all[at];
        let meta = meta(id);
        VisibleColumn {
            at,
            column: ExportColumn {
                label: label.clone(),
                ty: window::column_type(ty),
                format: meta.map(|m| m.format.clone()),
            },
            width: match meta.map_or(0, |m| m.width) {
                0 => content::DEFAULT_COL_WIDTH,
                w => w,
            },
        }
    };
    visible_order(tab, &ids).into_iter().map(column).collect()
}

/// Engine rows as the cells `picked` ([`VisibleColumn::at`]).
pub(crate) fn row_map(calc: &crate::calc::CalcPlan, picked: Vec<usize>) -> RowMap {
    let calc = calc.clone();
    Arc::new(move |row: &[Value]| {
        let cells = calc.row_cells(row);
        picked
            .iter()
            .map(|&i| cells.get(i).map_or(Value::Null, cell_value))
            .collect()
    })
}

/// Every row of the tab in the window's order, with every engine column (calc triples included)
/// as [`crate::calc::CalcPlan::row_cells`] reads them.
pub(crate) fn rows_sql(
    calc: &crate::calc::CalcPlan,
    resolved: &crate::resolved::ResolvedTab,
) -> String {
    let select = calc
        .columns
        .iter()
        .map(|c| seek::quote_ident(&c.name))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT {select} FROM {}{} ORDER BY {}",
        resolved.source_sql,
        resolved.where_clause(),
        seek::order_by_clause(&resolved.keys)
    )
}

/// Indices into `ids` of the visible columns: first in `tab.order`, then the rest in order,
/// leaving out the hidden ones.
pub(crate) fn visible_order(tab: &SheetTab, ids: &[&str]) -> Vec<usize> {
    let hidden = |id: &str| tab.columns.iter().any(|m| m.id == id && m.hidden);
    let mut out: Vec<usize> = Vec::with_capacity(ids.len());
    for o in &tab.order {
        if let Some(i) = ids.iter().position(|id| id == o) {
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    for i in 0..ids.len() {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out.retain(|&i| !hidden(ids[i]));
    out
}

/// A window cell as the writers take it: numbers stay exact text, errors their code.
pub(crate) fn cell_value(c: &Cell) -> Value {
    match c {
        Cell::N { v } | Cell::S { v } | Cell::D { v } | Cell::Ts { v } => Value::String(v.clone()),
        Cell::B { v } => Value::Bool(*v),
        Cell::Null => Value::Null,
        Cell::E { v, .. } => Value::String(v.clone()),
    }
}

/// The sheet tab's evaluated values for the viewer: the used range, or exactly the selection.
/// CSV holds the values under a row of column letters; XLSX holds the tab as it looks, every
/// cell at its own address.
#[allow(clippy::too_many_arguments)]
async fn sheet_plan(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &SheetTab,
    req: &ExportRequest,
    selection: Option<CellRange>,
    cap: u64,
    limits: &settings::SheetsSettings,
) -> SheetsResult<(Vec<ExportColumn>, ExportPlan, Vec<ExportWarning>)> {
    if let Some(token) = req.session.as_deref() {
        check_tab_session(st, ctx, wb, &tab.key, token)?;
    }
    let (pins, issued_at) = check_session(st, ctx, wb, &tab.key, req.session.as_deref())?;
    let range = match selection {
        Some(r) => {
            if r.r1 >= content::MAX_ROWS || r.c1 >= content::MAX_COLS {
                return Err(invalid("selection", "the range is outside the sheet"));
            }
            r
        }
        None => CellRange {
            r0: 0,
            c0: 0,
            r1: content::MAX_ROWS - 1,
            c1: content::MAX_COLS - 1,
        },
    };
    let (pins, moved) = crate::lift_engine::read_pins_told(st, ctx, wb, pins).await?;
    let key = CacheKey::new(
        wb.id,
        wb.rev,
        ctx.principal.user_id.0,
        req.session.as_deref(),
        &pins,
    );
    let tab_key = tab.key.clone();
    let want = Want::new(&tab.key, Wait::Full);
    let pivots = pivot_engine::prepare(st, ctx, wb, want, &pins, issued_at).await?;
    let of_pivots = pivots.clone();
    let gone = || Error::Internal(anyhow::anyhow!("export tab is not in the model"));
    if req.format == ExportFormat::Xlsx {
        let tables = under_tables(tab);
        let (model, sheet, notices) = with_model(
            st,
            ctx,
            wb,
            &key,
            &pins,
            issued_at,
            pivots,
            move |mut m, placed| {
                // A rule the caller may not see run is not in their file either.
                let hidden = m.hidden_rules(&tab_key, &around(tables.clone(), &placed));
                let sheet = m.tab(&tab_key).map(|t| {
                    let value = |r, c| m.value(t, r, c);
                    let grid = m.grid_shown(t);
                    StyledSheet::new(&grid, value, selection, cap, &t.name, &hidden, &tables)
                });
                let notices = of_pivots.left_out(&mut m, &placed, &tab_key, &range);
                Ok((m, sheet, notices))
            },
        )
        .await?;
        st.sheets.cache.put(key, model);
        let sheet = sheet.ok_or_else(gone)?;
        let at = SheetRead {
            pins: &pins,
            moved: &moved,
            pinned: issued_at.is_some() || !pins.is_empty(),
            now: crate::calc::now_for(issued_at, chrono::Utc::now()),
        };
        let max_calc = limits.max_calc_columns;
        let (tables, mut told) = tables::plan(st, ctx, wb, tab, selection, at, max_calc).await?;
        told.extend(notices);
        let c0 = selection.map_or(0, |r| r.c0);
        return Ok((
            letter_columns(c0..c0 + sheet.columns),
            ExportPlan::Styled {
                sheet: Arc::new(sheet),
                tables,
                selection,
            },
            told,
        ));
    }
    let (model, cells, notices) = with_model(
        st,
        ctx,
        wb,
        &key,
        &pins,
        issued_at,
        pivots,
        move |mut m, placed| {
            let cells = m
                .tab(&tab_key)
                .map(|t| {
                    (
                        has_formats(&m.grid_shown(t), range),
                        rules_on(&t.grid, &range),
                    )
                })
                .zip(m.read(&tab_key, range));
            let notices = of_pivots.left_out(&mut m, &placed, &tab_key, &range);
            Ok((m, cells, notices))
        },
    )
    .await?;
    st.sheets.cache.put(key, model);
    let ((formatted, rules), cells) = cells.ok_or_else(gone)?;
    let mut told = tables_left_out(tab, selection);
    told.extend(notices);
    let notices = told;
    let (r0, c0, r1, c1) = match selection {
        Some(r) => (r.r0, r.c0, r.r1, r.c1),
        None => {
            let used = cells.iter().filter(|c| !matches!(c.v, Cell::Null));
            let (mut rmax, mut cmax, mut any) = (0, 0, false);
            for c in used {
                rmax = rmax.max(c.r);
                cmax = cmax.max(c.c);
                any = true;
            }
            if !any {
                return Ok((
                    Vec::new(),
                    ExportPlan::Sheet {
                        cells: Vec::new(),
                        n_rows: 0,
                        width: 0,
                        formatted,
                        rules,
                    },
                    notices,
                ));
            }
            (0, 0, rmax, cmax)
        }
    };
    let width = (c1 - c0 + 1) as usize;
    // `read` yields the filled cells by row, then column.
    let filled: Vec<(u32, u32, Value)> = cells
        .iter()
        .filter(|c| c.r >= r0 && c.r <= r1 && c.c >= c0 && c.c <= c1)
        .map(|c| (c.r - r0, c.c - c0, cell_value(&c.v)))
        .collect();
    Ok((
        letter_columns(c0..c1 + 1),
        ExportPlan::Sheet {
            cells: filled,
            n_rows: u64::from(r1 - r0) + 1,
            width,
            formatted,
            rules,
        },
        notices,
    ))
}

/// The connected tables on the exported part of a sheet. They lie over its cells, so the file has
/// nothing where they stand: without a word it would look complete.
fn tables_left_out(tab: &SheetTab, selection: Option<CellRange>) -> Vec<ExportWarning> {
    let on = |o: &&SheetObject| {
        matches!(o, SheetObject::Table { .. })
            && objects::footprint(o, (content::MAX_ROWS, content::MAX_COLS))
                .is_some_and(|f| selection.is_none_or(|s| objects::meets(&f, &s)))
    };
    let left_out = |o: &SheetObject| {
        ExportWarning {
        code: ExportWarningCode::TableNotExported,
        message: format!(
            "The connected table \"{}\" is not in this file. To have its rows in the file, extract them to cells first.",
            o.name()
        ),
        count: None,
    }
    };
    tab.objects.iter().filter(on).map(left_out).collect()
}

fn letter_columns(range: std::ops::Range<u32>) -> Vec<ExportColumn> {
    range
        .map(|c| ExportColumn {
            label: column_letters(c),
            ty: ColumnType::N,
            format: None,
        })
        .collect()
}

/// `0 → A`, `25 → Z`, `26 → AA`.
pub(crate) fn column_letters(mut c: u32) -> String {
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

/// The flat viz result: the `__grp_<i>` flags of a rollup row label its rolled-up dimension
/// "Total" (dimension `i` is result column `i`); the flags and the calc-error probes are left
/// out.
pub(crate) fn flatten_viz(
    columns: &[VizColumn],
    rows: Vec<Vec<Value>>,
) -> (Vec<ExportColumn>, Vec<Vec<Value>>) {
    let flags: Vec<(usize, usize)> = columns
        .iter()
        .enumerate()
        .filter_map(|(at, c)| {
            c.name
                .strip_prefix("__grp_")
                .and_then(|i| i.parse::<usize>().ok())
                .map(|dim| (at, dim))
        })
        .collect();
    // The rollup flags and the calc-error probes (`__err:<id>`) are the server's, not the tab's.
    let keep: Vec<usize> = (0..columns.len())
        .filter(|at| {
            !flags.iter().any(|(f, _)| f == at) && !columns[*at].name.starts_with("__err:")
        })
        .collect();
    let out_cols = keep
        .iter()
        .map(|&at| ExportColumn {
            label: columns[at].name.clone(),
            ty: window::column_type(&columns[at].ty),
            format: None,
        })
        .collect();
    let out_rows = rows
        .into_iter()
        .map(|mut row| {
            for &(at, dim) in &flags {
                if row.get(at).is_some_and(flag_set) && dim < row.len() {
                    row[dim] = Value::String("Total".into());
                }
            }
            keep.iter()
                .map(|&at| row.get(at).cloned().unwrap_or(Value::Null))
                .collect()
        })
        .collect();
    (out_cols, out_rows)
}

fn flag_set(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => s.parse::<f64>().is_ok_and(|f| f != 0.0),
        Value::Bool(b) => *b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn col(name: &str, ty: &str) -> VizColumn {
        VizColumn {
            name: name.into(),
            ty: ty.into(),
        }
    }

    #[test]
    fn rollup_rows_are_labelled_total_and_flags_dropped() {
        let cols = vec![
            col("region", "varchar"),
            col("year", "integer"),
            col("sales", "double"),
            col("__grp_0", "integer"),
            col("__grp_1", "integer"),
            col("__err:c1", "bigint"),
        ];
        let rows = vec![
            vec![
                json!("EU"),
                json!(2025),
                json!(10.0),
                json!(0),
                json!(0),
                json!(0),
            ],
            vec![
                json!("EU"),
                json!(null),
                json!(10.0),
                json!(0),
                json!(1),
                json!(0),
            ],
            vec![
                json!(null),
                json!(null),
                json!(30.0),
                json!("1"),
                json!("1"),
                json!(2),
            ],
        ];
        let (c, r) = flatten_viz(&cols, rows);
        assert_eq!(
            c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["region", "year", "sales"]
        );
        assert_eq!(r[0], vec![json!("EU"), json!(2025), json!(10.0)]);
        assert_eq!(r[1], vec![json!("EU"), json!("Total"), json!(10.0)]);
        assert_eq!(r[2], vec![json!("Total"), json!("Total"), json!(30.0)]);
    }

    #[test]
    fn a_result_without_rollups_is_unchanged() {
        let cols = vec![col("region", "varchar"), col("n", "bigint")];
        let rows = vec![vec![json!("EU"), json!(3)]];
        let (c, r) = flatten_viz(&cols, rows.clone());
        assert_eq!(c.len(), 2);
        assert_eq!(r, rows);
    }

    #[test]
    fn column_letters_follow_the_sheet() {
        assert_eq!(column_letters(0), "A");
        assert_eq!(column_letters(25), "Z");
        assert_eq!(column_letters(26), "AA");
        assert_eq!(column_letters(701), "ZZ");
        assert_eq!(column_letters(702), "AAA");
    }

    #[test]
    fn the_cap_never_exceeds_an_xlsx_sheet() {
        assert_eq!(export_cap(ExportFormat::Csv, 1_000_000), 1_000_000);
        assert_eq!(export_cap(ExportFormat::Xlsx, 1_000_000), 1_000_000);
        assert_eq!(export_cap(ExportFormat::Csv, 1000), 1000);
        assert_eq!(export_cap(ExportFormat::Xlsx, u32::MAX), XLSX_MAX_DATA_ROWS);
    }

    #[test]
    fn content_disposition_keeps_an_ascii_fallback_and_the_utf8_name() {
        let h = content_disposition("Doanh số - \"Q1\".csv");
        assert!(
            h.starts_with("attachment; filename=\"Doanh s_ - _Q1_.csv\""),
            "{h}"
        );
        assert!(
            h.contains("filename*=UTF-8''Doanh%20s%E1%BB%91%20-%20%22Q1%22.csv"),
            "{h}"
        );
    }

    #[test]
    fn error_cells_export_their_code() {
        assert_eq!(
            cell_value(&Cell::E {
                v: "#DIV/0!".into(),
                m: None
            }),
            json!("#DIV/0!")
        );
        assert_eq!(cell_value(&Cell::N { v: "1.50".into() }), json!("1.50"));
        assert_eq!(cell_value(&Cell::Null), Value::Null);
    }
}
