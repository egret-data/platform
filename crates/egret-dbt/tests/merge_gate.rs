//! P4.3-B: merge gate, merge and override, files/diff, policy, floor and classification.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
    admin: User,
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
    Ctx {
        fx,
        pid,
        repo,
        admin,
    }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> i64 {
        let (s, cr) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": "t"}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{cr}");
        cr["number"].as_i64().unwrap()
    }
    fn url(&self, n: i64, tail: &str) -> String {
        format!("/projects/{}/change-requests/{n}{tail}", self.pid)
    }
    async fn head(&self, n: i64) -> String {
        let (_, d) = self
            .fx
            .send("GET", &self.url(n, ""), Some(&self.admin), false)
            .await;
        d["head_sha"].as_str().unwrap().to_string()
    }
    async fn review(&self, who: &User, n: i64, verdict: &str, head: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &self.url(n, "/reviews"),
                Some(who),
                true,
                &json!({"verdict": verdict, "head_sha": head, "body": "because"}).to_string(),
            )
            .await
    }
    async fn events(&self, kind: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM dbt.change_request_events WHERE project_id = $1 AND kind = '{kind}'"
        )))
        .bind(Uuid::parse_str(&self.pid).unwrap())
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap()
    }
}

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

impl Ctx {
    fn gate_url(&self, n: i64) -> String {
        self.url(n, "/gate")
    }
    async fn gate(&self, n: i64) -> Value {
        let (s, g) = self
            .fx
            .send("GET", &self.gate_url(n), Some(&self.admin), false)
            .await;
        assert_eq!(s, StatusCode::OK, "{g}");
        g
    }
    fn req(g: &Value, id: &str) -> String {
        g["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("no requirement {id} in {g}"))["status"]
            .as_str()
            .unwrap()
            .to_string()
    }
    /// A finished CI run for the head with every built-in check passed.
    async fn ci_passed(&self, n: i64) {
        let pid = Uuid::parse_str(&self.pid).unwrap();
        let head = self.head(n).await;
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name) \
             SELECT project_id, id, head_sha, 'push', 'passed', 'ci_x' \
               FROM dbt.change_requests WHERE project_id = $1 AND number = $2 AND head_sha = $3 \
             RETURNING id",
        )
        .bind(pid)
        .bind(n as i32)
        .bind(&head)
        .fetch_one(&self.fx.db.pool)
        .await
        .unwrap();
        for name in ["parse", "lint", "slim-build", "tests"] {
            sqlx::query(
                "INSERT INTO dbt.ci_checks (run_id, name, status) VALUES ($1, $2, 'passed')",
            )
            .bind(run)
            .bind(name)
            .execute(&self.fx.db.pool)
            .await
            .unwrap();
        }
    }
    async fn merge(&self, who: &User, n: i64, head: &str, extra: Value) -> (StatusCode, Value) {
        let mut b = json!({"head_sha": head});
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                b[k] = v.clone();
            }
        }
        self.fx
            .send_json(
                "POST",
                &self.url(n, "/merge"),
                Some(who),
                true,
                &b.to_string(),
            )
            .await
    }
    async fn cr_status(&self, n: i64) -> String {
        let (_, d) = self
            .fx
            .send("GET", &self.url(n, ""), Some(&self.admin), false)
            .await;
        d["status"].as_str().unwrap().to_string()
    }
    /// An approved, CI-green change request opened by `author`.
    async fn ready(&self, author: &User, branch: &str) -> (i64, String) {
        let n = self.open(author, branch).await;
        let head = self.head(n).await;
        self.ci_passed(n).await;
        // No manifest yet, so the class is `unknown`, which the gate treats as model-extending:
        // two approvals.
        for _ in 0..2 {
            let rv = self.fx.member("ws_editor").await;
            let (s, r) = self.review(&rv, n, "approve", &head).await;
            assert_eq!(s, StatusCode::OK, "{r}");
        }
        (n, head)
    }
}

