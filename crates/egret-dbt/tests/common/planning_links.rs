//! Helpers for the A10 T3b link and closing suites: one workspace with a dbt project, its git
//! host and a webhook secret, plus small readers of `dbt.plan_*` rows.

use super::{engine, forge_change, forge_open, Fixture, User};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use uuid::Uuid;

pub const DEFAULT_BRANCH: &str = "main";

pub fn sign(secret: &str, body: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    m.update(body.as_bytes());
    format!("sha256={}", hex::encode(m.finalize().into_bytes()))
}

/// One more dbt project of the workspace, with its git host and webhook secret.
pub struct SubProject {
    pub pid: Uuid,
    pub repo: String,
    pub secret: String,
}

pub async fn add_project(fx: &Fixture, admin: &User, repo: &str) -> SubProject {
    let tag = Uuid::new_v4().simple().to_string();
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(admin),
            true,
            &json!({
                "name": format!("P-{}", &tag[..10]),
                "repo_url": format!("https://git.example.test/{repo}.git"),
                "engine_database_id": eng,
                "dev_catalog": "dbt_dev",
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let tok = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            &format!("gh-{}", &tag[..8]),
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
            Some(admin),
            true,
            &json!({"kind": "github", "token_secret_id": tok}).to_string(),
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    let (s, w) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/git-host/webhook-secret"),
            Some(admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{w}");
    let secret = w["secret"].as_str().unwrap().to_string();
    SubProject {
        pid,
        repo: repo.to_string(),
        secret,
    }
}

/// Sends a signed webhook delivery for the pull request `n` of `repo`.
#[allow(clippy::too_many_arguments)]
pub async fn send_hook(
    fx: &Fixture,
    pid: Uuid,
    repo: &str,
    secret: &str,
    event: &str,
    delivery: &str,
    action: &str,
    n: i32,
    merged: bool,
) -> (StatusCode, Value) {
    let mut body = json!({
        "action": action,
        "number": n,
        "pull_request": {
            "number": n,
            "merged": merged,
            "base": {"repo": {"full_name": repo}},
            "head": {"repo": {"full_name": repo}},
        },
        "repository": {"full_name": repo},
    });
    if let Some(id) = super::refs(repo, |r| r.repo_id) {
        body["repository"]["id"] = json!(id);
    }
    let body = body.to_string();
    let sig = sign(secret, &body);
    fx.hook(
        &fx.slug,
        &pid.to_string(),
        &[
            ("x-github-event", event),
            ("x-github-delivery", delivery),
            ("x-hub-signature-256", &sig),
            ("content-type", "application/json"),
        ],
        &body,
    )
    .await
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct IssueInfo {
    pub id: Uuid,
    pub status: String,
    pub close_reason: Option<String>,
    pub closed_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

pub struct LinkCtx {
    pub fx: Fixture,
    pub pid: Uuid,
    pub repo: String,
    pub secret: String,
    pub admin: User,
    /// `dbt:read`, `dbt:plan:read`, `dbt:plan:write`, `dbt:cr:read`.
    pub writer: User,
    /// `dbt:read`, `dbt:plan:read` only.
    pub reader: User,
    /// `dbt:read`, `dbt:cr:read`, `dbt:cr:create` (no `dbt:plan:read`).
    pub blind: User,
    /// `dbt:read`, `dbt:plan:read`, `dbt:plan:write` (no `dbt:cr:read`).
    pub nocr: User,
}

pub async fn ctx() -> LinkCtx {
    ctx_in(format!("acme/{}", Uuid::new_v4().simple())).await
}

pub async fn ctx_in(repo: String) -> LinkCtx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let sub = add_project(&fx, &admin, &repo).await;
    let writer = fx.member("dbt_plan_writer").await;
    let reader = fx.member("dbt_plan_reader").await;
    let blind = fx.member("dbt_d_blind").await;
    let nocr = fx.member("dbt_plan_writer_nocr").await;
    LinkCtx {
        fx,
        pid: sub.pid,
        repo,
        secret: sub.secret,
        admin,
        writer,
        reader,
        blind,
        nocr,
    }
}

impl LinkCtx {
    pub async fn issue(&self, who: &User, title: &str) -> i32 {
        let (s, b) = self
            .fx
            .send_json(
                "POST",
                "/plan/issues",
                Some(who),
                true,
                &json!({"title": title}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["number"].as_i64().unwrap() as i32
    }

    pub async fn delete_issue(&self, who: &User, n: i32) -> (StatusCode, Value) {
        self.fx
            .send("DELETE", &format!("/plan/issues/{n}"), Some(who), true)
            .await
    }

    pub async fn patch_issue(&self, who: &User, n: i32, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "PATCH",
                &format!("/plan/issues/{n}"),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }

    pub async fn issue_detail(&self, who: &User, n: i32) -> (StatusCode, Value) {
        self.fx
            .send("GET", &format!("/plan/issues/{n}"), Some(who), false)
            .await
    }

    pub async fn issue_timeline(&self, who: &User, n: i32) -> (StatusCode, Value) {
        self.fx
            .send(
                "GET",
                &format!("/plan/issues/{n}/timeline?limit=100"),
                Some(who),
                false,
            )
            .await
    }

    pub async fn pr_timeline(&self, who: &User, n: i32) -> (StatusCode, Value) {
        self.fx
            .send(
                "GET",
                &format!(
                    "/projects/{}/change-requests/{n}/timeline?limit=100",
                    self.pid
                ),
                Some(who),
                false,
            )
            .await
    }

    pub async fn issue_row(&self, n: i32) -> IssueInfo {
        sqlx::query_as(
            "SELECT id, status, close_reason, closed_by, updated_at FROM dbt.plan_issues \
             WHERE workspace_id = $1 AND number = $2",
        )
        .bind(self.fx.ws.0)
        .bind(n)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("issue row")
    }

    pub async fn project_name(&self) -> String {
        sqlx::query_scalar("SELECT name FROM dbt.projects WHERE id = $1 AND workspace_id = $2")
            .bind(self.pid)
            .bind(self.fx.ws.0)
            .fetch_one(&self.fx.db.pool)
            .await
            .expect("project name")
    }

    /// Changes the project's default branch setting directly (the host branch already exists).
    pub async fn set_default_branch(&self, branch: &str) {
        sqlx::query(
            "UPDATE dbt.projects SET default_branch = $3 WHERE id = $1 AND workspace_id = $2",
        )
        .bind(self.pid)
        .bind(self.fx.ws.0)
        .bind(branch)
        .execute(&self.fx.db.pool)
        .await
        .expect("set default branch");
    }

    pub async fn pending(&self, n: i32) -> bool {
        sqlx::query_scalar(
            "SELECT cr.plan_merge_pending FROM dbt.change_requests cr \
             JOIN dbt.projects p ON p.id = cr.project_id \
             WHERE p.workspace_id = $1 AND cr.project_id = $2 AND cr.number = $3",
        )
        .bind(self.fx.ws.0)
        .bind(self.pid)
        .bind(n)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("cr row")
    }

    pub async fn cr_status(&self, n: i32) -> String {
        sqlx::query_scalar(
            "SELECT status FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
        )
        .bind(self.pid)
        .bind(n)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("cr status")
    }

    pub async fn cr_id(&self, n: i32) -> Uuid {
        sqlx::query_scalar(
            "SELECT id FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
        )
        .bind(self.pid)
        .bind(n)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("cr id")
    }

    /// `(merge_state, merge_claimed_at, merged_by)`.
    pub async fn merge_row(&self, n: i32) -> (String, Option<DateTime<Utc>>, Option<Uuid>) {
        sqlx::query_as(
            "SELECT merge_state, merge_claimed_at, merged_by FROM dbt.change_requests \
             WHERE project_id = $1 AND number = $2",
        )
        .bind(self.pid)
        .bind(n)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("cr merge row")
    }

    pub async fn cr_count(&self, n: i32) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
        )
        .bind(self.pid)
        .bind(n)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("cr count")
    }

    pub async fn sync_route(&self, who: &User, n: i32) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests/{n}/sync", self.pid),
                Some(who),
                true,
                "{}",
            )
            .await
    }

    /// `(issue number, pull request number, source)`, sorted.
    pub async fn links(&self) -> Vec<(i32, i32, String)> {
        sqlx::query_as(
            "SELECT i.number, cr.number, l.source FROM dbt.plan_links l \
             JOIN dbt.plan_issues i ON i.id = l.issue_id AND i.workspace_id = l.workspace_id \
             JOIN dbt.change_requests cr ON cr.id = l.change_request_id \
              AND cr.project_id = l.project_id \
             WHERE l.workspace_id = $1 \
             ORDER BY i.number, cr.number, l.source",
        )
        .bind(self.fx.ws.0)
        .fetch_all(&self.fx.db.pool)
        .await
        .expect("links")
    }

    /// Issue events `(event, actor, data)` in insertion order.
    pub async fn issue_events(&self, n: i32) -> Vec<(String, Option<Uuid>, Value)> {
        sqlx::query_as(
            "SELECT t.event, t.actor, t.data FROM dbt.plan_timeline t \
             JOIN dbt.plan_issues i ON i.id = t.issue_id AND i.workspace_id = t.workspace_id \
             WHERE i.workspace_id = $1 AND i.number = $2 AND t.kind = 'event' \
             ORDER BY t.created_at, t.id",
        )
        .bind(self.fx.ws.0)
        .bind(n)
        .fetch_all(&self.fx.db.pool)
        .await
        .expect("issue events")
    }

    /// Pull request events `(kind, actor, data)` in insertion order.
    pub async fn cr_events(&self, n: i32) -> Vec<(String, Option<Uuid>, Value)> {
        sqlx::query_as(
            "SELECT e.kind, e.actor, e.data FROM dbt.change_request_events e \
             JOIN dbt.change_requests cr ON cr.id = e.cr_id AND cr.project_id = e.project_id \
             WHERE e.project_id = $1 AND cr.number = $2 \
             ORDER BY e.at, e.id",
        )
        .bind(self.pid)
        .bind(n)
        .fetch_all(&self.fx.db.pool)
        .await
        .expect("cr events")
    }

    /// Opens a pull request on the stand-in forge and sets its text, base and merge state.
    pub fn open_pr(&self, head: &str, body: Option<&str>, base: &str, merged: bool) -> i32 {
        let n = forge_open(&self.repo, head, false);
        self.pr_edit(n, |pr| {
            pr.body = body.map(str::to_string);
            pr.base_branch = base.to_string();
            if merged {
                pr.state = egret_dbt::githost::PrState::Closed;
                pr.merged = true;
                pr.merged_sha = Some("c".repeat(40));
            }
        });
        n
    }

    pub fn pr_edit(&self, n: i32, f: impl FnOnce(&mut egret_dbt::githost::PrInfo)) {
        forge_change(&self.repo, n, f);
    }

    pub fn payload(&self, action: &str, n: i32, merged: bool) -> String {
        json!({
            "action": action,
            "number": n,
            "pull_request": {
                "number": n,
                "merged": merged,
                "base": {"repo": {"full_name": self.repo}},
                "head": {"repo": {"full_name": self.repo}},
            },
            "repository": {"full_name": self.repo},
        })
        .to_string()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn hook(
        &self,
        event: &str,
        delivery: &str,
        action: &str,
        n: i32,
        merged: bool,
    ) -> (StatusCode, Value) {
        send_hook(
            &self.fx,
            self.pid,
            &self.repo,
            &self.secret,
            event,
            delivery,
            action,
            n,
            merged,
        )
        .await
    }

    pub async fn opened(&self, delivery: &str, n: i32) -> (StatusCode, Value) {
        self.hook("pull_request", delivery, "opened", n, false)
            .await
    }

    pub async fn edited(&self, delivery: &str, n: i32) -> (StatusCode, Value) {
        self.hook("pull_request", delivery, "edited", n, false)
            .await
    }

    pub async fn synchronize(&self, delivery: &str, n: i32) -> (StatusCode, Value) {
        self.hook("pull_request", delivery, "synchronize", n, false)
            .await
    }

    pub async fn merged_delivery(&self, delivery: &str, n: i32) -> (StatusCode, Value) {
        self.hook("pull_request", delivery, "closed", n, true).await
    }

    pub async fn review(&self, delivery: &str, n: i32) -> (StatusCode, Value) {
        self.hook("pull_request_review", delivery, "submitted", n, false)
            .await
    }

    pub fn merge_on_host(&self, n: i32) {
        self.pr_edit(n, |pr| {
            pr.state = egret_dbt::githost::PrState::Closed;
            pr.merged = true;
            pr.merged_sha = Some("d".repeat(40));
        });
    }

    /// A branch whose creation is confirmed: the reservation and the entry written after it.
    pub async fn add_branch(&self, head: &str, issue: i32) {
        self.add_unconfirmed_branch(head, issue).await;
        sqlx::query(
            "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, event, data) \
             SELECT b.issue_id, b.workspace_id, 'event', 'branch_created', \
                    jsonb_build_object('project_id', b.project_id, 'name', b.name) \
             FROM dbt.plan_branches b WHERE b.project_id = $1 AND b.name = $2",
        )
        .bind(self.pid)
        .bind(head)
        .execute(&self.fx.db.pool)
        .await
        .expect("branch_created entry");
    }

    /// What a request that died after its insert leaves behind.
    pub async fn add_unconfirmed_branch(&self, head: &str, issue: i32) {
        sqlx::query(
            "INSERT INTO dbt.plan_branches (project_id, workspace_id, name, issue_id, created_by) \
             SELECT p.id, p.workspace_id, $3, i.id, NULL FROM dbt.projects p \
             JOIN dbt.plan_issues i ON i.workspace_id = p.workspace_id \
             WHERE p.id = $1 AND p.workspace_id = $2 AND i.number = $4 \
             ON CONFLICT (project_id, name) DO NOTHING",
        )
        .bind(self.pid)
        .bind(self.fx.ws.0)
        .bind(head)
        .bind(issue)
        .execute(&self.fx.db.pool)
        .await
        .expect("branch row");
    }

    pub async fn branch_row(&self, head: &str) -> Option<i32> {
        sqlx::query_scalar(
            "SELECT i.number FROM dbt.plan_branches b \
             JOIN dbt.plan_issues i ON i.id = b.issue_id AND i.workspace_id = b.workspace_id \
             WHERE b.workspace_id = $1 AND b.project_id = $2 AND b.name = $3",
        )
        .bind(self.fx.ws.0)
        .bind(self.pid)
        .bind(head)
        .fetch_optional(&self.fx.db.pool)
        .await
        .expect("branch row")
    }

    pub async fn link(
        &self,
        cr: i32,
        issue: i32,
        by: Uuid,
    ) -> Result<(), egret_dbt::planning::errors::StoreError> {
        let mut tx = self.fx.db.pool.begin().await.unwrap();
        let r = egret_dbt::planning::links::link(&mut tx, self.fx.ws.0, self.pid, cr, issue, by)
            .await
            .map(|_| ());
        if r.is_ok() {
            tx.commit().await.unwrap();
        } else {
            let _ = tx.rollback().await;
        }
        r
    }

    pub async fn unlink(
        &self,
        cr: i32,
        issue: i32,
        by: Uuid,
    ) -> Result<(), egret_dbt::planning::errors::StoreError> {
        let mut tx = self.fx.db.pool.begin().await.unwrap();
        let r = egret_dbt::planning::links::unlink(&mut tx, self.fx.ws.0, self.pid, cr, issue, by)
            .await;
        if r.is_ok() {
            tx.commit().await.unwrap();
        } else {
            let _ = tx.rollback().await;
        }
        r
    }

    /// Opens a change request through Egret (the host gets a pull request).
    pub async fn open_egret(
        &self,
        who: &User,
        branch: &str,
        title: &str,
        body: Option<&str>,
    ) -> i32 {
        let (s, cr) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": title, "description": body}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{cr}");
        cr["number"].as_i64().unwrap() as i32
    }

    pub async fn edit_egret(&self, who: &User, n: i32, body: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "PATCH",
                &format!("/projects/{}/change-requests/{n}", self.pid),
                Some(who),
                true,
                &json!({"description": body}).to_string(),
            )
            .await
    }

    pub async fn head_sha(&self, n: i32) -> String {
        let (s, d) = self
            .fx
            .send(
                "GET",
                &format!("/projects/{}/change-requests/{n}", self.pid),
                Some(&self.admin),
                false,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{d}");
        d["head_sha"].as_str().unwrap().to_string()
    }

    /// Gives the change request a passed CI run and two approvals, so the gate lets it merge.
    pub async fn make_mergeable(&self, n: i32) -> String {
        let head = self.head_sha(n).await;
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, schema_name) \
             SELECT project_id, id, head_sha, 'push', 'passed', 'ci_x' \
               FROM dbt.change_requests WHERE project_id = $1 AND number = $2 AND head_sha = $3 \
             RETURNING id",
        )
        .bind(self.pid)
        .bind(n)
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
        for _ in 0..2 {
            let rv = self.fx.member("ws_editor").await;
            let (s, r) = self
                .fx
                .send_json(
                    "POST",
                    &format!("/projects/{}/change-requests/{n}/reviews", self.pid),
                    Some(&rv),
                    true,
                    &json!({"verdict": "approve", "head_sha": head, "body": "ok"}).to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{r}");
        }
        head
    }

    pub async fn merge_route(&self, who: &User, n: i32, head: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests/{n}/merge", self.pid),
                Some(who),
                true,
                &json!({"head_sha": head}).to_string(),
            )
            .await
    }

    /// Waits until `n` other backends of this database wait on a row lock whose current query
    /// names `table`.
    pub async fn wait_waiters(&self, table: &str, n: i64) {
        let filter = format!("AND a.query ILIKE '%{table}%'");
        self.wait_blocked_where(n, &filter).await;
    }

    /// Waits until `n` other backends of this database wait on a row lock (a table's own
    /// query not named; used when the wait is on a foreign-key check of that row).
    pub async fn wait_blocked(&self, n: i64) {
        self.wait_blocked_where(n, "").await;
    }

    async fn wait_blocked_where(&self, n: i64, filter: &str) {
        for _ in 0..600 {
            let sql = format!(
                "SELECT count(DISTINCT b.pid) FROM pg_locks b \
                   JOIN pg_stat_activity a ON a.pid = b.pid \
                  WHERE NOT b.granted \
                    AND a.datname = current_database() \
                    AND b.pid <> pg_backend_pid() \
                    AND b.locktype IN ('transactionid', 'tuple') {filter}"
            );
            let waiting: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&self.fx.db.pool)
                .await
                .unwrap();
            if waiting >= n {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let active: Vec<(i32, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT pid, state, left(query, 160) FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid()",
        )
        .fetch_all(&self.fx.db.pool)
        .await
        .unwrap_or_default();
        panic!("timed out waiting for {n} waiter(s) on {filter:?}; active: {active:?}");
    }

    /// A trigger that raises on `event` (`INSERT`/`UPDATE`) of `table` when `when` holds.
    pub async fn fail_table(&self, table: &str, event: &str, name: &str, when: &str) {
        let func = format!("dbt_test_fail_{name}");
        let trig = format!("dbt_test_trig_{name}");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE OR REPLACE FUNCTION {func}() RETURNS trigger AS $$ \
             BEGIN RAISE EXCEPTION 'test trigger {name} raised'; END $$ LANGUAGE plpgsql"
        )))
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        let when_clause = if when.is_empty() {
            String::new()
        } else {
            format!("WHEN ({when})")
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TRIGGER {trig} BEFORE {event} ON dbt.{table} FOR EACH ROW {when_clause} \
             EXECUTE FUNCTION {func}()"
        )))
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }

    pub async fn drop_fail(&self, table: &str, name: &str) {
        let func = format!("dbt_test_fail_{name}");
        let trig = format!("dbt_test_trig_{name}");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TRIGGER IF EXISTS {trig} ON dbt.{table}"
        )))
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP FUNCTION IF EXISTS {func}()"
        )))
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }
}
