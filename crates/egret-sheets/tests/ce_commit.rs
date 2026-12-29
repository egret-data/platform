//! Co-editing T7 — the commit path (plan 2026-12-28-r5-sheets-coedit-plan.md, "T7"): writes made
//! on an older rev are moved past what others committed since, logged, and answered again to a
//! retry. With the setting off nothing changes (`ce_off_same.rs`).

mod common;
mod s5_common;

use std::collections::BTreeMap;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use axum::Router;
use common::{fixture_fresh_with, fixture_with, Fixture};
use egret_sheets::sheets_app;
use s5_common::*;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

/// A server that can co-edit, with the setting on, and a workbook of one empty sheet (rev 1).
struct Bench {
    f: Fixture,
    wb: Uuid,
}

impl Bench {
    async fn new() -> Self {
        Self::with(true).await
    }

    async fn with(together: bool) -> Self {
        let f = fixture_with(|st| {
            st.sheets.coedit_ready = true;
            st.sheets.doc_schema = 2;
        })
        .await;
        if together {
            set(&f, "on").await;
        }
        let wb = sheet_workbook(&f).await;
        Self { f, wb }
    }

    fn writer(&self) -> Writer<'_> {
        self.writer_as(&self.f.owner_tok)
    }

    fn writer_as<'a>(&'a self, tok: &'a str) -> Writer<'a> {
        Writer {
            app: self.f.app.clone(),
            slug: &self.f.slug,
            wb: self.wb,
            tok,
            client: Uuid::new_v4(),
        }
    }

    /// The same server again, as a second replica: its own lanes, cache and permits.
    fn replica(&self) -> Router {
        let mut st = self.f.state.clone();
        st.sheets = Default::default();
        st.sheets.coedit_ready = true;
        st.sheets.doc_schema = 2;
        sheets_app(st)
    }

    async fn rev(&self) -> i64 {
        revs(&self.f, self.wb).await.0
    }

    /// The typed text of every filled cell of `A1:J300`, by `(r, c)`.
    async fn cells(&self) -> BTreeMap<(u64, u64), String> {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/s1/cells/read", self.wb),
                &self.f.owner_tok,
                Some(json!({ "range": { "r0": 0, "c0": 0, "r1": 299, "c1": 9 } })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["cells"]
            .as_array()
            .expect("cells")
            .iter()
            .filter_map(|c| {
                let at = (c["r"].as_u64()?, c["c"].as_u64()?);
                Some((at, c["i"].as_str()?.to_string()))
            })
            .collect()
    }

    /// `(seq, author, client)` of every log row, oldest first.
    async fn log(&self) -> Vec<(i64, Uuid, Uuid)> {
        sqlx::query_as(
            "SELECT seq, author, client FROM sheets.workbook_ops \
              WHERE workbook_id = $1 ORDER BY seq",
        )
        .bind(self.wb)
        .fetch_all(&self.f.db.pool)
        .await
        .unwrap()
    }
}