#[tokio::test]
async fn gate_lists_unmet_first_and_turns_green_with_ci_and_a_review() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let g = c.gate(n).await;
    assert_eq!(g["can_merge"], false);
    assert_eq!(Ctx::req(&g, "approvals"), "unmet");
    assert_eq!(Ctx::req(&g, "checks:parse"), "unmet", "no CI run yet");
    // A run that is still building makes the checks pending, not unmet.
    sqlx::query(
        "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name) \
         SELECT project_id, id, head_sha, 'push', 'running', 'ci_x' FROM dbt.change_requests \
          WHERE project_id = $1 AND number = $2",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .bind(n as i32)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let g = c.gate(n).await;
    assert_eq!(Ctx::req(&g, "checks:parse"), "pending", "{g}");
    assert_eq!(Ctx::req(&g, "open"), "met");
    // Unmet and blocked first, met last.
    let order: Vec<&str> = g["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    let first_met = order.iter().position(|s| *s == "met").unwrap();
    assert!(order[first_met..]
        .iter()
        .all(|s| *s == "met" || *s == "skipped"));
    assert!(g["next_step"].is_object());

    let (n2, head) = c.ready(&au, "feat-b").await;
    let g = c.gate(n2).await;
    assert_eq!(g["can_merge"], true, "{g}");
    assert_eq!(g["head_sha"], head);
    assert_eq!(Ctx::req(&g, "approvals"), "met");
}

#[tokio::test]
async fn merge_runs_the_gate_calls_the_host_and_keeps_the_gate_on_the_timeline() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["method"], "squash");
    assert_eq!(r["overridden"], false);
    assert_eq!(c.cr_status(n).await, "merged");
    let calls = common::forge_merge_calls(&c.repo);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, head);
    assert_eq!(calls[0].3, format!("t (#{n})"));
    let data: Value = sqlx::query_scalar(
        "SELECT data FROM dbt.change_request_events WHERE project_id = $1 AND kind = 'merged'",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(data["gate"]["can_merge"], true);
    assert_eq!(data["overridden"], false);
    let ev = c.fx.drain_audit().await;
    assert!(ev.iter().any(|e| format!("{e:?}").contains("dbt_cr:merge")));
    // A second merge of the same change request is refused.
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
}

#[tokio::test]
async fn a_pull_request_already_merged_on_the_host_is_not_merged_again() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    // Someone merged it on the host and the webhook has not arrived: Egret still says open.
    common::forge_change(&c.repo, n as i32, |pr| {
        pr.state = egret_dbt::githost::PrState::Closed;
        pr.merged = true;
        pr.merged_sha = Some("c".repeat(40));
    });
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "change_request_not_open");
    // The host was not asked to merge, and no merge audit was written by this call.
    assert!(common::forge_merge_calls(&c.repo).is_empty());
    let ev = c.fx.drain_audit().await;
    assert!(
        !ev.iter().any(|e| format!("{e:?}").contains("dbt_cr:merge")),
        "{ev:?}"
    );
    // Egret now shows what the host says, once, and a retry gives the same answer.
    assert_eq!(c.cr_status(n).await, "merged");
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "change_request_not_open");
    assert!(common::forge_merge_calls(&c.repo).is_empty());
}

#[tokio::test]
async fn a_head_that_moved_on_the_host_is_refused_before_the_merge_call() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    common::forge_change(&c.repo, n as i32, |pr| pr.head_sha = "d".repeat(40));
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "merge_head_changed");
    assert!(common::forge_merge_calls(&c.repo).is_empty());
    assert_eq!(c.cr_status(n).await, "open");
}

#[tokio::test]
async fn host_rules_other_than_branch_protection_are_merge_blocked_by_host_with_the_message() {
    for why in [
        "Invalid sha format",
        "Commits must have verified signatures.",
        "Base branch policy prohibits the merge.",
    ] {
        let c = setup().await;
        let au = c.fx.member("ws_editor").await;
        let (n, head) = c.ready(&au, "feat-a").await;
        // What the real client returns for these refusals goes through `merge_refusal`.
        let refusal = egret_dbt::githost::merge_refusal(&egret_dbt::githost::GitHostError::Host(
            format!("422 {why}"),
        ))
        .unwrap();
        common::forge_merge_answer(&c.repo, Ok(refusal));
        let (s, r) = c.merge(&au, n, &head, json!({})).await;
        assert_eq!(s, StatusCode::CONFLICT, "{why}: {r}");
        assert_eq!(r["code"], "merge_blocked_by_host", "{why}");
        let g = c.gate(n).await;
        assert!(g.to_string().contains(why), "{why}: {g}");
    }
}

#[tokio::test]
async fn an_unmet_gate_is_409_with_the_gate_in_the_body_and_the_host_is_not_called() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let head = c.head(n).await;
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "gate_not_satisfied");
    assert_eq!(r["gate"]["can_merge"], false);
    assert_eq!(Ctx::req(&r["gate"], "approvals"), "unmet");
    assert!(common::forge_merge_calls(&c.repo).is_empty());
    assert_eq!(c.cr_status(n).await, "open");
}

