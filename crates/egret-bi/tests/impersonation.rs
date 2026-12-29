//! A delegated connection in impersonate mode: egret signs in with the service user's password
//! and runs every statement as the caller (`X-Trino-User`), so the engine's own masks apply.
//!
//! The engine here is a fake Trino that takes only passwords, like the engines this mode is for:
//! it refuses a JWT, and it masks the card column for one user and for nobody else. Reading the
//! raw value through any route below means the statement did not run as the caller.

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::post;
use egret_bi::{
    chart_router, dataset_router, sqllab_router, BiState, ChartRepo, DashboardRepo, DatasetRepo,
    NewColumn, SavedQueryRepo, SchemaService, SourceSpec,
};
use egret_core::ids::WorkspaceId;
use egret_metastore::Db;
use egret_workspace::members::MemberRepo;
use http_body_util::BodyExt;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

const RAW: &str = "4111-1111-1111-1111";
const MASKED: &str = "XXXX-XXXX-XXXX-1111";
/// `Basic base64("egret:pw")`.
const SERVICE_SIGN_IN: &str = "Basic ZWdyZXQ6cHc=";

/// A minter that would happily sign a token: an impersonating connection must never ask.
struct Minter;
#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for Minter {
    async fn mint(
        &self,
        _user: Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Ok(egret_analytics_api::engine_token::EngineToken {
            access_token: "engine-jwt".into(),
            expires_at: chrono::Utc::now() + chrono::Duration::minutes(5),
        })
    }
}

/// `(Authorization, X-Trino-User)` of every statement the engine received.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