async fn set(f: &Fixture, coedit: &str) {
    let body = json!({ "coedit": coedit });
    let (s, v) = f.call("PUT", "/settings", &f.admin_tok, Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

/// One browser tab.
struct Writer<'a> {
    app: Router,
    slug: &'a str,
    wb: Uuid,
    tok: &'a str,
    client: Uuid,
}

impl Writer<'_> {
    fn on(mut self, app: Router) -> Self {
        self.app = app;
        self
    }

    fn request(&self, heads: &[(&str, &str)]) -> axum::http::request::Builder {
        let mut req = Request::builder()
            .method("POST")
            .uri(format!(
                "/v1/ws/{}/sheets/{}/tabs/s1/cells",
                self.slug, self.wb
            ))
            .header("Cookie", format!("egret_session={}", self.tok))
            .header("content-type", "application/json");
        for (k, v) in heads {
            req = req.header(*k, *v);
        }
        req
    }

    async fn send(&self, heads: &[(&str, &str)], body: Value) -> (u16, Value) {
        let req = self
            .request(heads)
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn write_as(&self, id: Uuid, base: i64, ops: Value) -> (u16, Value) {
        let body = json!({ "ops": ops, "base_rev": base, "client": self.client });
        self.send(&[(WRITE, &id.to_string())], body).await
    }

    async fn write(&self, base: i64, ops: Value) -> (u16, Value) {
        self.write_as(Uuid::new_v4(), base, ops).await
    }

    async fn ok(&self, base: i64, ops: Value) -> Value {
        let (s, v) = self.write(base, ops).await;
        assert_eq!(s, 200, "{v}");
        v
    }
}

fn put(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

fn texts(list: &[(u64, u64, &str)]) -> BTreeMap<(u64, u64), String> {
    list.iter()
        .map(|(r, c, t)| ((*r, *c), t.to_string()))
        .collect()
}

// ── the log and the rebase ──────────────────────────────────────────────────

#[tokio::test]
async fn a_write_on_an_old_rev_is_moved_to_where_its_cells_are() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    one.ok(1, json!([put(2, 0, "old")])).await;
    one.ok(2, json!([{ "op": "insert_rows", "at": 0, "count": 3 }]))
        .await;
    // Made on rev 2: row 3 is row 6 by now.
    let v = two.ok(2, json!([put(2, 1, "late")])).await;
    assert_eq!(
        (v["rev"].as_i64(), v["rebased"].as_bool()),
        (Some(4), Some(true)),
        "{v}"
    );
    assert_eq!(v.get("dropped"), None, "{v}");
    assert_eq!(b.cells().await, texts(&[(5, 0, "old"), (5, 1, "late")]));
    let seqs: Vec<i64> = b.log().await.iter().map(|r| r.0).collect();
    assert_eq!(seqs, [2, 3, 4]);
    assert_eq!(b.log().await[2].2, two.client);
}

/// A delete made before somebody inserted a row inside its range is split around that row.
#[tokio::test]
async fn a_late_delete_leaves_the_row_somebody_inserted_inside_it() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    let rows: Vec<Value> = (0..6).map(|r| put(r, 0, &format!("r{r}"))).collect();
    one.ok(1, json!(rows)).await;
    one.ok(2, json!([{ "op": "insert_rows", "at": 2, "count": 1 }]))
        .await;
    one.ok(3, json!([put(2, 0, "LAN-NEW")])).await;
    // Made on rev 2, where rows 1 to 3 are r1, r2 and r3.
    let v = two
        .ok(2, json!([{ "op": "delete_rows", "at": 1, "count": 3 }]))
        .await;
    assert_eq!(v["rebased"], true, "{v}");
    let left = [(0, 0, "r0"), (1, 0, "LAN-NEW"), (2, 0, "r4"), (3, 0, "r5")];
    assert_eq!(b.cells().await, texts(&left));
}

#[tokio::test]
async fn a_change_with_no_place_left_is_dropped_and_says_who() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    one.ok(1, json!([put(0, 0, "a")])).await;
    one.ok(2, json!([{ "op": "delete_rows", "at": 4, "count": 2 }]))
        .await;
    let v = two.ok(2, json!([put(4, 0, "gone")])).await;
    assert_eq!(v["rev"], 3, "nothing is written: {v}");
    assert_eq!(v["dropped"][0]["index"], 0, "{v}");
    assert_eq!(v["dropped"][0]["reason"], "deleted", "{v}");
    assert_eq!(v["dropped"][0]["by"]["id"], json!(b.f.owner), "{v}");
    assert_eq!(v["reload"], true, "{v}");
    assert_eq!(b.log().await.len(), 2);
}

#[tokio::test]
async fn a_write_with_nothing_left_to_apply_answers_the_sheet_size() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    one.ok(1, json!([put(0, 0, "a"), put(1500, 40, "far")]))
        .await;
    one.ok(2, json!([{ "op": "delete_rows", "at": 4, "count": 2 }]))
        .await;
    let v = two.ok(2, json!([put(4, 0, "gone")])).await;
    assert_eq!(v["dropped"][0]["reason"], "deleted", "{v}");
    assert_eq!(
        (v["rows"].as_u64(), v["cols"].as_u64()),
        (Some(1499), Some(41)),
        "{v}"
    );
}

#[tokio::test]
async fn a_merge_on_an_old_rev_moves_with_the_rows() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    one.ok(1, json!([{ "op": "insert_rows", "at": 0, "count": 2 }]))
        .await;
    let merge =
        json!([{ "op": "merge", "range": { "r0": 3, "c0": 0, "r1": 3, "c1": 1 }, "mode": "all" }]);
    let v = two.ok(1, merge).await;
    assert_eq!(v["rebased"], true, "{v}");
    let inverse = &v["inverse"][0];
    assert_eq!(inverse["range"]["r0"], 5, "{v}");
    assert_eq!(b.log().await.len(), 2);
}