#[tokio::test]
async fn a_stale_or_moved_head_is_merge_head_changed() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    // The caller saw another head.
    let (s, r) = c.merge(&au, n, SHA_A, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "merge_head_changed");
    // The host sees a new head while merging.
    common::forge_merge_answer(&c.repo, Ok(egret_dbt::githost::MergeOutcome::HeadChanged));
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "merge_head_changed");
    assert_eq!(c.cr_status(n).await, "open");
    // The claim is released: a retry is not `merge_in_progress`.
    common::forge_merge_answer(&c.repo, Ok(egret_dbt::githost::MergeOutcome::HeadChanged));
    let (_, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(r["code"], "merge_head_changed");
}

#[tokio::test]
async fn a_host_that_blocks_the_merge_shows_up_in_the_gate() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    common::forge_merge_answer(
        &c.repo,
        Ok(egret_dbt::githost::MergeOutcome::BlockedByHost(
            "2 approving reviews required".into(),
        )),
    );
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "merge_blocked_by_host");
    assert_eq!(c.cr_status(n).await, "open");
    let g = c.gate(n).await;
    assert_eq!(Ctx::req(&g, "host_protection"), "unmet");
    assert_eq!(g["can_merge"], false);
}

#[tokio::test]
async fn override_needs_the_platform_key_the_floor_a_reason_and_is_audited() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let head = c.head(n).await;
    let reason = json!({"override": {"reason": "incident 4711, hotfix for billing"}});

    // A workspace admin without the platform key: `override_disabled`.
    let (s, r) = c.merge(&c.admin, n, &head, reason.clone()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(r["code"], "override_disabled");

    // The platform admin is still stopped by the floor.
    let pa = c.fx.platform_admin().await;
    let (s, r) = c.merge(&pa, n, &head, reason.clone()).await;
    assert_eq!(r["code"], "override_disabled", "{s} {r}");

    let floor = json!({"min_approvals": 1, "forbid_self_approval": true, "required_checks": [],
                       "allow_override": true, "require_design_gate": null});
    let (s, r) =
        c.fx.send_json("PUT", "/policy-floor", Some(&pa), true, &floor.to_string())
            .await;
    assert_eq!(s, StatusCode::OK, "{r}");

    // A short reason is refused.
    let (s, r) = c
        .merge(&pa, n, &head, json!({"override": {"reason": "short"}}))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    assert_eq!(r["code"], "override_reason_required");
    assert!(common::forge_merge_calls(&c.repo).is_empty());

    let (s, r) = c.merge(&pa, n, &head, reason).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["overridden"], true);
    assert_eq!(c.cr_status(n).await, "merged");
    let data: Value = sqlx::query_scalar(
        "SELECT data FROM dbt.change_request_events WHERE project_id = $1 AND kind = 'merged'",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(data["overridden"], true);
    assert_eq!(
        data["gate"]["can_merge"], false,
        "the snapshot is the unmet gate"
    );
    let ev = c.fx.drain_audit().await;
    assert!(ev
        .iter()
        .any(|e| format!("{e:?}").contains("dbt_cr:merge_override")));
    assert!(ev
        .iter()
        .any(|e| format!("{e:?}").contains("dbt_policy:floor_set")));
}

