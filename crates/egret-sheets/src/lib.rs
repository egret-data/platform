//! Egret Sheets: workbooks over data sources (spec docs/en/specs/2026-12-22-r5-sheets-s1-design.md).
//!
//! # Boundary-index cache scope (decision S1-5 / spec §9)
//!
//! A boundary index is only valid for one viewer, because engine row filters
//! change which row sits at a given ordinal. The cache key therefore includes
//! the viewer principal **and** a policy fingerprint (plus the source, sort,
//! filters and pinned snapshot ids). The Cedar/Ranger evaluator does not expose a
//! stable hash of the effective row filters and masks in S1, so this crate uses
//! the spec's documented fallback: the cache is keyed per viewer, and the policy
//! component is a [`index::PolicyFingerprint::ViewerTtl`] 10-minute time bucket.
//! A policy change is therefore picked up within [`index::POLICY_TTL_SECS`]; if a
//! future evaluator gains a stable fingerprint, pass
//! [`index::PolicyFingerprint::Evaluator`] instead and the key tightens with no
//! other change.

pub mod audit;
pub mod calc;
pub mod cancel;
pub mod coedit;
pub mod collab;
pub mod cond_dto;
pub mod cond_view;
pub mod count;
pub mod deep;
pub mod describe_cache;
pub mod doc;
pub mod dto;
pub mod edge;
pub mod export;
pub mod extract;
pub mod filters;
pub mod import;
pub mod index;
pub mod lift_engine;
pub mod mask;
pub mod pin_guard;
pub mod pivot_engine;
pub mod progress;
pub mod refresh;
pub mod resolved;
pub mod routes;
pub mod routes_cells;
pub mod routes_export;
pub mod routes_extract;
pub mod routes_format_view;
pub mod routes_formula;
pub mod routes_import;
pub mod routes_refresh;
pub mod routes_viz;
pub mod routes_workbook;
pub mod seek;
pub mod session;
pub mod settings;
pub mod sheet;
pub mod source;
pub mod stale;
pub mod store;
pub mod summary;
pub mod tab;
pub mod viz;
pub mod window;

pub use coedit::dto::*;
pub use collab::dto::*;
pub use dto::*;
pub use routes::{sheets_app, SheetsApi, SheetsApiState, SheetsHttpError};
pub use viz::port::SheetsChartPort;

/// OpenAPI fragment for `/api/v1/ws/{ws}/sheets…`.
pub fn openapi() -> utoipa::openapi::OpenApi {
    use utoipa::openapi::schema::{Discriminator, Schema};
    use utoipa::openapi::RefOr;
    use utoipa::OpenApi;

    let mut doc = routes::SheetsApi::openapi();
    // utoipa's `#[schema(discriminator = ...)]` only accepts untagged enums whose
    // variants are single schema refs; `Cell` is a serde internally-tagged enum
    // (`t`), so attach the discriminator before the fragment is merged.
    if let Some(components) = doc.components.as_mut() {
        // `CellOp` is internally tagged on `op` the same way (S2 spec §6.3), and
        // `SheetObject` on `type` (G2), a rule's target and condition on `kind` (G7b).
        for (name, tag) in [
            ("Cell", "t"),
            ("CellOp", "op"),
            ("SheetObject", "type"),
            ("CondTarget", "kind"),
            ("CondWhen", "kind"),
            ("WireStep", "step"),
        ] {
            if let Some(RefOr::T(Schema::OneOf(one_of))) = components.schemas.get_mut(name) {
                one_of.discriminator = Some(Discriminator::new(tag));
            }
        }
    }
    doc
}
