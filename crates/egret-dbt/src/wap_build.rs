//! The write and audit steps of a write-audit-publish deployment, run in the same ephemeral pod
//! the jobs use. `write` builds the release into `<schema>__r<n>` (the profile's schema is the
//! release schema, so dbt writes there and nowhere else); `audit` runs the tests against it.
//! Neither publishes anything: the views are the deployment's last phase.
//!
//! A project that gives its models other schemas (`+schema`) would write outside the release
//! schema, which the guard did not protect: that is refused after `dbt parse`, before anything is
//! built.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egret_metastore::Db;
use serde_json::Value;
use sqlx::FromRow;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::engine::{DbtEngineTokens, EngineDirectory};
use crate::job_runner::{with_defer, JobExecutor, StepEnd};
use crate::run_store::RunPlanRow;
use crate::wap_deploy::{
    manifest_macro_conflict, AuditOut, AuditTest, BeforeBuild, BuildOut, DeployJob, WapBuilder,
    WapModel,
};

/// What `dbt` built or tested, read from `run_results.json` and `manifest.json`.
const BUILT: [&str; 3] = ["model", "seed", "snapshot"];

/// Default limit, in seconds, for the copy of history tables and for the build after it: one WAP
/// pod's deadline covers one of each.
pub const WAP_LIMIT_S: i64 = 6 * 60 * 60;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Built {
    /// The nodes the build wrote, in dependency order.
    pub order: Vec<(String, String)>,
    /// Every node egret publishes, whether this build touched it or not.
    pub total: usize,
}

/// The models, seeds and snapshots of `manifest` in dependency order as (unique id, name). Errors
/// (a message starting `wap_macro_conflict`) when one of them is written to a schema other than
/// `schema`.
pub(crate) fn nodes_of(manifest: &[u8], schema: &str) -> Result<Vec<(String, String)>, String> {
    let v: Value = serde_json::from_slice(manifest).map_err(|_| "manifest.json is not JSON")?;
    let nodes = v
        .get("nodes")
        .and_then(Value::as_object)
        .ok_or("manifest.json has no nodes")?;
    let mut mine: BTreeMap<&str, (&str, Vec<&str>)> = BTreeMap::new();
    for (id, n) in nodes {
        let kind = n.get("resource_type").and_then(Value::as_str).unwrap_or("");
        if !BUILT.contains(&kind) {
            continue;
        }
        let name = n.get("name").and_then(Value::as_str).unwrap_or(id);
        let at = n.get("schema").and_then(Value::as_str).unwrap_or("");
        if at != schema {
            return Err(format!(
                "wap_macro_conflict: {name} is written to schema {at}, not {schema}; \
                 write-audit-publish builds one schema per environment"
            ));
        }
        let deps = n
            .pointer("/depends_on/nodes")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        mine.insert(id, (name, deps));
    }
    // Kahn, ties by id so the order is stable.
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    while out.len() < mine.len() {
        let ready: Vec<&str> = mine
            .iter()
            .filter(|(id, (_, deps))| {
                !done.contains(*id)
                    && deps
                        .iter()
                        .all(|d| done.contains(d) || !mine.contains_key(d))
            })
            .map(|(id, _)| *id)
            .collect();
        if ready.is_empty() {
            return Err("manifest.json has a dependency cycle".into());
        }
        for id in ready {
            done.insert(id);
            out.push((id.to_string(), mine[id].0.to_string()));
        }
    }
    Ok(out)
}

/// The results of `run_results.json` as (unique id, status).
pub(crate) fn results_of(run_results: &[u8]) -> Result<Vec<(String, String)>, String> {
    let v: Value =
        serde_json::from_slice(run_results).map_err(|_| "run_results.json is not JSON")?;
    let rs = v
        .get("results")
        .and_then(Value::as_array)
        .ok_or("run_results.json has no results")?;
    Ok(rs
        .iter()
        .filter_map(|r| {
            Some((
                r.get("unique_id")?.as_str()?.to_string(),
                r.get("status")?.as_str()?.to_string(),
            ))
        })
        .collect())
}

