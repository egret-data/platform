//! Egret Sheets: workbooks over data sources (spec docs/en/specs/2026-12-22-r5-sheets-s1-design.md).

pub mod audit;
pub mod doc;
pub mod dto;
pub mod routes;
pub mod session;
pub mod source;
pub mod store;
pub mod window;

pub use dto::*;
pub use routes::{sheets_router, SheetsApi, SheetsApiState, SheetsHttpError};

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
        if let Some(RefOr::T(Schema::OneOf(one_of))) = components.schemas.get_mut("Cell") {
            one_of.discriminator = Some(Discriminator::new("t"));
        }
    }
    doc
}
