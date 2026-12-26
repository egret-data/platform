//! S4 import routes: upload an XLSX/CSV file, preview it with detected types, commit it as
//! a new sheet tab, or drop it (spec 2026-12-23-r5-sheets-s4-design.md §5, §7.1).
//!
//! An upload streams to a temp file (never held whole in memory), is parsed from there with
//! B5's parser under the 120 s limit, then copied to object storage (`sheets-imports/<ws>/<id>`)
//! with one `sheets.import_uploads` row ([`crate::import::store`]). Only the uploader sees,
//! commits or drops it. The commit converts the whole sheet with the confirmed types, checks
//! the workbook cell limit, stores the content and answers the new tab; the client adds it with
//! the workbook PUT.
//!
//! The upload route carries its own body limit ([`crate::routes::IMPORT_BODY_LIMIT_BYTES`])
//! instead of the 1 MiB document cap; the workspace's `import_max_mb` is checked on the bytes
//! of the `file` part as they arrive, and the rest of the body is left unread once it is passed.

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::extract::multipart::{Multipart, MultipartError, MultipartRejection};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::authz::{require, require_object};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::{Error, WorkspaceContext};
use egret_workspace::context::WsContext;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::collab::lease::{self, LeaseCheck};
use crate::collab::routes_edit::{lease_refused, write_guard};
use crate::dto::{
    ImportCommit, ImportPreview, ImportPreviewQuery, ImportResult, ImportUpload, SheetTab, TabKind,
    ValidationError, Workbook,
};
use crate::import::commit::{self as imp, Parsed, ReadOpts};
use crate::import::store::{self as uploads, ImportService, Upload};
use crate::import::turns::{Reader, Turn};
use crate::import::{CsvOpts, Format, ImportError, Limits, DETECT_SAMPLE};
use crate::routes_workbook::{domain, resolve, SheetsApiState, SheetsHttpError, PERM_WRITE};
use crate::sheet::content::Grid;
use crate::{audit, settings, store};

const MIB: u64 = 1024 * 1024;

/// Failures of the import routes: the shared ones, or an import error with its spec §6.3 code
/// and sentence.
pub(crate) enum ImportHttpError {
    Api(ApiError<SheetsHttpError>),
    Import {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
    /// 429 `too_many_imports`: the caller, or this server, is reading as many files as it may.
    Busy,
}

/// What an import that got no turn is told.
const BUSY_MESSAGE: &str = "Other files are being imported right now. Try again in a minute.";
/// `Retry-After` of that answer.
const BUSY_RETRY_AFTER_SECS: &str = "30";

type ImportRes<T> = Result<T, ImportHttpError>;

impl From<ApiError<SheetsHttpError>> for ImportHttpError {
    fn from(e: ApiError<SheetsHttpError>) -> Self {
        Self::Api(e)
    }
}

impl From<Error> for ImportHttpError {
    fn from(e: Error) -> Self {
        Self::Api(e.into())
    }
}

impl From<ValidationError> for ImportHttpError {
    fn from(v: ValidationError) -> Self {
        Self::Api(domain(SheetsHttpError::Validation(v)))
    }
}

impl From<ImportError> for ImportHttpError {
    fn from(e: ImportError) -> Self {
        let status = match e {
            ImportError::Format(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ImportError::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            ImportError::TooManyCells { .. } | ImportError::TooBig { .. } => {
                StatusCode::BAD_REQUEST
            }
            ImportError::Timeout => StatusCode::SERVICE_UNAVAILABLE,
        };
        Self::Import {
            status,
            code: e.code(),
            message: e.message(),
        }
    }
}

impl IntoResponse for ImportHttpError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(e) => e.into_response(),
            Self::Busy => (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, BUSY_RETRY_AFTER_SECS)],
                Json(ErrorBody {
                    error: BUSY_MESSAGE.into(),
                    code: Some("too_many_imports".into()),
                    details: None,
                }),
            )
                .into_response(),
            Self::Import {
                status,
                code,
                message,
            } => (
                status,
                Json(ErrorBody {
                    error: message,
                    code: Some(code.into()),
                    details: None,
                }),
            )
                .into_response(),
        }
    }
}

