//! The management router, driven over real HTTP against a real `CedarPdp` --
//! following `crates/egret-dataapi/tests/endpoints_routes.rs`'s convention of
//! never mocking the decision point for an authorization-shaped test.
//! DB-gated; self-skips ONLY when `EGRET_ALLOW_DB_SKIP` is set.
//!
//! Run with:
//!   export DATABASE_URL=postgres://egret:egret@localhost:5432/egret_test
//!   cargo test -p egret-workflow --test routes

mod common;

use axum::http::StatusCode;
use uuid::Uuid;

/// A flow with no external references at all -- `core.log` (`registry.rs`
/// lists it with `references: &[]`) -- so a publish test never has to stand
/// up a real `WorkflowRefPort` answer. `ns` is a parameter so several tests
/// in this file can each mint a flow with a fresh, non-colliding namespace
/// (`UNIQUE (workspace_id, namespace, flow_id)`).
fn minimal_flow(ns: &str) -> String {
    format!("id: f\nnamespace: {ns}\ntasks:\n  - id: t\n    type: core.log\n")
}

/// The gate W0 registered must actually bite now that routes exist. Before this
/// task the rule was inert because nothing matched it; a route landing before its
/// rule is what fails OPEN.
#[tokio::test]
async fn the_workflows_entitlement_gates_these_routes() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::disable_feature(&db, ws, "workflows").await;

    let app = common::app(&db).await;
    let res = common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await;
    assert_eq!(
        res.status(),
        403,
        "a disabled module must not serve its routes"
    );
}

/// Control for the test above: with the module ON and the caller granted
/// `workflow:read`, the identical request succeeds. Without this, the gate
/// test alone could not tell "the gate correctly refused" from "this route
/// 403s for some unrelated reason" (e.g. a routing typo).
#[tokio::test]
async fn a_workflow_reader_reaches_the_list_route_while_the_module_is_on() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;

    let app = common::app(&db).await;
    let res = common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await;
    assert_eq!(res.status(), 200, "workflows is on and the caller can read");
}

/// `workflow:read` cannot author -- egret's permissions are flat, so `:read`
/// implies none of `:manage`.
#[tokio::test]
async fn read_permission_cannot_create_a_flow() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("a.reader") }),
    )
    .await;
    assert_eq!(res.status(), 403);
}

/// Create returns 201 with the validation report inline -- Task 7 brief,
/// Step 1's first requirement.
#[tokio::test]
async fn create_returns_201_with_the_validation_report() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("a.create") }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let body = common::json(res).await;
    assert_eq!(body["namespace"], "a.create");
    assert_eq!(body["flow_id"], "f");
    assert_eq!(body["state"], "draft");
    assert!(body["live_version_id"].is_null());
    // The validation report is PRESENT and empty -- `core.log` with no
    // references and a well-formed namespace has nothing to say.
    assert_eq!(
        body["validation"]["errors"],
        serde_json::json!([]),
        "{body}"
    );
    assert_eq!(
        body["validation"]["warnings"],
        serde_json::json!([]),
        "{body}"
    );
}

/// A syntactically broken YAML cannot even be stored (namespace/flow_id are
/// derived from a successful parse), so create refuses it -- 400, not a
/// silently-created row with garbage identity columns.
#[tokio::test]
async fn create_refuses_yaml_that_does_not_parse() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": "id: [this is not valid yaml" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

/// `POST .../validate` checks the REQUEST BODY, not the stored draft, and
/// never persists -- spec §10's whole reason for the route: the editor calls
/// it on every keystroke-pause and must not require a saved draft. This test
/// sends a source that DIFFERS from the stored one and confirms (a) the
/// report reflects the body, and (b) the stored draft is untouched.
#[tokio::test]
async fn validate_checks_the_unsaved_body_and_never_persists() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.validate") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    // An UNSAVED edit that introduces a semantic error: `namespace` no
    // longer matches `is_valid_namespace`'s pattern.
    let broken_unsaved = "id: f\nnamespace: BAD NAMESPACE\ntasks:\n  - id: t\n    type: core.log\n";
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/validate"),
        user,
        serde_json::json!({ "source": broken_unsaved }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "a validation finding is content, not a 4xx"
    );
    let report = common::json(res).await;
    assert!(
        !report["errors"].as_array().unwrap().is_empty(),
        "the bad namespace in the BODY must be reported: {report}"
    );

    // The STORED draft must be exactly what create wrote -- validate must
    // not have saved the broken source over it.
    let still =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    assert_eq!(
        still["namespace"], "a.validate",
        "validate must not persist: {still}"
    );
    assert_eq!(
        still["validation"]["errors"],
        serde_json::json!([]),
        "the STORED draft is still clean: {still}"
    );
}

/// Publish resolves references, freezes a version, and returns it.
#[tokio::test]
async fn publish_returns_the_version() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.publish") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/publish"),
        user,
        serde_json::json!({ "note": "first" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let version = common::json(res).await;
    assert_eq!(version["version"], 1);
    assert_eq!(version["note"], "first");
    assert_eq!(version["flow_id"], id);

    // The draft itself is now live and points at this version.
    let after =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    assert_eq!(after["state"], "live");
    assert_eq!(after["live_version_id"], version["id"]);

    // And it shows up in the version list/get routes.
    let versions = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows/{id}/versions"),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(versions.as_array().unwrap().len(), 1);
    let one = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows/{id}/versions/1"),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(one["id"], version["id"]);
}

/// A flow in another workspace returns 404, never 403 or a foreign body --
/// absence and denial must be indistinguishable from outside. Covers
/// `GET`, `PUT`, `DELETE`, `/validate`, `/publish`, `/versions`, and
/// `/versions/{v}` -- one flow, one foreign caller, every route that takes
/// `{id}`.
#[tokio::test]
async fn a_flow_in_another_workspace_is_404_from_every_id_scoped_route() {
    let Some(db) = common::db().await else { return };
    let (owner_ws, owner) = common::seed_workspace(&db).await;
    common::grant(&db, owner_ws, owner, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other_user) = common::seed_workspace(&db).await;
    common::grant(
        &db,
        other_ws,
        other_user,
        &["workflow:read", "workflow:manage"],
    )
    .await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{owner_ws}/workflows/flows"),
            owner,
            serde_json::json!({ "source": minimal_flow("a.foreign") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    let cases: Vec<(&str, &str, Option<serde_json::Value>)> = vec![
        ("GET", "", None),
        (
            "PUT",
            "",
            Some(serde_json::json!({ "source": minimal_flow("a.foreign") })),
        ),
        ("DELETE", "", None),
        (
            "POST",
            "/validate",
            Some(serde_json::json!({ "source": minimal_flow("a.foreign") })),
        ),
        ("POST", "/publish", Some(serde_json::json!({}))),
        ("GET", "/versions", None),
        ("GET", "/versions/1", None),
    ];
    for (method, suffix, body) in cases {
        let path = format!("/api/ws/{other_ws}/workflows/flows/{id}{suffix}");
        let res = match (method, body) {
            ("GET", _) => common::get(&app, &path, other_user).await,
            ("DELETE", _) => common::delete(&app, &path, other_user).await,
            ("PUT", Some(b)) => common::put(&app, &path, other_user, b).await,
            ("POST", Some(b)) => common::post(&app, &path, other_user, b).await,
            _ => unreachable!(),
        };
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{method} {path} must be 404, got {}",
            res.status()
        );
    }
}

/// `PUT` replaces the draft (source, and its derived namespace/flow_id/plan),
/// and `folder_id` is set to exactly what is sent.
#[tokio::test]
async fn update_replaces_the_draft() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.before") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": minimal_flow("a.after"), "folder_id": null }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let updated = common::json(res).await;
    assert_eq!(updated["namespace"], "a.after");
}

/// **An `AllowFailure` block `retry:` validates CLEAN** (package 9b, 2026-11-25
/// lifted `unsupported_allow_failure_retry`): a `PUT` of a flow holding an
/// `AllowFailure` with a `retry:` on the block answers 200, stores the draft, and
/// its report carries NO `unsupported_allow_failure_retry` finding. The control
/// in the same test -- an `AllowFailure` with no tasks -- is still refused
/// (`allow_failure_tasks_required`), so this proves the validator still rejects
/// something, not that it stopped validating.
#[tokio::test]
async fn a_draft_with_an_allow_failure_block_retry_now_validates_clean() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.allowfailure") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    let source = "id: f\nnamespace: a.allowfailure\ntasks:\n  - id: risky\n    \
                  type: io.kestra.plugin.core.flow.AllowFailure\n    retry:\n      \
                  type: constant\n      interval: PT1S\n      maxAttempts: 3\n    tasks:\n      \
                  - id: t\n        type: core.log\n        message: hi\n";
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": source, "folder_id": null }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "a draft saves whatever its report says"
    );
    let updated = common::json(res).await;
    let errors = updated["validation"]["errors"].as_array().unwrap();
    assert!(
        !errors
            .iter()
            .any(|e| e["code"] == "unsupported_allow_failure_retry"),
        "the block `retry:` is accepted now; no refusal may remain: {errors:?}"
    );
    assert_eq!(updated["source"], source, "and the draft is the one sent");

    // Control: a genuinely-invalid flow is still refused, so this test proves the
    // validator rejects something. An `AllowFailure` with no tasks draws
    // `allow_failure_tasks_required` at the block's `tasks` path.
    let bad = "id: f\nnamespace: a.allowfailure\ntasks:\n  - id: empty\n    \
               type: io.kestra.plugin.core.flow.AllowFailure\n    retry:\n      \
               type: constant\n      interval: PT1S\n      maxAttempts: 3\n";
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": bad, "folder_id": null }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "a draft saves whatever its report says"
    );
    let updated = common::json(res).await;
    let errors = updated["validation"]["errors"].as_array().unwrap();
    assert!(
        errors.iter().any(
            |e| e["code"] == "allow_failure_tasks_required" && e["path"] == "tasks.empty.tasks"
        ),
        "the control must still be refused: {errors:?}"
    );
}

/// Delete soft-deletes: `FlowRepo::get` (and therefore `GET /flows/{id}`)
/// does not filter on `deleted_at`, matching `EndpointStore::get`'s
/// identical choice in `egret-dataapi` -- a trashed row is still viewable,
/// only `GET /flows` (which DOES filter, via `ListFilter::trashed`
/// defaulting false) drops it. What DOES change is idempotency: `soft_delete`
/// only updates a row where `deleted_at IS NULL`, so deleting an
/// already-trashed flow is refused the same way deleting one that never
/// existed is -- `repo.rs`'s own doc comment on `soft_delete` states this.
#[tokio::test]
async fn delete_soft_deletes_drops_it_from_the_list_but_not_from_a_direct_get() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.delete") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    let res = common::delete(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(res.status(), StatusCode::OK);

    // Still directly gettable.
    let after = common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(after.status(), StatusCode::OK);

    // But gone from the (untrashed) list.
    let list =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await).await;
    assert!(
        list.as_array().unwrap().is_empty(),
        "a trashed flow must not appear in the default list: {list}"
    );

    // A second delete is refused, the same way deleting one that never
    // existed is -- idempotent-in-effect, never silently a no-op.
    let again = common::delete(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
}

// ---------- Whole-branch review, CRITICAL finding 1: `folder_id` scoping ----------
//
// Measured live by the reviewer against the pre-fix branch:
//   create with a FOREIGN folder_id      -> 201 Created, folder_id stored
//   create with a NONEXISTENT folder_id  -> 500
// So a `workflow:manage` holder in workspace A could file a flow into
// workspace B's folder, and 201-vs-500 was a free existence oracle for
// folder ids in every other workspace. The folder used was
// `entity_type = 'chart'` -- the polymorphic-type half was unchecked too.
// All four cases below must now be a single, indistinguishable 404.

