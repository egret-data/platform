//! P4.2 write-audit-publish deployment: the phase machine granting -> writing -> auditing ->
//! publishing -> gc, driven against a fake engine, guard and builder.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_dbt::wap_deploy::{
    drive, drive_due, AuditOut, AuditTest, BeforeBuild, BuildOut, DeployDeps, DeployJob,
    WapBuilder, WapModel,
};
use egret_dbt::{sweep_red_wap_schemas, CiSchemaGuard, CiSchemaRequest, Retry, WapSql, WapTarget};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[derive(Default)]
struct Log(Mutex<Vec<String>>);
impl Log {
    fn push(&self, s: impl Into<String>) {
        self.0.lock().unwrap().push(s.into());
    }
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// What goes wrong in one run.
#[derive(Default, Clone)]
struct Faults {
    /// `protect`, `write`, `audit` or `view`: that step never returns (`view`: the second view).
    hang: Option<&'static str>,
    write_takes: Duration,
    /// A `CREATE VIEW` holding all of these fails.
    fail_view: Vec<&'static str>,
    /// Listing the base tables of this schema fails.
    unlisted: Option<&'static str>,
    views_unreadable: bool,
    /// A copied table does not come out like its source.
    unfaithful_copy: bool,
    /// The copy of a table's rows never finishes.
    hang_copy: bool,
    /// The build's manifest cannot be read.
    manifest_unreadable: bool,
    /// The published schema does not exist, and creating it `works`, is `refused`, or loses to
    /// another publisher (`raced`).
    no_published_schema: Option<&'static str>,
    /// The published-schema lookup fails this many times first, with this error.
    lookup_errors: Option<(&'static str, usize)>,
    /// Notified as a hang is entered, so the test waits for the worker to be stuck rather
    /// than letting a timer on a busy machine decide.
    hung: Option<Arc<tokio::sync::Notify>>,
    /// The build reports that it started, and finishes only once released.
    write_started: Option<Arc<tokio::sync::Notify>>,
    write_release: Option<Arc<tokio::sync::Notify>>,
    /// Notified as the history copy is entered (`hang_copy`).
    copy_started: Option<Arc<tokio::sync::Notify>>,
    /// Tables of the fake engine, shared between the workers of one test: the published schema
    /// and the `<schema>__r<n>` target.
    state: Option<Arc<Mutex<EngineTables>>>,
    /// A `execute` call that reaches the fake engine (counted from 1) is applied and the worker
    /// then stops dead (its future never returns), as if the process were killed right after it.
    stop_after_statement: Option<usize>,
    /// The build's audit fails (a red audit).
    red: bool,
    /// A `execute` call counted from 1 that notifies `statement_reached` and waits for
    /// `statement_release` before returning (to steal the claim at that exact step).
    pause_at_statement: Option<usize>,
    statement_reached: Option<Arc<tokio::sync::Notify>>,
    statement_release: Option<Arc<tokio::sync::Notify>>,
    /// The build also writes a view model named `a_view`.
    with_view_model: bool,
    /// The build writes these models (default `stg_orders`, `orders`).
    models: Option<Vec<String>>,
    /// `protect` notifies the first and waits for the second before returning.
    protect_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

/// Tables of the fake engine between worker runs: the published schema, its views, and the
/// tables of every release/build schema, kept apart by schema name.
#[derive(Debug, Default)]
struct EngineTables {
    base: std::collections::BTreeSet<String>,
    views: std::collections::BTreeMap<String, String>,
    schemas: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

impl EngineTables {
    fn both(models: &[&str]) -> Self {
        let mut t = Self::default();
        for m in models {
            t.base.insert(m.to_string());
        }
        t
    }

    fn relations(&self, schema: &str) -> std::collections::BTreeSet<String> {
        if schema == "mart" {
            self.base.clone()
        } else {
            self.schemas.get(schema).cloned().unwrap_or_default()
        }
    }

    fn has_base_table(&self, schema: &str, table: &str) -> bool {
        if schema == "mart" {
            self.base.contains(table)
        } else {
            self.schemas.get(schema).is_some_and(|s| s.contains(table))
        }
    }

    fn has_relation(&self, schema: &str, name: &str) -> bool {
        self.has_base_table(schema, name) || (schema == "mart" && self.views.contains_key(name))
    }

    /// Every published view in the published schema, with its source relation checked.
    fn checked_views(&self) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        for (name, sql) in &self.views {
            let parts: Vec<&str> = sql.split('"').skip(1).step_by(2).collect();
            assert!(parts.len() >= 6, "a view is not a CREATE VIEW: {sql}");
            assert_eq!(parts[1], "mart", "{sql}");
            assert_eq!(parts[2], name, "{sql}");
            let (from_schema, from_table) = (parts[4], parts[5]);
            assert!(
                self.has_base_table(from_schema, from_table)
                    || self
                        .schemas
                        .get(from_schema)
                        .is_some_and(|s| s.contains(from_table)),
                "{name} reads {from_schema}.{from_table}, which does not exist"
            );
            out.insert(name.clone(), sql.clone());
        }
        out
    }
}

fn quoted(sql: &str) -> Vec<&str> {
    sql.split('"').skip(1).step_by(2).collect()
}

/// `(from schema, table, to schema)` of `ALTER TABLE "cat"."from"."t" RENAME TO "cat"."to"."t"`.
fn rename_of(sql: &str) -> Option<(String, String, String)> {
    let rest = sql.strip_prefix("ALTER TABLE ")?;
    let quoted: Vec<&str> = rest.split('"').skip(1).step_by(2).collect();
    if quoted.len() == 6 {
        Some((
            quoted[1].to_string(),
            quoted[2].to_string(),
            quoted[4].to_string(),
        ))
    } else {
        None
    }
}

const CREATE_PUBLISHED: &str = "CREATE SCHEMA IF NOT EXISTS \"analytics\".\"mart\"";

/// How long the fake build may take.
const BUILD_LIMIT: Duration = Duration::from_secs(3 * 3600);

/// The build's manifest: an incremental model, a snapshot and a plain table.
fn history_manifest() -> Vec<u8> {
    let node = |kind: &str, name: &str, materialized: &str| {
        json!({"resource_type": kind, "name": name, "alias": name, "schema": "mart__r2",
            "config": {"materialized": materialized}})
    };
    json!({"nodes": {
        "model.s.events": node("model", "events", "incremental"),
        "snapshot.s.snap": node("snapshot", "snap", "snapshot"),
        "model.s.orders": node("model", "orders", "table"),
    }})
    .to_string()
    .into_bytes()
}

struct Sql {
    faults: Faults,
    log: Arc<Log>,
    existing: Vec<String>,
    fail_views: bool,
    lookups: std::sync::atomic::AtomicUsize,
    statements: std::sync::atomic::AtomicUsize,
}
#[async_trait::async_trait]
impl WapSql for Sql {
    async fn execute(&self, _: &WapTarget, sql: &str) -> Result<(), String> {
        let replace_view = sql.starts_with("CREATE OR REPLACE VIEW ");
        let plain_view = sql.starts_with("CREATE VIEW ");
        let view = replace_view || plain_view;
        if sql == CREATE_PUBLISHED {
            let refusal = match self.faults.no_published_schema {
                Some("refused") => Some("Access Denied: Cannot create schema mart\nmore"),
                Some("raced") => Some("Schema 'analytics.mart' already exists"),
                _ => None,
            };
            if let Some(e) = refusal {
                self.log.push(format!("refused:{sql}"));
                return Err(e.into());
            }
        }
        if view
            && !self.faults.fail_view.is_empty()
            && self.faults.fail_view.iter().all(|p| sql.contains(p))
        {
            self.log.push(format!("refused:{sql}"));
            return Err("engine down".into());
        }
        let views = self
            .log
            .all()
            .iter()
            .filter(|l| l.starts_with("sql:CREATE") && l.contains("VIEW"))
            .count();
        if view && self.faults.hang == Some("view") && views % 2 == 1 {
            if let Some(n) = &self.faults.hung {
                n.notify_one();
            }
            std::future::pending::<()>().await;
        }
        if let Some(state) = &self.faults.state {
            let mut t = state.lock().unwrap();
            if let Some((from, table, to)) = rename_of(sql) {
                if !t.has_base_table(&from, &table) {
                    let why = if from == "mart" && t.views.contains_key(&table) {
                        "a view with that name exists"
                    } else {
                        "Table does not exist"
                    };
                    self.log.push(format!("refused:{sql}"));
                    return Err(why.into());
                }
                if t.has_relation(&to, &table) {
                    self.log.push(format!("refused:{sql}"));
                    return Err("Table already exists".into());
                }
                if from == "mart" {
                    t.base.remove(&table);
                } else if let Some(set) = t.schemas.get_mut(&from) {
                    set.remove(&table);
                }
                t.schemas.entry(to).or_default().insert(table);
            } else if view {
                let p = quoted(sql);
                assert!(p.len() >= 6, "{sql}");
                let (schema, name, from_schema, from_table) = (p[1], p[2], p[4], p[5]);
                if t.has_base_table(schema, name) {
                    self.log.push(format!("refused:{sql}"));
                    return Err("Table already exists".into());
                }
                if plain_view && t.views.contains_key(name) {
                    self.log.push(format!("refused:{sql}"));
                    return Err("View already exists".into());
                }
                let source = if from_schema == "mart" {
                    t.has_relation("mart", from_table)
                } else {
                    t.schemas
                        .get(from_schema)
                        .is_some_and(|s| s.contains(from_table))
                };
                if !source {
                    self.log.push(format!("refused:{sql}"));
                    return Err(format!("Table {from_schema}.{from_table} does not exist"));
                }
                let definition = sql.replacen("CREATE VIEW ", "CREATE OR REPLACE VIEW ", 1);
                t.views.insert(name.to_string(), definition);
            } else if sql.starts_with("CREATE SCHEMA IF NOT EXISTS ") {
                let p = quoted(sql);
                if p.len() >= 2 {
                    t.schemas.entry(p[1].to_string()).or_default();
                }
            } else if sql.starts_with("DROP VIEW IF EXISTS ") {
                let p = quoted(sql);
                if p.len() >= 3 && p[1] == "mart" {
                    t.views.remove(p[2]);
                }
            } else if sql.starts_with("DROP SCHEMA IF EXISTS ") {
                let p = quoted(sql);
                if p.len() >= 2 {
                    t.schemas.remove(p[1]);
                }
            }
        }
        self.log.push(format!("sql:{sql}"));
        if self.fail_views && view {
            return Err("engine down\nmore".into());
        }
        let n = self
            .statements
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        if self.faults.pause_at_statement == Some(n) {
            if let Some(notice) = &self.faults.statement_reached {
                notice.notify_one();
            }
            if let Some(release) = &self.faults.statement_release {
                release.notified().await;
            }
        }
        if self.faults.stop_after_statement == Some(n) {
            if let Some(notice) = &self.faults.hung {
                notice.notify_one();
            }
            std::future::pending::<()>().await;
        }
        Ok(())
    }
    async fn execute_within(
        &self,
        t: &WapTarget,
        sql: &str,
        limit: Duration,
    ) -> Result<(), String> {
        self.log.push(format!("limit:{}", limit.as_secs()));
        if self.faults.hang_copy {
            if let Some(n) = &self.faults.copy_started {
                n.notify_one();
            }
            std::future::pending::<()>().await;
        }
        self.execute(t, sql).await
    }
    /// The views as the statements so far left them, and the tables a copy asks about.
    async fn query(
        &self,
        _: &WapTarget,
        sql: &str,
        _: usize,
    ) -> Result<egret_dbt::Selected, String> {
        let rows = |rows: Vec<Vec<Value>>| {
            Ok(egret_dbt::Selected {
                columns: vec![],
                rows,
                truncated: false,
            })
        };
        if sql.contains("information_schema.schemata") {
            let call = self
                .lookups
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            self.log.push(format!("lookup:{call}"));
            if let Some((err, failures)) = self.faults.lookup_errors {
                if call <= failures {
                    return Err(err.into());
                }
            }
            let tried = |p: &str| {
                self.log
                    .all()
                    .iter()
                    .any(|l| *l == format!("{p}{CREATE_PUBLISHED}"))
            };
            let exists = match self.faults.no_published_schema {
                None => true,
                Some("raced") => tried("refused:"),
                Some(_) => tried("sql:"),
            };
            return rows(if exists {
                vec![vec![json!("mart")]]
            } else {
                vec![]
            });
        }
        if sql.contains("information_schema.tables") {
            if let Some(state) = &self.faults.state {
                let t = state.lock().unwrap();
                if let Some(schema) = sql
                    .split("table_schema = '")
                    .nth(1)
                    .and_then(|s| s.split('\'').next())
                {
                    if let Some(table) = sql
                        .split("table_name = '")
                        .nth(1)
                        .and_then(|s| s.split('\'').next())
                    {
                        let kind = if schema == "mart" {
                            t.base
                                .contains(table)
                                .then_some("BASE TABLE")
                                .or_else(|| t.views.contains_key(table).then_some("VIEW"))
                        } else {
                            t.schemas
                                .get(schema)
                                .is_some_and(|s| s.contains(table))
                                .then_some("BASE TABLE")
                        };
                        return rows(kind.map(|k| vec![vec![json!(k)]]).unwrap_or_default());
                    }
                }
            }
            return rows(vec![vec![json!("BASE TABLE")]]);
        }
        if let Some(table) = sql.strip_prefix("SHOW CREATE TABLE ") {
            return rows(vec![vec![json!(format!(
                "CREATE TABLE {table} (\n   id bigint\n)\nWITH (\n   location = 's3://x',\n   \
                 partitioning = ARRAY['id']\n)"
            ))]]);
        }
        if sql.contains("$properties") {
            self.log.push(format!("sql:{sql}"));
            let format = if self.faults.unfaithful_copy && sql.contains("__r2_") {
                "iceberg/ORC"
            } else {
                "iceberg/PARQUET"
            };
            return rows(vec![vec![json!("format"), json!(format)]]);
        }
        assert!(sql.contains("information_schema.views"), "{sql}");
        if self.faults.views_unreadable {
            return Err("access denied".into());
        }
        let views = if let Some(state) = &self.faults.state {
            state.lock().unwrap().views.clone()
        } else {
            let mut views = std::collections::BTreeMap::new();
            for l in self.log.all() {
                if let Some(v) = l
                    .strip_prefix("sql:CREATE OR REPLACE VIEW ")
                    .or_else(|| l.strip_prefix("sql:CREATE VIEW "))
                {
                    views.insert(v.split(' ').next().unwrap().to_string(), v.to_string());
                }
                if let Some(name) = l.strip_prefix("sql:DROP VIEW IF EXISTS ") {
                    views.remove(name);
                }
            }
            views
        };
        rows(views.into_values().map(|v| vec![json!(v)]).collect())
    }
    async fn tables_in(&self, _: &WapTarget, s: &str) -> Result<Vec<String>, String> {
        if let Some(state) = &self.faults.state {
            let tables = state.lock().unwrap();
            if s == "mart" {
                return Ok(tables
                    .base
                    .iter()
                    .chain(tables.views.keys())
                    .cloned()
                    .collect());
            }
            return Ok(tables.relations(s).into_iter().collect());
        }
        Ok(if s.contains("__r") {
            vec![]
        } else {
            self.existing.clone()
        })
    }
    async fn base_tables_in(&self, _: &WapTarget, s: &str) -> Result<Vec<String>, String> {
        if self.faults.unlisted == Some(s) {
            return Err("engine down".into());
        }
        if let Some(state) = &self.faults.state {
            return Ok(state.lock().unwrap().relations(s).into_iter().collect());
        }
        Ok(if s.contains("__r") {
            vec![]
        } else {
            self.existing.clone()
        })
    }
    async fn drop_wap_schema(&self, _: &WapTarget, s: &str) -> Result<(), String> {
        self.log.push(format!("drop:{s}"));
        if s.starts_with("stuck__") {
            return Err("engine says no".into());
        }
        Ok(())
    }
}

struct Guard {
    faults: Faults,
    log: Arc<Log>,
    err: Option<String>,
}
#[async_trait::async_trait]
impl CiSchemaGuard for Guard {
    async fn protect(&self, r: &CiSchemaRequest) -> Result<(), String> {
        self.log.push(format!("protect:{}", r.schema));
        if self.faults.hang == Some("protect") {
            if let Some(n) = &self.faults.hung {
                n.notify_one();
            }
            std::future::pending::<()>().await;
        }
        if let Some((started, release)) = &self.faults.protect_gate {
            started.notify_one();
            release.notified().await;
        }
        self.err.clone().map_or(Ok(()), Err)
    }
    async fn release(&self, r: &CiSchemaRequest) -> Result<bool, String> {
        self.log.push(format!("release:{}", r.schema));
        Ok(true)
    }
}

struct Builder {
    faults: Faults,
    log: Arc<Log>,
    red: bool,
}
#[async_trait::async_trait]
impl WapBuilder for Builder {
    async fn stop_pod(&self, pod: &str) {
        self.log.push(format!("stop_pod:{pod}"));
    }
    async fn schemas(&self, j: &DeployJob) -> Result<Vec<String>, String> {
        Ok(vec![j.schema.clone()])
    }
    async fn write(&self, j: &DeployJob, before: &dyn BeforeBuild) -> Result<BuildOut, String> {
        let manifest = if self.faults.manifest_unreadable {
            b"not json".to_vec()
        } else {
            history_manifest()
        };
        before.run(&manifest, None, BUILD_LIMIT).await?;
        self.log
            .push(format!("write:{}", j.release_schema(&j.schema)));
        if let Some(n) = &self.faults.write_started {
            n.notify_one();
        }
        if let Some(n) = &self.faults.write_release {
            n.notified().await;
        }
        if self.faults.hang == Some("write") {
            if let Some(n) = &self.faults.hung {
                n.notify_one();
            }
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(self.faults.write_takes).await;
        let mut names: Vec<String> = self
            .faults
            .models
            .clone()
            .unwrap_or_else(|| vec!["stg_orders".into(), "orders".into()]);
        if self.faults.with_view_model {
            names.push("a_view".into());
        }
        if let Some(state) = &self.faults.state {
            let mut tables = state.lock().unwrap();
            let built = tables
                .schemas
                .entry(j.release_schema(&j.schema))
                .or_default();
            for name in &names {
                built.insert(name.clone());
            }
        }
        let rebuilt = names.len() as i32;
        Ok(BuildOut {
            run_id: None,
            rebuilt,
            reused: 1,
            models: names
                .into_iter()
                .map(|name| WapModel {
                    schema: j.schema.clone(),
                    name,
                })
                .collect(),
        })
    }
    async fn audit(&self, _: &DeployJob) -> Result<AuditOut, String> {
        self.log.push("audit");
        if self.faults.hang == Some("audit") {
            if let Some(n) = &self.faults.hung {
                n.notify_one();
            }
            std::future::pending::<()>().await;
        }
        Ok(AuditOut {
            tests: vec![
                AuditTest {
                    name: "not_null_orders_id".into(),
                    status: "pass".into(),
                    model: Some("orders".into()),
                },
                AuditTest {
                    name: "unique_orders_id".into(),
                    status: if self.red { "fail" } else { "pass" }.into(),
                    model: Some("orders".into()),
                },
            ],
        })
    }
}

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
    log: Arc<Log>,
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
    Ctx {
        fx,
        admin,
        project,
        log: Arc::default(),
    }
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

    async fn env_wap(&self, env: Uuid) -> Value {
        sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    async fn cache_manifest(&self, release: Uuid, manifest: &[u8]) {
        sqlx::query(
            "INSERT INTO dbt.release_manifests (project_id, release_id, content) \
             VALUES ($1, $2, $3) ON CONFLICT (release_id) DO UPDATE SET content = EXCLUDED.content",
        )
        .bind(self.project)
        .bind(release)
        .bind(manifest)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    /// The earlier deployment as the old code left it after a failed adoption: no marker.
    async fn old_half_adoption_rows(&self, dep: Uuid, rel: Uuid) {
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'failed', phase = NULL, \
             failed_phase = 'writing', error = 'adopt_failed', finished_at = now() \
             WHERE id = $1",
        )
        .bind(dep)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        let _ = rel;
    }

    async fn dep(&self, id: Uuid) -> Value {
        let (s, d) = self
            .call("GET", &format!("/deployments/{id}"), json!({}))
            .await;
        assert_eq!(s, StatusCode::OK, "{d}");
        d
    }

    async fn env_release(&self, env: Uuid) -> Option<Uuid> {
        sqlx::query_scalar("SELECT release_id FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    async fn run(
        &self,
        dep: Uuid,
        guard_err: Option<&str>,
        red: bool,
        fail_views: bool,
        existing: &[&str],
    ) {
        let sql = Sql {
            faults: Faults::default(),
            log: self.log.clone(),
            existing: existing.iter().map(|s| s.to_string()).collect(),
            fail_views,
            lookups: std::sync::atomic::AtomicUsize::new(0),
            statements: std::sync::atomic::AtomicUsize::new(0),
        };
        let guard = Guard {
            faults: Faults::default(),
            log: self.log.clone(),
            err: guard_err.map(str::to_string),
        };
        let builder = Builder {
            faults: Faults::default(),
            log: self.log.clone(),
            red,
        };
        let sink = self.fx.audit_sink();
        let deps = DeployDeps {
            pool: &self.fx.db.pool,
            sql: &sql,
            guard: &guard,
            builder: &builder,
            audit: Some(&sink),
            retry: Retry {
                attempts: 2,
                wait: Duration::from_millis(1),
            },
            beat: Duration::from_millis(10),
        };
        drive(&deps, dep).await.unwrap();
    }
}

#[tokio::test]
async fn a_wap_deployment_waits_in_granting_and_does_not_pin_until_published() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "deploying", "{d}");
    assert_eq!(d["phase"], "granting");
    assert_eq!(c.env_release(env).await, None, "pinned only after publish");
}

#[tokio::test]
async fn the_happy_path_runs_every_phase_in_order_and_pins_after_publish() {
    let c = setup().await;
    let (env, rel, dep) = c.deployment(true).await;
    c.run(dep, None, false, false, &[]).await;
    let log = c.log.all();
    let pos = |p: &str| {
        log.iter()
            .position(|l| l.starts_with(p))
            .unwrap_or_else(|| panic!("{p} in {log:?}"))
    };
    assert!(pos("protect:mart__r1") < pos("write:mart__r1"), "{log:?}");
    assert!(pos("write:") < pos("audit"));
    assert!(pos("audit") < pos("sql:CREATE OR REPLACE VIEW"));
    let views: Vec<&String> = log
        .iter()
        .filter(|l| l.contains("CREATE OR REPLACE VIEW"))
        .collect();
    assert_eq!(views.len(), 2);
    assert!(
        views[0].contains("\"stg_orders\"") && views[1].contains("\"orders\""),
        "DAG order: {views:?}"
    );
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "active", "{d}");
    assert!(d["phase"].is_null() && d["failed_phase"].is_null());
    assert_eq!(d["wap"]["schema_suffix"], "__r1");
    assert_eq!(d["wap"]["schemas"], json!(["mart__r1"]));
    assert_eq!(d["wap"]["models_rebuilt"], 2);
    assert_eq!(d["wap"]["models_reused"], 1);
    assert_eq!(d["wap"]["audit"]["passed"], 2);
    assert_eq!(d["wap"]["publish"]["views"], 2);
    assert_eq!(d["wap"]["gc"], "done");
    let kinds: Vec<&str> = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "grants_requested",
            "grants_effective",
            "write_started",
            "audit_passed",
            "publish_started",
            "publish_finished",
            "gc_done"
        ]
    );
    assert_eq!(c.env_release(env).await, Some(rel));
    let refs: i32 = sqlx::query_scalar("SELECT published_view_count FROM dbt.release_schema_refs WHERE release_id = $1 AND schema_name = 'mart__r1'")
        .bind(rel)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(refs, 2);
}

