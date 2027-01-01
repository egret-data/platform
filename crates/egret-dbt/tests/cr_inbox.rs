//! P4.3-D: what the Home inbox says about change requests (review, host block, override, policy).

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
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
    Ctx { fx, pid, admin }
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
}

impl Ctx {
    async fn inbox(&self, who: &User) -> Vec<Value> {
        let (s, v) = self
            .fx
            .send_json("GET", "/inbox", Some(who), true, "{}")
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "change_request")
            .cloned()
            .collect()
    }
    fn statuses(items: &[Value]) -> Vec<String> {
        let mut v: Vec<String> = items
            .iter()
            .map(|i| i["status"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    }
}

#[tokio::test]
async fn the_author_hears_about_reviews_and_a_host_block_with_a_link_to_the_change_request() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let head = c.head(n).await;
    assert!(Ctx::statuses(&c.inbox(&au).await).is_empty());

    let rv = c.fx.member("ws_editor").await;
    let (s, r) = c.review(&rv, n, "approve", &head).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let items = c.inbox(&au).await;
    assert_eq!(Ctx::statuses(&items), ["approved"]);
    assert_eq!(
        items[0]["href"],
        json!(format!("/pipelines/{}/changes/{}/{n}", c.fx.slug, c.pid))
    );
    // The reviewer is not told about their own review.
    assert!(Ctx::statuses(&c.inbox(&rv).await).is_empty());

    let rv2 = c.fx.member("ws_editor").await;
    let (s, r) = c.review(&rv2, n, "request_changes", &head).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(Ctx::statuses(&c.inbox(&au).await), ["changes_requested"]);

    // A host that refuses the merge outranks the reviews.
    sqlx::query("UPDATE dbt.change_requests SET host_block_reason = 'needs 2 reviews' WHERE project_id = $1")
        .bind(Uuid::parse_str(&c.pid).unwrap())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(
        Ctx::statuses(&c.inbox(&au).await),
        ["merge_blocked_by_host"]
    );
    // Closed change requests leave the inbox.
    sqlx::query("UPDATE dbt.change_requests SET status = 'closed' WHERE project_id = $1")
        .bind(Uuid::parse_str(&c.pid).unwrap())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert!(c.inbox(&au).await.is_empty());
}

#[tokio::test]
async fn a_named_owner_is_asked_to_review_until_they_have() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let owner = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let head = c.head(n).await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc, errors, loaded_at) VALUES ($1, $2, '[]', now()) \
         ON CONFLICT (project_id) DO UPDATE SET doc = EXCLUDED.doc",
    )
    .bind(pid)
    .bind(json!({"owners": [{"paths": ["models/billing/**"], "owners": [format!("user:{}", owner.id)], "approvals": 1}]}))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let files = |p: &str| {
        json!([{"path": p, "status": "modified", "previous_path": null,
                                  "additions": 1, "deletions": 0, "too_large": false}])
    };
    for (path, expect) in [("models/other/a.sql", 0), ("models/billing/a.sql", 1)] {
        sqlx::query(
            "INSERT INTO dbt.cr_snapshots (cr_id, project_id, head_sha, files, verified) \
             SELECT id, project_id, head_sha, $2, true FROM dbt.change_requests WHERE project_id = $1 \
             ON CONFLICT (cr_id, head_sha) DO UPDATE SET files = EXCLUDED.files",
        )
        .bind(pid)
        .bind(files(path))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
        let items = c.inbox(&owner).await;
        assert_eq!(items.len(), expect, "{path}: {items:?}");
    }
    let items = c.inbox(&owner).await;
    assert_eq!(items[0]["status"], "needs_review");
    // The author is never asked; the owner is not asked again once they reviewed this head.
    assert!(c.inbox(&au).await.is_empty());
    let (s, r) = c.review(&owner, n, "approve", &head).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert!(c.inbox(&owner).await.is_empty());
}

