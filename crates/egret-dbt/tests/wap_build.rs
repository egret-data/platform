//! The real write/audit steps of a WAP deployment (`PodWapBuilder`) against a fake pod: what it
//! runs, which schema its profile points at, and what it refuses.

mod common;
use axum::http::StatusCode;
use common::{engine, FakeTokens, Fixture, User};
use egret_dbt::wap_deploy::{BeforeBuild, DeployJob, WapBuilder};
use egret_dbt::{
    EngineDirectory, JobExecutor, LogLine, PodWapBuilder, RunPlanRow, Started, StepEnd,
};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Default)]
struct Seen {
    /// `start:<sha>`, `state`, `step:<command>`, `stop`.
    events: Vec<String>,
    /// The dbt version of every pod `start` was given.
    dbt_versions: Vec<String>,
    /// The `schema` of the profile each step got.
    schemas: Vec<String>,
}

/// The manifest, selection and limit the builder handed over.
type Told = (Vec<u8>, Option<Vec<String>>, Duration);

/// What the builder was told between parse and build; `refuse` fails it.
#[derive(Default)]
struct Before {
    refuse: bool,
    seen: Option<Arc<Mutex<Seen>>>,
    told: Mutex<Vec<Told>>,
}

#[async_trait::async_trait]
impl BeforeBuild for Before {
    async fn run(
        &self,
        manifest: &[u8],
        selected: Option<&[String]>,
        limit: Duration,
    ) -> Result<(), String> {
        if let Some(seen) = &self.seen {
            seen.lock().unwrap().events.push("before".into());
        }
        self.told.lock().unwrap().push((
            manifest.to_vec(),
            selected.map(<[String]>::to_vec),
            limit,
        ));
        if self.refuse {
            return Err("could not carry events into the build".into());
        }
        Ok(())
    }
}

struct Pod {
    seen: Arc<Mutex<Seen>>,
    /// artifact name -> bytes, by the command that wrote it (`parse`, `build`, `test`).
    written: HashMap<&'static str, HashMap<&'static str, Vec<u8>>>,
    last: Mutex<String>,
    fail: Vec<&'static str>,
    /// The database and deployment, to see what is recorded when the pod is created.
    probe: Option<(sqlx::PgPool, Uuid)>,
}

#[async_trait::async_trait]
impl JobExecutor for Pod {
    fn planned_pod_ref(&self, run: &RunPlanRow) -> Option<String> {
        Some(format!("pod-{}", run.id))
    }
    async fn start(&self, run: &RunPlanRow, git_ref: &str) -> Result<Started, String> {
        if let Some((pool, dep)) = &self.probe {
            let recorded: Option<String> =
                sqlx::query_scalar("SELECT wap->>'pod' FROM dbt.deployments WHERE id = $1")
                    .bind(dep)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            let named = recorded.as_deref() == Some(format!("pod-{}", run.id).as_str());
            let mut s = self.seen.lock().unwrap();
            s.events.push(format!("recorded:{named}"));
        }
        let mut s = self.seen.lock().unwrap();
        s.events.push(format!("start:{git_ref}"));
        s.dbt_versions.push(run.dbt_version.clone());
        Ok(Started {
            pod_ref: format!("pod-{}", run.id),
            git_sha: git_ref.to_string(),
        })
    }
    async fn put_state(&self, _: &str, _: &[u8]) -> Result<String, String> {
        self.seen.lock().unwrap().events.push("state".into());
        Ok("/state".into())
    }
    async fn run_step(
        &self,
        _: &str,
        _: usize,
        command: &str,
        engine: &Value,
        _: Duration,
        _: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        let mut s = self.seen.lock().unwrap();
        s.events.push(format!("step:{command}"));
        s.schemas
            .push(engine["schema"].as_str().unwrap().to_string());
        *self.last.lock().unwrap() = command.split_whitespace().next().unwrap().to_string();
        if let Some(why) = common::pod_refusal(command, "/state") {
            s.events.push(format!("refused:{command}: {why}"));
            return StepEnd::Failed("dbt exited with status 2".into());
        }
        if self.fail.iter().any(|c| command.starts_with(c)) {
            return StepEnd::Failed("dbt exited with status 1".into());
        }
        StepEnd::Success
    }
    async fn artifact(&self, _: &str, name: &str) -> Option<Vec<u8>> {
        let last = self.last.lock().unwrap().clone();
        self.written.get(last.as_str())?.get(name).cloned()
    }
    async fn abandon(&self, _: &RunPlanRow) {}
    async fn cancel(&self, pod: &str) {
        self.seen
            .lock()
            .unwrap()
            .events
            .push(format!("cancel:{pod}"));
    }
    async fn stop(&self, _: &str) {
        self.seen.lock().unwrap().events.push("stop".into());
    }
    async fn pods(&self) -> Vec<String> {
        vec![]
    }
}