#[tokio::test]
async fn a_formula_with_a_sheets_old_name_follows_the_rename() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    let (s, v) =
        b.f.call("GET", &format!("/{}", b.wb), &b.f.owner_tok, None)
            .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let old = v["doc"]["tabs"][0]["name"].as_str().unwrap().to_string();
    one.ok(1, json!([put(0, 0, "7")])).await;
    // A row is inserted while the sheet still has the old name, then it is renamed.
    one.ok(2, json!([{ "op": "insert_rows", "at": 0, "count": 1 }]))
        .await;
    one.ok(
        3,
        json!([{ "op": "tab_rename", "key": "s1", "name": "Second" }]),
    )
    .await;
    two.ok(2, json!([put(2, 0, &format!("='{old}'!A1"))])).await;
    assert_eq!(b.cells().await[&(3, 0)], "=Second!A2");
}

#[tokio::test]
async fn a_base_the_log_does_not_reach_is_version_too_old() {
    let b = Bench::new().await;
    let one = b.writer();
    for rev in 1..4 {
        one.ok(rev, json!([put(rev as u32, 0, "x")])).await;
    }
    // A write made while the setting was off leaves such a gap.
    sqlx::query("DELETE FROM sheets.workbook_ops WHERE workbook_id = $1 AND seq = 3")
        .bind(b.wb)
        .execute(&b.f.db.pool)
        .await
        .unwrap();
    for base in [1, 2] {
        let (s, v) = one.write(base, json!([put(9, 0, "y")])).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (409, Some("version_too_old")),
            "{v}"
        );
        assert_eq!(v["details"]["current_rev"], 4, "{v}");
    }
    one.ok(3, json!([put(9, 0, "y")])).await;
}

#[tokio::test]
async fn a_base_newer_than_the_workbook_or_out_of_bounds_is_400() {
    let b = Bench::new().await;
    let one = b.writer();
    let (s, v) = one.write(2, json!([put(0, 0, "a")])).await;
    assert_eq!(
        (s, v["details"]["field"].as_str()),
        (400, Some("base_rev")),
        "{v}"
    );
    one.ok(1, json!([put(0, 0, "a")])).await;
    one.ok(2, json!([{ "op": "insert_rows", "at": 0, "count": 1 }]))
        .await;
    // Sizes are checked before anything is moved.
    let huge = json!({ "r0": 0, "c0": 0, "r1": 4294967295u32, "c1": 4294967295u32 });
    for op in [
        json!({ "op": "set_all", "range": huge, "input": "=1" }),
        json!({ "op": "set", "r": 4294967295u32, "c": 0, "input": "1" }),
        json!({ "op": "insert_rows", "at": 0, "count": 4294967295u32 }),
    ] {
        let (s, v) = one.write(2, json!([op])).await;
        assert!(s == 400 || s == 413, "{op}: {s} {v}");
    }
    assert_eq!(b.rev().await, 3);
}

#[tokio::test]
async fn the_log_row_and_the_write_commit_together() {
    let b = Bench::new().await;
    let one = b.writer();
    // Something else holds the row's place in the log: the write cannot be logged.
    sqlx::query(
        "INSERT INTO sheets.workbook_ops (workbook_id, seq, author, client, write_id, steps) \
         VALUES ($1, 2, $2, $2, $2, '[]')",
    )
    .bind(b.wb)
    .bind(b.f.editor)
    .execute(&b.f.db.pool)
    .await
    .unwrap();
    let (s, v) = one.write(1, json!([put(0, 0, "a")])).await;
    assert_ne!(s, 200, "{v}");
    assert_eq!(b.rev().await, 1);
    assert!(b.cells().await.is_empty());
}

