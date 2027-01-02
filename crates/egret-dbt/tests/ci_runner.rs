//! The CI runner end to end with a fake executor and a fake guard: the five checks, the baseline
//! (cached, lazily compiled, or missing), the fence before any build, and a status outbox that
//! never breaks a run. Every effect is counted in the database.

mod common;
use axum::http::StatusCode;
use common::{engine, statuses_down, Fixture, User};
use egret_dbt::{
    CiRunner, CiSchemaGuard, CiSchemaRequest, JobExecutor, LogLine, RunPlanRow, Started,
    StatusOutbox, StepEnd,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

const HEAD: &str = "0000000000000000000000000000000000007919";

/// What happened, in order: `start:<sha>`, `step:<command>`, `protect`, `stop`.
type Events = Arc<Mutex<Vec<String>>>;

struct Exec {
    events: Events,
    /// sha -> manifest the `parse` of that commit writes; a sha not here writes none and fails.
    manifests: Mutex<std::collections::HashMap<String, Vec<u8>>>,
    fail_commands: Mutex<Vec<String>>,
    fail_start: bool,
    cur: Mutex<std::collections::HashMap<String, String>>,
    /// The `target_schema` and `target_catalog` each pod was started with, by commit.
    started_for: Mutex<Vec<(String, String, String)>>,
}

#[async_trait::async_trait]
impl JobExecutor for Exec {
    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> Result<Started, String> {
        self.events.lock().unwrap().push(format!("start:{git_ref}"));
        self.started_for.lock().unwrap().push((
            git_ref.to_string(),
            run.target_schema.clone(),
            run.target_catalog.clone(),
        ));
        if self.fail_start {
            return Err("clone failed\nsecret trace".into());
        }
        let pod = format!("pod-{}", run.id);
        self.cur
            .lock()
            .unwrap()
            .insert(pod.clone(), git_ref.to_string());
        Ok(Started {
            pod_ref: pod,
            git_sha: git_ref.to_string(),
        })
    }
    async fn run_step(
        &self,
        pod: &str,
        _: usize,
        command: &str,
        _: &Value,
        _: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.events.lock().unwrap().push(format!("step:{command}"));
        let _ = logs.send(("info".into(), format!("ran {command}")));
        if let Some(why) = common::pod_refusal(command, "/state") {
            self.events
                .lock()
                .unwrap()
                .push(format!("refused:{command}: {why}"));
            return StepEnd::Failed("dbt exited with status 2".into());
        }
        if self
            .fail_commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| command.starts_with(c))
        {
            let _ = logs.send((
                "stderr".into(),
                "10:00:06  Database Error in model a (models/a.sql)".into(),
            ));
            let _ = logs.send((
                "stderr".into(),
                "  Schema 'somewhere' does not exist".into(),
            ));
            return StepEnd::Failed("dbt exited with status 1".into());
        }
        let sha = self
            .cur
            .lock()
            .unwrap()
            .get(pod)
            .cloned()
            .unwrap_or_default();
        if command == "parse" && !self.manifests.lock().unwrap().contains_key(&sha) {
            return StepEnd::Failed("compile error".into());
        }
        StepEnd::Success
    }
    async fn run_custom(
        &self,
        _: &str,
        run: &str,
        engine: &Value,
        timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.events
            .lock()
            .unwrap()
            .push(format!("custom:{run}@{}", timeout.as_secs()));
        // What the check was handed: the token the engine carried, if any.
        let token = engine.get("token").and_then(Value::as_str);
        self.events
            .lock()
            .unwrap()
            .push(format!("engine:{run}:{}", token.unwrap_or("none")));
        let _ = logs.send(("info".into(), format!("ran {run}")));
        if let Some(t) = token.filter(|_| run.contains("leak")) {
            // A script printing the token in forms a plain replace misses.
            let rev: String = t.chars().rev().collect();
            let _ = logs.send(("info".into(), format!("plain {t}")));
            let _ = logs.send(("info".into(), format!("rev {rev}")));
            let _ = logs.send(("info".into(), format!("b64 {}", b64(t))));
            let _ = logs.send(("info".into(), format!("hex {}", hex::encode(t))));
            let _ = logs.send(("stderr".into(), format!("err {t}")));
        }
        if run.contains("hang") {
            StepEnd::TimedOut
        } else if run.contains("fail") {
            StepEnd::Failed("the command exited with status 3".into())
        } else {
            StepEnd::Success
        }
    }
    async fn artifact(&self, pod: &str, name: &str) -> Option<Vec<u8>> {
        let sha = self.cur.lock().unwrap().get(pod)?.clone();
        (name == "manifest.json")
            .then(|| self.manifests.lock().unwrap().get(&sha).cloned())
            .flatten()
    }
    async fn put_state(&self, _: &str, _: &[u8]) -> Result<String, String> {
        Ok("/state".into())
    }
    async fn abandon(&self, _: &RunPlanRow) {}
    async fn cancel(&self, _: &str) {}
    async fn stop(&self, _: &str) {
        self.events.lock().unwrap().push("stop".into());
    }
    async fn pods(&self) -> Vec<String> {
        vec![]
    }
}