#[tokio::test]
async fn create_refuses_a_foreign_folder_id() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other_user) = common::seed_workspace(&db).await;
    let foreign_folder = common::create_folder(&db, other_ws, other_user, "flow").await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.foreign"), "folder_id": foreign_folder }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "a folder in ANOTHER workspace must be refused, not silently accepted"
    );
}

#[tokio::test]
async fn create_refuses_a_nonexistent_folder_id() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.nowhere"), "folder_id": Uuid::new_v4() }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "a folder id that exists nowhere must be a 404, not a 500 quoting a constraint name"
    );
}

/// A foreign folder and a nonexistent one must be INDISTINGUISHABLE, or the
/// distinction itself becomes the oracle -- both bodies, not just both
/// statuses.
#[tokio::test]
async fn a_foreign_folder_and_a_nonexistent_one_answer_identically() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other_user) = common::seed_workspace(&db).await;
    let foreign_folder = common::create_folder(&db, other_ws, other_user, "flow").await;

    let app = common::app(&db).await;
    let foreign = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.a"), "folder_id": foreign_folder }),
    )
    .await;
    let nonexistent = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.b"), "folder_id": Uuid::new_v4() }),
    )
    .await;
    assert_eq!(foreign.status(), nonexistent.status());
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    let (foreign_body, nonexistent_body) =
        (common::json(foreign).await, common::json(nonexistent).await);
    assert_eq!(
        foreign_body, nonexistent_body,
        "a distinguishable answer would let a caller probe which folder ids exist elsewhere"
    );
}

/// The polymorphic-type half: a folder in the CALLER's own workspace, but of
/// the wrong `entity_type` (a chart folder, not a flow one), must refuse the
/// same way -- to a flow author, a folder that cannot hold flows is a folder
/// that does not exist.
#[tokio::test]
async fn create_refuses_a_folder_of_the_wrong_entity_type() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let chart_folder = common::create_folder(&db, ws, user, "chart").await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.wrongtype"), "folder_id": chart_folder }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "a same-workspace CHART folder must not silently hold a flow"
    );
}

/// The positive control: a real, same-workspace, `flow`-typed folder is
/// accepted and stored -- without this, the three refusals above could not
/// distinguish "the guard works" from "the guard rejects everything".
#[tokio::test]
async fn create_accepts_a_legitimate_folder() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let folder = common::create_folder(&db, ws, user, "flow").await;

    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.ok"), "folder_id": folder }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::CREATED,
        "{}",
        common::json(res).await
    );
}

/// `update` repoints a flow's folder just as `create` sets one -- the
/// identical hazard, one route over.
#[tokio::test]
async fn update_refuses_a_foreign_folder_id() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other_user) = common::seed_workspace(&db).await;
    let foreign_folder = common::create_folder(&db, other_ws, other_user, "flow").await;

    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("folder.update") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();

    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.update"), "folder_id": foreign_folder }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

async fn deny_flow_folder(db: &egret_metastore::Db, user: egret_core::UserId, folder: Uuid) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            effect, granted_by) \
         SELECT 'user', $1, r.id, 'object', 'folder', $2, 'deny', $1 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(user.0)
    .bind(folder)
    .execute(&db.pool)
    .await
    .expect("seed flow folder deny");
}

#[tokio::test]
async fn a_blocked_user_cannot_create_or_move_a_flow_into_the_blocked_folder() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let folder = common::create_folder(&db, ws, user, "flow").await;
    deny_flow_folder(&db, user, folder).await;
    let app = common::app(&db).await;

    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.blocked"), "folder_id": folder }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "a blocked user cannot create a flow in the blocked folder"
    );
    let refusal = common::json(res).await;
    assert_eq!(refusal["code"], "folder_write_required", "{refusal}");
    assert_eq!(refusal["error"], "You need write access to this folder.");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE folder_id = $1")
        .bind(folder)
        .fetch_one(&db.pool)
        .await
        .expect("count flows");
    assert_eq!(count, 0);

    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("folder.moveblocked"), "folder_id": null }),
        )
        .await,
    )
    .await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": minimal_flow("folder.moveblocked"), "folder_id": folder }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::FORBIDDEN,
        "a blocked user cannot move a flow into the blocked folder"
    );
    let refusal = common::json(res).await;
    assert_eq!(refusal["code"], "folder_write_required", "{refusal}");
    assert_eq!(refusal["error"], "You need write access to this folder.");
    let folder_id: Option<Uuid> =
        sqlx::query_scalar("SELECT folder_id FROM workflow.flows WHERE id = $1")
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .expect("read flow folder");
    assert_eq!(folder_id, None);
}

// ---------- `list()`'s filters (Task 5 flagged these as untested) ----------

/// Folder, namespace, and state filters each narrow the list, and a filter
/// can never be used to reach another workspace's flows -- the cross-
/// workspace half of this test is the one Task 7's brief calls out
/// specifically ("confirm a filter cannot be used to reach another
/// workspace's flows").
#[tokio::test]
async fn list_filters_narrow_within_the_workspace_and_never_leak_across_it() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other_user) = common::seed_workspace(&db).await;
    common::grant(
        &db,
        other_ws,
        other_user,
        &["workflow:read", "workflow:manage"],
    )
    .await;

    let app = common::app(&db).await;

    // Two flows in `ws`, two different namespaces.
    let a = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("filters.a") }),
        )
        .await,
    )
    .await;
    let _b = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("filters.b") }),
        )
        .await,
    )
    .await;
    // One flow in `other_ws`, SAME namespace as `a` -- so a namespace filter
    // that leaked across workspaces would return it too.
    let _foreign = common::json(
        common::post(
            &app,
            &format!("/api/ws/{other_ws}/workflows/flows"),
            other_user,
            serde_json::json!({ "source": minimal_flow("filters.a") }),
        )
        .await,
    )
    .await;

    // Unfiltered: both of `ws`'s own flows, never the foreign one.
    let all =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await).await;
    assert_eq!(all.as_array().unwrap().len(), 2, "{all}");

    // `namespace` filter narrows to exactly the matching one, and does NOT
    // pick up the foreign workspace's flow of the identical namespace.
    let by_ns = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?namespace=filters.a"),
            user,
        )
        .await,
    )
    .await;
    let by_ns = by_ns.as_array().unwrap();
    assert_eq!(by_ns.len(), 1, "{by_ns:?}");
    assert_eq!(by_ns[0]["id"], a["id"]);

    // `state` filter: both flows are still drafts.
    let by_state = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?state=draft"),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(by_state.as_array().unwrap().len(), 2);
    let by_wrong_state = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?state=live"),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(by_wrong_state.as_array().unwrap().len(), 0);

    // `folder_id` filter: neither flow has one, so a random folder id
    // narrows to nothing, and an absent filter (already covered by `all`
    // above) does not exclude either.
    let by_folder = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?folder_id={}", Uuid::new_v4()),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(by_folder.as_array().unwrap().len(), 0);

    // The workspace's own list, from the OTHER workspace's caller, sees only
    // its own single flow -- the direct cross-workspace check, independent
    // of any filter.
    let foreign_list = common::json(
        common::get(
            &app,
            &format!("/api/ws/{other_ws}/workflows/flows"),
            other_user,
        )
        .await,
    )
    .await;
    assert_eq!(foreign_list.as_array().unwrap().len(), 1);
}

// ---------- W13b Task 2: a flow trigger's `window`, refused at save ----------

/// A flow listening on two flows of its own namespace, with `window_yaml`
/// (already indented for the trigger's mapping) appended to its trigger.
fn flow_with_window(ns: &str, window_yaml: &str) -> String {
    format!(
        "id: f\nnamespace: {ns}\ntasks:\n  - id: t\n    type: core.log\n\
         triggers:\n  - id: listen\n    type: io.kestra.plugin.core.trigger.Flow\n\
         \x20   dependsOn:\n\
         \x20     - namespace: {ns}\n        flowId: p1\n\
         \x20     - namespace: {ns}\n        flowId: p2\n\
         {window_yaml}"
    )
}

/// `fireOnce`, which the artifact refuses with 422 `Unrecognized field
/// "fireOnce" (class io.kestra.core.models.triggers.Window)`, cannot be stored
/// at all -- not by create and not by update -- because `models::Window`
/// denies unknown fields. A draft that is never stored never reaches
/// `scheduler::sync`, so no listener row can carry it either.
#[tokio::test]
async fn a_window_with_fire_once_cannot_be_saved() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;

    let fire_once = flow_with_window(
        "w13b.fireonce",
        "    window:\n      every: PT1H\n      fireOnce: true\n",
    );
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": fire_once }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = common::body_text(res).await;
    assert!(
        body.contains("fireOnce"),
        "the refusal names the field: {body}"
    );
    let listed =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await).await;
    assert!(
        !listed.to_string().contains("w13b.fireonce"),
        "a refused create stores nothing: {listed}"
    );

    // Control, and the update arm: the same flow without `fireOnce` is
    // created; updating it to carry `fireOnce` is refused and leaves the
    // stored source as it was.
    let good = flow_with_window("w13b.fireonce", "    window:\n      every: PT1H\n");
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": good }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let id = common::json(res).await["id"].as_str().unwrap().to_string();
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": fire_once }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let stored =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    assert_eq!(
        stored["source"],
        good.as_str(),
        "the refused update wrote nothing"
    );
}

/// A window shape egret does not implement -- here the artifact's own
/// measured 422, `every` + `lookback` -- is reported by the draft's
/// validation and blocks publish, so no live version can carry it.
#[tokio::test]
async fn a_window_egret_does_not_implement_cannot_be_published() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;

    let mixed = flow_with_window(
        "w13b.mixed",
        "    window:\n      every: PT1H\n      lookback: PT2M\n",
    );
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": mixed }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let errors = created["validation"]["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e["code"] == "window_conflicting_fields"
                && e["path"] == "triggers.listen.window.every"),
        "the draft reports the conflict: {created}"
    );

    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/publish"),
        user,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = common::body_text(res).await;
    assert!(
        body.contains("Window of type `SLIDING_WINDOW` cannot have an every duration."),
        "publish is refused for the window: {body}"
    );
    let after =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    assert!(
        after["live_version_id"].is_null(),
        "nothing went live: {after}"
    );
}

// ---------- W7a Task 1: the flow schema, id-less validation, if_updated_at ----------