// ── retries ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_retry_returns_the_first_answer() {
    let b = Bench::new().await;
    let (one, two) = (b.writer(), b.writer());
    let id = Uuid::new_v4();
    let ops = json!([put(0, 0, "a")]);
    let (s, first) = one.write_as(id, 1, ops.clone()).await;
    assert_eq!(s, 200, "{first}");
    two.ok(2, json!([put(0, 0, "b")])).await;
    let (s, again) = one.write_as(id, 1, ops).await;
    assert_eq!(s, 200, "{again}");
    for field in ["rev", "version", "inverse", "rows", "cols"] {
        assert_eq!(again[field], first[field], "{field}: {again}");
    }
    assert_eq!(again["reload"], true, "{again}");
    assert_eq!(again["changed"], json!([]), "{again}");
    assert_eq!((b.rev().await, b.log().await.len()), (3, 2));
    assert_eq!(b.cells().await, texts(&[(0, 0, "b")]));
}

#[tokio::test]
async fn a_retry_of_a_write_with_a_large_inverse_answers_the_sheet_size() {
    let b = Bench::new().await;
    let one = b.writer();
    let old: Vec<Vec<String>> = (0..150)
        .map(|r| {
            (0..100)
                .map(|c| format!("old-{r}-{c}-xxxxxxxxxxxx"))
                .collect()
        })
        .collect();
    one.ok(
        1,
        json!([{ "op": "set_range", "r": 1000, "c": 0, "inputs": old }]),
    )
    .await;
    let id = Uuid::new_v4();
    let new: Vec<Vec<String>> = (0..150)
        .map(|r| (0..100).map(|c| format!("new-{r}-{c}")).collect())
        .collect();
    let ops = json!([{ "op": "set_range", "r": 1000, "c": 0, "inputs": new }]);
    let (s, first) = one.write_as(id, 2, ops.clone()).await;
    assert_eq!(s, 200, "{first}");
    assert_eq!(
        (first["rows"].as_u64(), first["cols"].as_u64()),
        (Some(1150), Some(100)),
        "{first}"
    );
    assert!(
        serde_json::to_string(&first["inverse"]).unwrap().len() > 256 * 1024,
        "the inverse is not large enough for this test"
    );
    let (s, again) = one.write_as(id, 2, ops).await;
    assert_eq!(s, 200, "{again}");
    assert_eq!(again["rev"], first["rev"], "{again}");
    assert_eq!(again["inverse"], json!([]), "{again}");
    assert_eq!(
        (again["rows"].as_u64(), again["cols"].as_u64()),
        (Some(1150), Some(100)),
        "{again}"
    );
}

#[tokio::test]
async fn a_retry_belongs_to_its_author() {
    let b = Bench::new().await;
    let id = Uuid::new_v4();
    let owner = b.writer();
    let (s, v) = owner.write_as(id, 1, json!([put(0, 0, "a")])).await;
    assert_eq!(s, 200, "{v}");
    let editor = b.writer_as(&b.f.editor_tok);
    let (s, v) = editor.write_as(id, 1, json!([put(1, 0, "b")])).await;
    assert_eq!((s, v["rev"].as_i64()), (200, Some(3)), "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "a"), (1, 0, "b")]));
}

// ── two replicas ────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn twenty_writers_two_replicas() {
    let b = Bench::new().await;
    let other = b.replica();
    let writers: Vec<_> = (0..20u32)
        .map(|w| {
            let one = b.writer();
            let one = if w % 2 == 0 {
                one
            } else {
                one.on(other.clone())
            };
            async move {
                let mut base = 1;
                for i in 0..10u32 {
                    let text = format!("w{w}-{i}");
                    let (s, v) = one.write(base, json!([put(w * 10 + i, 0, &text)])).await;
                    assert_eq!(s, 200, "writer {w}, write {i}: {v}");
                    base = v["rev"].as_i64().unwrap();
                }
            }
        })
        .collect();
    futures_util::future::join_all(writers).await;
    let seqs: Vec<i64> = b.log().await.iter().map(|r| r.0).collect();
    assert_eq!(seqs, (2..=201).collect::<Vec<i64>>());
    let cells = b.cells().await;
    for w in 0..20u64 {
        for i in 0..10u64 {
            assert_eq!(cells[&(w * 10 + i, 0)], format!("w{w}-{i}"));
        }
    }
}

// ── who may write ───────────────────────────────────────────────────────────

