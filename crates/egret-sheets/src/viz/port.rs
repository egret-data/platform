//! `SheetChartPort` for dashboards (S3 spec §6.6, decisions O3 and O6): `egret-bi` runs a
//! `sheet_chart` card through this and never reaches the engine itself.
//!
//! * `check` is for adding a tile: the caller must read the workbook (`sheet:read` and the
//!   object), and the tab must be a chart tab.
//! * `run` is for viewing one: whoever may read the dashboard sees the tile (O3), so no read
//!   check on the workbook (except a range chart: typed cells have no source rights, so it needs
//!   the workbook read), but the data is the **viewer's** own: the same run as the Sheets
//!   route ([`super::run::run_loaded`]) on the current version with fresh pins, as the viewer,
//!   through the viewer's cache and run slots, with the viewer's source rights and masks.
//!   Dashboard filters are not applied (O6). A viewer without the workbook read gets the rows
//!   and the chart's params (its field names need the viewer's own source rights anyway), but
//!   not the workbook's names: no workbook or tab name (absent, not empty), no name in `Gone`.

use async_trait::async_trait;
use egret_analytics_api::bi::SheetChartInfo;
use egret_analytics_api::{SheetChartError, SheetChartPort, SheetChartRun};
use egret_core::authz::{require_object, AuthTarget, Resource};
use egret_core::http::ApiError;
use egret_core::{ColumnMeta, Error, WorkspaceContext};
use serde_json::json;
use uuid::Uuid;

use crate::dto::{PivotState, SheetTab, TabKind, VizRunRequest, VizSource, Workbook};
use crate::routes_workbook::{object_ref_for, SheetsApiState, SheetsHttpError, PERM_READ};
use crate::{audit, settings, store};

/// Audit action of a tile being added (written by `egret-bi`, which owns the dashboard).
pub const AUDIT_DASHBOARD_ADD: &str = "sheet.dashboard_add";

#[derive(Clone)]
pub struct SheetsChartPort {
    st: SheetsApiState,
}

impl SheetsChartPort {
    pub fn new(st: SheetsApiState) -> Self {
        Self { st }
    }

    /// The workspace's `sheets` switch applies to tiles too: a workspace that turned workbooks
    /// off shows no workbook numbers on its dashboards. A lookup failure fails closed.
    async fn require_enabled(&self, ctx: &WorkspaceContext) -> Result<(), SheetChartError> {
        match self.st.workspaces.disabled_features(ctx.workspace_id).await {
            Ok(off) if !off.contains(crate::settings::FEATURE) => Ok(()),
            Ok(_) => Err(SheetChartError::NotEnabled),
            Err(_) => Err(engine_failed(String::new())),
        }
    }

    async fn workbook(
        &self,
        ctx: &WorkspaceContext,
        id: Uuid,
    ) -> Result<Option<Workbook>, SheetChartError> {
        store::get(&self.st.db, ctx.workspace_id, id)
            .await
            .map_err(|e| engine_failed(e.to_string()))
    }
}

fn engine_failed(_detail: String) -> SheetChartError {
    SheetChartError::Engine("This chart could not be calculated. Try again in a moment.".into())
}

fn chart_tab<'a>(wb: &'a Workbook, tab_key: &str) -> Option<std::borrow::Cow<'a, SheetTab>> {
    crate::doc::resolve_tab(&wb.doc, tab_key)
}

/// The sentences of spec §6.3 for what a run can answer; engine text never reaches them.
fn map_run_error(e: ApiError<SheetsHttpError>) -> SheetChartError {
    match e {
        ApiError::Domain(SheetsHttpError::SourceForbidden { .. })
        | ApiError::Auth(Error::Forbidden) => SheetChartError::Forbidden,
        ApiError::Domain(SheetsHttpError::Viz { message, .. }) => SheetChartError::Invalid(message),
        // The pivot's own reason, its source's right too: `Forbidden` says "this workbook", which
        // the viewer of a range chart can read.
        ApiError::Domain(SheetsHttpError::PivotUnavailable(gap)) => match gap.state {
            PivotState::Pending => SheetChartError::Engine(gap.message),
            _ => SheetChartError::Invalid(gap.message),
        },
        ApiError::Domain(SheetsHttpError::VizUnsupportedEngine)
        | ApiError::Domain(SheetsHttpError::UnsupportedEngine) => {
            SheetChartError::Invalid("Pivots and charts need a Trino connection".into())
        }
        ApiError::Domain(SheetsHttpError::Validation(v)) => SheetChartError::Invalid(v.message),
        ApiError::Domain(SheetsHttpError::TooManyRuns) | ApiError::Auth(Error::TooManyRequests) => {
            SheetChartError::Engine(
                "Too many charts are calculating at once. Try again in a moment.".into(),
            )
        }
        ApiError::Domain(SheetsHttpError::VizTooHeavy(_)) => SheetChartError::TooHeavy,
        ApiError::Domain(SheetsHttpError::VizTimeout) => SheetChartError::Engine(
            "This chart took more than 55 seconds. Add a filter or remove a field.".into(),
        ),
        ApiError::Auth(Error::NotFound(_)) => SheetChartError::Gone { workbook: None },
        _ => engine_failed(String::new()),
    }
}

