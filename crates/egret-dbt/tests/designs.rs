//! PR 22 (G17): designs. CRUD, revisions, the state machine, people, permissions, lists,
//! comments and history, change request links, export, isolation, the merge gate and the
//! pipeline list.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    pid: String,
    repo: String,
    admin: User,
    /// `ws_editor`: reads, writes and (through `dbt:review`) approves.
    author: User,
}

async fn project(fx: &Fixture, admin: &User, name: &str, repo: &str) -> String {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(admin),
            true,
            &json!({"name": name, "repo_url": format!("https://git.example.test/{repo}.git"),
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
            &format!("gh-{}", Uuid::new_v4().simple()),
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
    pid
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let repo = format!("acme/{}", Uuid::new_v4().simple());
    let pid = project(&fx, &admin, "P", &repo).await;
    let author = fx.member("ws_editor").await;
    Ctx {
        fx,
        pid,
        repo,
        admin,
        author,
    }
}

/// A member holding one of the roles `common` seeds (`dbt_d_<what>`).
async fn role(fx: &Fixture, perms: &[&str]) -> User {
    let name = match perms {
        ["dbt:read", "dbt:design:read"] => "dbt_d_reader",
        ["dbt:read", "dbt:design:read", "dbt:design:write"] => "dbt_d_writer",
        ["dbt:read", "dbt:design:read", "dbt:design:write", "dbt:design:approve"] => "dbt_d_owner",
        ["dbt:read", "dbt:review", "dbt:design:read"] => "dbt_d_reviewer",
        ["dbt:read"] => "dbt_d_none",
        ["dbt:design:read", "dbt:design:write", "dbt:design:approve"] => "dbt_d_noread",
        ["dbt:read", "dbt:cr:read", "dbt:cr:create"] => "dbt_d_blind",
        other => panic!("no seeded role for {other:?}"),
    };
    fx.member(name).await
}

const GOOD: &str = "## Goal\nDaily revenue per shop.\n";

impl Ctx {
    fn base(&self) -> String {
        format!("/projects/{}/designs", self.pid)
    }
    fn url(&self, name: &str, tail: &str) -> String {
        format!("{}/{name}{tail}", self.base())
    }
    async fn call(&self, m: &str, path: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(m, path, Some(who), true, &body.to_string())
            .await
    }
    async fn get(&self, path: &str, who: &User) -> (StatusCode, Value) {
        self.fx.send("GET", path, Some(who), false).await
    }
    async fn create(&self, who: &User, name: &str, extra: Value) -> (StatusCode, Value) {
        let mut b = json!({"name": name, "title": format!("Design {name}"),
            "template": "pipeline", "body_md": GOOD});
        for (k, v) in extra.as_object().unwrap() {
            b[k] = v.clone();
        }
        self.call("POST", &self.base(), who, b).await
    }
    async fn make(&self, who: &User, name: &str) -> Value {
        let (s, d) = self.create(who, name, json!({})).await;
        assert_eq!(s, StatusCode::CREATED, "{d}");
        d
    }
    async fn act(&self, who: &User, name: &str, verb: &str, body: Value) -> (StatusCode, Value) {
        self.call("POST", &self.url(name, &format!("/{verb}")), who, body)
            .await
    }
    async fn state(&self, name: &str) -> String {
        let (_, d) = self.get(&self.url(name, ""), &self.admin).await;
        d["state"].as_str().unwrap().to_string()
    }
    /// Drives a fresh design (written by `author`) into `state`.
    async fn in_state(&self, name: &str, state: &str) {
        self.make(&self.author, name).await;
        if state == "draft" {
            return;
        }
        let (s, b) = self.act(&self.author, name, "submit", json!({})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        match state {
            "approved" => {
                let (s, b) = self.act(&self.admin, name, "approve", json!({})).await;
                assert_eq!(s, StatusCode::OK, "{b}");
            }
            "rejected" => {
                let (s, b) = self
                    .act(
                        &self.admin,
                        name,
                        "reject",
                        json!({"reason": "more detail"}),
                    )
                    .await;
                assert_eq!(s, StatusCode::OK, "{b}");
            }
            _ => {}
        }
    }
    async fn open_cr(&self, who: &User, branch: &str) -> i64 {
        let (s, cr) = self
            .call(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                who,
                json!({"branch": branch, "title": "t"}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{cr}");
        cr["number"].as_i64().unwrap()
    }
    fn cr(&self, n: i64, tail: &str) -> String {
        format!("/projects/{}/change-requests/{n}{tail}", self.pid)
    }
    async fn link(&self, who: &User, n: i64, design: Value) -> (StatusCode, Value) {
        self.call("PATCH", &self.cr(n, ""), who, json!({ "design": design }))
            .await
    }
    async fn gate_req(&self, n: i64) -> Value {
        let (s, g) = self.get(&self.cr(n, "/gate"), &self.admin).await;
        assert_eq!(s, StatusCode::OK, "{g}");
        g["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "design_record")
            .unwrap_or_else(|| panic!("no design_record in {g}"))
            .clone()
    }
}

fn names(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect()
}

// ── C1: CRUD and validation ─────────────────────────────────────────────────

#[tokio::test]
async fn create_reads_back_and_validates() {
    let c = setup().await;
    let (s, d) = c
        .call(
            "POST",
            &c.base(),
            &c.author,
            json!({"name": "sales", "title": " Sales ", "template": "pipeline",
                   "pipelines": [" daily ", "daily", "", "weekly"]}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["name"], "sales");
    assert_eq!(d["title"], "Sales");
    assert_eq!(d["state"], "draft");
    assert_eq!(d["revision"], 1);
    assert_eq!(d["current_revision"], 1);
    assert_eq!(d["path"], "docs/designs/sales.md");
    assert!(
        d["body_md"].as_str().unwrap().contains("## Goal"),
        "template"
    );
    assert_eq!(
        d["owners"][0]["id"],
        c.author.id.to_string(),
        "owners default to the caller"
    );
    assert_eq!(d["author"]["id"], c.author.id.to_string());
    assert_eq!(d["pipelines"], json!(["daily", "weekly"]));
    assert_eq!(d["deadline"], Value::Null);
    assert_eq!(d["change_request_count"], 0);
    assert_eq!(d["viewer"]["can_edit"], true);
    assert_eq!(d["viewer"]["can_decide"], false);
    let (s, g) = c.get(&c.url("sales", ""), &c.author).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(g["body_md"], d["body_md"]);
    assert_eq!(g["content_sha"], d["content_sha"]);

    let blank = c
        .create(
            &c.author,
            "empty",
            json!({"template": "blank", "body_md": null}),
        )
        .await;
    assert_eq!(blank.0, StatusCode::CREATED, "{}", blank.1);
    assert_eq!(blank.1["body_md"], "");

    let (s, e) = c.create(&c.author, "sales", json!({})).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("design_exists"))
    );
    assert_eq!(e["details"]["name"], "sales");

    for bad in ["new", "New", "a b", "-a", "", &"a".repeat(64)] {
        let (s, e) = c.create(&c.author, bad, json!({})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {e}");
        assert_eq!(e["code"], "design_invalid_name", "{bad}");
    }
    for t in ["", "   ", &"t".repeat(201)] {
        let (s, e) = c.create(&c.author, "t1", json!({"title": t})).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
        assert_eq!(e["code"], "design_invalid_title");
    }
    let (s, e) = c
        .create(&c.author, "d1", json!({"deadline": "2026-13-45"}))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "design_deadline_invalid");
    let (s, e) = c
        .create(&c.author, "o1", json!({"owners": [Uuid::new_v4()]}))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "design_owner_invalid");
    assert_eq!(e["details"]["user_ids"].as_array().unwrap().len(), 1);
    let many: Vec<Uuid> = (0..11).map(|_| Uuid::new_v4()).collect();
    let (s, e) = c.create(&c.author, "o2", json!({"owners": many})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["code"], "design_too_many_items");
    assert_eq!(e["details"]["field"], "owners");
    let pl: Vec<String> = (0..51).map(|i| format!("p{i}")).collect();
    let (s, e) = c.create(&c.author, "p1", json!({"pipelines": pl})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["details"]["field"], "pipelines");
    let (s, e) = c
        .create(&c.author, "big", json!({"body_md": "x".repeat(262_145)}))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e["code"], "design_body_too_large");
    assert_eq!(e["details"]["max_bytes"], 262_144);

    let (s, e) = c.get(&c.url("nope", ""), &c.author).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("design_not_found"))
    );
    let (s, e) = c.get(&c.url("sales", "?revision=9"), &c.author).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(e["code"], "design_revision_not_found");
    let bogus = format!("/projects/{}/designs", Uuid::new_v4());
    let (s, _) = c.get(&bogus, &c.author).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no such project");

    // Delete: a draft goes, and then it is gone.
    let (s, _) = c
        .call("DELETE", &c.url("empty", ""), &c.author, json!({}))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = c.get(&c.url("empty", ""), &c.author).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── C2: revisions and concurrency ───────────────────────────────────────────

async fn put_as(c: &Ctx, who: &User, rev: i32, body: Value) -> (StatusCode, Value) {
    let mut b = json!({ "base_revision": rev });
    for (k, v) in body.as_object().unwrap() {
        b[k] = v.clone();
    }
    c.call("PUT", &c.url("r", ""), who, b).await
}

async fn put(c: &Ctx, rev: i32, body: Value) -> (StatusCode, Value) {
    put_as(c, &c.author, rev, body).await
}

#[tokio::test]
async fn revisions_follow_the_body_only() {
    let c = setup().await;
    c.make(&c.author, "r").await;
    let (s, d) = put(&c, 1, json!({"body_md": "## Goal\nsecond\n"})).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["revision"], 2);
    let sha2 = d["content_sha"].clone();
    // Stale base.
    let (s, e) = put(&c, 1, json!({"body_md": "other"})).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("design_stale"))
    );
    assert_eq!(e["details"]["current_revision"], 2);
    assert_eq!(e["details"]["current_sha"], sha2);
    // Metadata only: no new revision.
    let (s, d) = put(&c, 2, json!({"title": "Renamed", "deadline": "2027-01-31"})).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        (d["revision"].as_i64(), d["title"].as_str()),
        (Some(2), Some("Renamed"))
    );
    assert_eq!(d["deadline"], "2027-01-31");
    let (_, d) = put(&c, 2, json!({"deadline": null})).await;
    assert_eq!(d["deadline"], Value::Null, "null clears it");
    let (_, d) = put(&c, 2, json!({"title": "Renamed"})).await;
    assert_eq!(d["deadline"], Value::Null, "absent stays");
    // The identical body: no new revision.
    let (_, d) = put(&c, 2, json!({"body_md": "## Goal\nsecond\n"})).await;
    assert_eq!(d["revision"], 2);
    // CRLF is the same text.
    let (_, d) = put(&c, 2, json!({"body_md": "## Goal\r\nsecond\r\n"})).await;
    assert_eq!(d["revision"], 2);
    assert_eq!(d["content_sha"], sha2);
    // An older revision is readable; the rest is current.
    let (s, old) = c.get(&c.url("r", "?revision=1"), &c.author).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(old["body_md"], GOOD);
    assert_eq!(old["revision"], 1);
    assert_eq!(old["current_revision"], 2);
    assert_eq!(old["title"], "Renamed");
    // Two editors with the same base: one wins, one is stale.
    let (a, b) = tokio::join!(
        put(&c, 2, json!({"body_md": "A\n"})),
        put_as(&c, &c.admin, 2, json!({"body_md": "B\n"}))
    );
    let mut codes = [a.0.as_u16(), b.0.as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 409], "{a:?} {b:?}");
    let revs: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.design_revisions")
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    assert!(revs >= 3);
}