/// A deployment opened while the project was on another engine is stopped before a grant is
/// asked for or anything is written.
#[tokio::test]
async fn a_deployment_opened_before_the_engine_became_starrocks_stops_before_any_grant() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    sqlx::query(
        "UPDATE query.databases SET engine = 'starrocks' \
         WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(c.project)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.run(dep, None, false, false, &[]).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "granting");
    assert_eq!(d["timeline"]["error"], "wap_unsupported_engine");
    // The refusal comes before the first event: nothing says grants were asked for.
    assert!(
        !d["timeline"]["phases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "grants_requested"),
        "{d}"
    );
    let log = c.log.all();
    assert!(
        !log.iter()
            .any(|l| l.starts_with("protect:") || l.starts_with("write:")),
        "{log:?}"
    );
    assert_eq!(c.env_release(env).await, None);
}

#[tokio::test]
async fn a_grant_that_never_takes_effect_fails_before_anything_is_written() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    c.run(
        dep,
        Some("grant_not_effective: the engine has not loaded the policy"),
        false,
        false,
        &[],
    )
    .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "granting");
    assert_eq!(d["timeline"]["error"], "grant_not_effective");
    assert!(!c.log.all().iter().any(|l| l.starts_with("write:")));
    assert_eq!(c.env_release(env).await, None);
}

#[tokio::test]
async fn a_red_audit_stops_before_publishing_and_leaves_the_environment_alone() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    c.run(dep, None, true, false, &[]).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "auditing");
    assert_eq!(d["wap"]["audit"]["failed"], 1);
    assert!(!c.log.all().iter().any(|l| l.contains("VIEW")));
    assert_eq!(c.env_release(env).await, None);
    let kinds: Vec<&str> = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.last(), Some(&"audit_failed"));
}

#[tokio::test]
async fn a_publish_error_fails_in_publishing_after_the_retries() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    c.run(dep, None, false, true, &[]).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "publishing");
    assert_eq!(
        c.log
            .all()
            .iter()
            .filter(|l| l.contains("CREATE OR REPLACE VIEW"))
            .count(),
        2,
        "2 attempts"
    );
    assert_eq!(c.env_release(env).await, None);
}

#[tokio::test]
async fn the_first_deployment_adopts_the_existing_tables_before_writing() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    c.run(dep, None, false, false, &["orders"]).await;
    let log = c.log.all();
    let rename = log
        .iter()
        .position(|l| l.contains("RENAME TO \"analytics\".\"mart__r1\".\"orders\""))
        .expect("renamed");
    let write = log.iter().position(|l| l.starts_with("write:")).unwrap();
    assert!(rename < write, "{log:?}");
    // The adopted tables are what readers see, so the build goes elsewhere.
    assert!(log[write].contains("mart__r1_"), "{log:?}");
    let adopted: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
        .bind(env)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(adopted["adopted"], true);
    assert_eq!(c.dep(dep).await["status"], "active");
}

#[tokio::test]
async fn drive_due_runs_waiting_deployments_and_fails_the_ones_whose_worker_died() {
    use egret_dbt::wap_deploy::drive_due;
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    let sql = Sql {
        faults: Faults::default(),
        log: c.log.clone(),
        existing: vec![],
        fail_views: false,
        lookups: std::sync::atomic::AtomicUsize::new(0),
        statements: std::sync::atomic::AtomicUsize::new(0),
    };
    let guard = Guard {
        faults: Faults::default(),
        log: c.log.clone(),
        err: None,
    };
    let builder = Builder {
        faults: Faults::default(),
        log: c.log.clone(),
        red: false,
    };
    let deps = DeployDeps {
        pool: &c.fx.db.pool,
        sql: &sql,
        guard: &guard,
        builder: &builder,
        audit: None,
        retry: Retry {
            attempts: 1,
            wait: Duration::from_millis(1),
        },
        beat: Duration::from_millis(10),
    };
    let ws = Some(c.fx.ws.0);
    assert_eq!(
        drive_due(&deps, ws, Duration::from_secs(1800))
            .await
            .unwrap(),
        1
    );
    assert_eq!(c.dep(dep).await["status"], "active");
    assert_eq!(
        drive_due(&deps, ws, Duration::from_secs(1800))
            .await
            .unwrap(),
        0,
        "nothing left"
    );
    // A second environment whose worker took the deployment and went away.
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'deploying', phase = 'writing', error = NULL, \
                 finished_at = NULL, updated_at = now() - interval '2 hours', \
                 wap = wap || '{\"heartbeat\":\"x\"}' WHERE id = $1",
    )
    .bind(dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let _ = env;
    // Taken up twice already: the third time it is given up.
    sqlx::query("UPDATE dbt.deployments SET wap = wap || '{\"resumes\":2}' WHERE id = $1")
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    drive_due(&deps, ws, Duration::from_secs(1800))
        .await
        .unwrap();
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "writing");
    assert_eq!(d["timeline"]["error"], "worker_lost");
}

#[tokio::test]
async fn the_worker_of_write_audit_publish_leaves_airflow_deployments_alone() {
    use egret_dbt::wap_deploy::drive_due;
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    let sql = Sql {
        faults: Faults::default(),
        log: c.log.clone(),
        existing: vec![],
        fail_views: false,
        lookups: std::sync::atomic::AtomicUsize::new(0),
        statements: std::sync::atomic::AtomicUsize::new(0),
    };
    let guard = Guard {
        faults: Faults::default(),
        log: c.log.clone(),
        err: None,
    };
    let builder = Builder {
        faults: Faults::default(),
        log: c.log.clone(),
        red: false,
    };
    let deps = DeployDeps {
        pool: &c.fx.db.pool,
        sql: &sql,
        guard: &guard,
        builder: &builder,
        audit: None,
        retry: Retry {
            attempts: 1,
            wait: Duration::from_millis(1),
        },
        beat: Duration::from_millis(10),
    };
    let row = || async {
        sqlx::query_as::<_, (String, Option<String>, serde_json::Value)>(
            "SELECT status, phase, wap FROM dbt.deployments WHERE id = $1",
        )
        .bind(dep)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
    };
    for phase in [
        "checking",
        "pointing",
        "confirming",
        "starting",
        "returning",
    ] {
        for wap in ["{}", "{\"heartbeat\":\"x\",\"claim\":\"y\"}"] {
            sqlx::query(
                "UPDATE dbt.deployments SET status = 'deploying', phase = $2, \
                 updated_at = now() - interval '2 hours', wap = $3::jsonb WHERE id = $1",
            )
            .bind(dep)
            .bind(phase)
            .bind(wap)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
            let before = row().await;
            drive(&deps, dep).await.unwrap();
            let n = drive_due(&deps, Some(c.fx.ws.0), Duration::from_secs(60))
                .await
                .unwrap();
            assert_eq!((n, row().await), (0, before), "{phase} {wap}");
        }
    }
}

