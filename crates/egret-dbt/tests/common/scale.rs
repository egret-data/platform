//! Planning and delivery data at the size spec 13 sets its goals for (A10 T9.3).
//!
//! Written with `generate_series` and no randomness: every run has the same rows. Ids are
//! `md5(workspace, kind, n)`, so they differ only with the workspace.
#![allow(dead_code)]

use egret_core::ids::{UserId, WorkspaceId};
use egret_workspace::members::MemberRepo;
use egret_workspace::workspaces::WorkspaceRepo;
use sqlx::PgConnection;
use uuid::Uuid;

use super::Fixture;

/// Dbt projects of a seeded workspace; pull requests and releases are split between them.
pub const PROJECTS: i64 = 4;

#[derive(Debug, Clone, Copy)]
pub struct Scale {
    pub issues: i64,
    pub pull_requests: i64,
    pub releases: i64,
}

impl Scale {
    pub fn tenth(self) -> Self {
        Self {
            issues: self.issues / 10,
            pull_requests: self.pull_requests / 10,
            releases: self.releases / 10,
        }
    }
}

pub struct Seeded {
    pub ws: WorkspaceId,
    pub projects: Vec<Uuid>,
}

/// Fills `fx`'s workspace with `scale` and a second workspace with a tenth of it, then
/// `ANALYZE`. Returns both.
pub async fn seed_scale(fx: &Fixture, scale: Scale) -> (Seeded, Seeded) {
    let main = seed_workspace(fx, fx.ws, scale, 40).await;
    let tag = Uuid::new_v4().simple().to_string();
    let other = WorkspaceRepo::new(fx.db.clone())
        .create(&format!("scale{tag}"), "other", fx.owner)
        .await
        .expect("second workspace")
        .id;
    let other = seed_workspace(fx, other, scale.tenth(), 4).await;
    sqlx::query("ANALYZE")
        .execute(&fx.db.pool)
        .await
        .expect("analyze");
    (main, other)
}

/// `md5` id of row `n` of `kind` in workspace `$1`.
fn id(kind: &str, n: &str) -> String {
    format!("md5($1::text || '{kind}' || ({n})::text)::uuid")
}

async fn run(conn: &mut PgConnection, sql: String, ws: Uuid, args: &[i64]) {
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.clone())).bind(ws);
    for a in args {
        q = q.bind(*a);
    }
    q.execute(conn)
        .await
        .unwrap_or_else(|e| panic!("seed: {e}\n{sql}"));
}

