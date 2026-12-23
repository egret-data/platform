//! #1302: on the share / grant / tag-assign routes the permission check answers BEFORE the
//! trash guard, so a caller without manage cannot tell a trashed object from a live one.
//! DB-gated like `shares.rs`. Route level: every object kind that can exist.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use egret_bi::{
    shares_router, BiState, ChartRepo, DashboardRepo, DatasetRepo, SavedQueryRepo, SchemaService,
};
use egret_metastore::Db;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// Test stub: object-scope tests use non-delegated DBs, so mint is never called.
struct NoMinter;
#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for NoMinter {
    async fn mint(
        &self,
        _user: uuid::Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Err(egret_analytics_api::engine_token::BrokerError::NoRefreshToken)
    }
}

fn build_state(db: Db, pdp: Arc<dyn egret_core::authz::Pdp>) -> BiState {
    BiState {
        db: db.clone(),
        users: egret_auth::users::UserRepo::new(db.clone()),
        engine_minter: Arc::new(NoMinter),
        saved: SavedQueryRepo::new(db.clone()),
        schema: SchemaService::new(),
        databases: egret_query::DatabaseRepo::new(
            db.clone(),
            egret_secrets::SecretStore::new(db.clone(), None),
            egret_secrets::WorkspaceSecretStore::new(
                db.clone(),
                egret_secrets::SecretStore::new(db.clone(), None),
            ),
        ),
        sessions: egret_auth::session::SessionService::new(
            db.clone(),
            chrono::Duration::hours(24),
            chrono::Duration::minutes(60),
        ),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        charts: ChartRepo::new(db.clone()),
        datasets: DatasetRepo::new(db.clone()),
        dashboards: DashboardRepo::new(db.clone()),
        folders: egret_bi::folder::FolderRepo::new(db),
        audit: egret_audit::AuditSink::new(16).0,
    }
}

async fn seed_user(db: &Db) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

async fn session_for(
    _db: &Db,
    sessions: &egret_auth::session::SessionService,
    uid: Uuid,
) -> String {
    sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .expect("create session")
        .token
}

/// Add `uid` to `ws` under workspace `role` (trigger mirrors into access_grants).
async fn add_member(db: &Db, ws: Uuid, uid: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3 ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(uid)
    .bind(role)
    .execute(&db.pool)
    .await
    .expect("add member");
}

async fn body_string(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

struct Obj {
    kind: &'static str,
    live: Uuid,
    /// `None` for kinds that have no trash (saved_query, folder).
    trashed: Option<Uuid>,
}

async fn trash(db: &Db, table: &str, id: Uuid) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET deleted_at = now() WHERE id = $1"
    )))
    .bind(id)
    .execute(&db.pool)
    .await
    .expect("trash");
}

