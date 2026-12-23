//! The sheet-chart seam (R5 Sheets S3 spec §6.6): `egret-bi` runs a dashboard card of type
//! `sheet_chart` through [`SheetChartPort`], implemented by `egret-sheets` and injected by
//! `egret-server`, so neither crate depends on the other.
//!
//! B1 froze the shapes; B7 implements and wires the port.

use async_trait::async_trait;
use egret_core::{ColumnMeta, WorkspaceContext};
use serde_json::Value;
use uuid::Uuid;

use crate::bi::SheetChartInfo;

/// A sheet chart tab, run as the dashboard viewer.
#[derive(Debug, Clone)]
pub struct SheetChartRun {
    pub columns: Vec<ColumnMeta>,
    /// Row-major cells aligned to `columns`, as Explore returns them.
    pub rows: Vec<Vec<Value>>,
    pub info: SheetChartInfo,
}

/// Why a sheet chart cannot be checked or run. Messages are plain words for the user;
/// engine text never reaches them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SheetChartError {
    /// 410 `sheet_chart_gone`: the workbook is in the trash or the tab was deleted.
    #[error("this chart was removed from the workbook")]
    Gone,
    /// 400 `invalid_input`: the tab exists but is not a chart tab.
    #[error("the tab is not a chart")]
    NotAChart,
    /// 403 `source_forbidden`: the viewer may not read the workbook or its source.
    #[error("you do not have access to this chart's data")]
    Forbidden,
    /// 400: the chart cannot be run as saved; the sentence says why.
    #[error("{0}")]
    Invalid(String),
    /// 503/502: the engine failed; the sentence is already plain words.
    #[error("{0}")]
    Engine(String),
}

#[async_trait]
pub trait SheetChartPort: Send + Sync {
    /// The tab exists in a workbook of `ctx`'s workspace, is a chart tab, and the caller
    /// may read it.
    async fn check(
        &self,
        ctx: &WorkspaceContext,
        workbook_id: Uuid,
        tab_key: &str,
    ) -> Result<(), SheetChartError>;

    /// Runs the chart tab as `ctx`'s user; nothing evaluated is stored.
    async fn run(
        &self,
        ctx: &WorkspaceContext,
        workbook_id: Uuid,
        tab_key: &str,
    ) -> Result<SheetChartRun, SheetChartError>;
}
