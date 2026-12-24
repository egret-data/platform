//! S5 B2: the edit lease (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §4.2–§4.3, §9.1).
//! Times are moved on the lease row with `clock_timestamp()`; nothing sleeps.

mod common;
mod s5_common;

use axum::http::StatusCode;
use egret_core::ids::UserId;
use egret_sheets::collab::dto::{EditAnswer, EditGrant, EditHold};
use egret_sheets::collab::lease::{self, LeaseCheck, StartOutcome, Via, WriteGuard};
use serde_json::json;
use uuid::Uuid;

use common::fixture;
use s5_common::*;

#[tokio::test]
async fn parallel_starts_give_exactly_one_lease() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (a, b) = tokio::join!(
        start(&f, wb, &f.owner_tok, Uuid::new_v4()),
        start(&f, wb, &f.editor_tok, Uuid::new_v4()),
    );
    let granted = [&a, &b]
        .iter()
        .filter(|(s, _)| *s == StatusCode::OK)
        .count();
    assert_eq!(granted, 1, "{a:?} {b:?}");
    let refused = if a.0 == StatusCode::OK { &b } else { &a };
    assert_eq!(refused.0, StatusCode::CONFLICT, "{refused:?}");
    assert_eq!(refused.1["code"], "edit_locked");
    assert_eq!(refused.1["details"]["state"]["status"], "held");
    assert!(refused.1["details"]["state"].get("lease_id").is_none());
    assert_eq!(lease_rows(&f, wb).await, 1);
}