async fn fake_engine(masked_user: String) -> (u16, Seen) {
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let app = axum::Router::new().route(
        "/v1/statement",
        post(move |headers: HeaderMap| {
            let header = |name: &str| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string()
            };
            let (auth, user) = (header("authorization"), header("x-trino-user"));
            log.lock().unwrap().push((auth.clone(), user.clone()));
            let value = if user == masked_user { MASKED } else { RAW };
            async move {
                if auth != SERVICE_SIGN_IN {
                    return Err(StatusCode::UNAUTHORIZED);
                }
                Ok(axum::Json(serde_json::json!({
                    "id": "q1",
                    "columns": [{"name": "card", "type": "varchar"}, {"name": "t", "type": "varchar"}],
                    "data": [[value, "varchar"]],
                })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, seen)
}

struct Fixture {
    app: axum::Router,
    db: Db,
    st: BiState,
    seen: Seen,
    slug: String,
    ws: Uuid,
    database: Uuid,
    caller: Uuid,
    username: String,
    email: String,
    token: String,
}

fn secrets(db: &Db) -> egret_secrets::SecretStore {
    egret_secrets::SecretStore::new(
        db.clone(),
        Some(egret_secrets::Crypto::new(&[7u8; 32]).unwrap()),
    )
}

async fn seed_user(db: &Db, email: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
        .bind(email)
        .fetch_one(&db.pool)
        .await
        .expect("insert user")
}

impl Fixture {
    /// `password` is the one stored for the service user; `None` stores no secret.
    async fn new(password: Option<&str>) -> Option<Self> {
        let url = egret_test_db::url().await?;
        let db = Db::connect(&url, 5).await.expect("connect");
        db.migrate().await.expect("migrate");

        let owner = seed_user(&db, &format!("o_{}@egret.local", Uuid::new_v4().simple())).await;
        let email = format!("masked_{}@egret.local", Uuid::new_v4().simple());
        let caller = seed_user(&db, &email).await;
        let username = egret_auth::users::UserRepo::new(db.clone())
            .ensure_username(egret_core::UserId(caller))
            .await
            .expect("username");
        let slug = format!("imp-{}", Uuid::new_v4().simple());
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name, created_by, status) \
             VALUES ($1, 'Impersonation', $2, 'active') RETURNING id",
        )
        .bind(&slug)
        .bind(owner)
        .fetch_one(&db.pool)
        .await
        .expect("insert workspace");
        MemberRepo::new(db.clone())
            .add(
                WorkspaceId(ws),
                "user",
                caller,
                "ws_admin",
                egret_core::UserId(owner),
            )
            .await
            .expect("seed membership");

        let ws_secrets = egret_secrets::WorkspaceSecretStore::new(db.clone(), secrets(&db));
        let secret_id = match password {
            Some(pw) => {
                let data = [("username", "egret"), ("password", pw)]
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .into();
                Some(
                    ws_secrets
                        .create_typed(Some(ws), "engine", None, "kubernetes.io/basic-auth", &data)
                        .await
                        .expect("secret"),
                )
            }
            None => None,
        };
        let (port, seen) = fake_engine(username.clone()).await;
        let database: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases \
             (name, engine, host, port, workspace_id, delegated, options, secret_id) \
             VALUES ($1,'trino','127.0.0.1',$2,$3,true, \
                     '{\"impersonate\": true, \"catalog\": \"hive\"}', $4) RETURNING id",
        )
        .bind(format!("db-{}", Uuid::new_v4().simple()))
        .bind(i32::from(port))
        .bind(ws)
        .bind(secret_id)
        .fetch_one(&db.pool)
        .await
        .expect("insert database");

        let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
            egret_auth::pdp::CedarPdp::build(db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        let st = BiState {
            db: db.clone(),
            users: egret_auth::users::UserRepo::new(db.clone()),
            engine_minter: Arc::new(Minter),
            saved: SavedQueryRepo::new(db.clone()),
            schema: SchemaService::new(),
            databases: egret_query::DatabaseRepo::new(db.clone(), secrets(&db), ws_secrets),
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
            folders: egret_bi::folder::FolderRepo::new(db.clone()),
            audit: egret_audit::AuditSink::new(16).0,
        };
        let token = st
            .sessions
            .create(egret_core::ids::UserId(caller), "test", "127.0.0.1")
            .await
            .expect("session")
            .token;
        let app = dataset_router()
            .merge(chart_router())
            .merge(sqllab_router())
            .with_state(st.clone());
        Some(Fixture {
            app,
            db,
            st,
            seen,
            slug,
            ws,
            database,
            caller,
            username,
            email,
            token,
        })
    }

    async fn dataset(&self, name: &str, source: SourceSpec) -> Uuid {
        self.st
            .datasets
            .create(
                self.ws,
                self.database,
                name,
                "",
                &source,
                &[NewColumn {
                    column_name: "card".into(),
                    data_type: "varchar".into(),
                    type_generic: "string".into(),
                    is_temporal: false,
                }],
                Some(egret_core::UserId(self.caller)),
            )
            .await
            .expect("dataset")
            .id
    }

    /// Sends the request with an `X-Trino-User` header naming someone else: it must be ignored.
    async fn call(&self, method: &str, path: &str, body: &str) -> (StatusCode, String) {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/ws/{}{path}", self.slug))
                    .header("Cookie", format!("egret_session={}", self.token))
                    .header("Content-Type", "application/json")
                    .header("X-Trino-User", "egret")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Every statement signed in with the service password and ran as the caller.
    fn assert_all_ran_as_caller(&self) {
        let seen = self.seen.lock().unwrap();
        assert!(!seen.is_empty(), "no statement reached the engine");
        for (auth, user) in seen.iter() {
            assert_eq!(auth, SERVICE_SIGN_IN);
            assert_eq!(user, &self.username);
        }
    }
}

macro_rules! fixture {
    ($password:expr) => {
        match Fixture::new($password).await {
            Some(f) => f,
            None => {
                eprintln!("skip: DATABASE_URL not set");
                return;
            }
        }
    };
}

fn assert_masked((status, body): (StatusCode, String)) {
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(MASKED), "not the caller's view: {body}");
    assert!(!body.contains(RAW), "raw value reached the caller: {body}");
}

fn table() -> SourceSpec {
    SourceSpec::Physical {
        catalog: Some("hive".into()),
        schema: "sales".into(),
        table: "cards".into(),
    }
}

fn sql() -> SourceSpec {
    SourceSpec::Virtual {
        sql: "SELECT card FROM hive.sales.cards".into(),
    }
}

#[tokio::test]
async fn a_masked_caller_reads_masked_values_from_a_table_and_a_sql_dataset() {
    let f = fixture!(Some("pw"));
    for (name, source) in [("table", table()), ("sql", sql())] {
        let id = f.dataset(name, source).await;
        assert_masked(
            f.call(
                "POST",
                &format!("/datasets/{id}/data"),
                r#"{"user":"egret"}"#,
            )
            .await,
        );
    }
    f.assert_all_ran_as_caller();
}

#[tokio::test]
async fn a_masked_caller_reads_masked_chart_data() {
    let f = fixture!(Some("pw"));
    let dataset = f.dataset("sql", sql()).await;
    let spec = serde_json::json!({"columns": ["card"], "row_limit": 10});
    let chart =
        f.st.charts
            .create(
                f.ws,
                dataset,
                "cards",
                "",
                "table",
                &serde_json::json!({ "spec": spec.clone() }),
                Some(f.caller),
            )
            .await
            .expect("chart")
            .id;
    assert_masked(f.call("POST", &format!("/charts/{chart}/data"), "").await);
    let body = serde_json::json!({"dataset_id": dataset, "query_spec": spec}).to_string();
    assert_masked(f.call("POST", "/charts/run", &body).await);
    f.assert_all_ran_as_caller();
}

#[tokio::test]
async fn schema_browsing_runs_as_the_caller() {
    let f = fixture!(Some("pw"));
    let db = f.database;
    for path in [
        "catalogs",
        "schemas?catalog=hive",
        "tables?catalog=hive&schema=sales",
        "columns?catalog=hive&schema=sales&table=cards",
        "search?q=car",
    ] {
        assert_masked(
            f.call("GET", &format!("/sqllab/databases/{db}/{path}"), "")
                .await,
        );
    }
    f.assert_all_ran_as_caller();
}

/// The engine refuses the stored password, or there is none: the request fails. There is no
/// second attempt as the service user or as the caller's e-mail.
#[tokio::test]
async fn a_failed_sign_in_is_not_retried_as_anyone_else() {
    for password in [Some("wrong"), None] {
        let f = fixture!(password);
        let id = f.dataset("sql", sql()).await;
        let (status, body) = f.call("POST", &format!("/datasets/{id}/data"), "").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        assert!(!body.contains(RAW) && !body.contains(MASKED), "{body}");
        let seen = f.seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "no retry: {seen:?}");
        assert_eq!(seen[0].1, f.username, "still the caller, not {}", f.email);
        assert!(!seen[0].0.starts_with("Bearer"), "no token: {}", seen[0].0);
    }
}

/// No username for the caller (their account is gone): nothing is sent to the engine.
#[tokio::test]
async fn a_caller_without_a_username_reaches_no_engine() {
    let f = fixture!(Some("pw"));
    sqlx::query("DELETE FROM access_grants WHERE principal_id = $1")
        .bind(f.caller)
        .execute(&f.db.pool)
        .await
        .expect("drop grants");
    let ctx = egret_core::WorkspaceContext {
        workspace_id: WorkspaceId(f.ws),
        principal: egret_core::Principal {
            user_id: egret_core::UserId(Uuid::new_v4()),
            email: f.email.clone(),
            platform_roles: vec![],
            permissions: vec![],
            group_ids: vec![],
            impersonator: None,
        },
        workspace_role: "ws_admin".into(),
    };
    let spec = egret_bi::conn_spec_granted(&f.st, &ctx, f.database).await;
    assert!(
        spec.is_err(),
        "no username must not become another identity"
    );
    assert!(f.seen.lock().unwrap().is_empty());
}