/// What a build did: error on the first node that did not succeed, else the nodes it wrote.
pub(crate) fn built_of(manifest: &[u8], run_results: &[u8], schema: &str) -> Result<Built, String> {
    let order = nodes_of(manifest, schema)?;
    let results = results_of(run_results)?;
    let status: HashMap<&str, &str> = results
        .iter()
        .map(|(i, s)| (i.as_str(), s.as_str()))
        .collect();
    let mut wrote = Vec::new();
    for (id, name) in &order {
        match status.get(id.as_str()).copied() {
            None => {}
            Some("success") | Some("pass") => wrote.push((id.clone(), name.clone())),
            Some(s) => return Err(format!("{name} ended {s}")),
        }
    }
    Ok(Built {
        total: order.len(),
        order: wrote,
    })
}

/// The tests of a `dbt test` run: name, status (`warn` counts as a pass: the project chose not to
/// make it fail) and the model each is attached to.
pub(crate) fn tests_of(manifest: &[u8], run_results: &[u8]) -> Result<Vec<AuditTest>, String> {
    let m: Value = serde_json::from_slice(manifest).map_err(|_| "manifest.json is not JSON")?;
    let nodes = m.get("nodes").and_then(Value::as_object);
    let name_of = |id: &str| {
        nodes
            .and_then(|n| n.get(id))
            .and_then(|n| n.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Ok(results_of(run_results)?
        .into_iter()
        .filter(|(id, _)| id.starts_with("test."))
        .map(|(id, status)| {
            let node = nodes.and_then(|n| n.get(&id));
            let model = node
                .and_then(|n| {
                    n.get("attached_node")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            n.pointer("/depends_on/nodes")?
                                .as_array()?
                                .iter()
                                .filter_map(Value::as_str)
                                .find(|d| !d.starts_with("macro."))
                                .map(str::to_string)
                        })
                })
                .and_then(|m| name_of(&m));
            AuditTest {
                name: name_of(&id).unwrap_or_else(|| id.clone()),
                status: if status == "warn" {
                    "pass".into()
                } else {
                    status
                },
                model,
            }
        })
        .collect())
}

#[derive(FromRow)]
struct Ctx {
    repo_url: String,
    default_branch: String,
    subdirectory: String,
    dbt_version: String,
    sha: String,
    env_vars: Value,
}

/// Builds and audits a release in an ephemeral pod, as the environment's run-as account.
pub struct PodWapBuilder {
    db: Db,
    exec: Arc<dyn JobExecutor>,
    tokens: Arc<dyn DbtEngineTokens>,
    engines: EngineDirectory,
    timeout: Duration,
}

struct Pod<'a> {
    b: &'a PodWapBuilder,
    deployment: Uuid,
    plan: RunPlanRow,
    pod: String,
    /// The `--state` directory, when there is a baseline to defer to.
    state: Option<String>,
    deadline: Instant,
    idx: usize,
}

impl PodWapBuilder {
    pub fn new(
        db: Db,
        exec: Arc<dyn JobExecutor>,
        tokens: Arc<dyn DbtEngineTokens>,
        engines: EngineDirectory,
        timeout: Duration,
    ) -> Self {
        Self {
            db,
            exec,
            tokens,
            engines,
            timeout,
        }
    }

    async fn load(&self, j: &DeployJob) -> Result<Ctx, String> {
        sqlx::query_as(
            "SELECT p.repo_url, p.default_branch, p.subdirectory, \
                    CASE WHEN btrim(e.dbt_version) = '' THEN p.dbt_version ELSE e.dbt_version END AS dbt_version, \
                    r.sha, e.env_vars \
               FROM dbt.environments e \
               JOIN dbt.projects p ON p.id = e.project_id \
               JOIN dbt.releases r ON r.project_id = p.id \
              WHERE e.id = $1 AND p.id = $2 AND p.workspace_id = $3 AND r.id = $4",
        )
        .bind(j.environment)
        .bind(j.project)
        .bind(j.workspace)
        .bind(j.release)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(|_| "egret could not read the deployment".to_string())?
        .ok_or_else(|| "the deployment's release was not found".to_string())
    }

    /// The compiled manifest of the release the environment runs now (what `state:modified`
    /// compares to), or of this release when asked for it.
    async fn manifest(&self, j: &DeployJob, release: Option<Uuid>) -> Option<Vec<u8>> {
        let sql = if release.is_some() {
            "SELECT content FROM dbt.release_manifests WHERE project_id = $1 AND release_id = $2"
        } else {
            "SELECT m.content FROM dbt.deployments d \
               JOIN dbt.release_manifests m \
                 ON m.release_id = d.from_release_id AND m.project_id = d.project_id \
              WHERE d.project_id = $1 AND d.id = $2"
        };
        sqlx::query_scalar(sql)
            .bind(j.project)
            .bind(release.unwrap_or(j.deployment))
            .fetch_optional(&self.db.pool)
            .await
            .ok()
            .flatten()
    }

