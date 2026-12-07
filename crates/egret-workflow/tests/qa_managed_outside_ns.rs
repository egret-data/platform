//! QA (re-review of #1029): the `managed_by` guards of import and `source/replace` are hidden
//! behind the reserved namespace (a flow in `egret.dbt` is refused earlier, by `parse_draft`).
//! These tests keep them alive on their own: the managed flow lives in a namespace outside
//! `egret.dbt` (made by SQL), so only the `managed_by` guard can refuse.
mod common;

use uuid::Uuid;

struct Fx {
    db: egret_metastore::Db,
    app: common::App,
    ws: Uuid,
    user: egret_core::UserId,
    id: Uuid,
}

const SRC: &str = "id: owned\nnamespace: team.owned\ntasks:\n  - id: x\n    type: io.kestra.plugin.core.log.Log\n    message: hi\n";

async fn fx() -> Option<Fx> {
    let db = common::db().await?;
    let (ws, user) = common::seed_workspace(&db).await;
    common::grant(&db, ws, user, &["workflow:read", "workflow:manage"]).await;
    let app = common::app(&db).await;
    let created = common::json(
        common::post(
            &app,
            &format!("/api/ws/{ws}/workflows/flows"),
            user,
            serde_json::json!({ "source": SRC }),
        )
        .await,
    )
    .await;
    let id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE workflow.flows SET managed_by = 'dbt' WHERE id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    Some(Fx {
        db,
        app,
        ws,
        user,
        id,
    })
}

async fn source(f: &Fx) -> String {
    sqlx::query_scalar("SELECT source FROM workflow.flows WHERE id = $1")
        .bind(f.id)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn import_over_a_managed_flow_outside_the_reserved_namespace_is_refused() {
    let Some(f) = fx().await else { return };
    let yaml = SRC.replace("message: hi", "message: pwned");
    let body = format!("--XB\r\nContent-Disposition: form-data; name=\"fileUpload\"; filename=\"f.yml\"\r\nContent-Type: application/x-yaml\r\n\r\n{yaml}\r\n--XB--\r\n");
    let r = common::send_raw(
        &f.app,
        "POST",
        &format!("/api/ws/{}/workflows/flows/import", f.ws),
        f.user,
        "multipart/form-data; boundary=XB",
        body.into_bytes(),
    )
    .await;
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(source(&f).await, SRC, "import answered {st} {b}");
}

#[tokio::test]
async fn source_replace_of_a_managed_flow_outside_the_reserved_namespace_is_refused() {
    let Some(f) = fx().await else { return };
    let r = common::post(
        &f.app,
        &format!("/api/ws/{}/workflows/flows/source/replace", f.ws),
        f.user,
        serde_json::json!({ "query": "message: hi", "replacement": "message: pwned", "ids": [f.id] }),
    )
    .await;
    let st = r.status();
    let b = common::json(r).await;
    assert_eq!(source(&f).await, SRC, "replace answered {st} {b}");
}