async fn seed_all(st: &BiState, ws: Uuid, owner: Uuid) -> Vec<Obj> {
    let db = &st.db;
    let uid = Some(egret_core::UserId(owner));
    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,'trino','localhost',8080,$2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let mut out = Vec::new();

    // dataset
    let mut ds = Vec::new();
    for n in ["ds_live", "ds_trash"] {
        let d = st
            .datasets
            .create(
                ws,
                db_id,
                n,
                "",
                &egret_bi::SourceSpec::Physical {
                    catalog: Some("tpch".into()),
                    schema: "sf1".into(),
                    table: "orders".into(),
                },
                &[],
                uid,
            )
            .await
            .unwrap();
        ds.push(d.id);
    }
    trash(db, "analytics.datasets", ds[1]).await;
    out.push(Obj {
        kind: "dataset",
        live: ds[0],
        trashed: Some(ds[1]),
    });

    // chart
    let params = serde_json::json!({ "spec": { "metrics": ["revenue"] } });
    let mut ch = Vec::new();
    for n in ["c_live", "c_trash"] {
        ch.push(
            st.charts
                .create(ws, ds[0], n, "", "table", &params, Some(owner))
                .await
                .unwrap()
                .id,
        );
    }
    trash(db, "analytics.charts", ch[1]).await;
    out.push(Obj {
        kind: "chart",
        live: ch[0],
        trashed: Some(ch[1]),
    });

    // dashboard
    let d1 = st
        .dashboards
        .create(ws, "d_live", "", Some(owner))
        .await
        .unwrap()
        .id;
    let d2 = st
        .dashboards
        .create(ws, "d_trash", "", Some(owner))
        .await
        .unwrap()
        .id;
    trash(db, "analytics.dashboards", d2).await;
    out.push(Obj {
        kind: "dashboard",
        live: d1,
        trashed: Some(d2),
    });

    // sheet
    let mut sh = Vec::new();
    for n in ["w_live", "w_trash"] {
        sh.push(
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO sheets.workbooks (id, workspace_id, name, created_by) \
                 VALUES (gen_random_uuid(), $1, $2, $3) RETURNING id",
            )
            .bind(ws)
            .bind(n)
            .bind(owner)
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        );
    }
    trash(db, "sheets.workbooks", sh[1]).await;
    out.push(Obj {
        kind: "sheet",
        live: sh[0],
        trashed: Some(sh[1]),
    });

    // app
    let mut ap = Vec::new();
    for n in ["a_live", "a_trash"] {
        ap.push(
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO analytics.apps (workspace_id, name, owner_user_id) \
                 VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(ws)
            .bind(n)
            .bind(owner)
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        );
    }
    trash(db, "analytics.apps", ap[1]).await;
    out.push(Obj {
        kind: "app",
        live: ap[0],
        trashed: Some(ap[1]),
    });

    // workflow
    let mut wf = Vec::new();
    for n in ["f_live", "f_trash"] {
        wf.push(
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan) \
                 VALUES ($1, 'ns', $2, 'id: f', '{}'::jsonb) RETURNING id",
            )
            .bind(ws)
            .bind(n)
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        );
    }
    trash(db, "workflow.flows", wf[1]).await;
    out.push(Obj {
        kind: "workflow",
        live: wf[0],
        trashed: Some(wf[1]),
    });

    // alert (report schedule)
    let mut al = Vec::new();
    for n in ["r_live", "r_trash"] {
        al.push(
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO automation.schedules \
                   (workspace_id, type, name, crontab, dashboard_id, report_format) \
                 VALUES ($1, 'report', $2, '* * * * *', $3, 'png') RETURNING id",
            )
            .bind(ws)
            .bind(n)
            .bind(d1)
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        );
    }
    trash(db, "automation.schedules", al[1]).await;
    out.push(Obj {
        kind: "alert",
        live: al[0],
        trashed: Some(al[1]),
    });

    // saved_query + folder: no trash exists for these kinds.
    let sq = st
        .saved
        .create(ws, Some(db_id), "sq", "select 1", "", uid)
        .await
        .unwrap()
        .id;
    out.push(Obj {
        kind: "saved_query",
        live: sq,
        trashed: None,
    });
    let f: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name) \
         VALUES ($1, 'chart', 'f1') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    out.push(Obj {
        kind: "folder",
        live: f,
        trashed: None,
    });
    out
}

