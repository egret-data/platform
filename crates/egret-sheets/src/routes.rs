//! HTTP surface of Egret Sheets (`/api/v1/ws/{ws}/sheets…`): mounting and the OpenAPI
//! fragment only.
//!
//! Handlers live by area: [`crate::routes_workbook`] (S1 workbooks, versions, data-tab
//! windows), [`crate::routes_formula`] (S2 function list and formula check) and
//! [`crate::routes_cells`] (S2 sheet-tab ops and range reads) and [`crate::routes_viz`]
//! (S3 pivot/chart runs, drill-through, workbook dashboards). S4 adds
//! [`crate::routes_refresh`] (refresh policy, run, admin schedules),
//! [`crate::routes_export`] (export jobs) and [`crate::routes_import`] (file imports).

use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use egret_core::http::ErrorBody;
use egret_core::Ack;

use crate::coedit::routes::*;
use crate::collab::dto::*;
use crate::collab::routes_comments::*;
use crate::collab::routes_edit::*;
use crate::collab::routes_stream::*;
use crate::dto::*;
use crate::routes_cells::*;
use crate::routes_export::*;
use crate::routes_extract::*;
use crate::routes_format_view::*;
use crate::routes_formula::*;
use crate::routes_import::*;
use crate::routes_refresh::*;
use crate::routes_viz::*;
use crate::routes_workbook::*;
use crate::settings;

pub use crate::routes_workbook::{SheetsApiState, SheetsHttpError};

/// Request body cap for sheets routes: the 1 MiB document cap plus room for the envelope.
pub const SHEETS_BODY_LIMIT_BYTES: usize = crate::doc::MAX_DOC_BYTES + 64 * 1024;

/// The largest body `POST …/tabs/{tab}/cells` reads (G6), and only when it says its size and the
/// caller has passed the checks of the write; others get [`SHEETS_BODY_LIMIT_BYTES`]. The redo of an extract, and the undo
/// of its update, send back up to [`crate::extract::MAX_BYTES`] of inputs, with 4 MiB for the
/// JSON around them.
pub const CELLS_BODY_LIMIT_BYTES: usize = crate::extract::MAX_BYTES + 4 * 1024 * 1024;

/// Request body cap for `POST …/{id}/imports` only (S4 spec §5.3): the largest
/// `import_max_mb` (100 MiB) plus 1 MiB for the multipart envelope. Every other sheets
/// route keeps [`SHEETS_BODY_LIMIT_BYTES`]; the workspace's own, smaller `import_max_mb`
/// is checked by the handler.
pub const IMPORT_BODY_LIMIT_BYTES: usize = 100 * 1024 * 1024 + 1024 * 1024;

pub(crate) fn sheets_router() -> Router<SheetsApiState> {
    Router::new()
        .route(
            "/v1/ws/{workspace}/sheets",
            get(list_workbooks).post(create_workbook),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}",
            get(get_workbook)
                .put(update_workbook)
                .delete(delete_workbook),
        )
        .route(
            "/v1/ws/{workspace}/sheets/settings",
            get(get_settings).put(put_settings),
        )
        .route("/v1/ws/{workspace}/sheets/functions", get(list_functions))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/formula/check",
            post(check_formula),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/cells",
            post(apply_ops),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/cells/read",
            post(read_cells),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/cells/format-view",
            post(format_view),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/duplicate",
            post(duplicate_workbook),
        )
        .route("/v1/ws/{workspace}/sheets/{id}/folder", patch(set_folder))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/bookmark",
            post(bookmark_add).delete(bookmark_remove),
        )
        .route("/v1/ws/{workspace}/sheets/{id}/trash", post(trash_workbook))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/restore",
            post(restore_workbook),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/versions",
            get(list_versions),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/versions/{v}",
            get(get_version),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/versions/{v}/restore",
            post(restore_version),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/open",
            post(open_tab),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/window",
            post(read_window),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/window-build",
            delete(cancel_window_build),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/count",
            post(count_rows),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/summary",
            post(summarize_column),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/edge",
            post(find_edge),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/refresh",
            post(refresh_tab),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/viz/run",
            post(run_viz),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/viz/drill",
            post(drill_viz),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/pivots/run",
            post(run_pivots),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/dashboards",
            get(list_workbook_dashboards),
        )
        .route("/v1/ws/{workspace}/sheets/schedules", get(list_schedules))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/refresh",
            get(get_refresh).put(put_refresh),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/refresh/run",
            post(run_refresh),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/export",
            post(start_export),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tabs/{tab}/extract/preview",
            post(preview_extract),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/exports/{job}",
            get(get_export).delete(cancel_export),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/exports/{job}/file",
            get(download_export),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/imports",
            // The route's own limit sits inside the router-wide one below, so it is the
            // one the body extractor sees.
            post(upload_import).layer(DefaultBodyLimit::max(IMPORT_BODY_LIMIT_BYTES)),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/imports/{import}",
            get(get_import).delete(delete_import),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/imports/{import}/commit",
            post(commit_import),
        )
        // S5 collaboration (B1 stubs): edit lease, stream, comments, row keys, mentions.
        .route("/v1/ws/{workspace}/sheets/{id}/edit", get(get_edit))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/start",
            post(start_edit),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/renew",
            post(renew_edit),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/release",
            post(release_edit),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/take-over",
            post(take_over_edit),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/move-here",
            post(move_edit_here),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/requests",
            post(create_edit_request),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/requests/{request}",
            delete(delete_edit_request),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/edit/requests/{request}/answer",
            post(answer_edit_request),
        )
        .route("/v1/ws/{workspace}/sheets/{id}/stream", get(open_stream))
        .route(
            "/v1/ws/{workspace}/sheets/{id}/presence",
            post(send_presence),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/comments",
            get(list_comments).post(create_comment_thread),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/comments/rows",
            get(list_row_comments),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/comments/{thread}",
            get(get_comment_thread),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/comments/{thread}/replies",
            post(reply_comment),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/comments/{thread}/replies/{comment}",
            put(edit_comment).delete(delete_comment),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/comments/{thread}/resolved",
            put(resolve_comment_thread),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/tables/{object}/row-key",
            get(get_row_key).put(put_row_key),
        )
        .route(
            "/v1/ws/{workspace}/sheets/{id}/mention-candidates",
            get(list_mention_candidates).post(list_row_mention_candidates),
        )
        // `mentions` is a fixed segment next to `{id}` and `comments/rows` next to `{thread}`,
        // as `settings` is: matchit prefers a fixed segment whatever the order.
        .route("/v1/ws/{workspace}/sheets/mentions", get(list_mentions))
        .route(
            "/v1/ws/{workspace}/sheets/mentions/read",
            post(mark_mentions_read),
        )
        .layer(DefaultBodyLimit::max(SHEETS_BODY_LIMIT_BYTES))
}

