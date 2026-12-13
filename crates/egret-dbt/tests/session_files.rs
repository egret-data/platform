//! File and git routes over HTTP: real database, real Cedar PDP, real `WsContext`; the session
//! server is an in-process fake that records what it is sent and answers what the test says.

mod common;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use common::rig::*;
use common::User;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

/// Split so a secret scanner does not mistake the fixture for a real token.
const PAT: &str = concat!("S3cret", "PAT-1234");

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: String,
    auth: String,
    ctx: Value,
    body: Value,
}

#[derive(Clone, Default)]
struct Pod {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// "METHOD /path" -> (status, body)
    replies: Arc<Mutex<HashMap<String, (u16, Value)>>>,
}

impl Pod {
    fn reply(&self, key: &str, status: u16, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .insert(key.to_string(), (status, body));
    }
    fn calls(&self, path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path == path)
            .cloned()
            .collect()
    }
}

async fn pod_handler(State(p): State<Pod>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let ctx = parts
        .headers
        .get("x-egret-ctx")
        .and_then(|v| {
            base64::engine::general_purpose::STANDARD
                .decode(v.as_bytes())
                .ok()
        })
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let seen = Seen {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        auth: parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
        ctx,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    };
    let key = format!("{} {}", seen.method, seen.path);
    p.seen.lock().unwrap().push(seen);
    let (status, body) = p
        .replies
        .lock()
        .unwrap()
        .get(&key)
        .cloned()
        .unwrap_or_else(|| match key.as_str() {
            "POST /init" => (200, json!({"cloned": true, "dbt_version": "1.10.23"})),
            "POST /grants" => (200, json!({"grant": "grant-1"})),
            _ => (200, json!({})),
        });
    if status == 204 {
        return StatusCode::NO_CONTENT.into_response();
    }
    (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
}

async fn spawn_pod() -> (Pod, String) {
    let pod = Pod::default();
    let app = axum::Router::new()
        .fallback(pod_handler)
        .with_state(pod.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (pod, url)
}

fn status_body() -> Value {
    json!({"branch":"main","upstream":"origin/main","protected_branch":true,"ahead":0,"behind":0,"changes":[]})
}

async fn ready_rig() -> (Rig, Pod) {
    let (pod, url) = spawn_pod().await;
    let launcher = FakeLauncher::default();
    *launcher.endpoint.lock().unwrap() = Some(url);
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    assert_eq!(r.settle(&r.dev).await["state"], "ready");
    (r, pod)
}

/// A rig whose pod answers `POST /init` with `init` from the first call, with the session started.
/// The clone happens when the session becomes ready (#1172), so the answer has to be there first.
async fn started_with_init(init: Option<(u16, Value)>) -> (Rig, Pod) {
    let (pod, url) = spawn_pod().await;
    if let Some((status, body)) = init {
        pod.reply("POST /init", status, body);
    }
    let launcher = FakeLauncher::default();
    *launcher.endpoint.lock().unwrap() = Some(url);
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    (r, pod)
}

/// Polls the session until `done` accepts it; panics with the last answer.
async fn wait_session(r: &Rig, done: impl Fn(&Value) -> bool) -> Value {
    let mut now = json!(null);
    for _ in 0..400 {
        now = r.get(&r.dev).await.1;
        if done(&now) {
            return now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the session never reached the expected state: {now}");
}

/// Waits for the clone (`/grants` and `/init`) the ready session makes on its own (#1172), then for the summary poll
/// that follows it (`/git/status`), and forgets them all, so a test about what ELSE reaches the pod starts from an
/// empty record and nothing of the session's own is still in flight.
async fn forget_the_clone(r: &Rig, pod: &Pod) {
    for _ in 0..400 {
        if !pod.calls("/init").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    for _ in 0..200 {
        r.call(&r.dev, "GET", "", "").await;
        if !pod.calls("/git/status").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    pod.seen.lock().unwrap().clear();
}

impl Rig {
    async fn call(&self, who: &User, m: &str, rest: &str, body: &str) -> (StatusCode, Value) {
        let path = format!("/projects/{}/session{rest}", self.project);
        self.fx
            .send_json(m, &path, Some(who), m != "GET", body)
            .await
    }
}

#[tokio::test]
async fn files_need_a_session_that_is_ready() {
    let (pod, url) = spawn_pod().await;
    let launcher = FakeLauncher::default();
    *launcher.endpoint.lock().unwrap() = Some(url);
    let gate = Arc::new(tokio::sync::Notify::new());
    *launcher.gate.lock().unwrap() = Some(gate.clone());
    let r = rig_with(launcher, false, "ranger").await;

    // No session at all.
    let (s, _) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Starting: 409 session_not_ready, and the pod is not touched.
    r.start(&r.dev).await;
    let (s, b) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("session_not_ready"))
    );
    let seen = pod.seen.lock().unwrap().clone();
    assert!(seen.is_empty(), "{seen:?}");
    gate.notify_one();
    r.settle(&r.dev).await;
    // Ready: served. Stopped: 409 again.
    pod.reply("GET /fs/list", 200, json!({"path":"","entries":[]}));
    let (s, _) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(s, StatusCode::OK);
    r.stop(&r.dev).await;
    let (s, b) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("session_not_ready"))
    );
}

#[tokio::test]
async fn the_working_copy_is_cloned_once_and_calls_carry_the_bearer_and_context() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "GET /fs/list",
        200,
        json!({"path":"","entries":[{"path":"models","name":"models","kind":"dir","size":null,"git_status":null}]}),
    );
    for _ in 0..2 {
        let (s, b) = r
            .call(&r.dev, "GET", "/files?path=models&recursive=true", "")
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["entries"][0]["name"], "models");
    }
    assert_eq!(pod.calls("/init").len(), 1, "cloned once");
    let init = &pod.calls("/init")[0];
    assert_eq!(
        init.body["repo_url"],
        "https://git.example.test:1/acme/shop.git"
    );
    assert_eq!(init.body["branch"], "main");
    // The session server gets only an opaque grant; the egress guard's pin and the (absent, for
    // a public repo) credential went to the git sidecar, with the sidecar's own bearer.
    assert_eq!(init.body["remote"], json!({"grant": "grant-1"}));
    let grants = pod.calls("/grants");
    assert_eq!(grants.len(), 1);
    assert_eq!(
        grants[0].body["url"],
        "https://git.example.test:1/acme/shop.git"
    );
    assert_eq!(grants[0].body["pin"]["ip"], "127.0.0.1");
    assert_eq!(grants[0].body["pin"]["host"], "git.example.test");
    assert_eq!(grants[0].body["credential"], Value::Null);
    let git_bearer = r.launcher.git_bearer.lock().unwrap().clone().unwrap();
    assert_eq!(grants[0].auth, format!("Bearer {git_bearer}"));

    let bearer = r.launcher.bearer.lock().unwrap().clone().unwrap();
    let list = pod.calls("/fs/list");
    assert_eq!(list.len(), 2);
    for c in pod.seen.lock().unwrap().iter() {
        let want = if c.path == "/grants" {
            &git_bearer
        } else {
            &bearer
        };
        assert_eq!(c.auth, format!("Bearer {want}"), "{}", c.path);
    }
    assert_eq!(list[0].query, "path=models&recursive=true");
    assert_eq!(list[0].ctx["default_branch"], "main");
    assert!(list[0].ctx["author"]["email"]
        .as_str()
        .unwrap()
        .starts_with("dbt-u-"));
    // The dbt version the pod reported is on the session now.
    let (_, s) = r.get(&r.dev).await;
    assert_eq!(s["dbt_version"], "1.10.23");
    // The bearer is held by egret only.
    assert!(!s.to_string().contains(&bearer));
}

