//! dbt Studio P3 (environments, jobs, schedule, defer): the 24 end-to-end cases of PR #8.
//!
//! BE#3's cases 2-6, 21 and 23 are real tests at the end of the file (23 lives in egret-workflow,
//! tests/routes.rs, because dbt cannot depend on workflow); case 1 stays a skeleton (wall clock).
//! Cases still waiting on a later backend PR are skeletons (`#[ignore = "chờ BE#N: ..."]`, the
//! steps as comments). BE#2's cases (7, 8, 9, 10, 11, 18, 19, 20, 24) are real tests at the end of
//! the file, against a real database and the real Cedar PDP. They need `DATABASE_URL`.
//!
//! BE#1 CRUD environments/jobs, validate-schedule, permissions, audit. BE#2 ephemeral runner,
//! manual run, logs, artifacts, cancel, timeout. BE#3 workflow plugin, hidden flow, overlap,
//! concurrency. BE#4 defer and state. Spec: the P3 spec, "Danh sách 24 case e2e".
//! Seven permissions: dbt:environment:read/manage/set_run_as, dbt:job:read/manage/run, dbt:run:read.
#[allow(unused)]
mod common;

// ---- Lịch chạy ----
/// 1. Job cron mỗi phút trên stack demo: tạo run đúng giờ, `triggered_by.kind=schedule`, SHA đúng.
#[test]
#[ignore = "needs the real workflow scheduler ticking on the wall clock (a minute) on the demo stack; the schedule-to-run path is covered piecewise by cases 4/5/21 here and by egret-workflow tests/dbt_managed.rs"]
fn case_01_schedule_cron_every_minute_creates_run_on_time() {
    // 1. tạo env production + job `*/1 * * * *` (steps: `dbt build`), bật job
    // 2. đợi tối đa 90s; GET /jobs/{job}/runs
    // 3. assert có >= 1 run, run.triggered_by.kind == "schedule"
    // 4. assert run.git_sha == SHA đầu nhánh của env (git ls-remote)
    // 5. assert run.queued_at gần mốc phút tròn (lệch < 5s)
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

// ---- Chồng chéo và song song ----
// ---- Cancel và timeout ----
// ---- Defer và state ----
/// 12. Chưa có run prod thành công: `no_deferral_state`, job có `defer_to` lỗi rõ, không chạy trần.
#[test]
#[ignore = "chờ BE#4 (defer/state)"]
fn case_12_deferral_without_prod_state_fails_with_no_deferral_state() {
    // 1. env production chưa có run success; job staging defer_to production
    // 2. chạy job; assert run error với mã no_deferral_state
    // 3. assert không có invocation nào chạy `dbt` không có --defer
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

/// 13. Run prod `error`/`cancelled` không ghi đè state; chỉ `success` cập nhật `state {run_id, at}`.
#[test]
#[ignore = "chờ BE#4 (defer/state)"]
fn case_13_only_successful_prod_run_updates_state() {
    // 1. run success R1 -> env.state.run_id == R1
    // 2. run error R2, run cancelled R3 -> state vẫn R1
    // 3. run success R4 -> state == R4, `at` mới hơn
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

/// 14. `state:modified+` chỉ chọn model đổi; relation chưa đổi defer sang schema prod (kiểm SQL).
#[test]
#[ignore = "chờ BE#4 (defer/state)"]
fn case_14_state_modified_selects_only_changed_models_and_defers_unchanged_relations() {
    // 1. prod run success; sửa 1 model trong staging
    // 2. job `dbt build --select state:modified+` với defer_to prod
    // 3. assert chỉ model đổi và hậu duệ chạy
    // 4. assert compiled SQL ref tới model không đổi trỏ schema prod
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

/// 15. Manifest hỏng hoặc quá lớn: lỗi rõ, không treo.
#[test]
#[ignore = "chờ BE#4 (defer/state)"]
fn case_15_corrupt_or_oversized_manifest_fails_clearly_without_hanging() {
    // 1. ghi manifest không phải JSON vào state; rồi manifest vượt giới hạn kích thước
    // 2. chạy job defer_to env đó
    // 3. assert run error trong thời gian ngắn, error một dòng nêu lý do, không treo running
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

/// 16. Environment khác project/workspace: không đọc được state (404).
#[test]
#[ignore = "chờ BE#4 (defer/state); cần cả BE#1"]
fn case_16_state_of_other_project_or_workspace_is_not_readable() {
    // 1. tạo env ở project P2 và ở workspace W2
    // 2. GET /environments/{env}/state bằng id đó qua đường project P1 / workspace W1
    // 3. assert 404 cho cả hai, body không lộ run_id hay thời gian
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

// ---- Quyền và cách ly ----
/// 17. Ma trận 7 quyền P3 × (`ws_admin`, `dbt:develop`, `dbt:read`, user workspace khác): đúng 200/403/404.
#[test]
#[ignore = "chờ BE#1 (CRUD env/job + validate-schedule + quyền)"]
fn case_17_permission_matrix_for_the_seven_p3_permissions() {
    // 1. 7 quyền: dbt:environment:read/manage/set_run_as, dbt:job:read/manage/run, dbt:run:read
    // 2. với từng vai trò gọi endpoint tương ứng (GET/POST/PATCH/DELETE env, job, run, cancel, logs, artifacts)
    // 3. assert ws_admin 200; dbt:read chỉ đọc nếu có quyền read tương ứng, còn lại 403
    // 4. assert user workspace khác nhận 404; mỗi quyền ngụ ý dbt:read (thiếu dbt:read thì 403 dù có quyền mới)
    // 5. đổi role qua API (không SQL thô) để Cedar biên dịch lại
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

/// 22. Xoá env còn job: 409 `environment_has_jobs`.
#[test]
#[ignore = "chờ BE#1 (CRUD env/job + validate-schedule + quyền)"]
fn case_22_deleting_environment_with_jobs_returns_409_environment_has_jobs() {
    // 1. env có 1 job
    // 2. DELETE /environments/{env} -> 409 code environment_has_jobs
    // 3. xoá job rồi DELETE env -> 2xx
    unimplemented!("waiting on the backend PR named in the ignore reason");
}

// ============================ BE#2: runner, cancel, timeout, logs, artifacts ============================

use axum::http::StatusCode;
use common::{engine, only_role, Fixture, User};
use egret_dbt::{
    JobExecutor, JobRunner, LogLine, ProcessJobExecutor, RunPlanRow, RunRepo, Started, StepEnd,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

/// `reconcile` takes ONE advisory lock for the whole database (`dbt-job-flows-reconcile`), and the
/// tests share a database: two of them reconciling at once make one of them a replica that does
/// not hold the lock (it touches nothing and answers 0). Every test that reconciles holds this
/// first, so they run one after the other whatever `--test-threads` says.
static RECONCILE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
use uuid::Uuid;

/// A pod that is a few counters. A command containing `slow` waits for a cancel or its deadline.
#[derive(Default)]
struct FakeExec {
    started: Mutex<Vec<Uuid>>,
    live: Mutex<Vec<String>>,
    stopped: Mutex<Vec<String>>,
    tokens: Mutex<Vec<String>>,
    cancel: Notify,
    /// `start` never returns (a clone of a huge repository, a stuck registry).
    hang_start: std::sync::atomic::AtomicBool,
    /// `start` takes this long (ms) before it returns.
    start_delay_ms: std::sync::atomic::AtomicU64,
    abandoned: Mutex<Vec<Uuid>>,
}

#[async_trait::async_trait]
impl JobExecutor for FakeExec {
    async fn start(&self, run: &RunPlanRow, _git_ref: &str) -> Result<Started, String> {
        self.started.lock().unwrap().push(run.id);
        if self.hang_start.load(std::sync::atomic::Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let delay = self
            .start_delay_ms
            .load(std::sync::atomic::Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let pod = format!("pod-{}", run.id);
        self.live.lock().unwrap().push(pod.clone());
        Ok(Started {
            pod_ref: pod,
            git_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        })
    }
    async fn run_step(
        &self,
        _pod: &str,
        _i: usize,
        command: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        let token = engine["token"].as_str().unwrap_or("").to_string();
        self.tokens.lock().unwrap().push(token.clone());
        // The pod would echo its environment by mistake: the runner must scrub the token.
        let _ = logs.send(("info".into(), format!("running {command} as token {token}")));
        if command.contains("spam") {
            for i in 0..50 {
                let _ = logs.send(("info".into(), format!("line {i} {}", "x".repeat(100))));
            }
        }
        if command.contains("fail") {
            return StepEnd::Failed("dbt exited with status 1".into());
        }
        if command.contains("slow") {
            tokio::select! {
                _ = self.cancel.notified() => StepEnd::Cancelled,
                _ = tokio::time::sleep(timeout) => StepEnd::TimedOut,
            }
        } else {
            StepEnd::Success
        }
    }
    async fn artifact(&self, _pod: &str, name: &str) -> Option<Vec<u8>> {
        matches!(name, "manifest.json" | "run_results.json")
            .then(|| format!(r#"{{"artifact":"{name}"}}"#).into_bytes())
    }
    async fn abandon(&self, run: &RunPlanRow) {
        self.abandoned.lock().unwrap().push(run.id);
    }
    async fn cancel(&self, _pod: &str) {
        self.cancel.notify_one();
    }
    async fn stop(&self, pod: &str) {
        self.live.lock().unwrap().retain(|p| p != pod);
        self.stopped.lock().unwrap().push(pod.to_string());
    }
    async fn pods(&self) -> Vec<String> {
        self.live.lock().unwrap().clone()
    }
}

struct E2e {
    fx: Fixture,
    admin: User,
    project: Uuid,
    exec: Arc<FakeExec>,
}

async fn project_in(fx: &Fixture, admin: &User) -> Uuid {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                      "engine_database_id": eng, "dev_catalog": "dbt_dev"});
    let (s, p) = fx
        .send_json("POST", "/projects", Some(admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

async fn setup() -> E2e {
    let exec = Arc::new(FakeExec::default());
    let fx = Fixture::with_executor(exec.clone()).await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let project = project_in(&fx, &admin).await;
    E2e {
        fx,
        admin,
        project,
        exec,
    }
}

impl E2e {
    fn p(&self, rest: &str) -> String {
        format!("/projects/{}{rest}", self.project)
    }
    async fn call(&self, m: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(m, &self.p(rest), Some(who), true, &body.to_string())
            .await
    }
    async fn env(&self, name: &str) -> String {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                &self.admin,
                json!({"name": name, "deployment_type": "staging",
                  "target_catalog": "analytics", "target_schema": name}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }
    async fn job(&self, env: &str, name: &str, steps: Value, on_overlap: &str) -> String {
        let (s, j) = self
            .call(
                "POST",
                "/jobs",
                &self.admin,
                json!({"name": name, "environment_id": env,
                  "steps": steps, "on_overlap": on_overlap, "timeout_s": 60}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{j}");
        j["id"].as_str().unwrap().to_string()
    }
    async fn run(&self, job: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.call("POST", &format!("/jobs/{job}/run"), who, body)
            .await
    }
    async fn get_run(&self, run: &str) -> Value {
        self.call("GET", &format!("/runs/{run}"), &self.admin, json!({}))
            .await
            .1
    }
    async fn wait(&self, run: &str, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let r = self.get_run(run).await;
            if f(&r) {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "run {run} never reached {what}: {}",
            self.get_run(run).await
        );
    }
    async fn wait_status(&self, run: &str, status: &str) -> Value {
        self.wait(run, status, |r| r["status"] == status).await
    }
}

/// 7. Two clicks at once: one run, one pod; the other click is refused as an overlap.
#[tokio::test]
async fn case_07_double_click_run_creates_one_run_and_one_pod() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "daily", json!(["build --select slow_model"]), "skip")
        .await;
    let (a, b) = tokio::join!(
        c.run(&job, &c.admin, json!({})),
        c.run(&job, &c.admin, json!({}))
    );
    let mut codes = [a.0.as_u16(), b.0.as_u16()];
    codes.sort();
    assert_eq!(codes, [202, 409], "{a:?} {b:?}");
    let loser = if a.0 == StatusCode::CONFLICT {
        &a.1
    } else {
        &b.1
    };
    assert_eq!(loser["code"], "job_overlap_skipped");
    let winner = if a.0 == StatusCode::ACCEPTED {
        &a.1
    } else {
        &b.1
    };
    let run = winner["id"].as_str().unwrap();
    c.wait(run, "pod up", |_| !c.exec.live.lock().unwrap().is_empty())
        .await;
    let (_, page) = c.call("GET", "/runs", &c.admin, json!({})).await;
    assert_eq!(
        page["items"].as_array().unwrap().len(),
        1,
        "exactly one run row"
    );
    assert_eq!(c.exec.started.lock().unwrap().len(), 1, "exactly one pod");
    c.call("POST", &format!("/runs/{run}/cancel"), &c.admin, json!({}))
        .await;
}

/// 8. Cancel while running: pod removed, run `cancelled`, the next step never runs, nothing is
/// published (no artifacts, no state).
#[tokio::test]
async fn case_08_cancel_running_run_removes_pod_and_does_not_publish_state() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(
            &env,
            "two",
            json!(["build --select slow_a", "test"]),
            "skip",
        )
        .await;
    let (s, r) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let run = r["id"].as_str().unwrap().to_string();
    c.wait(&run, "step 0 running", |r| {
        r["steps"][0]["status"] == "running"
    })
    .await;
    let (s, cancelled) = c
        .call("POST", &format!("/runs/{run}/cancel"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["status"], "cancelled");
    let done = c
        .wait(&run, "pod removed", |_| {
            c.exec.live.lock().unwrap().is_empty()
        })
        .await;
    assert_eq!(done["status"], "cancelled");
    assert_eq!(done["steps"][1]["status"], "cancelled", "step 2 never ran");
    assert_eq!(done["steps"][1]["invocation_id"], Value::Null);
    assert_eq!(
        done["artifacts"],
        json!([]),
        "a cancelled run publishes nothing"
    );
    assert_eq!(
        c.exec.tokens.lock().unwrap().len(),
        1,
        "only step 1 got a token"
    );
    let (s, again) = c
        .call("POST", &format!("/runs/{run}/cancel"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{again}");
}

/// 9. Cancel while queued: no pod is ever made for it.
#[tokio::test]
async fn case_09_cancel_queued_run_never_creates_a_pod() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "q", json!(["build --select slow_a"]), "queue")
        .await;
    let (_, a) = c.run(&job, &c.admin, json!({})).await;
    let a = a["id"].as_str().unwrap().to_string();
    c.wait_status(&a, "running").await;
    let (s, b) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(
        (s, &b["status"]),
        (StatusCode::ACCEPTED, &json!("queued")),
        "{b}"
    );
    let b = b["id"].as_str().unwrap().to_string();
    let (s, x) = c
        .call("POST", &format!("/runs/{b}/cancel"), &c.admin, json!({}))
        .await;
    assert_eq!(
        (s, &x["status"]),
        (StatusCode::OK, &json!("cancelled")),
        "{x}"
    );
    c.call("POST", &format!("/runs/{a}/cancel"), &c.admin, json!({}))
        .await;
    c.wait(&a, "pod removed", |_| {
        c.exec.live.lock().unwrap().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await; // room for a wrong start of B
    let started = c.exec.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1, "only A got a pod: {started:?}");
    assert_eq!(c.get_run(&b).await["status"], "cancelled");
}

/// A local git repository with one commit, a fake `dbt` script and a project that points at it.
struct Proc {
    c: E2e,
    root: std::path::PathBuf,
    sha: String,
}

fn sh(dir: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new(args[0])
        .args(&args[1..])
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .expect("run");
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

async fn proc_setup(max_timeout: Option<Duration>) -> (Proc, Arc<ProcessJobExecutor>) {
    let root = std::env::temp_dir().join(format!("egret-be2-{}", Uuid::new_v4().simple()));
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, &["git", "init", "-q", "-b", "main"]);
    std::fs::write(repo.join("dbt_project.yml"), "name: shop\n").unwrap();
    sh(&repo, &["git", "add", "."]);
    sh(&repo, &["git", "commit", "-q", "-m", "init"]);
    let sha = sh(&repo, &["git", "rev-parse", "HEAD"]);
    // The fake `dbt`: `run` leaves a background child (its pid in a file) and waits for it;
    // anything else writes artifacts and succeeds.
    let script = root.join("fake-dbt");
    std::fs::write(&script, format!(
        "#!/bin/sh\necho \"args: $@\"\ncase \"$1\" in\n run) sleep 300 & echo $! > {pid}; wait;;\n *) mkdir -p target; echo '{{\"m\":1}}' > target/manifest.json;;\nesac\n",
        pid = root.join("child.pid").display())).unwrap();
    sh(&root, &["chmod", "+x", script.to_str().unwrap()]);
    let exec = Arc::new(ProcessJobExecutor::new(
        root.join("pods"),
        script.to_str().unwrap(),
    ));
    std::fs::create_dir_all(root.join("pods")).unwrap();
    let mut fx = Fixture::with_executor(exec.clone()).await;
    let _ = &mut fx;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let project = project_in(&fx, &admin).await;
    sqlx::query("UPDATE dbt.projects SET repo_url = $2 WHERE id = $1")
        .bind(project)
        .bind(repo.to_str().unwrap())
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let _ = max_timeout;
    let c = E2e {
        fx,
        admin,
        project,
        exec: Arc::new(FakeExec::default()),
    };
    (Proc { c, root, sha }, exec)
}

fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn read_pid(root: &std::path::Path) -> i32 {
    for _ in 0..100 {
        if let Ok(s) = std::fs::read_to_string(root.join("child.pid")) {
            if let Ok(p) = s.trim().parse() {
                return p;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the step never started its child");
}

/// 10. Timeout: `timed_out`, the whole process group (including a background child) is killed,
/// the pod stand-in (directory) is removed, and the run recorded the commit it checked out.
#[tokio::test]
async fn case_10_timeout_kills_process_group_and_cleans_pod_and_secret() {
    let (p, exec) = proc_setup(None).await;
    // The 60 s floor of a job's timeout applies to API input; the operator cap below it is how a
    // test (or an operator) shortens it.
    let capped = JobRunner::new(
        RunRepo::new(p.c.fx.db.clone()),
        Some(exec.clone()),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(p.c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(p.c.fx.ws.0)
    .with_max_timeout(Duration::from_secs(3));
    let env = p.c.env("stg").await;
    let job = p.c.job(&env, "t", json!(["run"]), "skip").await;
    let job_id: Uuid = job.parse().unwrap();
    let run = match RunRepo::new(p.c.fx.db.clone())
        .create(
            p.c.fx.ws.0,
            p.c.project,
            job_id,
            egret_dbt::Trigger::Api,
            None,
            None,
        )
        .await
        .unwrap()
    {
        egret_dbt::Created::Run(id) => id,
        _ => panic!("overlap"),
    };
    capped.tick().await.unwrap();
    let done =
        p.c.wait(&run.to_string(), "timed_out", |r| {
            r["status"] == "timed_out"
        })
        .await;
    assert_eq!(
        done["git_sha"], p.sha,
        "the run records the commit it checked out"
    );
    assert_eq!(done["steps"][0]["status"], "timed_out");
    let child = read_pid(&p.root).await;
    for _ in 0..40 {
        if !pid_alive(child) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !pid_alive(child),
        "the background child of the step must die with its group"
    );
    for _ in 0..40 {
        if exec.pods().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(exec.pods().await.is_empty(), "the pod stand-in is removed");
    let _ = std::fs::remove_dir_all(&p.root);
}

/// 11. The backend restarts mid-run: the reaper settles the run (`error`, one line), kills what
/// the dead process left running and removes the orphan pod.
#[tokio::test]
async fn case_11_backend_restart_mid_run_reaper_moves_run_to_final_state() {
    let (p, exec) = proc_setup(None).await;
    let env = p.c.env("stg").await;
    let job = p.c.job(&env, "t", json!(["run"]), "skip").await;
    let run = match RunRepo::new(p.c.fx.db.clone())
        .create(
            p.c.fx.ws.0,
            p.c.project,
            job.parse().unwrap(),
            egret_dbt::Trigger::Api,
            None,
            None,
        )
        .await
        .unwrap()
    {
        egret_dbt::Created::Run(id) => id,
        _ => panic!("overlap"),
    };
    // "Process 1": its own runtime, dropped (tasks aborted) once the step is running.
    let url = egret_test_db::url().await.unwrap();
    let pod_root = p.root.clone();
    let ws = p.c.fx.ws.0;
    let exec1 = Arc::new(ProcessJobExecutor::new(
        p.root.join("pods"),
        p.root.join("fake-dbt").to_str().unwrap(),
    ));
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let db = egret_metastore::Db::connect(&url, 2).await.unwrap();
            let r = JobRunner::new(
                RunRepo::new(db.clone()),
                Some(exec1),
                Arc::new(common::FakeTokens),
                egret_dbt::EngineDirectory::new(db),
                egret_audit::AuditSink::new(64).0,
            )
            .for_workspace(ws);
            r.tick().await.unwrap();
            read_pid(&pod_root).await;
        });
        rt.shutdown_background();
    })
    .join()
    .unwrap();
    let child = read_pid(&p.root).await;
    assert!(
        pid_alive(child),
        "the orphan keeps running after the 'crash'"
    );
    assert_eq!(p.c.get_run(&run.to_string()).await["status"], "running");
    // "Process 2".
    let reaper = JobRunner::new(
        RunRepo::new(p.c.fx.db.clone()),
        Some(exec.clone()),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(p.c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(p.c.fx.ws.0)
    .with_lease(Duration::from_millis(400));
    // Process 1 stopped beating when it died; the lease runs out, and only then is the run
    // anybody's to reap (a replica that is alive keeps its runs, see R1).
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(reaper.reap().await.unwrap(), 1);
    let r = p.c.get_run(&run.to_string()).await;
    assert_eq!(r["status"], "error");
    assert!(r["error"].as_str().unwrap().contains("restarted"), "{r}");
    assert_eq!(r["error"].as_str().unwrap().lines().count(), 1);
    for _ in 0..40 {
        if !pid_alive(child) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !pid_alive(child),
        "the reaper kills the orphan's process group"
    );
    assert!(exec.pods().await.is_empty(), "the orphan pod is removed");
    let _ = std::fs::remove_dir_all(&p.root);
}

/// 18. With only `dbt:job:run` a run starts, but overriding the git ref or the steps is refused;
/// `dbt:job:manage` may override.
#[tokio::test]
async fn case_18_run_with_only_job_run_cannot_override_git_ref_or_steps() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "queue").await;
    let runner = c.fx.member(&only_role("dbt:job:run")).await;
    let (s, r) = c.run(&job, &runner, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let (s, b) = c.run(&job, &runner, json!({"git_ref": "other"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = c
        .run(&job, &runner, json!({"steps": ["build --select x"]}))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, o) = c
        .run(
            &job,
            &c.admin,
            json!({"git_ref": "release/1", "steps": ["test"]}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{o}");
    assert_eq!(
        o["steps"][0]["command"], "test",
        "the override is what the run executes"
    );
    let (s, b) = c
        .run(&job, &c.admin, json!({"git_ref": "--upload-pack=x"}))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an invalid ref is refused: {b}");
}

/// 19. A run id guessed in another workspace is a 404 for the run, its logs and its artifacts.
#[tokio::test]
async fn case_19_guessed_run_id_in_other_workspace_returns_404_for_logs_and_artifacts() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let (_, r) = c.run(&job, &c.admin, json!({})).await;
    let run = r["id"].as_str().unwrap().to_string();
    c.wait_status(&run, "success").await;
    // Same-workspace reads work.
    let (s, _) = c
        .call(
            "GET",
            &format!("/runs/{run}/artifacts/manifest.json"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);

    let fx2 = Fixture::with_executor(Arc::new(FakeExec::default())).await;
    fx2.set_feature(true).await;
    let admin2 = fx2.member("ws_admin").await;
    let project2 = project_in(&fx2, &admin2).await;
    for rest in [
        format!("/runs/{run}"),
        format!("/runs/{run}/steps/0/logs"),
        format!("/runs/{run}/artifacts/manifest.json"),
    ] {
        // The project of the other workspace, the run of this one.
        let (s, body) = fx2
            .send_json(
                "GET",
                &format!("/projects/{project2}{rest}"),
                Some(&admin2),
                true,
                "{}",
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}: {body}");
        assert!(
            !body.to_string().contains("manifest"),
            "no key in the body: {body}"
        );
        // And through the first workspace's project id from the second workspace's route.
        let (s, _) = fx2
            .send_json(
                "GET",
                &format!("/projects/{}{rest}", c.project),
                Some(&admin2),
                true,
                "{}",
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}");
    }
}

/// 20. Run-as: a principal that stops being usable fails the next run clearly; its token is
/// never in a log or an audit row.
#[tokio::test]
async fn case_20_run_as_principal_disabled_fails_clearly_and_token_never_leaks() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let (_, r) = c.run(&job, &c.admin, json!({})).await;
    let run = r["id"].as_str().unwrap().to_string();
    c.wait_status(&run, "success").await;
    let token = c.exec.tokens.lock().unwrap()[0].clone();
    assert!(
        token.starts_with("TEST-SERVICE-JWT"),
        "the run used the service principal: {token}"
    );
    let (_, log) = c
        .call(
            "GET",
            &format!("/runs/{run}/steps/0/logs"),
            &c.admin,
            json!({}),
        )
        .await;
    let _ = log;
    let page =
        c.fx.get_text(
            &format!("/projects/{}/runs/{run}/steps/0/logs", c.project),
            &c.admin,
        )
        .await;
    assert!(page.1.contains("running build as token ***"), "{}", page.1);
    assert!(
        !page.1.contains(&token),
        "the token is redacted from the log"
    );
    let events = format!("{:?}", c.fx.drain_audit().await);
    assert!(!events.contains(&token), "the token is not in an audit row");

    common::disable_principal(&format!("svc_dbt_{}_stg", c.fx.slug));
    let (_, r2) = c.run(&job, &c.admin, json!({})).await;
    let run2 = r2["id"].as_str().unwrap().to_string();
    let done = c.wait_status(&run2, "error").await;
    assert!(
        done["error"]
            .as_str()
            .unwrap()
            .contains("principal_inactive"),
        "{done}"
    );
    assert_eq!(
        c.exec.tokens.lock().unwrap().len(),
        1,
        "no token was minted for the second run"
    );
    // The run row turns `error` before the driver has removed the pod: wait for the removal.
    for _ in 0..100 {
        if c.exec.live.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        c.exec.live.lock().unwrap().is_empty(),
        "the pod of the failed run is removed"
    );
}

/// 24. Audit: a row for each run action, with the actor and the run; no token, no variable value,
/// no manifest content in any of them.
#[tokio::test]
async fn case_24_audit_rows_exist_for_each_action_and_hold_no_secrets() {
    let c = setup().await;
    let (s, e) = c
        .call("POST", "/environments", &c.admin, json!({"name": "stg", "deployment_type": "staging",
              "target_catalog": "a", "target_schema": "s", "env_vars": {"DBT_MARKER": "marker-value-9f3"}}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env = e["id"].as_str().unwrap().to_string();
    let job = c
        .job(&env, "j", json!(["build --select slow_a"]), "skip")
        .await;
    let (_, r) = c.run(&job, &c.admin, json!({})).await;
    let run = r["id"].as_str().unwrap().to_string();
    c.wait(&run, "step running", |r| {
        r["steps"][0]["status"] == "running"
    })
    .await;
    c.call("POST", &format!("/runs/{run}/cancel"), &c.admin, json!({}))
        .await;
    c.wait(&run, "pod removed", |_| {
        c.exec.live.lock().unwrap().is_empty()
    })
    .await;
    let (_, r2) = c.run(&job, &c.admin, json!({"steps": ["build"]})).await;
    c.wait_status(r2["id"].as_str().unwrap(), "success").await;

    let rows = c.fx.drain_audit().await;
    let mut seen = Vec::new();
    for ev in &rows {
        if let egret_audit::AuditEvent::Mutation {
            action,
            resource_type,
            resource_id,
            actor,
            detail,
            ..
        } = ev
        {
            if resource_type == "dbt_run" {
                seen.push((action.clone(), actor.is_some()));
                assert!(resource_id.is_some(), "{action} names its run");
                let d = detail.to_string();
                assert!(
                    !d.contains("marker-value-9f3")
                        && !d.contains("TEST-SERVICE-JWT")
                        && !d.contains("artifact"),
                    "{action}: {d}"
                );
            }
        }
    }
    let has = |a: &str, by_user: bool| seen.iter().any(|(x, u)| x == a && *u == by_user);
    assert!(has("dbt.job.run", true), "{seen:?}");
    assert!(has("dbt.run.cancel", true), "{seen:?}");
    assert!(
        has("dbt.run.start", false),
        "the runner's own rows have no actor: {seen:?}"
    );
    assert!(has("dbt.run.finish", false), "{seen:?}");
    assert_eq!(
        seen.iter().filter(|(a, _)| a == "dbt.run.cancel").count(),
        1,
        "one row per cancel"
    );
    assert_eq!(
        seen.iter().filter(|(a, _)| a == "dbt.job.run").count(),
        2,
        "one row per manual run"
    );
}

// ---- Beyond the 24 cases: list, logs, artifacts, retention ----

#[tokio::test]
async fn runs_list_filters_paginate_and_scope_to_the_project() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job_a = c.job(&env, "a", json!(["build"]), "queue").await;
    let job_b = c.job(&env, "b", json!(["build"]), "queue").await;
    let mut ids = Vec::new();
    for j in [&job_a, &job_a, &job_a, &job_b] {
        let (_, r) = c.run(j, &c.admin, json!({})).await;
        let id = r["id"].as_str().unwrap().to_string();
        c.wait_status(&id, "success").await;
        ids.push(id);
    }
    let (_, all) = c.call("GET", "/runs", &c.admin, json!({})).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 4);
    assert_eq!(all["items"][0]["id"], ids[3], "newest first");
    let (_, only_a) = c
        .call(
            "GET",
            &format!("/runs?job={job_a}&status=success&status=error"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(only_a["items"].as_array().unwrap().len(), 3);
    let (_, none) = c
        .call(
            "GET",
            &format!("/runs?environment={env}&status=cancelled"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(none["items"], json!([]));
    let (s, bad) = c
        .call("GET", "/runs?status=nope", &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    // Cursor pages cover every run once.
    let (_, p1) = c.call("GET", "/runs?limit=3", &c.admin, json!({})).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 3);
    let cur = p1["next_cursor"].as_str().expect("more pages").to_string();
    let (_, p2) = c
        .call(
            "GET",
            &format!("/runs?limit=3&cursor={cur}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert_eq!(p2["next_cursor"], Value::Null);
    let (_, jr) = c
        .call("GET", &format!("/jobs/{job_b}/runs"), &c.admin, json!({}))
        .await;
    assert_eq!(jr["items"].as_array().unwrap().len(), 1);
    // Reading needs `dbt:run:read`.
    let nobody = c.fx.member(&only_role("dbt:job:read")).await;
    let (s, _) = c.call("GET", "/runs", &nobody, json!({})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn step_logs_replay_as_json_and_as_an_event_stream_that_resumes() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let (_, r) = c.run(&job, &c.admin, json!({})).await;
    let run = r["id"].as_str().unwrap().to_string();
    let done = c.wait_status(&run, "success").await;
    assert_eq!(done["git_sha"], "0123456789abcdef0123456789abcdef01234567");
    let names: Vec<_> = done["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["manifest.json", "run_results.json"]);
    assert!(done["artifacts"][0]["size"].as_i64().unwrap() > 0);
    let (s, page) = c
        .call(
            "GET",
            &format!("/runs/{run}/steps/0/logs"),
            &c.admin,
            json!({}),
        )
        .await;
    // Without an Accept header the answer is a stream; the helper sends JSON, so read it as text.
    let _ = (s, page);
    let (s, text) =
        c.fx.get_text(
            &format!("/projects/{}/runs/{run}/steps/0/logs", c.project),
            &c.admin,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert!(text.contains("running build as token ***"), "{text}");
    assert!(
        text.contains("event: end"),
        "a finished step ends the stream: {text}"
    );
    let (_, resumed) =
        c.fx.get_text(
            &format!("/projects/{}/runs/{run}/steps/0/logs?after=1", c.project),
            &c.admin,
        )
        .await;
    assert!(
        !resumed.contains("running build"),
        "after=1 skips the first line: {resumed}"
    );
    let (s, _) = c
        .call(
            "GET",
            &format!("/runs/{run}/steps/9/logs"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, art) = c
        .call(
            "GET",
            &format!("/runs/{run}/artifacts/manifest.json"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(
        (s, &art["artifact"]),
        (StatusCode::OK, &json!("manifest.json"))
    );
    for name in ["catalog.json", "secrets.json", "..%2Fmanifest.json"] {
        let (s, _) = c
            .call(
                "GET",
                &format!("/runs/{run}/artifacts/{name}"),
                &c.admin,
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{name}");
    }
}

#[tokio::test]
async fn retention_keeps_the_newest_finished_runs_of_a_job() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "queue").await;
    let mut ids = Vec::new();
    for _ in 0..4 {
        let (_, r) = c.run(&job, &c.admin, json!({})).await;
        let id = r["id"].as_str().unwrap().to_string();
        c.wait_status(&id, "success").await;
        ids.push(id);
    }
    let repo = RunRepo::new(c.fx.db.clone());
    assert_eq!(repo.retain(job.parse().unwrap(), 2).await.unwrap(), 2);
    let (_, page) = c.call("GET", "/runs", &c.admin, json!({})).await;
    let left: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        left,
        [ids[3].clone(), ids[2].clone()],
        "the newest two stay"
    );
}

/// QA #1021 (round 1): a run's artifact is read from the checked-out repository. A symlink the
/// repository itself contains (`target/catalog.json`, a file dbt does not rewrite on `build`)
/// must not make the runner publish a file from outside the repository.
#[tokio::test]
async fn qa_artifact_symlink_out_of_the_checkout_is_not_published() {
    let (p, exec) = proc_setup(None).await;
    let secret = p.root.join("outside-secret.txt");
    std::fs::write(&secret, "CANARY-outside-the-checkout\n").unwrap();
    let repo = p.root.join("repo");
    std::fs::create_dir_all(repo.join("target")).unwrap();
    std::os::unix::fs::symlink(&secret, repo.join("target/catalog.json")).unwrap();
    sh(&repo, &["git", "add", "-A", "-f", "."]);
    sh(&repo, &["git", "commit", "-q", "-m", "symlink"]);
    let runner = JobRunner::new(
        RunRepo::new(p.c.fx.db.clone()),
        Some(exec.clone()),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(p.c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(p.c.fx.ws.0);
    let env = p.c.env("stg").await;
    let job = p.c.job(&env, "t", json!(["build"]), "skip").await;
    let run = match RunRepo::new(p.c.fx.db.clone())
        .create(
            p.c.fx.ws.0,
            p.c.project,
            job.parse().unwrap(),
            egret_dbt::Trigger::Api,
            None,
            None,
        )
        .await
        .unwrap()
    {
        egret_dbt::Created::Run(id) => id.to_string(),
        _ => panic!("overlap"),
    };
    runner.tick().await.unwrap();
    p.c.wait_status(&run, "success").await;
    let (s, body) =
        p.c.call(
            "GET",
            &format!("/runs/{run}/artifacts/catalog.json"),
            &p.c.admin,
            json!({}),
        )
        .await;
    let _ = std::fs::remove_dir_all(&p.root);
    // the API may hand non-JSON bytes back as null: read what the run stored
    let stored: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT content FROM dbt.job_run_artifacts WHERE run_id = $1 AND name = 'catalog.json'",
    )
    .bind(run.parse::<Uuid>().unwrap())
    .fetch_optional(&p.c.fx.db.pool)
    .await
    .unwrap();
    let stored = stored
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default();
    assert!(
        !stored.contains("CANARY-outside-the-checkout"),
        "the stored artifact is a file from outside the checkout (GET status {s}, {body}): {stored:?}"
    );
}

/// QA #1021 (round 1): two egret replicas share one database (`backend.replicas > 1`). The reaper
/// of the second must not settle a run the first is driving.
#[tokio::test]
async fn qa_reaper_of_another_replica_leaves_a_live_run_alone() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "live", json!(["build --select slow_model"]), "skip")
        .await;
    let (s, r) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let run = r["id"].as_str().unwrap().to_string();
    c.wait(&run, "step 0 running", |r| {
        r["steps"][0]["status"] == "running"
    })
    .await;
    // replica B: same database and pod API, its own memory (an empty `driven` set)
    let other = JobRunner::new(
        RunRepo::new(c.fx.db.clone()),
        Some(c.exec.clone() as Arc<dyn JobExecutor>),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(c.fx.ws.0);
    other.reap().await.unwrap();
    let now = c.get_run(&run).await;
    assert_eq!(
        now["status"], "running",
        "another replica's reaper ended a live run: {now}"
    );
}

// ============================ #1021 review round 2 (R1-R7) ============================

fn replica(c: &E2e, lease: Duration) -> JobRunner {
    JobRunner::new(
        RunRepo::new(c.fx.db.clone()),
        Some(c.exec.clone() as Arc<dyn JobExecutor>),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(c.fx.ws.0)
    .with_lease(lease)
}

async fn queue_run(c: &E2e, job: &str, steps: Option<Vec<String>>) -> Uuid {
    match RunRepo::new(c.fx.db.clone())
        .create(
            c.fx.ws.0,
            c.project,
            job.parse().unwrap(),
            egret_dbt::Trigger::Api,
            None,
            steps.as_deref(),
        )
        .await
        .unwrap()
    {
        egret_dbt::Created::Run(id) => id,
        _ => panic!("overlap"),
    }
}

/// R1: a run whose driver died (no heartbeat for longer than the lease) is settled by whichever
/// replica reaps it, and two replicas reaping at once settle it once.
#[tokio::test]
async fn r1_a_run_with_an_overdue_heartbeat_is_reaped_once_by_any_replica() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select slow_model"]), "skip")
        .await;
    let run = queue_run(&c, &job, None).await;
    let a = replica(&c, Duration::from_secs(60));
    a.tick().await.unwrap();
    c.wait(&run.to_string(), "running", |r| {
        r["steps"][0]["status"] == "running"
    })
    .await;
    // Its driver dies: no beat for ten minutes.
    sqlx::query("UPDATE dbt.job_runs SET heartbeat_at = now() - interval '10 minutes', claimed_by = 'dead' WHERE id = $1")
        .bind(run)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (b, c2) = (
        replica(&c, Duration::from_secs(60)),
        replica(&c, Duration::from_secs(60)),
    );
    let (x, y) = tokio::join!(b.reap(), c2.reap());
    assert_eq!(x.unwrap() + y.unwrap(), 1, "settled exactly once");
    let r = c.get_run(&run.to_string()).await;
    assert_eq!(r["status"], "error", "{r}");
    assert!(r["error"].as_str().unwrap().contains("restarted"), "{r}");
}

/// R1: a run that is driven keeps its lease: reaping again and again, with a lease much shorter
/// than the step, never ends it.
#[tokio::test]
async fn r1_a_driven_run_keeps_its_lease_while_it_runs() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select slow_model"]), "skip")
        .await;
    let run = queue_run(&c, &job, None).await;
    let driver = replica(&c, Duration::from_millis(300));
    driver.tick().await.unwrap();
    c.wait(&run.to_string(), "running", |r| {
        r["steps"][0]["status"] == "running"
    })
    .await;
    let other = replica(&c, Duration::from_millis(300));
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(other.reap().await.unwrap(), 0, "a live run was reaped");
    }
    assert_eq!(c.get_run(&run.to_string()).await["status"], "running");
    driver.cancel(run).await.unwrap();
}

/// R4: the clone counts against the deadline: a start that never returns ends `timed_out` and
/// what it made is removed.
#[tokio::test]
async fn r4_a_start_that_hangs_is_cut_by_the_deadline_and_abandoned() {
    let c = setup().await;
    c.exec
        .hang_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let run = queue_run(&c, &job, None).await;
    let r = replica(&c, Duration::from_secs(60)).with_max_timeout(Duration::from_millis(600));
    r.tick().await.unwrap();
    let done = c
        .wait(&run.to_string(), "timed_out", |r| {
            r["status"] == "timed_out"
        })
        .await;
    assert_eq!(done["error"], "the run timed out");
    c.wait(&run.to_string(), "abandoned", |_| {
        c.exec.abandoned.lock().unwrap().contains(&run)
    })
    .await;
}

/// R4: a cancel interrupts a start that is still going.
#[tokio::test]
async fn r4_cancel_interrupts_a_start_in_progress() {
    let c = setup().await;
    c.exec
        .hang_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let run = queue_run(&c, &job, None).await;
    let r = replica(&c, Duration::from_secs(60));
    r.tick().await.unwrap();
    c.wait(&run.to_string(), "start called", |_| {
        c.exec.started.lock().unwrap().contains(&run)
    })
    .await;
    assert!(r.cancel(run).await.unwrap());
    assert_eq!(c.get_run(&run.to_string()).await["status"], "cancelled");
    c.wait(&run.to_string(), "abandoned", |_| {
        c.exec.abandoned.lock().unwrap().contains(&run)
    })
    .await;
}

/// R4 / QA: a cancel that lands while the pod is starting, and is only seen once `start` has
/// returned (`cancel_requested` after `start`): the run ends cancelled, no step runs, the pod goes.
#[tokio::test]
async fn r4_cancel_requested_right_after_start_removes_the_pod_and_runs_no_step() {
    let c = setup().await;
    c.exec
        .start_delay_ms
        .store(200, std::sync::atomic::Ordering::SeqCst);
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let run = queue_run(&c, &job, None).await;
    let r = replica(&c, Duration::from_secs(60));
    r.tick().await.unwrap();
    // Poll the double directly (no HTTP round trip): the cancel must land inside `start`.
    while !c.exec.started.lock().unwrap().contains(&run) {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(r.cancel(run).await.unwrap());
    c.wait(&run.to_string(), "pod removed", |_| {
        c.exec.live.lock().unwrap().is_empty()
            && (!c.exec.stopped.lock().unwrap().is_empty()
                || c.exec.abandoned.lock().unwrap().contains(&run))
    })
    .await;
    let now = c.get_run(&run.to_string()).await;
    assert_eq!(now["status"], "cancelled", "{now}");
    assert!(c.exec.tokens.lock().unwrap().is_empty(), "no step ran");
}

async fn step_log(c: &E2e, run: Uuid) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT level, message FROM dbt.job_run_step_logs WHERE run_id=$1 AND idx=0 ORDER BY seq",
    )
    .bind(run)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap()
}

/// R5: a step's log is capped, with one "truncated" line; the step itself still succeeds.
#[tokio::test]
async fn r5_a_log_over_the_line_cap_is_truncated_once() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select spam"]), "skip")
        .await;
    let run = queue_run(&c, &job, None).await;
    let r = replica(&c, Duration::from_secs(60)).with_limits(egret_dbt::Limits {
        log_lines: 10,
        log_bytes: 1 << 20,
        artifact_bytes: 1 << 20,
    });
    r.tick().await.unwrap();
    c.wait_status(&run.to_string(), "success").await;
    let log = step_log(&c, run).await;
    // 1 line the fake always sends first + 9 of the spam = 10 kept, then the notice.
    assert_eq!(log.len(), 11, "{log:?}");
    assert_eq!(log[10].0, "warn");
    assert!(log[10].1.contains("log truncated"), "{log:?}");
    assert_eq!(log.iter().filter(|l| l.1.contains("truncated")).count(), 1);
}

#[tokio::test]
async fn r5_a_log_over_the_byte_cap_is_truncated_and_a_long_line_is_cut() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select spam"]), "skip")
        .await;
    let run = queue_run(&c, &job, None).await;
    let r = replica(&c, Duration::from_secs(60)).with_limits(egret_dbt::Limits {
        log_lines: 1000,
        log_bytes: 500,
        artifact_bytes: 1 << 20,
    });
    r.tick().await.unwrap();
    c.wait_status(&run.to_string(), "success").await;
    let log = step_log(&c, run).await;
    let kept: usize = log
        .iter()
        .filter(|l| l.0 != "warn")
        .map(|l| l.1.len())
        .sum();
    assert!(kept <= 500, "{kept} bytes kept");
    assert!(log.last().unwrap().1.contains("log truncated"), "{log:?}");
}

/// R5: an artifact over the cap is not kept (the others are).
#[tokio::test]
async fn r5_an_artifact_over_the_cap_is_not_kept() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let run = queue_run(&c, &job, None).await;
    // The fake's artifacts are about 30 bytes: a 20-byte cap drops them.
    let r = replica(&c, Duration::from_secs(60)).with_limits(egret_dbt::Limits {
        log_lines: 1000,
        log_bytes: 1 << 20,
        artifact_bytes: 20,
    });
    r.tick().await.unwrap();
    let done = c.wait_status(&run.to_string(), "success").await;
    assert_eq!(done["artifacts"], json!([]), "{done}");
}

/// R6: retention never deletes the newest successful run of a job, however many failures follow.
#[tokio::test]
async fn r6_retention_keeps_the_newest_success_behind_newer_failures() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "queue").await;
    let (_, ok) = c.run(&job, &c.admin, json!({})).await;
    let ok = ok["id"].as_str().unwrap().to_string();
    c.wait_status(&ok, "success").await;
    let mut failed = Vec::new();
    for _ in 0..3 {
        let (s, r) = c
            .run(&job, &c.admin, json!({"steps": ["build --select fail"]}))
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{r}");
        let id = r["id"].as_str().unwrap().to_string();
        c.wait_status(&id, "error").await;
        failed.push(id);
    }
    let repo = RunRepo::new(c.fx.db.clone());
    assert_eq!(repo.retain(job.parse().unwrap(), 1).await.unwrap(), 2);
    let (_, page) = c.call("GET", "/runs", &c.admin, json!({})).await;
    let left: Vec<String> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        left,
        [failed[2].clone(), ok],
        "newest finished + newest success"
    );
}

/// R7: `complete` is true only once the page reaches the end of the step's log, also when the
/// step has long ended and the log is longer than a page.
#[tokio::test]
async fn r7_complete_means_the_log_is_read_to_the_end() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let run = queue_run(&c, &job, None).await;
    let repo = RunRepo::new(c.fx.db.clone());
    repo.step_start(run, 0).await.unwrap();
    let lines: Vec<(String, String)> = (0..1500)
        .map(|i| ("info".to_string(), format!("l{i}")))
        .collect();
    repo.append_logs(run, 0, &lines).await.unwrap();
    repo.step_finish(run, 0, egret_dbt_api::DbtRunStatus::Success)
        .await
        .unwrap();
    repo.finish(run, egret_dbt_api::DbtRunStatus::Success, None)
        .await
        .unwrap();
    let (ws, p) = (c.fx.ws.0, c.project);
    let first = repo.logs_after(ws, p, run, 0, 0).await.unwrap();
    assert_eq!(first.lines.len(), 1000);
    assert!(!first.complete, "500 lines are still to come");
    let second = repo
        .logs_after(ws, p, run, 0, first.last_seq)
        .await
        .unwrap();
    assert_eq!(second.lines.len(), 500);
    assert!(second.complete);
    let past = repo
        .logs_after(ws, p, run, 0, second.last_seq)
        .await
        .unwrap();
    assert!(past.lines.is_empty() && past.complete);
}

/// R7: the start of a run is audited with the principal the run acts as.
#[tokio::test]
async fn r7_run_start_audit_names_the_run_as_principal() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let (_, r) = c.run(&job, &c.admin, json!({})).await;
    c.wait_status(r["id"].as_str().unwrap(), "success").await;
    let rows = c.fx.drain_audit().await;
    let start = rows
        .iter()
        .find_map(|ev| match ev {
            egret_audit::AuditEvent::Mutation { action, detail, .. }
                if action == "dbt.run.start" =>
            {
                Some(detail.clone())
            }
            _ => None,
        })
        .expect("dbt.run.start audited");
    assert!(
        start["run_as"]
            .as_str()
            .is_some_and(|p| p.starts_with("svc_dbt_")),
        "{start}"
    );
}

// ============================ BE#3: hidden flow, overlap, concurrency ============================

use egret_dbt_api::ports::{DbtJobPort, JobFlowPort, JobFlowSpec};

/// A flow store in memory: what `egret-bin` gives the dbt routes is the workflow crate's.
#[derive(Default)]
struct FakeFlows {
    flows: Mutex<std::collections::HashMap<(Uuid, Uuid), JobFlowSpec>>,
    syncs: Mutex<usize>,
}

#[async_trait::async_trait]
impl JobFlowPort for FakeFlows {
    async fn sync(&self, spec: &JobFlowSpec) -> egret_core::Result<()> {
        *self.syncs.lock().unwrap() += 1;
        self.flows
            .lock()
            .unwrap()
            .insert((spec.workspace, spec.job), spec.clone());
        Ok(())
    }
    async fn remove(&self, ws: Uuid, job: Uuid) -> egret_core::Result<()> {
        self.flows.lock().unwrap().remove(&(ws, job));
        Ok(())
    }
    async fn existing(&self) -> egret_core::Result<Vec<(Uuid, Uuid)>> {
        Ok(self.flows.lock().unwrap().keys().cloned().collect())
    }
}

async fn setup_flows() -> (E2e, Arc<FakeFlows>) {
    let exec = Arc::new(FakeExec::default());
    let flows = Arc::new(FakeFlows::default());
    let fx = Fixture::with_flows(exec.clone(), flows.clone()).await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let project = project_in(&fx, &admin).await;
    (
        E2e {
            fx,
            admin,
            project,
            exec,
        },
        flows,
    )
}

async fn scheduled_job(c: &E2e, env: &str, name: &str, cron: &str, tz: &str) -> Value {
    let (s, j) = c
        .call(
            "POST",
            "/jobs",
            &c.admin,
            json!({"name": name, "environment_id": env, "steps": ["build"],
                   "schedule": {"cron": cron, "timezone": tz}, "timeout_s": 60}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    j
}

fn flow_of(flows: &FakeFlows, c: &E2e, job: &str) -> Option<JobFlowSpec> {
    flows
        .flows
        .lock()
        .unwrap()
        .get(&(c.fx.ws.0, job.parse().unwrap()))
        .cloned()
}

/// 2. Timezone and cron changes: `validate-schedule` gives 5 fire times, `next_run_at` moves by
/// the offset, a bad cron is refused.
#[tokio::test]
async fn case_02_schedule_timezone_and_cron_change_updates_next_run_and_validate() {
    let (c, flows) = setup_flows().await;
    let (s, v) = c
        .call(
            "POST",
            "/jobs/validate-schedule",
            &c.admin,
            json!({"cron": "0 9 * * *", "timezone": "Asia/Ho_Chi_Minh"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["valid"], true);
    let times: Vec<chrono::DateTime<chrono::Utc>> = v["next_fire_times"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().parse().unwrap())
        .collect();
    assert_eq!(times.len(), 5);
    for t in &times {
        // 09:00 +07 is 02:00 UTC
        assert_eq!(t.format("%H:%M").to_string(), "02:00", "{t}");
    }
    for w in times.windows(2) {
        assert_eq!(w[1] - w[0], chrono::Duration::hours(24));
    }
    let env = c.env("stg").await;
    let job = scheduled_job(&c, &env, "daily", "0 9 * * *", "Asia/Ho_Chi_Minh").await;
    let id = job["id"].as_str().unwrap();
    let before: chrono::DateTime<chrono::Utc> =
        job["next_run_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(before.format("%H:%M").to_string(), "02:00");
    let (s, j) = c
        .call(
            "PATCH",
            &format!("/jobs/{id}"),
            &c.admin,
            json!({"schedule": {"cron": "0 9 * * *", "timezone": "UTC"}}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    let after: chrono::DateTime<chrono::Utc> = j["next_run_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(after.format("%H:%M").to_string(), "09:00");
    assert_eq!(
        flow_of(&flows, &c, id).unwrap().timezone,
        "UTC",
        "the hidden flow follows the timezone"
    );
    let (_, bad) = c
        .call(
            "POST",
            "/jobs/validate-schedule",
            &c.admin,
            json!({"cron": "61 * * * *", "timezone": "UTC"}),
        )
        .await;
    assert_eq!(bad["valid"], false);
    assert!(bad["error"].is_string(), "{bad}");
}

/// 3 (flow level). Disabling a job disables its flow and clears `next_run_at`; enabling again
/// re-enables it. Not covered here: the scheduler's wall-clock behaviour (no backfill is the
/// flow's `recoverMissedSchedules: NONE`, asserted in egret-workflow tests/dbt_managed.rs).
#[tokio::test]
async fn case_03_disabling_job_disables_its_flow_and_enabling_restores_it() {
    let (c, flows) = setup_flows().await;
    let env = c.env("stg").await;
    let job = scheduled_job(&c, &env, "every5", "*/5 * * * *", "UTC").await;
    let id = job["id"].as_str().unwrap();
    assert!(flow_of(&flows, &c, id).unwrap().enabled);
    let (s, j) = c
        .call(
            "PATCH",
            &format!("/jobs/{id}"),
            &c.admin,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{j}");
    assert!(j["next_run_at"].is_null(), "{j}");
    assert!(!flow_of(&flows, &c, id).unwrap().enabled);
    let (_, j) = c
        .call(
            "PATCH",
            &format!("/jobs/{id}"),
            &c.admin,
            json!({"enabled": true}),
        )
        .await;
    assert!(j["next_run_at"].is_string(), "{j}");
    assert!(flow_of(&flows, &c, id).unwrap().enabled);
}

/// 4. Changing the schedule updates the one flow; deleting the job removes it; clearing the
/// schedule removes it; the reconciler drops a flow whose job is gone.
#[tokio::test]
async fn case_04_deleting_job_or_changing_schedule_updates_hidden_flow_without_leftovers() {
    let _serial = RECONCILE.lock().await;
    let (c, flows) = setup_flows().await;
    let env = c.env("stg").await;
    let job = scheduled_job(&c, &env, "j", "*/10 * * * *", "UTC").await;
    let id = job["id"].as_str().unwrap();
    assert_eq!(flow_of(&flows, &c, id).unwrap().cron, "*/10 * * * *");
    c.call(
        "PATCH",
        &format!("/jobs/{id}"),
        &c.admin,
        json!({"schedule": {"cron": "*/15 * * * *", "timezone": "UTC"}}),
    )
    .await;
    assert_eq!(flow_of(&flows, &c, id).unwrap().cron, "*/15 * * * *");
    assert_eq!(flows.flows.lock().unwrap().len(), 1, "no second flow");
    c.call(
        "PATCH",
        &format!("/jobs/{id}"),
        &c.admin,
        json!({"clear_schedule": true}),
    )
    .await;
    assert!(
        flow_of(&flows, &c, id).is_none(),
        "an unscheduled job has no flow"
    );
    let job2 = scheduled_job(&c, &env, "k", "*/10 * * * *", "UTC").await;
    let id2 = job2["id"].as_str().unwrap();
    assert!(flow_of(&flows, &c, id2).is_some());
    let (s, _) = c
        .call("DELETE", &format!("/jobs/{id2}"), &c.admin, json!({}))
        .await;
    assert!(s.is_success());
    assert!(
        flow_of(&flows, &c, id2).is_none(),
        "the flow goes with the job"
    );
    // A flow whose job is gone (a missed delete) is dropped by the reconciler; a scheduled job
    // without a flow gets one.
    flows
        .sync(&JobFlowSpec {
            workspace: c.fx.ws.0,
            job: Uuid::new_v4(),
            cron: "* * * * *".into(),
            timezone: "UTC".into(),
            enabled: true,
            by: None,
        })
        .await
        .unwrap();
    let job3 = scheduled_job(&c, &env, "m", "*/10 * * * *", "UTC").await;
    let id3 = job3["id"].as_str().unwrap();
    flows.remove(c.fx.ws.0, id3.parse().unwrap()).await.unwrap();
    let runner = replica(&c, Duration::from_secs(60));
    egret_dbt::reconcile(&runner, &*flows).await.unwrap();
    // the database is shared with other tests' workspaces: look at this one only
    let keys: Vec<_> = flows
        .flows
        .lock()
        .unwrap()
        .keys()
        .filter(|k| k.0 == c.fx.ws.0)
        .cloned()
        .collect();
    assert_eq!(keys, vec![(c.fx.ws.0, id3.parse().unwrap())], "{keys:?}");
}

/// 5. `on_overlap=skip`: a scheduled start while a run is active records a skipped run (no pod,
/// code `job_overlap_skipped`); the active run is untouched. A manual start gets the 409.
#[tokio::test]
async fn case_05_overlap_skip_marks_new_run_and_leaves_old_untouched() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select slow_model"]), "skip")
        .await;
    let (s, a) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{a}");
    let a = a["id"].as_str().unwrap().to_string();
    c.wait(&a, "running", |r| r["status"] == "running").await;
    let (s, b) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "job_overlap_skipped");

    let port = egret_dbt::ScheduledJobs::new(replica(&c, Duration::from_secs(60)));
    let start = port
        .start_scheduled(
            c.fx.ws.0,
            job.parse().unwrap(),
            flow_execution(&c, "egret.dbt", &format!("job-{job}"), Some("dbt")).await,
        )
        .await
        .unwrap();
    let skipped = match start {
        egret_dbt_api::ports::ScheduledStart::OverlapSkipped(id) => id.to_string(),
        other => panic!("expected a skipped run, got {other:?}"),
    };
    let r = c.get_run(&skipped).await;
    assert_eq!(r["overlap_skipped"], true, "{r}");
    assert_eq!(r["status"], "cancelled", "{r}");
    assert_eq!(r["error"], "job_overlap_skipped", "{r}");
    assert_eq!(r["triggered_by"]["kind"], "schedule", "{r}");
    assert_eq!(
        c.exec.started.lock().unwrap().len(),
        1,
        "no pod for the skipped run"
    );
    assert_eq!(
        c.get_run(&a).await["status"],
        "running",
        "the first run is untouched"
    );
    c.call("POST", &format!("/runs/{a}/cancel"), &c.admin, json!({}))
        .await;
}

/// 6. `max_concurrent_per_workspace`: the extra run stays queued until a slot frees; another
/// workspace is not held back.
#[tokio::test]
async fn case_06_exceeding_max_concurrent_queues_extra_runs_and_other_workspace_unaffected() {
    let c = setup().await;
    let env = c.env("stg").await;
    let mut jobs = Vec::new();
    for n in ["a", "b", "c"] {
        jobs.push(
            c.job(&env, n, json!(["build --select slow_model"]), "skip")
                .await,
        );
    }
    let runner = replica(&c, Duration::from_secs(60)).with_max_concurrent(2);
    let mut runs = Vec::new();
    for j in &jobs {
        runs.push(queue_run(&c, j, None).await.to_string());
    }
    runner.tick().await.unwrap();
    for r in &runs[..2] {
        c.wait(r, "running", |x| x["status"] == "running").await;
    }
    // give the third every chance to start
    for _ in 0..3 {
        runner.tick().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        c.get_run(&runs[2]).await["status"],
        "queued",
        "over the cap"
    );

    // Workspace 2, same database: runs at once with its own cap.
    let exec2 = Arc::new(FakeExec::default());
    let fx2 = Fixture::with_executor(exec2.clone()).await;
    fx2.set_feature(true).await;
    let admin2 = fx2.member("ws_admin").await;
    let project2 = project_in(&fx2, &admin2).await;
    let c2 = E2e {
        fx: fx2,
        admin: admin2,
        project: project2,
        exec: exec2,
    };
    let env2 = c2.env("stg").await;
    let j2 = c2
        .job(&env2, "w2", json!(["build --select slow_model"]), "skip")
        .await;
    let (s, r2) = c2.run(&j2, &c2.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r2}");
    let r2 = r2["id"].as_str().unwrap().to_string();
    c2.wait(&r2, "running", |x| x["status"] == "running").await;

    // A slot frees: the queued run starts.
    c.call(
        "POST",
        &format!("/runs/{}/cancel", runs[0]),
        &c.admin,
        json!({}),
    )
    .await;
    for _ in 0..40 {
        runner.tick().await.unwrap();
        if c.get_run(&runs[2]).await["status"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(c.get_run(&runs[2]).await["status"], "running");
    for r in &runs[1..] {
        c.call("POST", &format!("/runs/{r}/cancel"), &c.admin, json!({}))
            .await;
    }
    c2.call("POST", &format!("/runs/{r2}/cancel"), &c2.admin, json!({}))
        .await;
}

/// 21. The creator of a scheduled job leaves the workspace: the schedule still starts runs, run
/// as the job's principal, and the run is not attributed to the creator.
#[tokio::test]
async fn case_21_job_survives_creator_leaving_workspace() {
    let (c, flows) = setup_flows().await;
    let env = c.env("stg").await;
    let creator = c.fx.member("ws_admin").await;
    let (s, j) =
        c.fx.send_json(
            "POST",
            &c.p("/jobs"),
            Some(&creator),
            true,
            &json!({"name": "nightly", "environment_id": env, "steps": ["build"],
                    "schedule": {"cron": "0 3 * * *", "timezone": "UTC"}, "timeout_s": 60})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let id = j["id"].as_str().unwrap();
    let u: Uuid = j["created_by"].as_str().unwrap().parse().unwrap();
    egret_workspace::members::MemberRepo::new(c.fx.db.clone())
        .remove(c.fx.ws, "user", u)
        .await
        .unwrap();
    assert!(
        flow_of(&flows, &c, id).is_some(),
        "the flow does not depend on its creator"
    );
    let port = egret_dbt::ScheduledJobs::new(replica(&c, Duration::from_secs(60)));
    let run = match port
        .start_scheduled(
            c.fx.ws.0,
            id.parse().unwrap(),
            flow_execution(&c, "egret.dbt", &format!("job-{id}"), Some("dbt")).await,
        )
        .await
        .unwrap()
    {
        egret_dbt_api::ports::ScheduledStart::Queued(r) => r.to_string(),
        other => panic!("expected a queued run, got {other:?}"),
    };
    let done = c.wait_status(&run, "success").await;
    assert_eq!(done["triggered_by"]["kind"], "schedule", "{done}");
    assert!(done["triggered_by"]["user"].is_null(), "{done}");
}

// ============================ #1029 review: reconcile and runnable_job ============================

/// A port whose `sync` fails for one job: the reconciler must go on with the others.
struct FlakyFlows {
    inner: FakeFlows,
    bad: Uuid,
}

#[async_trait::async_trait]
impl JobFlowPort for FlakyFlows {
    async fn sync(&self, spec: &JobFlowSpec) -> egret_core::Result<()> {
        if spec.job == self.bad {
            return Err(egret_core::Error::Internal(anyhow::anyhow!("boom")));
        }
        self.inner.sync(spec).await
    }
    async fn remove(&self, ws: Uuid, job: Uuid) -> egret_core::Result<()> {
        self.inner.remove(ws, job).await
    }
    async fn existing(&self) -> egret_core::Result<Vec<(Uuid, Uuid)>> {
        self.inner.existing().await
    }
}

#[tokio::test]
async fn reconcile_goes_on_after_one_job_fails() {
    let _serial = RECONCILE.lock().await;
    let (c, flows) = setup_flows().await;
    let env = c.env("stg").await;
    let a = scheduled_job(&c, &env, "ra", "*/10 * * * *", "UTC").await;
    let b = scheduled_job(&c, &env, "rb", "*/10 * * * *", "UTC").await;
    let (a, b): (Uuid, Uuid) = (
        a["id"].as_str().unwrap().parse().unwrap(),
        b["id"].as_str().unwrap().parse().unwrap(),
    );
    // both lost their flow (missed writes)
    flows.remove(c.fx.ws.0, a).await.unwrap();
    flows.remove(c.fx.ws.0, b).await.unwrap();
    // whichever comes first in the job list is the one that fails
    for bad in [a, b] {
        let good = if bad == a { b } else { a };
        let flaky = FlakyFlows {
            inner: FakeFlows::default(),
            bad,
        };
        let runner = replica(&c, Duration::from_secs(60));
        let n = egret_dbt::reconcile(&runner, &flaky).await.unwrap();
        let keys: Vec<_> = flaky
            .inner
            .flows
            .lock()
            .unwrap()
            .keys()
            .filter(|k| k.0 == c.fx.ws.0)
            .cloned()
            .collect();
        assert!(keys.contains(&(c.fx.ws.0, good)), "{keys:?}");
        assert!(!keys.contains(&(c.fx.ws.0, bad)), "{keys:?}");
        assert!(n >= 1, "the healthy job is counted");
    }
}

#[tokio::test]
async fn only_one_replica_reconciles_per_pass() {
    let _serial = RECONCILE.lock().await;
    let (c, flows) = setup_flows().await;
    let env = c.env("stg").await;
    let j = scheduled_job(&c, &env, "rl", "*/10 * * * *", "UTC").await;
    let j: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    flows.remove(c.fx.ws.0, j).await.unwrap();
    let other = RunRepo::new(c.fx.db.clone());
    let held = other.try_reconcile_lock().await.unwrap();
    assert!(held.is_some());
    let runner = replica(&c, Duration::from_secs(60));
    assert_eq!(egret_dbt::reconcile(&runner, &*flows).await.unwrap(), 0);
    assert!(
        flow_of(&flows, &c, &j.to_string()).is_none(),
        "a replica that does not hold the lock touches nothing"
    );
    drop(held);
    egret_dbt::reconcile(&runner, &*flows).await.unwrap();
    assert!(flow_of(&flows, &c, &j.to_string()).is_some());
}

#[tokio::test]
async fn runnable_job_is_none_for_a_disabled_job() {
    let (c, _flows) = setup_flows().await;
    let env = c.env("stg").await;
    let j = scheduled_job(&c, &env, "re", "*/10 * * * *", "UTC").await;
    let id = j["id"].as_str().unwrap();
    let repo = RunRepo::new(c.fx.db.clone());
    let jid: Uuid = id.parse().unwrap();
    assert!(repo.runnable_job(c.fx.ws.0, jid).await.unwrap().is_some());
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/jobs/{id}"),
            &c.admin,
            json!({"enabled": false}),
        )
        .await;
    assert!(s.is_success(), "{b}");
    assert!(
        repo.runnable_job(c.fx.ws.0, jid).await.unwrap().is_none(),
        "a switched-off job is not started by its schedule"
    );
}

// ============================ #1029 review 2: who may start a scheduled run ============================

/// An execution of a flow in this workspace, as the workflow engine would record it.
async fn flow_execution(c: &E2e, namespace: &str, flow_id: &str, managed_by: Option<&str>) -> Uuid {
    let flow: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by) \
         VALUES ($1, $2, $3, 'x', '{}', $4) RETURNING id",
    )
    .bind(c.fx.ws.0)
    .bind(namespace)
    .bind(flow_id)
    .bind(managed_by)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO workflow.executions (workspace_id, flow_id, namespace, flow_key, source, state, history) \
         VALUES ($1, $2, $3, $4, 'x', 'CREATED', '[]') RETURNING id",
    )
    .bind(c.fx.ws.0)
    .bind(flow)
    .bind(namespace)
    .bind(flow_id)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap()
}

async fn runs_of(c: &E2e, job: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE job_id = $1")
        .bind(job.parse::<Uuid>().unwrap())
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_scheduled_run_starts_only_from_the_hidden_flow_of_that_job() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let other = c.job(&env, "k", json!(["build"]), "skip").await;
    let port = egret_dbt::ScheduledJobs::new(replica(&c, Duration::from_secs(60)));
    let ws = c.fx.ws.0;
    let j: Uuid = job.parse().unwrap();

    // A flow a person wrote (not managed), the hidden flow of ANOTHER job, and a flow that only
    // looks like the hidden one (same name, not managed by dbt): none may start `job`.
    let foreign = [
        flow_execution(&c, "team.a", "mine", None).await,
        flow_execution(&c, "egret.dbt", &format!("job-{other}"), Some("dbt")).await,
        flow_execution(&c, "egret.dbt", &format!("job-{job}x"), None).await,
    ];
    for ex in foreign {
        assert!(
            port.start_scheduled(ws, j, ex).await.is_err(),
            "execution {ex} started a run of a job it does not own"
        );
    }
    assert_eq!(runs_of(&c, &job).await, 0, "a refused start recorded a run");

    let own = flow_execution(&c, "egret.dbt", &format!("job-{job}"), Some("dbt")).await;
    assert!(matches!(
        port.start_scheduled(ws, j, own).await.unwrap(),
        egret_dbt_api::ports::ScheduledStart::Queued(_)
    ));
    assert_eq!(runs_of(&c, &job).await, 1);
}