async fn body_bytes(res: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(res.into_body(), 64 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec()
}

fn header(res: &axum::response::Response, name: &str) -> String {
    res.headers()
        .get(name)
        .unwrap_or_else(|| panic!("no {name} header"))
        .to_str()
        .unwrap()
        .to_string()
}

async fn flow_count(db: &egret_metastore::Db, ws: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM workflow.flows WHERE workspace_id = $1")
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

/// A reader gets the schema with a strong `ETag` that is the same on a
/// second call, `Cache-Control: private, no-cache`, and a 304 when it sends
/// the tag back.
#[tokio::test]
async fn the_schema_route_serves_a_reader_with_a_stable_etag_and_answers_304() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let app = common::app(&db).await;
    let path = format!("/api/ws/{ws}/workflows/schema");

    let first = common::get(&app, &path, user).await;
    assert_eq!(first.status(), StatusCode::OK);
    let etag = header(&first, "etag");
    assert!(
        etag.starts_with("\"sha256-") && etag.ends_with('"'),
        "{etag}"
    );
    assert_eq!(header(&first, "cache-control"), "private, no-cache");
    let schema: serde_json::Value = serde_json::from_slice(&body_bytes(first).await).unwrap();
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );

    let second = common::get(&app, &path, user).await;
    assert_eq!(
        header(&second, "etag"),
        etag,
        "the same workspace, the same tag"
    );

    let res = common::send_with(
        &app,
        "GET",
        &path,
        user,
        &[("If-None-Match", etag.as_bytes())],
        axum::body::Body::empty(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(header(&res, "etag"), etag);
    assert!(body_bytes(res).await.is_empty(), "a 304 has no body");
}

/// The schema follows the workspace's features, so two workspaces that
/// differ in `workflow_containers` get different documents and tags.
#[tokio::test]
async fn the_schema_etag_differs_between_workspaces_with_different_features() {
    let Some(db) = common::db().await else { return };
    let (plain, user_a) = common::seed_workspace(&db).await;
    let (with_containers, user_b) = common::seed_workspace(&db).await;
    common::grant(&db, plain, user_a, &["workflow:read"]).await;
    common::grant(&db, with_containers, user_b, &["workflow:read"]).await;
    common::enable_feature(&db, with_containers, "workflow_containers").await;
    // A deployment that can run a script task at all: a runner, and an
    // `allowed-images` entry for it (publish refuses scripts without both).
    let app =
        common::app_with_scripts(&db, egret_workflow::spec::schema::permissive_deployment()).await;

    let a = common::get(&app, &format!("/api/ws/{plain}/workflows/schema"), user_a).await;
    let b = common::get(
        &app,
        &format!("/api/ws/{with_containers}/workflows/schema"),
        user_b,
    )
    .await;
    assert_eq!((a.status(), b.status()), (StatusCode::OK, StatusCode::OK));
    assert_ne!(header(&a, "etag"), header(&b, "etag"));
    let a: serde_json::Value = serde_json::from_slice(&body_bytes(a).await).unwrap();
    let b: serde_json::Value = serde_json::from_slice(&body_bytes(b).await).unwrap();
    let shell = "io.kestra.plugin.scripts.shell.Commands";
    assert!(
        a["$defs"].get(shell).is_none(),
        "containers off: no script type"
    );
    assert!(
        b["$defs"].get(shell).is_some(),
        "containers on: script types"
    );
}

/// The schema needs `workflow:read`, and nothing else does it.
#[tokio::test]
async fn the_schema_route_requires_workflow_read() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    let app = common::app(&db).await;
    let res = common::get(&app, &format!("/api/ws/{ws}/workflows/schema"), user).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

/// `POST /flows/validate` answers, for the same source, exactly what the
/// by-id route answers, and writes nothing.
#[tokio::test]
async fn validate_without_an_id_answers_the_by_id_report_and_writes_nothing() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.idless") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let before = flow_count(&db, ws).await;

    // Errors AND warnings, so both halves of the report are compared. The
    // warning is a flow-level `quotas:` (`not_yet_enforced`): a stable choice
    // here since quotas is Kestra-Enterprise-only and egret never enforces it
    // (roadmap §3.3). (Flow `concurrency:` no longer warns: 8b enforces all
    // three behaviors. The typo'd type supplies the error half.)
    let source = "id: f\nnamespace: BAD NAMESPACE\nquotas:\n  - {}\ntasks:\n  - id: t\n    type: egret.sqll\n";
    let by_id = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/validate"),
        user,
        serde_json::json!({ "source": source }),
    )
    .await;
    let idless = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/validate"),
        user,
        serde_json::json!({ "source": source }),
    )
    .await;
    assert_eq!(
        (by_id.status(), idless.status()),
        (StatusCode::OK, StatusCode::OK)
    );
    let (by_id, idless) = (common::json(by_id).await, common::json(idless).await);
    assert_eq!(idless, by_id);
    assert!(!idless["errors"].as_array().unwrap().is_empty(), "{idless}");
    assert!(
        !idless["warnings"].as_array().unwrap().is_empty(),
        "{idless}"
    );

    assert_eq!(flow_count(&db, ws).await, before, "validate wrote a row");
}

/// Both validate routes carry the save-time key census (package #1): an
/// unknown key is an `unknown_property` ERROR, a key Kestra accepts and egret
/// ignores a `not_honoured` WARNING that names the package which lifts it.
#[tokio::test]
async fn the_validate_routes_report_the_key_census() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.census") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let source = "id: f\nnamespace: a.b\ntasks:\n  - id: t\n    type: core.log\n    message: hi\n    mesage: typo\n    version: '1'\n";
    for url in [
        format!("/api/ws/{ws}/workflows/flows/{id}/validate"),
        format!("/api/ws/{ws}/workflows/flows/validate"),
    ] {
        let report = common::json(
            common::post(&app, &url, user, serde_json::json!({ "source": source })).await,
        )
        .await;
        let has = |list: &str, code: &str, path: &str| {
            report[list]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == code && f["path"] == path)
        };
        assert!(
            has("errors", "unknown_property", "tasks.t.mesage"),
            "{url}: {report}"
        );
        assert!(
            has("warnings", "not_honoured", "tasks.t.version"),
            "{url}: {report}"
        );
        assert!(
            report["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["message"]
                    .as_str()
                    .unwrap()
                    .contains("roadmap package #13 lifts it")),
            "{url}: {report}"
        );
    }
}

/// A draft's DTO carries the flow-level key census too: an unknown top-level
/// key is an `unknown_property` ERROR in `validation.errors` (package #1).
#[tokio::test]
async fn a_draft_with_an_unknown_flow_key_shows_it_in_validation_errors() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let source = format!("{}labelz:\n  a: b\n", minimal_flow("a.labelz"));
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": source }),
        )
        .await,
    )
    .await;
    let errors = created["validation"]["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e["code"] == "unknown_property" && e["path"] == "labelz"),
        "{created}"
    );
}

/// A source that does not parse is a 400 whose message carries the line and
/// column, as on the by-id route.
#[tokio::test]
async fn validate_without_an_id_refuses_unparsable_yaml_with_its_position() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/validate"),
        user,
        serde_json::json!({ "source": "id: f\nnamespace: a.b\ntasks: [\n" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let body = common::json(res).await;
    let msg = body["error"].as_str().unwrap();
    assert!(msg.contains("line") && msg.contains("column"), "{msg}");
}

/// Validating is an authoring action: `workflow:read` alone is refused.
#[tokio::test]
async fn validate_without_an_id_requires_workflow_manage() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let app = common::app(&db).await;
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/validate"),
        user,
        serde_json::json!({ "source": minimal_flow("a.ro") }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

/// Create a flow and answer `(id, updated_at as the server sent it)`.
async fn created_flow(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    ns: &str,
) -> (String, String) {
    let created = common::json(
        common::post(
            app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow(ns) }),
        )
        .await,
    )
    .await;
    (
        created["id"].as_str().unwrap().to_string(),
        created["updated_at"].as_str().unwrap().to_string(),
    )
}

/// `if_updated_at` equal to the row's: the save goes through.
#[tokio::test]
async fn update_with_a_matching_if_updated_at_saves() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (id, at) = created_flow(&app, ws, user, "a.match").await;

    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": minimal_flow("a.match2"), "folder_id": null, "if_updated_at": at }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = common::json(res).await;
    assert_eq!(body["namespace"], "a.match2");
    assert_ne!(
        body["updated_at"].as_str().unwrap(),
        at,
        "the save moves it"
    );
}