#[tokio::test]
async fn another_users_session_is_never_reached() {
    let (r, pod) = ready_rig().await;
    forget_the_clone(&r, &pod).await;
    let other = r.fx.member("ws_editor").await;
    for (m, rest) in [
        ("GET", "/files"),
        ("GET", "/file?path=a.sql"),
        ("PUT", "/file?path=a.sql"),
        ("DELETE", "/file?path=a.sql"),
        ("GET", "/git/status"),
        ("POST", "/git/commit"),
        ("POST", "/git/push"),
    ] {
        let (s, _) = r
            .call(&other, m, rest, r#"{"content":"x","message":"m"}"#)
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m} {rest}");
    }
    let seen = pod.seen.lock().unwrap().clone();
    assert!(
        seen.is_empty(),
        "a request reached the owner's pod: {seen:?}"
    );
}

#[tokio::test]
async fn a_viewer_cannot_use_session_routes() {
    let (r, pod) = ready_rig().await;
    forget_the_clone(&r, &pod).await;
    let viewer = r.fx.member("ws_viewer").await;
    for (m, rest) in [
        ("GET", "/files"),
        ("PUT", "/file?path=a"),
        ("POST", "/git/push"),
    ] {
        let (s, _) = r.call(&viewer, m, rest, "{}").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {rest}");
    }
    let seen = pod.seen.lock().unwrap().clone();
    assert!(seen.is_empty(), "{seen:?}");
}