fn unavailable() -> ImportHttpError {
    ImportHttpError::Import {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "import_unavailable",
        message: "Importing files is not set up on this server.".into(),
    }
}

fn expired() -> ImportHttpError {
    ImportHttpError::Import {
        status: StatusCode::GONE,
        code: "import_expired",
        message: "This upload has expired. Upload the file again.".into(),
    }
}

/// A re-read of a file that was accepted at upload: a format refusal there means the request
/// asked for something the file does not have (a worksheet, a column), so it is `invalid_input`.
fn reread_err(e: ImportError, field: &str) -> ImportHttpError {
    match e {
        ImportError::Format(m) => ValidationError::new(field, m).into(),
        e => e.into(),
    }
}

/// A temp file that is removed when dropped, whatever happens to the request.
struct Spool {
    path: PathBuf,
}

impl Spool {
    fn new(dir: &FsPath) -> Self {
        Self {
            path: dir.join(format!("egret-import-{}", Uuid::new_v4().simple())),
        }
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn io_err(e: std::io::Error) -> ImportHttpError {
    Error::Internal(anyhow::anyhow!("sheets import temp file: {e}")).into()
}

/// The multipart body failed: over the route's body limit (`import_too_large`, with the bytes
/// counted so far), or cut off.
fn body_err(e: &MultipartError, counted: u64, max_bytes: u64) -> ImportHttpError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ImportError::TooLarge {
            bytes: counted.max(max_bytes + 1),
            limit: max_bytes,
        }
        .into()
    } else {
        ValidationError::new("file", "the upload was cut off; send it again").into()
    }
}

/// Multipart framing that can surround the `file` part in a request: its part headers (the
/// file name included) and the closing boundary. Taken off the request's `Content-Length` to
/// tell how large a refused file is.
const FRAMING_ALLOWANCE: u64 = 2048;

/// Stream the `file` part into `spool`; returns its size. Once the part passes `max_bytes`
/// the rest of the body is not read: the answer gives the file's size from the request's
/// `Content-Length` (`content_length`, less [`FRAMING_ALLOWANCE`]), or from what was read.
async fn receive(
    mut mp: Multipart,
    spool: &Spool,
    max_bytes: u64,
    content_length: Option<u64>,
) -> ImportRes<u64> {
    let mut out = tokio::fs::File::create(&spool.path).await.map_err(io_err)?;
    let mut total: u64 = 0;
    loop {
        let mut field = match mp.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => {
                return Err(ValidationError::new("file", "send the file in a `file` part").into())
            }
            Err(e) => return Err(body_err(&e, total, max_bytes)),
        };
        if field.name() != Some("file") {
            continue;
        }
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    total += chunk.len() as u64;
                    if total > max_bytes {
                        let told =
                            content_length.map_or(0, |n| n.saturating_sub(FRAMING_ALLOWANCE));
                        return Err(ImportError::TooLarge {
                            bytes: total.max(told),
                            limit: max_bytes,
                        }
                        .into());
                    }
                    out.write_all(&chunk).await.map_err(io_err)?;
                }
                Ok(None) => break,
                Err(e) => return Err(body_err(&e, total, max_bytes)),
            }
        }
        break;
    }
    out.flush().await.map_err(io_err)?;
    Ok(total)
}

/// The caller's turn to read a file.
async fn read_turn(svc: &ImportService, ctx: &WorkspaceContext) -> ImportRes<Arc<Turn>> {
    let reader = Reader {
        workspace: ctx.workspace_id.0,
        user: ctx.principal.user_id.0,
    };
    svc.read_turn(reader).await.ok_or(ImportHttpError::Busy)
}

