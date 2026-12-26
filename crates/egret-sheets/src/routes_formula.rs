//! S2 formula routes: the published function list and the formula check (spec §7.1).

use std::collections::BTreeMap;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::Json;
use egret_core::authz::require;
use egret_core::http::ErrorBody;
use egret_query_api::Engine;
use egret_sheets_formula::registry::{self, Category, Path as FnPath};
use egret_workspace::context::WsContext;
use serde_json::Value;
use uuid::Uuid;

use crate::calc;
use crate::dto::{
    FormulaCheckRequest, FormulaCheckResponse, FormulaPath, FunctionArg, FunctionCategory,
    FunctionDoc, FunctionList, TabKind, ValidationError,
};
use crate::routes_workbook::{
    calc_lookups, data_source, describe, find_tab, readable_workbook, source_error, LookupPins,
    SheetsApiState, SheetsResult, PERM_READ,
};
use crate::source;

use crate::doc::MAX_FORMULA_CHARS;

fn category(c: Category) -> FunctionCategory {
    match c {
        Category::Math => FunctionCategory::Math,
        Category::Logic => FunctionCategory::Logic,
        Category::Text => FunctionCategory::Text,
        Category::Date => FunctionCategory::Date,
        Category::Lookup => FunctionCategory::Lookup,
        Category::Aggregate => FunctionCategory::Aggregate,
        Category::Info => FunctionCategory::Info,
        Category::Statistical => FunctionCategory::Statistical,
        Category::Financial => FunctionCategory::Financial,
        Category::Engineering => FunctionCategory::Engineering,
        Category::Database => FunctionCategory::Database,
    }
}

/// The published registry as the API lists it.
pub fn function_list() -> FunctionList {
    FunctionList {
        items: registry::all()
            .iter()
            .filter(|f| f.paths.iter().any(|p| registry::is_published(f.name, *p)))
            .map(|f| FunctionDoc {
                name: f.name.to_string(),
                category: category(f.category),
                syntax: f.syntax.to_string(),
                summary: f.summary.to_string(),
                args: f
                    .args
                    .iter()
                    .map(|a| FunctionArg {
                        name: a.name.to_string(),
                        summary: a.summary.to_string(),
                        optional: a.optional,
                        repeat: a.repeat,
                    })
                    .collect(),
                paths: f
                    .paths
                    .iter()
                    .map(|p| match p {
                        FnPath::Data => FormulaPath::Data,
                        FnPath::Sheet => FormulaPath::Sheet,
                    })
                    .collect(),
                notes: f.notes.map(str::to_string),
                docs_anchor: f.docs_anchor.to_string(),
            })
            .collect(),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/ws/{ws}/sheets/functions",
    summary = "List the published formula functions",
    tag = "sheets",
    params(("ws" = String, Path, description = "Workspace id or slug")),
    responses(
        (status = 200, description = "Every published function with its syntax and the paths it runs on", body = FunctionList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No `sheet:read` permission", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn list_functions(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path(_workspace): Path<String>,
) -> SheetsResult<Json<FunctionList>> {
    require(&*st.pdp, &ctx, PERM_READ).await?;
    Ok(Json(function_list()))
}

#[utoipa::path(
    post,
    path = "/api/v1/ws/{ws}/sheets/{id}/formula/check",
    summary = "Check a formula without running it",
    tag = "sheets",
    params(
        ("ws" = String, Path, description = "Workspace id or slug"),
        ("id" = Uuid, Path, description = "Workbook id"),
    ),
    request_body = FormulaCheckRequest,
    responses(
        (status = 200, description = "Whether the formula is valid, its kind and type, its references or the error span", body = FormulaCheckResponse),
        (status = 400, description = "Invalid request (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "No read access to the workbook", body = ErrorBody),
        (status = 404, description = "No such workbook or tab", body = ErrorBody),
        (status = 503, description = "Sheets are not enabled for this workspace (`sheets_not_enabled`)", body = ErrorBody),
    ),
)]
pub(crate) async fn check_formula(
    State(st): State<SheetsApiState>,
    WsContext(ctx): WsContext,
    Path((_workspace, id)): Path<(String, Uuid)>,
    body: Result<Json<Value>, JsonRejection>,
) -> SheetsResult<Json<FormulaCheckResponse>> {
    let Json(raw) = body.map_err(|e| ValidationError::new("body", e.body_text()))?;
    let req: FormulaCheckRequest =
        serde_json::from_value(raw).map_err(|e| ValidationError::new("body", e.to_string()))?;
    if req.formula.chars().count() > MAX_FORMULA_CHARS {
        return Err(ValidationError::new(
            "formula",
            format!("a formula is at most {MAX_FORMULA_CHARS} characters"),
        )
        .into());
    }
    let wb = readable_workbook(&st, &ctx, id).await?;
    let tab = find_tab(&wb.doc, &req.tab)?;
    let tab = &*tab;
    if tab.kind == TabKind::Sheet {
        return Ok(Json(calc::check_sheet(&req.formula)));
    }
    // Compiled, never run: the source and the lookup tabs are only described, as the viewer.
    let src = source::resolve(&st.db, &*st.pdp, &ctx, data_source(tab)?)
        .await
        .map_err(source_error)?;
    let live = BTreeMap::new();
    let columns = describe(&st, &ctx, &src, &live).await?;
    let mut probe = tab.clone();
    probe.calculated.push(crate::dto::CalcColumn {
        id: "c__check".into(),
        name: "\u{1}check".into(),
        formula: req.formula.clone(),
    });
    let lookups = if src.engine == Engine::Trino {
        calc_lookups(&st, &ctx, &wb.doc, &probe, false, LookupPins::Live).await
    } else {
        Vec::new()
    };
    let from = src.from_clause(&live);
    let database = src.database_id.to_string();
    Ok(Json(calc::check_data(
        &calc::CalcInput {
            tab,
            from_clause: &from,
            columns: &columns,
            database: &database,
            lookups: &lookups,
            engine: src.engine,
            now: calc::now_context(chrono::Utc::now()),
            max_calc_columns: usize::MAX,
        },
        &req.formula,
    )))
}