impl Ctx {
    async fn release_of(&self, c: char) -> Uuid {
        let (s, r) = self
            .call(
                "POST",
                "/releases",
                json!({"sha": c.to_string().repeat(40)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().parse().unwrap()
    }

    async fn next_release(&self, env: Uuid, c: char) -> Uuid {
        let rel = self.release_of(c).await;
        let (s, d) = self.deploy_kind(env, rel, "promote").await;
        assert_eq!(s, StatusCode::CREATED, "{d}");
        d["id"].as_str().unwrap().parse().unwrap()
    }

    async fn deploy_kind(&self, env: Uuid, rel: Uuid, kind: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/environments/{env}/deployments"),
            json!({"release_id": rel, "kind": kind, "confirm_adopt": true}),
        )
        .await
    }
}

/// r1 deployed and active, then r2 deployed and active.
async fn two_releases() -> (Ctx, Uuid, Uuid, Uuid) {
    let c = setup().await;
    let (env, r1, d1) = c.deployment(true).await;
    c.run(d1, None, false, false, &[]).await;
    let r2 = c.release_of('b').await;
    let (s, d) = c.deploy_kind(env, r2, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    c.run(
        d["id"].as_str().unwrap().parse().unwrap(),
        None,
        false,
        false,
        &[],
    )
    .await;
    assert_eq!(c.env_release(env).await, Some(r2));
    (c, env, r1, r2)
}

#[tokio::test]
async fn a_rollback_republishes_the_views_of_the_target_release_without_building() {
    let (c, env, r1, _r2) = two_releases().await;
    let before = c.log.all().len();
    let (s, d) = c.deploy_kind(env, r1, "rollback").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(d["status"], "deploying");
    c.run(dep, None, false, false, &[]).await;
    let log: Vec<String> = c.log.all().split_off(before);
    assert!(
        !log.iter().any(|l| l.starts_with("write:") || l == "audit"),
        "{log:?}"
    );
    let views: Vec<&String> = log
        .iter()
        .filter(|l| l.contains("CREATE OR REPLACE VIEW"))
        .collect();
    assert_eq!(views.len(), 2, "{log:?}");
    assert!(
        views.iter().all(|v| v.contains("\"mart__r1\"")),
        "{views:?}"
    );
    assert!(
        log.iter().any(|l| l.starts_with("protect:mart__r1")),
        "re-granted: {log:?}"
    );
    assert_eq!(c.dep(dep).await["status"], "active");
    assert_eq!(c.env_release(env).await, Some(r1));
}

#[tokio::test]
async fn a_rollback_to_a_release_whose_schema_was_collected_is_409_release_data_gone() {
    let (c, env, r1, _r2) = two_releases().await;
    sqlx::query("UPDATE dbt.release_schema_refs SET dropped_at = now() WHERE release_id = $1")
        .bind(r1)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = c.deploy_kind(env, r1, "rollback").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "release_data_gone");
}

#[tokio::test]
async fn enabling_wap_needs_the_catalog_attached_to_the_engine_by_that_name() {
    let c = setup().await;
    let pool = &c.fx.db.pool;
    let tag = Uuid::new_v4().simple().to_string();
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1,'us-east-1','b','AKIATEST') RETURNING id",
    )
    .bind(format!("wd-sc-{tag}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1,$2,$3) RETURNING id",
    )
    .bind(format!("wd_wh_{tag}"))
    .bind(c.fx.ws.0)
    .bind(sc)
    .fetch_one(pool)
    .await
    .unwrap();
    let lake = format!("lake_{}", &tag[..8]);
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1,'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type','egret','warehouse_id',$2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&lake)
    .bind(wh)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM dbt.projects p JOIN query.databases d \
           ON d.id = p.engine_database_id WHERE p.id = $1",
    )
    .bind(c.project)
    .bind(cat)
    .execute(pool)
    .await
    .unwrap();
    let mk = |name: &'static str, catalog: String| {
        let c = &c;
        async move {
            let (s, e) = c
                .call(
                    "POST",
                    "/environments",
                    json!({"name": name, "deployment_type": "staging",
                    "target_catalog": catalog, "target_schema": "mart"}),
                )
                .await;
            assert_eq!(s, StatusCode::CREATED, "{e}");
            e["id"].as_str().unwrap().to_string()
        }
    };
    let wrong = mk("qa", "analytics".into()).await;
    let (s, b) = c
        .call(
            "PUT",
            &format!("/environments/{wrong}/wap"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "wap_catalog_mismatch");
    let right = mk("dev2", lake).await;
    let (s, b) = c
        .call(
            "PUT",
            &format!("/environments/{right}/wap"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // Turning it off is never refused.
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{wrong}/wap"),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[test]
fn a_repository_that_overrides_generate_schema_name_conflicts_with_egret_wap() {
    use egret_dbt::wap_deploy::macro_conflict;
    let ours = "{% macro generate_schema_name(custom, node) -%}{{ custom }}{%- endmacro %}";
    assert_eq!(
        macro_conflict(&[("macros/schema.sql", ours)]).as_deref(),
        Some("macros/schema.sql")
    );
    let spaced = "{%- macro   generate_schema_name ( a ) %}x{% endmacro %}";
    assert!(macro_conflict(&[("m/a.sql", spaced)]).is_some());
    let other = "{% macro generate_schema_name_for_env(a) %}x{% endmacro %}";
    assert!(macro_conflict(&[("m/a.sql", other), ("models/x.sql", "select 1")]).is_none());
}

// ── the sweeper cleans a red run's schema after 24 hours ───────────────────────────────

impl Ctx {
    async fn age(&self, dep: Uuid, hours: i32) {
        sqlx::query(
            "UPDATE dbt.deployments SET finished_at = now() - make_interval(hours => $2) WHERE id = $1",
        )
        .bind(dep)
        .bind(hours)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn sweep(&self) -> usize {
        let sql = Sql {
            faults: Faults::default(),
            log: self.log.clone(),
            existing: vec![],
            fail_views: false,
            lookups: std::sync::atomic::AtomicUsize::new(0),
            statements: std::sync::atomic::AtomicUsize::new(0),
        };
        let guard = Guard {
            faults: Faults::default(),
            log: self.log.clone(),
            err: None,
        };
        let sink = self.fx.audit_sink();
        sweep_red_wap_schemas(
            &self.fx.db.pool,
            &sql,
            &guard,
            Some(&sink),
            Duration::from_secs(24 * 3600),
            // Only this test's workspace: with `None` the sweep also takes the aged red
            // deployments of the tests running beside it in the same database, and the exact
            // counts below flake.
            Some(self.fx.ws.0),
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_red_runs_release_schema_is_dropped_and_revoked_only_after_24_hours() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    c.run(dep, None, true, false, &[]).await;
    let schema = c.dep(dep).await["wap"]["schemas"][0]
        .as_str()
        .unwrap()
        .to_string();
    assert!(schema.contains("__r"), "{schema}");
    c.age(dep, 23).await;
    assert_eq!(c.sweep().await, 0, "kept for a day so it can be inspected");
    assert!(!c.log.all().contains(&format!("drop:{schema}")));
    c.age(dep, 25).await;
    assert_eq!(c.sweep().await, 1);
    let log = c.log.all();
    assert!(log.contains(&format!("drop:{schema}")), "{log:?}");
    assert!(log.contains(&format!("release:{schema}")), "{log:?}");
    assert_eq!(c.sweep().await, 0, "idempotent");
    let swept: Option<String> =
        sqlx::query_scalar("SELECT wap->>'swept_at' FROM dbt.deployments WHERE id = $1")
            .bind(dep)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert!(swept.is_some());
}

#[tokio::test]
async fn fifty_red_runs_that_always_fail_do_not_block_a_newer_one() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    c.run(dep, None, true, false, &[]).await;
    c.age(dep, 25).await;
    // Fifty older red runs whose schema the engine refuses to drop.
    sqlx::query(
        "INSERT INTO dbt.deployments \
         SELECT (jsonb_populate_record(d, jsonb_build_object( \
                    'id', gen_random_uuid(), \
                    'finished_at', now() - interval '48 hours', \
                    'wap', jsonb_set(d.wap, '{schemas}', jsonb_build_array('stuck__r' || n))))).* \
           FROM dbt.deployments d, generate_series(1, 50) n WHERE d.id = $1",
    )
    .bind(dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(c.sweep().await, 0, "the fifty oldest all fail");
    assert_eq!(
        c.sweep().await,
        1,
        "the newer one is tried before they are retried"
    );
    assert_eq!(c.sweep().await, 0);
}

#[tokio::test]
async fn the_sweeper_leaves_a_schema_that_a_live_release_still_refers_to() {
    let c = setup().await;
    let (env, rel, dep) = c.deployment(true).await;
    c.run(dep, None, true, false, &[]).await;
    let schema = c.dep(dep).await["wap"]["schemas"][0]
        .as_str()
        .unwrap()
        .to_string();
    sqlx::query(
        "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name, published_view_count) \
         VALUES ($1, $2, $3, 1)",
    )
    .bind(rel)
    .bind(env)
    .bind(&schema)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.age(dep, 48).await;
    assert_eq!(c.sweep().await, 0);
    assert!(!c.log.all().contains(&format!("drop:{schema}")));
}

// ── enabling WAP: macro conflict (409) and a catalog the engine does not report (422) ──

impl Ctx {
    async fn plain_env(&self, name: &str, catalog: &str) -> Uuid {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                json!({"name": name, "deployment_type": "staging",
                "target_catalog": catalog, "target_schema": "mart"}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().parse().unwrap()
    }

    async fn enable(&self, env: Uuid) -> (StatusCode, Value) {
        self.call(
            "PUT",
            &format!("/environments/{env}/wap"),
            json!({"enabled": true}),
        )
        .await
    }

    /// A release whose compiled manifest defines these macros (unique id -> package).
    async fn release_with_macros(&self, sha: char, macros: &[(&str, &str)]) {
        let (s, r) = self
            .call(
                "POST",
                "/releases",
                json!({"sha": sha.to_string().repeat(40)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let rel: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        let m: serde_json::Map<String, Value> = macros
            .iter()
            .map(|(id, pkg)| {
                (
                    id.to_string(),
                    json!({"package_name": pkg, "name": "generate_schema_name"}),
                )
            })
            .collect();
        sqlx::query(
            "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3)",
        )
        .bind(self.project)
        .bind(rel)
        .bind(json!({"nodes": {}, "macros": m}).to_string().into_bytes())
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn enabling_wap_is_409_when_the_project_has_its_own_generate_schema_name() {
    let c = setup().await;
    c.attach("analytics").await;
    c.release_with_macros('b', &[("macro.shop.generate_schema_name", "shop")])
        .await;
    let env = c.plain_env("qa", "analytics").await;
    let (s, b) = c.enable(env).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_macro_conflict");
    let wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
        .bind(env)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert_ne!(wap["enabled"], true, "nothing was switched on");
}

#[tokio::test]
async fn dbts_own_generate_schema_name_is_no_conflict() {
    let c = setup().await;
    c.attach("analytics").await;
    c.release_with_macros('c', &[("macro.dbt.generate_schema_name", "dbt")])
        .await;
    let env = c.plain_env("qa", "analytics").await;
    let (s, b) = c.enable(env).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn enabling_wap_fails_closed_when_the_engine_reports_no_attachments() {
    let c = setup().await;
    let env = c.plain_env("qa", "analytics").await;
    let (s, b) = c.enable(env).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "wap_catalog_mismatch");
}

/// StarRocks cannot rename a table into another database, so write-audit-publish is refused for
/// it where it is switched on and where a deployment would use it, adopted or not.
#[tokio::test]
async fn wap_is_refused_on_a_starrocks_project_at_the_switch_and_at_the_deployment() {
    let c = setup().await;
    // An environment already switched on and adopted (on Trino), then the project's engine is
    // StarRocks.
    c.attach("analytics").await;
    let (s, e) = c
        .call(
            "POST",
            "/environments",
            json!({"name": "qa", "deployment_type": "staging",
            "target_catalog": "analytics", "target_schema": "mart"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env = e["id"].as_str().unwrap().to_string();
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{env}/wap"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopted}', 'true') WHERE id = $1",
    )
    .bind(Uuid::parse_str(&env).unwrap())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, r) = c
        .call("POST", "/releases", json!({"sha": "a".repeat(40)}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    sqlx::query(
        "UPDATE query.databases SET engine = 'starrocks' \
         WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(c.project)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{env}/deployments"),
            json!({"release_id": r["id"], "kind": "promote", "confirm_adopt": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{d}");
    assert_eq!(d["code"], "wap_unsupported_engine");
    let (s, e2) = c
        .call(
            "POST",
            "/environments",
            json!({"name": "dev2", "deployment_type": "staging",
            "target_catalog": "analytics", "target_schema": "mart2"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e2}");
    let (s, b) = c
        .call(
            "PUT",
            &format!("/environments/{}/wap", e2["id"].as_str().unwrap()),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "wap_unsupported_engine");
    // Off is never refused.
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{env}/wap"),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
}

// ── run the current release again (redeploy) ───────────────────────────────────────────

impl Ctx {
    async fn redeploy(&self, env: Uuid) -> (StatusCode, Value) {
        self.call("POST", &format!("/environments/{env}/redeploy"), json!({}))
            .await
    }
}

#[tokio::test]
async fn a_redeploy_builds_a_fresh_schema_and_publishes_only_after_the_audit_passes() {
    let c = setup().await;
    let (env, rel, d1) = c.deployment(true).await;
    c.run(d1, None, false, false, &[]).await;
    assert_eq!(c.dep(d1).await["status"], "active");
    let before = c.log.all().len();
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["kind"], "redeploy", "{d}");
    assert_eq!(d["release_id"], rel.to_string(), "{d}");
    assert_eq!(d["status"], "deploying", "{d}");
    assert_eq!(d["phase"], "granting", "{d}");
    let d2: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(d2, None, false, false, &[]).await;
    let after = c.dep(d2).await;
    let suffix = after["wap"]["schema_suffix"].as_str().unwrap().to_string();
    assert!(suffix.starts_with("__r1_"), "{suffix}");
    let log: Vec<String> = c.log.all().split_off(before);
    let write = log.iter().find(|l| l.starts_with("write:")).unwrap();
    assert_eq!(write, &format!("write:mart{suffix}"), "{log:?}");
    assert!(
        !log.iter().any(|l| l == "write:mart__r1"),
        "never writes the running tables: {log:?}"
    );
    let views: Vec<&String> = log
        .iter()
        .filter(|l| l.contains("CREATE OR REPLACE VIEW"))
        .collect();
    assert_eq!(views.len(), 2, "{log:?}");
    assert!(
        views
            .iter()
            .all(|v| v.contains(&format!("\"analytics\".\"mart{suffix}\""))),
        "{views:?}"
    );
    assert!(
        log.iter().any(|l| l == &format!("protect:mart{suffix}")),
        "{log:?}"
    );
    assert_eq!(c.dep(d2).await["status"], "active");
    assert_eq!(c.dep(d1).await["status"], "superseded");
    assert_eq!(c.env_release(env).await, Some(rel));
    let env_views: Value =
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    for v in env_views.as_object().unwrap().values() {
        assert_eq!(v.as_str().unwrap(), format!("mart{suffix}"));
    }
    let new_count: i32 = sqlx::query_scalar(
        "SELECT published_view_count FROM dbt.release_schema_refs \
          WHERE release_id = $1 AND environment_id = $2 AND schema_name = $3 AND dropped_at IS NULL",
    )
    .bind(rel)
    .bind(env)
    .bind(format!("mart{suffix}"))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(new_count, 2);
    let old_dropped: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT dropped_at FROM dbt.release_schema_refs \
          WHERE release_id = $1 AND environment_id = $2 AND schema_name = 'mart__r1'",
    )
    .bind(rel)
    .bind(env)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert!(
        old_dropped.is_none(),
        "what was live before the rerun is kept, so it can be taken back: {log:?}"
    );
    // The next successful rerun lets it go.
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    c.run(
        d["id"].as_str().unwrap().parse().unwrap(),
        None,
        false,
        false,
        &[],
    )
    .await;
    let log = c.log.all();
    assert!(log.iter().any(|l| l == "drop:mart__r1"), "{log:?}");
    assert!(
        !log.iter().any(|l| l == &format!("drop:mart{suffix}")),
        "{log:?}"
    );
}

#[tokio::test]
async fn a_redeploy_with_a_red_audit_leaves_the_readers_views_unchanged() {
    let c = setup().await;
    let (env, rel, d1) = c.deployment(true).await;
    c.run(d1, None, false, false, &[]).await;
    let views_before: Value =
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    let before = c.log.all().len();
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let d2: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(d2, None, true, false, &[]).await;
    let log: Vec<String> = c.log.all().split_off(before);
    assert!(
        !log.iter()
            .any(|l| l.contains("CREATE OR REPLACE VIEW") || l.contains("CREATE VIEW ")),
        "{log:?}"
    );
    let got = c.dep(d2).await;
    assert_eq!(got["status"], "failed", "{got}");
    assert_eq!(got["failed_phase"], "auditing", "{got}");
    assert_eq!(c.dep(d1).await["status"], "active");
    assert_eq!(c.env_release(env).await, Some(rel));
    let views_after: Value =
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(views_before, views_after);
}

#[tokio::test]
async fn a_second_redeploy_while_one_is_open_is_refused() {
    let c = setup().await;
    let (env, _rel, d1) = c.deployment(true).await;
    c.run(d1, None, false, false, &[]).await;
    assert_eq!(c.dep(d1).await["status"], "active");
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let (s, b) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "deploy_in_progress", "{b}");
    assert_eq!(
        c.dep(d1).await["status"],
        "active",
        "the first one is still waiting"
    );
}

#[tokio::test]
async fn a_redeploy_resumes_after_a_crash_in_any_phase_with_the_same_schema() {
    let c = setup().await;
    let (env, rel, d1) = c.deployment(true).await;
    c.run(d1, None, false, false, &[]).await;
    for phase in ["granting", "writing", "auditing", "publishing"] {
        let (s, d) = c.redeploy(env).await;
        assert_eq!(s, StatusCode::CREATED, "{d}");
        let id: Uuid = d["id"].as_str().unwrap().parse().unwrap();
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'deploying', phase = $2, \
             wap = wap - 'heartbeat', finished_at = NULL WHERE id = $1",
        )
        .bind(id)
        .bind(phase)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
        let before = c.log.all().len();
        c.run(id, None, false, false, &[]).await;
        let log: Vec<String> = c.log.all().split_off(before);
        let done = c.dep(id).await;
        let suffix = done["wap"]["schema_suffix"].as_str().unwrap().to_string();
        assert_eq!(done["status"], "active", "{phase}");
        assert!(
            log.contains(&format!("write:mart{suffix}")),
            "{phase}: {log:?}"
        );
        assert_eq!(c.env_release(env).await, Some(rel));
    }
}

#[tokio::test]
async fn a_rollback_after_a_redeploy_still_works() {
    let (c, env, r1, r2) = two_releases().await;
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let d2: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(d2, None, false, false, &[]).await;
    let done = c.dep(d2).await;
    let suffix = done["wap"]["schema_suffix"].as_str().unwrap().to_string();
    assert_eq!(done["status"], "active");
    assert_eq!(c.env_release(env).await, Some(r2));
    let before = c.log.all().len();
    let (s, r) = c.deploy_kind(env, r1, "rollback").await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let dep: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    c.run(dep, None, false, false, &[]).await;
    let log: Vec<String> = c.log.all().split_off(before);
    assert_eq!(c.dep(dep).await["status"], "active");
    assert_eq!(c.env_release(env).await, Some(r1));
    assert!(
        log.iter()
            .filter(|l| l.contains("CREATE OR REPLACE VIEW"))
            .all(|l| l.contains("\"analytics\".\"mart__r1\"")),
        "{log:?}"
    );
    // The rerun's schema is still kept: rolling back to r2 would republish it.
    let still: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT dropped_at FROM dbt.release_schema_refs \
          WHERE release_id = $1 AND environment_id = $2 AND schema_name = $3",
    )
    .bind(r2)
    .bind(env)
    .bind(format!("mart{suffix}"))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert!(still.is_none(), "the rerun's schema stays for rollback");
}

#[tokio::test]
async fn qa_probe_4_a_rollback_after_a_rerun_and_a_later_release_still_works() {
    let (c, env, _r1, r2) = two_releases().await;
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let rerun: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(rerun, None, false, false, &[]).await;
    assert_eq!(c.dep(rerun).await["status"], "active");
    let suffix = c.dep(rerun).await["wap"]["schema_suffix"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        !c.log.all().iter().any(|l| l == "drop:mart__r2"),
        "kept until the next successful deployment"
    );
    let r3 = c.release_of('c').await;
    let (s, d) = c.deploy_kind(env, r3, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    c.run(
        d["id"].as_str().unwrap().parse().unwrap(),
        None,
        false,
        false,
        &[],
    )
    .await;
    assert!(
        c.log.all().iter().any(|l| l == "drop:mart__r2"),
        "the canonical schema is collected once a later release is live"
    );
    let before = c.log.all().len();
    let (s, r) = c.deploy_kind(env, r2, "rollback").await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let dep: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    c.run(dep, None, false, false, &[]).await;
    assert_eq!(c.dep(dep).await["status"], "active");
    assert_eq!(c.env_release(env).await, Some(r2));
    let log: Vec<String> = c.log.all().split_off(before);
    assert!(
        log.iter()
            .filter(|l| l.contains("CREATE OR REPLACE VIEW"))
            .all(|l| l.contains(&format!("\"analytics\".\"mart{suffix}\""))),
        "{log:?}"
    );
}

#[tokio::test]
async fn qa_probe_5_a_rerun_does_not_promote_an_environment_that_follows_it() {
    let (c, env, r1, r2) = two_releases().await;
    let (s, prod) = c
        .call(
            "POST",
            "/environments",
            json!({"name": "prod", "deployment_type": "production",
                   "target_catalog": "analytics", "target_schema": "mart"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{prod}");
    let prod: Uuid = prod["id"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "UPDATE dbt.environments SET release_id = $2, \
         promotion_policy = jsonb_build_object('mode','auto','source_env',$3::text, \
           'required_approvals',0,'allow_self_approval',false,'wait_minutes',0, \
           'freeze_windows','[]'::jsonb), \
         wap = jsonb_set(jsonb_set(wap, '{enabled}', 'true'), '{adopted}', 'true') \
         WHERE id = $1",
    )
    .bind(prod)
    .bind(r1)
    .bind(env.to_string())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    c.run(
        d["id"].as_str().unwrap().parse().unwrap(),
        None,
        false,
        false,
        &[],
    )
    .await;
    assert_eq!(c.env_release(env).await, Some(r2));
    assert_eq!(c.env_release(prod).await, Some(r1));
    let prod_deps: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.deployments WHERE environment_id = $1")
            .bind(prod)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(prod_deps, 0, "a rerun releases nothing new for followers");
}

#[tokio::test]
async fn a_redeploy_carries_incremental_and_snapshot_tables_into_the_fresh_schema() {
    let (c, env, _r1, _r2) = two_releases().await;
    give_history(&c, env).await;
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    c.run(
        d["id"].as_str().unwrap().parse().unwrap(),
        None,
        false,
        false,
        &["events", "snap"],
    )
    .await;
    let log = c.log.all();
    let at = |start: &str, t: &str| {
        log.iter()
            .position(|l| l.starts_with(start) && l.contains(&format!("\"{t}\"")))
            .unwrap_or_else(|| panic!("{start} {t}: {log:?}"))
    };
    let write = log
        .iter()
        .rposition(|l| l.starts_with("write:mart__r2_"))
        .unwrap();
    for t in ["events", "snap"] {
        let create = at("sql:CREATE TABLE \"analytics\".\"mart__r2_", t);
        // The source's own definition, in its own place.
        assert!(
            log[create].contains("partitioning = ARRAY['id']") && !log[create].contains("location"),
            "{}",
            log[create]
        );
        let fill = at("sql:INSERT INTO \"analytics\".\"mart__r2_", t);
        assert!(
            log[fill].ends_with(&format!(
                "SELECT * FROM \"analytics\".\"mart_live\".\"{t}\""
            )),
            "{}",
            log[fill]
        );
        assert!(create < fill && fill < write, "{log:?}");
    }
    assert!(
        !log.iter()
            .any(|l| l.contains("CREATE TABLE") && l.contains("\"orders\"")),
        "plain tables are rebuilt: {log:?}"
    );
}

#[tokio::test]
async fn a_table_that_cannot_be_copied_faithfully_ends_the_rerun_before_the_build() {
    let (c, env, _r1, _r2) = two_releases().await;
    give_history(&c, env).await;
    let views = c.views(env).await;
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    let before = c.log.all().len();
    let faults = Faults {
        unfaithful_copy: true,
        ..Faults::default()
    };
    c.drive_with(dep, &faults).await;
    let got = c.dep(dep).await;
    assert_eq!(got["status"], "failed", "{got}");
    assert!(
        got.to_string()
            .contains("events cannot be copied faithfully"),
        "{got}"
    );
    let log = c.log.all().split_off(before);
    assert!(!log.iter().any(|l| l.starts_with("write:")), "{log:?}");
    assert_eq!(c.views(env).await, views);
}

/// Publishes the incremental model and the snapshot of [`history_manifest`].
async fn give_history(c: &Ctx, env: Uuid) {
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{views}', \
         (wap->'views') || '{\"mart.events\":\"mart_live\",\"mart.snap\":\"mart_live\"}'::jsonb) \
         WHERE id = $1",
    )
    .bind(env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_wap_off_cancels_a_redeploy_still_waiting_for_approval() {
    let (c, env, _r1, _r2) = two_releases().await;
    sqlx::query(
        "UPDATE dbt.environments SET promotion_policy = jsonb_set(promotion_policy, \
         '{required_approvals}', '1') WHERE id = $1",
    )
    .bind(env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, d) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["status"], "pending_approval");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{env}/wap"),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let dep = c.dep(dep).await;
    assert_eq!(dep["status"], "cancelled", "{dep}");
    let reason: Option<String> =
        sqlx::query_scalar("SELECT cancel_reason FROM dbt.deployments WHERE id = $1")
            .bind(dep["id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        reason.as_deref(),
        Some("Cancelled: safe publish was switched off")
    );
}

#[tokio::test]
async fn a_redeploy_needs_wap_on_and_a_current_release() {
    let c = setup().await;
    c.attach("analytics").await;
    let (s, e) = c
        .call(
            "POST",
            "/environments",
            json!({"name": "qa", "deployment_type": "staging",
            "target_catalog": "analytics", "target_schema": "mart"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, b) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_not_enabled", "{b}");
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{env}/wap"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = c.redeploy(env).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "wap_no_current_release", "{b}");
}

// ---- what QA's probes did (/tmp/qa-dbt-wap-verdict.md), and the dead worker --------------------

impl Ctx {
    fn parts(&self, faults: &Faults) -> (Sql, Guard, Builder) {
        (
            Sql {
                faults: faults.clone(),
                log: self.log.clone(),
                existing: vec![],
                fail_views: false,
                lookups: std::sync::atomic::AtomicUsize::new(0),
                statements: std::sync::atomic::AtomicUsize::new(0),
            },
            Guard {
                faults: faults.clone(),
                log: self.log.clone(),
                err: None,
            },
            Builder {
                faults: faults.clone(),
                log: self.log.clone(),
                red: faults.red,
            },
        )
    }

    async fn drive_with(&self, dep: Uuid, faults: &Faults) {
        let (sql, guard, builder) = self.parts(faults);
        let deps = self.deps(&sql, &guard, &builder);
        drive(&deps, dep).await.unwrap();
    }

    /// Runs a worker until it stops dead at `reached` and drops its future, as a killed worker.
    async fn drive_dead(&self, dep: Uuid, faults: &Faults, reached: Arc<tokio::sync::Notify>) {
        let wait = async {
            tokio::time::timeout(Duration::from_secs(30), reached.notified())
                .await
                .expect("the worker never reached the stop point");
        };
        tokio::select! {
            _ = self.drive_with(dep, faults) => panic!("the worker did not stop at the stop point"),
            _ = wait => {}
        }
    }

    fn deps<'a>(&'a self, sql: &'a Sql, guard: &'a Guard, builder: &'a Builder) -> DeployDeps<'a> {
        DeployDeps {
            pool: &self.fx.db.pool,
            sql,
            guard,
            builder,
            audit: None,
            retry: Retry {
                attempts: 2,
                wait: Duration::from_millis(1),
            },
            beat: Duration::from_millis(10),
        }
    }

    async fn due(&self, lost_after: Duration) {
        let (sql, guard, builder) = self.parts(&Faults::default());
        let deps = self.deps(&sql, &guard, &builder);
        drive_due(&deps, Some(self.fx.ws.0), lost_after)
            .await
            .unwrap();
    }

    /// As [`due`], with the fake engine state of a crashed worker carried over.
    async fn due_with(&self, faults: &Faults) {
        let (sql, guard, builder) = self.parts(faults);
        let deps = self.deps(&sql, &guard, &builder);
        drive_due(&deps, Some(self.fx.ws.0), Duration::from_millis(50))
            .await
            .unwrap();
    }

    /// Runs the old-schema collector for one environment, with the fake engine `sql`.
    async fn collect_for(&self, env: Uuid, faults: &Faults) -> egret_dbt::GcOutcome {
        let (sql, guard, _) = self.parts(faults);
        egret_dbt::collect_wap_schemas(
            &self.fx.db.pool,
            &sql,
            &guard,
            None,
            &egret_dbt::GcEnv {
                workspace: self.fx.ws.0,
                project: self.project,
                environment: env,
                database: Uuid::nil(),
                catalog: "analytics".into(),
                run_as: "svc_dbt_ws_test".into(),
            },
        )
        .await
        .unwrap()
    }

    async fn views(&self, env: Uuid) -> Value {
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    /// A deployed release and a rerun of it waiting to be driven.
    async fn rerun(&self) -> (Uuid, Uuid) {
        let (env, _rel, d1) = self.deployment(true).await;
        self.run(d1, None, false, false, &[]).await;
        let (s, d) = self.redeploy(env).await;
        assert_eq!(s, StatusCode::CREATED, "{d}");
        (env, d["id"].as_str().unwrap().parse().unwrap())
    }

    async fn age_red(&self, dep: Uuid) {
        sqlx::query(
            "UPDATE dbt.deployments SET finished_at = now() - interval '25 hours' WHERE id = $1",
        )
        .bind(dep)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    async fn sweep_with(&self, faults: &Faults) {
        let (sql, guard, _) = self.parts(faults);
        sweep_red_wap_schemas(
            &self.fx.db.pool,
            &sql,
            &guard,
            None,
            Duration::from_secs(24 * 3600),
            Some(self.fx.ws.0),
        )
        .await
        .unwrap();
    }
}

fn drops(c: &Ctx) -> Vec<String> {
    c.log
        .all()
        .into_iter()
        .filter(|l| l.starts_with("drop:"))
        .collect()
}

#[tokio::test]
async fn qa_probe_1_a_rerun_keeps_the_schema_that_was_live_before_it() {
    let c = setup().await;
    let (_env, d2) = c.rerun().await;
    c.run(d2, None, false, false, &[]).await;
    assert_eq!(c.dep(d2).await["status"], "active");
    assert_eq!(drops(&c), Vec::<String>::new());
}

#[tokio::test]
async fn a_rerun_is_taken_back_to_the_views_it_replaced() {
    let c = setup().await;
    let (env, d2) = c.rerun().await;
    let before = c.views(env).await;
    let release = c.env_release(env).await.unwrap();
    c.run(d2, None, false, false, &[]).await;
    assert_ne!(c.views(env).await, before);
    let (s, d) = c.deploy_kind(env, release, "rollback").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let back: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(back, None, false, false, &[]).await;
    assert_eq!(c.dep(back).await["status"], "active");
    assert_eq!(c.views(env).await, before);
    // Only a rerun can be taken back: afterwards there is nothing left to take back.
    let (s, d) = c.deploy_kind(env, release, "rollback").await;
    assert_eq!(s, StatusCode::CONFLICT, "{d}");
}

#[tokio::test]
async fn a_release_promoted_again_never_builds_into_the_schema_it_had() {
    let (c, env, r1, _r2) = two_releases().await;
    let (s, d) = c.deploy_kind(env, r1, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let before = c.log.all().len();
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(dep, None, false, false, &[]).await;
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| l.starts_with("write:mart__r1_")),
        "{log:?}"
    );
}

#[tokio::test]
async fn qa_probe_2_a_publish_that_fails_half_way_puts_the_views_back() {
    let c = setup().await;
    let (env, d2) = c.rerun().await;
    let before = c.views(env).await;
    let faults = Faults {
        fail_view: vec!["\"mart\".\"orders\"", "__r1_"],
        ..Faults::default()
    };
    c.drive_with(d2, &faults).await;
    let got = c.dep(d2).await;
    assert_eq!(got["failed_phase"], "publishing", "{got}");
    assert_eq!(c.views(env).await, before);
    let last = c.log.all();
    let last = last
        .iter()
        .rev()
        .find(|l| l.starts_with("sql:CREATE OR REPLACE VIEW"))
        .unwrap();
    assert!(
        last.ends_with("FROM \"analytics\".\"mart__r1\".\"stg_orders\""),
        "{last}"
    );
    c.age_red(d2).await;
    c.sweep_with(&Faults::default()).await;
    let d = drops(&c);
    assert!(d.len() == 1 && d[0].starts_with("drop:mart__r1_"), "{d:?}");
}

#[tokio::test]
async fn a_half_done_publish_taken_over_that_cannot_restore_views_warns_views_may_show_the_new_release(
) {
    let c = setup().await;
    let (_env, dep) = c.rerun().await;
    let before = c.log.all().len();
    // The first worker moves one view, hangs on the next, and is taken off the deployment.
    // Wait for the hang itself rather than for a fixed timeout to run out.
    let reached = Arc::new(tokio::sync::Notify::new());
    let faults = Faults {
        hang: Some("view"),
        hung: Some(reached.clone()),
        ..Faults::default()
    };
    let reached_wait = async {
        tokio::time::timeout(Duration::from_secs(30), reached.notified())
            .await
            .expect("the first worker did not reach the second view");
    };
    tokio::select! {
        _ = c.drive_with(dep, &faults) => {
            panic!("the first worker did not hang on the second view")
        }
        _ = reached_wait => {}
    }
    let moved: Vec<String> = c
        .log
        .all()
        .split_off(before)
        .into_iter()
        .filter(|l| l.starts_with("sql:CREATE OR REPLACE VIEW"))
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    let mid = c.dep(dep).await;
    assert_eq!(mid["phase"], "publishing", "{mid}");
    sqlx::query("UPDATE dbt.deployments SET wap = wap - 'heartbeat' - 'claim' WHERE id = $1")
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    // The next worker finds the lookup down and cannot put the first view back either.
    c.drive_with(
        dep,
        &Faults {
            lookup_errors: Some(("engine down", 5)),
            fail_view: vec!["VIEW"],
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "publishing", "{d}");
    let phases = d["timeline"]["phases"].as_array().unwrap();
    let kinds: Vec<&str> = phases.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"revert_failed"), "{d}");
    assert!(
        !kinds.contains(&"schema_failed"),
        "they must not claim that no view was switched: {d}"
    );
    let ev = phases
        .iter()
        .rev()
        .find(|e| e["kind"] == "publish_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = ev["detail"].as_str().unwrap();
    for part in [
        "A few views may already show the new release.",
        "Deploy again, or roll back.",
        "Could not check that the schema analytics.mart exists",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    assert!(!detail.contains("No view was switched"), "{detail}");
    let log = c.log.all();
    let last = log
        .iter()
        .rev()
        .find(|l| l.starts_with("sql:CREATE OR REPLACE VIEW"))
        .unwrap();
    assert_eq!(
        last, &moved[0],
        "the moved view still points at the new release"
    );
}

#[tokio::test]
async fn qa_probe_2_a_schema_a_view_still_reads_is_never_swept() {
    let c = setup().await;
    let (_env, d2) = c.rerun().await;
    // The second view fails, and so does putting the first one back.
    let faults = Faults {
        fail_view: vec!["\"mart\".\"orders\"", "__r1_"],
        ..Faults::default()
    };
    c.drive_with(d2, &faults).await;
    let built = c.dep(d2).await["wap"]["schemas"][0]
        .as_str()
        .unwrap()
        .to_string();
    // What egret wrote down is gone; the engine's view is not.
    c.log.push(format!(
        "sql:CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"left\" AS SELECT * FROM \"analytics\".\"{built}\".\"orders\""
    ));
    c.age_red(d2).await;
    c.sweep_with(&Faults {
        views_unreadable: true,
        ..Faults::default()
    })
    .await;
    assert_eq!(drops(&c), Vec::<String>::new(), "in doubt it is kept");
    c.sweep_with(&Faults::default()).await;
    assert_eq!(drops(&c), Vec::<String>::new(), "a view reads it");
}

#[tokio::test]
async fn qa_probe_3_a_build_longer_than_the_lost_limit_is_not_declared_lost() {
    let c = setup().await;
    let (_env, d2) = c.rerun().await;
    // The heartbeat is every 10 ms, so the lost limit is 300 heartbeats and the build runs
    // longer than it. The gap is wide enough that a late heartbeat on a loaded machine does
    // not declare the build lost; without the heartbeat it still does.
    let lost_after = Duration::from_secs(3);
    let faults = Faults {
        write_takes: Duration::from_secs(4),
        ..Faults::default()
    };
    let done = std::sync::atomic::AtomicBool::new(false);
    let watch = async {
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if done.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            c.due(lost_after).await;
        }
    };
    let driver = async {
        c.drive_with(d2, &faults).await;
        done.store(true, std::sync::atomic::Ordering::SeqCst);
    };
    tokio::join!(driver, watch);
    let got = c.dep(d2).await;
    assert_eq!(got["status"], "active", "{got}");
    assert_eq!(
        c.log
            .all()
            .iter()
            .filter(|l| l.starts_with("write:mart__r1_"))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_dead_workers_deployment_is_taken_up_again_in_every_phase() {
    for hang in ["protect", "write", "audit", "view"] {
        let c = setup().await;
        let (env, d2) = c.rerun().await;
        // The worker stops dead: nothing of it runs again, the heartbeat it left stays.
        // Wait for the hang point itself; a fixed timeout can run out before it is reached.
        let reached = Arc::new(tokio::sync::Notify::new());
        let faults = Faults {
            hang: Some(hang),
            hung: Some(reached.clone()),
            ..Faults::default()
        };
        let reached_wait = async {
            tokio::time::timeout(Duration::from_secs(30), reached.notified())
                .await
                .unwrap_or_else(|_| panic!("{hang}: the worker never reached the hang"));
        };
        tokio::select! {
            _ = c.drive_with(d2, &faults) => panic!("{hang}: the worker did not stop dead"),
            _ = reached_wait => {}
        }
        assert_eq!(c.dep(d2).await["status"], "deploying", "{hang}");
        let before = c.log.all().len();
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.due(Duration::from_millis(50)).await;
        let got = c.dep(d2).await;
        assert_eq!(got["status"], "active", "{hang}: {got}");
        let suffix = got["wap"]["schema_suffix"].as_str().unwrap().to_string();
        for v in c.views(env).await.as_object().unwrap().values() {
            assert_eq!(v.as_str().unwrap(), format!("mart{suffix}"), "{hang}");
        }
        let log = c.log.all().split_off(before);
        assert_eq!(
            log.iter().any(|l| l.starts_with("write:")),
            hang != "view",
            "publishing is finished from what was audited, never rebuilt: {hang} {log:?}"
        );
    }
}

#[tokio::test]
async fn a_worker_that_lost_its_deployment_changes_nothing_more() {
    let c = setup().await;
    let (env, d2) = c.rerun().await;
    let before = c.views(env).await;
    // Hold the build at its start, steal the claim, then let it finish: the worker must
    // notice the claim is gone and change nothing. No sleep decides the order.
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let faults = Faults {
        write_started: Some(started.clone()),
        write_release: Some(release.clone()),
        ..Faults::default()
    };
    let steal = async {
        tokio::time::timeout(Duration::from_secs(30), started.notified())
            .await
            .expect("the build never started");
        sqlx::query(
            "UPDATE dbt.deployments SET wap = wap || '{\"claim\":\"another\"}' WHERE id = $1",
        )
        .bind(d2)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
        release.notify_one();
    };
    let log_before = c.log.all().len();
    tokio::join!(c.drive_with(d2, &faults), steal);
    let d = c.dep(d2).await;
    assert_eq!(d["status"], "deploying", "{d}");
    assert_eq!(
        d["phase"], "writing",
        "the worker moved the phase after the claim was gone: {d}"
    );
    assert_eq!(c.views(env).await, before);
    let log = c.log.all().split_off(log_before);
    assert_eq!(
        log.iter().filter(|l| *l == "audit").count(),
        0,
        "no audit after the claim was gone: {log:?}"
    );
    assert!(
        !log.iter().any(|l| l.starts_with("sql:")),
        "the worker ran an engine statement after the claim was gone: {log:?}"
    );
    assert_eq!(
        d["timeline"]["phases"].as_array().unwrap().last().unwrap()["kind"],
        "write_started",
        "the worker wrote an event after the claim was gone: {d}"
    );
    let run_id: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT run_id FROM dbt.deployments WHERE id = $1")
            .bind(d2)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert!(
        run_id.is_none(),
        "the worker recorded its build after the claim was gone"
    );
    let wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.deployments WHERE id = $1")
        .bind(d2)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    for key in ["audit", "publish", "models_rebuilt", "models_reused"] {
        assert!(
            wap.get(key).is_none(),
            "the worker wrote {key} into the deployment after the claim was gone: {wap}"
        );
    }
}

// ---- QA review 2 -----------------------------------------------------------------------------

/// Publishes `mart.events` as if an earlier build had made it.
async fn publish_events(c: &Ctx, env: Uuid) {
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{views}', \
         (wap->'views') || '{\"mart.events\":\"mart_live\"}'::jsonb) WHERE id = $1",
    )
    .bind(env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_rerun_of_a_release_with_no_cached_manifest_still_carries_its_history() {
    let c = setup().await;
    let (env, d2) = c.rerun().await;
    publish_events(&c, env).await;
    c.run(d2, None, false, false, &[]).await;
    assert_eq!(c.dep(d2).await["status"], "active");
    let log = c.log.all();
    assert!(
        log.iter()
            .any(|l| l.starts_with("sql:INSERT INTO") && l.contains("\"events\"")),
        "{log:?}"
    );
}

#[tokio::test]
async fn a_release_promoted_again_after_a_red_audit_builds_in_an_empty_schema() {
    let (c, env, _r1, r2) = two_releases_first_red().await;
    let (s, d) = c.deploy_kind(env, r2, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let before = c.log.all().len();
    c.run(
        d["id"].as_str().unwrap().parse().unwrap(),
        None,
        false,
        false,
        &[],
    )
    .await;
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| l.starts_with("write:mart__r2_")),
        "{log:?}"
    );
}

/// `r1` running, and a promotion of `r2` that ended in a red audit.
async fn two_releases_first_red() -> (Ctx, Uuid, Uuid, Uuid) {
    let c = setup().await;
    let (env, r1, d1) = c.deployment(true).await;
    c.run(d1, None, false, false, &[]).await;
    let r2 = c.release_of('b').await;
    let (s, d) = c.deploy_kind(env, r2, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.run(dep, None, true, false, &[]).await;
    assert_eq!(c.dep(dep).await["failed_phase"], "auditing");
    (c, env, r1, r2)
}

/// An adopted environment about to promote a new release, with history published and no
/// manifest cached for anything.
async fn promotion_with_history() -> (Ctx, Uuid, Uuid) {
    let (c, env, _r1, _r2) = two_releases().await;
    give_history(&c, env).await;
    let r3 = c.release_of('c').await;
    let (s, d) = c.deploy_kind(env, r3, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    (c, env, d["id"].as_str().unwrap().parse().unwrap())
}

#[tokio::test]
async fn a_build_whose_manifest_cannot_be_read_never_runs() {
    let (c, env, dep) = promotion_with_history().await;
    let views = c.views(env).await;
    let before = c.log.all().len();
    c.drive_with(
        dep,
        &Faults {
            manifest_unreadable: true,
            ..Faults::default()
        },
    )
    .await;
    let got = c.dep(dep).await;
    assert_eq!(got["status"], "failed", "{got}");
    assert_eq!(got["failed_phase"], "writing", "{got}");
    let log = c.log.all().split_off(before);
    assert!(!log.iter().any(|l| l.starts_with("write:")), "{log:?}");
    assert_eq!(c.views(env).await, views);
}

#[tokio::test]
async fn the_copy_of_a_history_table_has_the_builds_limit() {
    let (c, _env, dep) = promotion_with_history().await;
    let before = c.log.all().len();
    c.run(dep, None, false, false, &[]).await;
    assert_eq!(c.dep(dep).await["status"], "active");
    let limits: Vec<u64> = c
        .log
        .all()
        .split_off(before)
        .iter()
        .filter_map(|l| l.strip_prefix("limit:")?.parse().ok())
        .collect();
    assert_eq!(limits.len(), 2, "{limits:?}");
    assert!(
        limits
            .iter()
            .all(|s| *s > BUILD_LIMIT.as_secs() - 60 && *s <= BUILD_LIMIT.as_secs()),
        "{limits:?}"
    );
}

#[tokio::test]
async fn a_copy_stops_when_the_deployment_is_taken_from_the_worker() {
    let (c, env, dep) = promotion_with_history().await;
    let views = c.views(env).await;
    let before = c.log.all().len();
    // Steal the claim once the copy has really started, not after a guessed delay.
    let started = Arc::new(tokio::sync::Notify::new());
    let faults = Faults {
        hang_copy: true,
        copy_started: Some(started.clone()),
        ..Faults::default()
    };
    let steal = async {
        tokio::time::timeout(Duration::from_secs(30), started.notified())
            .await
            .expect("the copy never started");
        sqlx::query(
            "UPDATE dbt.deployments SET wap = wap || '{\"claim\":\"another\"}' WHERE id = $1",
        )
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(c.drive_with(dep, &faults), steal)
    })
    .await
    .expect("the copy went on after the deployment was lost");
    assert_eq!(c.dep(dep).await["status"], "deploying");
    let log = c.log.all().split_off(before);
    assert!(log.iter().any(|l| l.starts_with("limit:")), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("write:")), "{log:?}");
    assert_eq!(c.views(env).await, views);
}

fn without_published_schema(how: &'static str) -> Faults {
    Faults {
        no_published_schema: Some(how),
        ..Faults::default()
    }
}

#[tokio::test]
async fn a_missing_published_schema_is_created_before_the_first_view() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    c.drive_with(dep, &without_published_schema("works")).await;
    assert_eq!(c.dep(dep).await["status"], "active");
    let log = c.log.all();
    let created: Vec<usize> = (0..log.len())
        .filter(|i| log[*i] == format!("sql:{CREATE_PUBLISHED}"))
        .collect();
    let view = log
        .iter()
        .position(|l| l.contains("CREATE OR REPLACE VIEW"))
        .unwrap();
    assert!(created.len() == 1 && created[0] < view, "{log:?}");
}

#[tokio::test]
async fn an_existing_published_schema_is_not_created() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    c.run(dep, None, false, false, &[]).await;
    assert_eq!(c.dep(dep).await["status"], "active");
    let log = c.log.all();
    assert!(
        !log.iter().any(|l| l.ends_with(CREATE_PUBLISHED)),
        "{log:?}"
    );
}

#[tokio::test]
async fn a_refused_published_schema_fails_and_switches_no_view() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    c.drive_with(dep, &without_published_schema("refused"))
        .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "publishing");
    assert_eq!(d["timeline"]["error"], "publish_failed");
    let event = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "schema_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = event["detail"].as_str().unwrap();
    for part in [
        "analytics.mart",
        "create schemas in catalog analytics",
        "No view was switched",
        "Access Denied",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    let log = c.log.all();
    assert!(
        !log.iter().any(|l| l.contains("CREATE OR REPLACE VIEW")
            || l.contains("CREATE VIEW ")
            || l.contains("DROP VIEW")),
        "{log:?}"
    );
    assert_eq!(c.env_release(env).await, None);
}

#[tokio::test]
async fn a_published_schema_made_by_another_publisher_is_no_failure() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    c.drive_with(dep, &without_published_schema("raced")).await;
    assert_eq!(c.dep(dep).await["status"], "active");
}

#[tokio::test]
async fn the_published_schema_lookup_is_retried_but_a_refusal_of_rights_is_not() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    let before = c.log.all().len();
    c.drive_with(
        dep,
        &Faults {
            lookup_errors: Some(("connection reset", 1)),
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(dep).await["status"], "active");
    let lookups = c
        .log
        .all()
        .split_off(before)
        .into_iter()
        .filter(|l| l.starts_with("lookup:"))
        .count();
    assert_eq!(lookups, 2, "one transient failure was retried");

    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    let before = c.log.all().len();
    c.drive_with(
        dep,
        &Faults {
            lookup_errors: Some((
                "Access Denied: Cannot select from columns [schema_name] in catalog analytics",
                5,
            )),
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "publishing");
    let event = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "schema_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = event["detail"].as_str().unwrap();
    for part in ["Access Denied", "No view was switched"] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    let lookups = c
        .log
        .all()
        .split_off(before)
        .into_iter()
        .filter(|l| l.starts_with("lookup:"))
        .count();
    assert_eq!(lookups, 1, "a refusal of rights is not retried");
}

/// A worker that lost its claim inside Guard::protect stops after the guard: the phase stays
/// `granting`, nothing is written to the engine and no phase change event is posted.
#[tokio::test]
async fn a_worker_that_lost_its_claim_inside_guard_protect_stays_in_granting() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let faults = Faults {
        protect_gate: Some((started.clone(), release.clone())),
        ..Faults::default()
    };
    let worker = c.drive_with(dep, &faults);
    let steal = async {
        tokio::time::timeout(Duration::from_secs(30), started.notified())
            .await
            .expect("the worker never reached protect");
        sqlx::query(
            "UPDATE dbt.deployments SET wap = wap || '{\"claim\":\"another\"}' WHERE id = $1",
        )
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
        release.notify_one();
    };
    tokio::join!(worker, steal);
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "deploying", "{d}");
    assert_eq!(
        d["phase"], "granting",
        "the phase moved without the claim: {d}"
    );
    assert_eq!(c.env_release(env).await, None);
    let log = c.log.all();
    assert!(
        !log.iter()
            .any(|l| l.starts_with("sql:") || l.starts_with("write:")),
        "the worker changed the engine after the claim was gone: {log:?}"
    );
    let last = d["timeline"]["phases"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "grants_requested", "{d}");
}

/// Runs a first (unadopted) deployment whose worker dies right after the RENAME of `model` into
/// the release schema, before its published view exists. Returns the state left by the crash.
async fn crash_after_rename_of(
    c: &Ctx,
    dep: Uuid,
    model: &str,
) -> (Arc<Mutex<EngineTables>>, Arc<tokio::sync::Notify>) {
    let state = Arc::new(Mutex::new(EngineTables::default()));
    state.lock().unwrap().base.insert(model.to_string());
    let hung = Arc::new(tokio::sync::Notify::new());
    // 1 = CREATE SCHEMA, 2 = ALTER TABLE ... RENAME TO the release schema.
    let dead = Faults {
        state: Some(state.clone()),
        stop_after_statement: Some(2),
        hung: Some(hung.clone()),
        ..Faults::default()
    };
    c.drive_dead(dep, &dead, hung.clone()).await;
    assert_eq!(c.dep(dep).await["phase"], "writing");
    {
        let tables = state.lock().unwrap();
        assert!(tables.base.is_empty(), "{tables:?}");
        assert!(tables.relations("mart__r1").contains(model), "{tables:?}");
    }
    (state, hung)
}

/// A crash between the RENAME of a table into the release schema and the creation of its
/// published view: for a table, an incremental model and a snapshot. After the resume the
/// published name is readable again and the history is carried into the build.
#[tokio::test]
async fn a_crash_between_a_rename_and_its_view_resumes_with_the_published_name_and_history() {
    for (model, kind) in [
        ("orders", "table"),
        ("events", "incremental"),
        ("snap", "snapshot"),
    ] {
        let c = setup().await;
        let (env, _rel, dep) = c.deployment(false).await;
        let (state, hung) = crash_after_rename_of(&c, dep, model).await;
        let _ = &hung;
        let before = c.log.all().len();
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.due_with(&Faults {
            state: Some(state.clone()),
            ..Faults::default()
        })
        .await;
        let got = c.dep(dep).await;
        assert_eq!(got["status"], "active", "{kind}: {got}");
        let log = c.log.all().split_off(before);
        let restored = log
            .iter()
            .position(|l| {
                l.starts_with("sql:CREATE VIEW ")
                    && l.contains(&format!("\"analytics\".\"mart\".\"{model}\""))
                    && l.contains(&format!("\"analytics\".\"mart__r1\".\"{model}\""))
            })
            .unwrap_or_else(|| panic!("{kind}: the published view was not restored: {log:?}"));
        let write = log
            .iter()
            .position(|l| l.starts_with("write:"))
            .unwrap_or_else(|| panic!("{kind}: no build: {log:?}"));
        assert!(
            restored < write,
            "{kind}: the restored view came after the build: {log:?}"
        );
        let views = c.views(env).await;
        assert!(
            views.get(format!("mart.{model}")).is_some(),
            "{kind}: left out of the views map: {views}"
        );
        if kind != "table" {
            assert!(
                log.iter().any(|l| {
                    l.starts_with("sql:INSERT INTO")
                        && l.ends_with(&format!("\"analytics\".\"mart__r1\".\"{model}\""))
                }),
                "{kind}: the history was not carried: {log:?}"
            );
        }
        let tables = state.lock().unwrap();
        assert!(tables.base.is_empty(), "{kind}: {tables:?}");
        assert!(
            tables.relations("mart__r1").contains(model),
            "{kind}: {tables:?}"
        );
    }
}

/// The same crash, but the resumed build then fails its audit: the published name is readable
/// again, in the environment's views map too.
#[tokio::test]
async fn a_crashed_adoption_whose_build_fails_its_audit_still_restores_the_published_name() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let (state, _hung) = crash_after_rename_of(&c, dep, "orders").await;
    let before = c.log.all().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.due_with(&Faults {
        state: Some(state.clone()),
        red: true,
        ..Faults::default()
    })
    .await;
    let got = c.dep(dep).await;
    assert_eq!(got["status"], "failed", "{got}");
    assert_eq!(got["failed_phase"], "auditing", "{got}");
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:CREATE VIEW ")
                && l.contains("\"analytics\".\"mart\".\"orders\"")
                && l.contains("\"analytics\".\"mart__r1\".\"orders\"")
        }),
        "the published name is not readable after the failed audit: {log:?}"
    );
    let views = c.views(env).await;
    assert_eq!(
        views.get("mart.orders").and_then(Value::as_str),
        Some("mart__r1"),
        "the views map lost the table: {views}"
    );
}

/// After the crash and a failed audit, neither the old-schema sweeper nor the reference
/// collector drops the release schema that holds the only copy of the renamed table.
#[tokio::test]
async fn the_old_schema_collector_never_drops_the_only_copy_of_a_crashed_adoption() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let (state, _hung) = crash_after_rename_of(&c, dep, "orders").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.due_with(&Faults {
        state: Some(state.clone()),
        red: true,
        ..Faults::default()
    })
    .await;
    assert_eq!(c.dep(dep).await["status"], "failed");
    c.age_red(dep).await;
    c.sweep_with(&Faults {
        state: Some(state.clone()),
        ..Faults::default()
    })
    .await;
    assert!(
        !drops(&c).iter().any(|d| d == "drop:mart__r1"),
        "the sweeper dropped the only copy: {:?}",
        drops(&c)
    );
    let out = c
        .collect_for(
            env,
            &Faults {
                state: Some(state.clone()),
                ..Faults::default()
            },
        )
        .await;
    assert!(
        !out.dropped.iter().any(|s| s == "mart__r1"),
        "the collector dropped the only copy: {out:?}"
    );
    assert!(
        !drops(&c).iter().any(|d| d == "drop:mart__r1"),
        "the collector dropped the only copy: {:?}",
        drops(&c)
    );
}

/// Run every step of an adoption, then steal the claim at that step: the worker must not rename
/// another table, not write the adoption or the views map. A view right after its own rename is a
/// plain CREATE VIEW without a claim check between the two, so it still follows that rename.
#[tokio::test]
async fn a_worker_that_lost_its_claim_in_adoption_changes_nothing_more() {
    for at in 1..=5 {
        let c = setup().await;
        let (env, _rel, dep) = c.deployment(false).await;
        let state = Arc::new(Mutex::new(EngineTables::both(&["orders", "customers"])));
        let reached = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let faults = Faults {
            state: Some(state.clone()),
            pause_at_statement: Some(at),
            statement_reached: Some(reached.clone()),
            statement_release: Some(release.clone()),
            ..Faults::default()
        };
        let steal = async {
            tokio::time::timeout(Duration::from_secs(30), reached.notified())
                .await
                .expect("the worker never reached the step");
            sqlx::query(
                "UPDATE dbt.deployments SET wap = wap || '{\"claim\":\"another\"}' WHERE id = $1",
            )
            .bind(dep)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
            release.notify_one();
        };
        tokio::join!(c.drive_with(dep, &faults), steal);
        let got = c.dep(dep).await;
        assert_eq!(got["status"], "deploying", "at {at}: {got}");
        assert_eq!(got["phase"], "writing", "at {at}: {got}");
        let statements = c.log.all().iter().filter(|l| l.starts_with("sql:")).count();
        let rename_at = at == 2 || at == 4;
        let statements = statements - usize::from(rename_at);
        assert_eq!(
            statements,
            at,
            "the worker changed the engine after the claim was gone: {:?}",
            c.log.all()
        );
        let env_wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
        assert_ne!(env_wap["adopted"], json!(true), "at {at}: {env_wap}");
        assert!(
            env_wap.get("views").is_none() || env_wap["views"] == json!({}),
            "the views map was written after the claim was gone: {env_wap}"
        );
        let adopted_rows: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.release_schema_refs WHERE release_id = $1 AND environment_id = $2",
        )
        .bind(_rel)
        .bind(env)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
        assert_eq!(
            adopted_rows, 0,
            "the adoption was recorded after the claim was gone"
        );
        // A fresh worker then finishes the deployment.
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.due_with(&Faults {
            state: Some(state.clone()),
            ..Faults::default()
        })
        .await;
        assert_eq!(
            c.dep(dep).await["status"],
            "active",
            "resume after the steal at {at}"
        );
    }
}

/// A kill in every step of adopt, including right after the adoption is recorded: each resume
/// ends in the same final state as an uninterrupted first deployment.
#[tokio::test]
async fn a_kill_in_every_step_of_adopt_resumes_to_the_same_final_state() {
    // The baseline: an uninterrupted first deployment of the same two tables.
    let c0 = setup().await;
    let (env0, _rel0, dep0) = c0.deployment(false).await;
    let state0 = Arc::new(Mutex::new(EngineTables::both(&["orders", "customers"])));
    c0.drive_with(
        dep0,
        &Faults {
            state: Some(state0.clone()),
            ..Faults::default()
        },
    )
    .await;
    let baseline = first_deployment_shape(&c0, dep0, env0, &state0).await;

    // 1 = CREATE SCHEMA, 2 = RENAME orders, 3 = VIEW orders, 4 = RENAME customers,
    // 5 = VIEW customers; then after the adoption record, at the build's start.
    for step in 1..=5 {
        let c = setup().await;
        let (env, _rel, dep) = c.deployment(false).await;
        let state = Arc::new(Mutex::new(EngineTables::both(&["orders", "customers"])));
        let reached = Arc::new(tokio::sync::Notify::new());
        let dead = Faults {
            state: Some(state.clone()),
            stop_after_statement: Some(step),
            hung: Some(reached.clone()),
            ..Faults::default()
        };
        c.drive_dead(dep, &dead, reached).await;
        assert_eq!(c.dep(dep).await["status"], "deploying", "step {step}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.due_with(&Faults {
            state: Some(state.clone()),
            ..Faults::default()
        })
        .await;
        let got = first_deployment_shape(&c, dep, env, &state).await;
        assert_eq!(got, baseline, "kill at step {step}");
    }
    {
        let c = setup().await;
        let (env, _rel, dep) = c.deployment(false).await;
        let state = Arc::new(Mutex::new(EngineTables::both(&["orders", "customers"])));
        let reached = Arc::new(tokio::sync::Notify::new());
        let never = Arc::new(tokio::sync::Notify::new());
        let dead = Faults {
            state: Some(state.clone()),
            write_started: Some(reached.clone()),
            write_release: Some(never),
            ..Faults::default()
        };
        c.drive_dead(dep, &dead, reached).await;
        let adopted: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
        assert_eq!(
            adopted["adopted"], true,
            "the adoption was recorded before the build"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.due_with(&Faults {
            state: Some(state.clone()),
            ..Faults::default()
        })
        .await;
        let got = first_deployment_shape(&c, dep, env, &state).await;
        assert_eq!(got, baseline, "kill after the adoption record");
    }
}

/// A second crash during the resume and a third pickup still end in the same final state.
#[tokio::test]
async fn a_second_crash_during_the_resume_resumes_to_the_same_final_state() {
    let c0 = setup().await;
    let (env0, _rel0, dep0) = c0.deployment(false).await;
    let state0 = Arc::new(Mutex::new(EngineTables::both(&["orders", "customers"])));
    c0.drive_with(
        dep0,
        &Faults {
            state: Some(state0.clone()),
            ..Faults::default()
        },
    )
    .await;
    let baseline = first_deployment_shape(&c0, dep0, env0, &state0).await;

    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["orders", "customers"])));
    let reached = Arc::new(tokio::sync::Notify::new());
    c.drive_dead(
        dep,
        &Faults {
            state: Some(state.clone()),
            stop_after_statement: Some(2),
            hung: Some(reached.clone()),
            ..Faults::default()
        },
        reached,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let again = Arc::new(tokio::sync::Notify::new());
    let second = Faults {
        state: Some(state.clone()),
        stop_after_statement: Some(1),
        hung: Some(again.clone()),
        ..Faults::default()
    };
    tokio::select! {
        _ = c.due_with(&second) => panic!("the resumed worker was not stopped"),
        _ = again.notified() => {}
    }
    assert_eq!(c.dep(dep).await["status"], "deploying");
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.due_with(&Faults {
        state: Some(state.clone()),
        ..Faults::default()
    })
    .await;
    let got = first_deployment_shape(&c, dep, env, &state).await;
    assert_eq!(got, baseline);
}

/// A rollback deployment in between a failed adoption and the next release does not remove the
/// marker or change the schema it names; the next release still finishes it there.
#[tokio::test]
async fn a_release_rolled_back_in_between_keeps_the_marker_and_its_schema() {
    let c = setup().await;
    c.attach("analytics").await;
    let (s, e) = c
        .call(
            "POST",
            "/environments",
            json!({"name": "qa", "deployment_type": "staging",
                   "target_catalog": "analytics", "target_schema": "mart"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{env}/wap"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let r1 = c.release_of('a').await;
    let r2 = c.release_of('b').await;
    let r3 = c.release_of('c').await;
    let r4 = c.release_of('1').await;
    sqlx::query(
        "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status, \
         started_at, finished_at) VALUES ($1, $2, $3, 'promote', 'active', \
         now() - interval '1 hour', now() - interval '1 hour')",
    )
    .bind(c.project)
    .bind(env)
    .bind(r1)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
        .bind(env)
        .bind(r2)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    let (s, d) = c.deploy_kind(env, r3, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep2: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    c.drive_with(
        dep2,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"events\""],
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(dep2).await["status"], "failed");
    let marker = c.env_wap(env).await;
    assert_eq!(
        marker["adopting"],
        json!({"tables": [
            {"name": "events", "schema": "mart__r3"},
            {"name": "orders", "schema": "mart__r3"}
        ]}),
        "{marker}"
    );
    // The rollback in between.
    let (s, b) = c.deploy_kind(env, r1, "rollback").await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let dep_back: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    c.drive_with(
        dep_back,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(dep_back).await["status"], "failed");
    assert_eq!(
        c.env_wap(env).await["adopting"],
        marker["adopting"],
        "the rollback removed or changed the marker"
    );
    // The next release still finishes the adoption in mart__r3, then is its own release.
    let (s, d) = c.deploy_kind(env, r4, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep3: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    let before = c.log.all().len();
    c.drive_with(
        dep3,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(dep3).await;
    assert_eq!(done["status"], "active", "{done}");
    let log = c.log.all().split_off(before);
    assert!(
        log.iter()
            .any(|l| { l.contains("RENAME TO \"analytics\".\"mart__r3\".\"orders\"") }),
        "the adoption did not finish in the marker's schema: {log:?}"
    );
    assert!(
        !log.iter()
            .any(|l| l.contains("RENAME TO \"analytics\".\"mart__r4\"")),
        "the next release started its own adoption: {log:?}"
    );
    let t = state.lock().unwrap();
    assert!(t.base.is_empty(), "{t:?}");
    let r3_tables = t.relations("mart__r3");
    assert!(
        r3_tables.contains("events") && r3_tables.contains("orders"),
        "{t:?}"
    );
    assert!(
        t.checked_views().contains_key("events"),
        "events is not readable: {:?}",
        t.views
    );
}

/// What a finished first deployment leaves, normalized over the build suffix the global
/// sequence hands out: its views (per schema class), every view definition with its source
/// table checked, its adopted tables, and its renames.
async fn first_deployment_shape(
    c: &Ctx,
    dep: Uuid,
    env: Uuid,
    state: &Arc<Mutex<EngineTables>>,
) -> Value {
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "active", "{d}");
    let mut views = serde_json::Map::new();
    for (k, v) in c.views(env).await.as_object().unwrap() {
        let s = v.as_str().unwrap();
        let class = if s == "mart__r1" {
            "mart__r1".to_string()
        } else {
            assert!(s.starts_with("mart__r1_"), "{k}: {s}");
            "mart__r1_<build>".to_string()
        };
        views.insert(k.clone(), Value::String(class));
    }
    let mut definitions = serde_json::Map::new();
    for (name, sql) in state.lock().unwrap().checked_views() {
        let p = quoted(&sql);
        let source_schema = p[4];
        let class = if source_schema == "mart__r1" {
            "mart__r1".to_string()
        } else {
            assert!(source_schema.starts_with("mart__r1_"), "{sql}");
            "mart__r1_<build>".to_string()
        };
        definitions.insert(name, Value::String(sql.replace(source_schema, &class)));
    }
    let mut renames: Vec<String> = c
        .log
        .all()
        .iter()
        .filter_map(|l| rename_of(l.strip_prefix("sql:")?))
        .map(|(_, t, _)| t)
        .collect();
    renames.sort();
    let adopted: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
        .bind(env)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    let ad = adopted["adopted"].clone();
    assert!(
        adopted.get("adopting").is_none_or(Value::is_null),
        "the marker was not removed on success: {adopted}"
    );
    let target: Vec<String> = state
        .lock()
        .unwrap()
        .relations("mart__r1")
        .into_iter()
        .collect();
    let base: Vec<String> = state.lock().unwrap().base.iter().cloned().collect();
    json!({
        "views": Value::Object(views),
        "view_definitions": Value::Object(definitions),
        "adopted": ad,
        "target": target,
        "base": base,
        "renames": renames,
    })
}

/// A failed first deployment leaves the marker; the next release finishes that adoption first,
/// carries the history, ignores a foreign table in the release schema and is then its own release.
#[tokio::test]
async fn the_next_release_finishes_the_adoption_a_failed_first_one_started() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    state
        .lock()
        .unwrap()
        .schemas
        .entry("mart__r1".into())
        .or_default()
        .insert("private_scratch".into());
    c.drive_with(
        dep,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"events\""],
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "writing", "{d}");
    assert_eq!(d["timeline"]["error"], "adopt_failed", "{d}");
    let wap = c.env_wap(env).await;
    assert_eq!(
        wap["adopting"],
        json!({"tables": [
            {"name": "events", "schema": "mart__r1"},
            {"name": "orders", "schema": "mart__r1"}
        ]}),
        "{wap}"
    );
    let ev = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "adopt_failed")
        .unwrap_or_else(|| panic!("{d}"));
    assert!(
        ev["detail"]
            .as_str()
            .unwrap()
            .contains("Published names still missing: mart.events"),
        "{ev}"
    );

    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let wap = c.env_wap(env).await;
    assert_eq!(wap["adopted"], json!(true), "{wap}");
    assert!(
        wap.get("adopting").is_none_or(Value::is_null),
        "the marker stayed after the adoption was recorded: {wap}"
    );
    let views = c.views(env).await;
    assert!(
        views.get("mart.events").is_some() && views.get("mart.orders").is_some(),
        "{views}"
    );
    assert!(
        !views
            .as_object()
            .unwrap()
            .contains_key("mart.private_scratch"),
        "a foreign table was published: {views}"
    );
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:CREATE VIEW ")
                && l.contains("\"analytics\".\"mart\".\"events\"")
                && l.contains("\"analytics\".\"mart__r1\".\"events\"")
        }),
        "the missing view was not restored: {log:?}"
    );
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:INSERT INTO") && l.contains("\"analytics\".\"mart__r1\".\"events\"")
        }),
        "the history was not carried: {log:?}"
    );
    assert!(
        !log.iter().any(|l| l.contains("private_scratch")),
        "the foreign table was touched: {log:?}"
    );
    let tables = state.lock().unwrap();
    assert!(tables.base.is_empty(), "{tables:?}");
    let r1 = tables.relations("mart__r1");
    assert!(
        r1.contains("events") && r1.contains("orders") && r1.contains("private_scratch"),
        "{tables:?}"
    );
}

/// S3-C: an old split half adoption with disjoint tables in two release schemas takes each name
/// from its own schema on the next release.
#[tokio::test]
async fn an_old_half_adoption_split_over_two_release_schemas_takes_each_name_from_its_own_schema() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    let rel2 = c.release_of('b').await;
    let (s, d2) = c.deploy_kind(env, rel2, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d2}");
    let dep2: Uuid = d2["id"].as_str().unwrap().parse().unwrap();
    c.old_half_adoption_rows(dep2, rel2).await;
    let state = Arc::new(Mutex::new(EngineTables::default()));
    {
        let mut t = state.lock().unwrap();
        t.schemas
            .entry("mart__r1".into())
            .or_default()
            .insert("events".into());
        t.schemas
            .entry("mart__r2".into())
            .or_default()
            .insert("customers".into());
    }
    let next = c.next_release(env, 'c').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert_eq!(
        views["mart.events"],
        json!("mart__r1"),
        "events must come from its own schema: {views}"
    );
    assert_eq!(
        views["mart.customers"],
        json!("mart__r2"),
        "customers must come from its own schema: {views}"
    );
    let log = c.log.all().split_off(before);
    for (table, schema) in [("events", "mart__r1"), ("customers", "mart__r2")] {
        assert!(
            log.iter().any(|l| {
                l.starts_with("sql:CREATE VIEW ")
                    && l.contains(&format!("\"analytics\".\"mart\".\"{table}\""))
                    && l.contains(&format!("\"analytics\".\"{schema}\".\"{table}\""))
            }),
            "{table} was not restored from {schema}: {log:?}"
        );
    }
}

/// S3-C with a resume: a split adoption whose first deployment fails after saving the per-table
/// marker is finished by the next release from the marker's own schema per name.
#[tokio::test]
async fn a_split_adoption_resumes_from_the_marker_schema_per_table() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    let rel2 = c.release_of('b').await;
    let (s, d2) = c.deploy_kind(env, rel2, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d2}");
    let dep2: Uuid = d2["id"].as_str().unwrap().parse().unwrap();
    c.old_half_adoption_rows(dep2, rel2).await;
    let state = Arc::new(Mutex::new(EngineTables::default()));
    {
        let mut t = state.lock().unwrap();
        t.schemas
            .entry("mart__r1".into())
            .or_default()
            .insert("events".into());
        t.schemas
            .entry("mart__r2".into())
            .or_default()
            .insert("customers".into());
    }
    let third = c.next_release(env, 'c').await;
    c.drive_with(
        third,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"events\""],
            ..Faults::default()
        },
    )
    .await;
    let failed = c.dep(third).await;
    assert_eq!(failed["status"], "failed", "{failed}");
    let marker = c.env_wap(env).await["adopting"].clone();
    assert_eq!(
        marker,
        json!({"tables": [
            {"name": "customers", "schema": "mart__r2"},
            {"name": "events", "schema": "mart__r1"}
        ]}),
        "{marker}"
    );
    let next = c.next_release(env, '1').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert_eq!(views["mart.events"], json!("mart__r1"), "{views}");
    assert_eq!(views["mart.customers"], json!("mart__r2"), "{views}");
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:CREATE VIEW ")
                && l.contains("\"analytics\".\"mart\".\"events\"")
                && l.contains("\"analytics\".\"mart__r1\".\"events\"")
        }),
        "{log:?}"
    );
}