fn manifest(schema: &str) -> Vec<u8> {
    json!({"nodes": {
        "model.s.stg": {"resource_type":"model","name":"stg","schema":schema,"depends_on":{"nodes":[]}},
        "model.s.orders": {"resource_type":"model","name":"orders","schema":schema,
            "depends_on":{"nodes":["model.s.stg"]}},
        "test.s.unique_orders_id": {"resource_type":"test","name":"unique_orders_id",
            "attached_node":"model.s.orders","depends_on":{"nodes":["model.s.orders"]}},
    }, "macros": {}})
    .to_string()
    .into_bytes()
}

fn results(rs: &[(&str, &str)]) -> Vec<u8> {
    json!({"results": rs.iter().map(|(i, s)| json!({"unique_id": i, "status": s})).collect::<Vec<_>>()})
        .to_string()
        .into_bytes()
}

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng, "dev_catalog": "dbt_dev"});
    let (s, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project = p["id"].as_str().unwrap().parse().unwrap();
    Ctx { fx, admin, project }
}

impl Ctx {
    async fn call(&self, m: &str, rest: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                m,
                &format!("/projects/{}{rest}", self.project),
                Some(&self.admin),
                true,
                &body.to_string(),
            )
            .await
    }

    /// The engine reports `catalog` as attached, by that name.
    async fn attach(&self, catalog: &str) {
        let cat: Uuid = sqlx::query_scalar(
            "INSERT INTO registry.catalogs (name, kind, config) VALUES ($1, 'iceberg', '{}'::jsonb) \
             ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
        )
        .bind(catalog)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
             SELECT d.engine_id, $2 FROM dbt.projects p JOIN query.databases d \
               ON d.id = p.engine_database_id WHERE p.id = $1 ON CONFLICT DO NOTHING",
        )
        .bind(self.project)
        .bind(cat)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    /// A WAP environment (adopted unless `adopted` is false) and a release, deployed.
    async fn deployment(&self, adopted: bool) -> (Uuid, Uuid, Uuid) {
        self.attach("analytics").await;
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                json!({"name": "qa", "deployment_type": "staging",
                "target_catalog": "analytics", "target_schema": "mart"}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        let (s, _) = self
            .call(
                "PUT",
                &format!("/environments/{env}/wap"),
                json!({"enabled": true}),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        if adopted {
            sqlx::query("UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopted}', 'true') WHERE id = $1")
                .bind(env)
                .execute(&self.fx.db.pool)
                .await
                .unwrap();
        }
        let (s, r) = self
            .call("POST", "/releases", json!({"sha": "a".repeat(40)}))
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let rel: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        let (s, d) = self
            .call(
                "POST",
                &format!("/environments/{env}/deployments"),
                json!({"release_id": rel, "kind": "promote", "confirm_adopt": true}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{d}");
        (env, rel, d["id"].as_str().unwrap().parse().unwrap())
    }
}

fn pod(seen: &Arc<Mutex<Seen>>, schema: &str, test: &str) -> Pod {
    let m = manifest(schema);
    let mut written: HashMap<&'static str, HashMap<&'static str, Vec<u8>>> = HashMap::new();
    written.insert("parse", HashMap::from([("manifest.json", m.clone())]));
    written.insert(
        "build",
        HashMap::from([
            ("manifest.json", m.clone()),
            (
                "run_results.json",
                results(&[("model.s.stg", "success"), ("model.s.orders", "success")]),
            ),
        ]),
    );
    written.insert(
        "test",
        HashMap::from([
            ("manifest.json", m),
            (
                "run_results.json",
                results(&[("test.s.unique_orders_id", test)]),
            ),
        ]),
    );
    Pod {
        seen: seen.clone(),
        written,
        last: Mutex::default(),
        fail: vec![],
        probe: None,
    }
}

impl Ctx {
    async fn job(&self) -> DeployJob {
        let (env, rel, dep) = self.deployment(true).await;
        let r = sqlx::query(
            "SELECT p.workspace_id, p.engine_database_id, r.number, e.run_as_principal \
               FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
               JOIN dbt.releases r ON r.id = $2 WHERE e.id = $1",
        )
        .bind(env)
        .bind(rel)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap();
        DeployJob {
            workspace: r.get("workspace_id"),
            project: self.project,
            environment: env,
            deployment: dep,
            release: rel,
            number: r.get("number"),
            database: r.get("engine_database_id"),
            catalog: "analytics".into(),
            schema: "mart".into(),
            run_as: r.get("run_as_principal"),
            adopted: true,
            rollback: false,
            build: None,
            full: false,
            claim: self.claim(dep).await,
        }
    }

    /// The claim a worker takes on the deployment before it builds.
    async fn claim(&self, dep: Uuid) -> String {
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'deploying', phase = 'writing', \
             wap = wap || '{\"claim\":\"me\"}' WHERE id = $1",
        )
        .bind(dep)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        "me".into()
    }

    async fn recorded_pod(&self, dep: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT wap->>'pod' FROM dbt.deployments WHERE id = $1")
            .bind(dep)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    fn builder(&self, p: Pod) -> PodWapBuilder {
        PodWapBuilder::new(
            self.fx.db.clone(),
            Arc::new(p),
            Arc::new(FakeTokens),
            EngineDirectory::new(self.fx.db.clone()),
            Duration::from_secs(60),
        )
    }
}

#[tokio::test]
async fn the_build_runs_in_the_release_schema_and_reports_what_it_wrote() {
    let c = setup().await;
    let j = c.job().await;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let b = c.builder(pod(&seen, "mart__r1", "pass"));
    assert_eq!(b.schemas(&j).await.unwrap(), vec!["mart".to_string()]);
    let out = b.write(&j, &Before::default()).await.unwrap();
    assert_eq!((out.rebuilt, out.reused), (2, 0));
    assert_eq!(
        out.models
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        ["stg", "orders"],
        "dependency order"
    );
    assert!(out.models.iter().all(|m| m.schema == "mart"));
    let s = seen.lock().unwrap();
    assert_eq!(
        s.events.first().unwrap(),
        &format!("start:{}", "a".repeat(40))
    );
    assert_eq!(s.events.last().unwrap(), "stop", "{:?}", s.events);
    assert!(s.events.contains(&"step:parse".to_string()));
    assert!(
        s.events
            .iter()
            .any(|e| e == "step:build --exclude resource_type:test"),
        "{:?}",
        s.events
    );
    assert!(s.schemas.iter().all(|x| x == "mart__r1"), "{:?}", s.schemas);
}

#[tokio::test]
async fn a_model_written_outside_the_release_schema_is_refused_before_anything_is_built() {
    let c = setup().await;
    let j = c.job().await;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let b = c.builder(pod(&seen, "mart__r1_extra", "pass"));
    let e = b.write(&j, &Before::default()).await.unwrap_err();
    assert!(e.starts_with("wap_macro_conflict"), "{e}");
    let s = seen.lock().unwrap();
    assert!(
        !s.events.iter().any(|e| e.starts_with("step:build")),
        "{:?}",
        s.events
    );
    assert_eq!(s.events.last().unwrap(), "stop");
}

#[tokio::test]
async fn a_deployment_builds_with_the_environments_dbt_version_then_the_projects() {
    let c = setup().await;
    let j = c.job().await;
    // The release carries the project's version (1.12), the environment its own (1.11): D3 says
    // the environment's wins.
    sqlx::query("UPDATE dbt.projects SET dbt_version = '1.12' WHERE id = $1")
        .bind(j.project)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.releases SET dbt_version = '1.12' WHERE id = $1")
        .bind(j.release)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.environments SET dbt_version = '1.11' WHERE id = $1")
        .bind(j.environment)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    c.builder(pod(&seen, "mart__r1", "pass"))
        .write(&j, &Before::default())
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap().dbt_versions, vec!["1.11"]);

    // An empty environment version falls back to the project's.
    sqlx::query("UPDATE dbt.environments SET dbt_version = '' WHERE id = $1")
        .bind(j.environment)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    c.builder(pod(&seen, "mart__r1", "pass"))
        .write(&j, &Before::default())
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap().dbt_versions, vec!["1.12"]);
}

#[tokio::test]
async fn a_release_with_its_own_generate_schema_name_is_a_macro_conflict() {
    let c = setup().await;
    let j = c.job().await;
    let m = json!({"nodes": {}, "macros": {"macro.shop.generate_schema_name":
        {"name": "generate_schema_name", "package_name": "shop"}}});
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3)",
    )
    .bind(j.project)
    .bind(j.release)
    .bind(m.to_string().into_bytes())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let e = c
        .builder(pod(&seen, "mart__r1", "pass"))
        .schemas(&j)
        .await
        .unwrap_err();
    assert!(e.starts_with("wap_macro_conflict"), "{e}");
}