#[tokio::test]
async fn pod_errors_become_the_documented_api_errors() {
    let (r, pod) = ready_rig().await;
    let cases = [
        (
            "PUT /fs/file",
            409,
            "file_changed",
            StatusCode::CONFLICT,
            "file_changed",
        ),
        (
            "POST /git/commit",
            422,
            "protected_branch",
            StatusCode::UNPROCESSABLE_ENTITY,
            "protected_branch",
        ),
        (
            "POST /git/push",
            422,
            "protected_branch",
            StatusCode::UNPROCESSABLE_ENTITY,
            "protected_branch",
        ),
        ("GET /fs/file", 404, "not_found", StatusCode::NOT_FOUND, ""),
        (
            "POST /fs/move",
            409,
            "path_exists",
            StatusCode::CONFLICT,
            "",
        ),
        (
            "POST /git/branch",
            400,
            "invalid_input",
            StatusCode::BAD_REQUEST,
            "",
        ),
        (
            "POST /git/checkout",
            422,
            "git_failed",
            StatusCode::BAD_REQUEST,
            "",
        ),
    ];
    let bodies = [
        (
            "PUT /fs/file",
            "/file?path=a.sql",
            r#"{"content":"x","base_sha256":"00"}"#,
        ),
        ("POST /git/commit", "/git/commit", r#"{"message":"m"}"#),
        ("POST /git/push", "/git/push", "{}"),
        ("GET /fs/file", "/file?path=nope", ""),
        ("POST /fs/move", "/file/move", r#"{"from":"a","to":"b"}"#),
        ("POST /git/branch", "/git/branch", r#"{"name":"x"}"#),
        ("POST /git/checkout", "/git/checkout", r#"{"branch":"x"}"#),
    ];
    for ((key, pstatus, pcode, status, code), (k2, rest, body)) in cases.iter().zip(bodies.iter()) {
        assert_eq!(key, k2);
        pod.reply(
            key,
            *pstatus,
            json!({"error": "pod says no", "code": pcode}),
        );
        let m = key.split(' ').next().unwrap();
        let (s, b) = r.call(&r.dev, m, rest, body).await;
        assert_eq!(s, *status, "{key}: {b}");
        if !code.is_empty() {
            assert_eq!(b["code"], *code, "{key}");
        }
    }
    // A 500 or an auth failure inside the pod is egret's problem, not the caller's, and the
    // pod's text is not echoed.
    pod.reply(
        "GET /git/status",
        500,
        json!({"error": "Traceback /secret/path", "code": "internal"}),
    );
    let (s, b) = r.call(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!b.to_string().contains("secret/path"), "{b}");
    pod.reply(
        "GET /git/status",
        401,
        json!({"error":"unauthorized","code":"unauthorized"}),
    );
    let (s, _) = r.call(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn a_dead_pod_fails_the_session_and_answers_not_ready_without_the_endpoint() {
    let launcher = FakeLauncher::default();
    *launcher.endpoint.lock().unwrap() = Some("http://127.0.0.1:9".into()); // a closed port
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let (s, b) = r.call(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("session_not_ready")),
        "{b}"
    );
    assert!(!b.to_string().contains("127.0.0.1"), "{b}");
    // The session is no longer `ready`: the UI offers a restart.
    let (_, v) = r.get(&r.dev).await;
    assert_eq!(v["state"], "failed", "{v}");
    let (s, _) = r.start(&r.dev).await;
    assert!(s.is_success());
}

#[tokio::test]
async fn polling_the_session_does_not_count_as_activity() {
    let (r, pod) = ready_rig().await;
    pod.reply("GET /git/status", 200, status_body());
    pod.reply("GET /fs/list", 200, json!({"path":"","entries":[]}));
    let (s, _) = r.call(&r.dev, "GET", "/files", "").await; // user action: clones, touches
    assert_eq!(s, StatusCode::OK);
    let (_, v1) = r.get(&r.dev).await;
    assert!(
        v1["git"].is_object(),
        "the poll still fills the summary: {v1}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let (_, v2) = r.get(&r.dev).await;
    let (_, v3) = r.get(&r.dev).await;
    assert_eq!(v1["last_activity_at"], v2["last_activity_at"]);
    assert_eq!(v1["last_activity_at"], v3["last_activity_at"]);
    let (s, _) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(s, StatusCode::OK);
    let (_, v4) = r.get(&r.dev).await;
    assert_ne!(v1["last_activity_at"], v4["last_activity_at"]);
}

#[tokio::test]
async fn changing_where_the_code_comes_from_stops_the_live_session() {
    let (r, _pod) = ready_rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    // A harmless rename leaves the session alone.
    let (s, b) =
        r.fx.send_json(
            "PATCH",
            &format!("/projects/{}", r.project),
            Some(&admin),
            true,
            &json!({"name": "Shop 2"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(r.get(&r.dev).await.1["state"], "ready");
    // A different subdirectory (or repo, branch, credential) invalidates the clone.
    let (s, b) =
        r.fx.send_json(
            "PATCH",
            &format!("/projects/{}", r.project),
            Some(&admin),
            true,
            &json!({"subdirectory": "analytics"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(r.get(&r.dev).await.1["state"], "stopped");
}

#[tokio::test]
async fn typed_bodies_are_validated_after_authorisation_and_forwarded() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "PUT /fs/file",
        200,
        json!({"path":"a.sql","sha256":"ab","size":1}),
    );
    let (s, b) = r
        .call(
            &r.dev,
            "PUT",
            "/file?path=a.sql",
            r#"{"content":"select 1","base_sha256":"ff"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["sha256"], "ab");
    let put = &pod.calls("/fs/file")[0];
    assert_eq!(put.body["content"], "select 1");
    assert_eq!(put.body["base_sha256"], "ff");
    let (s, _) = r.call(&r.dev, "PUT", "/file?path=a.sql", "not json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Saves are not audited (every keystroke batch); deletes, moves and git writes are.
    pod.reply("DELETE /fs/file", 204, Value::Null);
    let (s, _) = r.call(&r.dev, "DELETE", "/file?path=a.sql", "").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    pod.reply(
        "POST /git/commit",
        200,
        json!({"status": status_body(), "sha": "abc", "message": null}),
    );
    let (s, b) = r
        .call(
            &r.dev,
            "POST",
            "/git/commit",
            r#"{"message":"m","paths":["a.sql"]}"#,
        )
        .await;
    assert_eq!((s, b["sha"].as_str()), (StatusCode::OK, Some("abc")));
    let actions: Vec<String> =
        r.fx.drain_audit()
            .await
            .into_iter()
            .filter_map(|e| match e {
                egret_audit::AuditEvent::Mutation { action, .. } => Some(action),
                _ => None,
            })
            .filter(|a| a.starts_with("dbt_file") || a.starts_with("dbt_git"))
            .collect();
    assert_eq!(actions, vec!["dbt_file:delete", "dbt_git:commit"]);
}

#[tokio::test]
async fn the_git_credential_reaches_the_pod_for_remote_calls_only_and_never_the_client() {
    let (r, pod) = ready_rig().await;
    let admin = r.fx.member("dbt_secret_manager").await;
    let pat = BTreeMap::from([
        ("username".to_string(), "bot".to_string()),
        ("password".to_string(), PAT.to_string()),
    ]);
    let sid =
        r.fx.secrets
            .create_typed(
                Some(r.fx.ws.0),
                "pat",
                None,
                "kubernetes.io/basic-auth",
                &pat,
            )
            .await
            .unwrap();
    let (s, b) =
        r.fx.send_json(
            "PATCH",
            &format!("/projects/{}", r.project),
            Some(&admin),
            true,
            &json!({ "git_secret_id": sid }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // Attaching a credential retired the session that was cloned without it.
    assert_eq!(r.get(&r.dev).await.1["state"], "stopped");
    r.start(&r.dev).await;
    assert_eq!(r.settle(&r.dev).await["state"], "ready");

    pod.reply(
        "POST /git/pull",
        200,
        json!({"status": status_body(), "sha": null, "message": "ok"}),
    );
    pod.reply(
        "POST /git/commit",
        200,
        json!({"status": status_body(), "sha": "x", "message": null}),
    );
    let (s, b) = r
        .call(&r.dev, "POST", "/git/pull", r#"{"rebase":true}"#)
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(!b.to_string().contains(&PAT[..8]));
    let (s, _) = r
        .call(&r.dev, "POST", "/git/commit", r#"{"message":"m"}"#)
        .await;
    assert_eq!(s, StatusCode::OK);

    // The session server (the container that runs dbt) never sees the credential: it gets a
    // grant. The sidecar does, over its own bearer.
    let pull = &pod.calls("/git/pull")[0];
    assert_eq!(pull.body["rebase"], true);
    assert_eq!(pull.body["remote"], json!({"grant": "grant-1"}));
    for c in pod
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.path != "/grants")
    {
        assert!(
            !c.body.to_string().contains(PAT),
            "the credential reached {}",
            c.path
        );
    }
    let grant = pod.calls("/grants").pop().unwrap();
    assert_eq!(grant.body["credential"]["kind"], "basic");
    assert_eq!(grant.body["credential"]["password"], PAT);
    assert_eq!(grant.body["pin"]["ip"], "127.0.0.1");
    // A local-only action carries no credential.
    let commit = &pod.calls("/git/commit")[0];
    assert!(commit.body.get("remote").is_none(), "{}", commit.body);
    // The audit trail never holds the value either.
    let audit = format!("{:?}", r.fx.drain_audit().await);
    assert!(!audit.contains(&PAT[..8]), "{audit}");
}

#[tokio::test]
async fn git_secrets_list_names_and_ids_only() {
    let r = rig().await;
    let ws = Some(r.fx.ws.0);
    let kv = |k: &str, v: &str| BTreeMap::from([(k.to_string(), v.to_string())]);
    let pat = BTreeMap::from([
        ("username".to_string(), "bot".to_string()),
        ("password".to_string(), PAT.to_string()),
    ]);
    let token =
        r.fx.secrets
            .create_typed(ws, "gh-token", None, "kubernetes.io/basic-auth", &pat)
            .await
            .unwrap();
    let key =
        r.fx.secrets
            .create_typed(
                ws,
                "deploy",
                None,
                "kubernetes.io/ssh-auth",
                &kv("ssh-privatekey", "-----KEY-----"),
            )
            .await
            .unwrap();
    r.fx.secrets
        .create_typed(ws, "plain", None, "Opaque", &kv("k", "v"))
        .await
        .unwrap();

    let (s, b) = r.fx.send("GET", "/git-secrets", Some(&r.dev), false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let list = b.as_array().unwrap();
    assert_eq!(list.len(), 2, "{b}");
    let by: HashMap<_, _> = list
        .iter()
        .map(|e| (e["name"].as_str().unwrap(), e))
        .collect();
    assert_eq!(by["gh-token"]["id"], token.to_string());
    assert_eq!(by["gh-token"]["kind"], "token");
    assert_eq!(by["deploy"]["id"], key.to_string());
    assert_eq!(by["deploy"]["kind"], "deploy_key");
    let text = b.to_string();
    assert!(!text.contains(&PAT[..8]) && !text.contains("KEY-----"));
    for e in list {
        assert_eq!(e.as_object().unwrap().len(), 3, "id, name, kind only");
    }
    // dbt:develop is the bar; a viewer has none.
    let viewer = r.fx.member("ws_viewer").await;
    let (s, _) = r.fx.send("GET", "/git-secrets", Some(&viewer), false).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_init_the_pod_refuses_for_the_project_fails_the_session_with_the_code() {
    for code in ["subdirectory_not_found", "default_branch_not_found"] {
        let (r, _pod) = started_with_init(Some((
            422,
            json!({"error": "the project cannot be opened", "code": code}),
        )))
        .await;
        let now = wait_session(&r, |v| v["state"] == "failed").await;
        assert!(
            now["error"].as_str().unwrap_or("").starts_with(code),
            "the session says why: {now}"
        );
        let why = now["error"].as_str().unwrap_or("");
        assert!(
            code != "subdirectory_not_found"
                || why.contains("subdirectory '") && why.contains("branch '"),
            "the session names the subdirectory and the branch it looked for: {now}"
        );
        // The failed session no longer answers file calls; a new start is the way out.
        let (s, b) = r.call(&r.dev, "GET", "/files", "").await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("session_not_ready"))
        );
    }
}

/// #1172: the clone happens when the session becomes ready, so a missing subdirectory fails the
/// Start and names the subdirectory and the branch; no file call is needed to find out.
#[tokio::test]
async fn a_missing_subdirectory_fails_at_start_and_names_it_with_the_branch() {
    let (r, pod) = started_with_init(Some((
        422,
        json!({"error": "no such directory", "code": "subdirectory_not_found"}),
    )))
    .await;
    let now = wait_session(&r, |v| v["state"] == "failed").await;
    let err = now["error"].as_str().unwrap_or("");
    assert!(err.starts_with("subdirectory_not_found"), "{now}");
    let init = &pod.calls("/init")[0];
    let (sub, branch) = (
        init.body["subdirectory"].as_str().unwrap(),
        init.body["branch"].as_str().unwrap(),
    );
    assert!(
        err.contains(&format!("'{sub}'")) && err.contains(&format!("'{branch}'")),
        "the error names the subdirectory and the branch: {now}"
    );
    assert_eq!(pod.calls("/init").len(), 1, "no file call was needed");
}

#[tokio::test]
async fn a_new_default_branch_stops_the_session_and_the_next_one_clones_it() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /init",
        200,
        json!({"cloned": true, "dbt_version": "1.10.0"}),
    );
    pod.reply(
        "POST /init",
        200,
        json!({"cloned": true, "dbt_version": "1.10.0"}),
    );
    pod.reply("GET /fs/list", 200, json!({"path":"","entries":[]}));
    let (s, b) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(pod.calls("/init")[0].body["branch"], "main");
    let admin = r.fx.member("dbt_secret_manager").await;
    let (s, b) =
        r.fx.send_json(
            "PATCH",
            &format!("/projects/{}", r.project),
            Some(&admin),
            true,
            r#"{"default_branch":"develop"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(r.get(&r.dev).await.1["state"], "stopped");
    r.start(&r.dev).await;
    assert_eq!(r.settle(&r.dev).await["state"], "ready");
    let (s, b) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let inits = pod.calls("/init");
    assert_eq!(inits.last().unwrap().body["branch"], "develop", "{inits:?}");
}

#[tokio::test]
async fn a_failed_clone_fails_the_session_with_a_redacted_reason() {
    // (what git said, what the user is told). The raw line can carry a host, a user or a path.
    let cases = [
        (
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "git clone failed: authentication",
        ),
        (
            "fatal: Authentication failed for 'https://bot:ghp_SECRET@github.com/o/r.git/'",
            "git clone failed: authentication",
        ),
        (
            "fatal: repository 'https://github.com/o/private.git/' not found",
            "git clone failed: repository not found or not accessible",
        ),
        (
            "fatal: unable to access 'https://git.internal.example/r.git/': Could not resolve host: git.internal.example",
            "git clone failed: the repository host could not be reached",
        ),
        ("fatal: something else entirely", "git clone failed"),
    ];
    for (raw, told) in cases {
        let (r, _pod) =
            started_with_init(Some((422, json!({"error": raw, "code": "git_failed"})))).await;
        let now = wait_session(&r, |v| v["state"] == "failed").await;
        assert_eq!(now["error"], format!("git_clone_failed: {told}"), "{now}");
        let all = format!("{now}");
        for leak in [
            "Username",
            "ghp_SECRET",
            "github.com",
            "internal.example",
            "private.git",
        ] {
            assert!(!all.contains(leak), "{leak} leaked: {all}");
        }
    }
}

#[tokio::test]
async fn a_pending_default_branch_leaves_the_session_ready_and_shows_the_warning() {
    let warning = "default_branch_pending: the default branch is now main but the working copy \
                   is on feat and a.sql would be lost or overwritten; commit or discard them, \
                   then restart the session";
    let (r, pod) = started_with_init(Some((
        200,
        json!({"cloned": false, "dbt_version": "1.9.0", "warning": warning}),
    )))
    .await;
    wait_session(&r, |v| v["state"] == "ready" && v["warning"] == warning).await;
    pod.reply("GET /git/status", 200, status_body());
    pod.reply("GET /fs/list", 200, json!({"path":"","entries":[]}));
    let (s, b) = r.call(&r.dev, "GET", "/files", "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, now) = r.get(&r.dev).await;
    assert_eq!(now["state"], "ready", "{now}");
    assert_eq!(now["warning"], warning, "{now}");
}