type Call = Box<
    dyn Fn(
        String,
        &'static str,
        String,
        Option<String>,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = (StatusCode, String)> + Send>>,
>;

/// One workspace with an admin, a viewer (member, no manage), a reader (every `<kind>:read`,
/// no manage — `ws_viewer` lacks `workflow:read`), an outsider (not a member), a grant
/// target, a tag, and a live + trashed object of every kind.
struct Fx {
    db: Db,
    slug: String,
    target: Uuid,
    tag_id: Uuid,
    admin_tok: String,
    viewer_tok: String,
    reader_tok: String,
    outsider_tok: String,
    objs: Vec<Obj>,
    call: Call,
}

async fn setup() -> Option<Fx> {
    let Some(url) = egret_test_db::url().await else {
        eprintln!("skip: DATABASE_URL not set");
        return None;
    };
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner = seed_user(&db).await;
    let slug = format!("tg-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'TG', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let admin = seed_user(&db).await;
    add_member(&db, ws, admin, "ws_admin").await;
    let viewer = seed_user(&db).await;
    add_member(&db, ws, viewer, "ws_viewer").await; // member, no manage
    let reader = seed_user(&db).await;
    let reader_role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 'test') RETURNING id",
    )
    .bind(format!("test_reader_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("reader role");
    for kind in [
        "dataset",
        "chart",
        "dashboard",
        "sheet",
        "app",
        "workflow",
        "alert",
        "saved_query",
    ] {
        sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
            .bind(reader_role)
            .bind(format!("{kind}:read"))
            .execute(&db.pool)
            .await
            .expect("reader perm");
    }
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         VALUES ('user', $1, $2, 'workspace', $3)",
    )
    .bind(reader)
    .bind(reader_role)
    .bind(ws)
    .execute(&db.pool)
    .await
    .expect("reader grant");
    let outsider = seed_user(&db).await; // not a member
    let target = seed_user(&db).await;
    let tag_id: Uuid =
        sqlx::query_scalar("INSERT INTO tags (key, name) VALUES ($1, 'T') RETURNING id")
            .bind(format!("k{}", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();

    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    let st = build_state(db.clone(), pdp);
    let sessions = st.sessions.clone();
    let admin_tok = session_for(&db, &sessions, admin).await;
    let viewer_tok = session_for(&db, &sessions, viewer).await;
    let reader_tok = session_for(&db, &sessions, reader).await;
    let outsider_tok = session_for(&db, &sessions, outsider).await;
    let objs = seed_all(&st, ws, owner).await;
    let app = shares_router().with_state(st);

    let call: Call = Box::new(move |tok, method, uri, body| {
        let app = app.clone();
        Box::pin(async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header("Cookie", format!("egret_session={tok}"))
                        .header("Content-Type", "application/json")
                        .body(Body::from(body.unwrap_or_default()))
                        .unwrap(),
                )
                .await
                .unwrap();
            (resp.status(), body_string(resp).await)
        })
    });
    Some(Fx {
        db,
        slug,
        target,
        tag_id,
        admin_tok,
        viewer_tok,
        reader_tok,
        outsider_tok,
        objs,
        call,
    })
}

#[tokio::test]
async fn share_and_tag_routes_answer_the_same_for_trashed_and_live() {
    let Some(fx) = setup().await else { return };
    let Fx {
        slug,
        target,
        tag_id,
        admin_tok,
        viewer_tok,
        outsider_tok,
        objs,
        call,
        ..
    } = &fx;
    let (slug, target, tag_id) = (slug.clone(), *target, *tag_id);
    let grant_body =
        format!(r#"{{"principal_type":"user","principal_id":"{target}","role":"ws_viewer"}}"#);

    for o in objs {
        let routes = |id: Uuid| {
            vec![
                (
                    "PUT",
                    format!("/ws/{slug}/objects/{}/{id}/grants", o.kind),
                    Some(grant_body.clone()),
                ),
                (
                    "PUT",
                    format!("/ws/{slug}/objects/{}/{id}/tags/{tag_id}", o.kind),
                    None,
                ),
            ]
        };
        for (who, tok) in [("viewer", viewer_tok), ("outsider", outsider_tok)] {
            let Some(t) = o.trashed else { continue };
            for ((m, live_uri, b), (_, trash_uri, _)) in routes(o.live).into_iter().zip(routes(t)) {
                let (ls, lb) = call(tok.clone(), m, live_uri.clone(), b.clone()).await;
                let (ts, tb) = call(tok.clone(), m, trash_uri.clone(), b).await;
                assert!(
                    ls == StatusCode::FORBIDDEN || ls == StatusCode::NOT_FOUND,
                    "{who} {live_uri}: live answer {ls}"
                );
                assert_eq!(
                    (ls, &lb),
                    (ts, &tb),
                    "{who} on {} {m} {live_uri}: trashed and live must answer identically",
                    o.kind
                );
            }
        }
        // The manager still gets the real answers: live succeeds, trashed is a 404.
        if let Some(t) = o.trashed {
            for ((m, live_uri, b), (_, trash_uri, _)) in routes(o.live).into_iter().zip(routes(t)) {
                let (ls, lb) = call(admin_tok.clone(), m, live_uri.clone(), b.clone()).await;
                assert!(
                    ls.is_success(),
                    "admin {} live {live_uri}: {ls} {lb}",
                    o.kind
                );
                let (ts, tb) = call(admin_tok.clone(), m, trash_uri.clone(), b).await;
                assert_eq!(
                    ts,
                    StatusCode::NOT_FOUND,
                    "admin {} trashed {trash_uri}: {tb}",
                    o.kind
                );
            }
        } else {
            // No trash for this kind: the manager can always share it.
            for (m, uri, b) in routes(o.live) {
                let (s, bd) = call(admin_tok.clone(), m, uri.clone(), b).await;
                assert!(s.is_success(), "admin {} {uri}: {s} {bd}", o.kind);
            }
        }
    }
}

/// Seed a direct grant (to `target`) and a tag assignment on `id`, bypassing the routes so a
/// trashed object can carry them too. Returns the grant id.
async fn seed_grant_and_tag(db: &Db, kind: &str, id: Uuid, target: Uuid, tag_id: Uuid) -> Uuid {
    let grant: Uuid = sqlx::query_scalar(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
         SELECT 'user', $1, r.id, 'object', $2, $3, 'allow' FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_viewer' RETURNING id",
    )
    .bind(target)
    .bind(kind)
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .expect("seed grant");
    egret_bi::tags::TagRepo::new(db.clone())
        .assign(tag_id, kind, id, None)
        .await
        .expect("seed tag");
    grant
}

async fn grant_exists(db: &Db, grant: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM access_grants WHERE id = $1)")
        .bind(grant)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn tag_assigned(db: &Db, kind: &str, id: Uuid, tag_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tag_assignments \
         WHERE tag_id = $1 AND object_type = $2 AND object_id = $3)",
    )
    .bind(tag_id)
    .bind(kind)
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

/// #1319: the routes #1302 did not cover. `grant_list`, `grant_delete` and
/// `object_tag_unassign` have no trash guard (a manager may revoke on a trashed object), and
/// `object_tags_list` hides a trashed object from a reader without manage. Either way a caller
/// who cannot manage the object must not be able to tell trashed from live by status or body,
/// except the reader on the tags list, who gets the live list and a 404 for the trashed one.
#[tokio::test]
async fn remaining_share_routes_do_not_reveal_trashed_objects() {
    let Some(fx) = setup().await else { return };
    let Fx {
        db,
        slug,
        target,
        tag_id,
        admin_tok,
        viewer_tok,
        reader_tok,
        outsider_tok,
        objs,
        call,
    } = &fx;
    let (target, tag_id) = (*target, *tag_id);

    for o in objs {
        let live_grant = seed_grant_and_tag(db, o.kind, o.live, target, tag_id).await;
        let base = |id: Uuid| format!("/ws/{slug}/objects/{}/{id}", o.kind);
        let routes = |id: Uuid, grant: Uuid| {
            [
                ("GET", format!("{}/grants", base(id))),
                ("DELETE", format!("{}/grants/{grant}", base(id))),
                ("GET", format!("{}/tags", base(id))),
                ("DELETE", format!("{}/tags/{tag_id}", base(id))),
            ]
        };

        let Some(t) = o.trashed else {
            // No trash for this kind: the manager can list and revoke.
            for (m, uri) in routes(o.live, live_grant) {
                let (s, bd) = call(admin_tok.clone(), m, uri.clone(), None).await;
                assert!(s.is_success(), "admin {} {m} {uri}: {s} {bd}", o.kind);
            }
            assert!(
                !grant_exists(db, live_grant).await,
                "{}: grant revoked",
                o.kind
            );
            assert!(!tag_assigned(db, o.kind, o.live, tag_id).await);
            continue;
        };
        let trash_grant = seed_grant_and_tag(db, o.kind, t, target, tag_id).await;

        // Callers without manage: same answer for live and trashed, and nothing changes.
        for (who, tok) in [
            ("viewer", viewer_tok),
            ("reader", reader_tok),
            ("outsider", outsider_tok),
        ] {
            for ((m, live_uri), (_, trash_uri)) in routes(o.live, live_grant)
                .into_iter()
                .zip(routes(t, trash_grant))
            {
                let (ls, lb) = call(tok.clone(), m, live_uri.clone(), None).await;
                let (ts, tb) = call(tok.clone(), m, trash_uri.clone(), None).await;
                let tags_list = m == "GET" && live_uri.ends_with("/tags");
                if who == "reader" && tags_list {
                    assert_eq!(ls, StatusCode::OK, "reader {} live tags: {lb}", o.kind);
                }
                if tags_list && ls == StatusCode::OK {
                    // A reader sees the live object's tags; the trashed one is a 404.
                    assert!(
                        lb.contains(&tag_id.to_string()),
                        "{who} {} tags: {lb}",
                        o.kind
                    );
                    assert_eq!(
                        ts,
                        StatusCode::NOT_FOUND,
                        "{who} {} trashed tags: {tb}",
                        o.kind
                    );
                    continue;
                }
                assert!(
                    ls == StatusCode::FORBIDDEN || ls == StatusCode::NOT_FOUND,
                    "{who} {m} {live_uri}: live answer {ls} {lb}"
                );
                assert_eq!(
                    (ls, &lb),
                    (ts, &tb),
                    "{who} on {} {m} {live_uri}: trashed and live must answer identically",
                    o.kind
                );
            }
        }
        assert!(grant_exists(db, live_grant).await && grant_exists(db, trash_grant).await);
        assert!(tag_assigned(db, o.kind, t, tag_id).await);

        // The manager lists and revokes on both, so a share that leaked onto an object before
        // it was trashed can be removed without restoring it.
        for (id, grant, state) in [(o.live, live_grant, "live"), (t, trash_grant, "trashed")] {
            let [gl, gd, tl, td] = routes(id, grant);
            for (m, uri) in [gl, tl] {
                let (s, bd) = call(admin_tok.clone(), m, uri.clone(), None).await;
                assert_eq!(
                    s,
                    StatusCode::OK,
                    "admin {} {state} {m} {uri}: {bd}",
                    o.kind
                );
                let needle = if uri.ends_with("/grants") {
                    grant
                } else {
                    tag_id
                };
                assert!(
                    bd.contains(&needle.to_string()),
                    "admin {} {state} {uri}: {bd}",
                    o.kind
                );
            }
            for (m, uri) in [gd, td] {
                let (s, bd) = call(admin_tok.clone(), m, uri.clone(), None).await;
                assert_eq!(
                    s,
                    StatusCode::OK,
                    "admin {} {state} {m} {uri}: {bd}",
                    o.kind
                );
            }
            assert!(
                !grant_exists(db, grant).await,
                "admin {} {state}: grant revoked",
                o.kind
            );
            assert!(
                !tag_assigned(db, o.kind, id, tag_id).await,
                "admin {} {state}: tag removed",
                o.kind
            );
        }
    }
}
