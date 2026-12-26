//! S5 B3: take over, ask to edit, edit here (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §4.4, §4.5, §9). Times are moved on the lease and request rows with `clock_timestamp()`;
//! nothing sleeps.

mod common;
mod s5_common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_auth::session::SessionService;
use egret_metastore::Db;
use egret_sheets::sheets_app;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use common::{fixture, sheet_mutation, Fixture};
use s5_common::*;

// ── helpers ─────────────────────────────────────────────────────────────────

/// A new workspace member with `role` and a session token.
async fn member(f: &Fixture, role: &str) -> (Uuid, String) {
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("m_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', w.id FROM roles r, workspaces w \
          WHERE r.scope = 'workspace' AND r.name = $3 AND w.slug = $1",
    )
    .bind(&f.slug)
    .bind(uid)
    .bind(role)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let tok = f
        .state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    (uid, tok)
}

/// Change `uid`'s workspace role.
async fn set_role(f: &Fixture, uid: Uuid, role: &str) {
    sqlx::query(
        "UPDATE access_grants g SET role_id = r.id FROM roles r, workspaces w \
          WHERE g.principal_type = 'user' AND g.principal_id = $2 AND g.scope_type = 'workspace' \
            AND g.scope_id = w.id AND w.slug = $1 AND r.scope = 'workspace' AND r.name = $3",
    )
    .bind(&f.slug)
    .bind(uid)
    .bind(role)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

async fn post(f: &Fixture, wb: Uuid, path: &str, tok: &str, body: Value) -> (StatusCode, Value) {
    f.call("POST", &format!("/{wb}/edit/{path}"), tok, Some(body))
        .await
}

async fn take_over(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> (StatusCode, Value) {
    post(f, wb, "take-over", tok, json!({ "client": client })).await
}

async fn move_here(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> (StatusCode, Value) {
    post(f, wb, "move-here", tok, json!({ "client": client })).await
}

async fn ask(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> (StatusCode, Value) {
    post(f, wb, "requests", tok, json!({ "client": client })).await
}

#[allow(clippy::too_many_arguments)]
async fn answer(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    request: &str,
    client: Uuid,
    lease: Uuid,
    give: bool,
) -> (StatusCode, Value) {
    post(
        f,
        wb,
        &format!("requests/{request}/answer"),
        tok,
        json!({ "client": client, "lease_id": lease, "give": give }),
    )
    .await
}

/// The hand-over grace ended `secs` seconds ago.
async fn deadline_passed(f: &Fixture, wb: Uuid, secs: f64) {
    sqlx::query(
        "UPDATE sheets.edit_leases \
            SET to_deadline = clock_timestamp() - make_interval(secs => $2) \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(secs)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

/// The holder's last accepted write was `secs` seconds ago.
async fn idle_for(f: &Fixture, wb: Uuid, secs: f64) {
    sqlx::query(
        "UPDATE sheets.edit_leases \
            SET last_edit_at = clock_timestamp() - make_interval(secs => $2) \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(secs)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

/// Every ask of `wb` was made `secs` seconds ago.
async fn asks_aged(f: &Fixture, wb: Uuid, secs: f64) {
    sqlx::query(
        "UPDATE sheets.edit_requests \
            SET created_at = clock_timestamp() - make_interval(secs => $2) \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(secs)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

async fn ops_write(f: &Fixture, wb: Uuid, tok: &str, lease: Option<Uuid>) -> (StatusCode, Value) {
    let (_, etag) = get_wb(f, wb, tok).await;
    let l = lease.map(|u| u.to_string());
    let h = heads(&etag, l.as_deref(), None);
    let body =
        json!({ "ops": [{ "op": "set", "r": 0, "c": 0, "input": Uuid::new_v4().to_string() }] });
    let (s, _, v) = f
        .call_with("POST", &format!("/{wb}/tabs/s1/cells"), tok, &h, Some(body))
        .await;
    (s, v)
}

fn lease_of(v: &Value) -> Uuid {
    Uuid::parse_str(v["lease_id"].as_str().expect("lease_id")).unwrap()
}

// ── take over ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn take_over_needs_write_and_owner_or_manage() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await; // created by `owner`, a plain ws_editor
    let (_, other_tok) = member(&f, "ws_editor").await;
    take(&f, wb, &other_tok, Uuid::new_v4()).await;

    let (s, v) = take_over(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "plain editor: {v}");
    assert_eq!(v["code"], "take_over_forbidden");
    assert_eq!(
        v["error"],
        "Only the workbook owner or an admin can take over."
    );

    let (s, v) = take_over(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "viewer: {v}");

    let client = Uuid::new_v4();
    let (s, v) = take_over(&f, wb, &f.owner_tok, client).await;
    assert_eq!(s, StatusCode::OK, "creator: {v}");
    assert_eq!(v["handover"]["to"]["id"], json!(f.owner));
    assert_eq!(v["handover"]["reason"], "take_over");
    assert_eq!(v["handover"]["this_client"], true);
    assert_eq!(v["handover"]["ready"], false);
    assert!(v.get("lease_id").is_none());

    let (s, v) = take_over(&f, wb, &f.admin_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::OK, "sheet:manage: {v}");
    assert_eq!(v["handover"]["to"]["id"], json!(f.admin));

    // Without `sheet:write`, even the creator is refused.
    set_role(&f, f.owner, "ws_viewer").await;
    let (s, v) = take_over(&f, wb, &f.owner_tok, client).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "creator without write: {v}");
    let (st, _) = edit_state(&f, wb, &f.admin_tok, Uuid::new_v4()).await;
    assert_eq!(st, StatusCode::OK);

    // Another workspace's workbook id: 404.
    let (s, _) = take_over(&f, Uuid::new_v4(), &f.owner_tok, client).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn holder_writes_until_the_receiver_is_granted_then_release_grants_at_once() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (ec, oc) = (Uuid::new_v4(), Uuid::new_v4());
    let held = take(&f, wb, &f.editor_tok, ec).await;
    let (s, v) = take_over(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // The holder still writes during the grace.
    let (s, v) = ops_write(&f, wb, &f.editor_tok, Some(held)).await;
    assert_eq!(s, StatusCode::OK, "holder during grace: {v}");
    // The holder sees the hand-over in its state.
    let (_, v) = edit_state(&f, wb, &f.editor_tok, ec).await;
    assert_eq!(v["handover"]["to"]["id"], json!(f.owner));
    assert_eq!(v["handover"]["this_client"], false);

    // The receiver before release and deadline: 409.
    let (s, v) = start(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_locked");
    assert_eq!(v["details"]["state"]["handover"]["this_client"], true);
    assert_eq!(v["details"]["state"]["handover"]["ready"], false);

    // After the release the receiver is granted at once, with the holder's last write in `rev`.
    let (rev_before, ..) = revs(&f, wb).await;
    let (s, _) = release(&f, wb, &f.editor_tok, ec, held).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = edit_state(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(v["status"], "reserved");
    assert_eq!(v["handover"]["ready"], true);
    f.drain_audit().await;
    let (s, v) = start(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["state"]["rev"], rev_before);
    let audit = f.drain_audit().await;
    let d = sheet_mutation(&audit, "sheet.edit_start", wb).expect("edit_start");
    assert_eq!(d["via"], "take_over");
    // The holder left before the grant, so nobody is handing over; the take over's own audit
    // row names them (§10: `from_user` if there was one).
    assert_eq!(d["from_user"], Value::Null);

    // The old holder's lease never works again.
    let (s, v) = ops_write(&f, wb, &f.editor_tok, Some(held)).await;
    assert_eq!(
        (s, v["code"].clone()),
        (StatusCode::CONFLICT, json!("edit_lost"))
    );
}

#[tokio::test]
async fn deadline_grants_without_release_and_reserve_then_void() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (_, third_tok) = member(&f, "ws_editor").await;
    let (ec, oc) = (Uuid::new_v4(), Uuid::new_v4());

    // After the deadline the receiver is granted without a release.
    let held = take(&f, wb, &f.editor_tok, ec).await;
    take_over(&f, wb, &f.owner_tok, oc).await;
    deadline_passed(&f, wb, 0.5).await;
    let (s, v) = start(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(s, StatusCode::OK, "after the deadline: {v}");
    let (s, _) = ops_write(&f, wb, &f.editor_tok, Some(held)).await;
    assert_eq!(s, StatusCode::CONFLICT);

    // A third person is locked out in the reserve time.
    let wb = sheet_workbook(&f).await;
    let held = take(&f, wb, &f.editor_tok, ec).await;
    take_over(&f, wb, &f.owner_tok, oc).await;
    deadline_passed(&f, wb, 1.0).await;
    let (s, v) = start(&f, wb, &third_tok, Uuid::new_v4()).await;
    assert_eq!(
        (s, v["code"].clone()),
        (StatusCode::CONFLICT, json!("edit_locked"))
    );
    let (s, v) = ops_write(&f, wb, &third_tok, None).await;
    assert_eq!(
        (s, v["code"].clone()),
        (StatusCode::CONFLICT, json!("edit_locked"))
    );

    // 30 s after the deadline the hand-over is void: the holder who never released still
    // writes, and the late receiver is locked out.
    deadline_passed(&f, wb, 31.0).await;
    let (s, v) = ops_write(&f, wb, &f.editor_tok, Some(held)).await;
    assert_eq!(s, StatusCode::OK, "holder after void: {v}");
    let (_, v) = edit_state(&f, wb, &f.editor_tok, ec).await;
    assert_eq!(v["handover"], Value::Null);
    let (s, v) = start(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(
        (s, v["code"].clone()),
        (StatusCode::CONFLICT, json!("edit_locked"))
    );
}

#[tokio::test]
async fn two_take_overs_the_later_replaces_the_receiver() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (oc, ac) = (Uuid::new_v4(), Uuid::new_v4());
    let held = take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    take_over(&f, wb, &f.owner_tok, oc).await;
    let (s, v) = take_over(&f, wb, &f.admin_tok, ac).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = edit_state(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(
        v["handover"]["to"]["id"],
        json!(f.admin),
        "the first sees it"
    );
    assert_eq!(v["handover"]["this_client"], false);
    release(&f, wb, &f.editor_tok, Uuid::nil(), held).await; // wrong client: nothing
    deadline_passed(&f, wb, 0.5).await;
    let (s, _) = start(&f, wb, &f.owner_tok, oc).await;
    assert_eq!(s, StatusCode::CONFLICT, "the replaced receiver");
    let (s, v) = start(&f, wb, &f.admin_tok, ac).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // At the same time: exactly one receiver, and both see the same one.
    let wb = sheet_workbook(&f).await;
    take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    let (a, b) = tokio::join!(
        take_over(&f, wb, &f.owner_tok, oc),
        take_over(&f, wb, &f.admin_tok, ac)
    );
    assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK));
    let (_, so) = edit_state(&f, wb, &f.owner_tok, oc).await;
    let (_, sa) = edit_state(&f, wb, &f.admin_tok, ac).await;
    assert_eq!(so["handover"]["to"], sa["handover"]["to"]);
    let to_owner = so["handover"]["this_client"] == true;
    let to_admin = sa["handover"]["this_client"] == true;
    assert!(to_owner ^ to_admin, "{so} {sa}");
}

#[tokio::test]
async fn take_over_of_a_free_workbook_needs_no_hand_over() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, v) = take_over(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "free");
    assert_eq!(v["handover"], Value::Null);
    assert_eq!(v["can"]["edit"], true);
}

// ── move here ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn move_here_hands_over_between_own_tabs_only() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (c1, c2) = (Uuid::new_v4(), Uuid::new_v4());
    let held = take(&f, wb, &f.editor_tok, c1).await;

    let (s, v) = move_here(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::CONFLICT, "another user's lease: {v}");
    assert_eq!(v["code"], "edit_locked");
    let (s, _) = move_here(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let (s, v) = move_here(&f, wb, &f.editor_tok, c2).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["handover"]["reason"], "own_tab");
    assert_eq!(v["handover"]["this_client"], true);
    release(&f, wb, &f.editor_tok, c1, held).await;
    f.drain_audit().await;
    let (s, v) = start(&f, wb, &f.editor_tok, c2).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = sheet_mutation(&f.drain_audit().await, "sheet.edit_start", wb).unwrap();
    assert_eq!(d["via"], "own_tab");
}

// ── ask to edit ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn asks_are_seen_by_holder_and_asker_only_and_give_hands_over() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (hc, ac) = (Uuid::new_v4(), Uuid::new_v4());
    let (_, third_tok) = member(&f, "ws_editor").await;
    let held = take(&f, wb, &f.editor_tok, hc).await;

    let (s, v) = ask(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "reader: {v}");
    let (s, r) = ask(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    assert_eq!(r["user"]["id"], json!(f.owner));
    assert_eq!(r["can_start"], false);
    let ms = r["expires_in_ms"].as_u64().unwrap();
    assert!(ms > 55_000 && ms <= 60_000, "{ms}");
    let req = r["id"].as_str().unwrap().to_string();

    let (_, h) = edit_state(&f, wb, &f.editor_tok, hc).await;
    assert_eq!(h["requests"].as_array().unwrap().len(), 1, "holder: {h}");
    assert!(h["idle_ms"].is_u64());
    let (_, a) = edit_state(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(a["requests"][0]["id"], req.as_str(), "asker: {a}");
    assert!(a["idle_ms"].is_u64(), "an open asker sees idle_ms");
    let (_, t) = edit_state(&f, wb, &third_tok, Uuid::new_v4()).await;
    assert_eq!(t["requests"], json!([]), "others: {t}");
    assert_eq!(t["idle_ms"], Value::Null);
    let (_, t) = edit_state(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(t["requests"], json!([]));

    // Answer by someone else: 403; by a reader of another workspace: 404.
    let (s, _) = answer(&f, wb, &third_tok, &req, hc, held, true).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = answer(&f, wb, &f.owner_tok, &req, ac, Uuid::new_v4(), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "the asker answering itself");
    let (s, _) = answer(&f, Uuid::new_v4(), &f.editor_tok, &req, hc, held, true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Give: the hand-over starts, to the asker's tab.
    let (s, v) = answer(&f, wb, &f.editor_tok, &req, hc, held, true).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["handover"]["to"]["id"], json!(f.owner));
    assert_eq!(v["handover"]["reason"], "request");
    assert_eq!(v["requests"], json!([]));
    // The answer to a closed ask: 404 request_closed.
    let (s, v) = answer(&f, wb, &f.editor_tok, &req, hc, held, false).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["code"], "request_closed");
    assert_eq!(v["error"], "This request is no longer open.");

    release(&f, wb, &f.editor_tok, hc, held).await;
    f.drain_audit().await;
    let (s, v) = start(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = sheet_mutation(&f.drain_audit().await, "sheet.edit_start", wb).unwrap();
    assert_eq!(d["via"], "request");
}

#[tokio::test]
async fn keep_editing_closes_the_ask_and_the_asker_may_withdraw() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let hc = Uuid::new_v4();
    let held = take(&f, wb, &f.editor_tok, hc).await;
    let (_, r) = ask(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let req = r["id"].as_str().unwrap().to_string();
    let (s, v) = answer(&f, wb, &f.editor_tok, &req, hc, held, false).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["handover"], Value::Null);
    assert_eq!(v["requests"], json!([]));

    let (_, r) = ask(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let req = r["id"].as_str().unwrap().to_string();
    let (s, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/edit/requests/{req}"),
            &f.admin_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "not the asker");
    let (s, _) = f
        .call(
            "DELETE",
            &format!("/{wb}/edit/requests/{req}"),
            &f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, h) = edit_state(&f, wb, &f.editor_tok, hc).await;
    assert_eq!(h["requests"], json!([]));
    let (s, _) = answer(&f, wb, &f.editor_tok, &req, hc, held, true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn can_start_only_after_the_ask_time_and_the_idle_time() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (hc, ac) = (Uuid::new_v4(), Uuid::new_v4());
    let held = take(&f, wb, &f.editor_tok, hc).await;
    let (_, r) = ask(&f, wb, &f.owner_tok, ac).await;
    let req = r["id"].as_str().unwrap().to_string();

    let can = |v: &Value| v["requests"][0]["can_start"].clone();
    // Idle for 5 min but asked only now: no.
    idle_for(&f, wb, 301.0).await;
    let (_, v) = edit_state(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(can(&v), false, "{v}");
    // Asked 61 s ago, holder idle only 4 min: no, and the ask is closed.
    asks_aged(&f, wb, 61.0).await;
    idle_for(&f, wb, 240.0).await;
    let (_, v) = edit_state(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(v["requests"], json!([]), "{v}");
    // Both: yes.
    idle_for(&f, wb, 301.0).await;
    let (_, v) = edit_state(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(can(&v), true, "{v}");
    assert_eq!(v["requests"][0]["id"], req.as_str());

    // The asker's start begins a hand-over and still answers edit_locked.
    let (s, v) = start(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_locked");
    assert_eq!(v["details"]["state"]["handover"]["reason"], "request");
    assert_eq!(v["details"]["state"]["handover"]["this_client"], true);
    // The holder still writes until the grant.
    let (s, _) = ops_write(&f, wb, &f.editor_tok, Some(held)).await;
    assert_eq!(s, StatusCode::OK);
    deadline_passed(&f, wb, 0.5).await;
    f.drain_audit().await;
    let (s, v) = start(&f, wb, &f.owner_tok, ac).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let d = sheet_mutation(&f.drain_audit().await, "sheet.edit_start", wb).unwrap();
    assert_eq!(d["via"], "idle_request");
    assert_eq!(d["from_user"], json!(f.editor));
}

/// An ask may start only when it is older than ASK_SECS (60) *and* the live holder was idle for
/// IDLE_ASK_SECS (300): each limit is tried one second either side, with the other one met, in
/// the state the asker sees and in the asker's start. A zero for either constant fails here.
#[tokio::test]
async fn each_limit_of_an_idle_ask_binds_alone_in_the_state_and_in_start() {
    // (ask age, holder idle, may start)
    let cases = [
        (59.0, 3600.0, false), // ask too young, holder long idle
        (61.0, 299.0, false),  // ask old enough, holder not idle enough
        (61.0, 301.0, true),
        (3600.0, 301.0, true),
    ];
    for (age, idle, may) in cases {
        let f = fixture().await;
        let wb = sheet_workbook(&f).await;
        let (hc, ac) = (Uuid::new_v4(), Uuid::new_v4());
        take(&f, wb, &f.editor_tok, hc).await;
        ask(&f, wb, &f.owner_tok, ac).await;
        asks_aged(&f, wb, age).await;
        idle_for(&f, wb, idle).await;
        let (_, v) = edit_state(&f, wb, &f.owner_tok, ac).await;
        let listed = v["requests"].as_array().map_or(0, |a| a.len());
        let can = v["requests"][0]["can_start"].clone();
        let (s, st) = start(&f, wb, &f.owner_tok, ac).await;
        assert_eq!(s, StatusCode::CONFLICT, "age {age} idle {idle}: {st}");
        let begun = !st["details"]["state"]["handover"].is_null();
        if may {
            assert_eq!(
                (listed, can),
                (1, json!(true)),
                "age {age} idle {idle}: {v}"
            );
            assert!(
                begun,
                "age {age} idle {idle}: start began no hand-over: {st}"
            );
        } else {
            // An ask under 60 s is listed and cannot start; an ask whose holder is not idle
            // enough is closed. Neither starts anything.
            assert!(!begun, "age {age} idle {idle}: a hand-over began: {st}");
            assert_ne!(can, json!(true), "age {age} idle {idle}: {v}");
            if age < 60.0 {
                assert_eq!(listed, 1, "a young ask stays open: {v}");
            } else {
                assert_eq!(listed, 0, "a closed ask is not listed: {v}");
            }
        }
    }
}

/// A new ask prunes the closed ones (older than ASK_SECS and not able to start) and only those.
#[tokio::test]
async fn a_new_ask_prunes_only_asks_that_are_closed() {
    // (ask age, holder idle, still stored after someone else asked)
    let cases = [
        (30.0, 10.0, true),   // young: kept
        (61.0, 10.0, false),  // old, holder busy: closed, pruned
        (61.0, 240.0, false), // old, holder idle too briefly: closed, pruned
        (61.0, 301.0, true),  // old and may start: kept
    ];
    for (age, idle, kept) in cases {
        let f = fixture().await;
        let wb = sheet_workbook(&f).await;
        take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
        ask(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
        asks_aged(&f, wb, age).await;
        idle_for(&f, wb, idle).await;
        let (_, tok) = member(&f, "ws_editor").await;
        let (s, v) = ask(&f, wb, &tok, Uuid::new_v4()).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sheets.edit_requests WHERE workbook_id = $1 AND user_id = $2",
        )
        .bind(wb)
        .bind(f.owner)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        assert_eq!(stored == 1, kept, "age {age} idle {idle}: stored {stored}");
    }
}

#[tokio::test]
async fn at_most_ten_asks_and_one_per_person() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let hc = Uuid::new_v4();
    take(&f, wb, &f.editor_tok, hc).await;

    let (_, first) = ask(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let (s, second) = ask(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::CREATED);
    assert_ne!(first["id"], second["id"], "a second ask replaces the first");
    let (_, h) = edit_state(&f, wb, &f.editor_tok, hc).await;
    assert_eq!(h["requests"].as_array().unwrap().len(), 1, "{h}");
    assert_eq!(h["requests"][0]["id"], second["id"]);

    for _ in 0..9 {
        let (_, tok) = member(&f, "ws_editor").await;
        let (s, v) = ask(&f, wb, &tok, Uuid::new_v4()).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
    }
    let (_, tok) = member(&f, "ws_editor").await;
    let (s, v) = ask(&f, wb, &tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::CONFLICT, "the 11th: {v}");
    assert_eq!(v["code"], "too_many_requests");
    assert_eq!(
        v["error"],
        "Too many people are asking to edit. Try again in a minute."
    );
    // One of the ten asking again still works (it replaces its own).
    let (s, _) = ask(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::CREATED);
    // Closed asks free their place.
    asks_aged(&f, wb, 61.0).await;
    let (s, _) = ask(&f, wb, &tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::CREATED);
}

// ── audit ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn take_over_is_audited_when_asked_for_with_no_lease_id() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let hc = Uuid::new_v4();
    let held = take(&f, wb, &f.editor_tok, hc).await;
    f.drain_audit().await;
    take_over(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let audit = f.drain_audit().await;
    let d = sheet_mutation(&audit, "sheet.edit_take_over", wb).expect("edit_take_over");
    assert_eq!(d["from_user"], json!(f.editor));
    assert!(d["version"].is_i64());
    let all = format!("{audit:?}");
    assert!(!all.contains(&held.to_string()), "no lease id in audit");
    // Asks and answers are not audited.
    let (_, r) = ask(&f, wb, &f.admin_tok, Uuid::new_v4()).await;
    let req = r["id"].as_str().unwrap().to_string();
    answer(&f, wb, &f.editor_tok, &req, hc, held, false).await;
    assert!(f.drain_audit().await.is_empty());
}

// ── a late reader of a coalesced save ───────────────────────────────────────

async fn head_content(f: &Fixture, wb: Uuid) -> String {
    let doc: Value = sqlx::query_scalar(
        "SELECT v.doc FROM sheets.workbook_versions v JOIN sheets.workbooks w \
            ON w.id = v.workbook_id AND w.version = v.version WHERE w.id = $1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    doc["tabs"][0]["content"].as_str().unwrap().to_string()
}

/// Found by the seeded test below: a save that coalesces into the newest version replaces its
/// document in place, and the content only that document used was deleted at once. A request
/// that had just read the old document then failed with `500 content … is missing`. The
/// replaced content now stays for a short time.
#[tokio::test]
async fn a_coalesced_save_keeps_the_replaced_content_for_late_readers() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, v) = ops_write(&f, wb, &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (version, first) = (revs(&f, wb).await, head_content(&f, wb).await);
    let (s, v) = ops_write(&f, wb, &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(revs(&f, wb).await.1, version.1, "the second save coalesced");
    assert_ne!(head_content(&f, wb).await, first);
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.tab_contents WHERE workbook_id = $1 \
            AND 'sha256:' || encode(hash, 'hex') = $2 AND pinned_until > now()",
    )
    .bind(wb)
    .bind(&first)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        kept, 1,
        "the replaced content is kept for a reader of the old document"
    );
}

// ── the hand-over never loses an accepted write ─────────────────────────────

/// A second server over the same database, as another replica.
async fn replica(f: &Fixture) -> Router {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 8).await.unwrap();
    let mut st = f.state.clone();
    st.sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    st.workspaces = egret_workspace::workspaces::WorkspaceRepo::new(db.clone());
    st.authz = egret_workspace::rbac::Authorizer::new(db.clone());
    st.db = db;
    sheets_app(st)
}

async fn call_on(
    app: &Router,
    slug: &str,
    method: &str,
    path: &str,
    tok: &str,
    headers: &[(&str, String)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/v1/ws/{slug}/sheets{path}"))
        .header("Cookie", format!("egret_session={tok}"));
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|h| h.to_str().ok())
        .map(str::to_string);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
        .await
        .unwrap();
    let mut v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if let (Some(e), Value::Object(m)) = (etag, &mut v) {
        m.insert("__etag".into(), json!(e));
    }
    (status, v)
}

struct Actor {
    tok: String,
    user: Uuid,
    client: Uuid,
    lease: Option<Uuid>,
}

/// One accepted write: the cell it set, its value and the `rev` it made.
#[derive(Debug, Clone)]
struct Accepted {
    col: u32,
    value: String,
    rev: i64,
    /// The lease the write was sent with.
    lease: Option<Uuid>,
}

/// One random step of `a` on `app`; returns an accepted write, if it made one.
async fn step(
    f: &Fixture,
    app: &Router,
    wb: Uuid,
    a: &mut Actor,
    pick: u32,
    col: u32,
    n: usize,
) -> Option<Accepted> {
    let slug = f.slug.as_str();
    let hold =
        |a: &Actor| json!({ "client": a.client, "lease_id": a.lease.unwrap_or(Uuid::nil()) });
    match pick {
        // Write (most steps): with the lease the tab believes it holds.
        0..=4 => {
            let (s, cur) = call_on(app, slug, "GET", &format!("/{wb}"), &a.tok, &[], None).await;
            assert_eq!(s, StatusCode::OK);
            let etag = cur["__etag"].as_str().unwrap().to_string();
            let mut h = vec![("if-match", etag)];
            if let Some(l) = a.lease {
                h.push((LEASE, l.to_string()));
            }
            let value = format!("v{n}");
            let body = json!({ "ops": [{ "op": "set", "r": 0, "c": col, "input": value }] });
            let path = format!("/{wb}/tabs/s1/cells");
            let (s, v) = call_on(app, slug, "POST", &path, &a.tok, &h, Some(body)).await;
            match s {
                StatusCode::OK => {
                    let rev = v["rev"].as_i64().expect("rev in the ops answer");
                    Some(Accepted {
                        col,
                        value,
                        rev,
                        lease: a.lease,
                    })
                }
                StatusCode::CONFLICT => {
                    if v["code"] == "edit_lost" {
                        a.lease = None;
                    }
                    None
                }
                other => panic!("write answered {other}: {v}"),
            }
        }
        5 => {
            let body = json!({ "client": a.client });
            let path = format!("/{wb}/edit/start");
            let (s, v) = call_on(app, slug, "POST", &path, &a.tok, &[], Some(body)).await;
            if s == StatusCode::OK {
                a.lease = Some(lease_of(&v));
            }
            None
        }
        6 => {
            let path = format!("/{wb}/edit/release");
            call_on(app, slug, "POST", &path, &a.tok, &[], Some(hold(a))).await;
            a.lease = None;
            None
        }
        7 => {
            let body = json!({ "client": a.client });
            let path = format!("/{wb}/edit/take-over");
            let (s, v) = call_on(app, slug, "POST", &path, &a.tok, &[], Some(body)).await;
            assert_eq!(s, StatusCode::OK, "take over: {v}");
            None
        }
        8 => {
            let path = format!("/{wb}/edit/renew");
            let (s, _) = call_on(app, slug, "POST", &path, &a.tok, &[], Some(hold(a))).await;
            if s != StatusCode::OK {
                a.lease = None;
            }
            None
        }
        // Moved timestamps: the lease expires, the grace or the reserve ends.
        _ => {
            let sql = match col % 3 {
                0 => "UPDATE sheets.edit_leases SET expires_at = clock_timestamp() - interval '1 second' WHERE workbook_id = $1 AND lease_id IS NOT NULL",
                1 => "UPDATE sheets.edit_leases SET to_deadline = clock_timestamp() - interval '1 second' WHERE workbook_id = $1 AND to_user IS NOT NULL",
                _ => "UPDATE sheets.edit_leases SET to_deadline = clock_timestamp() - interval '31 seconds' WHERE workbook_id = $1 AND to_user IS NOT NULL",
            };
            sqlx::query(sql).bind(wb).execute(&f.db.pool).await.unwrap();
            let _ = a.user;
            None
        }
    }
}

/// Review focus 1: the old holder's write arrives while control is being granted. It is in the
/// `rev` the new holder loads, or refused; never accepted and overwritten.
#[tokio::test]
async fn handover_and_late_write_never_lose_an_accepted_edit() {
    let seed: u64 = std::env::var("S5_HANDOVER_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5e_ed_b3);
    eprintln!("handover seed = {seed} (S5_HANDOVER_SEED to repeat)");
    let mut rng = StdRng::seed_from_u64(seed);
    let f = fixture().await;
    let other = replica(&f).await;
    let wb = sheet_workbook(&f).await;
    let (rev0, ..) = revs(&f, wb).await;
    // Both may take over: the creator and a `sheet:manage` holder.
    let mut a = Actor {
        tok: f.owner_tok.clone(),
        user: f.owner,
        client: Uuid::new_v4(),
        lease: None,
    };
    let mut b = Actor {
        tok: f.admin_tok.clone(),
        user: f.admin,
        client: Uuid::new_v4(),
        lease: None,
    };
    let mut accepted: Vec<Accepted> = Vec::new();
    for i in 0..200 {
        let (pa, pb) = (rng.gen_range(0..10), rng.gen_range(0..10));
        let (ca, cb) = (rng.gen_range(0..8), rng.gen_range(0..8));
        let swap = rng.gen_bool(0.5);
        let (app_a, app_b) = if swap {
            (&f.app, &other)
        } else {
            (&other, &f.app)
        };
        // A lease id that is not the stored one before the round was replaced before it began
        // (ids never come back): a write sent with it must be refused.
        let stored: Option<Uuid> =
            sqlx::query_scalar("SELECT lease_id FROM sheets.edit_leases WHERE workbook_id = $1")
                .bind(wb)
                .fetch_optional(&f.db.pool)
                .await
                .unwrap()
                .flatten();
        let (ra, rb) = tokio::join!(
            step(&f, app_a, wb, &mut a, pa, ca, 2 * i),
            step(&f, app_b, wb, &mut b, pb, cb, 2 * i + 1),
        );
        for w in ra.iter().chain(rb.iter()) {
            if let Some(sent) = w.lease {
                assert_eq!(
                    Some(sent),
                    stored,
                    "seed {seed}, round {i}: a write with a replaced lease was accepted: {w:?}"
                );
            }
        }
        accepted.extend(ra);
        accepted.extend(rb);
    }
    accepted.sort_by_key(|w| w.rev);
    let (rev, ..) = revs(&f, wb).await;
    let revs_made: Vec<i64> = accepted.iter().map(|w| w.rev).collect();
    let expected: Vec<i64> = (rev0 + 1..=rev).collect();
    assert_eq!(
        revs_made, expected,
        "seed {seed}: every accepted write made exactly one rev, in order"
    );
    assert!(
        accepted.len() > 20,
        "seed {seed}: too few accepted writes ({})",
        accepted.len()
    );
    // The final document has, per cell, the last accepted write to it.
    let (s, cells) = f
        .call(
            "POST",
            &format!("/{wb}/tabs/s1/cells/read"),
            &f.owner_tok,
            Some(json!({ "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 7 } })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{cells}");
    let text = cells.to_string();
    for col in 0..8 {
        if let Some(last) = accepted.iter().rev().find(|w| w.col == col) {
            assert!(
                text.contains(&format!("\"{}\"", last.value)),
                "seed {seed}: col {col} lost {last:?}: {text}"
            );
        }
    }
    // The newest version row holds the newest accepted write (the version chain).
    let doc: Value = sqlx::query_scalar(
        "SELECT v.doc FROM sheets.workbook_versions v JOIN sheets.workbooks w \
            ON w.id = v.workbook_id AND w.version = v.version WHERE w.id = $1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let content = doc["tabs"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.tab_contents WHERE workbook_id = $1 \
            AND 'sha256:' || encode(hash, 'hex') = $2",
    )
    .bind(wb)
    .bind(&content)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(
        stored, 1,
        "seed {seed}: the current version's content is stored ({content})"
    );
}