/// S3-C: the same name in two release schemas is refused, both tables are named and nothing
/// changes.
#[tokio::test]
async fn the_same_name_in_two_release_schemas_is_refused_naming_both_and_changes_nothing() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    let rel2 = c.release_of('b').await;
    let (s, d2) = c.deploy_kind(env, rel2, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d2}");
    let dep2: Uuid = d2["id"].as_str().unwrap().parse().unwrap();
    c.old_half_adoption_rows(dep2, rel2).await;
    let state = Arc::new(Mutex::new(EngineTables::default()));
    {
        let mut t = state.lock().unwrap();
        t.schemas
            .entry("mart__r1".into())
            .or_default()
            .insert("events".into());
        t.schemas
            .entry("mart__r2".into())
            .or_default()
            .insert("events".into());
    }
    let before_state = format!("{:?}", *state.lock().unwrap());
    let next = c.next_release(env, 'c').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["timeline"]["error"], "adopt_failed", "{d}");
    let ev = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "adopt_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = ev["detail"].as_str().unwrap();
    for part in ["events", "mart__r1", "mart__r2"] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    let log = c.log.all().split_off(before);
    assert!(
        !log.iter().any(|l| l.starts_with("sql:")),
        "the engine was changed: {log:?}"
    );
    assert_eq!(format!("{:?}", *state.lock().unwrap()), before_state);
    let wap = c.env_wap(env).await;
    assert_ne!(wap["adopted"], json!(true), "{wap}");
    assert!(
        wap.get("adopting").is_none_or(Value::is_null),
        "a marker was written although the name is in two schemas: {wap}"
    );
}

