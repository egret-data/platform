//! The legacy workflow management API is read-only (#1236).
//!
//! The engine keeps its full internal surface (scheduler, workers, dbt
//! pipelines runtime and the repository functions they call). What is refused
//! is the user-facing HTTP write surface of [`crate::management_router`]:
//! everything that mutates flows, executions, task runs, labels, logs, trash,
//! namespace files and KV, triggers/backfills (except the four kept switches)
//! and revisions/publish answers `403` with code
//! [`LEGACY_READ_ONLY_CODE`].
//!
//! Kept allowed:
//! - **Kill** and **Unqueue** an execution (single and bulk);
//! - trigger enable/disable (single and bulk);
//! - pause, resume and delete a backfill (single and bulk);
//! - the read-only POSTs: `validate`, `graph`, `eval expression`, flow/source
//!   export and preview, and `executions/latest`.
//!
//! The layer is applied by `egret-server`'s [`build_router`] on the `/api`
//! workflow group, the one production mount of [`crate::management_router`].
//!
//! [`build_router`]: ../../egret_server/fn.build_router.html

use axum::extract::{FromRequestParts, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_auth::principal::Auth;

use crate::routes::WorkflowState;

/// The stable error code every refused legacy workflow write carries.
pub const LEGACY_READ_ONLY_CODE: &str = "legacy_workflows_read_only";

/// The message every refused legacy workflow write carries.
pub const LEGACY_READ_ONLY_MESSAGE: &str =
    "legacy workflows are read-only; only Kill, Unqueue, trigger enable/disable, \
     backfill pause/resume/delete and read-only checks remain available. \
     Build new jobs as pipelines.";

/// Refuse mutating legacy workflow routes that are not on the read-only allowlist.
pub async fn legacy_read_only_guard(
    State(st): State<WorkflowState>,
    request: Request,
    next: Next,
) -> Response {
    if is_allowed(request.method(), request.uri().path()) {
        return next.run(request).await;
    }
    emit_refusal_audit(&st, request).await;
    (
        StatusCode::FORBIDDEN,
        Json(egret_core::http::ErrorBody {
            error: LEGACY_READ_ONLY_MESSAGE.to_string(),
            code: Some(LEGACY_READ_ONLY_CODE.to_string()),
            details: None,
        }),
    )
        .into_response()
}

/// Audit a refused legacy workflow write with the same [`egret_audit::mutation_for`]
/// shape every other refused action uses (e.g. `dbt_cr:preview_denied`). The
/// actor is resolved best-effort so an unknown or absent session never changes
/// the 403 the caller gets.
async fn emit_refusal_audit(st: &WorkflowState, request: Request) {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let (mut parts, _) = request.into_parts();
    let principal = Auth::from_request_parts(&mut parts, st)
        .await
        .ok()
        .map(|Auth(principal)| principal);
    let workspace_id = match workspace_slug(&path) {
        Some(slug) => st
            .workspaces
            .get_by_slug(slug)
            .await
            .ok()
            .flatten()
            .map(|w| w.id.0),
        None => None,
    };
    let resource_id = Some(format!("{method} {path}"));
    let detail = serde_json::json!({
        "method": method,
        "route": path,
        "code": LEGACY_READ_ONLY_CODE,
    });
    let event = match principal {
        Some(principal) => egret_audit::mutation_for(
            &principal,
            workspace_id,
            "workflow_route:write_refused",
            "workflow_route",
            resource_id,
            detail,
        ),
        None => egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id,
            action: "workflow_route:write_refused".into(),
            resource_type: "workflow_route".into(),
            resource_id,
            detail,
        },
    };
    st.audit.emit(event);
}

fn workspace_slug(path: &str) -> Option<&str> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        ["api", "ws", slug, "workflows", ..] | ["ws", slug, "workflows", ..] => Some(*slug),
        _ => None,
    }
}