    /// Records `pod` on the deployment, for whoever takes it over from a worker that is gone.
    /// Refused to a worker that no longer holds it: it must not start or keep a pod.
    async fn record_pod(&self, j: &DeployJob, pod: &str) -> Result<(), String> {
        let n = sqlx::query(
            "UPDATE dbt.deployments SET wap = wap || jsonb_build_object('pod', $2::text) \
             WHERE id = $1 AND status = 'deploying' AND wap->>'claim' = $3",
        )
        .bind(j.deployment)
        .bind(pod)
        .bind(&j.claim)
        .execute(&self.db.pool)
        .await
        .map_err(|_| "egret could not record the build's pod".to_string())?
        .rows_affected();
        if n == 0 {
            return Err("another worker took the deployment over".into());
        }
        Ok(())
    }

    async fn open(&self, j: &DeployJob) -> Result<Pod<'_>, String> {
        let c = self.load(j).await?;
        let plan = RunPlanRow {
            id: Uuid::new_v4(),
            project_id: j.project,
            workspace_id: j.workspace,
            job_id: Some(Uuid::nil()),
            freshness: false,
            environment_id: j.environment,
            git_ref: Some(c.sha.clone()),
            release_id: Some(j.release),
            pinned_sha: Some(c.sha.clone()),
            steps: vec![],
            timeout_s: self.timeout.as_secs() as i32,
            copy_timeout_s: self.timeout.as_secs() as i32,
            generate_docs: false,
            env_git_ref: None,
            target_catalog: j.catalog.clone(),
            // The profile's schema: dbt writes the release here.
            target_schema: j.release_schema(&j.schema),
            dbt_version: c.dbt_version,
            env_vars: c.env_vars,
            secret_env: serde_json::json!({}),
            secret_values: Default::default(),
            run_as_principal: j.run_as.clone(),
            engine_database_id: j.database,
            repo_url: c.repo_url,
            default_branch: c.default_branch,
            subdirectory: c.subdirectory,
            defer_environment_id: None,
            defer_job_id: None,
        };
        // Before the pod exists, when its name is known by then: a clone can outlast a worker.
        if let Some(planned) = self.exec.planned_pod_ref(&plan) {
            self.record_pod(j, &planned).await?;
        }
        let started = match self.exec.start(&plan, &c.sha).await {
            Ok(s) => s,
            Err(e) => {
                self.exec.abandon(&plan).await;
                return Err(first_line(&e));
            }
        };
        if started.git_sha != c.sha {
            self.exec.stop(&started.pod_ref).await;
            return Err("the pod checked out another commit than the release".into());
        }
        // The name it got, and that the deployment is still this worker's after the start.
        if let Err(e) = self.record_pod(j, &started.pod_ref).await {
            self.exec.stop(&started.pod_ref).await;
            return Err(e);
        }
        let mut pod = Pod {
            b: self,
            deployment: j.deployment,
            plan,
            pod: started.pod_ref,
            state: None,
            deadline: Instant::now() + self.timeout,
            idx: 0,
        };
        // A rerun of the current release builds every model in a fresh schema: the current
        // release's manifest as baseline would select nothing (`state:modified+`), so no
        // baseline is staged for it.
        if !j.full {
            if let Some(m) = self.manifest(j, None).await {
                match self.exec.put_state(&pod.pod, &m).await {
                    Ok(dir) => pod.state = Some(dir),
                    Err(e) => {
                        pod.close().await;
                        return Err(first_line(&e));
                    }
                }
            }
        }
        Ok(pod)
    }
}

