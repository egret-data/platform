//! R1.5 G16: run context variables in step params, `partition_var`, and an environment's
//! `secret_env` (injected into the run, never read back).

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use egret_dbt::{JobExecutor, LogLine, RunPlanRow, Started, StepEnd};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

const SECRET: &str = "s3cr3t-warehouse-pw-91";

/// Records what the runner hands a pod: the commands, and the secrets of the plan. A step
/// prints the first secret, as a careless dbt macro would.
#[derive(Default)]
struct Exec {
    commands: Mutex<Vec<String>>,
    seen: Mutex<Vec<(String, String)>>,
    echo: Mutex<Option<String>>,
}

#[async_trait::async_trait]
impl JobExecutor for Exec {
    async fn start(&self, run: &RunPlanRow, _git_ref: &str) -> Result<Started, String> {
        *self.seen.lock().unwrap() = run
            .secret_values
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        *self.echo.lock().unwrap() = run.secret_values.values().next().cloned();
        Ok(Started {
            pod_ref: format!("pod-{}", run.id),
            git_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        })
    }
    async fn run_step(
        &self,
        _pod: &str,
        _i: usize,
        command: &str,
        _engine: &Value,
        _timeout: Duration,
        logs: mpsc::UnboundedSender<LogLine>,
    ) -> StepEnd {
        self.commands.lock().unwrap().push(command.to_string());
        if let Some(s) = self.echo.lock().unwrap().clone() {
            let _ = logs.send(("info".into(), format!("connecting with password {s}")));
        }
        StepEnd::Success
    }
    async fn artifact(&self, _pod: &str, _name: &str) -> Option<Vec<u8>> {
        None
    }
    async fn abandon(&self, _run: &RunPlanRow) {}
    async fn cancel(&self, _pod: &str) {}
    async fn stop(&self, _pod: &str) {}
    async fn pods(&self) -> Vec<String> {
        Vec::new()
    }
}

const CTX: &str = "name: ctx\ninputs:\n  - name: region\n    type: string\n    default: eu\npartition:\n  kind: daily\n  timezone: Asia/Ho_Chi_Minh\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:{{ params.region }}\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: ADMIN_EMAIL\n      message: day {{ ds }} from {{ data_interval_start }} to {{ data_interval_end }}\n";
const CTX2: &str = "name: ctx2\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:daily\n  - id: n\n    type: wait_asset\n    after: [a]\n    params:\n      asset: raw.{{ partition }}\n      timeout_s: 60\n";
const PLAIN: &str = "name: plain\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\nsteps:\n  - id: a\n    type: dbt.build\n";
const RENAMED: &str = "name: renamed\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\n  partition_var: run_day\nsteps:\n  - id: a\n    type: dbt.build\n";
const NOPART: &str = "name: nopart\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:{{ ds }}\n";
const UNKNOWN: &str = "name: unknown\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:{{ nope }}\n";
const SYNTAX: &str = "name: syntax\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:{{ nope\n";
const BAD_PARAM: &str = "name: badparam\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:{{ params.zone }}\n";
const BAD_PVAR: &str = "name: badpvar\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2026-01-01\n  partition_var: Bad-Name\nsteps:\n  - id: a\n    type: dbt.build\n";
const NOVAL: &str = "name: noval\ninputs:\n  - name: region\n    type: string\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: tag:{{ params.region }}\n";
const SEL: &str = "name: sel\ninputs:\n  - name: sel\n    type: string\n    default: tag:a\nsteps:\n  - id: a\n    type: dbt.build\n    params:\n      select: \"{{ params.sel }}\"\n";
const HTTP_SECRET: &str = "name: httpsecret\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: POST\n      url: https://hooks.example.test/x\n      headers:\n        Authorization: \"Bearer {{ secret('api_token') }}\"\n      body: \"{{ secret('api_token') }}\"\n      timeout_s: 30\n";
const MSG: &str = "name: msg\ninputs:\n  - name: msg\n    type: string\n    default: hi\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: ADMIN_EMAIL\n      message: \"{{ params.msg }}\"\n";
const MSG2: &str = "name: msg2\ninputs:\n  - name: a\n    type: string\n    default: x\n  - name: b\n    type: string\n    default: y\nsteps:\n  - id: a\n    type: dbt.build\n  - id: n\n    type: notify\n    after: [a]\n    params:\n      channel: email\n      to: ADMIN_EMAIL\n      message: \"x={{ params.a }}{{ params.b }}\"\n";
const URL_HOST: &str = "name: urlhost\ninputs:\n  - name: h\n    type: string\n    default: hooks.example.test\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: \"https://{{ params.h }}/x\"\n      timeout_s: 30\n";
const URL_PATH: &str = "name: urlpath\ninputs:\n  - name: p\n    type: string\n    default: a1\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: \"https://other.example.test/v/{{ params.p }}?q={{ params.p }}\"\n      timeout_s: 30\n";
const URL_SECRET: &str = "name: urlsecret\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: GET\n      url: \"https://hooks.example.test/{{ secret('api_token') }}\"\n      timeout_s: 30\n";
const URL_HDR: &str = "name: urlhdr\ninputs:\n  - name: region\n    type: string\n    default: eu\nsteps:\n  - id: h\n    type: http.request\n    params:\n      method: POST\n      url: https://other.example.test/x\n      headers:\n        X-Region: \"{{ params.region }}\"\n        Authorization: \"Bearer {{ secret('api_token') }}\"\n      body: \"{{ params.region }}\"\n      timeout_s: 30\n";
const OUTPUTS: &str = "name: outputs\nsteps:\n  - id: a\n    type: dbt.build\n  - id: b\n    type: dbt.build\n    after: [a]\n    params:\n      select: tag:{{ outputs.a.tag }}\n";