/// S3-B on the next release: a published base table collides with a leftover release table of
/// the same name. The deployment refuses with a sentence naming both tables and what to do,
/// changes nothing, and a later deployment succeeds after one table is dropped.
#[tokio::test]
async fn a_recreated_published_table_colliding_with_a_release_table_is_refused_and_a_later_deploy_succeeds(
) {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events"])));
    state
        .lock()
        .unwrap()
        .schemas
        .entry("mart__r1".into())
        .or_default()
        .insert("events".into());
    let before_state = format!("{:?}", *state.lock().unwrap());
    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "writing", "{d}");
    assert_eq!(d["timeline"]["error"], "adopt_failed", "{d}");
    let ev = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "adopt_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = ev["detail"].as_str().unwrap();
    for part in [
        "analytics.mart.events",
        "analytics.mart__r1.events",
        "rename or drop one of them",
        "deploy again",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    let log = c.log.all().split_off(before);
    assert!(
        !log.iter().any(|l| l.starts_with("sql:")),
        "the engine was changed: {log:?}"
    );
    assert_eq!(format!("{:?}", *state.lock().unwrap()), before_state);
    let wap = c.env_wap(env).await;
    assert_ne!(wap["adopted"], json!(true), "{wap}");
    assert!(
        wap.get("adopting").is_none_or(Value::is_null),
        "a marker was written despite the collision: {wap}"
    );

    // The person drops the re-created table and deploys again.
    state.lock().unwrap().base.remove("events");
    let again = c.next_release(env, 'c').await;
    c.drive_with(
        again,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(again).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert_eq!(views["mart.events"], json!("mart__r1"), "{views}");
}

/// S3-B on a marker resume, with safe publish switched off and on: a direct run re-creates a
/// table the marker already moved into its release schema. Both releases refuse, naming the two
/// tables, and the adoption moves nothing until the collision is resolved.
#[tokio::test]
async fn a_table_recreated_while_the_marker_existed_collides_off_and_on_and_a_later_deploy_succeeds(
) {
    let c = setup().await;
    let (env, _rel1, dep1) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    c.drive_with(
        dep1,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"events\""],
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(dep1).await["status"], "failed");
    assert_eq!(
        c.env_wap(env).await["adopting"]["tables"],
        json!([
            {"name": "events", "schema": "mart__r1"},
            {"name": "orders", "schema": "mart__r1"}
        ])
    );
    // Safe publish off and on keeps the marker.
    for enabled in [false, true] {
        let (s, e) = c
            .call(
                "PUT",
                &format!("/environments/{env}/wap"),
                json!({"enabled": enabled}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{e}");
    }
    // A direct dbt run while off re-creates the published table events.
    state.lock().unwrap().base.insert("events".into());
    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["timeline"]["error"], "adopt_failed", "{d}");
    let ev = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "adopt_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = ev["detail"].as_str().unwrap();
    for part in [
        "analytics.mart.events",
        "analytics.mart__r1.events",
        "rename or drop one of them",
        "deploy again",
    ] {
        assert!(detail.contains(part), "{part}: {detail}");
    }
    let log = c.log.all().split_off(before);
    assert!(
        !log.iter().any(|l| l.starts_with("sql:")),
        "the collision attempt changed the engine: {log:?}"
    );
    {
        let t = state.lock().unwrap();
        assert!(t.base.contains("orders"), "orders was moved: {t:?}");
        assert!(
            t.base.contains("events"),
            "the re-created table moved: {t:?}"
        );
    }
    // The person drops the re-created table; the next deployment finishes the adoption.
    state.lock().unwrap().base.remove("events");
    let again = c.next_release(env, 'c').await;
    c.drive_with(
        again,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(again).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert_eq!(views["mart.events"], json!("mart__r1"), "{views}");
    let t = state.lock().unwrap();
    assert!(t.base.is_empty(), "{t:?}");
    assert!(t.relations("mart__r1").contains("orders"), "{t:?}");
}

/// A new table a direct run created in the published schema while the marker existed is added to
/// the adoption list, moved and published by the next deployment.
#[tokio::test]
async fn a_new_table_created_while_the_marker_existed_is_added_to_the_adoption() {
    let c = setup().await;
    let (env, _rel1, dep1) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    c.drive_with(
        dep1,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"events\""],
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(dep1).await["status"], "failed");
    state.lock().unwrap().base.insert("late_model".into());
    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert_eq!(
        views["mart.late_model"],
        json!("mart__r1"),
        "the new table was not published from the adoption schema: {views}"
    );
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:ALTER TABLE")
                && l.contains("\"analytics\".\"mart\".\"late_model\"")
                && l.contains("RENAME TO \"analytics\".\"mart__r1\".\"late_model\"")
        }),
        "the new table was not moved into the adoption schema: {log:?}"
    );
    let t = state.lock().unwrap();
    assert!(!t.base.contains("late_model"), "{t:?}");
    assert!(t.relations("mart__r1").contains("late_model"), "{t:?}");
}