#[tokio::test]
async fn same_user_in_a_second_client_is_refused() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (c1, c2) = (Uuid::new_v4(), Uuid::new_v4());
    let grant = start(&f, wb, &f.owner_tok, c1).await;
    assert_eq!(grant.0, StatusCode::OK, "{grant:?}");
    assert_eq!(grant.1["renew_every_ms"], 15_000);
    let st = &grant.1["state"];
    assert_eq!(st["status"], "held");
    assert_eq!(st["holder"]["you"], true);
    assert_eq!(st["holder"]["this_client"], true);

    let (s, v) = start(&f, wb, &f.owner_tok, c2).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_locked");
    assert_eq!(v["error"], "You are editing this workbook in another tab.");
    assert_eq!(v["details"]["state"]["holder"]["you"], true);
    assert_eq!(v["details"]["state"]["holder"]["this_client"], false);

    // Someone else sees the holder's name.
    let (s, v) = start(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let name = v["details"]["state"]["holder"]["user"]["name"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(v["error"], format!("{name} is editing this workbook."));
    assert_eq!(v["details"]["state"]["holder"]["you"], false);
}

/// Mutation "compare only the user, not the id": the old id of the same user must stop working.
#[tokio::test]
async fn start_again_by_the_holders_client_gives_a_new_id_and_the_old_one_stops_working() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c1 = Uuid::new_v4();
    let old = take(&f, wb, &f.owner_tok, c1).await;
    let new = take(&f, wb, &f.owner_tok, c1).await;
    assert_ne!(old, new);

    let (s, v) = renew(&f, wb, &f.owner_tok, c1, old).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
    let (s, v) = put_with(&f, wb, &f.owner_tok, Some(old), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
    assert_eq!(
        v["error"],
        "You no longer have control of this workbook. Your unsent changes are kept in this tab."
    );

    let (s, v) = put_with(&f, wb, &f.owner_tok, Some(new), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = renew(&f, wb, &f.owner_tok, c1, new).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[tokio::test]
async fn renew_extends_the_lease() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c = Uuid::new_v4();
    let l = take(&f, wb, &f.owner_tok, c).await;
    expire(&f, wb, -5.0).await;
    assert!(expires_in(&f, wb).await.unwrap() < 6.0);
    let (s, v) = renew(&f, wb, &f.owner_tok, c, l).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let left = expires_in(&f, wb).await.unwrap();
    assert!(left > 55.0 && left <= 60.0, "{left}");
    assert_eq!(v["status"], "held");
    assert_eq!(v["holder"]["this_client"], true);
    assert!(v["remaining_ms"].as_u64().unwrap() > 55_000, "{v}");
    assert!(v.get("lease_id").is_none());

    // Another tab of the same user, or another user, cannot renew it.
    let (s, v) = renew(&f, wb, &f.owner_tok, Uuid::new_v4(), l).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
    let (s, v) = renew(&f, wb, &f.editor_tok, c, l).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
}

/// Review focus 4: the laptop slept, nobody took over, it goes on.
#[tokio::test]
async fn expired_lease_still_writes_if_nobody_took_it() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c = Uuid::new_v4();
    let l = take(&f, wb, &f.owner_tok, c).await;
    expire(&f, wb, 3600.0).await;
    let (_, v) = edit_state(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(v["status"], "free", "{v}");

    let (s, v) = put_with(&f, wb, &f.owner_tok, Some(l), Some(Uuid::new_v4())).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The accepted write renewed it.
    assert!(expires_in(&f, wb).await.unwrap() > 55.0);
    let (s, v) = renew(&f, wb, &f.owner_tok, c, l).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "held");
}

#[tokio::test]
async fn an_expired_lease_can_be_started_by_someone_else_then_the_old_id_is_lost() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c = Uuid::new_v4();
    let old = take(&f, wb, &f.owner_tok, c).await;
    expire(&f, wb, 1.0).await;
    f.drain_audit().await;
    let new = take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    assert_ne!(old, new);
    let events = f.drain_audit().await;
    let d = common::sheet_mutation(&events, "sheet.edit_start", wb).expect("edit_start");
    assert_eq!(d["via"], "expired");
    assert_eq!(d["from_user"], f.owner.to_string());

    let (s, v) = put_with(&f, wb, &f.owner_tok, Some(old), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
    let (s, v) = renew(&f, wb, &f.owner_tok, c, old).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
    assert_eq!(v["details"]["state"]["holder"]["you"], false);
}

#[tokio::test]
async fn release_twice_is_fine() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c = Uuid::new_v4();
    let l = take(&f, wb, &f.owner_tok, c).await;
    let (s, v) = release(&f, wb, &f.owner_tok, c, l).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (s, v) = release(&f, wb, &f.owner_tok, c, l).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(lease_rows(&f, wb).await, 0);
    // Someone else's release of a lease that is not theirs changes nothing.
    let l2 = take(&f, wb, &f.editor_tok, c).await;
    let (s, _) = release(&f, wb, &f.owner_tok, c, l2).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(lease_rows(&f, wb).await, 1);
}

#[tokio::test]
async fn release_with_a_handover_pending_keeps_the_row_reserved_for_the_receiver() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (c, to_client) = (Uuid::new_v4(), Uuid::new_v4());
    let l = take(&f, wb, &f.owner_tok, c).await;
    sqlx::query(
        "UPDATE sheets.edit_leases SET to_user = $2, to_client = $3, to_reason = 'request', \
                to_deadline = clock_timestamp() + interval '10 seconds' WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(f.editor)
    .bind(to_client)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (s, _) = release(&f, wb, &f.owner_tok, c, l).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = edit_state(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(v["status"], "reserved", "{v}");
    assert_eq!(v["handover"]["ready"], true);
    // Only the receiver's tab may start; the owner's write without a lease is locked out.
    let (s, v) = start(&f, wb, &f.owner_tok, c).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (s, v) = put_with(&f, wb, &f.owner_tok, None, None).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_locked");
    f.drain_audit().await;
    take(&f, wb, &f.editor_tok, to_client).await;
    let events = f.drain_audit().await;
    let d = common::sheet_mutation(&events, "sheet.edit_start", wb).expect("edit_start");
    assert_eq!(d["via"], "request");
}

#[tokio::test]
async fn start_on_a_trashed_workbook_is_404() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, v) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (s, v) = start(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(lease_rows(&f, wb).await, 0);
}