#[tokio::test]
async fn a_failing_test_is_reported_not_raised_and_a_missing_result_is_an_error() {
    let c = setup().await;
    let j = c.job().await;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut p = pod(&seen, "mart__r1", "fail");
    p.fail = vec!["test"];
    let out = c.builder(p).audit(&j).await.unwrap();
    assert_eq!(out.tests.len(), 1);
    assert_eq!(
        (
            out.tests[0].name.as_str(),
            out.tests[0].status.as_str(),
            out.tests[0].model.as_deref()
        ),
        ("unique_orders_id", "fail", Some("orders"))
    );
    let mut none = pod(&seen, "mart__r1", "pass");
    none.written.remove("test");
    assert!(
        c.builder(none).audit(&j).await.is_err(),
        "no results never passes"
    );
}

#[tokio::test]
async fn a_build_that_fails_is_an_error_and_the_pod_is_stopped() {
    let c = setup().await;
    let j = c.job().await;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut p = pod(&seen, "mart__r1", "pass");
    p.fail = vec!["build"];
    assert!(c.builder(p).write(&j, &Before::default()).await.is_err());
    assert_eq!(seen.lock().unwrap().events.last().unwrap(), "stop");
}

#[tokio::test]
async fn a_redeploy_full_builds_without_a_state_manifest_and_selects_everything() {
    let c = setup().await;
    let mut j = c.job().await;
    j.build = Some(7);
    j.full = true;
    sqlx::query("UPDATE dbt.deployments SET from_release_id = $2 WHERE id = $1")
        .bind(j.deployment)
        .bind(j.release)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3)",
    )
    .bind(j.project)
    .bind(j.release)
    .bind(manifest("mart__r1_7"))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let b = c.builder(pod(&seen, "mart__r1_7", "pass"));
    let out = b.write(&j, &Before::default()).await.unwrap();
    assert_eq!((out.rebuilt, out.reused), (2, 0));
    {
        let s = seen.lock().unwrap();
        assert!(!s.events.contains(&"state".to_string()), "{:?}", s.events);
        assert!(
            s.events
                .iter()
                .any(|e| e == "step:build --exclude resource_type:test"),
            "{:?}",
            s.events
        );
        assert!(
            !s.events.iter().any(|e| e.contains("state:modified")),
            "{:?}",
            s.events
        );
        assert!(
            s.schemas.iter().all(|x| x == "mart__r1_7"),
            "{:?}",
            s.schemas
        );
    }
    let seen2 = Arc::new(Mutex::new(Seen::default()));
    let out = c
        .builder(pod(&seen2, "mart__r1_7", "pass"))
        .audit(&j)
        .await
        .unwrap();
    assert_eq!(out.tests.len(), 1);
    let s2 = seen2.lock().unwrap();
    assert!(!s2.events.contains(&"state".to_string()), "{:?}", s2.events);
    assert!(
        s2.events.iter().any(|e| e == "step:test"),
        "{:?}",
        s2.events
    );
    assert!(
        s2.schemas.iter().all(|x| x == "mart__r1_7"),
        "{:?}",
        s2.schemas
    );
}