struct W {
    fx: Fixture,
    admin: User,
    exec: Arc<Exec>,
    project: Uuid,
    env: Uuid,
}

async fn world() -> W {
    let exec = Arc::new(Exec::default());
    let fx = Fixture::with_executor(exec.clone()).await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    // The fake pipeline map is process-global and keyed by sha: one sha per test, or parallel
    // tests overwrite each other's files.
    let sha = format!(
        "{}{}",
        Uuid::new_v4().simple(),
        &Uuid::new_v4().simple().to_string()[..8]
    );
    let ctx_yaml = CTX.replace("ADMIN_EMAIL", &admin.email);
    set_pipelines(
        &sha,
        &[
            ("ctx.yml", &ctx_yaml),
            ("ctx2.yml", CTX2),
            ("plain.yml", PLAIN),
            ("renamed.yml", RENAMED),
            ("nopart.yml", NOPART),
            ("noval.yml", NOVAL),
            ("outputs.yml", OUTPUTS),
            ("sel.yml", SEL),
            ("urlhost.yml", URL_HOST),
            ("urlpath.yml", URL_PATH),
            ("urlsecret.yml", URL_SECRET),
            ("msg.yml", &MSG.replace("ADMIN_EMAIL", &admin.email)),
            ("msg2.yml", &MSG2.replace("ADMIN_EMAIL", &admin.email)),
        ],
    );
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{project}/releases"),
            Some(&admin),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let release: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let w = W {
        fx,
        admin,
        exec,
        project,
        env: Uuid::nil(),
    };
    let _ = ();
    let env = w.env_with("staging", json!({})).await;
    sqlx::query("UPDATE dbt.environments SET release_id = $1 WHERE id = $2")
        .bind(release)
        .bind(env)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    W { env, ..w }
}