#[tokio::test]
async fn renewing_after_sheet_write_was_removed_ends_the_lease() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c = Uuid::new_v4();
    let l = take(&f, wb, &f.editor_tok, c).await;
    set_ws_role(&f, f.editor, "ws_viewer").await;
    let (s, v) = renew(&f, wb, &f.editor_tok, c, l).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "edit_lost");
    assert_eq!(v["details"]["state"]["status"], "free");
    assert_eq!(v["details"]["state"]["can"]["edit"], false);
    assert_eq!(lease_rows(&f, wb).await, 0);
    take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
}

/// Mutation "`now()` for `clock_timestamp()`": a transaction that started before the lease ran
/// out must still see it as expired. `now()` is the transaction start, so it would say Locked.
#[tokio::test]
async fn the_lease_clock_is_the_statement_clock_not_the_transaction_start() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let mut tx = f.db.pool.begin().await.unwrap();
    // Fix the transaction start before the lease runs out.
    let _: (i32,) = sqlx::query_as("SELECT 1")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    // Another connection: the lease runs out now, after the transaction started.
    sqlx::query(
        "UPDATE sheets.edit_leases SET expires_at = clock_timestamp() WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let g = WriteGuard::none(UserId(f.editor));
    let check = lease::check_write(&mut tx, wb, &g).await.unwrap();
    assert_eq!(check, LeaseCheck::Free);
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn check_write_follows_the_table_of_4_5() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let owner = UserId(f.owner);
    let check = |g: WriteGuard| {
        let db = f.db.clone();
        async move {
            let mut tx = db.pool.begin().await.unwrap();
            let c = lease::check_write(&mut tx, wb, &g).await.unwrap();
            tx.rollback().await.unwrap();
            c
        }
    };
    let none = WriteGuard::none(owner);
    let with = |l: Uuid| WriteGuard {
        user: owner,
        lease: Some(l),
        write_id: None,
    };
    assert_eq!(check(none).await, LeaseCheck::Free);
    assert_eq!(check(with(Uuid::new_v4())).await, LeaseCheck::Lost);
    let l = take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    assert_eq!(check(with(l)).await, LeaseCheck::Held);
    assert_eq!(check(none).await, LeaseCheck::Locked);
    assert_eq!(check(with(Uuid::new_v4())).await, LeaseCheck::Lost);
    // The id is only good for the user it was granted to.
    let stolen = WriteGuard {
        user: UserId(f.editor),
        lease: Some(l),
        write_id: None,
    };
    assert_eq!(check(stolen).await, LeaseCheck::Lost);
    expire(&f, wb, 1.0).await;
    assert_eq!(check(with(l)).await, LeaseCheck::Held);
    assert_eq!(check(none).await, LeaseCheck::Free);
}

#[tokio::test]
async fn lease_ids_print_redacted() {
    let secret = Uuid::new_v4();
    let s = secret.to_string();
    let client = Uuid::new_v4();
    let printed = [
        format!(
            "{:?}",
            WriteGuard {
                user: UserId(Uuid::new_v4()),
                lease: Some(secret),
                write_id: None,
            }
        ),
        format!(
            "{:?}",
            StartOutcome::Granted {
                lease_id: secret,
                via: Some(Via::Free),
                from_user: None,
                version: 1,
            }
        ),
        format!(
            "{:?}",
            EditHold {
                client,
                lease_id: secret
            }
        ),
        format!(
            "{:?}",
            EditAnswer {
                client,
                lease_id: secret,
                give: true
            }
        ),
    ];
    for p in &printed {
        assert!(!p.contains(&s), "{p}");
        assert!(!p.contains(&secret.simple().to_string()), "{p}");
        assert!(p.contains("redacted"), "{p}");
    }
    let grant: EditGrant = serde_json::from_value(json!({
        "lease_id": secret, "renew_every_ms": 15000,
        "state": { "status": "free", "holder": null, "remaining_ms": null, "idle_ms": null,
                   "handover": null, "requests": [], "can": { "edit": true, "take_over": false,
                   "comment": false }, "rev": 1, "version": 1, "layout_rev": 1, "doc_rev": 1,
                   "refresh_point_at": null, "refresh_min_ms": 1000 }
    }))
    .unwrap();
    let p = format!("{grant:?}");
    assert!(!p.contains(&s), "{p}");
    // The holder's own response still carries it.
    assert_eq!(serde_json::to_value(&grant).unwrap()["lease_id"], s);
}