/// Writes `j` with a compile that picks `model.s.orders`; the steps run and what was told.
async fn write_and_record(c: &Ctx, j: &DeployJob, refuse: bool) -> (Vec<String>, Before, bool) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut p = pod(&seen, "mart__r1", "pass");
    p.written.insert(
        "compile",
        HashMap::from([(
            "run_results.json",
            results(&[("model.s.orders", "success")]),
        )]),
    );
    let before = Before {
        refuse,
        seen: Some(seen.clone()),
        ..Before::default()
    };
    let ok = c.builder(p).write(j, &before).await.is_ok();
    let steps = seen
        .lock()
        .unwrap()
        .events
        .iter()
        .filter_map(|e| match e.as_str() {
            "before" | "stop" => Some(e.clone()),
            r if r.starts_with("refused:") => Some(e.clone()),
            e => Some(e.strip_prefix("step:")?.split(' ').next()?.to_string()),
        })
        .collect();
    (steps, before, ok)
}

async fn run_the_release(c: &Ctx, j: &DeployJob) {
    sqlx::query(
        "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3)",
    )
    .bind(j.project)
    .bind(j.release)
    .bind(manifest("mart__r1"))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE dbt.deployments SET from_release_id = release_id WHERE id = $1")
        .bind(j.deployment)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn what_runs_before_the_build_gets_the_builds_own_manifest_and_selection() {
    let c = setup().await;
    let mut j = c.job().await;
    // No release runs yet: no baseline, so everything is built.
    let (steps, before, ok) = write_and_record(&c, &j, false).await;
    assert!(ok);
    assert_eq!(steps, ["parse", "before", "build", "stop"]);
    assert_eq!(
        *before.told.lock().unwrap(),
        [(manifest("mart__r1"), None, Duration::from_secs(60))]
    );

    run_the_release(&c, &j).await;
    let (steps, before, ok) = write_and_record(&c, &j, false).await;
    assert!(ok);
    assert_eq!(steps, ["parse", "compile", "before", "build", "stop"]);
    assert_eq!(
        before.told.lock().unwrap()[0].1,
        Some(vec!["model.s.orders".to_string()])
    );

    j.full = true;
    let (steps, before, _) = write_and_record(&c, &j, false).await;
    assert_eq!(steps, ["parse", "before", "build", "stop"]);
    assert_eq!(before.told.lock().unwrap()[0].1, None);
}

/// A write-audit-publish write and audit send only commands the job pod accepts, with and without
/// a baseline.
#[tokio::test]
async fn every_command_a_wap_build_sends_passes_the_job_pods_check() {
    let c = setup().await;
    let j = c.job().await;
    for with_baseline in [false, true] {
        if with_baseline {
            run_the_release(&c, &j).await;
        }
        let (steps, _, ok) = write_and_record(&c, &j, false).await;
        assert!(
            !steps.iter().any(|s| s.starts_with("refused:")),
            "{steps:?}"
        );
        assert!(ok, "{steps:?}");
        let seen = Arc::new(Mutex::new(Seen::default()));
        let _ = c.builder(pod(&seen, "mart__r1", "pass")).audit(&j).await;
        let events = seen.lock().unwrap().events.clone();
        assert!(
            events.iter().any(|e| e.starts_with("step:test")),
            "{events:?}"
        );
        assert!(
            !events.iter().any(|e| e.starts_with("refused:")),
            "{events:?}"
        );
    }
}

#[tokio::test]
async fn nothing_is_built_when_what_runs_before_the_build_fails() {
    let c = setup().await;
    let j = c.job().await;
    let (steps, _, ok) = write_and_record(&c, &j, true).await;
    assert!(!ok);
    assert_eq!(steps, ["parse", "before", "stop"]);
}

#[tokio::test]
async fn the_pod_of_a_build_is_recorded_before_it_exists_and_forgotten_once_closed() {
    let c = setup().await;
    let j = c.job().await;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut p = pod(&seen, "mart__r1", "pass");
    p.probe = Some((c.fx.db.pool.clone(), j.deployment));
    c.builder(p).audit(&j).await.unwrap();
    assert_eq!(seen.lock().unwrap().events[0], "recorded:true");
    assert_eq!(c.recorded_pod(j.deployment).await, None);
}

#[tokio::test]
async fn a_worker_that_lost_the_deployment_starts_no_pod() {
    let c = setup().await;
    let mut j = c.job().await;
    j.claim = "someone who lost it".into();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let e = c
        .builder(pod(&seen, "mart__r1", "pass"))
        .audit(&j)
        .await
        .unwrap_err();
    assert!(e.contains("another worker"), "{e}");
    assert_eq!(seen.lock().unwrap().events, Vec::<String>::new());
}

#[tokio::test]
async fn a_left_over_pod_is_cancelled_and_then_stopped() {
    let c = setup().await;
    let seen = Arc::new(Mutex::new(Seen::default()));
    c.builder(pod(&seen, "mart__r1", "pass"))
        .stop_pod("pod-dead")
        .await;
    assert_eq!(seen.lock().unwrap().events, ["cancel:pod-dead", "stop"]);
}