#[tokio::test]
async fn the_author_cannot_override_their_own_change_request() {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let floor = json!({"min_approvals": 1, "forbid_self_approval": true, "required_checks": [],
                       "allow_override": true, "require_design_gate": null});
    let (s, _) =
        c.fx.send_json("PUT", "/policy-floor", Some(&pa), true, &floor.to_string())
            .await;
    assert_eq!(s, StatusCode::OK);
    let n = c.open(&pa, "feat-a").await;
    let head = c.head(n).await;
    let (s, r) = c
        .merge(
            &pa,
            n,
            &head,
            json!({"override": {"reason": "I am in a hurry, really"}}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(r["code"], "self_override");
}

#[tokio::test]
async fn a_second_merge_while_one_runs_is_merge_in_progress() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    sqlx::query(
        "UPDATE dbt.change_requests \
         SET merge_state = 'merging', merge_attempt_id = gen_random_uuid(), \
             merge_claimed_at = now(), updated_at = now() - interval '1 hour' \
         WHERE project_id = $1 AND number = $2",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .bind(n as i32)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert_eq!(r["code"], "merge_in_progress");
    assert!(common::forge_merge_calls(&c.repo).is_empty());
}

#[tokio::test]
async fn a_method_the_policy_does_not_allow_is_422() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    let (s, r) = c.merge(&au, n, &head, json!({"method": "rebase"})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "merge_method_not_allowed");
}

#[tokio::test]
async fn files_and_diff_hide_secrets_and_size() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    common::forge_files(
        &c.repo,
        n as i32,
        &[
            ("models/a.sql", "modified", 3, 1),
            ("profiles.yml", "modified", 1, 1),
            ("macros/m.sql", "added", 5, 0),
        ],
    );
    let (s, f) =
        c.fx.send("GET", &c.url(n, "/files"), Some(&c.admin), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{f}");
    let files = f["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    let a = files.iter().find(|x| x["path"] == "models/a.sql").unwrap();
    assert_eq!(a["kind"], "model");
    assert_eq!(a["additions"], 3);

    let (s, d) =
        c.fx.send(
            "GET",
            &c.url(n, "/diff?path=models/a.sql"),
            Some(&c.admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert!(d["patch"].as_str().unwrap().contains("+new models/a.sql"));
    assert_eq!(d["language"], "sql");

    let (s, d) =
        c.fx.send(
            "GET",
            &c.url(n, "/diff?path=profiles.yml"),
            Some(&c.admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert!(d["patch"].is_null());
    assert_eq!(d["language"], "redacted");

    let (s, d) =
        c.fx.send(
            "GET",
            &c.url(n, "/diff?path=nope.sql"),
            Some(&c.admin),
            false,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{d}");
    assert_eq!(d["code"], "file_not_in_diff");
}

#[tokio::test]
async fn the_policy_comes_from_egret_yml_at_base_and_a_bad_file_keeps_the_old_one() {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let url = format!("/projects/{}/policy", c.pid);
    let (s, p) = c.fx.send("GET", &url, Some(&c.admin), false).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["source"], "default");

    common::forge_file(&c.repo, "egret.yml", "review:\n  required_approvals: 2\n");
    let (s, p) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&pa), true)
            .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["effective"]["review"]["required_approvals"], 2);

    common::forge_file(
        &c.repo,
        "egret.yml",
        "review:\n  required_approvals: [oops\n",
    );
    let (s, e) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&pa), true)
            .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "policy_invalid");
    let (_, p) = c.fx.send("GET", &url, Some(&c.admin), false).await;
    assert_eq!(
        p["effective"]["review"]["required_approvals"], 2,
        "the old policy stays"
    );
    assert!(!p["errors"].as_array().unwrap().is_empty());
    // A viewer-level member without `dbt:policy:manage` cannot reload.
    let ed = c.fx.member("ws_editor").await;
    let (s, _) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&ed), true)
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

/// The macros a pipeline may run come from `egret.yml` at the base commit, as the rest of the
/// policy does: a reload reads them, a bad file keeps the old list whole, and the list is
/// shown in the effective policy.
#[tokio::test]
async fn the_run_operations_allowlist_comes_from_egret_yml_at_base_and_a_bad_file_keeps_the_old_one(
) {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let url = format!("/projects/{}/policy", c.pid);
    let (s, p) = c.fx.send("GET", &url, Some(&c.admin), false).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(
        p["effective"]["run_operations"],
        json!([]),
        "none by default"
    );

    common::forge_file(
        &c.repo,
        "egret.yml",
        "run_operations: [iceberg_maintenance, purge_old]\n",
    );
    let (s, p) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&pa), true)
            .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let want = json!(["iceberg_maintenance", "purge_old"]);
    assert_eq!(p["effective"]["run_operations"], want);

    // A name with a package prefix is a policy error and the old list stays.
    common::forge_file(
        &c.repo,
        "egret.yml",
        "run_operations: [iceberg_maintenance, dbt_utils.drop_all]\n",
    );
    let (s, e) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&pa), true)
            .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "policy_invalid");
    let (_, p) = c.fx.send("GET", &url, Some(&c.admin), false).await;
    assert_eq!(p["effective"]["run_operations"], want, "the old list stays");
    assert!(!p["errors"].as_array().unwrap().is_empty());

    // A file that no longer names the key allows no macro.
    common::forge_file(&c.repo, "egret.yml", "review:\n  required_approvals: 2\n");
    let (s, p) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&pa), true)
            .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(p["effective"]["run_operations"], json!([]));
}