#[tokio::test]
async fn edit_routes_answer_404_without_read_and_403_without_write() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let (_, guest_tok) = guest(&f, other).await;
    let foreign = foreign_workbook(&f).await;
    let c = Uuid::new_v4();
    let l = take(&f, wb, &f.owner_tok, c).await;
    let hold = json!({ "client": c, "lease_id": l });
    let routes = [
        ("GET", format!("/{{wb}}/edit?client={c}"), None),
        (
            "POST",
            "/{wb}/edit/start".to_string(),
            Some(json!({ "client": c })),
        ),
        ("POST", "/{wb}/edit/renew".to_string(), Some(hold.clone())),
        ("POST", "/{wb}/edit/release".to_string(), Some(hold.clone())),
    ];
    for (m, p, body) in &routes {
        // No access to this workbook (a guest of another one), or another workspace's id.
        for (who, tok, id) in [
            ("guest", guest_tok.as_str(), wb),
            ("other workspace", f.owner_tok.as_str(), foreign),
        ] {
            let path = p.replace("{wb}", &id.to_string());
            let (s, v) = f.call(m, &path, tok, body.clone()).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{who} {m} {path}: {v}");
        }
    }
    // View only: may read the state and release (nothing of theirs), not start or renew.
    let (s, v) = edit_state(&f, wb, &f.viewer_tok, c).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["can"]["edit"], false);
    assert_eq!(v["holder"]["you"], false);
    let (s, v) = start(&f, wb, &f.viewer_tok, c).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    let (s, v) = release(&f, wb, &f.viewer_tok, c, l).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(
        lease_rows(&f, wb).await,
        1,
        "a viewer's release changes nothing"
    );
    // Malformed bodies and queries.
    let (s, v) = f
        .call(
            "GET",
            &format!("/{wb}/edit?client=nope"),
            &f.viewer_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/edit/start"),
            &f.owner_tok,
            Some(json!({ "client": c, "lease_id": l })),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "unknown field: {v}");
}

#[tokio::test]
async fn only_the_holders_tab_ever_receives_the_lease_id() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let c = Uuid::new_v4();
    let l = take(&f, wb, &f.owner_tok, c).await;
    let s = l.to_string();
    let mut bodies = Vec::new();
    for tok in [&f.owner_tok, &f.editor_tok, &f.viewer_tok] {
        bodies.push(edit_state(&f, wb, tok, c).await.1);
        bodies.push(edit_state(&f, wb, tok, Uuid::new_v4()).await.1);
    }
    bodies.push(start(&f, wb, &f.editor_tok, Uuid::new_v4()).await.1);
    bodies.push(renew(&f, wb, &f.owner_tok, c, l).await.1);
    bodies.push(put_with(&f, wb, &f.editor_tok, None, None).await.1);
    bodies.push(
        put_with(&f, wb, &f.editor_tok, Some(Uuid::new_v4()), None)
            .await
            .1,
    );
    bodies.push(
        f.call("GET", &format!("/{wb}"), &f.viewer_tok, None)
            .await
            .1,
    );
    for b in &bodies {
        assert!(!b.to_string().contains(&s), "{b}");
    }
    // The owner's own state view knows it is the holder's tab.
    let (_, v) = edit_state(&f, wb, &f.owner_tok, c).await;
    assert_eq!(v["holder"]["this_client"], true);
    assert!(v["idle_ms"].is_u64(), "{v}");
    let (_, v) = edit_state(&f, wb, &f.editor_tok, c).await;
    assert!(v["idle_ms"].is_null(), "{v}");
}