/// A new workspace editor and their session.
async fn member(f: &Fixture, wb: Uuid) -> (Uuid, String) {
    let email = format!("{}@ce.local", Uuid::new_v4().simple());
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(email)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    grant_object(f, wb, uid, "ws_editor").await;
    let tok = f
        .state
        .sessions
        .create(egret_core::ids::UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    (uid, tok)
}

#[tokio::test]
async fn the_21st_editor_is_told_the_workbook_is_full() {
    let b = Bench::new().await;
    let mut people = Vec::new();
    for _ in 0..20 {
        people.push(member(&b.f, b.wb).await);
    }
    let editors: Vec<_> = people.iter().map(|(_, tok)| b.writer_as(tok)).collect();
    for (i, one) in (0..20).zip(&editors) {
        one.ok(1 + i, json!([put(i as u32, 0, "x")])).await;
    }
    let late = b.writer();
    let (s, v) = late.write(21, json!([put(30, 0, "y")])).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("coedit_full")), "{v}");
    assert_eq!(v["details"]["limit"], 20, "{v}");
    assert_eq!((b.rev().await, b.log().await.len()), (21, 20));
    // Someone already there goes on, from this tab or another.
    b.writer_as(&people[0].1)
        .ok(21, json!([put(31, 0, "z")]))
        .await;
    // One stops for over a minute.
    sqlx::query(
        "UPDATE sheets.workbook_ops SET created_at = now() - interval '61 seconds' \
          WHERE workbook_id = $1 AND author = $2",
    )
    .bind(b.wb)
    .bind(people[1].0)
    .execute(&b.f.db.pool)
    .await
    .unwrap();
    late.ok(22, json!([put(30, 0, "y")])).await;
}

#[tokio::test]
async fn one_person_with_many_tabs_counts_once() {
    let b = Bench::new().await;
    for i in 0..21 {
        b.writer().ok(1 + i, json!([put(i as u32, 0, "x")])).await;
    }
    let (_, tok) = member(&b.f, b.wb).await;
    b.writer_as(&tok).ok(22, json!([put(40, 0, "y")])).await;
}

#[tokio::test]
async fn a_write_keeps_the_client_it_was_sent_with() {
    let b = Bench::new().await;
    let owner = b.writer();
    owner.ok(1, json!([put(0, 0, "a")])).await;
    let (other, tok) = member(&b.f, b.wb).await;
    let mut copied = b.writer_as(&tok);
    copied.client = owner.client;
    copied.ok(2, json!([put(1, 0, "b")])).await;
    // Author and client together name the tab: the owner's tab sees another author.
    let last = b.log().await.pop().unwrap();
    assert_eq!((last.1, last.2), (other, owner.client));
    owner.ok(3, json!([put(2, 0, "c")])).await;
    assert_eq!(b.log().await.pop().unwrap().2, owner.client);
}

#[tokio::test]
async fn the_nil_client_is_refused() {
    let b = Bench::new().await;
    let mut nil = b.writer();
    nil.client = Uuid::nil();
    let (s, v) = nil.write(1, json!([put(0, 0, "a")])).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_input")), "{v}");
    assert_eq!((b.rev().await, b.log().await.len()), (1, 0));
}

#[tokio::test]
async fn the_lease_is_ignored_where_people_edit_together() {
    let b = Bench::with(false).await;
    take(&b.f, b.wb, &b.f.editor_tok, Uuid::new_v4()).await;
    set(&b.f, "on").await;
    let row = lease_row(&b).await;
    let one = b.writer();
    one.ok(1, json!([put(0, 0, "a")])).await;
    let lost = Uuid::new_v4().to_string();
    let id = Uuid::new_v4().to_string();
    let body = json!({ "ops": [put(1, 0, "b")], "base_rev": 2, "client": one.client });
    let (s, v) = one.send(&[(WRITE, &id), (LEASE, &lost)], body).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(lease_row(&b).await, row);
}