/// An environment the old code left half adopted (tables in `mart__r1`, no marker): the next
/// release derives every base table of the release schema and every base table still in the
/// published schema, moves the rest and finishes into `mart__r1`, without consulting a manifest.
#[tokio::test]
async fn an_old_half_adoption_moves_every_base_table_without_a_manifest() {
    let c = setup().await;
    let (env, _rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, _rel1).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["orders"])));
    {
        let mut t = state.lock().unwrap();
        let r1 = t.schemas.entry("mart__r1".into()).or_default();
        r1.insert("events".into());
        r1.insert("private_scratch".into());
    }
    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let log = c.log.all().split_off(before);
    assert!(
        !log.iter()
            .any(|l| l.contains("RENAME TO \"analytics\".\"mart__r1\".\"events\"")),
        "an already moved table was renamed again: {log:?}"
    );
    assert!(
        log.iter()
            .any(|l| { l.contains("RENAME TO \"analytics\".\"mart__r1\".\"orders\"") }),
        "the remaining table was not moved into mart__r1: {log:?}"
    );
    assert!(
        !log.iter()
            .any(|l| l.contains("RENAME") && l.contains("private_scratch")),
        "a table already in mart__r1 was renamed: {log:?}"
    );
    let views = c.views(env).await;
    for key in [
        "mart.events",
        "mart.orders",
        "mart.private_scratch",
        "mart.stg_orders",
    ] {
        assert!(views.get(key).is_some(), "{key} is missing: {views}");
    }
    assert_eq!(
        views["mart.private_scratch"],
        json!("mart__r1"),
        "the old leftover table must be published from its schema: {views}"
    );
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:CREATE VIEW ")
                && l.contains("\"analytics\".\"mart\".\"events\"")
                && l.contains("\"analytics\".\"mart__r1\".\"events\"")
        }),
        "the moved table's missing view was not restored first: {log:?}"
    );
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:INSERT INTO") && l.contains("\"analytics\".\"mart__r1\".\"events\"")
        }),
        "the history was not carried: {log:?}"
    );
    let t = state.lock().unwrap();
    assert!(t.base.is_empty(), "{t:?}");
    let r1 = t.relations("mart__r1");
    assert!(
        r1.contains("events") && r1.contains("orders") && r1.contains("private_scratch"),
        "{t:?}"
    );
}

/// S3-A: a published base table the earlier release's manifest did not name still belongs to the
/// derived list; the next release moves it instead of publishing a view over the table.
#[tokio::test]
async fn an_old_half_adoption_moves_published_tables_the_release_manifest_did_not_name() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    c.cache_manifest(rel1, &history_manifest()).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["stg_orders"])));
    state
        .lock()
        .unwrap()
        .schemas
        .entry("mart__r1".into())
        .or_default()
        .insert("events".into());
    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:ALTER TABLE")
                && l.contains("\"analytics\".\"mart\".\"stg_orders\"")
                && l.contains("RENAME TO \"analytics\".\"mart__r1\".\"stg_orders\"")
        }),
        "stg_orders was not moved out of the published schema: {log:?}"
    );
    let views = c.views(env).await;
    assert!(views.get("mart.events").is_some(), "{views}");
    assert!(
        views["mart.stg_orders"]
            .as_str()
            .is_some_and(|s| s.starts_with("mart__r2_")),
        "the release publishes stg_orders from its build: {views}"
    );
    let t = state.lock().unwrap();
    assert!(t.base.is_empty(), "{t:?}");
    assert!(
        t.relations("mart__r1").contains("stg_orders"),
        "the moved table is gone: {t:?}"
    );
}

/// S2-A: an old leftover table the earlier manifest never named keeps its view and its schema is
/// not collected while a published view still reads it.
#[tokio::test]
async fn an_old_half_adoption_publishes_every_moved_table_and_keeps_its_schema() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    c.cache_manifest(rel1, &history_manifest()).await;
    let state = Arc::new(Mutex::new(EngineTables::default()));
    {
        let mut t = state.lock().unwrap();
        let r1 = t.schemas.entry("mart__r1".into()).or_default();
        r1.insert("lookup_hand".into());
        r1.insert("orders".into());
    }
    let next = c.next_release(env, 'b').await;
    let before = c.log.all().len();
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let log = c.log.all().split_off(before);
    let views = c.views(env).await;
    assert_eq!(
        views["mart.lookup_hand"],
        json!("mart__r1"),
        "the old leftover table was left without a published name: {views}"
    );
    let t = state.lock().unwrap();
    assert!(
        t.has_base_table("mart__r1", "lookup_hand"),
        "lookup_hand was renamed or dropped: {t:?}"
    );
    assert!(
        !log.iter().any(|l| l == "drop:mart__r1"),
        "mart__r1 was dropped while lookup_hand is published from it: {log:?}"
    );
}

/// Three worker deaths: the last one gives up, restoring the published view best effort; a new
/// release then finishes the same adoption and carries the history.
#[tokio::test]
async fn three_worker_deaths_then_a_new_release_still_finishes_the_adoption() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    let dead = |n: usize| {
        let hung = Arc::new(tokio::sync::Notify::new());
        (
            Faults {
                state: Some(state.clone()),
                stop_after_statement: Some(n),
                hung: Some(hung.clone()),
                ..Faults::default()
            },
            hung,
        )
    };
    // 1 = CREATE SCHEMA, 2 = RENAME events: the worker dies before its view.
    let (f, hung) = dead(2);
    c.drive_dead(dep, &f, hung).await;
    assert_eq!(
        c.env_wap(env).await["adopting"]["tables"],
        json!([
            {"name": "events", "schema": "mart__r1"},
            {"name": "orders", "schema": "mart__r1"}
        ]),
    );
    assert!(
        !state.lock().unwrap().views.contains_key("events"),
        "the view was made before the kill"
    );
    // Two resumes die while restoring the view; the third gives up.
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (f, hung) = dead(1);
        tokio::select! {
            _ = c.due_with(&f) => panic!("the worker was not stopped"),
            _ = hung.notified() => {}
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.due_with(&Faults {
        state: Some(state.clone()),
        ..Faults::default()
    })
    .await;
    let gave_up = c.dep(dep).await;
    assert_eq!(gave_up["status"], "failed", "{gave_up}");
    assert_eq!(gave_up["failed_phase"], "writing", "{gave_up}");
    assert_eq!(gave_up["timeline"]["error"], "worker_lost", "{gave_up}");
    {
        let t = state.lock().unwrap();
        t.checked_views();
        assert!(
            t.views.contains_key("events"),
            "give_up did not restore the view: {t:?}"
        );
    }
    let lost_ev = gave_up["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "worker_lost")
        .unwrap_or_else(|| panic!("{gave_up}"));
    let detail = lost_ev["detail"].as_str().unwrap();
    assert!(
        detail.contains("Every published name is readable"),
        "{detail}"
    );
    let wap = c.env_wap(env).await;
    assert_eq!(
        wap["adopting"]["tables"],
        json!([
            {"name": "events", "schema": "mart__r1"},
            {"name": "orders", "schema": "mart__r1"}
        ]),
        "{wap}"
    );
    assert_ne!(wap["adopted"], json!(true), "{wap}");

    let next = c.next_release(env, 'b').await;
    c.drive_with(
        next,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(next).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert!(
        views.get("mart.events").is_some() && views.get("mart.orders").is_some(),
        "{views}"
    );
    state.lock().unwrap().checked_views();
    assert!(
        c.log.all().iter().any(|l| {
            l.starts_with("sql:INSERT INTO") && l.contains("\"analytics\".\"mart__r1\".\"events\"")
        }),
        "the history was not carried into the new release"
    );
}

/// Two names that cannot be restored do not stop the third, and every failed name is reported.
#[tokio::test]
async fn every_missing_view_is_restored_independently_and_every_error_is_reported() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["orders", "zeta"])));
    state
        .lock()
        .unwrap()
        .schemas
        .entry("mart__r1".into())
        .or_default()
        .extend(["alpha".into(), "orders".into(), "zeta".into()]);
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopting}', \
         '{\"schema\":\"mart__r1\",\"tables\":[\"alpha\",\"orders\",\"zeta\"]}'::jsonb) \
         WHERE id = $1",
    )
    .bind(env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.drive_with(
        dep,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "writing", "{d}");
    assert_eq!(d["timeline"]["error"], "adopt_failed", "{d}");
    let ev = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "adopt_failed")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = ev["detail"].as_str().unwrap();
    assert!(detail.contains("mart.orders"), "{detail}");
    assert!(detail.contains("mart.zeta"), "{detail}");
    assert!(!detail.contains("mart.alpha"), "{detail}");
    assert!(!detail.contains("still missing"), "{detail}");
    let t = state.lock().unwrap();
    assert!(t.views.contains_key("alpha"), "{t:?}");
    assert!(!t.views.contains_key("orders"), "{t:?}");
    assert!(!t.views.contains_key("zeta"), "{t:?}");
}

/// give_up restores what it can and the worker_lost event names what is still missing.
#[tokio::test]
async fn give_up_restores_what_it_can_and_names_what_is_still_missing() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["orders"])));
    {
        let mut t = state.lock().unwrap();
        let r1 = t.schemas.entry("mart__r1".into()).or_default();
        r1.insert("orders".into());
        r1.insert("zeta".into());
    }
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{adopting}', \
         '{\"schema\":\"mart__r1\",\"tables\":[\"orders\",\"zeta\"]}'::jsonb) \
         WHERE id = $1",
    )
    .bind(env)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE dbt.deployments SET phase = 'writing', \
         wap = wap || '{\"heartbeat\":\"old\",\"claim\":\"gone\",\"resumes\":2}', \
         updated_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    c.due_with(&Faults {
        state: Some(state.clone()),
        ..Faults::default()
    })
    .await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    assert_eq!(d["failed_phase"], "writing", "{d}");
    assert_eq!(d["timeline"]["error"], "worker_lost", "{d}");
    let ev = d["timeline"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "worker_lost")
        .unwrap_or_else(|| panic!("{d}"));
    let detail = ev["detail"].as_str().unwrap();
    // `orders` exists (re-created as a table), so it is not reported as missing.
    assert!(
        detail.contains("Every published name is readable."),
        "{detail}"
    );
    let t = state.lock().unwrap();
    assert!(t.views.contains_key("zeta"), "zeta was not restored: {t:?}");
}

/// A worker that lost the deployment wakes after its RENAME: its plain CREATE VIEW is refused by
/// the newer worker's view instead of overwriting it.
#[tokio::test]
async fn a_late_statement_of_an_old_worker_fails_instead_of_overwriting_the_new_view() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["orders"])));
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let old = Faults {
        state: Some(state.clone()),
        pause_at_statement: Some(2),
        statement_reached: Some(reached.clone()),
        statement_release: Some(release.clone()),
        ..Faults::default()
    };
    let worker_a = c.drive_with(dep, &old);
    let newer = async {
        tokio::time::timeout(Duration::from_secs(30), reached.notified())
            .await
            .expect("the old worker never reached the rename");
        sqlx::query("UPDATE dbt.deployments SET wap = wap - 'heartbeat' - 'claim' WHERE id = $1")
            .bind(dep)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
        c.drive_with(
            dep,
            &Faults {
                state: Some(state.clone()),
                ..Faults::default()
            },
        )
        .await;
        release.notify_one();
    };
    tokio::join!(worker_a, newer);
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "active", "{d}");
    let published = c.views(env).await;
    let schema = published["mart.orders"].as_str().unwrap();
    assert!(schema.starts_with("mart__r1_"), "{published}");
    let want = format!(
        "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"orders\" SECURITY DEFINER AS \
         SELECT * FROM \"analytics\".\"{schema}\".\"orders\""
    );
    let t = state.lock().unwrap();
    assert_eq!(
        t.views.get("orders").map(String::as_str),
        Some(want.as_str()),
        "the old worker overwrote the view: {:?}",
        t.views
    );
    t.checked_views();
    assert!(
        c.log
            .all()
            .iter()
            .any(|l| l.starts_with("refused:CREATE VIEW \"analytics\".\"mart\".\"orders\"")),
        "the late plain CREATE VIEW was not refused: {:?}",
        c.log.all()
    );
}