/// A stale `if_updated_at`: 409 with the spec's sentence, and the row is
/// what the other save left.
#[tokio::test]
async fn update_with_a_stale_if_updated_at_is_refused_and_writes_nothing() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (id, opened_at) = created_flow(&app, ws, user, "a.stale").await;
    let path = format!("/api/ws/{ws}/workflows/flows/{id}");

    // Someone else saves first, unconditionally.
    let other = common::put(
        &app,
        &path,
        user,
        serde_json::json!({ "source": minimal_flow("a.other"), "folder_id": null }),
    )
    .await;
    assert_eq!(other.status(), StatusCode::OK);
    let other = common::json(other).await;

    let res = common::put(
        &app,
        &path,
        user,
        serde_json::json!({ "source": minimal_flow("a.mine"), "folder_id": null, "if_updated_at": opened_at }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let refusal = common::json(res).await;
    let msg = refusal["error"].as_str().unwrap().to_string();
    assert!(
        msg.contains("the draft was changed since you opened it"),
        "{msg}"
    );
    // The client branches on the code, never on the sentence.
    assert_eq!(refusal["code"], "draft_changed", "{refusal}");

    let row = common::json(common::get(&app, &path, user).await).await;
    assert_eq!(
        row["namespace"], "a.other",
        "the refused save wrote nothing"
    );
    assert_eq!(row["source"], other["source"]);
    assert_eq!(row["updated_at"], other["updated_at"]);
}

/// A precondition on a flow that does not exist is still a 404, not a 409.
#[tokio::test]
async fn update_with_if_updated_at_on_a_missing_flow_is_404() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{}", Uuid::new_v4()),
        user,
        serde_json::json!({ "source": minimal_flow("a.none"), "folder_id": null, "if_updated_at": "2026-10-10T00:00:00Z" }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

/// A precondition on ANOTHER workspace's flow is a 404, never a 409: the
/// 409/404 split would otherwise tell a caller that a flow with that id
/// exists in a workspace they cannot see. Both a stale `if_updated_at` and
/// the flow's exact current one are refused the same way, and neither
/// writes. (W7a final review, M3.)
#[tokio::test]
async fn update_with_if_updated_at_on_another_workspaces_flow_is_404() {
    let Some(db) = common::db().await else { return };
    let (owner_ws, owner) = common::seed_workspace(&db).await;
    common::grant(&db, owner_ws, owner, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other_user) = common::seed_workspace(&db).await;
    common::grant(
        &db,
        other_ws,
        other_user,
        &["workflow:read", "workflow:manage"],
    )
    .await;
    let app = common::app(&db).await;
    let (id, current) = created_flow(&app, owner_ws, owner, "a.theirs").await;
    let owner_path = format!("/api/ws/{owner_ws}/workflows/flows/{id}");
    let foreign_path = format!("/api/ws/{other_ws}/workflows/flows/{id}");

    for if_updated_at in [current.as_str(), "2000-01-01T00:00:00Z"] {
        let res = common::put(
            &app,
            &foreign_path,
            other_user,
            serde_json::json!({ "source": minimal_flow("a.mine"), "folder_id": null, "if_updated_at": if_updated_at }),
        )
        .await;
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "if_updated_at = {if_updated_at}"
        );
        let body = common::json(res).await;
        assert_ne!(body["code"], "draft_changed", "{body}");
    }

    let row = common::json(common::get(&app, &owner_path, owner).await).await;
    assert_eq!(
        row["namespace"], "a.theirs",
        "the refused saves wrote nothing"
    );
    assert_eq!(row["updated_at"].as_str(), Some(current.as_str()));
}

/// Without `if_updated_at` a save is unconditional, as before W7a: an old
/// draft is overwritten.
#[tokio::test]
async fn update_without_if_updated_at_behaves_as_before() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (id, _) = created_flow(&app, ws, user, "a.absent").await;
    let path = format!("/api/ws/{ws}/workflows/flows/{id}");
    for ns in ["a.absent1", "a.absent2"] {
        let res = common::put(
            &app,
            &path,
            user,
            serde_json::json!({ "source": minimal_flow(ns), "folder_id": null }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let row = common::json(common::get(&app, &path, user).await).await;
    assert_eq!(row["namespace"], "a.absent2");
}

/// Two saves with the same `if_updated_at`: exactly one wins, every time.
///
/// Deterministic, after `tests/runtime.rs`'s
/// `a_save_that_meets_a_claimed_trigger_waits_and_keeps_the_advance`: a third
/// connection holds the flow's row lock, both saves are started and observed
/// **blocked on that lock** in `pg_stat_activity` (never inferred from
/// timing), and only then is the lock released. Both saves have done every
/// read they will do before the release, so an implementation that reads
/// `updated_at` and then writes passes both; the comparison inside the
/// `UPDATE` re-evaluates after the winner commits and refuses the loser.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_concurrent_saves_with_the_same_if_updated_at_one_wins() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = std::sync::Arc::new(common::app(&db).await);
    let (id, at) = created_flow(&app, ws, user, "a.race").await;
    let path = format!("/api/ws/{ws}/workflows/flows/{id}");

    let mut holder = db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM workflow.flows WHERE id = $1 FOR UPDATE")
        .bind(Uuid::parse_str(&id).unwrap())
        .execute(&mut *holder)
        .await
        .unwrap();
    // The save's statement starts `WITH r AS (UPDATE workflow.flows SET ...`
    // since W7a's creator-name join (spec §7.4), hence the leading `%`. This
    // probe's own text matches too, but it is never waiting on a lock.
    let blocked_saves = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND query LIKE '%UPDATE workflow.flows SET%'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };

    let mut handles = Vec::new();
    for (n, ns) in ["a.race1", "a.race2"].into_iter().enumerate() {
        let (app, path, at) = (app.clone(), path.clone(), at.clone());
        handles.push(tokio::spawn(async move {
            common::put(
                &app,
                &path,
                user,
                serde_json::json!({ "source": minimal_flow(ns), "folder_id": null, "if_updated_at": at }),
            )
            .await
            .status()
        }));
        // Wait for THIS save to be blocked before starting the next one.
        let start = std::time::Instant::now();
        while blocked_saves().await < (n as i64) + 1 {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "save {n} never blocked on the held row lock"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    assert!(handles.iter().all(|h| !h.is_finished()), "both saves wait");
    holder.commit().await.unwrap();

    let mut statuses = Vec::new();
    for h in handles {
        statuses.push(h.await.unwrap());
    }
    statuses.sort();
    assert_eq!(statuses, vec![StatusCode::OK, StatusCode::CONFLICT]);
}

// ---------------------------------------------------------------------------
// W7a spec §7.4: creator names, joined server-side.
// ---------------------------------------------------------------------------

/// Sets `user`'s profile name, so an assertion on it cannot be satisfied by
/// the seed's shared `'t'`.
async fn name_user(db: &egret_metastore::Db, user: egret_core::UserId, name: &str) {
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
        .bind(user.0)
        .bind(name)
        .execute(&db.pool)
        .await
        .expect("name user");
}

/// Every DTO that carries `created_by` carries its name too, from every route
/// that answers one: create, get, list, put, publish, versions, version.
#[tokio::test]
async fn every_flow_route_names_the_creator() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let name = format!("Ada {}", Uuid::new_v4().simple());
    name_user(&db, user, &name).await;

    let app = common::app(&db).await;
    let base = format!("/api/ws/{ws}/workflows/flows");
    let created = common::json(
        common::post(
            &app,
            &base,
            user,
            serde_json::json!({ "source": minimal_flow("a.named") }),
        )
        .await,
    )
    .await;
    assert_eq!(created["created_by_name"], name, "create: {created}");
    let id = created["id"].as_str().unwrap();

    let got = common::json(common::get(&app, &format!("{base}/{id}"), user).await).await;
    assert_eq!(got["created_by_name"], name, "get: {got}");

    let list = common::json(common::get(&app, &base, user).await).await;
    assert_eq!(list[0]["created_by_name"], name, "list: {list}");

    let put = common::json(
        common::put(
            &app,
            &format!("{base}/{id}"),
            user,
            serde_json::json!({ "source": minimal_flow("a.named2") }),
        )
        .await,
    )
    .await;
    assert_eq!(put["created_by_name"], name, "put: {put}");

    let published = common::json(
        common::post(
            &app,
            &format!("{base}/{id}/publish"),
            user,
            serde_json::json!({}),
        )
        .await,
    )
    .await;
    assert_eq!(published["created_by_name"], name, "publish: {published}");
    let versions =
        common::json(common::get(&app, &format!("{base}/{id}/versions"), user).await).await;
    assert_eq!(versions[0]["created_by_name"], name, "versions: {versions}");
    let one = common::json(common::get(&app, &format!("{base}/{id}/versions/1"), user).await).await;
    assert_eq!(one["created_by_name"], name, "version: {one}");
}

/// No profile name: the email stands in, as for dashboards.
#[tokio::test]
async fn a_creator_without_a_profile_name_is_named_by_email() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    name_user(&db, user, "").await;
    let email: String = sqlx::query_scalar("SELECT email::text FROM users WHERE id = $1")
        .bind(user.0)
        .fetch_one(&db.pool)
        .await
        .unwrap();

    let app = common::app(&db).await;
    let base = format!("/api/ws/{ws}/workflows/flows");
    common::post(
        &app,
        &base,
        user,
        serde_json::json!({ "source": minimal_flow("a.email") }),
    )
    .await;
    let list = common::json(common::get(&app, &base, user).await).await;
    assert_eq!(list[0]["created_by_name"], email, "{list}");
}

/// A row with no creator answers a null name -- and is still listed: the
/// join is a LEFT JOIN, so the row is not dropped.
#[tokio::test]
async fn a_flow_without_a_creator_has_a_null_name_and_is_still_listed() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let base = format!("/api/ws/{ws}/workflows/flows");
    let created = common::json(
        common::post(
            &app,
            &base,
            user,
            serde_json::json!({ "source": minimal_flow("a.nobody") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    sqlx::query("UPDATE workflow.flows SET created_by = NULL WHERE id = $1::uuid")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();

    let list = common::json(common::get(&app, &base, user).await).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert!(list[0]["created_by"].is_null());
    assert!(list[0]["created_by_name"].is_null(), "{list}");
    let got = common::json(common::get(&app, &format!("{base}/{id}"), user).await).await;
    assert!(got["created_by_name"].is_null(), "{got}");
}

/// The creator's account is deleted: the name goes with it (null), and the
/// flow and its version stay listed.
#[tokio::test]
async fn a_deleted_creator_leaves_a_null_name() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;

    let app = common::app(&db).await;
    let base = format!("/api/ws/{ws}/workflows/flows");
    let created = common::json(
        common::post(
            &app,
            &base,
            user,
            serde_json::json!({ "source": minimal_flow("a.gone") }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap();
    common::post(
        &app,
        &format!("{base}/{id}/publish"),
        user,
        serde_json::json!({}),
    )
    .await;

    // A second account owns the flow and its version, and is then deleted.
    // (The caller cannot be the one deleted: it must still be able to read.)
    let leaver: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status, password_hash) \
         VALUES ($1, 'Leaver', 'local', 'active', 'x') RETURNING id",
    )
    .bind(format!("leaver_{}@t.local", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE workflow.flows SET created_by = $2 WHERE id = $1::uuid")
        .bind(id)
        .bind(leaver)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE workflow.flow_versions SET created_by = $2 WHERE flow_id = $1::uuid")
        .bind(id)
        .bind(leaver)
        .execute(&db.pool)
        .await
        .unwrap();
    // Control: the name is there while the account exists.
    let before = common::json(common::get(&app, &base, user).await).await;
    assert_eq!(before[0]["created_by_name"], "Leaver", "{before}");

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(leaver)
        .execute(&db.pool)
        .await
        .unwrap();

    let list = common::json(common::get(&app, &base, user).await).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert!(list[0]["created_by_name"].is_null(), "{list}");
    let versions =
        common::json(common::get(&app, &format!("{base}/{id}/versions"), user).await).await;
    assert_eq!(versions.as_array().unwrap().len(), 1, "{versions}");
    assert!(versions[0]["created_by_name"].is_null(), "{versions}");
}

/// `can_manage` on `GET /flows/{id}` is the PDP's `workflow:manage` answer
/// (W7a Task 5): the editor opens read-only on `false`. A reader gets
/// `false`, and the control below, identical but for the grant, gets `true`.
#[tokio::test]
async fn get_flow_says_whether_the_caller_may_manage_it() {
    let Some(db) = common::db().await else { return };
    for (perms, expected) in [
        (&["workflow:read"][..], false),
        (&["workflow:read", "workflow:manage"][..], true),
    ] {
        let (ws, user) = common::seed_workspace(&db).await;
        common::grant(&db, ws, user, perms).await;
        // Built after the grant, as every other test in this file builds it.
        let app = common::app(&db).await;
        let id = common::seed_flow(&db, ws, user, &minimal_flow("a.can"), "draft").await;
        let res = common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
        assert_eq!(res.status(), StatusCode::OK, "{perms:?}");
        let body = common::json(res).await;
        assert_eq!(body["can_manage"], expected, "{perms:?}: {body}");
    }
}

/// The other 409 a `PUT` can answer -- another flow holds the namespace and
/// id -- carries no `code`, even with a matching `if_updated_at`, so a client
/// branching on `draft_changed` cannot mistake it for a stale save.
#[tokio::test]
async fn an_identity_collision_on_update_is_a_409_without_the_draft_changed_code() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (_taken, _) = created_flow(&app, ws, user, "a.taken").await;
    let (id, at) = created_flow(&app, ws, user, "a.mover").await;

    let res = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": minimal_flow("a.taken"), "folder_id": null, "if_updated_at": at }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let refusal = common::json(res).await;
    assert!(
        refusal["error"]
            .as_str()
            .unwrap()
            .contains("already exists"),
        "{refusal}"
    );
    assert!(refusal.get("code").is_none(), "{refusal}");
}

/// Create and update answer `can_manage: true`: the caller just passed the
/// `workflow:manage` check those routes make.
#[tokio::test]
async fn create_and_update_answer_can_manage_true() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let created = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": minimal_flow("a.cm") }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = common::json(created).await;
    assert_eq!(created["can_manage"], true, "{created}");

    let id = created["id"].as_str().unwrap();
    let updated = common::put(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}"),
        user,
        serde_json::json!({ "source": minimal_flow("a.cm2"), "folder_id": null }),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated = common::json(updated).await;
    assert_eq!(updated["can_manage"], true, "{updated}");
}

/// A PDP that fails while deciding `workflow:manage` is an error (500), not
/// a "no": `get_flow` must not open the editor read-only on an outage. The
/// read check (`workflow:read`) goes to the real PDP and passes, so the 500
/// can only come from the `can_manage` decision.
#[tokio::test]
async fn get_flow_answers_an_error_when_the_can_manage_decision_fails() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let id = common::seed_flow(&db, ws, user, &minimal_flow("a.pdp"), "draft").await;

    // Control: the same request through an app whose PDP fails on nothing.
    let ok = common::app_with_failing_pdp_action(&db, "no-such-action").await;
    let res = common::get(&ok, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(res.status(), StatusCode::OK);

    let app = common::app_with_failing_pdp_action(&db, "workflow:manage").await;
    let res = common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

/// `latest_version` (W7a spec §4, §5.3): the flow's highest version number,
/// null with none, from every route that answers a `FlowDto` or a
/// `FlowListItemDto`. Three flows in one workspace -- none, one and three
/// versions -- so a number taken from the wrong flow's versions, or a count
/// standing in for the maximum, reads differently from the right one.
#[tokio::test]
async fn every_flow_route_carries_the_latest_version_number() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let base = format!("/api/ws/{ws}/workflows/flows");

    let mut ids = Vec::new();
    for ns in ["v.none", "v.one", "v.three"] {
        let created = common::json(
            common::post(
                &app,
                &base,
                user,
                serde_json::json!({ "source": minimal_flow(ns) }),
            )
            .await,
        )
        .await;
        assert!(created["latest_version"].is_null(), "create: {created}");
        ids.push(created["id"].as_str().unwrap().to_string());
    }
    for (id, times) in [(&ids[1], 1), (&ids[2], 3)] {
        for _ in 0..times {
            let url = format!("{base}/{id}/publish");
            let res = common::post(&app, &url, user, serde_json::json!({})).await;
            assert_eq!(res.status(), StatusCode::OK);
        }
    }

    let expected = [serde_json::Value::Null, 1.into(), 3.into()];
    for (id, want) in ids.iter().zip(&expected) {
        let got = common::json(common::get(&app, &format!("{base}/{id}"), user).await).await;
        assert_eq!(&got["latest_version"], want, "get {id}: {got}");
    }
    let list = common::json(common::get(&app, &base, user).await).await;
    for (id, want) in ids.iter().zip(&expected) {
        let item = list
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id.as_str())
            .unwrap_or_else(|| panic!("{id} not listed: {list}"));
        assert_eq!(&item["latest_version"], want, "list {id}: {item}");
    }
    // A save after versions keeps the number: the PUT answers it too.
    let put = common::json(
        common::put(
            &app,
            &format!("{base}/{}", ids[2]),
            user,
            serde_json::json!({ "source": minimal_flow("v.three") + "description: edited\n" }),
        )
        .await,
    )
    .await;
    assert_eq!(put["latest_version"], 3, "put: {put}");
}

// ---------- KI-119: the trash -- list, restore, delete permanently ----------

/// A flow with one hourly schedule, so a restore can be seen to recreate the
/// trigger row the soft delete removed.
fn scheduled_flow(ns: &str) -> String {
    format!(
        "id: f\nnamespace: {ns}\ntasks:\n  - id: t\n    type: core.log\n\
         triggers:\n  - id: hourly\n    type: core.schedule\n    cron: \"0 * * * *\"\n"
    )
}

async fn trigger_rows(db: &egret_metastore::Db, flow: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM workflow.triggers WHERE flow_id = $1::uuid")
        .bind(flow)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

/// Create a flow and move it to the trash; its id.
async fn trashed_flow(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    source: &str,
) -> String {
    let created = common::json(
        common::post(
            app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": source }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().expect("created").to_string();
    let res = common::delete(app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(res.status(), StatusCode::OK);
    id
}

#[tokio::test]
async fn the_trash_lists_only_trashed_flows_and_a_restore_brings_one_back_with_its_schedule() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let id = trashed_flow(&app, ws, user, &scheduled_flow("a.trash")).await;
    assert_eq!(
        trigger_rows(&db, &id).await,
        0,
        "the soft delete removes the schedule row"
    );

    let trash = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?trashed=true"),
            user,
        )
        .await,
    )
    .await;
    let trash = trash.as_array().unwrap();
    assert_eq!(trash.len(), 1, "{trash:?}");
    assert_eq!(trash[0]["id"], id.as_str());
    assert!(trash[0]["deleted_at"].is_string(), "{:?}", trash[0]);

    let res = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/restore"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let restored = common::json(res).await;
    assert_eq!(restored["id"], id.as_str());
    assert_eq!(restored["namespace"], "a.trash");

    let list =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await).await;
    assert_eq!(
        list.as_array().unwrap().len(),
        1,
        "back in the flow list: {list}"
    );
    assert!(list[0]["deleted_at"].is_null());
    let trash = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?trashed=true"),
            user,
        )
        .await,
    )
    .await;
    assert!(
        trash.as_array().unwrap().is_empty(),
        "and out of the trash: {trash}"
    );
    assert_eq!(
        trigger_rows(&db, &id).await,
        1,
        "the restore recreates the schedule row"
    );

    // A flow not in the trash has nothing to restore.
    let again = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/restore"),
        user,
    )
    .await;
    assert_eq!(again.status(), StatusCode::CONFLICT);

    let actions: Vec<String> = common::audit_mutations(&app)
        .into_iter()
        .map(|(a, _, _)| a)
        .collect();
    assert!(
        actions.iter().any(|a| a == "workflow_flow:restore"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn deleting_a_trashed_flow_permanently_frees_its_name_and_keeps_its_executions() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let source = minimal_flow("a.purge");
    let id = trashed_flow(&app, ws, user, &source).await;
    let flow_uuid: Uuid = id.parse().unwrap();
    let execution = common::run_with_labels(&db, ws, flow_uuid, &source, None).await;

    // The trashed row holds the name, and the refusal names both ways out.
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": source }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let msg = common::body_text(res).await;
    assert!(
        msg.contains("restore it") && msg.contains("delete it permanently"),
        "{msg}"
    );

    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/permanent"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let gone = common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    // The name is free again.
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": source }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);

    // What ran is kept, without the flow it ran from.
    let exec = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/executions/{execution}"),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(exec["id"], execution.to_string());
    assert!(exec["flow_id"].is_null(), "{exec}");

    let actions: Vec<String> = common::audit_mutations(&app)
        .into_iter()
        .map(|(a, _, _)| a)
        .collect();
    assert!(
        actions.iter().any(|a| a == "workflow_flow:purge"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn only_a_trashed_flow_of_this_workspace_can_be_deleted_permanently() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other) = common::seed_workspace(&db).await;
    common::grant(&db, other_ws, other, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;

    // A live flow: move it to the trash first.
    let live = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow("a.live") }),
        )
        .await,
    )
    .await;
    let live = live["id"].as_str().unwrap();
    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{live}/permanent"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let still = common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{live}"), user).await;
    assert_eq!(still.status(), StatusCode::OK);

    // Another workspace's trashed flow is not found, through either route.
    let foreign = trashed_flow(&app, other_ws, other, &minimal_flow("b.trash")).await;
    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{foreign}/permanent"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{foreign}/restore"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let trash = common::json(
        common::get(
            &app,
            &format!("/api/ws/{other_ws}/workflows/flows?trashed=true"),
            other,
        )
        .await,
    )
    .await;
    assert_eq!(trash.as_array().unwrap().len(), 1, "untouched: {trash}");
}