impl W {
    async fn env_with(&self, name: &str, extra: Value) -> Uuid {
        let mut body = json!({"name": name, "deployment_type": "staging",
                              "target_catalog": "analytics", "target_schema": name});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.project),
                Some(&self.admin),
                true,
                &body.to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().parse().unwrap()
    }

    async fn run(&self, name: &str, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!(
                    "/projects/{}/environments/{}/pipelines/{name}/runs",
                    self.project, self.env
                ),
                Some(&self.admin),
                true,
                &body.to_string(),
            )
            .await
    }

    async fn until_done(&self, run: &str) -> String {
        for _ in 0..100 {
            let s: String = sqlx::query_scalar("SELECT status FROM dbt.job_runs WHERE id = $1")
                .bind(run.parse::<Uuid>().unwrap())
                .fetch_one(&self.fx.db.pool)
                .await
                .unwrap();
            if !matches!(s.as_str(), "queued" | "running") {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("run {run} never ended");
    }

    async fn secret(&self, name: &str, value: &str) {
        self.fx
            .secrets
            .create(Some(self.fx.ws.0), name, None, value)
            .await
            .unwrap();
    }
}

fn last_command(w: &W) -> String {
    w.exec
        .commands
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap_or_default()
}

#[tokio::test]
async fn params_and_partition_variables_are_rendered_when_the_run_is_planned() {
    let w = world().await;
    let (s, b) = w.run("ctx", json!({"partition": "2026-03-05"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    assert_eq!(w.until_done(b["id"].as_str().unwrap()).await, "success");
    let c = last_command(&w);
    assert!(c.contains("--select tag:eu"), "{c}");
    let (msg,): (Option<Value>,) =
        sqlx::query_as("SELECT params FROM dbt.job_run_steps WHERE run_id = $1 AND step_id = 'n'")
            .bind(b["id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(
        msg.unwrap()["message"],
        "day 2026-03-05 from 2026-03-05T00:00:00+07:00 to 2026-03-06T00:00:00+07:00"
    );

    let (s, b) = w
        .run(
            "ctx",
            json!({"partition": "2026-03-06", "vars": {"region": "us"}}),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    w.until_done(b["id"].as_str().unwrap()).await;
    assert!(
        last_command(&w).contains("--select tag:us"),
        "{}",
        last_command(&w)
    );
}

#[tokio::test]
async fn wait_asset_params_render_too() {
    let w = world().await;
    let (s, b) = w.run("ctx2", json!({"partition": "2026-03-05"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let (asset,): (Option<String>,) =
        sqlx::query_as("SELECT command FROM dbt.job_run_steps WHERE run_id = $1 AND step_id = 'n'")
            .bind(b["id"].as_str().unwrap().parse::<Uuid>().unwrap())
            .fetch_one(&w.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(asset.as_deref(), Some("wait_asset raw.2026-03-05"));
}

#[tokio::test]
async fn partition_var_defaults_to_egret_partition_and_can_be_renamed() {
    let w = world().await;
    let (s, b) = w.run("plain", json!({"partition": "2026-03-05"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    w.until_done(b["id"].as_str().unwrap()).await;
    assert!(
        last_command(&w).contains("egret_partition"),
        "{}",
        last_command(&w)
    );
    assert!(last_command(&w).contains("2026-03-05"));

    let (s, b) = w.run("renamed", json!({"partition": "2026-03-05"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    w.until_done(b["id"].as_str().unwrap()).await;
    let c = last_command(&w);
    assert!(
        c.contains("run_day") && !c.contains("egret_partition"),
        "{c}"
    );
}

#[tokio::test]
async fn a_bad_template_is_param_invalid_with_its_path_at_validate() {
    let w = world().await;
    let base = format!("/projects/{}/pipelines/validate", w.project);
    for (yaml, path) in [
        (UNKNOWN, "steps[0].params.select"),
        (SYNTAX, "steps[0].params.select"),
        (NOPART, "steps[0].params.select"),
        (BAD_PARAM, "steps[0].params.select"),
        (BAD_PVAR, "partition.partition_var"),
    ] {
        let (s, v) =
            w.fx.send_json(
                "POST",
                &base,
                Some(&w.admin),
                true,
                &json!({"yaml": yaml}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["valid"], false, "{v}");
        let e = &v["errors"][0];
        assert_eq!(
            (e["code"].as_str(), e["path"].as_str()),
            (Some("param_invalid"), Some(path)),
            "{v}"
        );
    }
    for ok in [
        &CTX.replace("ADMIN_EMAIL", &w.admin.email),
        CTX2,
        PLAIN,
        RENAMED,
        OUTPUTS,
    ] {
        let (_, v) =
            w.fx.send_json(
                "POST",
                &base,
                Some(&w.admin),
                true,
                &json!({"yaml": ok}).to_string(),
            )
            .await;
        assert_eq!(v["valid"], true, "{v}");
    }
}

#[tokio::test]
async fn a_param_without_a_value_is_param_invalid_when_the_run_is_planned() {
    let w = world().await;
    let (s, b) = w.run("noval", json!({})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "param_invalid", "{b}");
    assert!(b.to_string().contains("params.select"), "{b}");
}

#[tokio::test]
async fn outputs_are_a_seam_validated_but_not_available_to_a_run() {
    let w = world().await;
    let (s, b) = w.run("outputs", json!({})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "param_invalid", "{b}");
}

#[tokio::test]
async fn secret_env_reaches_the_run_and_never_the_api_logs_or_audit() {
    let w = world().await;
    w.secret("wh-pw", SECRET).await;
    let _ = w.fx.drain_audit().await;
    let env = w
        .env_with("secure", json!({"secret_env": {"WAREHOUSE_PW": "wh-pw"}}))
        .await;
    // Every way to read the environment back names the secret, never its value.
    let (s, got) =
        w.fx.send_json(
            "GET",
            &format!("/projects/{}/environments/{env}", w.project),
            Some(&w.admin),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{got}");
    assert_eq!(got["secret_env"], json!({"WAREHOUSE_PW": "wh-pw"}));
    let (_, list) =
        w.fx.send_json(
            "GET",
            &format!("/projects/{}/environments", w.project),
            Some(&w.admin),
            true,
            "",
        )
        .await;
    assert!(!list.to_string().contains(SECRET));
    let audit = format!("{:?}", w.fx.drain_audit().await);
    assert!(
        audit.contains("WAREHOUSE_PW") && !audit.contains(SECRET),
        "{audit}"
    );

    // A run of that environment gets the value, and its log does not show it.
    sqlx::query("UPDATE dbt.environments SET release_id = (SELECT release_id FROM dbt.environments WHERE id = $1) WHERE id = $2")
        .bind(w.env)
        .bind(env)
        .execute(&w.fx.db.pool)
        .await
        .unwrap();
    let w2 = W { env, ..w };
    let (s, b) = w2.run("plain", json!({"partition": "2026-03-05"})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    let run: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(w2.until_done(&run.to_string()).await, "success");
    assert_eq!(
        *w2.exec.seen.lock().unwrap(),
        vec![("WAREHOUSE_PW".to_string(), SECRET.to_string())]
    );
    let logs: Vec<String> =
        sqlx::query_scalar("SELECT message FROM dbt.job_run_step_logs WHERE run_id = $1")
            .bind(run)
            .fetch_all(&w2.fx.db.pool)
            .await
            .unwrap();
    assert!(logs.iter().any(|l| l.contains("password ***")), "{logs:?}");
    assert!(logs.iter().all(|l| !l.contains(SECRET)), "{logs:?}");
    for rest in [
        format!("/projects/{}/runs/{run}", w2.project),
        format!("/projects/{}/runs/{run}/logs", w2.project),
    ] {
        let (_, body) = w2
            .fx
            .send_json("GET", &rest, Some(&w2.admin), true, "")
            .await;
        assert!(!body.to_string().contains(SECRET), "{rest}: {body}");
    }
}

#[tokio::test]
async fn secret_env_is_checked_when_it_is_written() {
    let w = world().await;
    let post = |body: Value| {
        let w = &w;
        async move {
            let mut b = json!({"name": "x1", "deployment_type": "staging",
                               "target_catalog": "a", "target_schema": "x"});
            b.as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            w.fx.send_json(
                "POST",
                &format!("/projects/{}/environments", w.project),
                Some(&w.admin),
                true,
                &b.to_string(),
            )
            .await
        }
    };
    let (s, b) = post(json!({"secret_env": {"PW": "does-not-exist"}})).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("secret_not_found")),
        "{b}"
    );
    for bad in [
        json!({"lower": "x"}),
        json!({"DBT_ENV_SECRET_PW": "x"}),
        json!({"PW": ""}),
    ] {
        let (s, b) = post(json!({"secret_env": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    }
    // A secret of another workspace is not found by name.
    let weak = w.fx.member("dbt_env_manager_and_run_as").await;
    w.secret("wh-pw", SECRET).await;
    let (s, b) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", w.project),
            Some(&weak),
            true,
            &json!({"name": "x2", "deployment_type": "staging", "target_catalog": "a",
                    "target_schema": "x", "secret_env": {"PW": "wh-pw"}})
            .to_string(),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("secret_bind_forbidden")),
        "{b}"
    );
    assert!(!b.to_string().contains(SECRET));
}

#[tokio::test]
async fn a_rendered_selector_cannot_smuggle_a_flag() {
    let w = world().await;
    for bad in [
        "x --full-refresh",
        "x\t--full-refresh",
        "--full-refresh",
        "a\nb",
        "x;y",
    ] {
        let (s, b) = w.run("sel", json!({"vars": {"sel": bad}})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}: {b}");
        assert_eq!(b["code"], "param_invalid", "{b}");
    }
    assert!(w.exec.commands.lock().unwrap().is_empty());
    let (s, b) = w.run("sel", json!({"vars": {"sel": "tag:b"}})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    w.until_done(b["id"].as_str().unwrap()).await;
    assert!(last_command(&w).contains("--select tag:b"));
    assert!(!last_command(&w).contains("--full-refresh"));
}

#[tokio::test]
async fn an_environment_with_bound_secrets_is_changed_only_with_the_bind_right() {
    let w = world().await;
    w.secret("wh-pw", SECRET).await;
    let secure = w
        .env_with("secure2", json!({"secret_env": {"WAREHOUSE_PW": "wh-pw"}}))
        .await;
    let plain = w.env_with("plain2", json!({})).await;
    let weak = w.fx.member("dbt_env_manager_and_run_as").await;
    async fn patch(w: &W, user: &User, env: Uuid, body: Value) -> (StatusCode, Value) {
        w.fx.send_json(
            "PATCH",
            &format!("/projects/{}/environments/{env}", w.project),
            Some(user),
            true,
            &body.to_string(),
        )
        .await
    }
    // Not only `secret_env`: a git_ref or env_vars edit would run new code with the secrets.
    for body in [json!({"git_ref": "evil"}), json!({"env_vars": {"A": "b"}})] {
        let (s, b) = patch(&w, &weak, secure, body).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("secret_bind_forbidden")),
            "{b}"
        );
    }
    // A job of that environment is the same.
    let job_mgr = w.fx.member(&common::only_role("dbt:job:manage")).await;
    let (s, b) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/jobs", w.project),
            Some(&job_mgr),
            true,
            &json!({"name": "j1", "environment_id": secure, "steps": ["build"]}).to_string(),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("secret_bind_forbidden")),
        "{b}"
    );
    // Without secrets, or with the right, the edit goes through.
    let (s, b) = patch(&w, &weak, plain, json!({"git_ref": "main"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = patch(&w, &w.admin, secure, json!({"git_ref": "main"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_secret_call_in_a_file_validates_and_an_input_never_opens_into_one() {
    let w = world().await;
    let (s, v) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/pipelines/validate", w.project),
            Some(&w.admin),
            true,
            &json!({"yaml": HTTP_SECRET}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        !v.to_string().contains("param_invalid"),
        "a secret call is not an unknown variable: {v}"
    );
    // The call is only in the file's text: a request value that spells one is refused when the
    // run is planned, so nothing downstream can open it.
    let (s, b) = w
        .run("msg", json!({"vars": {"msg": "{{ secret('api_token') }}"}}))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "param_invalid", "{b}");
    let (s, b) = w.run("msg", json!({"vars": {"msg": "plain"}})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
    // Two inputs side by side cannot join into a call either, nor can a lone brace.
    let (s, b) = w
        .run(
            "msg2",
            json!({"vars": {"a": "{", "b": "{ secret('api_token') }}"}}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "param_invalid", "{b}");
    let (s, b) = w.run("msg2", json!({"vars": {"a": "{", "b": "ok"}})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert_eq!(b["code"], "param_invalid", "{b}");
    let (s, b) = w.run("msg2", json!({"vars": {"a": "p", "b": "q"}})).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{b}");
}

/// The scheme, host and port of an `http.request` url are written in the file; a template is for
/// the path and the query.
#[tokio::test]
async fn an_http_url_origin_is_written_and_only_the_path_and_query_are_templates() {
    let w = world().await;
    let base = format!("/projects/{}/pipelines/validate", w.project);
    let check = |yaml: &'static str| {
        let (w, base) = (&w, &base);
        async move {
            let (s, v) =
                w.fx.send_json(
                    "POST",
                    base,
                    Some(&w.admin),
                    true,
                    &json!({"yaml": yaml}).to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v
        }
    };
    // A host from a param is refused at validate, with its own code and the path of the url.
    let v = check(URL_HOST).await;
    assert_eq!(v["valid"], false, "{v}");
    let e = &v["errors"][0];
    assert_eq!(
        (e["code"].as_str(), e["path"].as_str()),
        (
            Some("http_url_origin_templated"),
            Some("steps[0].params.url")
        ),
        "{v}"
    );
    // A secret in the url is refused, a template in the path and the query is not.
    let v = check(URL_SECRET).await;
    assert_eq!(v["valid"], false, "{v}");
    let v = check(URL_PATH).await;
    assert!(
        !v.to_string().contains("http_url_origin_templated")
            && !v.to_string().contains("param_invalid"),
        "{v}"
    );
}

/// Only a text param of the step is rendered when the run is planned; a variable inside `headers`
/// would be sent as text, so validate refuses it, and `secret()` there stays valid.
#[tokio::test]
async fn a_variable_in_a_header_is_refused_and_a_secret_call_there_is_not() {
    let w = world().await;
    let (s, v) =
        w.fx.send_json(
            "POST",
            &format!("/projects/{}/pipelines/validate", w.project),
            Some(&w.admin),
            true,
            &json!({"yaml": URL_HDR}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["valid"], false, "{v}");
    let errs: Vec<(&str, &str)> = v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["code"].as_str().unwrap(), e["path"].as_str().unwrap()))
        .collect();
    assert_eq!(
        errs,
        [(
            "template_not_rendered_here",
            "steps[0].params.headers.X-Region"
        )],
        "{v}"
    );
}