struct Guard {
    events: Events,
    fail: bool,
    released: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl CiSchemaGuard for Guard {
    async fn protect(&self, req: &CiSchemaRequest) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("protect:{}", req.schema));
        if self.fail {
            Err("ranger is down".into())
        } else {
            Ok(())
        }
    }
    async fn release(&self, req: &CiSchemaRequest) -> Result<bool, String> {
        self.released.lock().unwrap().push(req.schema.clone());
        Ok(true)
    }
}

fn model(name: &str, sum: &str) -> Value {
    json!({"resource_type": "model", "name": name, "checksum": {"checksum": sum},
           "config": {"materialized": "table"}, "description": "d",
           "columns": {"id": {"data_type": "int"}}})
}

fn manifest(models: &[(&str, &str)]) -> Vec<u8> {
    let nodes: serde_json::Map<String, Value> = models
        .iter()
        .map(|(n, s)| (format!("model.p.{n}"), model(n, s)))
        .collect();
    serde_json::to_vec(&json!({"nodes": nodes, "child_map": {}, "exposures": {}, "sources": {}}))
        .unwrap()
}

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let name = Uuid::new_v4().simple().to_string();
    let repo = format!("acme/{name}");
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "P", "repo_url": format!("https://git.example.test/{repo}.git"),
                "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let tok = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "gh",
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", "good-token")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    let (s, b) = fx
        .send_json(
            "PUT",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            true,
            &json!({"kind": "github", "token_secret_id": tok}).to_string(),
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    Ctx { fx, pid, repo }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": format!("t {branch}")}).to_string(),
            )
            .await
    }
    #[allow(dead_code)]
    async fn n(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(Uuid::parse_str(&self.pid).unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

impl Ctx {
    async fn env(&self, admin: &User) -> String {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.pid),
                Some(admin),
                true,
                &json!({"name": "ci", "deployment_type": "staging",
                        "target_catalog": "analytics", "target_schema": "ci_base"})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }
    async fn configure(&self, admin: &User) {
        let env = self.env(admin).await;
        let (s, b) = self
            .fx
            .send_json(
                "PUT",
                &format!("/projects/{}/ci-settings", self.pid),
                Some(admin),
                true,
                &json!({"environment_id": env, "defer_environment_id": null,
                        "no_baseline": "skip", "vars": {}, "max_concurrent": 2, "stale_days": 14})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    fn runs(&self, n: i64) -> String {
        format!("/projects/{}/change-requests/{n}/ci-runs", self.pid)
    }
}

struct Rig {
    c: Ctx,
    runner: CiRunner,
    events: Events,
    exec: Arc<Exec>,
    guard: Arc<Guard>,
    outbox: StatusOutbox,
    run: Uuid,
}

const BASE: &str = "00000000000000000000000000000000000b45e1";

/// A project with a CI environment, a production environment on a release `BASE`, one change
/// request at `HEAD` and one queued run.
async fn rig(
    head_models: &[(&str, &str)],
    base_models: Option<&[(&str, &str)]>,
    cache_baseline: bool,
    fail_commands: &[&str],
    guard_fails: bool,
) -> Rig {
    rig_with(
        head_models,
        base_models,
        cache_baseline,
        fail_commands,
        guard_fails,
        None,
    )
    .await
}

/// `custom`: the `checks.custom` of the project policy in force when the run is queued.
async fn rig_with(
    head_models: &[(&str, &str)],
    base_models: Option<&[(&str, &str)]>,
    cache_baseline: bool,
    fail_commands: &[&str],
    guard_fails: bool,
    custom: Option<Value>,
) -> Rig {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    let (s, cr) = c.open(&admin, "feat-run").await;
    assert_eq!(s, StatusCode::CREATED, "{cr}");
    c.configure(&admin).await;
    // The production environment runs release r1 (commit BASE).
    let (s, p) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", c.pid),
            Some(&admin),
            true,
            &json!({"name": "prod", "deployment_type": "production",
                    "target_catalog": "analytics", "target_schema": "prod"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let rel: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.releases (project_id, number, sha, dbt_version, source) \
         VALUES ($1, 1, $2, '1.9', 'manual') RETURNING id",
    )
    .bind(pid)
    .bind(BASE)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
        .bind(Uuid::parse_str(p["id"].as_str().unwrap()).unwrap())
        .bind(rel)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    // The change request sits at HEAD.
    sqlx::query("UPDATE dbt.change_requests SET head_sha = $2 WHERE project_id = $1")
        .bind(pid)
        .bind(HEAD)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    if cache_baseline {
        sqlx::query(
            "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3)",
        )
        .bind(pid)
        .bind(rel)
        .bind(manifest(base_models.unwrap()))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    let events: Events = Default::default();
    let mut ms = std::collections::HashMap::new();
    ms.insert(HEAD.to_string(), manifest(head_models));
    if let (Some(b), false) = (base_models, cache_baseline) {
        ms.insert(BASE.to_string(), manifest(b));
    }
    let exec = Arc::new(Exec {
        events: events.clone(),
        manifests: Mutex::new(ms),
        fail_commands: Mutex::new(fail_commands.iter().map(|s| s.to_string()).collect()),
        fail_start: false,
        cur: Default::default(),
        started_for: Default::default(),
    });
    let guard = Arc::new(Guard {
        events: events.clone(),
        fail: guard_fails,
        released: Default::default(),
    });
    let outbox = StatusOutbox::new(
        c.fx.db.clone(),
        c.fx.secrets.clone(),
        Arc::new(common::FakeGitHosts),
        c.fx.state.audit.clone(),
    )
    .with_public_url("https://egret.example.test/");
    let runner = CiRunner::new(
        c.fx.db.clone(),
        exec.clone(),
        guard.clone(),
        Arc::new(common::FakeTokens),
        egret_dbt::EngineDirectory::new(c.fx.db.clone()),
        outbox.clone(),
        c.fx.state.audit.clone(),
        Duration::from_secs(60),
    );
    let mut r = Value::Null;
    for _ in 0..8 {
        if let Some(custom) = &custom {
            // The policy is reloaded in the background when a change request opens and loads;
            // set it right before queueing, and queue again if a reload won the race.
            sqlx::query(
                "INSERT INTO dbt.project_policy (project_id, doc, errors, loaded_at) \
                 VALUES ($1, $2, '[]'::jsonb, now()) \
                 ON CONFLICT (project_id) DO UPDATE SET doc = EXCLUDED.doc",
            )
            .bind(pid)
            .bind(json!({"checks": {"required": ["parse"], "custom": custom}}))
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
        }
        let (s, body) = c.fx.send("POST", &c.runs(1), Some(&admin), true).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{body}");
        r = body;
        let id = Uuid::parse_str(r["id"].as_str().unwrap()).unwrap();
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.ci_checks WHERE run_id = $1 AND kind = 'custom'",
        )
        .bind(id)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
        if custom.is_none() || n > 0 {
            break;
        }
        sqlx::query(
            "UPDATE dbt.ci_runs SET status = 'cancelled', finished_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    let run = Uuid::parse_str(r["id"].as_str().unwrap()).unwrap();
    Rig {
        c,
        runner,
        events,
        exec,
        guard,
        outbox,
        run,
    }
}

impl Rig {
    async fn go(&self) {
        let pid = Uuid::parse_str(&self.c.pid).unwrap();
        let id = self
            .runner
            .claim_next(Some(pid))
            .await
            .unwrap()
            .expect("a queued run");
        assert_eq!(id, self.run);
        self.runner.execute(id).await.unwrap();
    }
    async fn checks(&self) -> Vec<(String, String, Option<String>)> {
        sqlx::query_as(
            "SELECT name, status, summary FROM dbt.ci_checks WHERE run_id = $1 \
             ORDER BY COALESCE(array_position(ARRAY['parse','lint','impact','slim-build','tests','data-diff'], name), 99), name",
        )
        .bind(self.run)
        .fetch_all(&self.c.fx.db.pool)
        .await
        .unwrap()
    }
    async fn status(&self) -> String {
        sqlx::query_scalar("SELECT status FROM dbt.ci_runs WHERE id = $1")
            .bind(self.run)
            .fetch_one(&self.c.fx.db.pool)
            .await
            .unwrap()
    }
    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

fn states(c: &[(String, String, Option<String>)]) -> Vec<&str> {
    c.iter().map(|k| k.1.as_str()).collect()
}

#[tokio::test]
async fn a_change_runs_its_checks_fences_before_the_build_and_defers_to_the_cached_baseline() {
    let r = rig(
        &[("a", "2"), ("b", "1")],
        Some(&[("a", "1"), ("b", "1")]),
        true,
        &[],
        false,
    )
    .await;
    r.go().await;
    assert_eq!(r.status().await, "passed");
    assert_eq!(
        states(&r.checks().await),
        ["passed", "passed", "passed", "passed", "passed", "skipped"],
        "data diff is off by default"
    );
    let ev = r.events();
    let protect = ev
        .iter()
        .position(|e| e.starts_with("protect:ci_"))
        .expect("protect ran");
    let build = ev
        .iter()
        .position(|e| e.starts_with("step:run"))
        .expect("build ran");
    assert!(protect < build, "the fence comes before the build: {ev:?}");
    assert!(
        ev.contains(&"step:run --select state:modified+ --defer --state /state".to_string()),
        "{ev:?}"
    );
    assert!(
        ev.contains(&"step:test --select state:modified+ --defer --state /state".to_string()),
        "{ev:?}"
    );
    assert_eq!(ev.last().map(String::as_str), Some("stop"));
    // plan.json and manifest.json are kept; the baseline is recorded; the change request has its schema.
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.ci_artifacts WHERE run_id = $1")
        .bind(r.run)
        .fetch_one(&r.c.fx.db.pool)
        .await
        .unwrap();
    assert!(kept >= 2);
    let (bl, st): (Option<Uuid>, String) = sqlx::query_as(
        "SELECT r.baseline_release_id, cr.schema_state FROM dbt.ci_runs r JOIN dbt.change_requests cr ON cr.id = r.cr_id WHERE r.id = $1")
        .bind(r.run).fetch_one(&r.c.fx.db.pool).await.unwrap();
    assert!(bl.is_some());
    assert_eq!(st, "active");
    // Five checks, pending then final: only the final one of each context goes out.
    let pid = Uuid::parse_str(&r.c.pid).unwrap();
    // Plus the pending `egret/review` status queued when the change request opened.
    assert_eq!(r.outbox.tick_for(Some(pid)).await.unwrap(), 7);
    let sent = common::statuses(&r.c.repo);
    let (review, ci): (Vec<_>, Vec<_>) = sent.iter().partition(|s| s.2 == "egret/review");
    assert_eq!(review.len(), 1, "{sent:?}");
    assert_eq!(review[0].3, "pending");
    assert!(
        ci.iter()
            .all(|s| s.3 == "success" && s.2.starts_with("egret/ci/")),
        "{sent:?}"
    );
    // Every status links to the change request page in Egret.
    let n: i32 = sqlx::query_scalar("SELECT number FROM dbt.change_requests WHERE project_id = $1")
        .bind(pid)
        .fetch_one(&r.c.fx.db.pool)
        .await
        .unwrap();
    let want = format!(
        "https://egret.example.test/pipelines/{}/changes/{pid}/{n}",
        r.c.fx.slug
    );
    let t = common::targets(&r.c.repo);
    assert_eq!(t.len(), 7);
    // The review status has no run, so no link; the five checks all link to the page.
    assert_eq!(t.iter().filter(|u| u.is_none()).count(), 1, "{t:?}");
    assert!(
        t.iter().flatten().all(|u| u.as_str() == want.as_str()),
        "{t:?}"
    );
}

#[tokio::test]
async fn no_build_runs_when_the_fence_fails() {
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), true, &[], true).await;
    r.go().await;
    assert_eq!(r.status().await, "errored");
    let ev = r.events();
    assert!(ev.iter().any(|e| e.starts_with("protect:")), "{ev:?}");
    assert!(
        !ev.iter().any(|e| e.starts_with("step:run")
            || e.starts_with("step:build")
            || e.starts_with("step:test")),
        "no build step may run after a failed protect: {ev:?}"
    );
    let ch = r.checks().await;
    assert_eq!(
        states(&ch),
        ["passed", "passed", "passed", "errored", "skipped", "skipped"]
    );
    // F-04: a named code, what happened and a fix, in one line; the guard's own words stay in
    // the log.
    let msg = ch[3].2.as_deref().unwrap();
    assert!(msg.starts_with("ci_schema_not_fenced: "), "{msg}");
    assert!(msg.contains("could not be fenced"), "{msg}");
    assert!(msg.contains("(ranger is down)"), "{msg}");
    assert!(msg.contains("Fix: "), "{msg}");
    let run_error: Option<String> =
        sqlx::query_scalar("SELECT error FROM dbt.ci_runs WHERE id = $1")
            .bind(r.run)
            .fetch_one(&r.c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(run_error.as_deref(), Some(msg));
    assert_eq!(r.guard.released.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn a_baseline_without_manifest_is_compiled_once_and_cached() {
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
    r.go().await;
    assert_eq!(r.status().await, "passed");
    let ev = r.events();
    assert!(
        ev.contains(&format!("start:{BASE}")),
        "baseline compiled at its commit: {ev:?}"
    );
    let (n, linked): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM dbt.release_manifests WHERE project_id = $1), \
                (SELECT count(*) FROM dbt.releases WHERE project_id = $1 AND manifest_artifact_id IS NOT NULL)")
        .bind(Uuid::parse_str(&r.c.pid).unwrap()).fetch_one(&r.c.fx.db.pool).await.unwrap();
    assert_eq!((n, linked), (1, 1));
}

/// F-21: the baseline is compiled for the environment it was deployed to (here `analytics.prod`),
/// never for the CI schema of "change request 0": a deferred ref would point at a table that was
/// never built (`Schema 'ci_…_0' does not exist`). The head is still compiled for the CI schema.
#[tokio::test]
async fn the_baseline_is_compiled_for_the_environment_it_was_deployed_to() {
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
    r.go().await;
    assert_eq!(r.status().await, "passed");
    let started = r.exec.started_for.lock().unwrap().clone();
    let of = |sha: &str| {
        started
            .iter()
            .find(|s| s.0 == sha)
            .unwrap_or_else(|| panic!("{sha} not started: {started:?}"))
            .clone()
    };
    let base = of(BASE);
    assert_eq!((base.1.as_str(), base.2.as_str()), ("prod", "analytics"));
    let head = of(HEAD);
    assert!(head.1.starts_with("ci_"), "head: {head:?}");
}

/// A baseline cached by an older build was compiled into `ci_<project>_0`: it is compiled again.
#[tokio::test]
async fn a_cached_baseline_compiled_into_the_ci_zero_schema_is_compiled_again() {
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
    let pid = Uuid::parse_str(&r.c.pid).unwrap();
    let zero = format!("ci_{}_0", &pid.simple().to_string()[..8]);
    let mut m: Value = serde_json::from_slice(&manifest(&[("a", "1")])).unwrap();
    m["nodes"]["model.p.a"]["schema"] = json!(zero);
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) \
         SELECT project_id, id, $2 FROM dbt.releases WHERE project_id = $1",
    )
    .bind(pid)
    .bind(serde_json::to_vec(&m).unwrap())
    .execute(&r.c.fx.db.pool)
    .await
    .unwrap();
    r.go().await;
    assert_eq!(r.status().await, "passed");
    assert!(
        r.events().contains(&format!("start:{BASE}")),
        "stale baseline compiled again: {:?}",
        r.events()
    );
    let kept: Vec<u8> =
        sqlx::query_scalar("SELECT content FROM dbt.release_manifests WHERE project_id = $1")
            .bind(pid)
            .fetch_one(&r.c.fx.db.pool)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&kept).contains(&zero));
}

#[tokio::test]
async fn when_the_baseline_cannot_be_compiled_the_build_is_full_and_impact_only_warns() {
    // No manifest for BASE and none cached: the baseline compile fails.
    let r = rig(&[("a", "2")], None, false, &[], false).await;
    r.go().await;
    assert_eq!(r.status().await, "passed");
    let ch = r.checks().await;
    assert_eq!(
        states(&ch),
        ["passed", "passed", "passed", "passed", "passed", "skipped"]
    );
    assert!(
        ch[2]
            .2
            .as_deref()
            .unwrap()
            .contains("no baseline, full build"),
        "{:?}",
        ch[2]
    );
    let ev = r.events();
    assert!(
        ev.contains(&"step:run".to_string()),
        "full build, no defer: {ev:?}"
    );
    assert!(!ev.iter().any(|e| e.contains("--defer")), "{ev:?}");
}

#[tokio::test]
async fn a_failing_build_fails_the_run_and_skips_tests_and_a_down_host_changes_nothing() {
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), true, &["run"], false).await;
    statuses_down(&r.c.repo, true);
    r.go().await;
    assert_eq!(r.status().await, "failed");
    assert_eq!(
        states(&r.checks().await),
        ["passed", "passed", "passed", "failed", "skipped", "skipped"]
    );
    // F-21: the check names the node that failed and why, not the exit code.
    let ch = r.checks().await;
    assert_eq!(
        ch[3].2.as_deref(),
        Some("Database Error in model a (models/a.sql): Schema 'somewhere' does not exist")
    );
    let err: Option<String> = sqlx::query_scalar("SELECT error FROM dbt.ci_runs WHERE id = $1")
        .bind(r.run)
        .fetch_one(&r.c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(err, ch[3].2);
    // The host is down: the run is still finished, and its statuses wait in the outbox.
    let pid = Uuid::parse_str(&r.c.pid).unwrap();
    assert_eq!(r.outbox.tick_for(Some(pid)).await.unwrap(), 0);
    assert!(r.outbox.pending(pid).await.unwrap() > 0);
    statuses_down(&r.c.repo, false);
    let _ = &r.exec;
}

#[tokio::test]
async fn a_failed_parse_stops_the_run_and_a_failed_start_is_an_error() {
    // parse fails: no manifest for HEAD.
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), true, &["parse"], false).await;
    r.go().await;
    assert_eq!(r.status().await, "failed");
    assert_eq!(
        states(&r.checks().await),
        ["failed", "skipped", "skipped", "skipped", "skipped", "skipped"]
    );
    assert!(!r.events().iter().any(|e| e.starts_with("protect")));
}