#[tokio::test]
async fn a_reader_can_neither_restore_nor_delete_permanently() {
    let Some(db) = common::db().await else { return };
    let (ws, author) = common::seed_workspace(&db).await;
    common::grant(&db, ws, author, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let id = trashed_flow(&app, ws, author, &minimal_flow("a.reader-trash")).await;

    let (_reader_ws, reader) = common::seed_workspace(&db).await;
    common::grant(&db, ws, reader, &["workflow:read"]).await;
    let res = common::post_no_body(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/restore"),
        reader,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/permanent"),
        reader,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let trash = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?trashed=true"),
            author,
        )
        .await,
    )
    .await;
    assert_eq!(
        trash.as_array().unwrap().len(),
        1,
        "still in the trash: {trash}"
    );
}

/// `GET /flows/{id}` carries the flow's declared `concurrency` (limit +
/// behavior) and a flow that declares none answers `null`.
#[tokio::test]
async fn get_flow_exposes_the_declared_concurrency() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;

    let with = format!(
        "{}concurrency:\n  limit: 2\n  behavior: QUEUE\n",
        minimal_flow("c.with")
    );
    for (source, expect_limit) in [(with, Some(2)), (minimal_flow("c.without"), None)] {
        let created = common::json(
            common::post(
                &app,
                &format!("/api/ws/{ws}/workflows/flows"),
                user,
                serde_json::json!({ "source": source }),
            )
            .await,
        )
        .await;
        let id = created["id"].as_str().unwrap();
        let res = common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await;
        assert_eq!(res.status(), StatusCode::OK);
        let dto = common::json(res).await;
        match expect_limit {
            Some(limit) => {
                assert_eq!(dto["concurrency"]["limit"], limit, "{dto}");
                assert_eq!(dto["concurrency"]["behavior"], "QUEUE", "{dto}");
            }
            None => assert!(dto["concurrency"].is_null(), "{dto}"),
        }
    }
}

// ---- #19 Task 1: POST /flows/validate/{task,trigger} (Kestra `validateTask`
// / `validateTrigger`): a fragment is checked inside a synthetic flow and only
// its own findings come back, always as a 200.

async fn fragment(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    which: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let res = common::post(
        app,
        &format!("/api/ws/{ws}/workflows/flows/validate/{which}"),
        user,
        body,
    )
    .await;
    let status = res.status();
    (status, common::json(res).await)
}