/// Whether `method` on `path` is allowed while legacy workflows are read-only.
///
/// Only safe methods (`GET`, `HEAD`, `OPTIONS`) pass without a route match;
/// every other method is refused unless it matches one of the explicitly kept
/// routes below. Path matching uses the fixed position of `workflows` after
/// `api?`, `ws` and the workspace slug, so a workspace slug named `workflows`
/// cannot shift it.
pub fn is_allowed(method: &Method, path: &str) -> bool {
    if method == Method::GET || method == Method::HEAD || method == Method::OPTIONS {
        return true;
    }
    let Some(tail) = workflow_tail(path) else {
        return false;
    };
    if method == Method::POST {
        is_allowed_post(&tail)
    } else if method == Method::PUT {
        is_allowed_put(&tail)
    } else if method == Method::DELETE {
        is_allowed_delete(&tail)
    } else {
        false
    }
}

fn workflow_tail(path: &str) -> Option<Vec<&str>> {
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // Both mounts this guard can sit on: the composed `/api/ws/{slug}/...`
    // and a router that already stripped `/api` (`/ws/{slug}/...`).
    let tail = match segments.as_slice() {
        ["api", "ws", _slug, "workflows", tail @ ..] => tail,
        ["ws", _slug, "workflows", tail @ ..] => tail,
        _ => return None,
    };
    Some(tail.to_vec())
}

fn is_allowed_post(tail: &[&str]) -> bool {
    match tail {
        // validate (read-only)
        ["flows", "validate"]
        | ["flows", "validate", "task"]
        | ["flows", "validate", "trigger"]
        | ["flows", _, "validate"]
        | ["flows", _, "executions", "validate"]
        | ["executions", _, "resume", "validate"] => true,
        // graph (read-only)
        ["flows", "graph"] => true,
        // eval expression (read-only)
        ["executions", _, "eval"] | ["executions", _, "task-runs", _, "eval"] => true,
        // read-only POSTs
        ["flows", "export", "by-ids"]
        | ["flows", "source", "replace", "preview"]
        | ["executions", "latest"] => true,
        // Kill / Unqueue an execution
        ["executions", _, "kill"]
        | ["executions", _, "unqueue"]
        | ["executions", "unqueue", "by-ids"]
        | ["executions", "unqueue", "by-query"] => true,
        // Pause, resume and delete a backfill (bulk)
        ["triggers", "backfill", "delete"] => true,
        _ => false,
    }
}

fn is_allowed_put(tail: &[&str]) -> bool {
    matches!(
        tail,
        // trigger enable/disable
        ["flows", _, "triggers", _, "disabled"]
            | ["triggers", "disabled"]
            // backfill pause/resume
            | ["flows", _, "triggers", _, "backfill", "paused"]
            | ["triggers", "backfill", "paused"]
    )
}