#[async_trait]
impl SheetChartPort for SheetsChartPort {
    async fn check(
        &self,
        ctx: &WorkspaceContext,
        workbook_id: Uuid,
        tab_key: &str,
    ) -> Result<(), SheetChartError> {
        self.require_enabled(ctx).await?;
        let wb = self
            .workbook(ctx, workbook_id)
            .await?
            .ok_or(SheetChartError::NotFound)?;
        // Read first: a non-reader learns nothing about tabs or the trash.
        match require_object(&*self.st.pdp, ctx, PERM_READ, object_ref_for(ctx, &wb)).await {
            Ok(()) => {}
            Err(Error::Forbidden) => return Err(SheetChartError::Forbidden),
            Err(e) => return Err(engine_failed(e.to_string())),
        }
        if wb.deleted_at.is_some() {
            return Err(SheetChartError::Gone {
                workbook: Some(wb.name),
            });
        }
        let tab = chart_tab(&wb, tab_key).ok_or(SheetChartError::NotFound)?;
        if tab.kind != TabKind::Chart {
            return Err(SheetChartError::NotAChart);
        }
        Ok(())
    }

    async fn run(
        &self,
        ctx: &WorkspaceContext,
        dashboard_id: Uuid,
        workbook_id: Uuid,
        tab_key: &str,
    ) -> Result<SheetChartRun, SheetChartError> {
        // The tile's budget runs from here: slot wait and engine time share it.
        let deadline = tokio::time::Instant::now() + super::run::TILE_BUDGET;
        self.require_enabled(ctx).await?;
        let wb = self
            .workbook(ctx, workbook_id)
            .await?
            .ok_or(SheetChartError::Gone { workbook: None })?;
        // The workbook and tab names are its own words: only a reader of it gets them. A
        // `probe`, so a dashboard reader without it records no denied decision per tile.
        let reader = self
            .st
            .pdp
            .probe(
                &ctx.principal.subject(),
                PERM_READ,
                &Resource::Object(object_ref_for(ctx, &wb)),
            )
            .await
            .map_err(|e| engine_failed(e.to_string()))?
            .allow;
        let gone = || SheetChartError::Gone {
            workbook: reader.then(|| wb.name.clone()),
        };
        if wb.deleted_at.is_some() {
            return Err(gone());
        }
        let tab = chart_tab(&wb, tab_key).ok_or_else(gone)?;
        if tab.kind != TabKind::Chart {
            return Err(SheetChartError::NotAChart);
        }
        // A range chart reads typed cells, which have no source rights of their own: O3's "run
        // as the viewer" does not guard them, the workbook read does.
        if matches!(
            tab.viz.as_ref().map(|v| &v.source),
            Some(VizSource::Range(_))
        ) {
            match require_object(&*self.st.pdp, ctx, PERM_READ, object_ref_for(ctx, &wb)).await {
                Ok(()) => {}
                Err(Error::Forbidden) => return Err(SheetChartError::Forbidden),
                Err(e) => return Err(engine_failed(e.to_string())),
            }
        }
        let tab_name = tab.name.clone();
        let viz = tab
            .viz
            .as_ref()
            .and_then(|v| serde_json::to_value(v).ok())
            .unwrap_or_default();
        let limits = settings::load(&self.st.db, ctx.workspace_id)
            .await
            .map_err(|e| engine_failed(e.to_string()))?;
        let (id, version, name) = (wb.id, wb.version, wb.name.clone());
        // Fresh pins, current version: an empty session.
        let req = VizRunRequest {
            session: String::new(),
            draft: None,
        };
        // Tiles of one dashboard run at once: they wait for the viewer's run slots until the
        // deadline, and the engine gets what is left of it.
        let ran = super::run::DEADLINE
            .scope(
                deadline,
                tokio::time::timeout_at(
                    deadline,
                    super::run::run_loaded(&self.st, ctx, wb, tab_key, req, &limits),
                ),
            )
            .await
            .unwrap_or(Err(ApiError::Domain(SheetsHttpError::VizTimeout)))
            .map_err(map_run_error)?;
        // Spec §7.3: who opened which chart through which dashboard; no values.
        audit::emit(
            &self.st.audit,
            ctx,
            audit::OPEN,
            id,
            version,
            json!({ "tab": tab_key, "via": "dashboard", "dashboard_id": dashboard_id }),
        );
        Ok(SheetChartRun {
            columns: ran
                .columns
                .into_iter()
                .map(|c| ColumnMeta {
                    name: c.name,
                    ty: c.ty,
                })
                .collect(),
            rows: ran.rows,
            info: SheetChartInfo {
                workbook_id: id,
                workbook_name: reader.then_some(name),
                tab_name: reader.then_some(tab_name),
                viz_type: viz
                    .get("viz_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                params: viz.get("params").cloned().unwrap_or_else(|| json!({})),
            },
        })
    }
}