async fn lease_row(b: &Bench) -> (Uuid, Uuid, chrono::DateTime<chrono::Utc>) {
    sqlx::query_as(
        "SELECT lease_id, holder_user, expires_at FROM sheets.edit_leases WHERE workbook_id = $1",
    )
    .bind(b.wb)
    .fetch_one(&b.f.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_page_from_before_the_upgrade_writes_only_on_the_newest_rev() {
    let b = Bench::new().await;
    let one = b.writer();
    let lease = Uuid::new_v4().to_string();
    let id = Uuid::new_v4().to_string();
    let heads = [
        ("if-match", "1"),
        (LEASE, lease.as_str()),
        (WRITE, id.as_str()),
    ];
    let body = json!({ "ops": [put(0, 0, "a")] });
    let (s, v) = one.send(&heads, body.clone()).await;
    assert_eq!((s, v["rev"].as_i64()), (200, Some(2)), "{v}");
    assert_eq!(b.log().await.len(), 1);
    let (s, v) = one.send(&[("if-match", "1")], body.clone()).await;
    assert_eq!(
        (s, v["code"].as_str()),
        (409, Some("version_conflict")),
        "{v}"
    );
    let (s, v) = one.send(&[("if-match", "2")], body).await;
    assert_eq!(s, 200, "without a write id: {v}");
    assert_eq!(b.log().await.len(), 2);
    let (s, v) = one.send(&[], json!({ "ops": [put(0, 0, "a")] })).await;
    assert_eq!(s, 428, "{v}");
}

#[tokio::test]
async fn the_setting_is_read_again_before_the_write_is_stored() {
    let b = Bench::new().await;
    let mut tx = b.f.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM sheets.workbooks WHERE id = $1 FOR UPDATE")
        .bind(b.wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    let one = b.writer();
    let write = one.write(1, json!([put(0, 0, "a")]));
    let turn_off = async {
        wait_for_a_blocked_write(&b).await;
        set(&b.f, "off").await;
        tx.commit().await.unwrap();
    };
    let ((s, v), ()) = tokio::join!(write, turn_off);
    assert_eq!((s, v["code"].as_str()), (409, Some("coedit_off")), "{v}");
    assert_eq!((b.rev().await, b.log().await.len()), (1, 0));
}

#[tokio::test]
async fn a_workbook_trashed_during_a_write_takes_nothing() {
    let b = Bench::new().await;
    let mut tx = b.f.db.pool.begin().await.unwrap();
    sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .bind(b.wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    let one = b.writer();
    let write = one.write(1, json!([put(0, 0, "a")]));
    let commit = async {
        wait_for_a_blocked_write(&b).await;
        tx.commit().await.unwrap();
    };
    let ((s, v), ()) = tokio::join!(write, commit);
    assert_eq!(s, 404, "{v}");
    assert_eq!(b.log().await.len(), 0);
}

/// Until a statement of this database waits for a row lock.
async fn wait_for_a_blocked_write(b: &Bench) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND query LIKE '%sheets.workbooks%FOR UPDATE%'",
        )
        .fetch_one(&b.f.db.pool)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the write never reached the row lock");
}

// ── the lane ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_body_that_is_still_arriving_holds_no_one_up() {
    let b = Bench::new().await;
    let slow = b.writer();
    let id = Uuid::new_v4().to_string();
    for said in ["200", "2000000"] {
        let never = futures_util::stream::pending::<Result<Bytes, std::io::Error>>();
        let req = slow
            .request(&[(WRITE, &id), ("content-length", said)])
            .body(Body::from_stream(never))
            .unwrap();
        let app = slow.app.clone();
        let waiting = tokio::spawn(async move { app.oneshot(req).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let other = b.writer();
        let rev = b.rev().await;
        tokio::time::timeout(
            Duration::from_secs(10),
            other.ok(rev, json!([put(0, 0, said)])),
        )
        .await
        .expect("not held up");
        assert!(!waiting.is_finished(), "{said}");
        waiting.abort();
    }
}

#[tokio::test]
async fn a_large_write_needs_no_if_match() {
    let b = Bench::new().await;
    let one = b.writer();
    let long = "x".repeat(30_000);
    let ops: Vec<Value> = (0..40).map(|r| put(r, 0, &long)).collect();
    one.ok(1, json!(ops)).await;
    assert_eq!(b.cells().await.len(), 40);
}

// ── versions ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn people_writing_in_turn_share_a_version() {
    let b = Bench::new().await;
    let turn = [&b.f.owner_tok, &b.f.editor_tok, &b.f.admin_tok];
    // The first save starts a version of its own: version 1 is never joined.
    for (i, tok) in turn.iter().cycle().take(6).enumerate() {
        let one = b.writer_as(tok);
        one.ok(1 + i as i64, json!([put(i as u32, 0, "x")])).await;
    }
    let got: Vec<(i64, Uuid, Option<Vec<Uuid>>)> = sqlx::query_as(
        "SELECT version, author, authors FROM sheets.workbook_versions \
          WHERE workbook_id = $1 ORDER BY version",
    )
    .bind(b.wb)
    .fetch_all(&b.f.db.pool)
    .await
    .unwrap();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1].2, Some(vec![b.f.owner, b.f.editor, b.f.admin]));
    sqlx::query("UPDATE sheets.workbook_versions SET label = 'kept' WHERE workbook_id = $1")
        .bind(b.wb)
        .execute(&b.f.db.pool)
        .await
        .unwrap();
    b.writer_as(&b.f.editor_tok)
        .ok(7, json!([put(9, 0, "y")]))
        .await;
    assert_eq!(versions(&b.f, b.wb).await, 3);
    let alone: Option<Vec<Uuid>> = sqlx::query_scalar(
        "SELECT authors FROM sheets.workbook_versions WHERE workbook_id = $1 AND version = 3",
    )
    .bind(b.wb)
    .fetch_one(&b.f.db.pool)
    .await
    .unwrap();
    assert_eq!(alone, None);
}