async fn seed_workspace(fx: &Fixture, ws: WorkspaceId, scale: Scale, people: i64) -> Seeded {
    let w = ws.0;
    let n = scale.issues;
    let per_project = scale.pull_requests / PROJECTS;
    let releases = scale.releases / PROJECTS;
    // Issue 1..=top are the first level, the next `mid` the second; #1 holds `big` sub-issues.
    let (top, mid, big) = (n / 25, n * 16 / 100, n / 100);
    let (labels, milestones) = ((n * 6 / 1000).max(5), (n / 200).max(5));

    let mut tx = fx.db.pool.begin().await.expect("tx");
    run(
        &mut tx,
        format!(
            "INSERT INTO users (id, provider, email, name, password_hash) \
             SELECT {}, 'local', 'scale-' || g || '-' || $1::text || '@egret.test', 'Person ' || g, 'x' \
             FROM generate_series(1, $2::bigint) g",
            id("u", "g")
        ),
        w,
        &[people],
    )
    .await;
    tx.commit().await.expect("commit users");
    let users: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {} FROM generate_series(1, $2::bigint) g",
        id("u", "g")
    )))
    .bind(w)
    .bind(people)
    .fetch_all(&fx.db.pool)
    .await
    .expect("users");
    let members = MemberRepo::new(fx.db.clone());
    for u in &users {
        members
            .add(ws, "user", UserId(*u).0, "dbt_cr_author", fx.owner)
            .await
            .expect("member");
    }

    let mut tx = fx.db.pool.begin().await.expect("tx");
    let c = &mut *tx;
    // The person of number `x`.
    let person = |x: &str| id("u", &format!("1 + ({x}) % {people}"));

    run(
        c,
        format!(
            "INSERT INTO query.databases (id, name, engine, host, port, workspace_id) \
         VALUES ({}, 'scale-' || $1::text, 'trino', '127.0.0.1', 1, $1)",
            id("db", "1")
        ),
        w,
        &[],
    )
    .await;
    run(c, format!(
        "INSERT INTO dbt.projects (id, workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         SELECT {}, $1, 'project-' || p, 'https://git.example.test/acme/p' || p || '.git', {}, 'dev' \
         FROM generate_series(0, $2::bigint - 1) p", id("p", "p"), id("db", "1")), w, &[PROJECTS]).await;
    run(
        c,
        format!(
            "INSERT INTO dbt.environments (id, project_id, name, deployment_type, target_catalog, \
           target_schema, dbt_version, run_as_principal) \
         SELECT {}, {}, e.name, e.kind, 'analytics', 's_' || e.name, '1.10', 'svc_scale' \
         FROM generate_series(0, $2::bigint - 1) p, \
              (VALUES (0, 'prod', 'production'), (1, 'staging_a', 'staging'), \
                      (2, 'staging_b', 'staging')) e(i, name, kind)",
            id("e", "p * 10 + e.i"),
            id("p", "p")
        ),
        w,
        &[PROJECTS],
    )
    .await;

    // Pull requests: `g` counts across the workspace; project `g % 4`, number `g / 4 + 1`.
    run(c, format!(
        "INSERT INTO dbt.change_requests (id, project_id, number, title, description, status, \
           head_branch, base_branch, head_sha, base_sha, host_url, author_login, author_user_id, \
           merged_sha, merged_at, closed_at, merged_by, created_at, updated_at) \
         SELECT {cr}, {p}, g / {PROJECTS} + 1, \
           (ARRAY['Add','Fix','Refactor','Tune','Document'])[1 + g % 5] || ' model orders_' || g, \
           repeat('Changes the model and its tests. ', 6), 'merged', 'feat/' || g, 'main', \
           left(md5('h' || g) || md5('h2' || g), 40), left(md5('b' || g) || md5('b2' || g), 40), \
           'https://git.example.test/acme/p' || (g % {PROJECTS}) || '/pull/' || (g / {PROJECTS} + 1), \
           'dev' || (g % {people}), {author}, left(md5('m' || g) || md5('m2' || g), 40), \
           t.at, t.at, {merger}, t.at - interval '2 days', t.at \
         FROM generate_series(0, $2::bigint - 1) g, \
           LATERAL (SELECT timestamptz '2026-01-01' + make_interval(hours => g::int) AS at) t",
        cr = id("cr", "g"), p = id("p", &format!("g % {PROJECTS}")),
        author = person("g"), merger = person("g + 1")), w, &[scale.pull_requests]).await;
    run(
        c,
        format!(
            "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data, at) \
         SELECT {p}, {cr}, e.kind, {actor}, '{{}}'::jsonb, \
           timestamptz '2026-01-01' + make_interval(hours => g::int, mins => e.i) \
         FROM generate_series(0, $2::bigint - 1) g, \
           (VALUES (1, 'opened'), (2, 'merged')) e(i, kind)",
            p = id("p", &format!("g % {PROJECTS}")),
            cr = id("cr", "g"),
            actor = person("g")
        ),
        w,
        &[scale.pull_requests],
    )
    .await;

    // 100 reverts, then 10 reverts of those reverts (a tenth in the second workspace): pull
    // request `g + half` takes back `g`, and `g + half + step` takes back `g + half`.
    let reverts = scale.pull_requests / 50;
    // Both offsets are multiples of `PROJECTS`, so a pair stays inside one project.
    let half = scale.pull_requests / 2 / PROJECTS * PROJECTS;
    let step = scale.pull_requests * 2 / 25 / PROJECTS * PROJECTS;
    run(
        c,
        format!(
            "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
         SELECT {a}, {b}, {p} FROM generate_series(0, $2::bigint - 1) g",
            a = id("cr", &format!("g + {half}")),
            b = id("cr", "g"),
            p = id("p", &format!("g % {PROJECTS}"))
        ),
        w,
        &[reverts],
    )
    .await;
    run(
        c,
        format!(
            "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
         SELECT {a}, {b}, {p} FROM generate_series(0, $2::bigint - 1) g",
            a = id("cr", &format!("g + {half} + {step}")),
            b = id("cr", &format!("g + {half}")),
            p = id("p", &format!("g % {PROJECTS}"))
        ),
        w,
        &[reverts / 10],
    )
    .await;

    // Releases `1..=releases` per project; release `k` holds the first `10 k` pull requests.
    run(
        c,
        format!(
            "INSERT INTO dbt.releases (id, project_id, number, sha, dbt_version, change_requests, \
           source, created_at) \
         SELECT {r}, {p}, k, left(md5('r' || p || '-' || k) || md5('r2' || k), 40), '1.10', \
           ARRAY(SELECT generate_series((k - 1) * 10 + 1, k * 10))::int[], 'ci', \
           timestamptz '2026-01-01' + make_interval(hours => (k * 10 * {PROJECTS})::int) \
         FROM generate_series(0, {PROJECTS} - 1) p, generate_series(1, $2::bigint) k",
            r = id("r", "p * 1000 + k"),
            p = id("p", "p")
        ),
        w,
        &[releases],
    )
    .await;
    run(c, format!(
        "INSERT INTO dbt.release_contents (release_id, project_id, change_requests, state, computed_at) \
         SELECT {r}, {p}, \
           ARRAY(SELECT {cr} FROM generate_series(0, LEAST(k * 10, $3::bigint) - 1) i ORDER BY i), \
           'ready', now() \
         FROM generate_series(0, {PROJECTS} - 1) p, generate_series(1, $2::bigint) k",
        r = id("r", "p * 1000 + k"), p = id("p", "p"),
        cr = id("cr", &format!("i * {PROJECTS} + p"))), w, &[releases, per_project]).await;

    // Deployments: production went through every release up to `releases - 5` and runs it;
    // staging_a runs `releases - 2`; staging_b's first deployment is the newest release.
    run(c, format!(
        "INSERT INTO dbt.deployments (id, project_id, environment_id, release_id, from_release_id, \
           kind, status, requested_by, requested_at, started_at, finished_at) \
         SELECT {d}, {p}, {e}, {r}, CASE WHEN k > 1 THEN {prev} END, 'promote', \
           CASE WHEN k = $2 - 5 THEN 'active' ELSE 'superseded' END, {who}, t.at, t.at, t.at \
         FROM generate_series(0, {PROJECTS} - 1) p, generate_series(1, $2::bigint - 5) k, \
           LATERAL (SELECT timestamptz '2026-02-01' + make_interval(hours => (k * 10)::int) AS at) t",
        d = id("d", "p * 10000 + k"), p = id("p", "p"), e = id("e", "p * 10"),
        r = id("r", "p * 1000 + k"), prev = id("r", "p * 1000 + k - 1"), who = person("k")),
        w, &[releases]).await;
    run(
        c,
        format!(
        "INSERT INTO dbt.deployments (id, project_id, environment_id, release_id, kind, status, \
           requested_by, requested_at, started_at, finished_at) \
         SELECT {d}, {p}, {e}, {r}, 'promote', 'active', {who}, t.at, t.at, t.at \
         FROM generate_series(0, {PROJECTS} - 1) p, (VALUES (1, 2), (2, 0)) s(i, behind), \
           LATERAL (SELECT timestamptz '2026-03-01' + make_interval(hours => (s.i)::int) AS at) t \
         WHERE $2::bigint > 0",
        d = id("d", "p * 10000 + 9000 + s.i"), p = id("p", "p"), e = id("e", "p * 10 + s.i"),
        r = id("r", "p * 1000 + $2 - s.behind"), who = person("p")),
        w,
        &[releases],
    )
    .await;
    run(c,
        "UPDATE dbt.environments e SET release_id = d.release_id FROM dbt.deployments d, dbt.projects p \
         WHERE d.environment_id = e.id AND d.status = 'active' AND p.id = e.project_id \
           AND p.workspace_id = $1".into(), w, &[]).await;

    run(
        c,
        "INSERT INTO dbt.plan_workspaces (workspace_id, last_number) VALUES ($1, $2)".into(),
        w,
        &[n],
    )
    .await;
    run(
        c,
        format!(
            "INSERT INTO dbt.plan_milestones (id, workspace_id, title, due_date) \
         SELECT {m}, $1, 'Milestone ' || g, date '2026-01-01' + (g * 7)::int \
         FROM generate_series(1, $2::bigint) g",
            m = id("m", "g")
        ),
        w,
        &[milestones],
    )
    .await;
    run(
        c,
        format!(
            "INSERT INTO dbt.plan_labels (id, workspace_id, name, color) \
         SELECT {l}, $1, 'label-' || g, \
           (ARRAY['gray','red','orange','yellow','green','teal','blue','purple'])[1 + g % 8] \
         FROM generate_series(1, $2::bigint) g",
            l = id("l", "g")
        ),
        w,
        &[labels],
    )
    .await;

    // Issues: tops, then the second level under tops 2.., then leaves: the first `big` of them
    // under #1, the rest under the second level.
    let parent = format!(
        "CASE WHEN g <= {top} THEN NULL \
              WHEN g <= {top} + {mid} THEN 2 + (g - {top} - 1) % ({top} - 1) \
              WHEN g <= {top} + {mid} + {big} THEN 1 \
              ELSE {top} + 1 + (g - {top} - {mid} - {big} - 1) % {mid} END"
    );
    run(c, format!(
        "INSERT INTO dbt.plan_issues (id, workspace_id, number, parent_id, type, title, description, \
           status, close_reason, closed_at, closed_by, milestone_id, created_by, created_at, updated_at) \
         SELECT {i}, $1, g, CASE WHEN x.parent IS NOT NULL THEN {pid} END, \
           (ARRAY['bug','feature','task',NULL])[1 + g % 4], \
           (ARRAY['Fix','Add','Check','Improve','Remove'])[1 + g % 5] || ' ' || \
             (ARRAY['freshness','schedule','tests','contract','backfill','docs','alerts'])[1 + g % 7] \
             || ' of model orders_' || g, \
           repeat('What is wrong, what is expected and how to see it. ', 4), \
           CASE WHEN g % 10 < 3 THEN 'done' \
                ELSE (ARRAY['todo','in_progress','in_review'])[1 + g % 3] END, \
           CASE WHEN g % 10 < 3 THEN 'completed' END, \
           CASE WHEN g % 10 < 3 THEN t.at + interval '3 days' END, \
           CASE WHEN g % 10 < 3 THEN {closer} END, \
           CASE WHEN g % 5 < 3 THEN {m} END, {author}, t.at, \
           t.at + make_interval(mins => (g::int * 7919) % 100000) \
         FROM generate_series(1, $2::bigint) g, \
           LATERAL (SELECT {parent} AS parent) x, \
           LATERAL (SELECT timestamptz '2026-01-01' + make_interval(mins => g::int * 11) AS at) t \
         ORDER BY g",
        i = id("i", "g"), pid = id("i", "x.parent"), closer = person("g + 2"),
        m = id("m", &format!("1 + g % {milestones}")), author = person("g")), w, &[n]).await;
    // 0 to 4 labels and 0 to 2 assignees per issue.
    run(
        c,
        format!(
            "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
         SELECT {i}, {l}, $1 FROM generate_series(1, $2::bigint) g, \
           LATERAL generate_series(0, g % 5 - 1) k",
            i = id("i", "g"),
            l = id("l", &format!("1 + (g + k) % {labels}"))
        ),
        w,
        &[n],
    )
    .await;
    run(
        c,
        format!(
            "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) \
         SELECT {i}, {u}, $1 FROM generate_series(1, $2::bigint) g, \
           LATERAL generate_series(0, g % 3 - 1) k",
            i = id("i", "g"),
            u = person("g / 3 + k")
        ),
        w,
        &[n],
    )
    .await;

    // 60 % of the issues (`g % 5 < 3`) have a pull request; the first 200 of them (a tenth in
    // the second workspace) have three. Links take the pull requests in turn.
    let three = n / 50;
    run(c, format!(
        "INSERT INTO dbt.plan_links (issue_id, change_request_id, project_id, workspace_id, source) \
         SELECT {i}, {cr}, {p}, $1, 'description' FROM ( \
           SELECT g, (row_number() OVER (ORDER BY g, k) - 1) % $3::bigint AS pr \
           FROM (SELECT g, row_number() OVER (ORDER BY g) AS nth \
                 FROM generate_series(1, $2::bigint) g WHERE g % 5 < 3) linked, \
             LATERAL generate_series(1, CASE WHEN nth <= {three} THEN 3 ELSE 1 END) k) l",
        i = id("i", "g"), cr = id("cr", "pr"), p = id("p", &format!("pr % {PROJECTS}"))),
        w, &[n, scale.pull_requests]).await;

    // Five timeline entries per issue: three events and two comments.
    run(c, format!(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, actor, event, data, body_md, created_at) \
         SELECT {i}, $1, e.kind, {actor}, e.event, \
           CASE e.event WHEN 'status_changed' THEN jsonb_build_object('from', 'todo', 'to', 'in_progress') \
                        WHEN 'labeled' THEN jsonb_build_object('label_id', {l}) \
                        WHEN 'assigned' THEN jsonb_build_object('user_id', {u}) END, \
           CASE WHEN e.kind = 'comment' THEN repeat('I looked at this and here is what I found. ', 3) END, \
           timestamptz '2026-01-01' + make_interval(mins => g::int * 11 + e.i) \
         FROM generate_series(1, $2::bigint) g, \
           (VALUES (1, 'event', 'status_changed'), (2, 'event', 'labeled'), (3, 'comment', NULL), \
                   (4, 'event', 'assigned'), (5, 'comment', NULL)) e(i, kind, event)",
        i = id("i", "g"), actor = person("g + e.i"), l = id("l", &format!("1 + g % {labels}")),
        u = person("g")), w, &[n]).await;
    tx.commit().await.expect("commit seed");

    let projects =
        sqlx::query_scalar("SELECT id FROM dbt.projects WHERE workspace_id = $1 ORDER BY name")
            .bind(w)
            .fetch_all(&fx.db.pool)
            .await
            .expect("projects");
    Seeded { ws, projects }
}