#[tokio::test]
async fn validate_task_fragment_valid_and_invalid_are_both_200() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:manage"]).await;
    let app = common::app(&db).await;
    let before = flow_count(&db, ws).await;

    let (s, ok) = fragment(
        &app,
        ws,
        user,
        "task",
        serde_json::json!({"id": "t", "type": "core.log", "message": "hi"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(ok["constraints"].is_null(), "{ok}");
    assert!(ok["errors"].as_array().unwrap().is_empty(), "{ok}");

    let (s, bad) = fragment(
        &app,
        ws,
        user,
        "task",
        serde_json::json!({"id": "t", "type": "core.log", "message": "hi", "mesage": "typo"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let errors = bad["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|f| f["code"] == "unknown_property" && f["path"] == "mesage"),
        "{bad}"
    );
    assert!(bad["constraints"].as_str().unwrap().contains("mesage"));
    // Exactly the typo and nothing else. A weaker "no path starts with tasks."
    // check is vacuous — the filter already stripped the prefix. len == 1 guards
    // BOTH directions: a leaked synthetic-flow scaffolding finding would push it
    // above 1, and an over-aggressive filter dropping the real one would make it 0.
    assert_eq!(
        errors.len(),
        1,
        "exactly the mesage typo, no scaffolding leak: {bad}"
    );

    // A fragment that does not even parse as a task (no id) is still a 200.
    let (s, noid) = fragment(
        &app,
        ws,
        user,
        "task",
        serde_json::json!({"type": "core.log"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(noid["constraints"].is_string(), "{noid}");
    assert_eq!(flow_count(&db, ws).await, before, "validate wrote a row");
}

#[tokio::test]
async fn validate_trigger_fragment_valid_and_invalid_are_both_200() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:manage"]).await;
    let app = common::app(&db).await;

    let (s, ok) = fragment(
        &app,
        ws,
        user,
        "trigger",
        serde_json::json!({"id": "tick", "type": "io.kestra.plugin.core.trigger.Schedule", "cron": "0 * * * *"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(ok["constraints"].is_null(), "{ok}");
    assert!(ok["errors"].as_array().unwrap().is_empty(), "{ok}");

    let (s, bad) = fragment(
        &app,
        ws,
        user,
        "trigger",
        serde_json::json!({"id": "tick", "type": "io.kestra.plugin.core.trigger.Schedule", "cron": "0 * * * *", "crn": "x"}),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        bad["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "unknown_property" && f["path"] == "crn"),
        "{bad}"
    );
    // Exactly the typo, no synthetic-flow scaffolding leak (see the task test).
    assert_eq!(
        bad["errors"].as_array().unwrap().len(),
        1,
        "exactly the crn typo: {bad}"
    );
    assert!(bad["constraints"].is_string());
}

#[tokio::test]
async fn validate_fragment_routes_need_workflow_manage() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let app = common::app(&db).await;
    for which in ["task", "trigger"] {
        let (s, _) = fragment(
            &app,
            ws,
            user,
            which,
            serde_json::json!({"id": "t", "type": "core.log"}),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{which}");
    }
}

// ---------------------------------------------------------------------------
// #19 Task 2: flow source export (`/flows/export/by-query`, `/by-ids`)
// ---------------------------------------------------------------------------

/// `(name, body)` of every entry of a STORED zip, read from its central
/// directory (no zip crate: the writer's archives are hand-rolled, so this
/// reader is a second, independent parse of the format).
fn zip_entries(z: &[u8]) -> Vec<(String, String)> {
    let u16_at = |o: usize| u16::from_le_bytes([z[o], z[o + 1]]) as usize;
    let u32_at = |o: usize| u32::from_le_bytes([z[o], z[o + 1], z[o + 2], z[o + 3]]) as usize;
    let eocd = z.len() - 22;
    assert_eq!(u32_at(eocd), 0x0605_4b50, "end-of-central-directory record");
    let count = u16_at(eocd + 10);
    let mut p = u32_at(eocd + 16);
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(u32_at(p), 0x0201_4b50, "central header");
        let (size, n, m, k, local) = (
            u32_at(p + 20),
            u16_at(p + 28),
            u16_at(p + 30),
            u16_at(p + 32),
            u32_at(p + 42),
        );
        let name = String::from_utf8(z[p + 46..p + 46 + n].to_vec()).unwrap();
        let (ln, lm) = (u16_at(local + 26), u16_at(local + 28));
        let start = local + 30 + ln + lm;
        let body = String::from_utf8(z[start..start + size].to_vec()).unwrap();
        out.push((name, body));
        p += 46 + n + m + k;
    }
    out
}

async fn zip_of(res: axum::response::Response) -> (StatusCode, String, String, Vec<u8>) {
    let status = res.status();
    let header = |n: &str| {
        res.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let (ct, cd) = (header("content-type"), header("content-disposition"));
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    (status, ct, cd, bytes.to_vec())
}

#[tokio::test]
async fn export_by_ids_zips_the_flow_sources_named_like_kestra() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "exp.a").await;
    let (b, _) = created_flow(&app, ws, user, "exp.b").await;
    let _c = created_flow(&app, ws, user, "exp.c").await;

    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/export/by-ids"),
        user,
        serde_json::json!([a, b]),
    )
    .await;
    let (s, ct, cd, bytes) = zip_of(res).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ct, "application/zip");
    assert_eq!(cd, "attachment; filename=\"flows.zip\"");
    let mut entries = zip_entries(&bytes);
    entries.sort();
    assert_eq!(
        entries,
        vec![
            ("exp.a.f.yaml".to_string(), minimal_flow("exp.a")),
            ("exp.b.f.yaml".to_string(), minimal_flow("exp.b")),
        ]
    );
}

#[tokio::test]
async fn export_by_query_zips_only_the_matching_flows() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    created_flow(&app, ws, user, "q.one").await;
    created_flow(&app, ws, user, "q.two").await;

    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/export/by-query?namespace=q.one"),
        user,
    )
    .await;
    let (s, ct, cd, bytes) = zip_of(res).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ct, "application/zip");
    assert_eq!(cd, "attachment; filename=\"flows.zip\"");
    assert_eq!(
        zip_entries(&bytes),
        vec![("q.one-f.yml".to_string(), minimal_flow("q.one"))]
    );

    // No match: a valid, empty archive.
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/export/by-query?namespace=nope"),
        user,
    )
    .await;
    let (s, _, _, bytes) = zip_of(res).await;
    assert_eq!(s, StatusCode::OK);
    assert!(zip_entries(&bytes).is_empty());
}

#[tokio::test]
async fn export_needs_workflow_read() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    let app = common::app(&db).await;
    let id = Uuid::new_v4();
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/export/by-query"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = common::post(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/export/by-ids"),
        user,
        serde_json::json!([id]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn export_by_ids_never_exports_another_workspaces_flow() {
    let Some(db) = common::db().await else { return };
    let (owner_ws, owner) = common::seed_workspace(&db).await;
    common::grant(&db, owner_ws, owner, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other) = common::seed_workspace(&db).await;
    common::grant(&db, other_ws, other, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (foreign, _) = created_flow(&app, owner_ws, owner, "exp.foreign").await;

    let res = common::post(
        &app,
        &format!("/api/ws/{other_ws}/workflows/flows/export/by-ids"),
        other,
        serde_json::json!([foreign]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// #19 Task 3: bulk enable / disable / delete (`/flows/{enable,disable,delete}/by-{ids,query}`)
// ---------------------------------------------------------------------------

async fn flow_source(app: &common::App, ws: Uuid, user: egret_core::UserId, id: &str) -> String {
    let v =
        common::json(common::get(app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    v["source"].as_str().unwrap().to_string()
}

async fn bulk_post(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    op: &str,
    by: &str,
    query: &str,
    body: serde_json::Value,
) -> axum::response::Response {
    common::post(
        app,
        &format!("/api/ws/{ws}/workflows/flows/{op}/{by}{query}"),
        user,
        body,
    )
    .await
}

#[tokio::test]
async fn bulk_disable_then_enable_by_ids_rewrites_the_sources() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "bulk.a").await;
    let (b, _) = created_flow(&app, ws, user, "bulk.b").await;
    let (c, _) = created_flow(&app, ws, user, "bulk.c").await;

    let ids = serde_json::json!([a, b]);
    let res = bulk_post(&app, ws, user, "disable", "by-ids", "", ids.clone()).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["count"], 2);
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        format!("{}disabled: true\n", minimal_flow("bulk.a"))
    );
    assert_eq!(
        flow_source(&app, ws, user, &b).await,
        format!("{}disabled: true\n", minimal_flow("bulk.b"))
    );
    assert_eq!(
        flow_source(&app, ws, user, &c).await,
        minimal_flow("bulk.c")
    );

    let res = bulk_post(&app, ws, user, "enable", "by-ids", "", ids).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        minimal_flow("bulk.a")
    );
    assert_eq!(
        flow_source(&app, ws, user, &b).await,
        minimal_flow("bulk.b")
    );
}

#[tokio::test]
async fn bulk_disable_by_query_hits_only_the_matching_flows() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "bq.one").await;
    let (b, _) = created_flow(&app, ws, user, "bq.two").await;

    let q = "?namespace=bq.one";
    let res = bulk_post(
        &app,
        ws,
        user,
        "disable",
        "by-query",
        q,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["count"], 1);
    assert!(flow_source(&app, ws, user, &a)
        .await
        .ends_with("disabled: true\n"));
    assert_eq!(
        flow_source(&app, ws, user, &b).await,
        minimal_flow("bq.two")
    );

    let res = bulk_post(
        &app,
        ws,
        user,
        "enable",
        "by-query",
        q,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        minimal_flow("bq.one")
    );
}

#[tokio::test]
async fn bulk_delete_by_ids_and_by_query_move_flows_to_the_trash() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "bd.a").await;
    let (_b, _) = created_flow(&app, ws, user, "bd.b").await;
    let (c, _) = created_flow(&app, ws, user, "bd.c").await;

    let res = bulk_post(
        &app,
        ws,
        user,
        "delete",
        "by-ids",
        "",
        serde_json::json!([a]),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["count"], 1);
    let q = "?namespace=bd.b";
    let res = bulk_post(
        &app,
        ws,
        user,
        "delete",
        "by-query",
        q,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["count"], 1);

    let list =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows"), user).await).await;
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![c.as_str()]);
    let trash = common::json(
        common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows?trashed=true"),
            user,
        )
        .await,
    )
    .await;
    assert_eq!(trash.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_bad_id_refuses_the_whole_bulk_call_and_applies_nothing() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other) = common::seed_workspace(&db).await;
    common::grant(&db, other_ws, other, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "aon.a").await;
    let (foreign, _) = created_flow(&app, other_ws, other, "aon.foreign").await;
    let missing = Uuid::new_v4().to_string();

    for op in ["disable", "enable", "delete"] {
        let body = serde_json::json!([a, foreign, missing]);
        let res = bulk_post(&app, ws, user, op, "by-ids", "", body).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{op}");
        let body = common::json(res).await;
        let bad: Vec<&str> = body["invalids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap())
            .collect();
        assert_eq!(bad, vec![foreign.as_str(), missing.as_str()], "{op}");
    }
    assert_eq!(flow_source(&app, ws, user, &a).await, minimal_flow("aon.a"));
    let foreign_src = flow_source(&app, other_ws, other, &foreign).await;
    assert_eq!(foreign_src, minimal_flow("aon.foreign"));
}

#[tokio::test]
async fn bulk_flow_ops_need_workflow_manage() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let app = common::app(&db).await;
    let id = Uuid::new_v4();
    for op in ["enable", "disable", "delete"] {
        let res = bulk_post(&app, ws, user, op, "by-ids", "", serde_json::json!([id])).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{op} by-ids");
        let res = bulk_post(&app, ws, user, op, "by-query", "", serde_json::json!(null)).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{op} by-query");
    }
}

// ---------- Delete flow revisions (#19 Task 4) ----------

/// Publish `n` times, returning the flow id.
async fn flow_with_revisions(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    ns: &str,
    n: i32,
) -> String {
    let created = common::json(
        common::post(
            app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": minimal_flow(ns) }),
        )
        .await,
    )
    .await;
    let id = created["id"].as_str().unwrap().to_string();
    for _ in 0..n {
        let res = common::post(
            app,
            &format!("/api/ws/{ws}/workflows/flows/{id}/publish"),
            user,
            serde_json::json!({}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    id
}

async fn version_numbers(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    id: &str,
) -> Vec<i64> {
    let v = common::json(
        common::get(
            app,
            &format!("/api/ws/{ws}/workflows/flows/{id}/versions"),
            user,
        )
        .await,
    )
    .await;
    let mut nums: Vec<i64> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["version"].as_i64().unwrap())
        .collect();
    nums.sort();
    nums
}

#[tokio::test]
async fn delete_revisions_removes_old_ones_and_keeps_the_live_one() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let id = flow_with_revisions(&app, ws, user, "a.revs", 4).await;
    let before =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;

    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/revisions?revisions=1&revisions=3"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(version_numbers(&app, ws, user, &id).await, vec![2, 4]);
    let after =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    assert_eq!(after["live_version_id"], before["live_version_id"]);
    assert!(!after["live_version_id"].is_null());
}

/// The load-bearing safety property: the live revision is refused, nothing
/// (not even the other requested revisions) is deleted, the pointer survives.
#[tokio::test]
async fn delete_revisions_refuses_the_live_revision_and_deletes_nothing() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let id = flow_with_revisions(&app, ws, user, "a.revlive", 3).await;
    let before =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;

    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/revisions?revisions=1&revisions=3"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let body = common::json(res).await.to_string();
    assert!(body.contains('3'), "names the live revision: {body}");
    assert_eq!(version_numbers(&app, ws, user, &id).await, vec![1, 2, 3]);
    let after =
        common::json(common::get(&app, &format!("/api/ws/{ws}/workflows/flows/{id}"), user).await)
            .await;
    assert_eq!(after["live_version_id"], before["live_version_id"]);
    assert_eq!(after["state"], "live");
}

#[tokio::test]
async fn delete_revisions_ignores_a_number_that_does_not_exist() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let id = flow_with_revisions(&app, ws, user, "a.revmissing", 2).await;
    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/revisions?revisions=1&revisions=99"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(version_numbers(&app, ws, user, &id).await, vec![2]);
}