/// Parse `path` off the async runtime under the service's time limit. The spool stays with the
/// caller, so a parse that runs over the limit cannot keep its temp file alive; it does keep
/// `slot`, because it still holds its memory until it notices.
async fn parse(
    svc: &ImportService,
    slot: &Arc<Turn>,
    path: &FsPath,
    opts: ReadOpts,
    mut limits: Limits,
) -> ImportRes<Result<Parsed, ImportError>> {
    limits.deadline = Some(Instant::now() + svc.parse_timeout);
    let delay = svc.parse_delay;
    let path = path.to_path_buf();
    let slot = slot.clone();
    let task = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        if let Some(d) = delay {
            std::thread::sleep(d);
        }
        imp::read(&path, &opts, &limits)
    });
    match tokio::time::timeout(svc.parse_timeout, task).await {
        Err(_) => Err(ImportError::Timeout.into()),
        Ok(Err(e)) => Err(Error::Internal(anyhow::anyhow!("sheets import parse: {e}")).into()),
        Ok(Ok(r)) => Ok(r),
    }
}

/// Limits of a preview: the first rows only (enough to detect types), an over-cap sheet a
/// warning.
fn preview_limits(limits: &settings::SheetsSettings, st: &SheetsApiState) -> Limits {
    let mut l = Limits::new(
        u64::from(limits.import_max_mb),
        st.sheets.limits.max_filled_cells.min(limits.max_cells),
    );
    l.keep_rows = Some(DETECT_SAMPLE as u32 + 1);
    l
}

/// Copy an upload from object storage into a temp file.
async fn download(svc: &ImportService, up: &Upload) -> ImportRes<Spool> {
    let storage = svc.storage().ok_or_else(unavailable)?;
    let spool = Spool::new(&svc.temp_dir);
    let mut src = storage
        .get_stream(&up.object_key)
        .await
        .map_err(|e| Error::Internal(anyhow::anyhow!("sheets import object: {e}")))?;
    let mut out = tokio::fs::File::create(&spool.path).await.map_err(io_err)?;
    tokio::io::copy_buf(&mut src, &mut out)
        .await
        .map_err(io_err)?;
    out.flush().await.map_err(io_err)?;
    Ok(spool)
}

/// The caller's own, unexpired upload `import` of workbook `wb`; another user's is a 404.
async fn own_upload(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    import: Uuid,
) -> ImportRes<Upload> {
    let up = uploads::get(&st.db, ctx.workspace_id.0, wb.id, import)
        .await?
        .filter(|u| u.created_by == ctx.principal.user_id.0)
        .ok_or_else(|| Error::NotFound("import".into()))?;
    if up.expires_at <= st.sheets.imports.now() {
        return Err(expired());
    }
    Ok(up)
}