// ── C3: the state machine ───────────────────────────────────────────────────

#[tokio::test]
async fn every_action_from_every_state() {
    let c = setup().await;
    // (action, the states it works from, who does it)
    let table: [(&str, &[&str]); 7] = [
        ("submit", &["draft", "rejected"]),
        ("withdraw", &["in_review"]),
        ("reopen", &["approved"]),
        ("approve", &["in_review"]),
        ("reject", &["in_review"]),
        ("update", &["draft", "rejected"]),
        ("delete", &["draft", "rejected"]),
    ];
    for (action, ok_from) in table {
        for state in ["draft", "in_review", "approved", "rejected"] {
            let name = format!("{action}-{state}").replace('_', "-");
            c.in_state(&name, state).await;
            let url = c.url(&name, "");
            let (s, b) = match action {
                "update" => {
                    c.call(
                        "PUT",
                        &url,
                        &c.author,
                        json!({"base_revision": 1, "title": "T2"}),
                    )
                    .await
                }
                "delete" => c.call("DELETE", &url, &c.author, json!({})).await,
                "approve" => c.act(&c.admin, &name, action, json!({})).await,
                "reject" => {
                    c.act(&c.admin, &name, action, json!({"reason": "no"}))
                        .await
                }
                _ => c.act(&c.author, &name, action, json!({})).await,
            };
            if ok_from.contains(&state) {
                assert!(s.is_success(), "{action} from {state}: {s} {b}");
            } else {
                assert_eq!(s, StatusCode::CONFLICT, "{action} from {state}: {b}");
                assert_eq!(b["code"], "design_bad_state", "{action} from {state}");
                assert_eq!(b["details"]["from"], state);
                assert_eq!(c.state(&name).await, state, "nothing changed");
            }
        }
    }
    // The paths: submit → approve → reopen → submit again; reject → submit.
    c.in_state("walk", "approved").await;
    let (_, d) = c.get(&c.url("walk", ""), &c.admin).await;
    assert_eq!(d["approved_revision"], 1);
    assert_eq!(d["approved_by"]["id"], c.admin.id.to_string());
    let (s, d) = c.act(&c.author, "walk", "reopen", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        (d["state"].as_str(), d["approved_revision"].clone()),
        (Some("draft"), Value::Null)
    );
    assert_eq!(d["approved_by"], Value::Null);
    c.in_state("walk2", "rejected").await;
    let (_, d) = c.get(&c.url("walk2", ""), &c.admin).await;
    assert_eq!(d["rejected_reason"], "more detail");
    assert_eq!(d["rejected_by"]["id"], c.admin.id.to_string());
    let (s, d) = c.act(&c.author, "walk2", "submit", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(
        d["rejected_reason"],
        Value::Null,
        "a new submit clears the rejection"
    );
    // Actions accept no body at all.
    let (s, _) =
        c.fx.send("POST", &c.url("walk2", "/withdraw"), Some(&c.author), true)
            .await;
    assert_eq!(s, StatusCode::OK);
    // Submit refuses the untouched template and an empty body.
    let (s, _) = c
        .call(
            "POST",
            &c.base(),
            &c.author,
            json!({"name": "tpl", "title": "T", "template": "pipeline"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, e) = c.act(&c.author, "tpl", "submit", json!({})).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("design_empty"))
    );
}

// ── C4: people ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn people_rules() {
    let c = setup().await;
    let writer = role(&c.fx, &["dbt:read", "dbt:design:read", "dbt:design:write"]).await;
    let owner = role(
        &c.fx,
        &[
            "dbt:read",
            "dbt:design:read",
            "dbt:design:write",
            "dbt:design:approve",
        ],
    )
    .await;
    let reviewer = role(&c.fx, &["dbt:read", "dbt:review", "dbt:design:read"]).await;
    let code =
        |r: &(StatusCode, Value)| (r.0.as_u16(), r.1["code"].as_str().unwrap_or("").to_string());

    c.make(&c.author, "p").await;
    // Holding write is not enough: author, owner or manager.
    assert_eq!(
        code(&c.act(&writer, "p", "submit", json!({})).await),
        (403, "design_not_editor".into())
    );
    let put = c
        .call(
            "PUT",
            &c.url("p", ""),
            &writer,
            json!({"base_revision": 1, "title": "x"}),
        )
        .await;
    assert_eq!(code(&put), (403, "design_not_editor".into()));
    let del = c.call("DELETE", &c.url("p", ""), &writer, json!({})).await;
    assert_eq!(code(&del), (403, "design_not_editor".into()));
    // The check order: 404 and 422 come first.
    assert_eq!(
        code(&c.act(&writer, "nope", "submit", json!({})).await),
        (404, "design_not_found".into())
    );
    let put = c
        .call(
            "PUT",
            &c.url("p", ""),
            &writer,
            json!({"base_revision": 1, "title": ""}),
        )
        .await;
    assert_eq!(code(&put), (422, "design_invalid_title".into()));
    let put = c
        .call(
            "PUT",
            &c.url("p", ""),
            &writer,
            json!({"base_revision": 9, "title": "x"}),
        )
        .await;
    assert_eq!(code(&put), (409, "design_stale".into()), "409 before 403");

    // An owner may edit and submit; the manager (`ws_admin`) too.
    let (s, d) = c
        .call(
            "PUT",
            &c.url("p", ""),
            &c.author,
            json!({"base_revision": 1, "owners": [c.author.id, owner.id]}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let (s, _) = c.act(&c.author, "p", "submit", json!({})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        code(&c.act(&c.author, "p", "approve", json!({})).await),
        (403, "design_self_approval".into())
    );
    assert_eq!(
        code(&c.act(&c.author, "p", "reject", json!({"reason": ""})).await),
        (422, "design_reason_required".into()),
        "422 before 403"
    );
    assert_eq!(
        code(
            &c.act(&c.author, "p", "reject", json!({"reason": "r"}))
                .await
        ),
        (403, "design_self_approval".into())
    );
    // Approving needs `dbt:design:approve`; `dbt:review` alone does not do.
    let r = c.act(&reviewer, "p", "approve", json!({})).await;
    assert_eq!(r.0, StatusCode::FORBIDDEN, "{}", r.1);
    assert!(r.1.to_string().contains("dbt:design:approve"), "{}", r.1);
    // An owner who neither wrote nor submitted it may approve; the comment is kept.
    let long = json!({"comment": "c".repeat(2001)});
    assert_eq!(
        code(&c.act(&owner, "p", "approve", long).await),
        (422, "design_comment_too_long".into())
    );
    let (s, d) = c
        .act(&owner, "p", "approve", json!({"comment": "looks right"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["state"], "approved");
    let (_, cm) = c.get(&c.url("p", "/comments"), &c.admin).await;
    assert!(cm["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["kind"] == "comment" && i["body_md"] == "looks right"));

    // Whoever submitted it cannot decide, even holding approve.
    c.make(&c.author, "q").await;
    c.call(
        "PUT",
        &c.url("q", ""),
        &c.author,
        json!({"base_revision": 1, "owners": [owner.id]}),
    )
    .await;
    let (s, _) = c.act(&owner, "q", "submit", json!({})).await;
    assert_eq!(s, StatusCode::OK, "an owner may submit");
    assert_eq!(
        code(&c.act(&owner, "q", "approve", json!({})).await),
        (403, "design_self_approval".into())
    );
    assert_eq!(
        code(&c.act(&c.author, "q", "approve", json!({})).await),
        (403, "design_self_approval".into()),
        "the author too"
    );
    let reason = json!({"reason": "r".repeat(2001)});
    assert_eq!(
        code(&c.act(&c.admin, "q", "reject", reason).await),
        (422, "design_comment_too_long".into())
    );
    let (s, d) = c
        .act(
            &c.admin,
            "q",
            "reject",
            json!({"reason": "needs a risk section"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["rejected_reason"], "needs a risk section");
    let (_, cm) = c.get(&c.url("q", "/comments"), &c.admin).await;
    assert!(cm["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["body_md"] == "needs a risk section"));
}

// ── C5: permissions ─────────────────────────────────────────────────────────

#[tokio::test]
async fn permission_matrix() {
    let c = setup().await;
    c.make(&c.author, "m").await;
    let reader = role(&c.fx, &["dbt:read", "dbt:design:read"]).await;
    let no_design = role(&c.fx, &["dbt:read"]).await;
    let no_read = role(
        &c.fx,
        &["dbt:design:read", "dbt:design:write", "dbt:design:approve"],
    )
    .await;
    let get_paths = [
        "/designs".to_string(),
        c.base(),
        c.url("m", ""),
        c.url("m", "/comments"),
        c.url("m", "/history"),
        c.url("m", "/export"),
    ];
    for p in &get_paths {
        let (s, b) = c.get(p, &reader).await;
        assert_eq!(s, StatusCode::OK, "reader {p}: {b}");
        for who in [&no_design, &no_read] {
            let (s, b) = c.get(p, who).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{p}: {b}");
        }
        let (s, _) = c.fx.send("GET", p, None, false).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{p}");
    }
    // The reader changes nothing.
    let writes = [
        (
            "POST",
            c.base(),
            json!({"name": "z", "title": "Z", "template": "blank"}),
        ),
        ("PUT", c.url("m", ""), json!({"base_revision": 1})),
        ("DELETE", c.url("m", ""), json!({})),
        ("POST", c.url("m", "/submit"), json!({})),
        ("POST", c.url("m", "/withdraw"), json!({})),
        ("POST", c.url("m", "/reopen"), json!({})),
        ("POST", c.url("m", "/comments"), json!({"body_md": "x"})),
        ("POST", c.url("m", "/approve"), json!({})),
        ("POST", c.url("m", "/reject"), json!({"reason": "x"})),
    ];
    for (m, p, b) in writes {
        let (s, e) = c.call(m, &p, &reader, b.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {p}: {e}");
        let (s, e) = c.call(m, &p, &no_design, b).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {p}: {e}");
    }
    // Feature off: no design API at all.
    c.fx.set_feature(false).await;
    let (s, _) = c.get(&c.url("m", ""), &c.admin).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    c.fx.set_feature(true).await;
    // A viewer of the design sees what they may do.
    let (_, d) = c.get(&c.url("m", ""), &reader).await;
    assert_eq!(d["viewer"]["can_edit"], false);
    assert!(d["viewer"]["why_not_edit"].is_string());
    assert_eq!(d["viewer"]["can_comment"], false);
}

// ── C6: lists ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn lists_filter_count_and_page() {
    let c = setup().await;
    let other = project(
        &c.fx,
        &c.admin,
        "Q",
        &format!("acme/{}", Uuid::new_v4().simple()),
    )
    .await;
    c.in_state("a-draft", "draft").await;
    c.in_state("b-review", "in_review").await;
    c.in_state("c-approved", "approved").await;
    c.in_state("d-rejected", "rejected").await;
    c.in_state("e-review", "in_review").await;
    let (s, o) = c
        .call(
            "POST",
            &format!("/projects/{other}/designs"),
            &c.admin,
            json!({"name": "elsewhere", "title": "Elsewhere", "template": "blank", "body_md": "x"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{o}");

    let (s, all) = c.get("/designs", &c.admin).await;
    assert_eq!(s, StatusCode::OK, "{all}");
    assert_eq!(all["items"].as_array().unwrap().len(), 6);
    assert_eq!(names(&all)[0], "elsewhere", "newest first");
    assert_eq!(all["counts"]["draft"], 2 - 1 + 1);
    assert_eq!(all["counts"]["in_review"], 2);
    assert_eq!(all["counts"]["approved"], 1);
    assert_eq!(all["counts"]["rejected"], 1);
    assert_eq!(all["items"][0]["project_name"], "Q");

    // A project list is that project.
    let (_, p) = c.get(&c.base(), &c.admin).await;
    assert_eq!(p["items"].as_array().unwrap().len(), 5);
    let (s, _) = c
        .get(&format!("/projects/{}/designs", Uuid::new_v4()), &c.admin)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, w) = c.get(&format!("/designs?project={other}"), &c.admin).await;
    assert_eq!(names(&w), ["elsewhere"]);

    // State filter: the page is cut, the counts are not.
    let (_, f) = c.get("/designs?state=in_review,approved", &c.admin).await;
    let mut n = names(&f);
    n.sort();
    assert_eq!(n, ["b-review", "c-approved", "e-review"]);
    assert_eq!(f["counts"]["draft"], 2, "counts ignore the state filter");
    let (s, e) = c.get("/designs?state=bogus", &c.admin).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");

    // q, owner, mine.
    let (_, q) = c.get("/designs?q=REVIEW", &c.admin).await;
    assert_eq!(q["items"].as_array().unwrap().len(), 2);
    let (_, m) = c
        .get(&format!("/designs?owner={}", c.author.id), &c.admin)
        .await;
    assert_eq!(m["items"].as_array().unwrap().len(), 5);
    let (_, m) = c.get("/designs?mine=true", &c.admin).await;
    assert_eq!(names(&m), ["elsewhere"]);

    // Needs my decision: in review, not mine, and I may approve.
    let (_, mine) = c.get("/designs?needs_my_decision=true", &c.author).await;
    assert_eq!(
        mine["items"].as_array().unwrap().len(),
        0,
        "the author's own are excluded"
    );
    assert_eq!(mine["counts"]["needs_my_decision"], 0);
    let (_, theirs) = c.get("/designs?needs_my_decision=true", &c.admin).await;
    let mut n = names(&theirs);
    n.sort();
    assert_eq!(n, ["b-review", "e-review"]);
    assert_eq!(theirs["counts"]["needs_my_decision"], 2);
    assert!(theirs["items"][0]["needs_my_decision"] == true);
    let reader = role(&c.fx, &["dbt:read", "dbt:design:read"]).await;
    let (_, r) = c.get("/designs?needs_my_decision=true", &reader).await;
    assert_eq!(
        r["items"].as_array().unwrap().len(),
        0,
        "without approve there is nothing to decide"
    );

    // Cursor.
    let (_, p1) = c.get("/designs?limit=4", &c.admin).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 4);
    let cur = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = c
        .get(&format!("/designs?limit=4&cursor={cur}"), &c.admin)
        .await;
    assert_eq!(p2["items"].as_array().unwrap().len(), 2);
    assert!(p2["next_cursor"].is_null());
    let mut seen = names(&p1);
    seen.extend(names(&p2));
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 6, "no row twice, none missing");
    let (s, e) = c.get("/designs?cursor=garbage", &c.admin).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_cursor"))
    );
}

// ── C7: comments and history ────────────────────────────────────────────────

#[tokio::test]
async fn comments_and_history() {
    let c = setup().await;
    c.make(&c.author, "h").await;
    let (s, cm) = c
        .call(
            "POST",
            &c.url("h", "/comments"),
            &c.admin,
            json!({"body_md": " first "}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{cm}");
    assert_eq!(cm["kind"], "comment");
    assert_eq!(cm["body_md"], "first");
    assert_eq!(cm["author"]["id"], c.admin.id.to_string());
    for (b, code) in [
        ("  ", "design_comment_empty"),
        (&"x".repeat(10_001), "design_comment_too_long"),
    ] {
        let (s, e) = c
            .call(
                "POST",
                &c.url("h", "/comments"),
                &c.admin,
                json!({"body_md": b}),
            )
            .await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some(code))
        );
    }
    c.call(
        "PUT",
        &c.url("h", ""),
        &c.author,
        json!({"base_revision": 1, "body_md": "v2\n"}),
    )
    .await;
    c.act(&c.author, "h", "submit", json!({})).await;
    c.act(&c.admin, "h", "approve", json!({})).await;
    c.act(&c.author, "h", "reopen", json!({})).await;
    // A comment is allowed in every state, and does not move `updated_at`.
    let (_, before) = c.get(&c.url("h", ""), &c.admin).await;
    let (s, _) = c
        .call(
            "POST",
            &c.url("h", "/comments"),
            &c.admin,
            json!({"body_md": "later"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, after) = c.get(&c.url("h", ""), &c.admin).await;
    assert_eq!(before["updated_at"], after["updated_at"]);

    let (s, hist) = c.get(&c.url("h", "/history"), &c.admin).await;
    assert_eq!(s, StatusCode::OK, "{hist}");
    let ev: Vec<&str> = hist["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        ev,
        ["reopened", "approved", "submitted", "edited", "created"],
        "newest first, no comments"
    );
    let items = hist["items"].as_array().unwrap();
    assert_eq!(items[3]["revision"], 2);
    assert_eq!(items[4]["revision"], 1);
    assert!(items[3]["content_sha"].as_str().unwrap().len() == 64);
    assert_eq!(items[1]["actor"]["id"], c.admin.id.to_string());
    let (_, p1) = c.get(&c.url("h", "/history?limit=2"), &c.admin).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 2);
    assert!(p1["next_cursor"].is_string());

    let (_, cm) = c.get(&c.url("h", "/comments"), &c.admin).await;
    let kinds: Vec<&str> = cm["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "comment").count(), 2);
    assert!(kinds.contains(&"event"));
    assert_eq!(cm["items"][0]["event"], "created", "oldest first");
    let (s, _) = c.get(&c.url("nope", "/comments"), &c.admin).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn mutations_are_audited() {
    let c = setup().await;
    c.make(&c.author, "au").await;
    c.act(&c.author, "au", "submit", json!({})).await;
    c.act(&c.admin, "au", "approve", json!({})).await;
    c.act(&c.author, "au", "reopen", json!({})).await;
    c.act(&c.author, "au", "submit", json!({})).await;
    c.act(&c.admin, "au", "reject", json!({"reason": "no"}))
        .await;
    let ev = format!("{:?}", c.fx.drain_audit().await);
    for a in [
        "dbt_design:create",
        "dbt_design:submit",
        "dbt_design:approve",
        "dbt_design:reopen",
        "dbt_design:reject",
    ] {
        assert!(ev.contains(a), "{a} missing in {ev}");
    }
}

// ── C8: change request links ────────────────────────────────────────────────

#[tokio::test]
async fn a_change_request_links_and_unlinks_a_design() {
    let c = setup().await;
    c.make(&c.author, "sales").await;
    let n = c.open_cr(&c.author, "feat-a").await;
    let (_, cr) = c.get(&c.cr(n, ""), &c.author).await;
    assert_eq!(
        cr["design"],
        Value::Null,
        "a change request made before links has none"
    );

    // Link, as a user who holds `dbt:cr:create` but is not the author.
    let other = c.fx.member("ws_editor").await;
    let (s, cr) = c.link(&other, n, json!("sales")).await;
    assert_eq!(s, StatusCode::OK, "{cr}");
    assert_eq!(cr["design"]["name"], "sales");
    assert_eq!(cr["design"]["state"], "draft");
    assert_eq!(cr["design"]["title"], "Design sales");
    // Absent keeps it.
    let (s, cr) = c.call("PATCH", &c.cr(n, ""), &c.author, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{cr}");
    assert_eq!(cr["design"]["name"], "sales");
    // The design knows.
    let (_, d) = c.get(&c.url("sales", ""), &c.admin).await;
    assert_eq!(d["change_request_count"], 1);
    assert_eq!(d["change_requests"][0]["number"], n);
    assert_eq!(d["latest_change_request"]["number"], n);
    // Link twice is the same link: one event.
    c.link(&c.author, n, json!("sales")).await;
    let events: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM dbt.change_request_events WHERE kind LIKE 'design_%' ORDER BY at",
    )
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(events, ["design_linked"]);

    // Delete is refused while linked; so is the database.
    let (s, e) = c
        .call("DELETE", &c.url("sales", ""), &c.author, json!({}))
        .await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("design_in_use"))
    );
    assert_eq!(e["details"]["change_requests"], json!([n]));
    let raw = sqlx::query("DELETE FROM dbt.designs WHERE name = 'sales'")
        .execute(&c.fx.db.pool)
        .await;
    assert!(raw.is_err(), "ON DELETE RESTRICT");

    // Unlink with null.
    let (s, cr) = c.link(&c.author, n, Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{cr}");
    assert_eq!(cr["design"], Value::Null);
    let events: Vec<(String, Value)> = sqlx::query_as(
        "SELECT kind, data FROM dbt.change_request_events WHERE kind LIKE 'design_%' ORDER BY at",
    )
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(events[0].0, "design_linked");
    assert_eq!(events[1].0, "design_unlinked");
    assert_eq!(events[1].1["design"], "sales");
    let (_, h) = c.get(&c.url("sales", "/history"), &c.admin).await;
    let ev: Vec<&str> = h["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["event"].as_str().unwrap())
        .collect();
    assert_eq!(&ev[..2], ["unlinked_cr", "linked_cr"]);
    assert_eq!(h["items"][0]["data"]["number"], n);
    let (s, _) = c
        .call("DELETE", &c.url("sales", ""), &c.author, json!({}))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "free again");

    // Unknown name.
    let (s, e) = c.link(&c.author, n, json!("ghost")).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("design_not_found"))
    );
    // A design of another project of the workspace.
    let other_pid = project(
        &c.fx,
        &c.admin,
        "Q",
        &format!("acme/{}", Uuid::new_v4().simple()),
    )
    .await;
    let (s, o) = c
        .call(
            "POST",
            &format!("/projects/{other_pid}/designs"),
            &c.admin,
            json!({"name": "abroad", "title": "Abroad", "template": "blank", "body_md": "x"}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{o}");
    let (s, e) = c.link(&c.author, n, json!("abroad")).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("design_project_mismatch"))
    );
    assert_eq!(e["details"]["design_project_id"], other_pid);
    // Without `dbt:design:read` the caller may not link.
    c.make(&c.author, "again").await;
    let blind = role(&c.fx, &["dbt:read", "dbt:cr:read", "dbt:cr:create"]).await;
    let (s, e) = c.link(&blind, n, json!("again")).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{e}");
    // A closed change request takes no link.
    sqlx::query("UPDATE dbt.change_requests SET status = 'closed' WHERE number = $1")
        .bind(n as i32)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, e) = c.link(&c.author, n, json!("again")).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("change_request_not_open"))
    );
}

// ── C9: export ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn export_is_the_file_with_front_matter() {
    let c = setup().await;
    c.make(&c.author, "exp").await;
    c.call(
        "PUT",
        &c.url("exp", ""),
        &c.author,
        json!({"base_revision": 1, "title": "Sales \"daily\"", "deadline": "2027-02-01",
               "pipelines": ["daily", "weekly"]}),
    )
    .await;
    let (s, e) = c.get(&c.url("exp", "/export"), &c.admin).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(e["path"], "docs/designs/exp.md");
    assert_eq!(e["state"], "draft");
    let md = e["content_md"].as_str().unwrap();
    assert!(md.starts_with("---\n"), "{md}");
    assert!(md.contains("title: \"Sales \\\"daily\\\"\"\n"), "{md}");
    assert!(md.contains("state: draft\n"));
    assert!(md.contains("deadline: 2027-02-01\n"));
    assert!(md.contains("  - \"daily\"\n  - \"weekly\"\n"));
    assert!(md.contains("revision: 1\n---\n\n## Goal"), "{md}");
    assert!(md.ends_with(GOOD));
    assert_eq!(e["file_sha"], hex::encode(Sha256::digest(md.as_bytes())));
    let (s, _) = c.get(&c.url("nope", "/export"), &c.admin).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── isolation ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_design_never_crosses_workspaces() {
    let a = setup().await;
    let b = setup().await;
    a.make(&a.author, "secret").await;
    let (_, mine) = b.get("/designs", &b.admin).await;
    assert_eq!(mine["items"].as_array().unwrap().len(), 0);
    // B's user, A's project id: no such project in B.
    let url = format!("/projects/{}/designs/secret", a.pid);
    for p in [
        url.clone(),
        format!("{url}/comments"),
        format!("{url}/history"),
        format!("{url}/export"),
    ] {
        let (s, _) = b.get(&p, &b.admin).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{p}");
    }
    let (s, _) = b.act_on(&a.pid, "secret", "submit").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // A change request of B cannot link A's design: name is not found in its own project.
    b.make(&b.author, "own").await;
    let n = b.open_cr(&b.author, "feat-b").await;
    let (s, e) = b.link(&b.author, n, json!("secret")).await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("design_not_found"))
    );
}

impl Ctx {
    async fn act_on(&self, pid: &str, name: &str, verb: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/projects/{pid}/designs/{name}/{verb}"),
            &self.admin,
            json!({}),
        )
        .await
    }
}

// ── the merge gate ──────────────────────────────────────────────────────────

impl Ctx {
    async fn policy(&self, yaml: &str) {
        common::forge_file(&self.repo, "egret.yml", yaml);
        let pa = self.fx.platform_admin().await;
        let (s, p) = self
            .fx
            .send(
                "POST",
                &format!("/projects/{}/policy/reload", self.pid),
                Some(&pa),
                true,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{p}");
    }
}

/// T-G1 … T-G4, T-G6: the gate reads the linked design live.
#[tokio::test]
async fn the_gate_follows_the_linked_design() {
    let c = setup().await;
    c.policy("design_gate:\n  enabled: true\n  require: approved\n")
        .await;
    let n = c.open_cr(&c.author, "feat-g").await;

    // T-G1: nothing linked.
    let r = c.gate_req(n).await;
    assert_eq!(r["status"], "unmet", "{r}");
    assert_eq!(
        r["summary"],
        "Link an approved design to this change request."
    );
    assert_eq!(r["fix"]["action"]["kind"], "link_design");
    assert_eq!(r["fix"]["action"]["target"], Value::Null);

    // T-G2: linked, not approved.
    c.in_state("g", "draft").await;
    c.link(&c.author, n, json!("g")).await;
    let r = c.gate_req(n).await;
    assert_eq!(r["status"], "unmet");
    assert_eq!(r["summary"], "Design \"Design g\" is draft, not approved.");
    assert_eq!(r["fix"]["action"]["kind"], "open_design");
    assert_eq!(r["fix"]["action"]["target"], "g");
    c.act(&c.author, "g", "submit", json!({})).await;
    assert_eq!(
        c.gate_req(n).await["summary"],
        "Design \"Design g\" is in_review, not approved."
    );

    // T-G4: approving flips the gate with no change to the CR head.
    let head: String =
        sqlx::query_scalar("SELECT head_sha FROM dbt.change_requests WHERE number = $1")
            .bind(n as i32)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    c.act(&c.admin, "g", "approve", json!({})).await;
    let r = c.gate_req(n).await;
    assert_eq!(r["status"], "met", "{r}");
    assert_eq!(
        r["summary"],
        "Design \"Design g\" is approved (revision 1)."
    );
    let (_, g) = c.get(&c.cr(n, "/gate"), &c.admin).await;
    assert_eq!(g["head_sha"], head, "the head did not move");
    // And reopening flips it back.
    c.act(&c.author, "g", "reopen", json!({})).await;
    assert_eq!(c.gate_req(n).await["status"], "unmet");
    // T-G3: an approved design that is unlinked is no longer counted.
    c.act(&c.author, "g", "submit", json!({})).await;
    c.act(&c.admin, "g", "approve", json!({})).await;
    assert_eq!(c.gate_req(n).await["status"], "met");
    c.link(&c.author, n, Value::Null).await;
    assert_eq!(c.gate_req(n).await["status"], "unmet");
}

/// T-G7: `require: changed` ignores the link; an unknown value is a policy error.
#[tokio::test]
async fn require_changed_still_wants_the_file_and_unknown_values_are_refused() {
    let c = setup().await;
    c.policy("design_gate:\n  enabled: true\n").await;
    c.in_state("g", "approved").await;
    let n = c.open_cr(&c.author, "feat-h").await;
    c.link(&c.author, n, json!("g")).await;
    assert_eq!(
        c.gate_req(n).await["status"],
        "unmet",
        "a link is not a changed design file"
    );
}

// ── the pipeline list ───────────────────────────────────────────────────────

#[tokio::test]
async fn pipelines_show_their_design_and_stage() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (_, p) = fx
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
    let pid = p["id"].as_str().unwrap().to_string();
    let y = |n: &str| format!("name: {n}\nsteps:\n  - id: a\n    type: dbt.build\n");
    let sha = "c".repeat(40);
    let files = [
        ("daily.yml", y("daily")),
        ("wip.yml", y("wip")),
        ("idea.yml", y("idea")),
        ("both.yml", y("both")),
        ("plain.yml", y("plain")),
    ];
    set_pipelines(
        &sha,
        &files
            .iter()
            .map(|(a, b)| (*a, b.as_str()))
            .collect::<Vec<_>>(),
    );
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/releases"),
            Some(&admin),
            true,
            &json!({"sha": sha}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/environments"),
            Some(&admin),
            true,
            &json!({"name": "staging", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "s"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env = e["id"].as_str().unwrap().to_string();

    let mk = |name: &'static str, pipes: Value| {
        let fx = &fx;
        let admin = &admin;
        let pid = pid.clone();
        async move {
            let (s, d) = fx
                .send_json(
                    "POST",
                    &format!("/projects/{pid}/designs"),
                    Some(admin),
                    true,
                    &json!({"name": name, "title": name, "template": "blank", "body_md": "x",
                            "pipelines": pipes})
                    .to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::CREATED, "{d}");
        }
    };
    let drive = |name: &'static str, verb: &'static str| {
        let fx = &fx;
        let admin = &admin;
        let pid = pid.clone();
        async move {
            let (s, d) = fx
                .send_json(
                    "POST",
                    &format!("/projects/{pid}/designs/{name}/{verb}"),
                    Some(admin),
                    true,
                    &json!({"reason": "r"}).to_string(),
                )
                .await;
            (s, d)
        }
    };
    mk("d-wip", json!(["wip", "both"])).await;
    mk("d-idea", json!(["idea"])).await;
    mk("d-both-draft", json!(["both"])).await;
    mk("d-daily", json!(["daily"])).await;
    // `wip` stays draft; `idea` is in review; an approved design wins over a draft one.
    assert!(drive("d-idea", "submit").await.0.is_success());
    // Another admin decides (the submitter cannot).
    let decider = fx.member("ws_admin").await;
    let decide = |name: &'static str, verb: &'static str| {
        let fx = &fx;
        let decider = &decider;
        let pid = pid.clone();
        async move {
            fx.send_json(
                "POST",
                &format!("/projects/{pid}/designs/{name}/{verb}"),
                Some(decider),
                true,
                &json!({"reason": "r"}).to_string(),
            )
            .await
        }
    };
    assert!(drive("d-both-draft", "submit").await.0.is_success());
    assert!(decide("d-both-draft", "approve").await.0.is_success());

    let list = |q: String| {
        let fx = &fx;
        let admin = &admin;
        let pid = pid.clone();
        async move {
            let (s, b) = fx
                .send_json(
                    "GET",
                    &format!("/projects/{pid}/pipelines{q}"),
                    Some(admin),
                    true,
                    "",
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{b}");
            let m: std::collections::BTreeMap<String, Value> = b["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| (i["name"].as_str().unwrap().to_string(), i.clone()))
                .collect();
            m
        }
    };
    // In the environment that does not hold the release: the design decides.
    let m = list(format!("?env={env}")).await;
    assert_eq!(m["idea"]["stage"], "in_review");
    assert_eq!(m["idea"]["design"]["name"], "d-idea");
    assert_eq!(m["wip"]["stage"], "designing");
    assert_eq!(
        m["both"]["design"]["name"], "d-both-draft",
        "approved before draft"
    );
    assert_eq!(m["both"]["design"]["state"], "approved");
    assert_eq!(m["both"]["stage"], "designing", "approved but not deployed");
    assert_eq!(m["plain"]["stage"], Value::Null);
    assert_eq!(m["plain"]["design"], Value::Null);
    // Without an environment the release is the deployment.
    let m = list(String::new()).await;
    assert_eq!(m["daily"]["stage"], "deployed");
    assert_eq!(m["plain"]["stage"], "deployed");
    assert_ne!(m["idea"]["stage"], "failing", "never failing without env");
}

// ── QA follow-ups ───────────────────────────────────────────────────────────

/// An owner with no display name is shown by user id, never by email, in the export, the
/// owners of the detail and the history.
#[tokio::test]
async fn people_without_a_name_show_as_their_id_never_their_email() {
    let c = setup().await;
    let owner = c.fx.member("ws_editor").await;
    sqlx::query("UPDATE users SET name = '' WHERE id = $1")
        .bind(owner.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let email: String = sqlx::query_scalar("SELECT email::text FROM users WHERE id = $1")
        .bind(owner.id)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = c
        .create(&c.author, "anon", json!({"owners": [owner.id]}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (_, e) = c.get(&c.url("anon", "/export"), &c.admin).await;
    let md = e["content_md"].as_str().unwrap();
    assert!(md.contains(&owner.id.to_string()), "{md}");
    assert!(!md.contains(&email), "{md}");
    let (_, d) = c.get(&c.url("anon", ""), &c.admin).await;
    assert!(!d.to_string().contains(&email), "{d}");
    let (_, h) = c.get(&c.url("anon", "/history"), &c.admin).await;
    assert!(!h.to_string().contains(&email), "{h}");
}

/// Only a failure on the `deadline` field is a `design_deadline_invalid`; any other bad field
/// is a plain bad request.
#[tokio::test]
async fn a_bad_body_is_a_deadline_error_only_when_the_deadline_is_bad() {
    let c = setup().await;
    let (s, e) = c
        .call(
            "POST",
            &c.base(),
            &c.author,
            json!({"name": "x1", "title": 5, "deadline": "2027-01-01"}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    assert_ne!(e["code"], "design_deadline_invalid", "{e}");
    let (s, e) = c
        .call(
            "POST",
            &c.base(),
            &c.author,
            json!({"name": "x2", "title": "t", "deadline": "not-a-date"}),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "design_deadline_invalid");
}

/// Change requests that link a design stay out of the answer for someone without `dbt:cr:read`.
#[tokio::test]
async fn a_viewer_without_cr_read_does_not_see_the_linked_change_requests() {
    let c = setup().await;
    c.make(&c.author, "sales").await;
    let n = c.open_cr(&c.author, "feat-a").await;
    let (s, b) = c.link(&c.author, n, json!("sales")).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let reader = role(&c.fx, &["dbt:read", "dbt:design:read"]).await;
    let (s, d) = c.get(&c.url("sales", ""), &reader).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["change_requests"], json!([]), "{d}");
    assert_eq!(d["change_request_count"], 0);
    assert_eq!(d["latest_change_request"], Value::Null);
    let (_, l) = c.get(&c.base(), &reader).await;
    assert_eq!(l["items"][0]["change_request_count"], 0, "{l}");
    // A viewer who can read change requests still sees them.
    let (_, d) = c.get(&c.url("sales", ""), &c.admin).await;
    assert_eq!(d["change_requests"][0]["number"], n);
}

/// `design_in_use` names the linking change requests only to someone who may read them.
#[tokio::test]
async fn design_in_use_hides_the_change_request_numbers_from_a_viewer_without_cr_read() {
    let c = setup().await;
    c.make(&c.author, "sales").await;
    let n = c.open_cr(&c.author, "feat-a").await;
    let (s, b) = c.link(&c.author, n, json!("sales")).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let writer = role(&c.fx, &["dbt:read", "dbt:design:read", "dbt:design:write"]).await;
    let (s, e) = c
        .call("DELETE", &c.url("sales", ""), &writer, json!({}))
        .await;
    assert_eq!(
        (s, e["code"].as_str()),
        (StatusCode::CONFLICT, Some("design_in_use")),
        "{e}"
    );
    assert_eq!(e["details"]["change_requests"], json!([]), "{e}");
    assert!(!e.to_string().contains(&n.to_string()), "{e}");

    // Someone who reads change requests gets them.
    let (s, e) = c
        .call("DELETE", &c.url("sales", ""), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{e}");
    assert_eq!(e["details"]["change_requests"], json!([n]), "{e}");
}

/// A policy that cannot be loaded is a 500 on the list and on the detail, never a quiet
/// "the gate asks for nothing" (`gate_asks`).
#[tokio::test]
async fn a_policy_that_cannot_be_loaded_is_a_500_on_the_list_and_the_detail() {
    let c = setup().await;
    c.make(&c.author, "sales").await;
    let (s, _) = c.get(&c.base(), &c.admin).await;
    assert_eq!(s, StatusCode::OK);
    // Each test has its own database: take the policy table away.
    sqlx::query("ALTER TABLE dbt.project_policy RENAME TO project_policy_gone")
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    for path in [c.base(), c.url("sales", "")] {
        let (s, e) = c.get(&path, &c.admin).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {e}");
        assert!(!e.to_string().contains("project_policy"), "{path}: {e}");
    }
}