#[tokio::test]
async fn delete_revisions_needs_manage_valid_numbers_and_a_flow_of_this_workspace() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let (other_ws, other) = common::seed_workspace(&db).await;
    common::grant(&db, other_ws, other, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let id = flow_with_revisions(&app, ws, user, "a.revrbac", 2).await;
    let foreign = flow_with_revisions(&app, other_ws, other, "b.revrbac", 2).await;

    let (_rws, reader) = common::seed_workspace(&db).await;
    common::grant(&db, ws, reader, &["workflow:read"]).await;
    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{id}/revisions?revisions=1"),
        reader,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    let res = common::delete(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/{foreign}/revisions?revisions=1"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        version_numbers(&app, other_ws, other, &foreign).await,
        vec![1, 2]
    );

    for q in ["", "?revisions=abc"] {
        let res = common::delete(
            &app,
            &format!("/api/ws/{ws}/workflows/flows/{id}/revisions{q}"),
            user,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{q}");
    }
    assert_eq!(version_numbers(&app, ws, user, &id).await, vec![1, 2]);
}

// ---------------------------------------------------------------------------
// #19 Task 5: search in source + replace (`/flows/source`, `/flows/source/replace[/preview]`)
// ---------------------------------------------------------------------------

async fn version_count(app: &common::App, ws: Uuid, user: egret_core::UserId, id: &str) -> usize {
    common::json(
        common::get(
            app,
            &format!("/api/ws/{ws}/workflows/flows/{id}/versions"),
            user,
        )
        .await,
    )
    .await
    .as_array()
    .unwrap()
    .len()
}

async fn replace_post(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    path: &str,
    body: serde_json::Value,
) -> axum::response::Response {
    common::post(
        app,
        &format!("/api/ws/{ws}/workflows/flows/source/replace{path}"),
        user,
        body,
    )
    .await
}

#[tokio::test]
async fn search_source_finds_only_the_flows_containing_the_text() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "srch.alpha").await;
    created_flow(&app, ws, user, "srch.beta").await;

    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/source?q=SRCH.ALPHA"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    let results = v["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], a);
    assert_eq!(results[0]["namespace"], "srch.alpha");
    let m = &results[0]["matches"][0];
    assert_eq!(m["line"], 2);
    assert_eq!(m["column"], 12);
    assert_eq!(m["text"], "srch.alpha");

    // case_sensitive turns the upper-case query into a miss.
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/source?q=SRCH.ALPHA&case_sensitive=true"),
        user,
    )
    .await;
    assert!(common::json(res).await["results"]
        .as_array()
        .unwrap()
        .is_empty());

    // An empty query is refused.
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/source?q="),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn search_and_preview_need_workflow_read_and_apply_needs_manage() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    let app = common::app(&db).await;
    let body = serde_json::json!({"query": "x", "replacement": "y"});
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/source?q=x"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = replace_post(&app, ws, user, "/preview", body.clone()).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn read_alone_serves_search_and_preview_but_not_apply() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let app = common::app(&db).await;
    let body = serde_json::json!({"query": "x", "replacement": "y"});
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/source?q=x"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = replace_post(&app, ws, user, "/preview", body.clone()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = replace_post(&app, ws, user, "", body).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn replace_preview_shows_the_change_and_writes_nothing() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "pv.a").await;

    let res = replace_post(
        &app,
        ws,
        user,
        "/preview",
        serde_json::json!({"query": "- id: t", "replacement": "- id: tt", "namespace": "pv.a"}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    let c = &v["changes"][0];
    assert_eq!(v["changes"].as_array().unwrap().len(), 1);
    assert_eq!(c["id"], a);
    assert_eq!(c["replacements"], 1);
    assert_eq!(c["before"], minimal_flow("pv.a"));
    assert_eq!(
        c["after"],
        minimal_flow("pv.a").replace("- id: t", "- id: tt")
    );
    assert!(c["error"].is_null());
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        minimal_flow("pv.a"),
        "a preview writes nothing"
    );
}

#[tokio::test]
async fn replace_apply_rewrites_matching_drafts_without_publishing() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "ap.a").await;
    let (b, _) = created_flow(&app, ws, user, "ap.b").await;
    let (c, _) = created_flow(&app, ws, user, "ap.c").await;
    let before = version_count(&app, ws, user, &a).await;

    // By ids: a and b only.
    let res = replace_post(
        &app,
        ws,
        user,
        "",
        serde_json::json!({"query": "- id: t", "replacement": "- id: tt", "ids": [a, b]}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["count"], 2);
    for (id, ns) in [(&a, "ap.a"), (&b, "ap.b")] {
        assert_eq!(
            flow_source(&app, ws, user, id).await,
            minimal_flow(ns).replace("- id: t", "- id: tt")
        );
    }
    assert_eq!(flow_source(&app, ws, user, &c).await, minimal_flow("ap.c"));
    assert_eq!(
        version_count(&app, ws, user, &a).await,
        before,
        "replace writes the draft; only publish makes a version"
    );

    // By filter (no ids): only the matching flow of the namespace.
    let res = replace_post(
        &app,
        ws,
        user,
        "",
        serde_json::json!({"query": "- id: t\n", "replacement": "- id: tc\n", "namespace": "ap.c"}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["count"], 1);
    assert!(flow_source(&app, ws, user, &c).await.contains("- id: tc"));
    assert!(flow_source(&app, ws, user, &a).await.contains("- id: tt"));
}

#[tokio::test]
async fn replace_that_breaks_a_flow_is_refused_and_nothing_is_applied() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "bad.a").await;
    let (b, _) = created_flow(&app, ws, user, "bad.b").await;

    let req = serde_json::json!({"query": "tasks:", "replacement": "tasks: [", "ids": [a, b]});
    let res = replace_post(&app, ws, user, "/preview", req.clone()).await;
    let v = common::json(res).await;
    assert!(v["changes"][0]["error"].is_string(), "{v}");

    let res = replace_post(&app, ws, user, "", req).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let v = common::json(res).await;
    assert_eq!(v["invalids"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!(flow_source(&app, ws, user, &a).await, minimal_flow("bad.a"));
    assert_eq!(flow_source(&app, ws, user, &b).await, minimal_flow("bad.b"));

    // One id with no match refuses the call; the good one stays untouched.
    let res = replace_post(
        &app,
        ws,
        user,
        "",
        serde_json::json!({"query": "bad.a", "replacement": "bad.z", "ids": [a, b]}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(flow_source(&app, ws, user, &a).await, minimal_flow("bad.a"));
}

#[tokio::test]
async fn search_and_replace_are_scoped_to_the_workspace() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    let (ws2, user2) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    common::grant(&db, ws2, user2, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "scope.a").await;

    let res = common::get(
        &app,
        &format!("/api/ws/{ws2}/workflows/flows/source?q=scope.a"),
        user2,
    )
    .await;
    assert!(common::json(res).await["results"]
        .as_array()
        .unwrap()
        .is_empty());

    let res = replace_post(
        &app,
        ws2,
        user2,
        "",
        serde_json::json!({"query": "scope.a", "replacement": "scope.z", "ids": [a]}),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        minimal_flow("scope.a")
    );
}

// ---------------------------------------------------------------------------
// #19 Task 6: import flow sources (`POST /flows/import`, multi-doc YAML)
// ---------------------------------------------------------------------------

async fn import_post(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    query: &str,
    yaml: &str,
) -> axum::response::Response {
    let body = format!(
        "--XB\r\nContent-Disposition: form-data; name=\"fileUpload\"; filename=\"flows.yml\"\r\nContent-Type: application/x-yaml\r\n\r\n{yaml}\r\n--XB--\r\n"
    );
    common::send_raw(
        app,
        "POST",
        &format!("/api/ws/{ws}/workflows/flows/import{query}"),
        user,
        "multipart/form-data; boundary=XB",
        body.into_bytes(),
    )
    .await
}

async fn flow_ids_in(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    ns: &str,
) -> Vec<String> {
    common::json(
        common::get(
            app,
            &format!("/api/ws/{ws}/workflows/flows?namespace={ns}"),
            user,
        )
        .await,
    )
    .await
    .as_array()
    .unwrap()
    .iter()
    .map(|f| f["id"].as_str().unwrap().to_string())
    .collect()
}

#[tokio::test]
async fn import_creates_each_document_as_an_unpublished_draft() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let yaml = format!(
        "# a comment\n{}---\n{}",
        minimal_flow("imp.one"),
        minimal_flow("imp.two")
    );
    let res = import_post(&app, ws, user, "", &yaml).await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    assert_eq!(v["imported"].as_array().unwrap().len(), 2);
    assert!(v["failed"].as_array().unwrap().is_empty());
    assert_eq!(v["imported"][0]["created"], true);
    for ns in ["imp.one", "imp.two"] {
        let ids = flow_ids_in(&app, ws, user, ns).await;
        assert_eq!(ids.len(), 1, "{ns}");
        let flow = common::json(
            common::get(
                &app,
                &format!("/api/ws/{ws}/workflows/flows/{}", ids[0]),
                user,
            )
            .await,
        )
        .await;
        assert_eq!(flow["state"], "draft");
        assert!(flow["live_version_id"].is_null());
        assert_eq!(version_count(&app, ws, user, &ids[0]).await, 0);
    }
}

#[tokio::test]
async fn import_updates_an_existing_flow_by_identity() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (id, _) = created_flow(&app, ws, user, "imp.upd").await;
    let changed = minimal_flow("imp.upd").replace("- id: t", "- id: renamed");
    let res = import_post(&app, ws, user, "", &changed).await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    assert_eq!(v["imported"][0]["id"], id);
    assert_eq!(v["imported"][0]["created"], false);
    assert_eq!(flow_source(&app, ws, user, &id).await, changed);
    assert_eq!(flow_ids_in(&app, ws, user, "imp.upd").await.len(), 1);
    assert_eq!(version_count(&app, ws, user, &id).await, 0);
}

#[tokio::test]
async fn import_is_all_or_nothing_by_default_and_lists_the_bad_documents() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let yaml = format!(
        "{}---\nnot: [valid\n---\n{}",
        minimal_flow("imp.good"),
        minimal_flow("imp.good")
    );
    let res = import_post(&app, ws, user, "", &yaml).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let v = common::json(res).await;
    let invalids = v["invalids"].as_array().unwrap();
    assert_eq!(invalids.len(), 2, "{v}");
    assert_eq!(invalids[0]["id"], "document 2");
    assert!(invalids[1]["reason"]
        .as_str()
        .unwrap()
        .contains("duplicate"));
    assert!(flow_ids_in(&app, ws, user, "imp.good").await.is_empty());
}

#[tokio::test]
async fn import_with_fail_on_error_false_imports_the_good_documents() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let yaml = format!("{}---\nnot: [valid\n", minimal_flow("imp.part"));
    let res = import_post(&app, ws, user, "?failOnError=false", &yaml).await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    assert_eq!(v["imported"].as_array().unwrap().len(), 1);
    assert_eq!(v["failed"][0]["name"], "document 2");
    assert_eq!(flow_ids_in(&app, ws, user, "imp.part").await.len(), 1);
}

#[tokio::test]
async fn import_needs_manage_and_lands_in_the_path_workspace() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read"]).await;
    let (other_ws, other) = common::seed_workspace(&db).await;
    common::grant(&db, other_ws, other, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;

    let res = import_post(&app, ws, user, "", &minimal_flow("imp.rbac")).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(flow_ids_in(&app, ws, user, "imp.rbac").await.is_empty());

    let res = import_post(&app, other_ws, other, "", &minimal_flow("imp.rbac")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        flow_ids_in(&app, other_ws, other, "imp.rbac").await.len(),
        1
    );
    assert!(flow_ids_in(&app, ws, user, "imp.rbac").await.is_empty());

    let res = import_post(&app, other_ws, other, "", "# nothing\n").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------------------
// Followups Task 3: `/flows/source/replace/line` (single-match replace)
// ---------------------------------------------------------------------------

fn line_req(ns: &str, line: usize, column: usize) -> serde_json::Value {
    serde_json::json!({
        "query": "id: \\w", "regex": true, "replacement": "id: z",
        "namespace": ns, "id": "f", "line": line, "column": column,
    })
}

#[tokio::test]
async fn replace_line_rewrites_only_the_match_at_the_line_and_column() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "ln.a").await;
    let versions = version_count(&app, ws, user, &a).await;

    // Two matches: line 1 col 1 (`id: f`) and line 4 col 5 (`id: t`).
    let res = replace_post(&app, ws, user, "/line", line_req("ln.a", 4, 5)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    assert_eq!(v["updated"][0]["id"], a, "{v}");
    assert!(v["skipped"].as_array().unwrap().is_empty());
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        minimal_flow("ln.a").replace("- id: t", "- id: z"),
        "only the task id changed; the flow id on line 1 is untouched"
    );
    assert_eq!(
        version_count(&app, ws, user, &a).await,
        versions,
        "a draft write, not a publish"
    );
}