fn is_allowed_delete(tail: &[&str]) -> bool {
    matches!(
        tail,
        // Kill an execution (bulk)
        ["executions", "kill", "by-ids"]
            | ["executions", "kill", "by-query"]
            // delete a backfill
            | ["flows", _, "triggers", _, "backfill"]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(method: &str, path: &str) -> bool {
        is_allowed(&Method::from_bytes(method.as_bytes()).unwrap(), path)
    }

    const P: &str = "/api/ws/default/workflows";

    #[test]
    fn safe_methods_pass() {
        assert!(allowed("GET", &format!("{P}/flows")));
        assert!(allowed("HEAD", &format!("{P}/flows")));
        assert!(allowed("OPTIONS", &format!("{P}/flows")));
    }

    #[test]
    fn a_workspace_slug_named_workflows_does_not_shift_the_path() {
        assert!(allowed(
            "POST",
            "/api/ws/workflows/workflows/executions/e1/kill"
        ));
        assert!(!allowed(
            "POST",
            "/api/ws/workflows/workflows/executions/e1/pause"
        ));
    }

    #[test]
    fn unknown_methods_are_refused() {
        let proppatch = Method::from_bytes(b"PROPPATCH").unwrap();
        assert!(!is_allowed(&proppatch, &format!("{P}/flows")));
        assert!(!is_allowed(&proppatch, &format!("{P}/executions/e1/kill")));
        assert!(!is_allowed(&proppatch, &format!("{P}/flows/f1")));
    }

    #[test]
    fn kept_writes_are_allowed() {
        assert!(allowed("POST", &format!("{P}/executions/e1/kill")));
        assert!(allowed("POST", &format!("{P}/executions/e1/unqueue")));
        assert!(allowed("POST", &format!("{P}/executions/unqueue/by-ids")));
        assert!(allowed("POST", &format!("{P}/executions/unqueue/by-query")));
        assert!(allowed("DELETE", &format!("{P}/executions/kill/by-ids")));
        assert!(allowed("DELETE", &format!("{P}/executions/kill/by-query")));
        assert!(allowed(
            "PUT",
            &format!("{P}/flows/f1/triggers/t1/disabled")
        ));
        assert!(allowed("PUT", &format!("{P}/triggers/disabled")));
        assert!(allowed(
            "PUT",
            &format!("{P}/flows/f1/triggers/t1/backfill/paused")
        ));
        assert!(allowed("PUT", &format!("{P}/triggers/backfill/paused")));
        assert!(allowed(
            "DELETE",
            &format!("{P}/flows/f1/triggers/t1/backfill")
        ));
        assert!(allowed("POST", &format!("{P}/triggers/backfill/delete")));
    }

    #[test]
    fn read_only_posts_are_allowed() {
        for path in [
            "/flows/validate",
            "/flows/validate/task",
            "/flows/validate/trigger",
            "/flows/f1/validate",
            "/flows/f1/executions/validate",
            "/executions/e1/resume/validate",
            "/flows/graph",
            "/executions/e1/eval",
            "/executions/e1/task-runs/r1/eval",
            "/flows/export/by-ids",
            "/flows/source/replace/preview",
            "/executions/latest",
        ] {
            assert!(allowed("POST", &format!("{P}{path}")), "POST {path}");
        }
    }

    #[test]
    fn blocked_writes_are_refused() {
        for (method, path) in [
            ("POST", "/flows"),
            ("POST", "/flows/import"),
            ("POST", "/flows/source/replace"),
            ("POST", "/flows/source/replace/line"),
            ("POST", "/flows/enable/by-ids"),
            ("POST", "/flows/delete/by-query"),
            ("PUT", "/flows/f1"),
            ("DELETE", "/flows/f1"),
            ("POST", "/flows/f1/restore"),
            ("DELETE", "/flows/f1/permanent"),
            ("POST", "/flows/f1/publish"),
            ("DELETE", "/flows/f1/revisions"),
            ("POST", "/flows/f1/executions"),
            ("POST", "/flows/f1/triggers/t1/backfill"),
            ("DELETE", "/executions/e1"),
            ("DELETE", "/executions/e1/logs"),
            ("POST", "/executions/e1/pause"),
            ("POST", "/executions/e1/resume"),
            ("POST", "/executions/e1/replay"),
            ("POST", "/executions/e1/restart"),
            ("POST", "/executions/e1/force-run"),
            ("POST", "/executions/e1/status"),
            ("POST", "/executions/e1/labels"),
            ("POST", "/executions/e1/task-runs/r1/state"),
            ("POST", "/executions/pause/by-ids"),
            ("POST", "/executions/change-status/by-query"),
            ("DELETE", "/executions/by-ids"),
            ("POST", "/executions/labels/by-query"),
            ("POST", "/namespaces/ns/files"),
            ("PUT", "/namespaces/ns/files"),
            ("DELETE", "/namespaces/ns/files"),
            ("POST", "/namespaces/ns/files/directory"),
            ("DELETE", "/namespaces/ns/kv"),
            ("PUT", "/namespaces/ns/kv/inheritance"),
            ("DELETE", "/namespaces/ns/kv/inheritance"),
            ("PUT", "/namespaces/ns/kv/key"),
            ("DELETE", "/namespaces/ns/kv/key"),
        ] {
            assert!(
                !allowed(method, &format!("{P}{path}")),
                "{method} {path} must be refused"
            );
        }
    }
}
