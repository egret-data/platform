//! dbt Studio P3 (environments, jobs, schedule, defer): the 24 end-to-end cases of PR #8.
//!
//! BE#3's cases 2-6, 21 and 23 are real tests at the end of the file (23 lives in egret-workflow,
//! tests/routes.rs, because dbt cannot depend on workflow); case 1 stays a skeleton (wall clock).
//! BE#4's cases (12-16, and 17 and 22, which BE#1 made possible) are real tests at the end of the
//! file. Case 14's last step (the compiled SQL of an unchanged relation points at the production
//! schema) needs a real dbt and warehouse: the test asserts the manifest staged and the flags dbt is
//! given, and the SQL is verified by hand.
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
// Cases 12-17 and 22 are real tests at the end of the file (BE#4).

// ============================ BE#2: runner, cancel, timeout, logs, artifacts ============================

use axum::http::StatusCode;
use common::{engine, only_role, Fixture, User};
use egret_dbt::{
    JobExecutor, JobRunner, LogLine, ProcessJobExecutor, RunPlanRow, RunRepo, Started, StepEnd,
};
use serde_json::{json, Value};
use std::collections::HashMap;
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
    /// The ref each run was told to check out.
    git_refs: Mutex<Vec<(Uuid, String)>>,
    ended: Mutex<Vec<String>>,
    live: Mutex<Vec<String>>,
    stopped: Mutex<Vec<String>>,
    tokens: Mutex<Vec<String>>,
    /// One cancel signal per pod, never shared between runs: a notification
    /// sent to a pod that is not yet waiting stays queued for that pod only.
    /// `stop` drops the entry once the pod is gone.
    cancels: Mutex<HashMap<String, Arc<Notify>>>,
    /// `start` never returns (a clone of a huge repository, a stuck registry).
    hang_start: std::sync::atomic::AtomicBool,
    /// `start` creates its pod before it hangs or waits (as a real one does), and the pod's name is
    /// known from the run id (`planned_pod_ref`).
    create_early: std::sync::atomic::AtomicBool,
    /// `start` takes this long (ms) before it returns.
    start_delay_ms: std::sync::atomic::AtomicU64,
    abandoned: Mutex<Vec<Uuid>>,
    /// Every command a step was given, in order.
    commands: Mutex<Vec<String>>,
    /// (pod, manifest) of every deferral state staged in a pod.
    states: Mutex<Vec<(String, Vec<u8>)>>,
    /// What `manifest.json` holds when set (a corrupt or huge one); else a tiny valid object.
    manifest: Mutex<Option<Vec<u8>>>,
}