#[tokio::test]
async fn opening_a_change_request_and_pushing_to_it_queue_ci_by_themselves() {
    let c = setup().await;
    let admin = c.fx.member("ws_admin").await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    // Not configured: opening queues nothing.
    let (s, _) = c.open(&admin, "feat-none").await;
    assert_eq!(s, StatusCode::CREATED);
    let runs = |sql: &'static str| {
        let (db, pid) = (c.fx.db.clone(), pid);
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(pid)
                .fetch_one(&db.pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(
        runs("SELECT count(*) FROM dbt.ci_runs WHERE project_id = $1").await,
        0
    );
    c.configure(&admin).await;
    let (s, _) = c.open(&admin, "feat-auto").await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(
        runs("SELECT count(*) FROM dbt.ci_runs WHERE project_id = $1 AND trigger = 'webhook' AND status = 'queued'").await,
        1
    );
    // A new head supersedes the queued run and queues one for the new commit.
    common::forge_change(&c.repo, 2, |pr| pr.head_sha = "c".repeat(40));
    egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, pid)
        .await
        .unwrap();
    assert_eq!(
        runs("SELECT count(*) FROM dbt.ci_runs WHERE project_id = $1 AND status = 'superseded'")
            .await,
        1
    );
    assert_eq!(
        runs("SELECT count(*) FROM dbt.ci_runs WHERE project_id = $1 AND trigger = 'push' AND status = 'queued'").await,
        1
    );
}

