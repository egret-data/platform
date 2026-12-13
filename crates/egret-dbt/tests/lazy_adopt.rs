//! A request that reaches a replica which did not start the session: that replica adopts the pod
//! lazily (read-only), or answers `session_not_ready`. Replica A is the rig's own process;
//! replica B is a second session manager and router over the same database. Commands are
//! followed by their owner only, so a command is never finished twice.
mod common;
use axum::http::StatusCode;
use common::pod::*;
use common::rig::*;
use common::Studio;
use serde_json::json;
use sqlx::Row;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

/// `ready_rig_with`, then waits for what the ready session does on its own (the clone at ready,
/// #1172, and the summary poll after it) and forgets it, so a test about what ELSE reaches the pod
/// starts from an empty record and nothing of the session's own is still in flight.
async fn ready_rig_with(launcher: FakeLauncher) -> (Rig, Pod) {
    let (r, pod) = common::pod::ready_rig_with(launcher).await;
    for _ in 0..400 {
        if !pod.calls("POST", "/init").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    for _ in 0..200 {
        r.pcall(&r.dev, "GET", "", "").await;
        if !pod.calls("GET", "/git/status").is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    pod.seen.lock().unwrap().clear();
    (r, pod)
}

fn survivor() -> FakeLauncher {
    FakeLauncher {
        survives: true,
        ..Default::default()
    }
}

/// Replica B: its own launcher (pods survive), pointing at the same pod.
fn replica_b(r: &Rig, launcher: FakeLauncher) -> (axum::Router, Arc<FakeLauncher>) {
    *launcher.endpoint.lock().unwrap() = r.launcher.endpoint.lock().unwrap().clone();
    let launcher = Arc::new(launcher);
    let (router, _mgr) = r.fx.replica(Studio {
        launcher: launcher.clone(),
        provisioner: r.prov.clone(),
        idle: std::time::Duration::from_secs(3600),
    });
    (router, launcher)
}

async fn session_owner(r: &Rig) -> (Uuid, String) {
    let x = sqlx::query("SELECT owner, state FROM dbt.sessions WHERE project_id = $1")
        .bind(r.project)
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap();
    (x.get(0), x.get(1))
}

async fn command_owner(r: &Rig, id: &str) -> Option<Uuid> {
    sqlx::query_scalar("SELECT owner FROM dbt.invocations WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&r.fx.db.pool)
        .await
        .unwrap()
}

fn git_status() -> serde_json::Value {
    json!({"branch":"main","upstream":"origin/main","protected_branch":true,"ahead":0,"behind":0,"changes":[]})
}

#[tokio::test]
async fn replica_b_adopts_the_session_of_a_and_proxies() {
    let (r, pod) = ready_rig_with(survivor()).await;
    pod.reply("GET /git/status", 200, git_status());
    let (router_b, lb) = replica_b(&r, survivor());
    let owner = session_owner(&r).await;
    let path = format!("/projects/{}/session/git/status", r.project);
    for _ in 0..3 {
        let (s, b) = r.fx.send_via(&router_b, "GET", &path, &r.dev, "").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["branch"], "main");
    }
    // The pod was reached with the bearer B rebuilt from the cluster.
    let seen = pod.calls("GET", "/git/status");
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|c| c.auth == "Bearer adopted-bearer"));
    // Adopted once, then cached.
    assert_eq!(lb.adopts.load(Ordering::SeqCst), 1);
    // Read-only: the session is still A's and still ready.
    assert_eq!(session_owner(&r).await, owner);
    assert_eq!(owner.1, "ready");
}