// ── the sweeper ─────────────────────────────────────────────────────────────

/// Log rows `from..=to`, `age` old, each with an inverse.
async fn rows(b: &Bench, from: i64, to: i64, age: &str) {
    sqlx::query(
        "INSERT INTO sheets.workbook_ops \
         (workbook_id, seq, author, client, write_id, steps, inverse, created_at) \
         SELECT $1, n, $2, $2, gen_random_uuid(), '[]', '{}', now() - $5::interval \
           FROM generate_series($3::bigint, $4::bigint) n",
    )
    .bind(b.wb)
    .bind(b.f.owner)
    .bind(from)
    .bind(to)
    .bind(age)
    .execute(&b.f.db.pool)
    .await
    .unwrap();
}

async fn kept(b: &Bench) -> Vec<(i64, bool)> {
    sqlx::query_as(
        "SELECT seq, inverse IS NOT NULL FROM sheets.workbook_ops \
          WHERE workbook_id = $1 ORDER BY seq",
    )
    .bind(b.wb)
    .fetch_all(&b.f.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_sweeper_keeps_a_day_and_the_inverse_ten_minutes() {
    let b = Bench::new().await;
    rows(&b, 1, 2, "25 hours").await;
    rows(&b, 3, 4, "11 minutes").await;
    rows(&b, 5, 6, "9 minutes").await;
    egret_sheets::coedit::sweep::sweep(&b.f.db).await.unwrap();
    assert_eq!(
        kept(&b).await,
        [(3, false), (4, false), (5, true), (6, true)]
    );
}

#[tokio::test]
async fn the_sweeper_keeps_at_most_50_000_entries() {
    let b = Bench::new().await;
    rows(&b, 1, 50_003, "1 minute").await;
    egret_sheets::coedit::sweep::sweep(&b.f.db).await.unwrap();
    let got = kept(&b).await;
    assert_eq!((got.len(), got[0].0), (50_000, 4));
}

#[tokio::test]
async fn a_workbook_another_replica_is_sweeping_is_left_to_it() {
    let b = Bench::new().await;
    rows(&b, 1, 1, "25 hours").await;
    let mut tx = b.f.db.pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('sheets.ops:' || $1::uuid::text))")
        .bind(b.wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    egret_sheets::coedit::sweep::sweep(&b.f.db).await.unwrap();
    assert_eq!(kept(&b).await.len(), 1);
    tx.rollback().await.unwrap();
    egret_sheets::coedit::sweep::sweep(&b.f.db).await.unwrap();
    assert_eq!(kept(&b).await.len(), 0);
}

// ── a retry that races its own first try ────────────────────────────────────

/// A replica stores a write between another replica's retry lookup and its head read. Simulated:
/// the log row is under another id until the retry is waiting for the workbooks table.
async fn retried_while_the_first_commits(setup: Value, ops: Value) {
    let b = Bench::new().await;
    b.writer().ok(1, setup).await;
    let one = b.writer();
    let id = Uuid::new_v4();
    let base = b.rev().await;
    let (s, first) = one.write_as(id, base, ops.clone()).await;
    assert_eq!(s, 200, "{first}");
    let after = b.rev().await;
    let cells = b.cells().await;
    let rename = "UPDATE sheets.workbook_ops SET write_id = $3 WHERE workbook_id = $1 AND seq = $2";
    sqlx::query(rename)
        .bind(b.wb)
        .bind(after)
        .bind(Uuid::new_v4())
        .execute(&b.f.db.pool)
        .await
        .unwrap();

    let body = json!({ "ops": ops, "base_rev": base, "client": one.client }).to_string();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let stream = futures_util::stream::once(async move {
        rx.await.unwrap();
        Ok::<_, std::io::Error>(Bytes::from(body))
    });
    let req = one
        .request(&[(WRITE, &id.to_string())])
        .body(Body::from_stream(stream))
        .unwrap();
    let app = b.replica();
    let retry = tokio::spawn(async move { app.oneshot(req).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut lock = b.f.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE sheets.workbooks IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    tx.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    sqlx::query(rename)
        .bind(b.wb)
        .bind(after)
        .bind(id)
        .execute(&mut *lock)
        .await
        .unwrap();
    lock.commit().await.unwrap();

    let resp = retry.await.unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
        .await
        .unwrap();
    let again: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["rev"], first["rev"], "{again}");
    assert!(again["dropped"].is_null(), "{again}");
    assert_eq!((b.rev().await, b.cells().await), (after, cells));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retried_set_is_not_moved_past_itself() {
    retried_while_the_first_commits(json!([put(0, 0, "seed")]), json!([put(1, 0, "a")])).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retried_row_insert_is_made_once() {
    let insert = json!([{ "op": "insert_rows", "at": 1, "count": 1 }]);
    retried_while_the_first_commits(json!([put(3, 0, "seed")]), insert).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retried_row_delete_is_made_once() {
    let delete = json!([{ "op": "delete_rows", "at": 1, "count": 1 }]);
    retried_while_the_first_commits(json!([put(3, 0, "seed")]), delete).await;
}

#[tokio::test]
async fn one_workbook_that_cannot_be_swept_does_not_end_the_sweep() {
    let f = fixture_fresh_with(|_| {}).await;
    let (a, z) = (sheet_workbook(&f).await, sheet_workbook(&f).await);
    let (bad, good) = (a.min(z), a.max(z));
    for wb in [bad, good] {
        sqlx::query(
            "INSERT INTO sheets.workbook_ops \
             (workbook_id, seq, author, client, write_id, steps, created_at) \
             VALUES ($1, 1, $2, $2, gen_random_uuid(), '[]', now() - interval '25 hours')",
        )
        .bind(wb)
        .bind(f.owner)
        .execute(&f.db.pool)
        .await
        .unwrap();
    }
    let refuse = format!(
        "CREATE FUNCTION sheets.refuse() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN IF OLD.workbook_id = '{bad}' THEN RAISE 'no'; END IF; RETURN OLD; END $$; \
         CREATE TRIGGER refuse BEFORE DELETE ON sheets.workbook_ops \
         FOR EACH ROW EXECUTE FUNCTION sheets.refuse()"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(refuse))
        .execute(&f.db.pool)
        .await
        .unwrap();
    egret_sheets::coedit::sweep::sweep(&f.db).await.unwrap();
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT workbook_id FROM sheets.workbook_ops")
        .fetch_all(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(left, [bad]);
}

// ── several ops in one write ────────────────────────────────────────────────

#[tokio::test]
async fn a_late_write_of_several_ops_passes_two_committed_line_ops() {
    let b = Bench::new().await;
    let one = b.writer();
    let filled: Vec<Value> = (0..12).map(|r| put(r, 0, &format!("id{r}"))).collect();
    one.ok(1, json!(filled)).await;
    let other = b.writer();
    other
        .ok(2, json!([{ "op": "insert_rows", "at": 0, "count": 5 }]))
        .await;
    other
        .ok(3, json!([{ "op": "delete_rows", "at": 10, "count": 1 }]))
        .await;
    let late = json!([{ "op": "insert_rows", "at": 8, "count": 1 }, put(6, 0, "C")]);
    let got = one.ok(2, late).await;
    assert!(got["dropped"].is_null(), "{got}");
    let cells = b.cells().await;
    let texts: Vec<&str> = cells.values().map(String::as_str).collect();
    assert_eq!(
        texts,
        ["id0", "id1", "id2", "id3", "id4", "C", "id7", "id8", "id9", "id10", "id11"]
    );
}