/// A view model that existed before the adoption is not a base table to rename: it stays where
/// it is, the build neither reads nor drops it, and the first publish replaces it with the
/// release's view.
#[tokio::test]
async fn a_preexisting_view_model_stays_until_the_first_publish_replaces_it() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["orders"])));
    let original = "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"a_view\" \
                    SECURITY DEFINER AS SELECT * FROM \"analytics\".\"mart\".\"orders\"";
    state
        .lock()
        .unwrap()
        .views
        .insert("a_view".into(), original.into());
    let reached = Arc::new(tokio::sync::Notify::new());
    let never = Arc::new(tokio::sync::Notify::new());
    let dead = Faults {
        state: Some(state.clone()),
        with_view_model: true,
        write_started: Some(reached.clone()),
        write_release: Some(never),
        ..Faults::default()
    };
    c.drive_dead(dep, &dead, reached).await;
    assert_eq!(c.env_wap(env).await["adopted"], json!(true));
    {
        let t = state.lock().unwrap();
        assert_eq!(
            t.views.get("a_view").map(String::as_str),
            Some(original),
            "the pre-existing view was read or replaced before publish: {t:?}"
        );
    }
    assert!(
        !c.log.all().iter().any(|l| {
            l.starts_with("sql:") && (l.contains("a_view") || l.starts_with("sql:DROP VIEW"))
        }),
        "the adoption or the build touched the view: {:?}",
        c.log.all()
    );
    sqlx::query("UPDATE dbt.deployments SET wap = wap - 'heartbeat' - 'claim' WHERE id = $1")
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let before = c.log.all().len();
    c.drive_with(
        dep,
        &Faults {
            state: Some(state.clone()),
            with_view_model: true,
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(dep).await;
    assert_eq!(done["status"], "active", "{done}");
    let published = c.views(env).await;
    let built = published["mart.a_view"].as_str().unwrap();
    assert!(built.starts_with("mart__r1_"), "{published}");
    let want = format!(
        "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"a_view\" SECURITY DEFINER AS \
         SELECT * FROM \"analytics\".\"{built}\".\"a_view\""
    );
    let t = state.lock().unwrap();
    assert_eq!(
        t.views.get("a_view").map(String::as_str),
        Some(want.as_str()),
        "{:?}",
        t.views
    );
    t.checked_views();
    let log = c.log.all().split_off(before);
    let publish = log
        .iter()
        .position(|l| l.starts_with("sql:CREATE OR REPLACE VIEW") && l.contains("\"a_view\""))
        .unwrap_or_else(|| panic!("a_view was never published: {log:?}"));
    let audit = log.iter().position(|l| l == "audit").unwrap();
    assert!(
        publish > audit,
        "the view was replaced before publish: {log:?}"
    );
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
}

/// Property: random base tables over the published schema and two release schemas, with random
/// published views. After a deployment either every old table's rows are reachable by a
/// published name, or the deployment failed naming a conflicting table and changed nothing; the
/// collector afterwards drops no schema holding a base table without a published name.
#[tokio::test]
async fn random_old_leftovers_either_become_reachable_or_fail_unchanged_and_survive_collection() {
    let pool = ["alpha", "beta", "gamma", "lookup_hand", "orders"];
    let mut successes = 0;
    let mut failures = 0;
    for seed in 0..26u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e3779b97f4a7c15) ^ 0xabcdef);
        let mut pub_set = std::collections::BTreeSet::new();
        let mut r1_set = std::collections::BTreeSet::new();
        let mut r2_set = std::collections::BTreeSet::new();
        for name in pool {
            if rng.chance(30) {
                pub_set.insert(name.to_string());
            }
            if rng.chance(30) {
                r1_set.insert(name.to_string());
            }
            if rng.chance(30) {
                r2_set.insert(name.to_string());
            }
        }
        let mut conflict: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for n in &r1_set {
            if pub_set.contains(n) || r2_set.contains(n) {
                conflict.insert(n.clone());
            }
        }
        for n in &r2_set {
            if pub_set.contains(n) {
                conflict.insert(n.clone());
            }
        }

        let c = setup().await;
        let (env, rel1, dep1) = c.deployment(false).await;
        c.old_half_adoption_rows(dep1, rel1).await;
        let rel2 = c.release_of('b').await;
        let (s, d2) = c.deploy_kind(env, rel2, "promote").await;
        assert_eq!(s, StatusCode::CREATED, "{d2}");
        let dep2: Uuid = d2["id"].as_str().unwrap().parse().unwrap();
        c.old_half_adoption_rows(dep2, rel2).await;
        let env_id: Uuid = env;
        for (rel, schema) in [(&rel1, "mart__r1"), (&rel2, "mart__r2")] {
            sqlx::query(
                "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name) \
                 VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            )
            .bind(*rel)
            .bind(env_id)
            .bind(schema)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
        }

        let state = Arc::new(Mutex::new(EngineTables::default()));
        let initial: Vec<(String, String)> = {
            let mut t = state.lock().unwrap();
            t.base = pub_set.clone();
            if !r1_set.is_empty() {
                t.schemas.insert("mart__r1".into(), r1_set.clone());
            }
            if !r2_set.is_empty() {
                t.schemas.insert("mart__r2".into(), r2_set.clone());
            }
            let release_entries: Vec<(String, String)> = r1_set
                .iter()
                .map(|n| ("mart__r1".to_string(), n.clone()))
                .chain(r2_set.iter().map(|n| ("mart__r2".to_string(), n.clone())))
                .collect();
            for (schema, name) in &release_entries {
                if !pub_set.contains(name) && rng.chance(45) {
                    t.views.insert(
                        name.clone(),
                        format!(
                            "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"{name}\" SECURITY DEFINER AS \
                             SELECT * FROM \"analytics\".\"{schema}\".\"{name}\""
                        ),
                    );
                }
            }
            for i in 0..(rng.next() % 3) {
                if release_entries.is_empty() {
                    break;
                }
                let (schema, source) =
                    &release_entries[(rng.next() as usize) % release_entries.len()];
                let name = format!("extra_{i}");
                if pub_set.contains(&name) || t.views.contains_key(&name) {
                    continue;
                }
                t.views.insert(
                    name.clone(),
                    format!(
                        "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"{name}\" SECURITY DEFINER AS \
                         SELECT * FROM \"analytics\".\"{schema}\".\"{source}\""
                    ),
                );
            }
            let entries = pub_set
                .iter()
                .map(|n| ("mart".to_string(), n.clone()))
                .chain(release_entries)
                .collect::<Vec<_>>();
            entries
        };
        let before_state = format!("{:?}", *state.lock().unwrap());
        let next = c.next_release(env, 'c').await;
        let before = c.log.all().len();
        c.drive_with(
            next,
            &Faults {
                state: Some(state.clone()),
                models: Some(vec!["fresh_model".into()]),
                ..Faults::default()
            },
        )
        .await;
        let d = c.dep(next).await;
        if conflict.is_empty() {
            assert_eq!(d["status"], "active", "seed {seed}: {d}");
            successes += 1;
            let t = state.lock().unwrap();
            t.checked_views();
            assert!(t.base.is_empty(), "seed {seed}: {t:?}");
            for (_, name) in &initial {
                let current: Vec<String> = t
                    .schemas
                    .iter()
                    .filter(|(_, set)| set.contains(name))
                    .map(|(schema, _)| schema.clone())
                    .collect();
                assert_eq!(current.len(), 1, "seed {seed} {name}: {t:?}");
                let want = format!("\"analytics\".\"{}\".\"{name}\"", current[0]);
                let view = t
                    .views
                    .get(name)
                    .unwrap_or_else(|| panic!("seed {seed} {name} has no published view: {t:?}"));
                assert!(
                    view.contains(&want),
                    "seed {seed} {name} is not reachable from {}: {view}",
                    current[0]
                );
            }
        } else {
            assert_eq!(d["status"], "failed", "seed {seed}: {d}");
            assert_eq!(d["failed_phase"], "writing", "seed {seed}: {d}");
            assert_eq!(d["timeline"]["error"], "adopt_failed", "seed {seed}: {d}");
            let ev = d["timeline"]["phases"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|e| e["kind"] == "adopt_failed")
                .unwrap_or_else(|| panic!("seed {seed}: {d}"));
            let detail = ev["detail"].as_str().unwrap();
            assert!(
                conflict.iter().any(|n| detail.contains(n)),
                "seed {seed}: {conflict:?}: {detail}"
            );
            let log = c.log.all().split_off(before);
            assert!(
                !log.iter().any(|l| l.starts_with("sql:")),
                "seed {seed}: the failed deployment changed the engine: {log:?}"
            );
            assert_eq!(
                format!("{:?}", *state.lock().unwrap()),
                before_state,
                "seed {seed}"
            );
            let wap = c.env_wap(env).await;
            assert_ne!(wap["adopted"], json!(true), "seed {seed}: {wap}");
            assert!(
                wap.get("adopting").is_none_or(Value::is_null),
                "seed {seed}: a marker was written: {wap}"
            );
            failures += 1;
        }
        // The collector afterwards never drops a schema holding a base table without a published
        // name (a view or a table).
        let out = c
            .collect_for(
                env,
                &Faults {
                    state: Some(state.clone()),
                    ..Faults::default()
                },
            )
            .await;
        let mut dropped: Vec<String> = c
            .log
            .all()
            .iter()
            .filter_map(|l| l.strip_prefix("drop:").map(str::to_string))
            .collect();
        dropped.extend(out.dropped);
        dropped.sort();
        dropped.dedup();
        {
            let t = state.lock().unwrap();
            let published: std::collections::BTreeSet<String> =
                t.base.iter().chain(t.views.keys()).cloned().collect();
            for schema in dropped {
                if schema == "mart" {
                    continue;
                }
                for table in t.relations(&schema) {
                    assert!(
                        published.contains(&table),
                        "seed {seed}: collector dropped the only copy {schema}.{table}"
                    );
                }
            }
        }
    }
    assert!(successes > 0, "no successful random deployment");
    assert!(failures > 0, "no refused random deployment");
}

/// QA lookup_hand case on a resume: the first deployment left a marker with lookup_hand and
/// orders in mart__r1; the next release finishes it, publishes lookup_hand from mart__r1 and
/// keeps the schema.
#[tokio::test]
async fn a_resumed_old_adoption_publishes_lookup_hand_and_keeps_its_schema() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    let state = Arc::new(Mutex::new(EngineTables::default()));
    {
        let mut t = state.lock().unwrap();
        let r1 = t.schemas.entry("mart__r1".into()).or_default();
        r1.insert("lookup_hand".into());
        r1.insert("orders".into());
    }
    let second = c.next_release(env, 'b').await;
    c.drive_with(
        second,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"lookup_hand\""],
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(second).await["status"], "failed");
    assert_eq!(
        c.env_wap(env).await["adopting"]["tables"],
        json!([
            {"name": "lookup_hand", "schema": "mart__r1"},
            {"name": "orders", "schema": "mart__r1"}
        ])
    );
    let third = c.next_release(env, 'c').await;
    let before = c.log.all().len();
    c.drive_with(
        third,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(third).await;
    assert_eq!(done["status"], "active", "{done}");
    let views = c.views(env).await;
    assert_eq!(views["mart.lookup_hand"], json!("mart__r1"), "{views}");
    let log = c.log.all().split_off(before);
    assert!(
        !log.iter().any(|l| l == "drop:mart__r1"),
        "mart__r1 was dropped while lookup_hand is published from it: {log:?}"
    );
    let t = state.lock().unwrap();
    assert!(
        t.has_base_table("mart__r1", "lookup_hand"),
        "lookup_hand was renamed or dropped: {t:?}"
    );
}

/// S3-A on a resume: a staged orders table in the published schema and events already in
/// mart__r1 are in the marker; the next release moves stg_orders and publishes events.
#[tokio::test]
async fn a_resumed_old_adoption_moves_published_tables_the_release_manifest_did_not_name() {
    let c = setup().await;
    let (env, rel1, dep1) = c.deployment(false).await;
    c.old_half_adoption_rows(dep1, rel1).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["stg_orders"])));
    state
        .lock()
        .unwrap()
        .schemas
        .entry("mart__r1".into())
        .or_default()
        .insert("events".into());
    let second = c.next_release(env, 'b').await;
    c.drive_with(
        second,
        &Faults {
            state: Some(state.clone()),
            fail_view: vec!["\"mart\".\"events\""],
            ..Faults::default()
        },
    )
    .await;
    assert_eq!(c.dep(second).await["status"], "failed");
    assert_eq!(
        c.env_wap(env).await["adopting"]["tables"],
        json!([
            {"name": "events", "schema": "mart__r1"},
            {"name": "stg_orders", "schema": "mart__r1"}
        ])
    );
    let third = c.next_release(env, 'c').await;
    let before = c.log.all().len();
    c.drive_with(
        third,
        &Faults {
            state: Some(state.clone()),
            ..Faults::default()
        },
    )
    .await;
    let done = c.dep(third).await;
    assert_eq!(done["status"], "active", "{done}");
    let log = c.log.all().split_off(before);
    assert!(
        log.iter().any(|l| {
            l.starts_with("sql:ALTER TABLE")
                && l.contains("\"analytics\".\"mart\".\"stg_orders\"")
                && l.contains("RENAME TO \"analytics\".\"mart__r1\".\"stg_orders\"")
        }),
        "stg_orders was not moved out of the published schema: {log:?}"
    );
    let views = c.views(env).await;
    assert_eq!(views["mart.events"], json!("mart__r1"), "{views}");
    assert!(
        views["mart.stg_orders"]
            .as_str()
            .is_some_and(|s| s.starts_with("mart__r3_")),
        "the release publishes stg_orders from its build: {views}"
    );
    let t = state.lock().unwrap();
    assert!(t.base.is_empty(), "{t:?}");
    assert!(t.relations("mart__r1").contains("stg_orders"), "{t:?}");
}

/// The production engine (`AdaptiveEngineSql`, over HTTP) against the real Trino that listens on
/// `127.0.0.1:$EGRET_TEST_TRINO_PORT` with an Iceberg catalog named `iceberg`.
async fn live_engine(fx: &Fixture) -> (Uuid, Arc<dyn WapSql>, WapTarget) {
    let port = std::env::var("EGRET_TEST_TRINO_PORT")
        .expect("EGRET_TEST_TRINO_PORT")
        .parse()
        .expect("a port number");
    let database = engine(fx, fx.ws.0, "trino", Some("ranger"), port).await;
    sqlx::query("UPDATE query.databases SET options = '{\"http_scheme\":\"http\"}' WHERE id = $1")
        .bind(database)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let sql = egret_dbt::AdaptiveEngineSql::new(
        egret_dbt::EngineDirectory::new(fx.db.clone()),
        Arc::new(common::FakeTokens),
    );
    let target = WapTarget {
        workspace: fx.ws.0,
        database,
        catalog: "iceberg".into(),
        run_as: "egret".into(),
    };
    (database, Arc::new(sql), target)
}

struct LiveGuard;

#[async_trait::async_trait]
impl CiSchemaGuard for LiveGuard {
    async fn protect(&self, _: &CiSchemaRequest) -> Result<(), String> {
        Ok(())
    }
    async fn release(&self, _: &CiSchemaRequest) -> Result<bool, String> {
        Ok(true)
    }
}

struct FailAfterRename<'a> {
    inner: &'a dyn WapSql,
    crashed: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl WapSql for FailAfterRename<'_> {
    async fn dialect(&self, t: &WapTarget) -> Result<egret_dbt::data_diff::Dialect, String> {
        self.inner.dialect(t).await
    }
    async fn execute_within(
        &self,
        t: &WapTarget,
        sql: &str,
        limit: Duration,
    ) -> Result<(), String> {
        self.inner.execute_within(t, sql, limit).await
    }
    async fn execute(&self, t: &WapTarget, sql: &str) -> Result<(), String> {
        if sql.starts_with("ALTER TABLE") {
            self.inner.execute(t, sql).await?;
            if !self.crashed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Err("the worker died after the rename".into());
            }
            return Ok(());
        }
        self.inner.execute(t, sql).await
    }
    async fn query(
        &self,
        t: &WapTarget,
        sql: &str,
        max_rows: usize,
    ) -> Result<egret_dbt::Selected, String> {
        self.inner.query(t, sql, max_rows).await
    }
    async fn tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        self.inner.tables_in(t, schema).await
    }
    async fn base_tables_in(&self, t: &WapTarget, schema: &str) -> Result<Vec<String>, String> {
        self.inner.base_tables_in(t, schema).await
    }
    async fn drop_wap_schema(&self, t: &WapTarget, schema: &str) -> Result<(), String> {
        self.inner.drop_wap_schema(t, schema).await
    }
}

struct LiveBuilder {
    sql: Arc<dyn WapSql>,
    models: Vec<String>,
    /// Models the manifest calls incremental: their history is carried into the build.
    incremental: Vec<String>,
}

#[async_trait::async_trait]
impl WapBuilder for LiveBuilder {
    async fn schemas(&self, j: &DeployJob) -> Result<Vec<String>, String> {
        Ok(vec![j.schema.clone()])
    }
    async fn write(&self, j: &DeployJob, before: &dyn BeforeBuild) -> Result<BuildOut, String> {
        let schema = j.release_schema(&j.schema);
        let nodes: serde_json::Map<String, Value> = self
            .incremental
            .iter()
            .map(|name| {
                (
                    format!("model.s.{name}"),
                    json!({"resource_type": "model", "name": name, "alias": name,
                        "schema": schema, "config": {"materialized": "incremental"}}),
                )
            })
            .collect();
        before
            .run(
                json!({ "nodes": nodes }).to_string().as_bytes(),
                None,
                Duration::from_secs(60),
            )
            .await?;
        let target = WapTarget {
            workspace: j.workspace,
            database: j.database,
            catalog: j.catalog.clone(),
            run_as: j.run_as.clone(),
        };
        self.sql
            .execute(
                &target,
                &format!("CREATE SCHEMA IF NOT EXISTS \"iceberg\".\"{schema}\""),
            )
            .await?;
        for name in &self.models {
            // An incremental model's table is already there, carried over with its rows.
            self.sql
                .execute(
                    &target,
                    &format!(
                        "CREATE TABLE IF NOT EXISTS \"iceberg\".\"{schema}\".\"{name}\" \
                         (id bigint, note varchar)"
                    ),
                )
                .await?;
            self.sql
                .execute(
                    &target,
                    &format!("INSERT INTO \"iceberg\".\"{schema}\".\"{name}\" VALUES (7, 'fresh')"),
                )
                .await?;
        }
        Ok(BuildOut {
            run_id: None,
            rebuilt: self.models.len() as i32,
            reused: 0,
            models: self
                .models
                .iter()
                .map(|name| WapModel {
                    schema: j.schema.clone(),
                    name: name.clone(),
                })
                .collect(),
        })
    }
    async fn audit(&self, _: &DeployJob) -> Result<AuditOut, String> {
        Ok(AuditOut {
            tests: vec![AuditTest {
                name: "not_null_fresh_id".into(),
                status: "pass".into(),
                model: Some("fresh_orders".into()),
            }],
        })
    }
}