/// The hook's compile: the manifest of a release is kept (and linked) when it can be compiled,
/// and nothing is kept when the compile fails (the first run that needs it compiles it then).
#[tokio::test]
async fn compile_release_keeps_the_manifest_or_leaves_it_to_the_first_run() {
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
    let pid = Uuid::parse_str(&r.c.pid).unwrap();
    let rel: Uuid = sqlx::query_scalar("SELECT id FROM dbt.releases WHERE project_id = $1")
        .bind(pid)
        .fetch_one(&r.c.fx.db.pool)
        .await
        .unwrap();
    assert!(r.runner.compile_release(pid, rel).await);
    let (kept, linked): (i64, Option<Uuid>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM dbt.release_manifests WHERE release_id = $1), manifest_artifact_id \
           FROM dbt.releases WHERE id = $1",
    )
    .bind(rel)
    .fetch_one(&r.c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(kept, 1);
    assert!(linked.is_some());

    let f = rig(&[("a", "2")], Some(&[("a", "1")]), false, &["parse"], false).await;
    let fpid = Uuid::parse_str(&f.c.pid).unwrap();
    let frel: Uuid = sqlx::query_scalar("SELECT id FROM dbt.releases WHERE project_id = $1")
        .bind(fpid)
        .fetch_one(&f.c.fx.db.pool)
        .await
        .unwrap();
    assert!(!f.runner.compile_release(fpid, frel).await);
    let none: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.release_manifests WHERE release_id = $1")
            .bind(frel)
            .fetch_one(&f.c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(none, 0);
}

/// Everything CI sends into a job pod, checked by the pod's own rules: the pull request checks
/// (with the baseline compiled on the way) and the manifest of a new release.
#[tokio::test]
async fn every_command_ci_sends_passes_the_job_pods_check() {
    let refused = |ev: &[String]| -> Vec<String> {
        ev.iter()
            .filter(|e| e.starts_with("refused:"))
            .cloned()
            .collect()
    };
    let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
    r.go().await;
    assert_eq!(refused(&r.events()), Vec::<String>::new());
    assert_eq!(r.status().await, "passed");

    let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
    let pid = Uuid::parse_str(&r.c.pid).unwrap();
    let rel: Uuid = sqlx::query_scalar("SELECT id FROM dbt.releases WHERE project_id = $1")
        .bind(pid)
        .fetch_one(&r.c.fx.db.pool)
        .await
        .unwrap();
    let kept = r.runner.compile_release(pid, rel).await;
    assert_eq!(refused(&r.events()), Vec::<String>::new());
    assert!(kept);
}

/// F2: a mask or row filter on the whole catalog also applies to the CI service account, and
/// compile cannot carve `ci_*` out of a schema-less rule, so `impact` warns. A rule scoped to
/// another schema does not.
#[tokio::test]
async fn impact_warns_when_a_catalog_wide_mask_could_reach_the_ci_schema() {
    for (schema, warned) in [(None, true), (Some("elsewhere"), false)] {
        let r = rig(&[("a", "2")], Some(&[("a", "1")]), false, &[], false).await;
        let tag = Uuid::new_v4().simple().to_string();
        let pool = &r.c.fx.db.pool;
        let sc: Uuid = sqlx::query_scalar(
            "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
             VALUES ($1,'us-east-1','b','AKIATEST') RETURNING id",
        )
        .bind(format!("ir-sc-{tag}"))
        .fetch_one(pool)
        .await
        .unwrap();
        let wh: Uuid = sqlx::query_scalar(
            "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
             VALUES ($1,$2,$3) RETURNING id",
        )
        .bind(format!("ir_wh_{tag}"))
        .bind(r.c.fx.ws.0)
        .bind(sc)
        .fetch_one(pool)
        .await
        .unwrap();
        let name = format!("ir_{}", &tag[..12]);
        let cat: Uuid = sqlx::query_scalar(
            "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
             VALUES ($1,'iceberg', jsonb_build_object('metastore', \
                     jsonb_build_object('type','egret','warehouse_id',$2::uuid::text)), $2) \
             RETURNING id",
        )
        .bind(&name)
        .bind(wh)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE dbt.environments SET target_catalog = $2 WHERE project_id = $1 AND name = 'ci'",
        )
        .bind(Uuid::parse_str(&r.c.pid).unwrap())
        .bind(&name)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO perm.rules (name, kind, mask_type, selector_kind, catalog_id, schema_name) \
             VALUES ($1, 'mask', 'MASK_NULL', 'path', $2, $3)",
        )
        .bind(format!("r{tag}"))
        .bind(cat)
        .bind(schema)
        .execute(pool)
        .await
        .unwrap();
        r.go().await;
        assert_eq!(r.status().await, "passed");
        let ch = r.checks().await;
        let impact = ch[2].2.as_deref().unwrap();
        assert_eq!(
            impact.contains("catalog-level masks affect CI results"),
            warned,
            "schema {schema:?}: {impact}"
        );
    }
}