#[async_trait::async_trait]
impl JobExecutor for FakeExec {
    async fn put_state(&self, pod: &str, manifest: &[u8]) -> Result<String, String> {
        self.states
            .lock()
            .unwrap()
            .push((pod.to_string(), manifest.to_vec()));
        Ok(format!("/state/{pod}"))
    }
    fn planned_pod_ref(&self, run: &RunPlanRow) -> Option<String> {
        self.create_early
            .load(std::sync::atomic::Ordering::SeqCst)
            .then(|| format!("pod-{}", run.id))
    }
    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> Result<Started, String> {
        self.started.lock().unwrap().push(run.id);
        self.git_refs
            .lock()
            .unwrap()
            .push((run.id, git_ref.to_string()));
        if self.create_early.load(std::sync::atomic::Ordering::SeqCst) {
            self.live.lock().unwrap().push(format!("pod-{}", run.id));
        }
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
        {
            let mut live = self.live.lock().unwrap();
            if !live.contains(&pod) {
                live.push(pod.clone());
            }
        }
        Ok(Started {
            pod_ref: pod,
            git_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        })
    }
    async fn run_step(
        &self,
        pod: &str,
        _i: usize,
        command: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        let cancel = self.cancel_of(pod);
        self.commands.lock().unwrap().push(command.to_string());
        let token = engine["token"].as_str().unwrap_or("").to_string();
        self.tokens.lock().unwrap().push(token.clone());
        // The pod would echo its environment by mistake: the runner must scrub the token.
        let _ = logs.send(("info".into(), format!("running {command} as token {token}")));
        if command.contains("spam") {
            for i in 0..50 {
                let _ = logs.send(("info".into(), format!("line {i} {}", "x".repeat(100))));
            }
        }
        if command.contains("deniedschema") {
            let _ = logs.send((
                "error".into(),
                "trino.exceptions.TrinoUserError: Access Denied: Cannot create schema default.dbt_x"
                    .into(),
            ));
            return StepEnd::Failed("dbt exited with status 1".into());
        }
        if command.contains("denied") {
            let _ = logs.send((
                "error".into(),
                "Access Denied: Cannot access catalog demo_warehouse".into(),
            ));
            return StepEnd::Failed("dbt exited with status 1".into());
        }
        if command.contains("fail") {
            return StepEnd::Failed("dbt exited with status 1".into());
        }
        if command.contains("slow") {
            tokio::select! {
                _ = cancel.notified() => StepEnd::Cancelled,
                _ = tokio::time::sleep(timeout) => StepEnd::TimedOut,
            }
        } else {
            StepEnd::Success
        }
    }
    async fn artifact(&self, _pod: &str, name: &str) -> Option<Vec<u8>> {
        if name == "manifest.json" {
            if let Some(m) = self.manifest.lock().unwrap().clone() {
                return Some(m);
            }
        }
        let docs_ran = self
            .commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| c == "docs generate");
        (matches!(name, "manifest.json" | "run_results.json")
            || (docs_ran && matches!(name, "catalog.json" | "index.html")))
        .then(|| format!(r#"{{"artifact":"{name}"}}"#).into_bytes())
    }
    async fn abandon(&self, run: &RunPlanRow) {
        self.abandoned.lock().unwrap().push(run.id);
    }
    async fn cancel(&self, pod: &str) {
        self.cancel_of(pod).notify_one();
    }
    async fn stop(&self, pod: &str) {
        self.live.lock().unwrap().retain(|p| p != pod);
        self.stopped.lock().unwrap().push(pod.to_string());
        self.cancels.lock().unwrap().remove(pod);
    }
    async fn pods(&self) -> Vec<String> {
        self.live.lock().unwrap().clone()
    }
    async fn ended_pods(&self) -> Vec<String> {
        self.ended.lock().unwrap().clone()
    }
}

impl FakeExec {
    fn cancel_of(&self, pod: &str) -> Arc<Notify> {
        self.cancels
            .lock()
            .unwrap()
            .entry(pod.to_string())
            .or_default()
            .clone()
    }
}

struct E2e {
    fx: Fixture,
    admin: User,
    project: Uuid,
    exec: Arc<FakeExec>,
}

async fn project_in(fx: &Fixture, admin: &User) -> Uuid {
    project_named(fx, admin, "Shop").await
}

async fn project_named(fx: &Fixture, admin: &User, name: &str) -> Uuid {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({"name": name, "repo_url": "https://git.example.test:1/acme/shop.git",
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
    /// The project's production environment: the only kind whose runs are deferral state.
    async fn prod_env(&self) -> String {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                &self.admin,
                json!({"name": "prod", "deployment_type": "production",
                  "target_catalog": "analytics", "target_schema": "prod"}),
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
    async fn job_defer(&self, env: &str, name: &str, steps: Value, defer: Value) -> String {
        let (s, j) = self
            .call(
                "POST",
                "/jobs",
                &self.admin,
                json!({"name": name, "environment_id": env, "steps": steps,
                  "on_overlap": "queue", "timeout_s": 60, "defer_to": defer}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{j}");
        j["id"].as_str().unwrap().to_string()
    }
    async fn run_ok(&self, job: &str, steps: Option<Value>) -> String {
        let body = steps.map_or(json!({}), |s| json!({"steps": s}));
        let (s, r) = self.run(job, &self.admin, body).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{r}");
        r["id"].as_str().unwrap().to_string()
    }
    async fn state(&self, env: &str) -> (StatusCode, Value) {
        self.call(
            "GET",
            &format!("/environments/{env}/state"),
            &self.admin,
            json!({}),
        )
        .await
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
        "#!/bin/sh\necho \"args: $@\"\nprev=; for a in \"$@\"; do [ \"$prev\" = --state ] && echo \"state: $(cat $a/manifest.json) $(ls -l $a/manifest.json | cut -c1-10)\"; prev=$a; done\ncase \"$1\" in\n run) sleep 300 & echo $! > {pid}; wait;;\n *) mkdir -p target; echo '{{\"m\":1}}' > target/manifest.json;;\nesac\n",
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
    let env = p.c.env("stg").await;
    let job = p.c.job(&env, "t", json!(["run"]), "skip").await;
    let job_id: Uuid = job.parse().unwrap();
    // The limit counts from the moment the run is driven, so under load it can end before dbt
    // has started. Such a run is `timed_out` and the step that never ran is `cancelled`; it is
    // tried again with a longer limit until dbt was running when the limit ended. The first
    // limit always ends early, so that both endings are checked on every machine.
    let mut limits = [1, 3_000, 6_000, 12_000, 24_000]
        .map(Duration::from_millis)
        .into_iter();
    let done = loop {
        let limit = limits.next().expect("dbt never started within the limit");
        // The 60 s floor of a job's timeout applies to API input; the operator cap below it is
        // how a test (or an operator) shortens it.
        let capped = JobRunner::new(
            RunRepo::new(p.c.fx.db.clone()),
            Some(exec.clone()),
            Arc::new(common::FakeTokens),
            egret_dbt::EngineDirectory::new(p.c.fx.db.clone()),
            egret_audit::AuditSink::new(64).0,
        )
        .for_workspace(p.c.fx.ws.0)
        .with_max_timeout(limit);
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
            egret_dbt::Created::Run(id) => id.to_string(),
            _ => panic!("overlap"),
        };
        capped.tick().await.unwrap();
        tokio::time::sleep(limit).await;
        let done =
            p.c.wait(&run, "timed_out", |r| r["status"] == "timed_out")
                .await;
        if p.root.join("child.pid").exists() {
            break done;
        }
        // No child: the step never started, or started and was cut before dbt ran.
        let step = done["steps"][0]["status"].as_str().unwrap();
        if limit < Duration::from_secs(1) {
            assert_eq!(step, "cancelled", "a step that never ran: {done}");
        } else {
            assert!(["cancelled", "timed_out"].contains(&step), "{done}");
        }
    };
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

/// A server that is shutting down takes no new run: its step would never start and the run would
/// be reaped instead of running on another replica.
#[tokio::test]
async fn an_executor_that_is_shutting_down_claims_no_run() {
    let (p, exec) = proc_setup(None).await;
    let env = p.c.env("stg").await;
    let job = p.c.job(&env, "t", json!(["run"]), "skip").await;
    let run = queue_run(&p.c, &job, None).await;
    exec.shutdown().await;
    JobRunner::new(
        RunRepo::new(p.c.fx.db.clone()),
        Some(exec.clone()),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(p.c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(p.c.fx.ws.0)
    .tick()
    .await
    .unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM dbt.job_runs WHERE id = $1")
        .bind(run)
        .fetch_one(&p.c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(status, "queued");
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

/// R1: a run that is driven keeps its lease: reaping again and again, for longer than the lease,
/// never ends it.
///
/// The lease is long (3s, so the heartbeat is every 1s) against what a loaded machine can delay a
/// heartbeat by; a 300ms lease made the test flaky, because a heartbeat task that is scheduled
/// late leaves a lease that really did expire. The loop still runs for longer than the lease, so a
/// driver that never heartbeats would be reaped before it ends.
#[tokio::test]
async fn r1_a_driven_run_keeps_its_lease_while_it_runs() {
    let lease = Duration::from_secs(3);
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select slow_model"]), "skip")
        .await;
    let run = queue_run(&c, &job, None).await;
    let driver = replica(&c, lease);
    driver.tick().await.unwrap();
    c.wait(&run.to_string(), "running", |r| {
        r["steps"][0]["status"] == "running"
    })
    .await;
    let other = replica(&c, lease);
    let from = std::time::Instant::now();
    while from.elapsed() < lease + Duration::from_millis(600) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(other.reap().await.unwrap(), 0, "a live run was reaped");
    }
    assert_eq!(c.get_run(&run.to_string()).await["status"], "running");
    driver.cancel(run).await.unwrap();
}

/// F-C: two replicas. Replica A is still starting a run (its clone is slow); the pod already
/// exists. The reaper of replica B, which lists the pod as old enough and knows nothing of A's
/// in-memory state, must not delete it: the run's pod_ref is in the database from the moment the
/// pod is created.
#[tokio::test]
async fn f_c_another_replicas_reaper_never_deletes_a_pod_that_is_still_starting() {
    let c = setup().await;
    c.exec
        .create_early
        .store(true, std::sync::atomic::Ordering::SeqCst);
    c.exec
        .hang_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let run = queue_run(&c, &job, None).await;
    let a = replica(&c, Duration::from_secs(60));
    a.tick().await.unwrap();
    c.wait(&run.to_string(), "start called", |_| {
        c.exec.started.lock().unwrap().contains(&run)
    })
    .await;
    let pod = format!("pod-{run}");
    assert!(c.exec.live.lock().unwrap().contains(&pod));
    let b = replica(&c, Duration::from_secs(60));
    assert_eq!(b.reap().await.unwrap(), 0);
    assert!(
        !c.exec.stopped.lock().unwrap().contains(&pod),
        "replica B's reaper deleted the pod of a run replica A is still starting"
    );
    assert!(c.exec.live.lock().unwrap().contains(&pod));
    // and a pod nobody owns is still reaped
    c.exec.live.lock().unwrap().push("pod-orphan".into());
    b.reap().await.unwrap();
    assert!(c
        .exec
        .stopped
        .lock()
        .unwrap()
        .contains(&"pod-orphan".to_string()));
    a.cancel(run).await.unwrap();
}

/// `job_runs` names only the pods of job runs. The pods of pull request checks, of a release's
/// manifest and of write-audit-publish builds are job pods too, made by the same executor: the
/// run reaper must leave them to whoever drives them.
#[tokio::test]
async fn the_run_reaper_leaves_pods_that_are_not_job_runs_alone() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "skip").await;
    let finished = queue_run(&c, &job, None).await;
    sqlx::query("UPDATE dbt.job_runs SET status = 'success' WHERE id = $1")
        .bind(finished)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let of_a_finished_run = format!("dbt-j-{}", finished.simple());
    let of_a_check = format!("dbt-j-{}", uuid::Uuid::new_v4().simple());
    c.exec
        .live
        .lock()
        .unwrap()
        .extend([of_a_finished_run.clone(), of_a_check.clone()]);
    replica(&c, Duration::from_secs(60)).reap().await.unwrap();
    let stopped = c.exec.stopped.lock().unwrap().clone();
    assert!(stopped.contains(&of_a_finished_run), "{stopped:?}");
    assert!(
        !stopped.contains(&of_a_check),
        "the reaper stopped a pod that belongs to no job run: {stopped:?}"
    );
    // Its driver died and the cluster ended it at its deadline: nothing runs there any more.
    c.exec.ended.lock().unwrap().push(of_a_check.clone());
    replica(&c, Duration::from_secs(60)).reap().await.unwrap();
    assert!(c.exec.stopped.lock().unwrap().contains(&of_a_check));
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
    // `running` is recorded just before the executor is asked for the pod: wait for run `a`'s
    // pod (the race that made this case flaky), then the skipped run must not have added one.
    for _ in 0..100 {
        if !c.exec.started.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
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
    // `drop` only queues a rollback for the connection's next use, so the lock could still be
    // held when the second pass asks: release it for certain.
    held.unwrap().rollback().await.unwrap();
    egret_dbt::reconcile(&runner, &*flows).await.unwrap();
    assert!(flow_of(&flows, &c, &j.to_string()).is_some());
}

/// Smoke test: after a pass the reconcile lock is free for the next one.
///
/// It does NOT guard the explicit `rollback()` in `reconcile`: with a plain `drop` of the
/// transaction it still passes (sqlx rolls back in the background, so the lock is lost only now
/// and then: QA measured 2 in 3000 passes under heavy load with `drop`, 0 in 12000 with
/// `rollback()`). The explicit rollback is by construction, not proved by this test.
#[tokio::test]
async fn reconcile_passes_leave_the_lock_free_smoke() {
    let _serial = RECONCILE.lock().await;
    let (c, flows) = setup_flows().await;
    let runner = replica(&c, Duration::from_secs(60));
    let other = RunRepo::new(c.fx.db.clone());
    for pass in 0..30 {
        egret_dbt::reconcile(&runner, &*flows).await.unwrap();
        let got = other.try_reconcile_lock().await.unwrap();
        assert!(got.is_some(), "pass {pass} left the reconcile lock held");
        got.unwrap().rollback().await.unwrap();
    }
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

// ============================ BE#4: defer and state ============================

/// 12. No successful production run yet: a job that defers fails with `no_deferral_state`, one
/// line, before any pod exists, and dbt is never run bare.
#[tokio::test]
async fn case_12_deferral_without_prod_state_fails_with_no_deferral_state() {
    let c = setup().await;
    let prod = c.prod_env().await;
    let stg = c.env("stg").await;
    let prod_job = c.job(&prod, "nightly", json!(["build"]), "queue").await;
    for defer in [
        json!({"kind": "environment", "id": prod}),
        json!({"kind": "job", "id": prod_job}),
    ] {
        let name = format!("pr{}", Uuid::new_v4().simple());
        let job = c.job_defer(&stg, &name, json!(["build"]), defer).await;
        let run = c.run_ok(&job, None).await;
        let done = c.wait_status(&run, "error").await;
        let why = done["error"].as_str().unwrap();
        assert!(why.starts_with("no_deferral_state"), "{done}");
        assert!(!why.contains('\n'), "{why}");
    }
    assert!(c.exec.commands.lock().unwrap().is_empty(), "dbt ran bare");
    assert!(c.exec.started.lock().unwrap().is_empty(), "no pod for it");
    // The route says the same, and the environment shows no state.
    let (s, b) = c.state(&prod).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_deferral_state"))
    );
    let (_, e) = c
        .call("GET", &format!("/environments/{prod}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["state"], Value::Null);
}

/// 13. Only a successful run updates the state; an error or a cancelled run leaves it.
#[tokio::test]
async fn case_13_only_successful_prod_run_updates_state() {
    let c = setup().await;
    let prod = c.prod_env().await;
    let job = c.job(&prod, "nightly", json!(["build"]), "queue").await;
    let r1 = c.run_ok(&job, None).await;
    c.wait_status(&r1, "success").await;
    let (s, st) = c.state(&prod).await;
    assert_eq!(s, StatusCode::OK, "{st}");
    assert_eq!(st["run_id"], r1.as_str());
    assert_eq!(st["environment_id"], prod.as_str());
    assert!(st["size"].as_i64().unwrap() > 0, "{st}");
    let (_, e) = c
        .call("GET", &format!("/environments/{prod}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["state"]["run_id"], r1.as_str(), "{e}");
    let at1 = st["at"].as_str().unwrap().to_string();

    let r2 = c.run_ok(&job, Some(json!(["build --select fail"]))).await;
    c.wait_status(&r2, "error").await;
    let r3 = c.run_ok(&job, Some(json!(["build --select slow"]))).await;
    c.wait(&r3, "pod up", |_| !c.exec.live.lock().unwrap().is_empty())
        .await;
    c.call("POST", &format!("/runs/{r3}/cancel"), &c.admin, json!({}))
        .await;
    c.wait_status(&r3, "cancelled").await;
    assert_eq!(
        c.state(&prod).await.1["run_id"],
        r1.as_str(),
        "error/cancelled never overwrite"
    );

    let r4 = c.run_ok(&job, None).await;
    c.wait_status(&r4, "success").await;
    let (_, st) = c.state(&prod).await;
    assert_eq!(st["run_id"], r4.as_str());
    assert!(st["at"].as_str().unwrap() >= at1.as_str(), "{st}");
    let (_, e) = c
        .call("GET", &format!("/environments/{prod}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["state"]["run_id"], r4.as_str(), "{e}");
}

/// 14. A job that defers is given the production manifest and `--defer --state <dir>` on the
/// commands that build or read relations (build, run, test, compile, snapshot; not seed or
/// source freshness; a user cannot write `--defer` or `--state` in a step, the argv check
/// refuses it). NOT verified here: that dbt's `state:modified+` selects only the
/// changed models and compiles unchanged refs to the production schema; that needs a real dbt
/// and a warehouse (checked by hand on the demo stack).
#[tokio::test]
async fn case_14_state_modified_selects_only_changed_models_and_defers_unchanged_relations() {
    let c = setup().await;
    let prod = c.prod_env().await;
    let stg = c.env("stg").await;
    let pj = c.job(&prod, "nightly", json!(["build"]), "queue").await;
    let r = c.run_ok(&pj, None).await;
    c.wait_status(&r, "success").await;
    let want = br#"{"artifact":"manifest.json"}"#.to_vec();
    c.exec.commands.lock().unwrap().clear();
    c.exec.states.lock().unwrap().clear();

    let job = c
        .job_defer(
            &stg,
            "ci",
            json!([
                "seed",
                "build --select state:modified+",
                "test",
                "source freshness"
            ]),
            json!({"kind": "environment", "id": prod}),
        )
        .await;
    let run = c.run_ok(&job, None).await;
    c.wait_status(&run, "success").await;
    let states = c.exec.states.lock().unwrap().clone();
    assert_eq!(states.len(), 1, "staged once");
    assert_eq!(states[0].1, want, "the production manifest, byte for byte");
    let dir = format!("/state/{}", states[0].0);
    assert_eq!(
        *c.exec.commands.lock().unwrap(),
        [
            "seed".to_string(),
            format!("build --select state:modified+ --defer --state {dir}"),
            format!("test --defer --state {dir}"),
            "source freshness".to_string(),
        ]
    );
    // A job that does not defer gets nothing staged and no flags.
    c.exec.commands.lock().unwrap().clear();
    let plain = c.job(&stg, "plain", json!(["build"]), "queue").await;
    let run = c.run_ok(&plain, None).await;
    c.wait_status(&run, "success").await;
    assert_eq!(*c.exec.commands.lock().unwrap(), ["build".to_string()]);
    assert_eq!(c.exec.states.lock().unwrap().len(), 1);
}

/// 15. A corrupt or oversized manifest never becomes state; a job that defers to an environment
/// with nothing else fails in one line instead of hanging, and an older good state stays.
#[tokio::test]
async fn case_15_corrupt_or_oversized_manifest_fails_clearly_without_hanging() {
    let c = setup().await;
    let prod = c.prod_env().await;
    let stg = c.env("stg").await;
    let pj = c.job(&prod, "nightly", json!(["build"]), "queue").await;
    let kind = json!({"kind": "environment", "id": prod});
    let job = c.job_defer(&stg, "ci", json!(["build"]), kind).await;

    // Corrupt: the run itself succeeded, its manifest is not state.
    *c.exec.manifest.lock().unwrap() = Some(b"{not json".to_vec());
    let bad = c.run_ok(&pj, None).await;
    c.wait_status(&bad, "success").await;
    assert_eq!(c.state(&prod).await.0, StatusCode::CONFLICT);
    let run = c.run_ok(&job, None).await;
    let done = tokio::time::timeout(Duration::from_secs(10), c.wait_status(&run, "error"))
        .await
        .expect("did not hang");
    assert!(
        done["error"]
            .as_str()
            .unwrap()
            .starts_with("no_deferral_state"),
        "{done}"
    );
    // Valid JSON that is not an object (an array) is refused too.
    *c.exec.manifest.lock().unwrap() = Some(b"[1,2]".to_vec());
    let arr = c.run_ok(&pj, None).await;
    c.wait_status(&arr, "success").await;
    assert_eq!(c.state(&prod).await.0, StatusCode::CONFLICT);

    // Oversize: a runner with a tiny cap keeps no manifest, so there is no state either.
    *c.exec.manifest.lock().unwrap() =
        Some(format!(r#"{{"pad":"{}"}}"#, "x".repeat(200)).into_bytes());
    let queued = queue_run(&c, &pj, None).await;
    replica(&c, Duration::from_secs(60))
        .with_limits(egret_dbt::Limits {
            log_lines: 1000,
            log_bytes: 1 << 20,
            artifact_bytes: 100,
        })
        .tick()
        .await
        .unwrap();
    c.wait_status(&queued.to_string(), "success").await;
    assert_eq!(c.state(&prod).await.0, StatusCode::CONFLICT);

    // A good state, then a corrupt success: the good one stays.
    *c.exec.manifest.lock().unwrap() = None;
    let good = c.run_ok(&pj, None).await;
    c.wait_status(&good, "success").await;
    *c.exec.manifest.lock().unwrap() = Some(vec![0, 1, 2]);
    let bad2 = c.run_ok(&pj, None).await;
    c.wait_status(&bad2, "success").await;
    assert_eq!(c.state(&prod).await.1["run_id"], good.as_str());
}

/// Retention never deletes the run an environment's state comes from, even when a newer success
/// of the same job (one whose manifest was refused) would otherwise be the only one kept.
#[tokio::test]
async fn retention_keeps_the_run_that_is_the_environments_state() {
    let c = setup().await;
    let prod = c.prod_env().await;
    let job = c.job(&prod, "nightly", json!(["build"]), "queue").await;
    let good = c.run_ok(&job, None).await;
    c.wait_status(&good, "success").await;
    *c.exec.manifest.lock().unwrap() = Some(b"{not json".to_vec());
    let bad = c.run_ok(&job, None).await;
    c.wait_status(&bad, "success").await;
    assert_eq!(c.state(&prod).await.1["run_id"], good.as_str());
    let repo = RunRepo::new(c.fx.db.clone());
    repo.retain(job.parse().unwrap(), 0).await.unwrap();
    assert_eq!(
        c.state(&prod).await.1["run_id"],
        good.as_str(),
        "state survives retention"
    );
    let (s, _) = c
        .call(
            "GET",
            &format!("/runs/{good}/artifacts/manifest.json"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
}

/// 16. The state of an environment of another project or workspace is a 404 that says nothing,
/// for the route and for the session defer.
#[tokio::test]
async fn case_16_state_of_other_project_or_workspace_is_not_readable() {
    let c = setup().await;
    let prod = c.prod_env().await;
    let job = c.job(&prod, "nightly", json!(["build"]), "queue").await;
    let r = c.run_ok(&job, None).await;
    c.wait_status(&r, "success").await;
    assert_eq!(c.state(&prod).await.0, StatusCode::OK);
    let deny = |b: &Value| {
        let t = b.to_string();
        assert!(
            !t.contains(&r) && !t.contains("run_id") && !t.contains("\"at\""),
            "{t}"
        );
    };

    // Another project of the same workspace.
    let p2 = project_named(&c.fx, &c.admin, "Other").await;
    let (s, b) =
        c.fx.send_json(
            "GET",
            &format!("/projects/{p2}/environments/{prod}/state"),
            Some(&c.admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    deny(&b);
    let (s, b) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{p2}/session/defer"),
            Some(&c.admin),
            true,
            &json!({"environment": prod}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    deny(&b);
    // A job of the other project cannot defer to it either.
    let (s, e) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{p2}/environments"),
            Some(&c.admin),
            true,
            &json!({"name": "stg", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "stg"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let stg2 = e["id"].as_str().unwrap().to_string();
    let (s, b) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{p2}/jobs"),
            Some(&c.admin),
            true,
            &json!({"name": "x", "environment_id": stg2, "steps": ["build"],
                    "defer_to": {"kind": "environment", "id": prod}})
            .to_string(),
        )
        .await;
    assert!(s.is_client_error(), "{s} {b}");

    // Another workspace, through its own project and through ours.
    let fx2 = Fixture::with_executor(Arc::new(FakeExec::default())).await;
    fx2.set_feature(true).await;
    let admin2 = fx2.member("ws_admin").await;
    let project2 = project_in(&fx2, &admin2).await;
    for project in [project2, c.project] {
        let (s, b) = fx2
            .send_json(
                "GET",
                &format!("/projects/{project}/environments/{prod}/state"),
                Some(&admin2),
                true,
                "{}",
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
        deny(&b);
    }
}

/// 22. An environment that still has jobs cannot be deleted; once they are gone it can.
#[tokio::test]
async fn case_22_deleting_environment_with_jobs_returns_409_environment_has_jobs() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "queue").await;
    let del = format!("/environments/{env}");
    let (s, b) = c.call("DELETE", &del, &c.admin, json!({})).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("environment_has_jobs")),
        "{b}"
    );
    // A job that only defers to it counts too.
    let other = c.env("other").await;
    let kind = json!({"kind": "environment", "id": env});
    let def = c.job_defer(&other, "d", json!(["build"]), kind).await;
    let (s, _) = c
        .call("DELETE", &format!("/jobs/{job}"), &c.admin, json!({}))
        .await;
    assert!(s.is_success(), "{s}");
    let (s, b) = c.call("DELETE", &del, &c.admin, json!({})).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("environment_has_jobs")),
        "defer: {b}"
    );
    let (s, _) = c
        .call("DELETE", &format!("/jobs/{def}"), &c.admin, json!({}))
        .await;
    assert!(s.is_success());
    let (s, b) = c.call("DELETE", &del, &c.admin, json!({})).await;
    assert!(s.is_success(), "{s} {b}");
}

async fn send_as(
    fx: &Fixture,
    m: String,
    path: String,
    u: &User,
    body: String,
) -> (StatusCode, Value) {
    fx.send_json(&m, &path, Some(u), true, &body).await
}

/// 17. The seven P3 permissions: each opens exactly its routes (and needs `dbt:read` too), the
/// state route included; set_run_as is separate from manage; the session defer needs
/// `dbt:develop`; a viewer and an editor are refused; another workspace gets a 404. Removing a
/// `need`/`require` check, or the `dbt:read` half of it, turns a row red.
#[tokio::test]
async fn case_17_permission_matrix_for_the_seven_p3_permissions() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job(&env, "j", json!(["build"]), "queue").await;
    let r = c.run_ok(&job, None).await;
    c.wait_status(&r, "success").await;
    let routes: Vec<(&str, String, &str, Value)> = vec![
        (
            "GET",
            "/environments".into(),
            "dbt:environment:read",
            json!({}),
        ),
        (
            "GET",
            format!("/environments/{env}"),
            "dbt:environment:read",
            json!({}),
        ),
        (
            "GET",
            format!("/environments/{env}/state"),
            "dbt:environment:read",
            json!({}),
        ),
        (
            "POST",
            "/environments".into(),
            "dbt:environment:manage",
            json!({}),
        ),
        (
            "PATCH",
            format!("/environments/{env}"),
            "dbt:environment:manage",
            json!({}),
        ),
        ("GET", "/jobs".into(), "dbt:job:read", json!({})),
        ("GET", format!("/jobs/{job}"), "dbt:job:read", json!({})),
        ("POST", "/jobs".into(), "dbt:job:manage", json!({})),
        ("PATCH", format!("/jobs/{job}"), "dbt:job:manage", json!({})),
        ("POST", format!("/jobs/{job}/run"), "dbt:job:run", json!({})),
        (
            "POST",
            format!("/runs/{}/cancel", Uuid::new_v4()),
            "dbt:job:run",
            json!({}),
        ),
        ("GET", "/runs".into(), "dbt:run:read", json!({})),
        ("GET", format!("/runs/{r}"), "dbt:run:read", json!({})),
        (
            "GET",
            format!("/runs/{r}/steps/0/logs"),
            "dbt:run:read",
            json!({}),
        ),
        (
            "GET",
            format!("/runs/{r}/artifacts/manifest.json"),
            "dbt:run:read",
            json!({}),
        ),
    ];
    let mut only = std::collections::BTreeMap::new();
    let mut noread = std::collections::BTreeMap::new();
    for p in common::DEPLOY_PERMS {
        only.insert(p, c.fx.member(&only_role(p)).await);
        noread.insert(p, c.fx.member(&common::noread_role(p)).await);
    }
    let viewer = c.fx.member("ws_viewer").await;
    let editor = c.fx.member("ws_editor").await;
    macro_rules! send {
        ($m:expr, $p:expr, $u:expr, $b:expr) => {
            send_as(&c.fx, $m.to_string(), $p, $u, $b.to_string())
        };
    }
    for (m, rest, perm, body) in &routes {
        let path = c.p(rest);
        let (s, b) = send!(m, path.clone(), &only[perm], body).await;
        assert_ne!(s, StatusCode::FORBIDDEN, "{m} {rest} with {perm}: {b}");
        let (s, _) = send!(m, path.clone(), &noread[perm], body).await;
        assert_eq!(
            s,
            StatusCode::FORBIDDEN,
            "{m} {rest}: {perm} without dbt:read"
        );
        for other in common::DEPLOY_PERMS.iter().filter(|o| *o != perm) {
            let (s, _) = send!(m, path.clone(), &only[other], body).await;
            assert_eq!(
                s,
                StatusCode::FORBIDDEN,
                "{m} {rest}: {other} is not {perm}"
            );
        }
        // M2: a developer sees environments, jobs and run history (like dbt Cloud) and nothing
        // that changes them or starts a run.
        let editor_reads = matches!(
            *perm,
            "dbt:environment:read" | "dbt:job:read" | "dbt:run:read"
        );
        let (s, b) = send!(m, path.clone(), &editor, body).await;
        if editor_reads {
            assert_ne!(s, StatusCode::FORBIDDEN, "editor {m} {rest}: {b}");
        } else {
            assert_eq!(s, StatusCode::FORBIDDEN, "editor {m} {rest}");
        }
        let (s, _) = send!(m, path.clone(), &viewer, body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "viewer {m} {rest}");
        let (s, b) = send!(m, path, &c.admin, body).await;
        assert_ne!(s, StatusCode::FORBIDDEN, "admin {m} {rest}: {b}");
    }
    // set_run_as: managing an environment is not enough to choose its principal.
    let body = json!({"name": "x", "deployment_type": "staging", "target_catalog": "a",
                      "target_schema": "x", "run_as": {"principal": "svc_not_mine"}});
    let (s, _) = send!(
        "POST",
        c.p("/environments"),
        &only["dbt:environment:manage"],
        &body
    )
    .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "run_as needs dbt:environment:set_run_as"
    );
    let (s, _) = send!(
        "POST",
        c.p("/environments"),
        &only["dbt:environment:set_run_as"],
        &body
    )
    .await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "set_run_as alone cannot create an environment"
    );
    // The session defer needs dbt:develop only (the editor has it, the viewer not).
    let dbody = json!({"environment": env});
    let (s, b) = send!("POST", c.p("/session/defer"), &editor, &dbody).await;
    assert_ne!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, _) = send!("POST", c.p("/session/defer"), &viewer, &dbody).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Another workspace's admin: 404 on every one of our routes.
    let fx2 = Fixture::with_executor(Arc::new(FakeExec::default())).await;
    fx2.set_feature(true).await;
    let admin2 = fx2.member("ws_admin").await;
    for (m, rest, _, body) in &routes {
        // The body is parsed before the project is looked up: leave out the routes that need one.
        if *m == "PATCH" || (*m == "POST" && matches!(rest.as_str(), "/environments" | "/jobs")) {
            continue;
        }
        let (s, b) = fx2
            .send_json(m, &c.p(rest), Some(&admin2), true, &body.to_string())
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "other workspace {m} {rest}: {b}");
    }
}

// ============================ #1029 review 2: who may start a scheduled run =====================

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

// ── QA: guards of the state query that no case above exercises on its own ──────────────────
// (test-only; green on this head, red when the guard in `RunRepo::env_state` is removed)

/// The state query is scoped by workspace and project in its own SQL, not only by the
/// `get_environment` check the routes make first (`runs::start` reaches it from a session's
/// recorded environment, with no such check).
#[tokio::test]
async fn qa_env_state_query_is_scoped_to_its_workspace_and_project() {
    let c = setup().await;
    let env = c.prod_env().await;
    let job = c.job(&env, "nightly", json!(["build"]), "queue").await;
    let r = c.run_ok(&job, None).await;
    c.wait_status(&r, "success").await;
    let repo = RunRepo::new(c.fx.db.clone());
    let env_id: Uuid = env.parse().unwrap();
    let ok = repo.env_state(c.fx.ws.0, c.project, env_id).await.unwrap();
    assert_eq!(ok.map(|s| s.run_id.to_string()), Some(r.clone()));
    assert!(
        repo.env_state(Uuid::new_v4(), c.project, env_id)
            .await
            .unwrap()
            .is_none(),
        "another workspace must not see the state"
    );
    assert!(
        repo.env_state(c.fx.ws.0, Uuid::new_v4(), env_id)
            .await
            .unwrap()
            .is_none(),
        "another project must not see the state"
    );
}

/// Only a `success` run is state, by the query itself: a run that did not succeed and somehow
/// holds a `manifest.json` (a future change that keeps artifacts of failed runs, say) is not it.
#[tokio::test]
async fn qa_env_state_query_ignores_a_failed_run_even_if_it_holds_a_manifest() {
    let c = setup().await;
    let env = c.prod_env().await;
    let job = c.job(&env, "nightly", json!(["build"]), "queue").await;
    let good = c.run_ok(&job, None).await;
    c.wait_status(&good, "success").await;
    let bad = c.run_ok(&job, Some(json!(["build --select fail"]))).await;
    c.wait_status(&bad, "error").await;
    let repo = RunRepo::new(c.fx.db.clone());
    repo.put_artifact(bad.parse().unwrap(), "manifest.json", br#"{"poison":1}"#)
        .await
        .unwrap();
    let s = repo
        .env_state(c.fx.ws.0, c.project, env.parse().unwrap())
        .await
        .unwrap()
        .expect("state");
    assert_eq!(
        s.run_id.to_string(),
        good,
        "an error run must never be the state"
    );
}

// ============================ #1031 review ============================

/// Only a successful run of a *production* environment is deferral state (spec): a staging run,
/// however successful and whatever it is called, is not.
#[tokio::test]
async fn state_comes_only_from_a_production_environment() {
    let c = setup().await;
    let stg = c.env("prod").await; // named like production, but staging
    let job = c.job(&stg, "nightly", json!(["build"]), "queue").await;
    let r = c.run_ok(&job, None).await;
    c.wait_status(&r, "success").await;
    let (s, b) = c.state(&stg).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_deferral_state")),
        "{b}"
    );
    let repo = RunRepo::new(c.fx.db.clone());
    assert!(repo
        .env_state(c.fx.ws.0, c.project, stg.parse().unwrap())
        .await
        .unwrap()
        .is_none());
}

/// The process executor stages the production manifest read-only next to the checkout and the
/// step gets `--defer --state <dir>`: a job that defers runs outside `FakeExec` (cases 12-15 on
/// the real executor).
#[tokio::test]
async fn process_executor_stages_the_production_state_for_a_deferring_job() {
    let (p, _exec) = proc_setup(None).await;
    let prod = p.c.prod_env().await;
    let stg = p.c.env("stg").await;
    let pj = p.c.job(&prod, "nightly", json!(["build"]), "queue").await;
    let r = p.c.run_ok(&pj, None).await;
    p.c.wait_status(&r, "success").await;
    let kind = json!({"kind": "environment", "id": prod});
    let job = p.c.job_defer(&stg, "ci", json!(["build"]), kind).await;
    let run = p.c.run_ok(&job, None).await;
    let done = p.c.wait_status(&run, "success").await;
    let (s, text) =
        p.c.fx
            .get_text(
                &format!("/projects/{}/runs/{run}/steps/0/logs", p.c.project),
                &p.c.admin,
            )
            .await;
    assert_eq!(s, StatusCode::OK, "{done} {text}");
    assert!(text.contains("--defer --state "), "{text}");
    assert!(text.contains("state: {"), "the staged manifest: {text}");
    assert!(text.contains("-r--r--r--"), "read-only: {text}");
    let _ = std::fs::remove_dir_all(&p.root);
}

// ============================ #1031 re-review (QA) ============================

/// QA PoC: a staging environment has no deferral state (`GET .../state` is 409), so its own
/// description must not claim one either. The environment DTO carries `state {run_id, at}`.
#[tokio::test]
async fn poc_a_staging_environment_does_not_report_a_state() {
    let c = setup().await;
    let stg = c.env("stg").await;
    let job = c.job(&stg, "nightly", json!(["build"]), "queue").await;
    let r = c.run_ok(&job, None).await;
    c.wait_status(&r, "success").await;
    let (s, _) = c.state(&stg).await;
    assert_eq!(s, StatusCode::CONFLICT, "staging has no state");
    let (s, e) = c
        .call("GET", &format!("/environments/{stg}"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert!(
        e["state"].is_null(),
        "the environment says it has state while /state says it has none: {e}"
    );
}

/// A runner with no launcher (`dbt.job_executor = none`).
fn runner_without_executor(c: &E2e) -> JobRunner {
    JobRunner::new(
        RunRepo::new(c.fx.db.clone()),
        None,
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
}

/// With `dbt.job_executor = none` a scheduled start queues nothing (no run would ever be picked
/// up) and says so as a failure, `dbt_not_configured`: the task must not end green as if the job
/// had run (Run now answers 503 with the same code).
#[tokio::test]
async fn poc_a_scheduled_start_without_an_executor_fails_with_dbt_not_configured() {
    use egret_dbt_api::ports::DbtJobPort;
    let c = setup().await;
    let env = c.prod_env().await;
    let job = c.job(&env, "nightly", json!(["build"]), "queue").await;
    let port = egret_dbt::ScheduledJobs::new(runner_without_executor(&c));
    let hidden = flow_execution(&c, "egret.dbt", &format!("job-{job}"), Some("dbt")).await;
    let e = port
        .start_scheduled(c.fx.ws.0, job.parse().unwrap(), hidden)
        .await
        .expect_err("a start nobody can run is not a success");
    assert!(e.to_string().contains("dbt_not_configured"), "{e}");
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.job_runs WHERE job_id = $1")
        .bind(job.parse::<Uuid>().unwrap())
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "a run was queued that no executor will pick up");
}

/// A job that is switched off is skipped quietly, executor or not: nothing was going to run, so
/// there is nothing to complain about.
#[tokio::test]
async fn a_disabled_job_is_still_skipped_quietly_without_an_executor() {
    use egret_dbt_api::ports::{DbtJobPort, ScheduledStart};
    let c = setup().await;
    let env = c.prod_env().await;
    let job = c.job(&env, "nightly", json!(["build"]), "queue").await;
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/jobs/{job}"),
            &c.admin,
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let port = egret_dbt::ScheduledJobs::new(runner_without_executor(&c));
    let hidden = flow_execution(&c, "egret.dbt", &format!("job-{job}"), Some("dbt")).await;
    let got = port
        .start_scheduled(c.fx.ws.0, job.parse().unwrap(), hidden)
        .await
        .unwrap();
    assert_eq!(
        got,
        ScheduledStart::NotRunnable("the job is gone or disabled".into())
    );
}

/// Records what the runner would send.
#[derive(Default)]
struct RecordingNotifier {
    sent: std::sync::Mutex<Vec<(String, String, String)>>,
}
#[async_trait::async_trait]
impl egret_dbt::RunNotifier for RecordingNotifier {
    async fn send(
        &self,
        _workspace: Uuid,
        target: &egret_dbt_api::DbtNotifyTarget,
        notice: &egret_dbt::RunNotice,
    ) -> Result<(), String> {
        self.sent.lock().unwrap().push((
            target.target.clone(),
            notice.job_name.clone(),
            notice.status.clone(),
        ));
        if target.target.contains("broken") {
            return Err("smtp is down".into());
        }
        Ok(())
    }
}

/// M3: a finished run notifies the job's `on_failure` (error, timed out) or `on_success`
/// targets; a target that cannot be reached does not fail the run or stop the others.
#[tokio::test]
async fn m3_a_finished_run_notifies_its_targets() {
    let c = setup().await;
    let env = c.env("stg").await;
    let (s, j) = c
        .call(
            "POST",
            "/jobs",
            &c.admin,
            json!({"name": "nightly", "environment_id": env, "steps": ["build"],
              "on_overlap": "queue", "timeout_s": 60,
              "notifications": {
                "on_success": [{"kind": "email", "target": "ok@example.test"}],
                "on_failure": [{"kind": "email", "target": "broken@example.test"},
                               {"kind": "webhook", "target": "https://hooks.example.test/x"}]}}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let job: Uuid = j["id"].as_str().unwrap().parse().unwrap();
    let notifier = Arc::new(RecordingNotifier::default());
    let runner = JobRunner::new(
        RunRepo::new(c.fx.db.clone()),
        Some(Arc::new(FakeExec::default())),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(c.fx.db.clone()),
        egret_audit::AuditSink::new(64).0,
    )
    .for_workspace(c.fx.ws.0)
    .with_notifier(notifier.clone());
    let repo = RunRepo::new(c.fx.db.clone());
    let start = |steps: Option<Vec<String>>| {
        let repo = repo.clone();
        let (ws, project) = (c.fx.ws.0, c.project);
        async move {
            match repo
                .create(
                    ws,
                    project,
                    job,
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
    };
    // Success: only on_success.
    let ok = start(None).await;
    runner.tick().await.unwrap();
    c.wait_status(&ok.to_string(), "success").await;
    for _ in 0..40 {
        if !notifier.sent.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        *notifier.sent.lock().unwrap(),
        [("ok@example.test".into(), "nightly".into(), "success".into())]
    );
    // Failure: every on_failure target is tried, though the first one is broken.
    notifier.sent.lock().unwrap().clear();
    let bad = start(Some(vec!["build --select fail".into()])).await;
    runner.tick().await.unwrap();
    c.wait_status(&bad.to_string(), "error").await;
    for _ in 0..40 {
        if notifier.sent.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let sent = notifier.sent.lock().unwrap().clone();
    let targets: Vec<&str> = sent.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(
        targets,
        ["broken@example.test", "https://hooks.example.test/x"]
    );
    assert!(sent.iter().all(|s| s.2 == "error"));
    assert_eq!(c.get_run(&bad.to_string()).await["status"], "error");
}

/// B2: a run whose principal has no rights on the data says so, by name, and what to do.
#[tokio::test]
async fn b2_an_access_denied_run_names_the_principal_that_needs_rights() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select denied"]), "queue")
        .await;
    let (s, r) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let done = c.wait_status(r["id"].as_str().unwrap(), "error").await;
    let err = done["error"].as_str().unwrap();
    assert!(err.contains("svc_dbt_"), "names the principal: {err}");
    assert!(err.contains("grant"), "says what to do: {err}");
}

/// Low: the hint names the right Trino says is missing, not always "catalog access".
#[tokio::test]
async fn low_an_access_denied_run_quotes_the_missing_right() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job(&env, "j", json!(["build --select deniedschema"]), "queue")
        .await;
    let (s, r) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    let done = c.wait_status(r["id"].as_str().unwrap(), "error").await;
    let err = done["error"].as_str().unwrap();
    assert!(
        err.contains("Cannot create schema default.dbt_x"),
        "quotes Trino: {err}"
    );
    assert!(err.contains("svc_dbt_"), "{err}");
    assert!(
        !err.contains("catalog access"),
        "a schema right is not 'catalog access': {err}"
    );
}

/// Low: an environment created before the run-as account existed gets its service account at
/// its first run, so an admin can find and grant it.
#[tokio::test]
async fn low_the_first_run_backfills_a_missing_run_as_service_account() {
    let c = setup().await;
    let env = c.env("stg").await;
    // An environment from before the account was created with it: a principal with no account
    // (the username ledger is append-only, so the account cannot simply be deleted).
    let principal = format!("svc_dbt_legacy{}", uuid::Uuid::new_v4().simple());
    sqlx::query("UPDATE dbt.environments SET run_as_principal = $2 WHERE id = $1::uuid")
        .bind(&env)
        .bind(&principal)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let job = c.job(&env, "j", json!(["build"]), "queue").await;
    let (s, r) = c.run(&job, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{r}");
    c.wait_status(r["id"].as_str().unwrap(), "success").await;
    let username: Option<String> = sqlx::query_scalar(
        "SELECT u.username::text FROM service_accounts sa JOIN users u ON u.id = sa.user_id \
         WHERE sa.name = $1",
    )
    .bind(&principal)
    .fetch_optional(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(username.as_deref(), Some(principal.as_str()), "backfilled");
}

// ---- H1: generate_docs ----

impl E2e {
    async fn job_docs(&self, env: &str, name: &str, steps: Value, docs: bool) -> String {
        let (s, j) = self
            .call(
                "POST",
                "/jobs",
                &self.admin,
                json!({"name": name, "environment_id": env, "steps": steps,
                  "on_overlap": "queue", "timeout_s": 60, "generate_docs": docs}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{j}");
        j["id"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn h1_generate_docs_runs_docs_generate_after_the_steps_and_keeps_catalog_and_index() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job_docs(&env, "docs_job", json!(["seed", "build"]), true)
        .await;
    let run = c.run_ok(&job, None).await;
    let done = c.wait_status(&run, "success").await;
    assert_eq!(
        *c.exec.commands.lock().unwrap(),
        ["seed", "build", "docs generate"],
        "docs generate runs last, once"
    );
    let steps = done["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3, "{done}");
    assert_eq!(steps[2]["command"], "docs generate");
    assert_eq!(steps[2]["status"], "success");
    let names: Vec<_> = done["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"catalog.json".to_string()), "{names:?}");
    assert!(names.contains(&"index.html".to_string()), "{names:?}");
    let (s, _) = c
        .call(
            "GET",
            &format!("/runs/{run}/artifacts/index.html"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn h1_without_the_flag_no_docs_step_runs() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c.job_docs(&env, "plain", json!(["build"]), false).await;
    let run = c.run_ok(&job, None).await;
    let done = c.wait_status(&run, "success").await;
    assert_eq!(*c.exec.commands.lock().unwrap(), ["build"]);
    assert_eq!(done["steps"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn h1_a_failed_step_skips_docs_generate() {
    let c = setup().await;
    let env = c.env("stg").await;
    let job = c
        .job_docs(&env, "broken", json!(["build --select fail"]), true)
        .await;
    let run = c.run_ok(&job, None).await;
    c.wait_status(&run, "error").await;
    assert_eq!(*c.exec.commands.lock().unwrap(), ["build --select fail"]);
}

/// P4.1: a job on an environment with a release pinned checks out the release's commit and the
/// run records the release; an environment without one runs the branch head as before.
#[tokio::test]
async fn run_on_a_pinned_environment_checks_out_the_release_sha() {
    let c = setup().await;
    let env = c.env("staging").await;
    let job = c.job(&env, "nightly", json!(["build"]), "queue").await;
    let unpinned = c.run_ok(&job, None).await;
    c.wait(&unpinned, "success", |r| r["status"] == "success")
        .await;
    let sha = "ab".repeat(20);
    let (s, rel) = c
        .call("POST", "/releases", &c.admin, json!({"sha": sha}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{rel}");
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{env}/deployments"),
            &c.admin,
            json!({"release_id": rel["id"], "kind": "promote"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["status"], "active", "{d}");
    let pinned = c.run_ok(&job, None).await;
    let r = c
        .wait(&pinned, "success", |r| r["status"] == "success")
        .await;
    assert_eq!(r["release_id"], rel["id"], "{r}");
    let refs = c.exec.git_refs.lock().unwrap().clone();
    let of = |id: &str| {
        refs.iter()
            .find(|(i, _)| i.to_string() == id)
            .map(|(_, r)| r.clone())
    };
    assert_eq!(of(&pinned), Some(sha));
    assert_eq!(of(&unpinned), Some(String::new()));
    let r0 = c.get_run(&unpinned).await;
    assert!(r0["release_id"].is_null(), "{r0}");
}

/// The database refuses the first `times` writes of `run`'s final status. Returns the name of the
/// sequence that counts the attempts (a sequence keeps counting when its transaction fails).
async fn refuse_final_status(pool: &sqlx::PgPool, run: Uuid, times: i64) -> String {
    let name = format!("t_end_{}", run.simple());
    for sql in [
        format!("CREATE SEQUENCE {name}"),
        format!(
            "CREATE FUNCTION {name}_f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
             IF nextval('{name}') <= {times} THEN RAISE EXCEPTION 'connection lost'; END IF; \
             RETURN NEW; END $$"
        ),
        format!(
            "CREATE TRIGGER {name} BEFORE UPDATE ON dbt.job_runs FOR EACH ROW \
             WHEN (NEW.id = '{run}' AND OLD.finished_at IS NULL \
             AND NEW.finished_at IS NOT NULL) EXECUTE FUNCTION {name}_f()"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .unwrap();
    }
    name
}

async fn stop_refusing(pool: &sqlx::PgPool, name: &str) -> i64 {
    let attempts: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT last_value FROM {name}"
    )))
    .fetch_one(pool)
    .await
    .unwrap();
    for sql in [
        format!("DROP TRIGGER {name} ON dbt.job_runs"),
        format!("DROP FUNCTION {name}_f()"),
        format!("DROP SEQUENCE {name}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .unwrap();
    }
    attempts
}

/// A final status that could not be written is written again: the run does not stay `running`
/// until the reaper calls it an error. After a few attempts it is left to the reaper.
#[tokio::test]
async fn a_final_status_that_fails_to_write_is_tried_again_a_few_times() {
    for (refused, status, attempts) in [(2, "success", 3), (99, "running", 4)] {
        let c = setup().await;
        let env = c.env("stg").await;
        let job = c.job(&env, "daily", json!(["build"]), "skip").await;
        let repo = RunRepo::new(c.fx.db.clone());
        let egret_dbt::Created::Run(run) = repo
            .create(
                c.fx.ws.0,
                c.project,
                job.parse().unwrap(),
                egret_dbt::Trigger::Api,
                None,
                None,
            )
            .await
            .unwrap()
        else {
            panic!("overlap")
        };
        let name = refuse_final_status(&c.fx.db.pool, run, refused).await;
        let exec = Arc::new(FakeExec::default());
        let runner = JobRunner::new(
            repo,
            Some(exec.clone()),
            Arc::new(common::FakeTokens),
            egret_dbt::EngineDirectory::new(c.fx.db.clone()),
            egret_audit::AuditSink::new(64).0,
        )
        .for_workspace(c.fx.ws.0);
        runner.tick().await.unwrap();
        // The pod goes after the status was settled or given up.
        for _ in 0..400 {
            if !exec.stopped.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let seen = c.get_run(&run.to_string()).await;
        let tried = stop_refusing(&c.fx.db.pool, &name).await;
        assert_eq!(seen["status"], status, "{seen}");
        assert_eq!(tried, attempts);
    }
}