/// Live (env-gated by EGRET_TEST_TRINO_PORT): a real Trino adoption whose worker dies after
/// the first rename leaves the marker; the next release through the deployment machine resumes
/// it, publishes the view and stays readable.
#[tokio::test]
#[ignore = "live: needs EGRET_TEST_TRINO_PORT (real Trino + Iceberg)"]
async fn a_failed_adoption_resumes_on_the_next_release_on_a_real_trino() {
    let fx = Fixture::new().await;
    let (eng, trino, t) = live_engine(&fx).await;
    for schema in [
        "wap_live_next",
        "wap_live_next__r1",
        "wap_live_next__r1_1",
        "wap_live_next__r2",
        "wap_live_next__r2_1",
    ] {
        let _ = trino
            .execute(
                &t,
                &format!("DROP SCHEMA IF EXISTS iceberg.{schema} CASCADE"),
            )
            .await;
    }
    trino
        .execute(&t, "CREATE SCHEMA iceberg.wap_live_next")
        .await
        .unwrap();
    trino
        .execute(
            &t,
            "CREATE TABLE iceberg.wap_live_next.orders (id bigint, note varchar)",
        )
        .await
        .unwrap();
    trino
        .execute(
            &t,
            "INSERT INTO iceberg.wap_live_next.orders VALUES (1, 'a'), (2, 'b')",
        )
        .await
        .unwrap();

    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let body = json!({
        "name": "Live",
        "repo_url": "https://git.example.test:1/acme/live.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config) VALUES ('iceberg','iceberg','{}'::jsonb) \
         ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM dbt.projects p JOIN query.databases d \
           ON d.id = p.engine_database_id WHERE p.id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(project)
    .bind(cat)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let base = format!("/projects/{project}");
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("{base}/environments"),
            Some(&admin),
            true,
            &json!({"name": "live", "deployment_type": "staging",
                    "target_catalog": "iceberg", "target_schema": "wap_live_next"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, b) = fx
        .send_json(
            "PUT",
            &format!("{base}/environments/{env}/wap"),
            Some(&admin),
            true,
            &json!({"enabled": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let release_sha = |c: char| c.to_string().repeat(40);

    let (s, r1) = fx
        .send_json(
            "POST",
            &format!("{base}/releases"),
            Some(&admin),
            true,
            &json!({"sha": release_sha('a')}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r1}");
    let r1: Uuid = r1["id"].as_str().unwrap().parse().unwrap();
    let (s, d1) = fx
        .send_json(
            "POST",
            &format!("{base}/environments/{env}/deployments"),
            Some(&admin),
            true,
            &json!({"release_id": r1, "kind": "promote", "confirm_adopt": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d1}");
    let d1: Uuid = d1["id"].as_str().unwrap().parse().unwrap();
    let guard = LiveGuard;
    let builder = LiveBuilder {
        sql: trino.clone(),
        models: vec!["fresh_orders".into()],
        incremental: vec![],
    };
    let crashed = FailAfterRename {
        inner: trino.as_ref(),
        crashed: std::sync::atomic::AtomicBool::new(false),
    };
    let deps = DeployDeps {
        pool: &fx.db.pool,
        sql: &crashed,
        guard: &guard,
        builder: &builder,
        audit: None,
        retry: Retry {
            attempts: 2,
            wait: Duration::from_millis(50),
        },
        beat: Duration::from_secs(5),
    };
    drive(&deps, d1).await.unwrap();
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM dbt.deployments WHERE id = $1")
            .bind(d1)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(status, "failed", "{error:?}");
    assert_eq!(error.as_deref(), Some("adopt_failed"));
    let marker: Value =
        sqlx::query_scalar("SELECT wap->'adopting' FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        marker,
        json!({"tables": [{"name": "orders", "schema": "wap_live_next__r1"}]})
    );

    let (s, r2) = fx
        .send_json(
            "POST",
            &format!("{base}/releases"),
            Some(&admin),
            true,
            &json!({"sha": release_sha('b')}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r2}");
    let r2: Uuid = r2["id"].as_str().unwrap().parse().unwrap();
    let (s, d2) = fx
        .send_json(
            "POST",
            &format!("{base}/environments/{env}/deployments"),
            Some(&admin),
            true,
            &json!({"release_id": r2, "kind": "promote", "confirm_adopt": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d2}");
    let d2: Uuid = d2["id"].as_str().unwrap().parse().unwrap();
    let deps = DeployDeps {
        pool: &fx.db.pool,
        sql: trino.as_ref(),
        guard: &guard,
        builder: &builder,
        audit: None,
        retry: Retry {
            attempts: 2,
            wait: Duration::from_millis(50),
        },
        beat: Duration::from_secs(5),
    };
    drive(&deps, d2).await.unwrap();
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM dbt.deployments WHERE id = $1")
            .bind(d2)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(status, "active", "{error:?}");
    let views: Value =
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        views["wap_live_next.orders"],
        json!("wap_live_next__r1"),
        "{views}"
    );
    let rows = trino
        .query(
            &t,
            "SELECT id FROM iceberg.wap_live_next.orders ORDER BY id",
            10,
        )
        .await
        .unwrap();
    let ids: Vec<i64> = rows
        .rows
        .iter()
        .filter_map(|r| r.first().and_then(|v| v.as_i64()))
        .collect();
    assert_eq!(ids, [1, 2]);

    for schema in [
        "wap_live_next",
        "wap_live_next__r1",
        "wap_live_next__r1_1",
        "wap_live_next__r2",
        "wap_live_next__r2_1",
    ] {
        let _ = trino
            .execute(
                &t,
                &format!("DROP SCHEMA IF EXISTS iceberg.{schema} CASCADE"),
            )
            .await;
    }
}

// ---- Safe publish adoption: tables that vanish, names, shared schemas. ----

fn fake(state: &Arc<Mutex<EngineTables>>) -> Faults {
    Faults {
        state: Some(state.clone()),
        ..Faults::default()
    }
}

/// A first publish that moved `events` but could not make its view; `orders` is recorded and
/// not moved yet.
async fn half_adopted() -> (Ctx, Uuid, Arc<Mutex<EngineTables>>) {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    let mut f = fake(&state);
    f.fail_view = vec!["events"];
    c.drive_with(dep, &f).await;
    assert_eq!(c.dep(dep).await["status"], "failed");
    assert!(state.lock().unwrap().base.contains("orders"));
    (c, env, state)
}

fn marker_names(wap: &Value) -> Vec<String> {
    wap["adopting"]["tables"]
        .as_array()
        .map(|t| {
            t.iter()
                .map(|t| t["name"].as_str().unwrap().into())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_recorded_table_that_was_dropped_leaves_the_adoption() {
    let (c, env, state) = half_adopted().await;
    state.lock().unwrap().base.remove("orders");
    let next = c.next_release(env, 'b').await;
    c.drive_with(next, &fake(&state)).await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "active", "{d}");
    let timeline = d["timeline"].to_string();
    assert!(timeline.contains("adoption_table_gone"), "{timeline}");
    assert!(timeline.contains("analytics.mart.orders"), "{timeline}");
}

#[tokio::test]
async fn a_recorded_table_that_was_renamed_is_adopted_under_its_new_name() {
    let (c, env, state) = half_adopted().await;
    {
        let mut t = state.lock().unwrap();
        t.base.remove("orders");
        t.base.insert("orders_kept".into());
    }
    let next = c.next_release(env, 'b').await;
    c.drive_with(next, &fake(&state)).await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "active", "{d}");
    let t = state.lock().unwrap();
    assert!(t.views.contains_key("orders_kept"), "{t:?}");
    assert!(!t.base.contains("orders_kept"), "{t:?}");
}

#[tokio::test]
async fn a_listing_that_fails_removes_nothing_from_the_adoption() {
    for (release, unlisted) in [('b', "mart"), ('c', "mart__r1")] {
        let (c, env, state) = half_adopted().await;
        state.lock().unwrap().base.remove("orders");
        let next = c.next_release(env, release).await;
        let mut f = fake(&state);
        f.unlisted = Some(unlisted);
        c.drive_with(next, &f).await;
        let d = c.dep(next).await;
        assert_eq!(d["status"], "failed", "{unlisted}: {d}");
        let wap = c.env_wap(env).await;
        assert_eq!(
            marker_names(&wap),
            ["events", "orders"],
            "{unlisted}: {wap}"
        );
    }
}

#[tokio::test]
async fn a_name_publish_cannot_take_is_refused_before_anything_is_saved_or_moved() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["order-items", "orders"])));
    c.drive_with(dep, &fake(&state)).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    let timeline = d["timeline"].to_string();
    assert!(
        timeline.contains("rename the table analytics.mart.order-items"),
        "{timeline}"
    );
    assert_eq!(c.env_wap(env).await["adopting"], Value::Null);
    {
        let mut t = state.lock().unwrap();
        assert_eq!(t.base.len(), 2, "{t:?}");
        assert!(t.views.is_empty(), "{t:?}");
        t.base.remove("order-items");
        t.base.insert("order_items".into());
    }
    let next = c.next_release(env, 'b').await;
    c.drive_with(next, &fake(&state)).await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "active", "{d}");
}

#[tokio::test]
async fn an_adoption_that_already_recorded_such_a_name_finishes_after_the_rename() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    sqlx::query("UPDATE dbt.environments SET wap = wap || $2 WHERE id = $1")
        .bind(env)
        .bind(json!({"adopting": {"tables": [{"name": "order-items", "schema": "mart__r1"}]}}))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let state = Arc::new(Mutex::new(EngineTables::both(&["order_items"])));
    c.drive_with(dep, &fake(&state)).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "active", "{d}");
}

#[tokio::test]
async fn a_collision_does_not_report_a_table_that_exists_as_missing() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(false).await;
    let (state, _h) = crash_after_rename_of(&c, dep, "orders").await;
    state.lock().unwrap().base.insert("orders".into());
    tokio::time::sleep(Duration::from_millis(200)).await;
    c.due_with(&fake(&state)).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    let timeline = d["timeline"].to_string();
    assert!(!timeline.contains("still missing"), "{timeline}");
}

#[tokio::test]
async fn a_published_name_is_not_missing_when_its_release_schema_cannot_be_listed() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    sqlx::query("UPDATE dbt.environments SET wap = wap || $2 WHERE id = $1")
        .bind(env)
        .bind(json!({"adopting": {"tables": [{"name": "orders", "schema": "mart__r1"}]}}))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let mut t = EngineTables::default();
    t.views.insert("orders".into(), "theirs".into());
    let state = Arc::new(Mutex::new(t));
    let mut f = fake(&state);
    f.unlisted = Some("mart__r1");
    c.drive_with(dep, &f).await;
    let d = c.dep(dep).await;
    assert_eq!(d["status"], "failed", "{d}");
    let timeline = d["timeline"].to_string();
    assert!(!timeline.contains("still missing"), "{timeline}");
}

#[tokio::test]
async fn restoring_a_published_name_never_replaces_an_existing_view() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    sqlx::query("UPDATE dbt.environments SET wap = wap || $2 WHERE id = $1")
        .bind(env)
        .bind(json!({"adopting": {"tables": [{"name": "orders", "schema": "mart__r1"}]}}))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let theirs = "CREATE OR REPLACE VIEW \"analytics\".\"mart\".\"orders\" SECURITY DEFINER AS \
                  SELECT * FROM \"analytics\".\"mart__r7\".\"orders\""
        .to_string();
    let mut t = EngineTables::default();
    t.views.insert("orders".into(), theirs.clone());
    for schema in ["mart__r1", "mart__r7"] {
        t.schemas
            .entry(schema.into())
            .or_default()
            .insert("orders".into());
    }
    let state = Arc::new(Mutex::new(t));
    let mut f = fake(&state);
    f.red = true;
    c.drive_with(dep, &f).await;
    assert_eq!(c.dep(dep).await["status"], "failed");
    assert_eq!(state.lock().unwrap().views["orders"], theirs);
}

#[tokio::test]
async fn a_release_schema_of_another_environment_is_not_adopted() {
    let c = setup().await;
    let (env_b, rel1, dep_b) = c.deployment(false).await;
    let state = Arc::new(Mutex::new(EngineTables::both(&["events", "orders"])));
    c.drive_with(dep_b, &fake(&state)).await;
    assert_eq!(c.dep(dep_b).await["status"], "active");
    let n = c.next_release(env_b, 'b').await;
    c.drive_with(n, &fake(&state)).await;
    let (s, e) = c
        .call(
            "POST",
            "/environments",
            json!({"name": "qa2", "deployment_type": "staging",
                "target_catalog": "analytics", "target_schema": "mart"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env_a: Uuid = e["id"].as_str().unwrap().parse().unwrap();
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{env_a}/wap"),
            json!({"enabled": true}),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, d) = c.deploy_kind(env_a, rel1, "promote").await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    c.old_half_adoption_rows(d["id"].as_str().unwrap().parse().unwrap(), rel1)
        .await;
    let before = state.lock().unwrap().views.clone();
    let next = c.next_release(env_a, 'c').await;
    let mut f = fake(&state);
    f.red = true;
    c.drive_with(next, &f).await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "failed", "{d}");
    let timeline = d["timeline"].to_string();
    assert!(
        timeline.contains("another environment publishes to the same schema analytics.mart"),
        "{timeline}"
    );
    assert_eq!(state.lock().unwrap().views, before);
}

#[tokio::test]
async fn a_release_schema_this_environment_never_wrote_is_not_adopted() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(false).await;
    // Stopped before it wrote anything.
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'failed', phase = NULL, \
         failed_phase = 'granting', error = 'grant_failed', finished_at = now() WHERE id = $1",
    )
    .bind(dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let mut t = EngineTables::both(&["orders"]);
    t.schemas
        .entry("mart__r1".into())
        .or_default()
        .insert("ghost".into());
    let state = Arc::new(Mutex::new(t));
    let next = c.next_release(env, 'b').await;
    c.drive_with(next, &fake(&state)).await;
    let d = c.dep(next).await;
    assert_eq!(d["status"], "active", "{d}");
    assert!(!state.lock().unwrap().views.contains_key("ghost"));
}

#[tokio::test]
async fn the_collector_compares_each_release_schema_with_its_own_published_schema() {
    let c = setup().await;
    let (env, _rel, dep) = c.deployment(true).await;
    c.run(dep, None, false, false, &[]).await;
    let old = c.release_of('c').await;
    let mut t = EngineTables::both(&["x_in_mart"]);
    for (schema, table) in [
        ("mart_staging", "x"),
        ("mart_staging__r9", "x"),
        ("mart_staging__r8", "only_copy"),
        ("mart__r9", "x_in_mart"),
        ("mart__r9", "x_in_mart__dbt_tmp"),
        ("mart__r9", "x_in_mart__dbt_backup"),
    ] {
        t.schemas
            .entry(schema.into())
            .or_default()
            .insert(table.into());
    }
    let state = Arc::new(Mutex::new(t));
    for s in ["mart_staging__r9", "mart_staging__r8", "mart__r9"] {
        sqlx::query(
            "INSERT INTO dbt.release_schema_refs \
             (release_id, environment_id, schema_name, published_view_count) VALUES ($1,$2,$3,0)",
        )
        .bind(old)
        .bind(env)
        .bind(s)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    let out = c.collect_for(env, &fake(&state)).await;
    let mut dropped = out.dropped.clone();
    dropped.sort();
    assert_eq!(dropped, ["mart__r9", "mart_staging__r9"], "{out:?}");
}

/// Live: a first publish over a table, an incremental model's table, a view, a materialized view
/// and a hyphenated name, whose worker dies after the first rename.
#[tokio::test]
#[ignore = "live: needs EGRET_TEST_TRINO_PORT (real Trino + Iceberg)"]
async fn a_mixed_schema_is_adopted_on_a_real_trino() {
    let fx = Fixture::new().await;
    let (eng, trino, t) = live_engine(&fx).await;
    let run = |sql: &'static str| {
        let (trino, t) = (trino.clone(), &t);
        async move {
            trino
                .execute(t, sql)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"))
        }
    };
    let ids = |sql: &'static str| {
        let (trino, t) = (trino.clone(), &t);
        async move {
            let rows = trino
                .query(t, sql, 100)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
            rows.rows
                .iter()
                .filter_map(|r| r.first().and_then(Value::as_i64))
                .collect::<Vec<_>>()
        }
    };
    run("CREATE SCHEMA iceberg.wap_mix").await;
    for sql in [
        "CREATE TABLE iceberg.wap_mix.events AS SELECT * FROM (VALUES (BIGINT '1', VARCHAR 'a')) t(id, note)",
        "CREATE TABLE iceberg.wap_mix.orders AS SELECT * FROM (VALUES (BIGINT '2', VARCHAR 'b')) t(id, note)",
        "CREATE TABLE iceberg.wap_mix.\"order-items\" AS SELECT * FROM (VALUES (BIGINT '3', VARCHAR 'c')) t(id, note)",
        "CREATE VIEW iceberg.wap_mix.a_view AS SELECT id FROM iceberg.wap_mix.orders",
        "CREATE MATERIALIZED VIEW iceberg.wap_mix.a_mv AS SELECT id FROM iceberg.wap_mix.orders",
        "REFRESH MATERIALIZED VIEW iceberg.wap_mix.a_mv",
    ] {
        run(sql).await;
    }
    println!(
        "information_schema lists: {:?}",
        trino
            .query(
                &t,
                "SELECT table_name, table_type FROM iceberg.information_schema.tables \
                 WHERE table_schema = 'wap_mix' ORDER BY 1",
                100,
            )
            .await
            .unwrap()
            .rows
    );

    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let body = json!({"name": "Mix", "repo_url": "https://git.example.test:1/acme/mix.git",
        "engine_database_id": eng, "dev_catalog": "dbt_dev"});
    let (s, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let base = format!("/projects/{}", p["id"].as_str().unwrap());
    let post = |path: String, body: Value| {
        let (fx, admin) = (&fx, &admin);
        async move {
            let (s, v) = fx
                .send_json("POST", &path, Some(admin), true, &body.to_string())
                .await;
            assert_eq!(s, StatusCode::CREATED, "{path}: {v}");
            v["id"].as_str().unwrap().parse::<Uuid>().unwrap()
        }
    };
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config) VALUES ('iceberg', 'iceberg', \
         '{}'::jsonb) ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM query.databases d WHERE d.id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(eng)
    .bind(cat)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let env = post(
        format!("{base}/environments"),
        json!({"name": "qa", "deployment_type": "staging", "target_catalog": "iceberg",
            "target_schema": "wap_mix"}),
    )
    .await;
    let (s, _) = fx
        .send_json(
            "PUT",
            &format!("{base}/environments/{env}/wap"),
            Some(&admin),
            true,
            r#"{"enabled": true}"#,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let guard = LiveGuard;
    let builder = LiveBuilder {
        sql: trino.clone(),
        models: vec!["fresh_orders".into(), "events".into()],
        incremental: vec!["events".into()],
    };
    let crashed = FailAfterRename {
        inner: trino.as_ref(),
        crashed: std::sync::atomic::AtomicBool::new(false),
    };
    let deploy = |sha: char, sql: &'static str| {
        let (post, base, fx, trino, guard, builder, crashed) =
            (&post, &base, &fx, &trino, &guard, &builder, &crashed);
        async move {
            let release = post(
                format!("{base}/releases"),
                json!({"sha": sha.to_string().repeat(40)}),
            )
            .await;
            let dep = post(
                format!("{base}/environments/{env}/deployments"),
                json!({"release_id": release, "kind": "promote", "confirm_adopt": true}),
            )
            .await;
            let engine: &dyn WapSql = if sql == "crashing" {
                crashed
            } else {
                trino.as_ref()
            };
            let deps = DeployDeps {
                pool: &fx.db.pool,
                sql: engine,
                guard,
                builder,
                audit: None,
                retry: Retry {
                    attempts: 2,
                    wait: Duration::from_millis(50),
                },
                beat: Duration::from_secs(5),
            };
            drive(&deps, dep).await.unwrap();
            let row: (String, Option<String>) =
                sqlx::query_as("SELECT status, error FROM dbt.deployments WHERE id = $1")
                    .bind(dep)
                    .fetch_one(&fx.db.pool)
                    .await
                    .unwrap();
            row
        }
    };
    let marker = || async {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT wap->'adopting' FROM dbt.environments WHERE id = $1",
        )
        .bind(env)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap()
    };

    // The hyphenated name: refused, nothing saved, nothing moved.
    let (status, error) = deploy('a', "plain").await;
    assert_eq!(
        (status.as_str(), error.as_deref()),
        ("failed", Some("adopt_failed"))
    );
    assert_eq!(marker().await, None);
    run("ALTER TABLE iceberg.wap_mix.\"order-items\" RENAME TO iceberg.wap_mix.order_items").await;

    // Dies after the first rename.
    let (status, error) = deploy('b', "crashing").await;
    assert_eq!(
        (status.as_str(), error.as_deref()),
        ("failed", Some("adopt_failed"))
    );
    println!("marker after the crash: {:?}", marker().await);

    let (status, error) = deploy('c', "plain").await;
    assert_eq!(status, "active", "{error:?}");
    assert_eq!(
        ids("SELECT id FROM iceberg.wap_mix.orders ORDER BY id").await,
        [2]
    );
    assert_eq!(ids("SELECT id FROM iceberg.wap_mix.order_items").await, [3]);
    assert_eq!(
        ids("SELECT id FROM iceberg.wap_mix.events ORDER BY id").await,
        [1, 7]
    );
    assert_eq!(ids("SELECT id FROM iceberg.wap_mix.a_view").await, [2]);
    assert_eq!(ids("SELECT id FROM iceberg.wap_mix.a_mv").await, [2]);
    assert_eq!(
        ids("SELECT count(*) FROM system.metadata.materialized_views \
             WHERE catalog_name = 'iceberg' AND schema_name = 'wap_mix' AND name = 'a_mv'")
        .await,
        [1]
    );
    assert!(trino
        .base_tables_in(&t, "wap_mix")
        .await
        .unwrap()
        .is_empty());
}

/// Live (env-gated by EGRET_TEST_TRINO_PORT): the production engine drops a release schema
/// without CASCADE. The Trino needs an access rule that leaves a table named `hidden_t` out of
/// every listing (OPA: deny `FilterTables` for it).
#[tokio::test]
#[ignore = "live: needs EGRET_TEST_TRINO_PORT (real Trino + Iceberg + a rule hiding hidden_t)"]
async fn a_release_schema_with_a_hidden_table_is_kept_on_a_real_trino() {
    let fx = Fixture::new().await;
    let (_, trino, t) = live_engine(&fx).await;
    let s = "iceberg.wap_drop__r1";
    for sql in [
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.orders AS SELECT 1 id"),
        format!("CREATE TABLE {s}.hidden_t AS SELECT 1 id"),
        format!("CREATE VIEW {s}.v AS SELECT id FROM {s}.orders"),
        format!("CREATE MATERIALIZED VIEW {s}.mv AS SELECT id FROM {s}.orders"),
    ] {
        trino.execute(&t, &sql).await.unwrap();
    }
    let e = trino.drop_wap_schema(&t, "wap_drop__r1").await.unwrap_err();
    assert!(e.contains("non-empty"), "{e}");
    assert!(trino
        .tables_in(&t, "wap_drop__r1")
        .await
        .unwrap()
        .is_empty());
    let count = format!("SELECT count(*) FROM {s}.hidden_t");
    assert_eq!(trino.query(&t, &count, 1).await.unwrap().rows.len(), 1);
    // Cleanup, which also shows the schema goes once nothing is left.
    trino
        .execute(&t, &format!("DROP TABLE {s}.hidden_t"))
        .await
        .unwrap();
    trino.drop_wap_schema(&t, "wap_drop__r1").await.unwrap();
    let gone = "SELECT schema_name FROM iceberg.information_schema.schemata \
                WHERE schema_name = 'wap_drop__r1'";
    assert!(trino.query(&t, gone, 1).await.unwrap().rows.is_empty());
}

// ---- the pod of a dead worker's build ----------------------------------------------------------

impl Ctx {
    /// What `PodWapBuilder` records before it creates its pod.
    async fn record_pod(&self, dep: Uuid, pod: &str) {
        sqlx::query("UPDATE dbt.deployments SET wap = wap || jsonb_build_object('pod', $2::text) WHERE id = $1")
            .bind(dep)
            .bind(pod)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
    }

    async fn recorded_pod(&self, dep: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT wap->>'pod' FROM dbt.deployments WHERE id = $1")
            .bind(dep)
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }

    fn pod_stops(&self) -> Vec<String> {
        let mut log = self.log.all();
        log.retain(|l| l.starts_with("stop_pod:"));
        log
    }
}

/// A worker that died in the middle of its build, with its pod still running.
async fn dead_in_the_build() -> (Ctx, Uuid) {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    let hung = Arc::new(tokio::sync::Notify::new());
    let faults = Faults {
        hang: Some("write"),
        hung: Some(hung.clone()),
        ..Faults::default()
    };
    c.drive_dead(dep, &faults, hung).await;
    c.record_pod(dep, "pod-dead").await;
    (c, dep)
}

#[tokio::test]
async fn the_worker_that_takes_a_deployment_over_stops_the_dead_ones_pod_first() {
    let (c, dep) = dead_in_the_build().await;
    // The lease still runs: nobody may touch the pod.
    c.due(Duration::from_secs(1800)).await;
    assert_eq!(c.pod_stops(), Vec::<String>::new());
    assert_eq!(c.recorded_pod(dep).await.as_deref(), Some("pod-dead"));

    tokio::time::sleep(Duration::from_millis(80)).await;
    let before = c.log.all().len();
    c.due(Duration::from_millis(50)).await;
    let after = c.log.all().split_off(before);
    assert_eq!(c.pod_stops(), ["stop_pod:pod-dead"]);
    let stopped = after.iter().position(|l| l == "stop_pod:pod-dead");
    let written = after.iter().position(|l| l.starts_with("write:"));
    assert!(written.is_some() && stopped < written, "{after:?}");
    assert_eq!(c.recorded_pod(dep).await, None);
    assert_eq!(c.dep(dep).await["status"], "active");
}

#[tokio::test]
async fn a_deployment_that_is_given_up_stops_its_pod_too() {
    let (c, dep) = dead_in_the_build().await;
    sqlx::query("UPDATE dbt.deployments SET wap = wap || '{\"resumes\":2}' WHERE id = $1")
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    c.due(Duration::from_millis(50)).await;
    assert_eq!(c.dep(dep).await["status"], "failed");
    assert_eq!(c.pod_stops(), ["stop_pod:pod-dead"]);
}

#[tokio::test]
async fn a_slow_worker_that_is_alive_keeps_its_pod() {
    let c = setup().await;
    let (_env, _rel, dep) = c.deployment(true).await;
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let faults = Faults {
        write_started: Some(started.clone()),
        write_release: Some(release.clone()),
        ..Faults::default()
    };
    let second = async {
        started.notified().await;
        c.record_pod(dep, "pod-slow").await;
        // Longer than the lease: only the heartbeat keeps the deployment.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        c.due(Duration::from_millis(1500)).await;
        assert_eq!(c.pod_stops(), Vec::<String>::new());
        assert_eq!(c.recorded_pod(dep).await.as_deref(), Some("pod-slow"));
        release.notify_one();
    };
    tokio::join!(c.drive_with(dep, &faults), second);
    assert_eq!(c.dep(dep).await["status"], "active");
    assert_eq!(c.pod_stops(), Vec::<String>::new());
}