/// QA M3: a change request's gate reads `egret.yml` at its own base commit for the review rules,
/// but that read never rewrites the list of macros a pipeline may run: an old change request
/// cannot bring back a macro the default branch has since removed.
#[tokio::test]
async fn viewing_an_old_change_request_never_brings_back_a_removed_macro() {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let url = format!("/projects/{}/policy", c.pid);
    let allowed = || async {
        let (s, p) = c.fx.send("GET", &url, Some(&c.admin), false).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        p["effective"]["run_operations"].clone()
    };
    // The default branch lists `keep` only.
    common::forge_file(&c.repo, "egret.yml", "run_operations: [keep]\n");
    let (s, p) =
        c.fx.send("POST", &format!("{url}/reload"), Some(&pa), true)
            .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!(allowed().await, json!(["keep"]));

    // The base of an old change request still lists `gone` (the fake host serves one text).
    common::forge_file(
        &c.repo,
        "egret.yml",
        "run_operations: [keep, gone]\nreview:\n  required_approvals: 2\n",
    );
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-old").await;
    let (s, f) =
        c.fx.send("GET", &c.url(n, "/files"), Some(&c.admin), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{f}");
    // The CR's own rules were read (two approvals), the allowlist was not touched.
    let (_, p) = c.fx.send("GET", &url, Some(&c.admin), false).await;
    assert_eq!(
        p["effective"]["review"]["required_approvals"], 2,
        "the base of the change request was read: {p}"
    );
    assert_eq!(allowed().await, json!(["keep"]), "{p}");

    // The same through the merge path, which also reads the base.
    let head = c.head(n).await;
    let _ = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(allowed().await, json!(["keep"]));
    // A project with no list stored yet allows nothing, whatever a base says.
    let c2 = setup().await;
    common::forge_file(&c2.repo, "egret.yml", "run_operations: [gone]\n");
    let au2 = c2.fx.member("ws_editor").await;
    let n2 = c2.open(&au2, "feat-x").await;
    let (s, f) = c2
        .fx
        .send("GET", &c2.url(n2, "/files"), Some(&c2.admin), false)
        .await;
    assert_eq!(s, StatusCode::OK, "{f}");
    let (_, p2) = c2
        .fx
        .send(
            "GET",
            &format!("/projects/{}/policy", c2.pid),
            Some(&c2.admin),
            false,
        )
        .await;
    assert_eq!(p2["effective"]["run_operations"], json!([]), "{p2}");
}

#[tokio::test]
async fn the_floor_wins_over_the_project_and_cannot_be_set_below_the_minimum() {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let floor = |min: i64, forbid: bool| {
        json!({"min_approvals": min, "forbid_self_approval": forbid, "required_checks": [],
               "allow_override": false, "require_design_gate": null})
        .to_string()
    };
    let (s, r) =
        c.fx.send_json("PUT", "/policy-floor", Some(&pa), true, &floor(0, true))
            .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "policy_below_floor");
    let (s, r) =
        c.fx.send_json("PUT", "/policy-floor", Some(&pa), true, &floor(1, false))
            .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    // Only the platform key sets it.
    let (s, _) =
        c.fx.send_json(
            "PUT",
            "/policy-floor",
            Some(&c.admin),
            true,
            &floor(2, true),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let (s, _) =
        c.fx.send_json("PUT", "/policy-floor", Some(&pa), true, &floor(3, true))
            .await;
    assert_eq!(s, StatusCode::OK);
    let (s, g) =
        c.fx.send("GET", "/policy-floor", Some(&c.admin), false)
            .await;
    assert_eq!(s, StatusCode::OK, "{g}");
    assert_eq!(g["min_approvals"], 3);
    let (_, p) =
        c.fx.send(
            "GET",
            &format!("/projects/{}/policy", c.pid),
            Some(&c.admin),
            false,
        )
        .await;
    assert_eq!(p["effective"]["review"]["required_approvals"], 3);
    assert!(p["overridden_by_floor"]
        .as_array()
        .unwrap()
        .iter()
        .any(|k| k.as_str().unwrap().contains("required_approvals")));
}

#[tokio::test]
async fn classification_can_only_go_up_and_manifest_diff_waits_for_the_plan() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let (s, r) =
        c.fx.send("GET", &c.url(n, "/manifest-diff"), Some(&c.admin), false)
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{r}");
    assert_eq!(r["code"], "plan_not_ready");

    let up =
        |class: &str| json!({"class": class, "reason": "this touches a shared model"}).to_string();
    let (s, r) =
        c.fx.send_json(
            "POST",
            &c.url(n, "/classification"),
            Some(&c.admin),
            true,
            &up("minor"),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "classification_downgrade");
    let (s, r) =
        c.fx.send_json(
            "POST",
            &c.url(n, "/classification"),
            Some(&c.admin),
            true,
            &up("model_extending"),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(
        r["overridden_to"], "model_extending",
        "the automatic class stays, the raise is on top"
    );
    assert_eq!(c.events("reclassified").await, 1);
    // A model-extending change needs two approvals by default.
    let g = c.gate(n).await;
    assert_eq!(g["classification"]["overridden_to"], "model_extending");
}

/// Owner rules need the changed files. The gate loads them itself the first time, so the owners
/// requirement is decided without anyone opening the Files tab first.
#[tokio::test]
async fn the_gate_loads_the_changed_files_itself_for_owner_rules() {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let owner = c.fx.member("ws_editor").await;
    sqlx::query("UPDATE users SET name = 'Ada Lovelace' WHERE id = $1")
        .bind(owner.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.host_identities (workspace_id, host_kind, login, user_id) \
         VALUES ($1, 'github', 'ada-gh', $2)",
    )
    .bind(c.fx.ws.0)
    .bind(owner.id)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    common::forge_file(
        &c.repo,
        "egret.yml",
        &format!(
            "owners:\n  - paths: [\"models/**\"]\n    owners: [\"user:{}\", \"group:finance-data\", \"role:ws_admin\"]\n    approvals: 1\n",
            owner.id
        ),
    );
    let (s, p) =
        c.fx.send(
            "POST",
            &format!("/projects/{}/policy/reload", c.pid),
            Some(&pa),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{p}");

    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-owners").await;
    common::forge_files(&c.repo, n as i32, &[("models/a.sql", "modified", 1, 1)]);
    // The very first call is the gate: nobody asked for /files before.
    let g = c.gate(n).await;
    assert_eq!(Ctx::req(&g, "owners:models/**"), "unmet", "{g}");
    let r = g["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "owners:models/**")
        .unwrap();
    let w = r["waiting_on"].as_array().unwrap();
    assert_eq!(w.len(), 3, "{r}");
    assert_eq!(w[0]["user"]["id"], owner.id.to_string());
    assert_eq!(w[0]["user"]["display_name"], "Ada Lovelace");
    assert_eq!(w[0]["login"], "ada-gh");
    assert_eq!(w[1]["group"], "finance-data");
    assert_eq!(w[2]["role"], "ws_admin");
}

/// A user without a confirmed host login still shows a name, and a missing user a stable label.
#[tokio::test]
async fn an_owner_without_a_host_login_has_a_name_and_no_login() {
    let c = setup().await;
    let pa = c.fx.platform_admin().await;
    let owner = c.fx.member("ws_editor").await;
    common::forge_file(
        &c.repo,
        "egret.yml",
        &format!(
            "owners:\n  - paths: [\"models/**\"]\n    owners: [\"user:{}\"]\n    approvals: 1\n",
            owner.id
        ),
    );
    let (s, _) =
        c.fx.send(
            "POST",
            &format!("/projects/{}/policy/reload", c.pid),
            Some(&pa),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-o2").await;
    common::forge_files(&c.repo, n as i32, &[("models/a.sql", "modified", 1, 1)]);
    let g = c.gate(n).await;
    let r = g["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "owners:models/**")
        .unwrap();
    let w = &r["waiting_on"][0];
    assert_eq!(w["user"]["id"], owner.id.to_string());
    assert!(!w["user"]["display_name"].as_str().unwrap().is_empty());
    assert!(w["login"].is_null(), "{w}");
}

#[tokio::test]
async fn a_repository_made_again_under_the_same_name_is_not_merged_into() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let (n, head) = c.ready(&au, "feat-a").await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    common::refs(&c.repo, |r| r.repo_id = Some(1));
    egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, pid)
        .await
        .unwrap();
    // Made again with the same commits: the number and the head both match.
    common::refs(&c.repo, |r| r.repo_id = Some(2));
    let (s, r) = c.merge(&au, n, &head, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{r}");
    assert!(
        r["error"]
            .as_str()
            .unwrap_or_default()
            .contains("Create a new dbt project"),
        "{r}"
    );
    assert!(common::forge_merge_calls(&c.repo).is_empty());
    assert_eq!(c.cr_status(n).await, "open");
}
