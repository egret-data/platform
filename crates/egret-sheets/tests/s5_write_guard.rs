//! S5 B2: the edit lease on every write (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §4.5, §5.2–§5.3, §9.1, §11). The table of §4.5 for PUT, cell ops and version restore; import
//! commit has the same table in `s4_import_routes.rs` (its upload fixture lives there).

mod common;
mod s5_common;

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

use common::{fixture, Fixture};
use s5_common::*;

/// The guarded writes this file drives.
#[derive(Clone, Copy, Debug)]
enum W {
    Put,
    Ops,
    Restore,
}

const ALL: [W; 3] = [W::Put, W::Ops, W::Restore];

fn set(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

async fn send(
    f: &Fixture,
    w: W,
    wb: Uuid,
    tok: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let (s, _, v) = match w {
        W::Put => {
            // Another workspace's workbook cannot be read back: send a plain one-tab doc.
            let (s, _, cur) = f
                .call_with("GET", &format!("/{wb}"), &f.owner_tok, &[], None)
                .await;
            let doc = match s {
                StatusCode::OK => cur["doc"].clone(),
                _ => json!({ "schema": 1, "active_tab": "s1", "tabs": [sheet_tab("s1", "S")] }),
            };
            let name = format!("n {}", Uuid::new_v4());
            let body = json!({ "name": name, "doc": doc });
            f.call_with("PUT", &format!("/{wb}"), tok, headers, Some(body))
                .await
        }
        W::Ops => {
            let body = json!({ "ops": [set(0, 0, &Uuid::new_v4().to_string())] });
            f.call_with(
                "POST",
                &format!("/{wb}/tabs/s1/cells"),
                tok,
                headers,
                Some(body),
            )
            .await
        }
        W::Restore => {
            f.call_with(
                "POST",
                &format!("/{wb}/versions/1/restore"),
                tok,
                headers,
                None,
            )
            .await
        }
    };
    (s, v)
}

/// `w` with the current ETag and the given lease headers.
async fn write(
    f: &Fixture,
    w: W,
    wb: Uuid,
    tok: &str,
    lease: Option<Uuid>,
    write_id: Option<Uuid>,
) -> (StatusCode, Value) {
    let (_, etag) = get_wb(f, wb, &f.owner_tok).await;
    let (l, i) = (
        lease.map(|u| u.to_string()),
        write_id.map(|u| u.to_string()),
    );
    let h = heads(&etag, l.as_deref(), i.as_deref());
    send(f, w, wb, tok, &h).await
}

/// What a refused write must leave alone.
async fn snapshot(f: &Fixture, wb: Uuid) -> (Value, (i64, i64, i64, i64), i64) {
    let (cur, _) = get_wb(f, wb, &f.owner_tok).await;
    let doc = json!({ "name": cur["name"], "doc": cur["doc"] });
    (doc, revs(f, wb).await, versions(f, wb).await)
}

/// A workbook with a version 1 to restore and one later save (by the owner), so every write
/// kind has something to do.
async fn workbook(f: &Fixture) -> Uuid {
    let wb = sheet_workbook(f).await;
    let (s, v) = write(f, W::Ops, wb, &f.owner_tok, None, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    wb
}

async fn refused(f: &Fixture, w: W, wb: Uuid, got: (StatusCode, Value), code: &str) {
    let (s, v) = got;
    assert_eq!(s, StatusCode::CONFLICT, "{w:?}: {v}");
    assert_eq!(v["code"], code, "{w:?}: {v}");
    let state = &v["details"]["state"];
    assert!(state.is_object(), "{w:?}: details.state: {v}");
    assert_eq!(state["rev"], revs(f, wb).await.0, "{w:?}: state is current");
    assert!(state.get("lease_id").is_none());
}

#[tokio::test]
async fn every_guarded_write_follows_the_table_of_4_5() {
    let f = fixture().await;
    for w in ALL {
        // Free: no lease row, no header — an old client saves as before.
        let wb = workbook(&f).await;
        let (s, v) = write(&f, w, wb, &f.editor_tok, None, None).await;
        assert_eq!(s, StatusCode::OK, "{w:?} free: {v}");

        // Held, right id: accepted and renewed.
        let c1 = Uuid::new_v4();
        let lease = take(&f, wb, &f.owner_tok, c1).await;
        expire(&f, wb, -5.0).await;
        let (s, v) = write(&f, w, wb, &f.owner_tok, Some(lease), None).await;
        assert_eq!(s, StatusCode::OK, "{w:?} held: {v}");
        let left = expires_in(&f, wb).await.unwrap();
        assert!(left > 50.0, "{w:?}: an accepted write renews ({left})");

        // Each refusal changes nothing.
        let before = snapshot(&f, wb).await;
        let got = write(&f, w, wb, &f.editor_tok, None, None).await;
        assert_eq!(
            got.1["error"]
                .as_str()
                .map(|e| e.ends_with("is editing this workbook.")),
            Some(true),
            "{got:?}"
        );
        refused(&f, w, wb, got, "edit_locked").await;
        let got = write(&f, w, wb, &f.owner_tok, None, None).await;
        assert_eq!(
            got.1["error"],
            "You are editing this workbook in another tab."
        );
        refused(&f, w, wb, got, "edit_locked").await;
        let got = write(&f, w, wb, &f.editor_tok, Some(Uuid::new_v4()), None).await;
        refused(&f, w, wb, got, "edit_lost").await;
        // The holder's id is good only for the holder.
        let got = write(&f, w, wb, &f.editor_tok, Some(lease), None).await;
        refused(&f, w, wb, got, "edit_lost").await;
        assert_eq!(
            snapshot(&f, wb).await,
            before,
            "{w:?}: a refusal changed something"
        );

        // Reserved for another person (a B3 hand-over after the holder released).
        let wb = workbook(&f).await;
        reserve_for(&f, wb, f.owner, Uuid::new_v4(), 1.0).await;
        let before = snapshot(&f, wb).await;
        let got = write(&f, w, wb, &f.editor_tok, None, None).await;
        refused(&f, w, wb, got, "edit_locked").await;
        assert_eq!(snapshot(&f, wb).await, before, "{w:?}: reserved");
        assert_eq!(lease_rows(&f, wb).await, 1, "{w:?}: the reservation stays");

        // Expired with nobody waiting: free again, and the stale row goes.
        let wb = workbook(&f).await;
        take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
        expire(&f, wb, 1.0).await;
        let (s, v) = write(&f, w, wb, &f.editor_tok, None, None).await;
        assert_eq!(s, StatusCode::OK, "{w:?} expired: {v}");
        assert_eq!(
            lease_rows(&f, wb).await,
            0,
            "{w:?}: the expired row is deleted"
        );
    }
}

/// A reservation (a released lease or a hand-over's grace) shuts every other writer out until its
/// deadline plus RESERVE_SECS (30 s): inside the window it is `edit_locked` and the row stays,
/// past it the row is stale, deleted, and the write goes through. Dropping the `reserved` branch
/// of `check_write`, or a zero reserve, fails here.
#[tokio::test]
async fn a_reservation_locks_writers_out_until_its_deadline_plus_the_reserve() {
    let f = fixture().await;
    for w in ALL {
        // (seconds since the deadline, the reservation still holds)
        for (ago, holds) in [(-10.0, true), (1.0, true), (29.0, true), (31.0, false)] {
            let wb = workbook(&f).await;
            reserve_for(&f, wb, f.owner, Uuid::new_v4(), ago).await;
            let before = snapshot(&f, wb).await;
            let got = write(&f, w, wb, &f.editor_tok, None, None).await;
            if holds {
                refused(&f, w, wb, got, "edit_locked").await;
                assert_eq!(snapshot(&f, wb).await, before, "{w:?} {ago}: changed");
                assert_eq!(lease_rows(&f, wb).await, 1, "{w:?} {ago}: row stays");
            } else {
                assert_eq!(got.0, StatusCode::OK, "{w:?} {ago}: {}", got.1);
                assert_eq!(lease_rows(&f, wb).await, 0, "{w:?} {ago}: stale row stays");
            }
        }
    }
}

/// Mutation 1: drop the guard in `restore_version`.
#[tokio::test]
async fn restore_without_a_lease_while_someone_holds_it_is_edit_locked() {
    let f = fixture().await;
    let wb = workbook(&f).await;
    take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let before = snapshot(&f, wb).await;
    // No If-Match either: restore keeps it optional.
    let got = send(&f, W::Restore, wb, &f.editor_tok, &[]).await;
    refused(&f, W::Restore, wb, got, "edit_locked").await;
    assert_eq!(snapshot(&f, wb).await, before);
}

/// Mutation 4: a refused write renews the lease.
#[tokio::test]
async fn a_refused_write_does_not_renew_the_lease() {
    let f = fixture().await;
    for w in ALL {
        let wb = workbook(&f).await;
        let lease = take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
        let (_, stale) = get_wb(&f, wb, &f.owner_tok).await;
        let (s, v) = write(&f, W::Put, wb, &f.owner_tok, Some(lease), None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        expire(&f, wb, -5.0).await;
        let l = lease.to_string();
        let (s, v) = send(&f, w, wb, &f.owner_tok, &heads(&stale, Some(&l), None)).await;
        assert_eq!(s, StatusCode::CONFLICT, "{w:?}: {v}");
        assert_eq!(v["code"], "version_conflict", "{w:?}: {v}");
        let left = expires_in(&f, wb).await.unwrap();
        assert!(
            left < 6.0,
            "{w:?}: a refused write renewed the lease ({left})"
        );
    }
}

#[tokio::test]
async fn applied_tells_a_retry_from_someone_elses_write() {
    let f = fixture().await;
    for w in [W::Put, W::Ops] {
        let wb = workbook(&f).await;
        let (_, etag) = get_wb(&f, wb, &f.owner_tok).await;
        let id = Uuid::new_v4().to_string();
        let h = heads(&etag, None, Some(&id));
        let (s, v) = send(&f, w, wb, &f.owner_tok, &h).await;
        assert_eq!(s, StatusCode::OK, "{w:?}: {v}");
        // The answer was lost; the same write again.
        let (s, v) = send(&f, w, wb, &f.owner_tok, &h).await;
        assert_eq!(s, StatusCode::CONFLICT, "{w:?}: {v}");
        assert_eq!(v["code"], "version_conflict");
        assert_eq!(v["details"]["applied"], true, "{w:?}: {v}");
        // Another person who happens to send the same id did not write it.
        let (s, v) = send(&f, w, wb, &f.editor_tok, &h).await;
        assert_eq!(s, StatusCode::CONFLICT, "{w:?}: {v}");
        assert_eq!(v["details"]["applied"], false, "{w:?}: {v}");
        // Another id of the same person neither.
        let other = Uuid::new_v4().to_string();
        let (s, v) = send(&f, w, wb, &f.owner_tok, &heads(&etag, None, Some(&other))).await;
        assert_eq!(s, StatusCode::CONFLICT, "{w:?}: {v}");
        assert_eq!(v["details"]["applied"], false, "{w:?}: {v}");
    }
}

async fn ops(f: &Fixture, wb: Uuid, list: Value) {
    let (_, etag) = get_wb(f, wb, &f.owner_tok).await;
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/s1/cells"),
            &f.owner_tok,
            &[("if-match", &etag)],
            Some(json!({ "ops": list })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{list}: {v}");
}

async fn put_doc(f: &Fixture, wb: Uuid, doc: Value) {
    let (_, etag) = get_wb(f, wb, &f.owner_tok).await;
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            &f.owner_tok,
            &[("if-match", &etag)],
            Some(json!({ "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{doc}: {v}");
}

#[tokio::test]
async fn layout_rev_and_doc_rev_move_by_write_kind() {
    let f = fixture().await;
    let wb = workbook(&f).await;
    // (name, ops, layout moves)
    let table = [
        ("set", json!([set(1, 1, "x")]), false),
        (
            "format",
            json!([{ "op": "format", "range": { "r0": 0, "c0": 0, "r1": 0, "c1": 1 },
                     "style": { "b": true } }]),
            false,
        ),
        (
            "resize",
            json!([{ "op": "resize", "cols": { "0": 140 } }]),
            false,
        ),
        (
            "freeze",
            json!([{ "op": "freeze", "rows": 1, "columns": 0 }]),
            false,
        ),
        (
            "insert_rows",
            json!([{ "op": "insert_rows", "at": 0, "count": 1 }]),
            true,
        ),
        (
            "delete_rows",
            json!([{ "op": "delete_rows", "at": 0, "count": 1 }]),
            true,
        ),
        (
            "insert_cols",
            json!([{ "op": "insert_cols", "at": 0, "count": 1 }]),
            true,
        ),
        (
            "delete_cols",
            json!([{ "op": "delete_cols", "at": 0, "count": 1 }]),
            true,
        ),
    ];
    for (name, list, moves) in table {
        let (_, _, layout0, doc0) = revs(&f, wb).await;
        ops(&f, wb, list).await;
        let (rev, _, layout, doc) = revs(&f, wb).await;
        assert_eq!(doc, doc0, "{name}: cell ops never move doc_rev");
        if moves {
            assert_eq!(layout, rev, "{name} moves layout_rev");
        } else {
            assert_eq!(layout, layout0, "{name} leaves layout_rev");
        }
    }

    // PUT: doc_rev always; layout_rev when the ordered tab keys or a name change.
    let (cur, _) = get_wb(&f, wb, &f.owner_tok).await;
    let mut doc = cur["doc"].clone();
    doc["tabs"][0]["name"] = json!("Renamed");
    put_doc(&f, wb, doc.clone()).await;
    let (rev, _, layout, docr) = revs(&f, wb).await;
    assert_eq!((docr, layout), (rev, rev), "a tab rename moves layout_rev");

    doc["tabs"]
        .as_array_mut()
        .unwrap()
        .push(sheet_tab("s2", "Sheet 2"));
    put_doc(&f, wb, doc.clone()).await;
    let (rev, _, layout, docr) = revs(&f, wb).await;
    assert_eq!((docr, layout), (rev, rev), "a new tab moves layout_rev");

    doc["tabs"].as_array_mut().unwrap().reverse();
    put_doc(&f, wb, doc.clone()).await;
    let (rev, _, layout, _) = revs(&f, wb).await;
    assert_eq!(layout, rev, "reordered tabs move layout_rev");

    let (s, v) = send(&f, W::Restore, wb, &f.owner_tok, &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (rev, _, layout, docr) = revs(&f, wb).await;
    assert_eq!((docr, layout), (rev, rev), "restore moves both");
    // The workbook carries both counters.
    let (cur, _) = get_wb(&f, wb, &f.owner_tok).await;
    assert_eq!(cur["layout_rev"], rev);
    assert_eq!(cur["doc_rev"], rev);
}

#[tokio::test]
async fn malformed_lease_headers_are_400_and_never_echoed() {
    let f = fixture().await;
    let wb = workbook(&f).await;
    let before = snapshot(&f, wb).await;
    let (_, etag) = get_wb(&f, wb, &f.owner_tok).await;
    for w in ALL {
        for (header, field) in [
            (LEASE, "X-Egret-Sheet-Lease"),
            (WRITE, "X-Egret-Sheet-Write"),
        ] {
            for bad in ["not-a-uuid-SECRET", "", "1234"] {
                let h = vec![("if-match", etag.as_str()), (header, bad)];
                let (s, v) = send(&f, w, wb, &f.owner_tok, &h).await;
                assert_eq!(s, StatusCode::BAD_REQUEST, "{w:?} {header}={bad:?}: {v}");
                assert_eq!(v["code"], "invalid_input");
                assert_eq!(v["details"]["field"], field, "{v}");
                assert!(!v.to_string().contains("SECRET"), "echoed: {v}");
            }
        }
    }
    assert_eq!(snapshot(&f, wb).await, before);
}

#[tokio::test]
async fn a_missing_if_match_is_428_before_the_lease_answer() {
    let f = fixture().await;
    let wb = workbook(&f).await;
    take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    for w in [W::Put, W::Ops] {
        let (s, v) = send(&f, w, wb, &f.editor_tok, &[]).await;
        assert_eq!(s, StatusCode::PRECONDITION_REQUIRED, "{w:?}: {v}");
    }
}

#[tokio::test]
async fn guarded_writes_check_access_before_the_lease() {
    let f = fixture().await;
    let wb = workbook(&f).await;
    let lease = take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let other = sheet_workbook(&f).await;
    let (_, guest_tok) = guest(&f, other).await;
    let foreign = foreign_workbook(&f).await;
    let before = snapshot(&f, wb).await;
    for w in ALL {
        // View only: 403, even with the holder's lease id.
        let (s, v) = write(&f, w, wb, &f.viewer_tok, Some(lease), None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{w:?} viewer: {v}");
        // No access at all.
        let (s, v) = write(&f, w, wb, &guest_tok, None, None).await;
        // As before S5: an id in this workspace without access is 403 (`resolve`, then the
        // object check); the edit routes answer 404 (§9).
        assert_eq!(s, StatusCode::FORBIDDEN, "{w:?} no access: {v}");
        assert_ne!(
            v["code"], "edit_locked",
            "{w:?}: the lease answer leaks to an outsider"
        );
        // Another workspace's workbook.
        let (s, v) = send(&f, w, foreign, &f.owner_tok, &[("if-match", "\"1\"")]).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{w:?} foreign: {v}");
    }
    assert_eq!(snapshot(&f, wb).await, before);
}

#[tokio::test]
async fn unguarded_routes_work_while_someone_else_holds_the_lease() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let lease = take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    // Refresh settings and a refresh run by the owner.
    f.set_manual(wb).await;
    let (s, v) = f.run(wb, &f.owner_tok).await;
    assert!(s.is_success(), "refresh/run: {s} {v}");
    // Duplicate by the owner.
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/duplicate"),
            &f.owner_tok,
            Some(json!({ "name": "Copy" })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "duplicate: {v}");
    assert_eq!(
        lease_rows(&f, wb).await,
        1,
        "nothing above touched the lease"
    );
    // Trash by the owner ends the lease; the holder's id is then lost.
    let (s, v) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "trash: {v}");
    assert_eq!(lease_rows(&f, wb).await, 0, "trash ends the lease");
    let (s, v) = renew(&f, wb, &f.editor_tok, Uuid::new_v4(), lease).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
}

/// A `MakeWriter` that keeps every log line.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// QA finding (a): a lease id is in no log line, no audit row, and no error body.
#[tokio::test]
async fn lease_ids_are_in_no_log_audit_row_or_error() {
    let logs = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::info!("capture works");

    let f = fixture().await;
    let wb = workbook(&f).await;
    f.drain_audit().await;
    let c1 = Uuid::new_v4();
    let lease = take(&f, wb, &f.owner_tok, c1).await;
    let mut bodies = Vec::new();
    for w in ALL {
        bodies.push(
            write(&f, w, wb, &f.owner_tok, Some(lease), Some(Uuid::new_v4()))
                .await
                .1,
        );
        bodies.push(write(&f, w, wb, &f.editor_tok, Some(lease), None).await.1);
        bodies.push(write(&f, w, wb, &f.editor_tok, None, None).await.1);
    }
    bodies.push(start(&f, wb, &f.editor_tok, Uuid::new_v4()).await.1);
    bodies.push(renew(&f, wb, &f.editor_tok, c1, lease).await.1);
    bodies.push(renew(&f, wb, &f.owner_tok, c1, lease).await.1);
    bodies.push(edit_state(&f, wb, &f.owner_tok, c1).await.1);
    bodies.push(release(&f, wb, &f.owner_tok, c1, lease).await.1);
    bodies.push(renew(&f, wb, &f.owner_tok, c1, lease).await.1);
    let audit = f.drain_audit().await;
    assert!(
        audit
            .iter()
            .any(|e| format!("{e:?}").contains("sheet.edit_start")),
        "the start was audited: {audit:?}"
    );

    let id = lease.to_string();
    let simple = lease.simple().to_string();
    for e in &audit {
        let row = format!("{e:?}");
        assert!(
            !row.contains(&id) && !row.contains(&simple),
            "audit row: {row}"
        );
    }
    for b in &bodies {
        assert!(!b.to_string().contains(&id), "error or state body: {b}");
    }
    std::io::stdout().flush().ok();
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("capture works"), "the log capture is live");
    assert!(
        !text.contains(&id) && !text.contains(&simple),
        "a log line has the lease id"
    );
}

/// Every non-GET `/sheets` route is either guarded by the lease or listed with the reason it is
/// not. A new route fails here until it is placed.
#[test]
fn every_sheets_write_route_is_guarded_or_listed_with_a_reason() {
    const B: &str = "/api/v1/ws/{ws}/sheets";
    const GUARDED: &[(&str, &str)] = &[
        ("put", "/{id}"),
        ("post", "/{id}/tabs/{tab}/cells"),
        ("post", "/{id}/versions/{v}/restore"),
        ("post", "/{id}/imports/{import}/commit"),
    ];
    const NOT_GUARDED: &[(&str, &str, &str)] = &[
        ("post", "", "creates a new workbook; nobody holds it"),
        ("post", "/mentions/read", "the caller's own mention marks"),
        ("put", "/settings", "workspace limits, not a workbook"),
        (
            "post",
            "/{id}/presence",
            "says where the caller is; writes nothing",
        ),
        (
            "delete",
            "/{id}",
            "permanent delete of a trashed workbook; trash ended the lease",
        ),
        (
            "post",
            "/{id}/tabs/{tab}/extract/preview",
            "a read; the extract itself is a cells op",
        ),
        ("post", "/{id}/comments", "comments are not edits (§6)"),
        (
            "post",
            "/{id}/comments/{thread}/replies",
            "comments are not edits (§6)",
        ),
        (
            "put",
            "/{id}/comments/{thread}/replies/{comment}",
            "comments are not edits (§6)",
        ),
        (
            "delete",
            "/{id}/comments/{thread}/replies/{comment}",
            "comments are not edits (§6)",
        ),
        (
            "put",
            "/{id}/comments/{thread}/resolved",
            "comments are not edits (§6)",
        ),
        (
            "post",
            "/{id}/duplicate",
            "writes a new workbook, reads this one",
        ),
        (
            "post",
            "/{id}/bookmark",
            "the caller's own bookmark; not a document edit",
        ),
        (
            "delete",
            "/{id}/bookmark",
            "the caller's own bookmark; not a document edit",
        ),
        (
            "patch",
            "/{id}/folder",
            "moves the workbook between folders; changes no document, rev or lease",
        ),
        ("post", "/{id}/edit/move-here", "a lease route"),
        ("post", "/{id}/edit/release", "a lease route"),
        ("post", "/{id}/edit/renew", "a lease route"),
        ("post", "/{id}/edit/requests", "a lease route"),
        ("delete", "/{id}/edit/requests/{request}", "a lease route"),
        (
            "post",
            "/{id}/edit/requests/{request}/answer",
            "a lease route",
        ),
        ("post", "/{id}/edit/start", "a lease route"),
        ("post", "/{id}/edit/take-over", "a lease route"),
        (
            "delete",
            "/{id}/exports/{job}",
            "the caller's own export job",
        ),
        ("post", "/{id}/formula/check", "reads only"),
        (
            "post",
            "/{id}/imports",
            "an upload; the workbook changes at commit",
        ),
        (
            "delete",
            "/{id}/imports/{import}",
            "the caller's own upload",
        ),
        (
            "put",
            "/{id}/refresh",
            "refresh policy, owner or manage only (§4.6)",
        ),
        (
            "post",
            "/{id}/refresh/run",
            "data refresh, not a document edit (§4.6)",
        ),
        (
            "post",
            "/{id}/restore",
            "out of the trash; trash ended the lease",
        ),
        (
            "put",
            "/{id}/tables/{object}/row-key",
            "row keys for comments (B5)",
        ),
        ("post", "/{id}/mention-candidates", "reads only"),
        ("post", "/{id}/tabs/{tab}/cells/format-view", "reads only"),
        ("post", "/{id}/tabs/{tab}/cells/read", "reads only"),
        ("post", "/{id}/tabs/{tab}/count", "reads only"),
        ("post", "/{id}/tabs/{tab}/edge", "reads only"),
        ("post", "/{id}/tabs/{tab}/export", "reads only"),
        ("post", "/{id}/tabs/{tab}/open", "a viewer session"),
        (
            "post",
            "/{id}/tabs/{tab}/refresh",
            "the caller's own data snapshot",
        ),
        ("post", "/{id}/tabs/{tab}/pivots/run", "reads only"),
        ("post", "/{id}/tabs/{tab}/summary", "reads only"),
        ("post", "/{id}/tabs/{tab}/viz/drill", "reads only"),
        ("post", "/{id}/tabs/{tab}/viz/run", "reads only"),
        ("post", "/{id}/tabs/{tab}/window", "reads only"),
        ("delete", "/{id}/tabs/{tab}/window-build", "cancels a read"),
        ("post", "/{id}/trash", "owner or manage; ends the lease"),
    ];
    let doc = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let mut unplaced = Vec::new();
    for (path, ops) in doc["paths"].as_object().unwrap() {
        let Some(rest) = path.strip_prefix(B) else {
            continue;
        };
        for (method, op) in ops.as_object().unwrap() {
            if method == "get" || method == "parameters" {
                continue;
            }
            let guarded = GUARDED.iter().any(|(m, p)| *m == method && *p == rest);
            let listed = NOT_GUARDED
                .iter()
                .any(|(m, p, _)| *m == method && *p == rest);
            match (guarded, listed) {
                (true, false) => {
                    let names: Vec<&str> = op["parameters"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|p| p["name"].as_str()).collect())
                        .unwrap_or_default();
                    for h in ["X-Egret-Sheet-Lease", "X-Egret-Sheet-Write"] {
                        assert!(names.contains(&h), "{method} {path}: no {h}");
                    }
                    let conflict = op["responses"]["409"]["description"].as_str().unwrap_or("");
                    assert!(
                        conflict.contains("edit_locked") && conflict.contains("edit_lost"),
                        "{method} {path}: 409 does not name edit_locked and edit_lost"
                    );
                }
                (false, true) => {}
                _ => unplaced.push(format!("{method} {path}")),
            }
        }
    }
    assert!(
        unplaced.is_empty(),
        "place in GUARDED or NOT_GUARDED: {unplaced:?}"
    );
    for (_, _, why) in NOT_GUARDED {
        assert!(!why.is_empty());
    }
}

fn data_tab(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "data",
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": "SELECT 1 AS a" },
            "calculated": [{ "id": "c_1", "name": "Total", "formula": "=[a]*2" }],
            "columns": [{ "id": "a", "label": "Amount", "hidden": false, "width": 100,
                          "format": { "kind": "general" } }],
            "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] })
}

/// A change to a document, for [`put_moves_layout`].
type Edit = Box<dyn FnOnce(&mut Value)>;

/// A PUT of `edit(doc)`; whether it moved `layout_rev` (it always moves `doc_rev`).
async fn put_moves_layout(f: &Fixture, wb: Uuid, edit: impl FnOnce(&mut Value)) -> bool {
    let (cur, _) = get_wb(f, wb, &f.owner_tok).await;
    let mut doc = cur["doc"].clone();
    edit(&mut doc);
    let (_, _, layout0, _) = revs(f, wb).await;
    put_doc(f, wb, doc).await;
    let (rev, _, layout, docr) = revs(f, wb).await;
    assert_eq!(docr, rev, "a PUT always moves doc_rev");
    assert!(
        layout == rev || layout == layout0,
        "layout_rev is old or new"
    );
    layout == rev
}

/// S5 F3a: an unsent formula such as `=Orders!A1` must not be replayed after a rename, so any
/// name a formula can refer to (tab name, data column name or key) moves `layout_rev`.
#[tokio::test]
async fn renames_move_layout_rev_and_format_changes_do_not() {
    let f = fixture().await;
    let wb = workbook(&f).await;
    let two = |d: &mut Value| {
        d["tabs"] = json!([
            sheet_tab("s1", "Sheet 1"),
            sheet_tab("s2", "Orders"),
            data_tab("d1", "Data")
        ]);
    };
    assert!(put_moves_layout(&f, wb, two).await, "new tabs");

    let table: [(&str, Edit, bool); 9] = [
        (
            "tab rename",
            Box::new(|d| d["tabs"][1]["name"] = json!("Sales")),
            true,
        ),
        (
            "data tab rename",
            Box::new(|d| d["tabs"][2]["name"] = json!("Data 2")),
            true,
        ),
        (
            "swap two names in one PUT",
            Box::new(|d| {
                let a = d["tabs"][0]["name"].clone();
                d["tabs"][0]["name"] = d["tabs"][1]["name"].clone();
                d["tabs"][1]["name"] = a;
            }),
            true,
        ),
        (
            "calculated column rename",
            Box::new(|d| d["tabs"][2]["calculated"][0]["name"] = json!("Sum")),
            true,
        ),
        (
            "calculated column key",
            Box::new(|d| d["tabs"][2]["calculated"][0]["id"] = json!("c_9")),
            true,
        ),
        (
            "column label",
            Box::new(|d| d["tabs"][2]["columns"][0]["label"] = json!("Amt")),
            true,
        ),
        (
            "width, format, freeze and active tab",
            Box::new(|d| {
                d["tabs"][2]["columns"][0]["width"] = json!(180);
                d["tabs"][2]["columns"][0]["format"] = json!({ "kind": "text" });
                d["tabs"][2]["frozen"] = json!({ "columns": 1 });
                d["active_tab"] = json!("s2");
            }),
            false,
        ),
        (
            "a new unlabelled column entry (a first resize)",
            Box::new(|d| {
                d["tabs"][2]["columns"].as_array_mut().unwrap().push(json!({
                    "id": "b", "label": null, "hidden": false, "width": 90,
                    "format": { "kind": "general" } }));
            }),
            false,
        ),
        ("the same names sent again", Box::new(|_| {}), false),
    ];
    for (name, edit, moves) in table {
        assert_eq!(put_moves_layout(&f, wb, edit).await, moves, "{name}");
    }
}

/// G7a's merge and unmerge ride the cell-ops route, so the lease guard covers them: while
/// someone else holds the lease neither op applies, and nothing of the workbook moves.
#[tokio::test]
async fn merge_and_unmerge_ops_go_through_the_lease_check() {
    let f = fixture().await;
    let range = json!({ "r0": 1, "c0": 1, "r1": 2, "c1": 2 });
    let merge = json!([{ "op": "merge", "range": range, "mode": "all" }]);
    let unmerge = json!([{ "op": "unmerge", "range": range }]);
    let post = |list: Value, wb: Uuid, tok: String, hdr: Vec<(String, String)>| {
        let f = &f;
        async move {
            let h: Vec<(&str, &str)> = hdr.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            let (s, _, v) = f
                .call_with(
                    "POST",
                    &format!("/{wb}/tabs/s1/cells"),
                    &tok,
                    &h,
                    Some(json!({ "ops": list })),
                )
                .await;
            (s, v)
        }
    };
    let wb = workbook(&f).await;
    let holder = Uuid::new_v4();
    let lease = take(&f, wb, &f.owner_tok, holder).await;

    // Someone else, with and without a stale lease header: refused, nothing changes.
    for (list, what) in [(merge.clone(), "merge"), (unmerge.clone(), "unmerge")] {
        let before = snapshot(&f, wb).await;
        let (_, etag) = get_wb(&f, wb, &f.owner_tok).await;
        let wrong = Uuid::new_v4().to_string();
        for lease_hdr in [None, Some(wrong)] {
            let mut h = vec![("if-match".to_string(), etag.clone())];
            if let Some(l) = lease_hdr {
                h.push((LEASE.to_string(), l));
            }
            let (s, v) = post(list.clone(), wb, f.editor_tok.clone(), h).await;
            assert_eq!(s, StatusCode::CONFLICT, "{what}: {v}");
            assert!(
                matches!(v["code"].as_str(), Some("edit_locked" | "edit_lost")),
                "{what}: {v}"
            );
        }
        assert_eq!(
            snapshot(&f, wb).await,
            before,
            "{what} changed the workbook"
        );
    }

    // The holder merges and unmerges with the lease id.
    for list in [merge, unmerge] {
        let (_, etag) = get_wb(&f, wb, &f.owner_tok).await;
        let h = vec![
            ("if-match".to_string(), etag),
            (LEASE.to_string(), lease.to_string()),
        ];
        let (s, v) = post(list, wb, f.owner_tok.clone(), h).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
}