#[tokio::test]
async fn an_unverified_file_list_does_not_rule_an_owner_out() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let owner = c.fx.member("ws_editor").await;
    c.open(&au, "feat-a").await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc, errors, loaded_at) VALUES ($1, $2, '[]', now()) \
         ON CONFLICT (project_id) DO UPDATE SET doc = EXCLUDED.doc",
    )
    .bind(pid)
    .bind(json!({"owners": [{"paths": ["models/billing/**"], "owners": [format!("user:{}", owner.id)], "approvals": 1}]}))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    // As a row written before the files were confirmed: no owned path in it.
    sqlx::query(
        "INSERT INTO dbt.cr_snapshots (cr_id, project_id, head_sha, files, verified) \
         SELECT id, project_id, head_sha, '[]'::jsonb, false \
           FROM dbt.change_requests WHERE project_id = $1",
    )
    .bind(pid)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let items = c.inbox(&owner).await;
    assert_eq!(Ctx::statuses(&items), ["needs_review"], "{items:?}");
    let title = items[0]["title"].as_str().unwrap();
    assert!(title.contains("may need your review"), "{title}");
    sqlx::query("UPDATE dbt.cr_snapshots SET verified = true")
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert!(c.inbox(&owner).await.is_empty());
}

#[tokio::test]
async fn an_override_and_a_broken_policy_go_to_the_policy_managers_only() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    sqlx::query(
        "UPDATE dbt.change_requests SET status = 'merged', merged_at = now(), \
                merge_override_reason = 'incident 4711, hotfix for billing' WHERE project_id = $1",
    )
    .bind(pid)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, errors, loaded_at) \
         VALUES ($1, '[{\"message\": \"x\", \"line\": 1}]', now()) \
         ON CONFLICT (project_id) DO UPDATE SET errors = EXCLUDED.errors",
    )
    .bind(pid)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let pa = c.fx.platform_admin().await;
    let seen = c.inbox(&pa).await;
    assert_eq!(
        Ctx::statuses(&seen),
        ["override_used", "policy_invalid"],
        "{seen:?}"
    );
    let ov = seen
        .iter()
        .find(|i| i["status"] == "override_used")
        .unwrap();
    assert_eq!(
        ov["href"],
        json!(format!("/pipelines/{}/changes/{}/{n}", c.fx.slug, c.pid))
    );
    let pi = seen
        .iter()
        .find(|i| i["status"] == "policy_invalid")
        .unwrap();
    assert_eq!(
        pi["href"],
        json!(format!("/pipelines/{}/projects/{}", c.fx.slug, c.pid))
    );
    // An editor holds no `dbt:policy:manage`.
    assert!(c.inbox(&au).await.is_empty());
}

#[tokio::test]
async fn an_override_names_the_pull_request_only_to_someone_who_can_read_them() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    sqlx::query(
        "UPDATE dbt.change_requests SET title = 'Secret Override Title', status = 'merged', \
                merged_at = now(), merge_override_reason = 'hotfix' WHERE project_id = $1",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    let manager = c.fx.member("dbt_policy_only").await;
    let items = c.inbox(&manager).await;
    assert_eq!(Ctx::statuses(&items), ["override_used"], "{items:?}");
    assert_eq!(
        items[0]["title"],
        json!(format!("#{n}: merged with the gate overridden")),
        "{items:?}"
    );
    assert!(!items[0].to_string().contains("Secret"), "{items:?}");

    let admin = c.fx.platform_admin().await;
    let items = c.inbox(&admin).await;
    assert_eq!(
        items[0]["title"],
        json!(format!(
            "#{n} Secret Override Title: merged with the gate overridden"
        )),
        "{items:?}"
    );
}

#[test]
fn the_api_document_says_which_rights_the_inbox_items_need() {
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let text = doc["paths"]["/api/ws/{workspace}/dbt/inbox"]["get"]["description"]
        .as_str()
        .expect("inbox description");
    assert!(
        text.contains("pull requests (`dbt:read` and `dbt:cr:read`"),
        "{text}"
    );
    assert!(
        text.contains("`override_used` and `policy_invalid` need `dbt:policy:manage`"),
        "{text}"
    );
}

#[tokio::test]
async fn pull_requests_are_not_listed_to_someone_who_cannot_read_them() {
    let c = setup().await;
    let au = c.fx.member("ws_editor").await;
    let n = c.open(&au, "feat-a").await;
    let head = c.head(n).await;
    let rv = c.fx.member("ws_editor").await;
    let (s, r) = c.review(&rv, n, "approve", &head).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(Ctx::statuses(&c.inbox(&au).await), ["approved"]);
    sqlx::query(
        "UPDATE access_grants SET role_id = (SELECT id FROM roles \
          WHERE scope = 'workspace' AND name = 'dbt_only_read') WHERE principal_id = $1",
    )
    .bind(au.id)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    assert!(c.inbox(&au).await.is_empty());
}
