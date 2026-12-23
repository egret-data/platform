//! HTTP surface of Egret Sheets (`/api/v1/ws/{ws}/sheets…`): mounting and the OpenAPI
//! fragment only.
//!
//! Handlers live by area: [`crate::routes_workbook`] (S1 workbooks, versions, data-tab
//! windows), [`crate::routes_formula`] (S2 function list and formula check) and
//! [`crate::routes_cells`] (S2 sheet-tab ops and range reads) and [`crate::routes_viz`]
//! (S3 pivot/chart runs, drill-through, workbook dashboards).

use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, post};
use axum::Router;
use egret_core::http::ErrorBody;

use crate::dto::*;
use crate::routes_cells::*;
use crate::routes_formula::*;
use crate::routes_viz::*;
use crate::routes_workbook::*;
use crate::settings;

pub use crate::routes_workbook::{SheetsApiState, SheetsHttpError};

/// Request body cap for sheets routes: the 1 MiB document cap plus room for the envelope.
pub const SHEETS_BODY_LIMIT_BYTES: usize = crate::doc::MAX_DOC_BYTES + 64 * 1024;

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
            "/v1/ws/{workspace}/sheets/{id}/duplicate",
            post(duplicate_workbook),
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
            "/v1/ws/{workspace}/sheets/{id}/dashboards",
            get(list_workbook_dashboards),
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
        run_viz,
        drill_viz,
        list_workbook_dashboards,
    ),
    components(schemas(
        WorkbookSummary,
        WorkbookList,
        SheetsSettingsResponse,
        SheetsSettingsUpdate,
        PasteFromDataMode,
        Workbook,
        WorkbookCreate,
        WorkbookUpdate,
        WorkbookDuplicate,
        VersionSummary,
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
        ReadCellsRequest,
        ReadCellsResponse,
        SheetViz,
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
        ErrorBody,
    )),
    tags((name = "sheets", description = "Egret Sheets: workbooks, data and sheet tabs, formulas, windows, summaries and version history; pivot and chart tabs")),
)]
pub struct SheetsApi;