#[tokio::test]
async fn replace_line_skips_a_position_with_no_match() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "ln.n").await;

    for (line, col) in [(4, 6), (3, 1), (99, 1)] {
        let res = replace_post(&app, ws, user, "/line", line_req("ln.n", line, col)).await;
        assert_eq!(res.status(), StatusCode::OK);
        let v = common::json(res).await;
        assert!(v["updated"].as_array().unwrap().is_empty(), "{v}");
        assert_eq!(v["skipped"][0]["reason"], "no match", "{v}");
    }
    // An unknown flow is skipped too; line 0 is a bad request.
    let v =
        common::json(replace_post(&app, ws, user, "/line", line_req("ln.nope", 1, 1)).await).await;
    assert_eq!(v["skipped"][0]["reason"], "not found");
    let res = replace_post(&app, ws, user, "/line", line_req("ln.n", 0, 1)).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(flow_source(&app, ws, user, &a).await, minimal_flow("ln.n"));
}

#[tokio::test]
async fn replace_line_that_breaks_the_flow_is_skipped_and_not_saved() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "ln.b").await;

    let res = replace_post(
        &app,
        ws,
        user,
        "/line",
        serde_json::json!({
            "query": "tasks:", "replacement": "tasks: [",
            "namespace": "ln.b", "id": "f", "line": 3, "column": 1,
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    assert!(v["updated"].as_array().unwrap().is_empty(), "{v}");
    assert!(
        v["skipped"][0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("invalid flow after replace"),
        "{v}"
    );
    assert_eq!(flow_source(&app, ws, user, &a).await, minimal_flow("ln.b"));
}

#[tokio::test]
async fn replace_line_needs_manage_and_is_workspace_scoped() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    let (ws2, user2) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    common::grant(&db, ws2, user2, &["workflow:read", "workflow:manage"]).await;
    let (ws3, user3) = common::seed_workspace(&db).await;
    common::grant(&db, ws3, user3, &["workflow:read"]).await;
    let app = common::app(&db).await;
    let (a, _) = created_flow(&app, ws, user, "ln.s").await;

    // Read alone: 403.
    let res = replace_post(&app, ws3, user3, "/line", line_req("ln.s", 4, 5)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // Another workspace cannot reach the flow: skipped, untouched.
    let res = replace_post(&app, ws2, user2, "/line", line_req("ln.s", 4, 5)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(common::json(res).await["skipped"][0]["reason"], "not found");
    assert_eq!(flow_source(&app, ws, user, &a).await, minimal_flow("ln.s"));
}

// ---------------------------------------------------------------------------
// Followups Task 5: `scope`, paging and `editable` on source search + replace
// ---------------------------------------------------------------------------

/// `mark` sits once in each top-level block (lines 4, 7 and 10).
fn scoped_flow(ns: &str) -> String {
    format!(
        "id: f\nnamespace: {ns}\ninputs:\n  - id: mark_in\n    type: STRING\n\
         tasks:\n  - id: mark_t\n    type: core.log\n\
         triggers:\n  - id: mark_tr\n    type: core.schedule\n    cron: \"0 * * * *\"\n"
    )
}

async fn created_scoped_flow(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    ns: &str,
) -> String {
    let res = common::post(
        app,
        &format!("/api/ws/{ws}/workflows/flows"),
        user,
        serde_json::json!({ "source": scoped_flow(ns) }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    common::json(res).await["id"].as_str().unwrap().to_string()
}

async fn search_lines(
    app: &common::App,
    ws: Uuid,
    user: egret_core::UserId,
    qs: &str,
) -> (Vec<u64>, serde_json::Value) {
    let res = common::get(
        app,
        &format!("/api/ws/{ws}/workflows/flows/source?{qs}"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let v = common::json(res).await;
    let lines = v["results"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["matches"].as_array().unwrap().iter())
        .map(|m| m["line"].as_u64().unwrap())
        .collect();
    (lines, v)
}

#[tokio::test]
async fn search_scope_limits_matches_to_the_top_level_block() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    created_scoped_flow(&app, ws, user, "sc.a").await;
    created_flow(&app, ws, user, "sc.plain").await;

    for (qs, want) in [
        ("q=mark", vec![4, 7, 10]),
        ("q=mark&scope=ALL", vec![4, 7, 10]),
        ("q=mark&scope=TASKS", vec![7]),
        ("q=mark&scope=TRIGGERS", vec![10]),
        ("q=mark&scope=INPUTS", vec![4]),
    ] {
        let (lines, v) = search_lines(&app, ws, user, qs).await;
        assert_eq!(lines, want, "{qs}");
        assert_eq!(v["total"], 1, "{qs}");
    }
    // The plain flow has no triggers block: no match, not an error.
    let (lines, v) = search_lines(&app, ws, user, "q=sc.plain&scope=TRIGGERS").await;
    assert!(lines.is_empty());
    assert_eq!(v["total"], 0);
    let res = common::get(
        &app,
        &format!("/api/ws/{ws}/workflows/flows/source?q=mark&scope=BOGUS"),
        user,
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn search_pages_and_reports_the_total_before_paging() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    for ns in ["pg.a", "pg.b", "pg.c"] {
        created_flow(&app, ws, user, ns).await;
    }

    let (_, p1) = search_lines(&app, ws, user, "q=pg.&size=1").await;
    let (_, p2) = search_lines(&app, ws, user, "q=pg.&size=1&page=2").await;
    let (_, p4) = search_lines(&app, ws, user, "q=pg.&size=1&page=4").await;
    assert_eq!(p1["results"].as_array().unwrap().len(), 1);
    assert_eq!(p1["total"], 3);
    assert_eq!(p2["results"].as_array().unwrap().len(), 1);
    assert_eq!(p2["total"], 3);
    assert_ne!(p1["results"][0]["id"], p2["results"][0]["id"]);
    assert!(p4["results"].as_array().unwrap().is_empty());
    assert_eq!(p4["total"], 3);
    // The default size (10) holds all three.
    let (_, all) = search_lines(&app, ws, user, "q=pg.").await;
    assert_eq!(all["results"].as_array().unwrap().len(), 3);
    for qs in ["q=pg.&size=0", "q=pg.&page=0"] {
        let res = common::get(
            &app,
            &format!("/api/ws/{ws}/workflows/flows/source?{qs}"),
            user,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{qs}");
    }
}

#[tokio::test]
async fn search_results_say_whether_the_caller_may_edit() {
    let Some(db) = common::db().await else { return };
    for (perms, expected) in [
        (&["workflow:read"][..], false),
        (&["workflow:read", "workflow:manage"][..], true),
    ] {
        let (ws, user) = common::seed_workspace(&db).await;
        common::grant(&db, ws, user, perms).await;
        let app = common::app(&db).await;
        common::seed_flow(&db, ws, user, &minimal_flow("ed.a"), "draft").await;
        let (_, v) = search_lines(&app, ws, user, "q=ed.a").await;
        assert_eq!(v["results"][0]["editable"], expected, "{perms:?}: {v}");
    }
}

#[tokio::test]
async fn replace_honours_scope_in_preview_apply_and_line() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let a = created_scoped_flow(&app, ws, user, "rs.a").await;
    let body =
        |scope: &str| serde_json::json!({"query": "mark", "replacement": "zed", "scope": scope});

    let v = common::json(replace_post(&app, ws, user, "/preview", body("TASKS")).await).await;
    assert_eq!(v["changes"][0]["replacements"], 1, "{v}");
    assert_eq!(
        v["changes"][0]["after"],
        scoped_flow("rs.a").replace("mark_t\n", "zed_t\n")
    );

    let res = replace_post(&app, ws, user, "", body("TRIGGERS")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        scoped_flow("rs.a").replace("mark_tr", "zed_tr")
    );

    // A line replace outside the scope is skipped; inside it, applied.
    let line = |scope: &str| {
        serde_json::json!({
            "query": "mark_t", "replacement": "zed_t", "scope": scope,
            "namespace": "rs.a", "id": "f", "line": 7, "column": 9,
        })
    };
    let v = common::json(replace_post(&app, ws, user, "/line", line("INPUTS")).await).await;
    assert_eq!(v["skipped"][0]["reason"], "no match", "{v}");
    let v = common::json(replace_post(&app, ws, user, "/line", line("TASKS")).await).await;
    assert!(v["skipped"].as_array().unwrap().is_empty(), "{v}");
    assert_eq!(
        flow_source(&app, ws, user, &a).await,
        scoped_flow("rs.a")
            .replace("mark_tr", "zed_tr")
            .replace("mark_t\n", "zed_t\n")
    );
}

// ---------- BE#3: a flow egret owns (`managed_by`) ----------

/// The flow of a dbt job schedule is hidden from the list, readable by id, and refuses every
/// change made through this API with `409 flow_system_managed`.
#[tokio::test]
async fn a_managed_flow_is_hidden_and_refuses_every_change() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let (id, _) = created_flow(&app, ws, user, "a.managed").await;
    let (other, _) = created_flow(&app, ws, user, "a.plain").await;
    sqlx::query("UPDATE workflow.flows SET managed_by = 'dbt' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&db.pool)
        .await
        .unwrap();
    let base = format!("/api/ws/{ws}/workflows/flows");

    // Hidden from the list; the author's own flow stays.
    let list = common::json(common::get(&app, &base, user).await).await;
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![other.as_str()], "managed flow listed: {list}");

    // Readable by id, and says who owns it.
    let got = common::json(common::get(&app, &format!("{base}/{id}"), user).await).await;
    assert_eq!(got["managed_by"], "dbt", "{got}");

    // Every change is a 409 with the code, and nothing is written.
    let changed = |res: axum::response::Response| async move {
        let st = res.status();
        (st, common::json(res).await)
    };
    let (st, b) = changed(
        common::put(
            &app,
            &format!("{base}/{id}"),
            user,
            serde_json::json!({ "source": minimal_flow("a.managed.edited") }),
        )
        .await,
    )
    .await;
    assert_eq!(
        (st, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("flow_system_managed")),
        "update {b}"
    );
    let (st, b) =
        changed(common::post_no_body(&app, &format!("{base}/{id}/publish"), user).await).await;
    assert_eq!(
        (st, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("flow_system_managed")),
        "publish {b}"
    );
    let (st, b) = changed(common::delete(&app, &format!("{base}/{id}"), user).await).await;
    assert_eq!(
        (st, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("flow_system_managed")),
        "delete {b}"
    );
    let (st, b) =
        changed(common::post_no_body(&app, &format!("{base}/{id}/restore"), user).await).await;
    assert_eq!(
        (st, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("flow_system_managed")),
        "restore {b}"
    );
    let (st, b) =
        changed(common::delete(&app, &format!("{base}/{id}/permanent"), user).await).await;
    assert_eq!(
        (st, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("flow_system_managed")),
        "purge {b}"
    );
    let (st, _) = changed(
        common::post(
            &app,
            &format!("{base}/delete/by-ids"),
            user,
            serde_json::json!([id]),
        )
        .await,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "a bulk delete names it as not deletable"
    );

    let row: (String, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT namespace, deleted_at FROM workflow.flows WHERE id = $1::uuid")
            .bind(&id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(row.0, "a.managed");
    assert!(row.1.is_none(), "a refused delete wrote deleted_at");
}

#[tokio::test]
async fn a_create_into_a_flow_folder_being_deleted_is_404() {
    let Some(db) = common::db().await else { return };
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let folder = common::create_folder(&db, ws, user, "flow").await;
    let app = common::app(&db).await;
    let path = format!("/api/ws/{ws}/workflows/flows");

    let held = egret_test_db::FolderBeingDeleted::start(&db.pool, folder).await;
    let (res, ()) = tokio::join!(
        common::post(
            &app,
            &path,
            user,
            serde_json::json!({ "source": minimal_flow("folder.gone"), "folder_id": folder }),
        ),
        held.commit_when_awaited(&db.pool)
    );
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