#[tokio::test]
async fn a_failed_adopt_is_a_409_and_backs_off() {
    let (r, pod) = ready_rig_with(survivor()).await;
    pod.reply("GET /git/status", 200, git_status());
    let (router_b, lb) = replica_b(
        &r,
        FakeLauncher {
            survives: true,
            adopt_fails: true,
            ..Default::default()
        },
    );
    let path = format!("/projects/{}/session/git/status", r.project);
    for _ in 0..3 {
        let (s, b) = r.fx.send_via(&router_b, "GET", &path, &r.dev, "").await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert_eq!(b["code"], "session_not_ready");
    }
    // The cluster was asked once; the next two were turned away without asking.
    assert_eq!(lb.adopts.load(Ordering::SeqCst), 1);
    assert!(pod.calls("GET", "/git/status").is_empty());
    // A failed adopt on B does not fail the session for A.
    assert_eq!(session_owner(&r).await.1, "ready");
    let (s, _) = r.pcall(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(s, StatusCode::OK);
}

/// The clone at ready (#1172) does not happen on a replica that did not start the session, so its
/// first file call is the lazy fallback: the same refusals reach the caller as 422 with the code.
#[tokio::test]
async fn the_lazy_clone_of_the_first_call_answers_422_when_the_project_cannot_be_opened() {
    for (code, error) in [
        ("subdirectory_not_found", "no such directory"),
        ("git_failed", "fatal: repository 'x' not found"),
    ] {
        let (r, pod) = ready_rig_with(survivor()).await;
        // A cloned at ready; B never did, and the pod now refuses the project.
        pod.reply("POST /init", 422, json!({"error": error, "code": code}));
        let (router_b, _lb) = replica_b(&r, survivor());
        let path = format!("/projects/{}/session/files", r.project);
        let (s, b) = r.fx.send_via(&router_b, "GET", &path, &r.dev, "").await;
        let want = if code == "git_failed" {
            "git_clone_failed"
        } else {
            code
        };
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(want)),
            "{b}"
        );
        assert_eq!(pod.calls("POST", "/init").len(), 1);
    }
}