impl Pod<'_> {
    async fn close(&self) {
        self.b.exec.stop(&self.pod).await;
        // A record that stays only makes a later take-over stop a pod that is gone.
        let _ = sqlx::query(
            "UPDATE dbt.deployments SET wap = wap - 'pod' WHERE id = $1 AND wap->>'pod' = $2",
        )
        .bind(self.deployment)
        .bind(&self.pod)
        .execute(&self.b.db.pool)
        .await;
    }

    async fn artifact(&self, name: &str) -> Option<Vec<u8>> {
        self.b.exec.artifact(&self.pod, name).await
    }

    /// One dbt command with a fresh run-as token. `Ok(true)` when dbt succeeded, `Ok(false)` when
    /// it exited non-zero (a failing test does), `Err` when it could not run at all.
    async fn step(&mut self, command: &str) -> Result<bool, String> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the build timed out".into());
        }
        let ident = self
            .b
            .tokens
            .mint_service(&self.plan.run_as_principal, remaining.as_secs().max(1))
            .await
            .map_err(|_| "principal_inactive: the run-as principal cannot be used".to_string())?;
        let engine = self
            .b
            .engines
            .profile(
                self.plan.workspace_id,
                self.plan.engine_database_id,
                &self.plan.target_catalog,
                &self.plan.target_schema,
                &ident,
            )
            .await
            .map_err(|_| "the project's engine was not found".to_string())?;
        let command = match &self.state {
            Some(dir) => with_defer(command, dir),
            None => command.to_string(),
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<(String, String)>();
        let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let end = self
            .b
            .exec
            .run_step(&self.pod, self.idx, &command, &engine, remaining, tx)
            .await;
        self.idx += 1;
        let _ = drain.await;
        match end {
            StepEnd::Success => Ok(true),
            StepEnd::Failed(_) => Ok(false),
            StepEnd::TimedOut => Err("the build timed out".into()),
            StepEnd::Cancelled => Err("the build was cancelled".into()),
        }
    }
}

impl Pod<'_> {
    /// What `state:modified+` picks, from a compile with the same baseline as the build. `None`
    /// (every model) when the compile cannot say.
    async fn selected(&mut self) -> Result<Option<Vec<String>>, String> {
        if !self.step("compile --select state:modified+").await? {
            return Ok(None);
        }
        Ok(self
            .artifact("run_results.json")
            .await
            .and_then(|r| Some(results_of(&r).ok()?.into_iter().map(|(id, _)| id).collect())))
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(300).collect()
}

#[async_trait::async_trait]
impl WapBuilder for PodWapBuilder {
    /// dbt is interrupted first, so that it cancels its warehouse queries.
    async fn stop_pod(&self, pod: &str) {
        self.exec.cancel(pod).await;
        self.exec.stop(pod).await;
    }

    async fn schemas(&self, j: &DeployJob) -> Result<Vec<String>, String> {
        // The release's compiled manifest, when there is one: a project that has its own
        // `generate_schema_name` cannot be built into one schema. One without a manifest is
        // checked by `write`, after `dbt parse`.
        if let Some(m) = self.manifest(j, Some(j.release)).await {
            if let Some(id) = manifest_macro_conflict(&m) {
                return Err(format!(
                    "wap_macro_conflict: {id} replaces the macro write-audit-publish supplies"
                ));
            }
        }
        Ok(vec![j.schema.clone()])
    }

    async fn write(&self, j: &DeployJob, before: &dyn BeforeBuild) -> Result<BuildOut, String> {
        let release_schema = j.release_schema(&j.schema);
        let mut pod = self.open(j).await?;
        let out = async {
            if !pod.step("parse").await? {
                return Err("dbt parse failed".to_string());
            }
            let manifest = pod
                .artifact("manifest.json")
                .await
                .ok_or("the parse wrote no manifest")?;
            if let Some(id) = manifest_macro_conflict(&manifest) {
                return Err(format!(
                    "wap_macro_conflict: {id} replaces the macro write-audit-publish supplies"
                ));
            }
            // Refuse before anything is written: a node outside the release schema is outside
            // the grants too.
            nodes_of(&manifest, &release_schema)?;
            let select = if pod.state.is_some() && !j.full {
                " --select state:modified+"
            } else {
                ""
            };
            let selected = if select.is_empty() {
                None
            } else {
                pod.selected().await?
            };
            before
                .run(&manifest, selected.as_deref(), self.timeout)
                .await?;
            // The build's own time starts now: what ran before it does not count against it.
            pod.deadline = Instant::now() + self.timeout;
            let ok = pod
                .step(&format!("build{select} --exclude resource_type:test"))
                .await?;
            let manifest = pod
                .artifact("manifest.json")
                .await
                .ok_or("the build wrote no manifest")?;
            let results = pod.artifact("run_results.json").await;
            let built = match results {
                Some(r) => built_of(&manifest, &r, &release_schema)?,
                None if ok => return Err("the build wrote no run_results.json".into()),
                None => return Err("dbt build failed".into()),
            };
            if !ok {
                return Err("dbt build failed".into());
            }
            Ok(BuildOut {
                run_id: None,
                rebuilt: built.order.len() as i32,
                reused: (built.total - built.order.len()) as i32,
                models: built
                    .order
                    .into_iter()
                    .map(|(_, name)| WapModel {
                        schema: j.schema.clone(),
                        name,
                    })
                    .collect(),
            })
        }
        .await;
        pod.close().await;
        out
    }

