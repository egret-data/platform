//! Sheet tabs (S2 spec §4.4, §5.1, §6): stored content, the IronCalc model, cell ops, the
//! per-viewer model cache and the function whitelist.

pub mod borders;
pub mod cache;
pub mod charts;
pub mod cond;
pub mod cond_cells;
pub mod cond_eval;
pub mod cond_ops;
pub mod cond_rules;
pub mod content;
pub mod cost;
pub mod gate;
pub mod large_body;
pub mod lift;
pub mod merges;
pub mod model;
pub mod objects;
pub mod ops;
pub mod overlay;
pub mod pivot_ops;
pub mod series;
pub mod shift;
pub mod tab_ops;
pub mod unknown;
pub mod whitelist;

use std::sync::Arc;
use std::time::Duration;

/// Filled cells a workbook may hold across its sheet tabs (spec §6.2, `sheets.max_cells`).
pub const MAX_FILLED_CELLS: u64 = 200_000;
/// Cells one op request may touch (spec §6.2).
pub const MAX_CELLS_PER_REQUEST: u64 = 100_000;
/// Evaluation time cap per request (spec §4.4).
pub const EVAL_TIMEOUT: Duration = Duration::from_secs(5);
/// More changed cells than this and the response asks the client to re-open (spec §6.2).
pub const RELOAD_OVER: usize = 20_000;

/// Limits the sheet-tab routes enforce. B9 feeds the workspace settings in.
#[derive(Debug, Clone, Copy)]
pub struct SheetLimits {
    pub max_filled_cells: u64,
    pub max_cells_per_request: u64,
    pub eval_timeout: Duration,
    /// Custom formula rules give up after this, so the other colours still come in time (G7b).
    pub rule_timeout: Duration,
}

impl Default for SheetLimits {
    fn default() -> Self {
        Self {
            max_filled_cells: MAX_FILLED_CELLS,
            max_cells_per_request: MAX_CELLS_PER_REQUEST,
            eval_timeout: EVAL_TIMEOUT,
            rule_timeout: EVAL_TIMEOUT / 2,
        }
    }
}

/// Shared sheet-tab state: the model cache, the evaluation gate and the limits.
///
/// `limits.max_filled_cells` is the server ceiling; a workspace's `sheets.max_cells` can only
/// lower it per request.
#[derive(Clone, Default)]
pub struct SheetService {
    pub cache: Arc<cache::ModelCache>,
    pub gate: Arc<gate::EvalGate>,
    pub limits: SheetLimits,
    /// Writes with a body over the normal limit (G6).
    pub large_bodies: large_body::LargeBodies,
    /// One co-edited write of a workbook at a time (`sheets.coedit`).
    pub lanes: crate::coedit::lane::Lanes,
    /// File imports: where uploads are kept and for how long (S4 spec §5).
    pub imports: crate::import::store::ImportService,
    /// Export jobs: where files are kept, for how long, and the jobs running here (S4 §6.2).
    pub exports: crate::export::job::ExportService,
    /// The ends of colour scales on tables (G7b).
    pub scales: Arc<crate::cond_view::ScaleMemo>,
    /// Pivot and chart runs: result cache, per-viewer run limit, engine timeout (S3).
    pub viz: crate::viz::run::VizService,
    /// Whether a person may read a table at an older snapshot: the answers of the last seconds.
    pub pin_guard: Arc<crate::pin_guard::PinGuard>,
    /// Chunks of formulas that ran out of time, remembered across opens (S2 lift).
    pub slow: Arc<crate::sheet::lift::SlowMemory>,
    /// Keeps a workbook's hidden refresh flow in step with its schedule (S4 spec §4.2).
    /// `None` = no flow: the policy is stored and `next_run_at` stays `null` until `egret-bin`
    /// installs the real port (B4).
    pub refresh_flow: Option<Arc<dyn egret_analytics_api::SheetRefreshFlowPort>>,
    /// Tells an owner their refresh failed (S4 spec §4.5); `None` = banner only, audited
    /// `sheet.refresh_notify_failed`.
    pub notifier: Option<Arc<dyn crate::refresh::schedule::SheetNotifier>>,
    /// Rollout switch `sheets.doc_schema` (G2): 2 upgrades documents to schema 2 on read and
    /// save; 1 keeps schema 1 and answers object ops 409 `doc_schema`. The server's default is 2
    /// (`egret-config`); 1 here is what tests start from.
    pub doc_schema: u32,
    /// Whether `sheets.coedit = on` is taken and obeyed: [`crate::coedit::READY`]. False here, so
    /// a test that needs co-editing says so.
    pub coedit_ready: bool,
}

impl SheetService {
    /// Whether documents are kept at schema 2 (`sheets.doc_schema = 2`).
    pub fn objects_enabled(&self) -> bool {
        self.doc_schema >= 2
    }

    /// Default limits and a model cache capped at `bytes` (`EGRET_SHEETS__MODEL_CACHE_MB`).
    pub fn with_cache_bytes(bytes: usize) -> Self {
        Self {
            cache: Arc::new(cache::ModelCache::new(bytes)),
            gate: Arc::default(),
            limits: SheetLimits::default(),
            large_bodies: Default::default(),
            lanes: Default::default(),
            imports: Default::default(),
            exports: Default::default(),
            scales: Default::default(),
            viz: Default::default(),
            pin_guard: Default::default(),
            slow: Default::default(),
            refresh_flow: None,
            notifier: None,
            doc_schema: 1,
            coedit_ready: crate::coedit::READY,
        }
    }
}