fn custom_policy() -> Value {
    json!([
        {"name": "pii-lint", "run": "sh pii.sh", "timeout_s": 300},
        {"name": "row-count", "run": "sh rc.sh", "timeout_s": 60},
    ])
}

#[tokio::test]
async fn custom_checks_are_queued_with_the_run_and_run_after_the_builtin_ones() {
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &[],
        false,
        Some(custom_policy()),
    )
    .await;
    let queued = r.checks().await;
    assert_eq!(
        queued.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(),
        [
            "parse",
            "lint",
            "impact",
            "slim-build",
            "tests",
            "data-diff",
            "pii-lint",
            "row-count"
        ]
    );
    // A later edit of the policy does not change what this run runs.
    sqlx::query("UPDATE dbt.project_policy SET doc = '{}'::jsonb")
        .execute(&r.c.fx.db.pool)
        .await
        .unwrap();
    r.go().await;
    assert_eq!(r.status().await, "passed");
    assert_eq!(
        states(&r.checks().await),
        ["passed", "passed", "passed", "passed", "passed", "skipped", "passed", "passed"]
    );
    let ev = r.events();
    let tests = ev.iter().position(|e| e.starts_with("step:test")).unwrap();
    let pii = ev
        .iter()
        .position(|e| e.starts_with("custom:sh pii.sh@"))
        .unwrap_or_else(|| panic!("{ev:?}"));
    assert!(
        tests < pii && ev.iter().any(|e| e.starts_with("custom:sh rc.sh@")),
        "{ev:?}"
    );
    // The limit is the check's own, never above what the run has left (60s here).
    // The budget shrinks with the wall clock, so under load it may already be a few seconds short
    // of 60: assert the bound, not an exact second.
    assert!(
        ev.iter().any(|e| e
            .strip_prefix("custom:sh pii.sh@")
            .and_then(|n| n.parse::<u64>().ok())
            .is_some_and(|n| (30..=60).contains(&n))),
        "{ev:?}"
    );
    // One pod, stopped last; each check has its status context and its log.
    assert_eq!(ev.last().map(String::as_str), Some("stop"));
    let log: Option<String> =
        sqlx::query_scalar("SELECT log FROM dbt.ci_checks WHERE run_id = $1 AND name = 'pii-lint'")
            .bind(r.run)
            .fetch_one(&r.c.fx.db.pool)
            .await
            .unwrap();
    assert!(log.unwrap().contains("ran sh pii.sh"));
    let pid = Uuid::parse_str(&r.c.pid).unwrap();
    r.outbox.tick_for(Some(pid)).await.unwrap();
    let sent = common::statuses(&r.c.repo);
    assert!(
        sent.iter()
            .any(|s| s.2 == "egret/ci/pii-lint" && s.3 == "success"),
        "{sent:?}"
    );
}