    async fn audit(&self, j: &DeployJob) -> Result<AuditOut, String> {
        let mut pod = self.open(j).await?;
        let out = async {
            // A failing test makes dbt exit non-zero and still writes its results.
            let select = if pod.state.is_some() && !j.full {
                " --select state:modified+"
            } else {
                ""
            };
            pod.step(&format!("test{select}")).await?;
            let rr = pod
                .artifact("run_results.json")
                .await
                .ok_or("the tests wrote no run_results.json")?;
            let manifest = pod
                .artifact("manifest.json")
                .await
                .ok_or("the tests wrote no manifest")?;
            Ok(AuditOut {
                tests: tests_of(&manifest, &rr)?,
            })
        }
        .await;
        pod.close().await;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Vec<u8> {
        json!({"nodes": {
            "model.s.orders": {"resource_type":"model","name":"orders","schema":"mart__r3",
                "depends_on":{"nodes":["model.s.stg"]}},
            "model.s.stg": {"resource_type":"model","name":"stg","schema":"mart__r3",
                "depends_on":{"nodes":[]}},
            "test.s.unique_orders_id": {"resource_type":"test","name":"unique_orders_id",
                "attached_node":"model.s.orders","depends_on":{"nodes":["model.s.orders"]}},
            "test.s.nn": {"resource_type":"test","name":"nn","depends_on":{"nodes":["macro.x","model.s.stg"]}},
        }})
        .to_string()
        .into_bytes()
    }

    fn rr(rs: &[(&str, &str)]) -> Vec<u8> {
        json!({"results": rs.iter().map(|(i, s)| json!({"unique_id": i, "status": s})).collect::<Vec<_>>()})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn nodes_come_in_dependency_order() {
        let n = nodes_of(&manifest(), "mart__r3").unwrap();
        assert_eq!(
            n,
            vec![
                ("model.s.stg".into(), "stg".into()),
                ("model.s.orders".into(), "orders".into())
            ]
        );
    }

    #[test]
    fn a_node_outside_the_release_schema_is_refused() {
        let e = nodes_of(&manifest(), "mart__r4").unwrap_err();
        assert!(e.starts_with("wap_macro_conflict"), "{e}");
    }

    #[test]
    fn a_build_reports_what_it_wrote_and_what_it_reused() {
        let b = built_of(
            &manifest(),
            &rr(&[("model.s.orders", "success")]),
            "mart__r3",
        )
        .unwrap();
        assert_eq!(b.order, vec![("model.s.orders".into(), "orders".into())]);
        assert_eq!(b.total, 2);
    }

    #[test]
    fn a_node_that_errored_fails_the_build() {
        let e = built_of(&manifest(), &rr(&[("model.s.stg", "error")]), "mart__r3").unwrap_err();
        assert_eq!(e, "stg ended error");
    }

    #[test]
    fn tests_carry_their_model_and_a_warning_is_a_pass() {
        let t = tests_of(
            &manifest(),
            &rr(&[
                ("test.s.unique_orders_id", "fail"),
                ("test.s.nn", "warn"),
                ("model.s.orders", "success"),
            ]),
        )
        .unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(
            (
                t[0].name.as_str(),
                t[0].status.as_str(),
                t[0].model.as_deref()
            ),
            ("unique_orders_id", "fail", Some("orders"))
        );
        assert_eq!(
            (t[1].status.as_str(), t[1].model.as_deref()),
            ("pass", Some("stg"))
        );
    }

    #[test]
    fn results_that_are_not_json_are_an_error_never_an_empty_pass() {
        assert!(tests_of(&manifest(), b"nope").is_err());
        assert!(results_of(b"{}").is_err());
    }
}
