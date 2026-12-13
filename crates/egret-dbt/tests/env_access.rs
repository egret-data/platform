//! P4.3-C: who may deploy to an environment (access list), the deploy gate and the production
//! backfill rule, against a real database, the real Cedar PDP and the real `WsContext`.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_audit::AuditEvent;
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
}

async fn project_in(fx: &Fixture, admin: &User, name: &str) -> Uuid {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({
        "name": name,
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let project = project_in(&fx, &admin, "Shop").await;
    Ctx { fx, admin, project }
}

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

impl Ctx {
    fn p(&self, rest: &str) -> String {
        format!("/projects/{}{rest}", self.project)
    }

    async fn call(&self, m: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(m, &self.p(rest), Some(who), true, &body.to_string())
            .await
    }

    async fn env(&self, name: &str, kind: &str) -> Value {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                &self.admin,
                json!({"name": name, "deployment_type": kind,
                       "target_catalog": "analytics", "target_schema": name}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e
    }

    async fn get_env(&self, env: &str) -> Value {
        let (s, e) = self
            .call(
                "GET",
                &format!("/environments/{env}"),
                &self.admin,
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{e}");
        e
    }

    async fn release(&self, c: char) -> String {
        let (s, r) = self
            .call("POST", "/releases", &self.admin, json!({"sha": sha(c)}))
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().to_string()
    }

    async fn deploy(&self, env: &str, rel: &str, kind: &str, who: &User) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/environments/{env}/deployments"),
            who,
            json!({"release_id": rel, "kind": kind, "note": "go"}),
        )
        .await
    }

    async fn act(&self, id: &str, what: &str, who: &User) -> (StatusCode, Value) {
        let body = if what == "reject" {
            json!({"reason": "not now"})
        } else {
            json!({})
        };
        self.call("POST", &format!("/deployments/{id}/{what}"), who, body)
            .await
    }

    async fn policy(&self, env: &str, p: Value) -> (StatusCode, Value) {
        self.call(
            "PATCH",
            &format!("/environments/{env}/promotion-policy"),
            &self.admin,
            p,
        )
        .await
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn pol(mode: &str, approvals: i32) -> Value {
    json!({"mode": mode, "source_env": null, "required_approvals": approvals,
           "allow_self_approval": false, "wait_minutes": 0, "freeze_windows": []})
}

async fn actions(fx: &Fixture) -> Vec<String> {
    fx.drain_audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            AuditEvent::Mutation { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

fn entry(kind: &str, who: &str, rq: bool, ap: bool, rb: bool) -> Value {
    json!({"principal_kind": kind, "principal_id": who,
           "can_request": rq, "can_approve": ap, "can_rollback": rb})
}

impl Ctx {
    async fn set_access(&self, env: &str, items: Vec<Value>) -> (StatusCode, Value) {
        self.call(
            "PUT",
            &format!("/environments/{env}/access"),
            &self.admin,
            json!({"items": items}),
        )
        .await
    }
    async fn gate(&self, rel: &str, env: &str, who: &User, extra: &str) -> Value {
        let (s, g) = self
            .call(
                "GET",
                &format!("/releases/{rel}/deploy-gate?environment={env}{extra}"),
                who,
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{g}");
        g
    }
}

fn status_of(g: &Value, id: &str) -> String {
    g["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("{id} in {g}"))["status"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn an_empty_list_keeps_the_old_behaviour_and_the_get_says_so() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let (s, a) = c
        .call(
            "GET",
            &format!("/environments/{prod}/access"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{a}");
    assert_eq!(a["restricted"], false);
    assert_eq!(a["items"], json!([]));
    let e = c.get_env(&prod).await;
    assert_eq!(
        e["viewer_can"],
        json!({"request": true, "approve": true, "rollback": true})
    );
    let r = c.release('a').await;
    c.policy(&prod, pol("manual", 0)).await;
    let (s, d) = c.deploy(&prod, &r, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
}

#[tokio::test]
async fn a_restricted_environment_refuses_everyone_not_listed_with_the_right_flag() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let (stage, r1, r2) = (
        id(&c.env("stage", "staging").await),
        c.release('a').await,
        c.release('b').await,
    );
    let alice = c.fx.member("ws_admin").await;
    let bob = c.fx.member("ws_admin").await;
    c.policy(&prod, pol("manual", 1)).await;
    actions(&c.fx).await;

    let (s, a) = c
        .set_access(
            &prod,
            vec![
                entry("user", &alice.id.to_string(), true, false, true),
                entry("user", &bob.id.to_string(), false, true, false),
            ],
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{a}");
    assert_eq!(a["restricted"], true);
    assert_eq!(a["items"].as_array().unwrap().len(), 2);
    assert!(a["items"][0]["principal_name"].is_string());
    assert!(actions(&c.fx)
        .await
        .contains(&"dbt_environment:access_set".to_string()));

    // The admin holds dbt:deploy but is not on the list.
    let (s, b) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("deploy_not_allowed_in_env")),
        "{b}"
    );
    assert_eq!(b["error"], "You need deploy access to prod");
    // Bob may approve but not request.
    let (s, b) = c.deploy(&prod, &r1, "promote", &bob).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    // Alice requests; she cannot approve (no flag); Bob can.
    let (s, d) = c.deploy(&prod, &r1, "promote", &alice).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep = id(&d);
    let (s, b) = c.act(&dep, "approve", &alice).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = c.act(&dep, "reject", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("deploy_not_allowed_in_env"))
    );
    let (s, d) = c.act(&dep, "approve", &bob).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["status"], "active");
    // Rollback is its own flag: Alice has it, Bob does not.
    let (s, d2) = c.deploy(&prod, &r2, "promote", &alice).await;
    assert_eq!(s, StatusCode::CREATED, "{d2}");
    c.act(&id(&d2), "approve", &bob).await;
    let (s, b) = c.deploy(&prod, &r1, "rollback", &bob).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    let (s, b) = c.deploy(&prod, &r1, "rollback", &alice).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");

    // Other environments are untouched.
    c.policy(&stage, pol("manual", 0)).await;
    let (s, _) = c.deploy(&stage, &r1, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED);

    // The list is replaced, and an empty one lifts the restriction.
    let (s, a) = c.set_access(&prod, vec![]).await;
    assert_eq!((s, &a["restricted"]), (StatusCode::OK, &json!(false)));
}

#[tokio::test]
async fn groups_and_roles_match_by_name_and_viewer_can_follows_the_list() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let alice = c.fx.member("ws_admin").await;
    let gname = format!("deployers-{}", Uuid::new_v4().simple());
    let gid: Uuid = sqlx::query_scalar("INSERT INTO groups (name) VALUES ($1) RETURNING id")
        .bind(&gname)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_groups (user_id, group_id) VALUES ($1, $2)")
        .bind(alice.id)
        .bind(gid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = c
        .set_access(&prod, vec![entry("group", &gname, true, true, true)])
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let can = |e: Value| e["viewer_can"].clone();
    let all = json!({"request": true, "approve": true, "rollback": true});
    let none = json!({"request": false, "approve": false, "rollback": false});
    assert_eq!(
        can(c.get_env(&prod).await),
        none,
        "admin is not in the group"
    );
    let (_, e) = c
        .call("GET", &format!("/environments/{prod}"), &alice, json!({}))
        .await;
    assert_eq!(can(e), all);
    // A role entry is accepted and matches the people who hold it.
    let (s, b) = c
        .set_access(&prod, vec![entry("role", "ws_admin", true, false, false)])
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, e) = c
        .call("GET", &format!("/environments/{prod}"), &alice, json!({}))
        .await;
    assert_eq!(can(e)["request"], true);
}

#[tokio::test]
async fn the_access_list_validates_and_needs_policy_manage() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let me = c.admin.id.to_string();
    for (items, why) in [
        (
            vec![
                entry("user", &me, true, false, false),
                entry("user", &me, false, true, false),
            ],
            "twice",
        ),
        (vec![entry("user", &me, false, false, false)], "no right"),
        (
            vec![entry(
                "user",
                &Uuid::new_v4().to_string(),
                true,
                false,
                false,
            )],
            "unknown user",
        ),
        (
            vec![entry("group", "no-such-group", true, false, false)],
            "unknown group",
        ),
        (
            vec![entry("role", "no-such-role", true, false, false)],
            "unknown role",
        ),
    ] {
        let (s, b) = c.set_access(&prod, items).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{why}: {b}");
    }
    // Nothing was written by the refusals.
    let (_, a) = c
        .call(
            "GET",
            &format!("/environments/{prod}/access"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(a["restricted"], false);
    // Another project's environment is not found.
    let other = project_in(&c.fx, &c.admin, "Other").await;
    let (s, _) =
        c.fx.send_json(
            "PUT",
            &format!("/projects/{other}/environments/{prod}/access"),
            Some(&c.admin),
            true,
            &json!({"items": []}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Without dbt:policy:manage: refused, and nothing changes.
    let viewer = c.fx.member("ws_viewer").await;
    let (s, _) = c
        .call(
            "PUT",
            &format!("/environments/{prod}/access"),
            &viewer,
            json!({"items": []}),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_deploy_gate_and_the_deployment_agree() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let r1 = c.release('a').await;
    let alice = c.fx.member("ws_admin").await;
    c.policy(&prod, pol("manual", 1)).await;

    let g = c.gate(&r1, &prod, &c.admin, "").await;
    assert_eq!(g["can_deploy"], true, "{g}");
    assert_eq!(status_of(&g, "approvals"), "skipped");
    assert_eq!(
        g["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "approvals")
            .unwrap()["evidence"]["need"],
        1
    );

    c.set_access(
        &prod,
        vec![entry("user", &alice.id.to_string(), true, true, true)],
    )
    .await;
    let g = c.gate(&r1, &prod, &c.admin, "").await;
    assert_eq!(g["can_deploy"], false);
    assert_eq!(g["requirements"][0]["id"], "env_access");
    assert_eq!(g["requirements"][0]["status"], "unmet");
    assert_eq!(g["viewer"]["can_request"], false);
    let (s, _) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let g = c.gate(&r1, &prod, &alice, "").await;
    assert_eq!(g["can_deploy"], true, "{g}");
    let (s, _) = c.deploy(&prod, &r1, "promote", &alice).await;
    assert_eq!(s, StatusCode::CREATED);
    // Now a deployment waits: the gate says so, and the requester cannot approve it.
    let g = c.gate(&r1, &prod, &alice, "").await;
    assert_eq!(g["can_deploy"], false);
    assert_eq!(status_of(&g, "no_deploy_in_progress"), "unmet");
    assert_eq!(status_of(&g, "approver_not_requester"), "unmet");
    // Unknown release / environment.
    let (s, _) = c
        .call(
            "GET",
            &format!(
                "/releases/{}/deploy-gate?environment={prod}",
                Uuid::new_v4()
            ),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_production_backfill_over_many_partitions_needs_approval_even_when_the_policy_needs_none()
{
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let stage = id(&c.env("stage", "staging").await);
    let (r1, r2, r3) = (
        c.release('a').await,
        c.release('b').await,
        c.release('c').await,
    );
    c.policy(&prod, pol("manual", 0)).await;
    c.policy(&stage, pol("manual", 0)).await;

    let g = c
        .gate(
            &r1,
            &prod,
            &c.admin,
            "&backfill_from=2026-01-01&backfill_to=2026-01-30",
        )
        .await;
    assert_eq!(status_of(&g, "backfill_approval"), "met");
    let g = c
        .gate(
            &r1,
            &stage,
            &c.admin,
            "&backfill_from=2026-01-01&backfill_to=2026-01-30",
        )
        .await;
    assert_eq!(status_of(&g, "backfill_approval"), "skipped");
    // A number the client claims cannot be checked: treated as many, not trusted as one.
    let g = c.gate(&r1, &prod, &c.admin, "&partitions=1").await;
    assert_eq!(status_of(&g, "backfill_approval"), "met");
    let g = c
        .gate(
            &r1,
            &prod,
            &c.admin,
            "&backfill_from=2026-01-01&backfill_to=2026-01-01&partitions=99",
        )
        .await;
    assert_eq!(status_of(&g, "backfill_approval"), "skipped");

    let body = |rel: &str, n: i64| {
        json!({"release_id": rel, "kind": "promote",
               "backfill": {"from": "2026-01-01", "to": format!("2026-01-{n:02}")}})
    };
    // Staging: no approval.
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{stage}/deployments"),
            &c.admin,
            body(&r1, 30),
        )
        .await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
    // Production, one partition: no approval.
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{prod}/deployments"),
            &c.admin,
            body(&r1, 1),
        )
        .await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
    // Production, many partitions: waits for one approval.
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{prod}/deployments"),
            &c.admin,
            body(&r2, 30),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["status"], "pending_approval");
    assert_eq!(d["required_approvals"], 1);
    // The requester cannot wave it through.
    let (s, b) = c.act(&id(&d), "approve", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("self_approval"))
    );
    let other = c.fx.member("ws_admin").await;
    let (s, d) = c.act(&id(&d), "approve", &other).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("active")),
        "{d}"
    );
    // A rollback is never a backfill approval case.
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{prod}/deployments"),
            &c.admin,
            json!({"release_id": r1, "kind": "rollback",
                   "backfill": {"from": "2026-01-01", "to": "2026-03-31"}}),
        )
        .await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
    let _ = r3;
}

#[tokio::test]
async fn a_backfill_count_the_client_claims_is_not_trusted() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    c.policy(&prod, pol("manual", 0)).await;
    // Claiming one partition without saying which is a backfill of unknown size: it waits.
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{prod}/deployments"),
            &c.admin,
            json!({"release_id": r1, "kind": "promote", "backfill_partitions": 1}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["status"], "pending_approval", "{d}");
    assert_eq!(d["required_approvals"], 1);
    let (s, _) = c.act(&id(&d), "cancel", &c.admin).await;
    assert!(s.is_success());
    // A range that ends before it starts is refused.
    let (s, d) = c
        .call(
            "POST",
            &format!("/environments/{prod}/deployments"),
            &c.admin,
            json!({"release_id": r2, "kind": "promote",
                   "backfill": {"from": "2026-02-01", "to": "2026-01-01"}}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{d}");
}

#[tokio::test]
async fn reading_the_access_list_needs_dbt_release_read_not_dbt_environment_read() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let path = format!("/environments/{prod}/access");
    // `ws_admin` holds `dbt:release:read` (and `dbt:read`).
    let (s, _) = c.call("GET", &path, &c.admin, json!({})).await;
    assert_eq!(s, StatusCode::OK);
    // `ws_editor` holds `dbt:read` (migration 0249) but not `dbt:release:read`; `ws_viewer` holds
    // neither. Both are refused, and the message names the permission that is missing.
    for role in ["ws_editor", "ws_viewer"] {
        let u = c.fx.member(role).await;
        let (s, b) = c.call("GET", &path, &u, json!({})).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{role}: {b}");
        assert!(
            !b.to_string().contains("dbt:environment:read"),
            "{role}: {b}"
        );
        if role == "ws_editor" {
            assert!(b.to_string().contains("dbt:release:read"), "{role}: {b}");
        }
    }
}

#[tokio::test]
async fn a_release_made_by_hand_warns_in_the_gate_unless_a_gated_merge_made_it() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    // A hand-made release of a commit no change request merged: allowed, but flagged.
    let by_hand = c.release('a').await;
    let g = c.gate(&by_hand, &prod, &c.admin, "").await;
    let r = g["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "release_from_gated_merge")
        .unwrap();
    assert_eq!(r["status"], "met", "a warning, not a block: {g}");
    assert!(r["summary"].as_str().unwrap().starts_with("Warning"), "{r}");
    let flagged: bool =
        sqlx::query_scalar("SELECT out_of_process FROM dbt.releases WHERE id = $1::uuid")
            .bind(&by_hand)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert!(flagged);
    // The creation is audited with the flag.
    let ev = c.fx.drain_audit().await;
    assert!(
        ev.iter().any(|e| {
            let t = format!("{e:?}");
            t.contains("dbt_release:create") && t.contains("out_of_process")
        }),
        "{ev:?}"
    );

    // A commit that a change request merged through the gate is not flagged.
    let project = c.project;
    sqlx::query(
        "INSERT INTO dbt.change_requests (project_id, number, title, status, head_branch, base_branch, \
           head_sha, host_url, author_login, merged_sha, merged_at, merge_state) \
         VALUES ($1, 1, 't', 'merged', 'feat', 'main', $2, 'https://h/1', 'bob', $3, now(), 'merged')",
    )
    .bind(project)
    .bind(sha('f'))
    .bind(sha('b'))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let gated = c.release('b').await;
    let g = c.gate(&gated, &prod, &c.admin, "").await;
    let r = g["requirements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "release_from_gated_merge")
        .unwrap();
    assert!(
        !r["summary"].as_str().unwrap().starts_with("Warning"),
        "{r}"
    );
}