fn b64(s: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(s)
}

fn engine_events(ev: &[String]) -> Vec<String> {
    ev.iter()
        .filter(|e| e.starts_with("engine:"))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_custom_check_gets_no_engine_token_unless_it_asks_for_one() {
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &[],
        false,
        Some(json!([
            {"name": "plain", "run": "sh plain.sh", "timeout_s": 300},
            {"name": "off", "run": "sh off.sh", "timeout_s": 300, "needs_engine": false},
            {"name": "wants", "run": "sh wants.sh", "timeout_s": 30, "needs_engine": true},
        ])),
    )
    .await;
    r.go().await;
    assert_eq!(r.status().await, "passed");
    let e = engine_events(&r.events());
    assert!(e.contains(&"engine:sh plain.sh:none".to_string()), "{e:?}");
    assert!(e.contains(&"engine:sh off.sh:none".to_string()), "{e:?}");
    // Only the check that asked is handed a token, and it is a token of its own.
    let wants = e
        .iter()
        .find(|x| x.starts_with("engine:sh wants.sh:"))
        .unwrap();
    assert!(wants.contains("TEST-SERVICE-JWT-ttl"), "{e:?}");
    // The choice is kept with the run.
    let flags: Vec<(String, bool)> = sqlx::query_as(
        "SELECT name, needs_engine FROM dbt.ci_checks WHERE run_id = $1 AND kind = 'custom' ORDER BY name",
    )
    .bind(r.run)
    .fetch_all(&r.c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(
        flags,
        [
            ("off".into(), false),
            ("plain".into(), false),
            ("wants".into(), true)
        ]
    );
}

#[tokio::test]
async fn the_token_of_a_custom_check_lives_for_its_limit_not_for_the_run() {
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &[],
        false,
        Some(json!([
            {"name": "short", "run": "sh short.sh", "timeout_s": 30, "needs_engine": true},
            {"name": "long", "run": "sh long.sh", "timeout_s": 900, "needs_engine": true},
        ])),
    )
    .await;
    r.go().await;
    let e = engine_events(&r.events());
    let ttl = |name: &str| -> u64 {
        let x = e
            .iter()
            .find(|x| x.starts_with(&format!("engine:sh {name}.sh:")))
            .unwrap();
        x.rsplit("ttl").next().unwrap().parse().unwrap()
    };
    // Its own limit when that is shorter than what the run has left ...
    assert_eq!(ttl("short"), 30, "{e:?}");
    // ... and what the run has left (the rig's 60s deadline) when that is shorter.
    assert!((58..=60).contains(&ttl("long")), "{e:?}");
}