#[tokio::test]
async fn a_subprocess_launcher_stays_single_node() {
    let (r, _pod) = ready_rig_with(survivor()).await;
    let (router_b, lb) = replica_b(&r, FakeLauncher::default());
    let path = format!("/projects/{}/session/git/status", r.project);
    let (s, b) = r.fx.send_via(&router_b, "GET", &path, &r.dev, "").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(lb.adopts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_command_is_finished_once_when_both_replicas_see_its_end() {
    let (r, pod) = ready_rig_with(survivor()).await;
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    // The pod already reports the command as cancelled, so A's watcher and B's cancel route
    // both copy the same end.
    pod.reply("GET /invocations/ID", 200, finished("cancelled"));
    pod.reply("POST /invocations/ID/cancel", 200, finished("cancelled"));
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let (router_b, _lb) = replica_b(&r, survivor());
    let cmd_owner = command_owner(&r, &id).await;
    let path = format!("/projects/{}/session/invocations/{id}/cancel", r.project);
    let (s, b) = r.fx.send_via(&router_b, "POST", &path, &r.dev, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    r.wait_status(&r.dev, &id, "cancelled").await;
    // Give the owner's watcher time to poll again after the end.
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    let x = sqlx::query(
        "SELECT status, owner, (SELECT count(*) FROM dbt.invocation_logs WHERE invocation_id = i.id) \
         FROM dbt.invocations i WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&r.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(x.get::<String, _>(0), "cancelled");
    // The command still belongs to the process that started it; B did not take it over.
    assert_eq!(x.get::<Option<Uuid>, _>(1), cmd_owner);
    assert_eq!(x.get::<i64, _>(2), 3, "each log line stored once");
}

#[tokio::test]
async fn a_session_started_again_on_another_pod_is_adopted_afresh() {
    let (r, pod) = ready_rig_with(survivor()).await;
    pod.reply("GET /git/status", 200, git_status());
    let (router_b, lb) = replica_b(&r, survivor());
    let path = format!("/projects/{}/session/git/status", r.project);
    for _ in 0..2 {
        let (s, b) = r.fx.send_via(&router_b, "GET", &path, &r.dev, "").await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    assert_eq!(
        lb.adopts.load(Ordering::SeqCst),
        1,
        "cached for the first pod"
    );
    // The session was stopped and started again elsewhere: the row names a new pod while it is
    // still `ready`. B must not keep talking to the old endpoint and bearer.
    sqlx::query("UPDATE dbt.sessions SET pod_ref = 'pod-restarted' WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    for _ in 0..2 {
        let (s, b) = r.fx.send_via(&router_b, "GET", &path, &r.dev, "").await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    assert_eq!(
        lb.adopts.load(Ordering::SeqCst),
        2,
        "adopted the new pod once"
    );
}

fn manager_b(r: &Rig, launcher: Arc<FakeLauncher>) -> Arc<egret_dbt::SessionManager> {
    r.fx.replica(Studio {
        launcher,
        provisioner: r.prov.clone(),
        idle: std::time::Duration::from_secs(3600),
    })
    .1
}

#[tokio::test]
async fn a_slow_adopt_blocks_only_its_own_session() {
    let (r, _pod) = ready_rig_with(survivor()).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let lb = Arc::new(survivor());
    *lb.adopt_gate.lock().unwrap() = Some(("pod-a".into(), gate.clone()));
    let mgr = manager_b(&r, lb.clone());
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let slow = {
        let mgr = mgr.clone();
        tokio::spawn(async move { mgr.runtime_or_adopt(a, Some("pod-a")).await })
    };
    // A is inside `adopt`.
    while lb.adopts.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    // B is served while A's adopt is still pending.
    let rt = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        mgr.runtime_or_adopt(b, Some("pod-b")),
    )
    .await
    .expect("session B waited for session A's adopt");
    assert_eq!(rt.unwrap().pod_ref, "pod-b");
    assert!(!slow.is_finished());
    gate.notify_one();
    assert_eq!(slow.await.unwrap().unwrap().pod_ref, "pod-a");
}

#[tokio::test]
async fn a_burst_on_one_session_adopts_once() {
    let (r, _pod) = ready_rig_with(survivor()).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let lb = Arc::new(survivor());
    *lb.adopt_gate.lock().unwrap() = Some(("pod-a".into(), gate.clone()));
    let mgr = manager_b(&r, lb.clone());
    let id = Uuid::new_v4();
    let calls: Vec<_> = (0..8)
        .map(|_| {
            let mgr = mgr.clone();
            tokio::spawn(async move { mgr.runtime_or_adopt(id, Some("pod-a")).await })
        })
        .collect();
    while lb.adopts.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    gate.notify_one();
    for c in calls {
        assert_eq!(c.await.unwrap().unwrap().pod_ref, "pod-a");
    }
    assert_eq!(lb.adopts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_session_restarted_on_another_pod_is_adopted_afresh() {
    let (r, _pod) = ready_rig_with(survivor()).await;
    let lb = Arc::new(survivor());
    let mgr = manager_b(&r, lb.clone());
    let id = Uuid::new_v4();
    assert_eq!(
        mgr.runtime_or_adopt(id, Some("pod-1"))
            .await
            .unwrap()
            .pod_ref,
        "pod-1"
    );
    // Cached: no second adopt for the same pod.
    mgr.runtime_or_adopt(id, Some("pod-1")).await.unwrap();
    assert_eq!(lb.adopts.load(Ordering::SeqCst), 1);
    // The row now names another pod: the stale runtime is dropped.
    assert_eq!(
        mgr.runtime_or_adopt(id, Some("pod-2"))
            .await
            .unwrap()
            .pod_ref,
        "pod-2"
    );
    assert_eq!(lb.adopts.load(Ordering::SeqCst), 2);
}

/// A request that lands while the row is still `starting` (the state flips to `ready` a moment
/// later) is turned away, but must not drop the runtime this replica holds: with a subprocess
/// launcher nothing can rebuild it, so every later request would be `session_not_ready`.
#[tokio::test]
async fn a_request_during_starting_does_not_forget_the_runtime() {
    let (r, pod) = ready_rig_with(FakeLauncher::default()).await;
    pod.reply("GET /git/status", 200, git_status());
    let (s, _) = r.pcall(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(s, StatusCode::OK);
    sqlx::query("UPDATE dbt.sessions SET state = 'starting' WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = r.pcall(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "session_not_ready");
    sqlx::query("UPDATE dbt.sessions SET state = 'ready' WHERE project_id = $1")
        .bind(r.project)
        .execute(&r.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = r.pcall(&r.dev, "GET", "/git/status", "").await;
    assert_eq!(
        s,
        StatusCode::OK,
        "the runtime survived the starting window: {b}"
    );
}