fn csv_opts(encoding: Option<&str>, delimiter: Option<&str>) -> ImportRes<CsvOpts> {
    let encoding = match encoding {
        None => None,
        Some(label) => Some(
            encoding_rs::Encoding::for_label(label.trim().as_bytes()).ok_or_else(|| {
                ValidationError::new("encoding", format!("unknown text encoding `{label}`"))
            })?,
        ),
    };
    let delimiter = match delimiter {
        None => None,
        Some(d) => match d.as_bytes() {
            [b @ (b',' | b';' | b'\t' | b'|')] => Some(*b),
            _ => {
                return Err(ValidationError::new(
                    "delimiter",
                    "the delimiter must be one of , ; | or a tab",
                )
                .into())
            }
        },
    };
    Ok(CsvOpts {
        encoding,
        delimiter,
    })
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports",
    summary = "Upload a file to import",
    description = "Needs write on the workbook and `sheet:write`. The file is recognised by its content, not its name. Formulas arrive as their last values and text starting with `=` stays text. An XLSX file keeps its formats unless the commit says otherwise; `warnings` names what does not come across. Nothing is added to the workbook until the commit.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body(content = ImportUpload, content_type = "multipart/form-data", description = "One `file` part: an `.xlsx`, `.csv` or `.tsv` file of at most `import_max_mb` (default 100 MB)."),
    responses(
        (status = 201, description = "The upload, parsed, with a preview of its first rows and detected column types", body = ImportPreview),
        (status = 400, description = "`invalid_input`: no `file` part", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook", body = ErrorBody),
        (status = 413, description = "`import_too_large`: the file is over the workspace's `import_max_mb`", body = ErrorBody),
        (status = 415, description = "`import_format`: not an XLSX, CSV or TSV file", body = ErrorBody),
        (status = 429, description = "`too_many_imports`: you or others are importing other files; try again after `Retry-After` seconds", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled`; `import_timeout`: reading the file took more than 120 seconds; `import_unavailable`: imports are not set up on this server", body = ErrorBody),
    ),
)]
pub(crate) async fn upload_import(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id)): Path<(String, Uuid)>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> ImportRes<(StatusCode, Json<ImportPreview>)> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require(&*st.pdp, &ctx, PERM_WRITE).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    let svc = &st.sheets.imports;
    let storage = svc.storage().cloned().ok_or_else(unavailable)?;
    let mp = multipart
        .map_err(|_| ValidationError::new("file", "send the file as multipart/form-data"))?;
    let max_bytes = u64::from(limits.import_max_mb) * MIB;
    let spool = Spool::new(&svc.temp_dir);
    let content_length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let bytes = receive(mp, &spool, max_bytes, content_length).await?;
    // Held to the end of the request, as the rows are.
    let slot = read_turn(svc, &ctx).await?;
    let parsed = parse(
        svc,
        &slot,
        &spool.path,
        ReadOpts {
            keep_formats: true,
            ..ReadOpts::default()
        },
        preview_limits(&limits, &st),
    )
    .await??;

    let import = Uuid::new_v4();
    let key = svc.object_uri(ctx.workspace_id.0, import);
    let mut file = tokio::fs::File::open(&spool.path).await.map_err(io_err)?;
    storage
        .put_stream(&key, &mut file, Some(bytes))
        .await
        .map_err(|e| Error::Internal(anyhow::anyhow!("sheets import upload: {e}")))?;
    drop(file);
    drop(spool);
    // Postgres keeps microseconds; round here so the preview and a later GET agree.
    let expires_at = chrono::SubsecRound::trunc_subsecs(svc.now() + svc.ttl, 6);
    let up = Upload {
        id: import,
        workspace_id: ctx.workspace_id.0,
        workbook_id: wb.id,
        created_by: ctx.principal.user_id.0,
        object_key: key,
        format: imp::format_name(parsed.format).into(),
        bytes: bytes as i64,
        expires_at,
        csv_encoding: None,
        csv_delimiter: None,
    };
    if let Err(e) = uploads::insert(&st.db, &up).await {
        let _ = storage.delete(&up.object_key).await;
        return Err(e.into());
    }
    Ok((
        StatusCode::CREATED,
        Json(imp::preview(import, bytes, &parsed, expires_at)),
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports/{import}",
    summary = "Preview an upload again",
    description = "Re-reads the upload with another worksheet, encoding or delimiter. Only the uploader sees it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("import" = Uuid, Path, description = "Upload id"),
        ImportPreviewQuery,
    ),
    responses(
        (status = 200, description = "The preview", body = ImportPreview),
        (status = 400, description = "`invalid_input`: no such worksheet, encoding or delimiter", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such upload for you", body = ErrorBody),
        (status = 410, description = "`import_expired`: this upload has expired", body = ErrorBody),
        (status = 429, description = "`too_many_imports`: you or others are importing other files; try again after `Retry-After` seconds", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled`; `import_timeout`: reading the file took more than 120 seconds; `import_unavailable`: imports are not set up on this server", body = ErrorBody),
    ),
)]
pub(crate) async fn get_import(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, import)): Path<(String, Uuid, Uuid)>,
    Query(query): Query<ImportPreviewQuery>,
) -> ImportRes<Json<ImportPreview>> {
    let (_obj, wb) = resolve(&st, &ctx, id).await?;
    let up = own_upload(&st, &ctx, &wb, import).await?;
    let encoding = query.encoding.as_deref().or(up.csv_encoding.as_deref());
    let delimiter = query.delimiter.as_deref().or(up.csv_delimiter.as_deref());
    let csv = csv_opts(encoding, delimiter)?;
    let spool = download(&st.sheets.imports, &up).await?;
    let slot = read_turn(&st.sheets.imports, &ctx).await?;
    let opts = ReadOpts {
        sheet: query.sheet.clone(),
        csv,
        keep_formats: true,
    };
    let parsed = parse(
        &st.sheets.imports,
        &slot,
        &spool.path,
        opts,
        preview_limits(&limits, &st),
    )
    .await?
    .map_err(|e| {
        reread_err(
            e,
            if query.sheet.is_some() {
                "sheet"
            } else {
                "file"
            },
        )
    })?;
    drop(spool);
    if parsed.format != Format::Xlsx
        && (encoding != up.csv_encoding.as_deref() || delimiter != up.csv_delimiter.as_deref())
    {
        uploads::remember_csv(&st.db, up.id, encoding, delimiter).await?;
    }
    Ok(Json(imp::preview(
        up.id,
        up.bytes as u64,
        &parsed,
        up.expires_at,
    )))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports/{import}/commit",
    summary = "Turn an upload into a new sheet tab",
    description = "Converts the upload with the confirmed column types and returns the new sheet tab. Not saved: the client adds it with the workbook PUT. Needs write on the workbook; only the uploader may commit.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("import" = Uuid, Path, description = "Upload id"),
        ("X-Egret-Sheet-Lease" = Option<Uuid>, Header, description = "S5: the `lease_id` of this tab's edit lease, when it holds one. Malformed: `400 invalid_input`"),
        ("X-Egret-Sheet-Write" = Option<Uuid>, Header, description = "S5: an id the client makes up per write, to tell a repeated write from a new one. Malformed: `400 invalid_input`"),
    ),
    request_body = ImportCommit,
    responses(
        (status = 200, description = "The new sheet tab and what was converted", body = ImportResult),
        (status = 400, description = "`invalid_input`, or `import_too_many_cells`: the sheet would be over the workbook's cell limit", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No write access to the workbook", body = ErrorBody),
        (status = 404, description = "No such upload for you", body = ErrorBody),
        (status = 409, description = "S5: refused early, nothing stored: `edit_locked`: someone else is editing this workbook (`details.state`); `edit_lost`: this tab no longer holds the lease (`details.state`)", body = ErrorBody),
        (status = 410, description = "`import_expired`: this upload has expired", body = ErrorBody),
        (status = 429, description = "`too_many_imports`: you or others are importing other files; try again after `Retry-After` seconds", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`sheets_not_enabled`; `import_timeout`: reading the file took more than 120 seconds; `import_unavailable`: imports are not set up on this server", body = ErrorBody),
    ),
)]
pub(crate) async fn commit_import(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Extension(limits): Extension<settings::SheetsSettings>,
    Path((_workspace, id, import)): Path<(String, Uuid, Uuid)>,
    headers: HeaderMap,
    body: Result<Json<ImportCommit>, JsonRejection>,
) -> ImportRes<Json<ImportResult>> {
    let (obj, wb) = resolve(&st, &ctx, id).await?;
    require(&*st.pdp, &ctx, PERM_WRITE).await?;
    require_object(&*st.pdp, &ctx, PERM_WRITE, obj).await?;
    let guard = write_guard(&ctx, &headers)?;
    // Refuse before reading the file; the store checks again under the workbook lock.
    match lease::peek(&st.db, wb.id, &guard).await? {
        (LeaseCheck::Locked, row) => {
            return Err(lease_refused(&st, &ctx, wb.id, row, false).await.into())
        }
        (LeaseCheck::Lost, row) => {
            return Err(lease_refused(&st, &ctx, wb.id, row, true).await.into())
        }
        (LeaseCheck::Free | LeaseCheck::Held, _) => {}
    }
    let up = own_upload(&st, &ctx, &wb, import).await?;
    let Json(req) = body.map_err(|e| ValidationError::new("body", e.body_text()))?;
    let svc = &st.sheets.imports;

    // The file alone must fit a workbook; with the workbook's own sheet cells, checked below
    // before anything is stored.
    let max_cells = st.sheets.limits.max_filled_cells.min(limits.max_cells);
    let existing = store::doc_sheet_cells(&st.db, wb.id, &wb.doc).await?;
    let csv = csv_opts(up.csv_encoding.as_deref(), up.csv_delimiter.as_deref())?;
    let spool = download(svc, &up).await?;
    let slot = read_turn(svc, &ctx).await?;
    let opts = ReadOpts {
        sheet: req.sheet.clone(),
        csv,
        keep_formats: req.keep_formats,
    };
    let full = Limits::new(u64::from(limits.import_max_mb), max_cells);
    let parsed = parse(svc, &slot, &spool.path, opts, full)
        .await?
        .map_err(|e| reread_err(e, "sheet"))?;
    drop(spool);
    let (content, warnings) = crate::import::convert_with_formats(
        &parsed.sheet,
        &imp::commit_of(&req),
        parsed.formats.as_ref(),
    )
    .map_err(|e| reread_err(e, "columns"))?;
    let cells = Grid::from_content(&content)
        .map_err(|e| Error::Internal(anyhow::anyhow!("imported sheet content: {e}")))?
        .filled();
    if existing + u64::from(cells) > max_cells {
        return Err(ImportError::TooManyCells {
            cells: u64::from(cells),
            limit: max_cells,
        }
        .into());
    }
    let content_ref =
        match store::put_import_content(&st.db, ctx.workspace_id, wb.id, &guard, content, cells)
            .await?
        {
            store::ImportPut::Stored(r) => r,
            store::ImportPut::NotFound => return Err(Error::NotFound("sheet".into()).into()),
            store::ImportPut::Locked(row) => {
                return Err(lease_refused(&st, &ctx, wb.id, row, false).await.into())
            }
            store::ImportPut::Lost(row) => {
                return Err(lease_refused(&st, &ctx, wb.id, row, true).await.into())
            }
        };

    let names: Vec<&str> = wb.doc.tabs.iter().map(|t| t.name.as_str()).collect();
    let keys: Vec<&str> = wb.doc.tabs.iter().map(|t| t.key.as_str()).collect();
    let tab = SheetTab {
        key: imp::new_tab_key(&keys),
        name: imp::tab_name(&req.tab_name, &names),
        kind: TabKind::Sheet,
        source: None,
        calculated: Vec::new(),
        content: Some(content_ref),
        columns: Vec::new(),
        objects: Vec::new(),
        order: Vec::new(),
        frozen: Default::default(),
        sort: Vec::new(),
        filters: Vec::new(),
        viz: None,
    };
    let rows = parsed.sheet.rows.len() as u64;
    let cols = req.columns.len() as u32;
    uploads::remove(&st.db, svc, &up).await?;
    audit::emit(
        &st.audit,
        &ctx,
        audit::IMPORT,
        wb.id,
        wb.version,
        json!({
            "format": up.format,
            "bytes": up.bytes,
            "rows": rows,
            "cols": cols,
            "cells": cells,
            "sheet_count": parsed.sheets.len().max(1),
        }),
    );
    Ok(Json(ImportResult {
        tab,
        rows,
        cols,
        cells: u64::from(cells),
        warnings: imp::warnings_dto(&warnings),
    }))
}

#[utoipa::path(
    delete,
    path = "/api/v1/ws/{ws}/sheets/{id}/imports/{import}",
    summary = "Drop an upload",
    description = "Deletes the uploaded file. Only the uploader may drop it.",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
        ("import" = Uuid, Path, description = "Upload id"),
    ),
    responses(
        (status = 204, description = "Dropped"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 404, description = "No such upload for you", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_import(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id, import)): Path<(String, Uuid, Uuid)>,
) -> ImportRes<StatusCode> {
    let (_obj, wb) = resolve(&st, &ctx, id).await?;
    let up = uploads::get(&st.db, ctx.workspace_id.0, wb.id, import)
        .await?
        .filter(|u| u.created_by == ctx.principal.user_id.0)
        .ok_or_else(|| Error::NotFound("import".into()))?;
    uploads::remove(&st.db, &st.sheets.imports, &up).await?;
    Ok(StatusCode::NO_CONTENT)
}
