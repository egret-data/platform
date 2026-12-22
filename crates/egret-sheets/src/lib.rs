//! Egret Sheets: workbooks over data sources (spec docs/en/specs/2026-12-22-r5-sheets-s1-design.md).

pub mod dto;
pub mod routes;

pub use dto::*;
pub use routes::{sheets_router, SheetsApi, SheetsApiState, SheetsHttpError};

/// OpenAPI fragment for `/api/v1/ws/{ws}/sheets…`.
pub fn openapi() -> utoipa::openapi::OpenApi {
    use utoipa::OpenApi;
    routes::SheetsApi::openapi()
}