/// The sheets surface as it is mounted: [`sheets_router`] behind the B7
/// workspace layer.
///
/// One layer, not a check per handler: it authenticates, refuses a workspace
/// with the `sheets` feature off (`503 sheets_not_enabled`, before any handler
/// runs) and publishes the workspace's settings to the handlers. A route added
/// to [`sheets_router`] is covered without touching it — the shape whose
/// absence the B7 mutations target.
///
/// State has to be applied here rather than by the caller: `middleware::from_fn`
/// runs with unit state, so a middleware that reads `State<SheetsApiState>` must
/// be built with `from_fn_with_state`, exactly as `ranger_router` does.
pub fn sheets_app<S>(state: SheetsApiState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    sheets_router()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            settings::feature_gate,
        ))
        .with_state(state)
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_workbooks,
        get_settings,
        put_settings,
        create_workbook,
        get_workbook,
        update_workbook,
        duplicate_workbook,
        set_folder,
        bookmark_add,
        bookmark_remove,
        trash_workbook,
        restore_workbook,
        delete_workbook,
        list_versions,
        get_version,
        restore_version,
        open_tab,
        read_window,
        cancel_window_build,
        count_rows,
        summarize_column,
        find_edge,
        refresh_tab,
        list_functions,
        check_formula,
        apply_ops,
        read_cells,
        format_view,
        run_viz,
        drill_viz,
        run_pivots,
        list_workbook_dashboards,
        get_refresh,
        put_refresh,
        run_refresh,
        list_schedules,
        start_export,
        get_export,
        download_export,
        cancel_export,
        preview_extract,
        upload_import,
        get_import,
        commit_import,
        delete_import,
        get_edit,
        start_edit,
        renew_edit,
        release_edit,
        take_over_edit,
        move_edit_here,
        create_edit_request,
        delete_edit_request,
        answer_edit_request,
        open_stream,
        send_presence,
        list_comments,
        create_comment_thread,
        get_comment_thread,
        reply_comment,
        edit_comment,
        delete_comment,
        resolve_comment_thread,
        list_row_comments,
        get_row_key,
        put_row_key,
        list_mention_candidates,
        list_row_mention_candidates,
        list_mentions,
        mark_mentions_read,
    ),
    components(schemas(
        WorkbookSummary,
        WorkbookList,
        SheetsSettingsResponse,
        SheetsSettingsUpdate,
        PasteFromDataMode,
        RefreshSchedulesMode,
        CoeditSetting,
        Workbook,
        WorkbookCreate,
        WorkbookUpdate,
        WorkbookDuplicate,
        WorkbookSetFolder,
        Ack,
        VersionSummary,
        VersionAuthor,
        VersionsResponse,
        VersionDetail,
        WorkbookDoc,
        SheetTab,
        TabKind,
        TabSource,
        TabColumn,
        ColumnFormat,
        FrozenConfig,
        SortSpec,
        SortDir,
        FilterSpec,
        FilterOp,
        ColumnType,
        ColumnMeta,
        OpenTabResponse,
        WindowRequest,
        WindowResponse,
        WindowBuilding,
        CountRequest,
        CountResponse,
        SummaryRequest,
        SummaryRows,
        RowsRange,
        SummaryAll,
        SummaryResponse,
        EdgeRequest,
        EdgeDir,
        EdgeResponse,
        Cell,
        CalcColumn,
        ColumnError,
        FunctionCategory,
        FormulaPath,
        FunctionArg,
        FunctionDoc,
        FunctionList,
        CellAddr,
        FormulaCheckRequest,
        FormulaKind,
        RefTarget,
        FormulaRef,
        FormulaError,
        FormulaCheckResponse,
        CellRange,
        HAlign,
        VAlign,
        Wrap,
        BorderStyle,
        BorderSide,
        Borders,
        BordersPatch,
        BorderPreset,
        MergeMode,
        TabMerges,
        CellStyle,
        SheetCell,
        SheetFrozen,
        SheetSnapshot,
        CellSource,
        CopyMode,
        ClearWhat,
        StylePatch,
        CellOp,
        ApplyOpsRequest,
        ApplyOpsResponse,
        crate::coedit::dto::Dropped,
        crate::coedit::dto::DropReason,
        crate::coedit::dto::OpRejected,
        crate::coedit::dto::RejectReason,
        ReadCellsRequest,
        ReadCellsResponse,
        CondRule,
        CondTarget,
        CondWhen,
        NumOp,
        TextOp,
        ScalePoint,
        PointKind,
        CondStyle,
        Banding,
        FormatViewRequest,
        FormatViewResponse,
        WindowCond,
        CondSkip,
        CondSkipReason,
        TabCondFormats,
        TabBanding,
        SheetViz,
        SheetObject,
        ObjectHeader,
        TabObjects,
        Anchor,
        TableSize,
        ChartPx,
        ChartHome,
        PivotExtent,
        PivotPart,
        PivotPartStyle,
        PivotView,
        PivotState,
        PivotToggleCell,
        PivotsRunRequest,
        PivotsRunResponse,
        VizSource,
        RangeSource,
        VizRunRequest,
        VizColumn,
        VizWarningCode,
        VizWarning,
        VizRunResponse,
        VizDrillRequest,
        VizDrillResponse,
        WorkbookDashboards,
        WorkbookDashboard,
        RefreshMode,
        Cadence,
        Weekday,
        RefreshSchedule,
        RefreshPolicy,
        RefreshPolicyUpdate,
        RefreshState,
        RefreshVia,
        RefreshTabStatus,
        RefreshStatus,
        StaleKind,
        StaleRef,
        TabWarningCode,
        TabWarning,
        ExportFormat,
        ExportScope,
        ExportRequest,
        ExportState,
        ExportJobError,
        ExportJob,
        LinkedBlock,
        ExtractReport,
        ExtractMode,
        ExtractPreviewRequest,
        ExtractBlockKind,
        ExtractBlock,
        ExtractPreview,
        ImportColumnType,
        ImportColumn,
        ImportFormat,
        ImportDateOrder,
        ImportDecimalSep,
        ImportSheetInfo,
        ImportWarningCode,
        ImportWarning,
        ImportPreview,
        ImportUpload,
        ImportCommitColumn,
        ImportCommit,
        ImportResult,
        SheetSchedule,
        SheetSchedules,
        Person,
        EditClient,
        EditHold,
        EditAnswer,
        EditGrant,
        EditStatus,
        EditHolder,
        HandoverReason,
        EditHandover,
        EditCan,
        EditState,
        EditRequest,
        CommentAnchor,
        CreateThread,
        CommentText,
        ThreadResolved,
        CommentResolved,
        ThreadCan,
        CommentThread,
        CommentKind,
        PlaceDetached,
        ThreadPlace,
        CommentCan,
        Comment,
        CommentPage,
        CommentStatus,
        RowKey,
        MentionCandidate,
        MentionCandidates,
        MentionWorkbook,
        Mention,
        MentionPage,
        MarkMentionsRead,
        StreamRev,
        crate::coedit::dto::EditsEvent,
        crate::coedit::dto::WireStep,
        crate::coedit::dto::LineAxis,
        crate::coedit::dto::PresenceEvent,
        crate::coedit::dto::PresenceRequest,
        crate::coedit::dto::ResyncEvent,
        crate::coedit::dto::ResyncReason,
        StreamRefresh,
        StreamBye,
        ErrorBody,
    )),
    tags((name = "sheets", description = "Egret Sheets: workbooks, data and sheet tabs, formulas, windows, summaries and version history; pivot and chart tabs; refresh points and schedules, exports and imports; one editor at a time, live changes, comments and mentions")),
)]
pub struct SheetsApi;