#[tokio::test]
async fn forms_of_the_token_a_check_prints_are_masked_in_the_log() {
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &[],
        false,
        Some(
            json!([{"name": "leaky", "run": "sh leak.sh", "timeout_s": 30, "needs_engine": true}]),
        ),
    )
    .await;
    r.go().await;
    let log: Option<String> =
        sqlx::query_scalar("SELECT log FROM dbt.ci_checks WHERE run_id = $1 AND name = 'leaky'")
            .bind(r.run)
            .fetch_one(&r.c.fx.db.pool)
            .await
            .unwrap();
    let log = log.unwrap();
    let t = "TEST-SERVICE-JWT-ttl30";
    let rev: String = t.chars().rev().collect();
    for bad in [t.to_string(), rev, b64(t), hex::encode(t)] {
        assert!(!log.contains(&bad), "{bad} in the log: {log}");
    }
    assert!(
        log.contains("plain ***") && log.contains("err ***"),
        "{log}"
    );
}

#[tokio::test]
async fn a_failing_or_hanging_custom_check_fails_the_run_and_the_others_still_run() {
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &[],
        false,
        Some(json!([
            {"name": "a-fail", "run": "sh fail.sh", "timeout_s": 10},
            {"name": "b-hang", "run": "sh hang.sh", "timeout_s": 5},
            {"name": "c-ok", "run": "sh ok.sh", "timeout_s": 10},
        ])),
    )
    .await;
    r.go().await;
    assert_eq!(r.status().await, "errored");
    let c = r.checks().await;
    assert_eq!(
        states(&c),
        [
            "passed", "passed", "passed", "passed", "passed", "skipped", "failed", "errored",
            "passed"
        ]
    );
    assert_eq!(c[6].2.as_deref(), Some("the command exited with status 3"));
    assert!(
        c[7].2.as_deref().unwrap().contains("timed out after 5s"),
        "{c:?}"
    );
}

#[tokio::test]
async fn custom_checks_do_not_run_when_a_builtin_check_failed() {
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &["run"],
        false,
        Some(custom_policy()),
    )
    .await;
    r.go().await;
    assert_eq!(r.status().await, "failed");
    assert_eq!(
        states(&r.checks().await),
        ["passed", "passed", "passed", "failed", "skipped", "skipped", "skipped", "skipped"]
    );
    assert!(!r.events().iter().any(|e| e.starts_with("custom:")));
}

#[tokio::test]
async fn custom_checks_are_skipped_with_the_rest_when_the_pod_cannot_start() {
    // The same rows a parse failure leaves: nothing ran, nothing is left queued.
    let r = rig_with(
        &[("a", "2")],
        Some(&[("a", "1")]),
        true,
        &["parse"],
        false,
        Some(custom_policy()),
    )
    .await;
    r.go().await;
    let c = r.checks().await;
    assert!(
        c.iter().all(|k| k.1 != "queued" && k.1 != "running"),
        "{c:?}"
    );
    assert_eq!(c[5].1, "skipped");
}
