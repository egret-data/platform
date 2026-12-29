//! The G2 (sheet objects, schema 2) join onto S5 (edit lease, `layout_rev`, live stream) and
//! G7a (merges, borders). Each test holds one rule the two lines meet on; the rest of both
//! lines is covered by their own files.

mod common;
mod s5_common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, BodyDataStream};
use axum::http::{Request, StatusCode};
use egret_core::ids::{UserId, WorkspaceId};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use common::{fixture_with, Fixture};
use s5_common::*;

const WAIT: Duration = Duration::from_secs(10);

// ── helpers ─────────────────────────────────────────────────────────────────

/// The S4 fixture with the server keeping documents at `schema`.
async fn fixture_at(schema: u32) -> Fixture {
    fixture_with(|st| st.sheets.doc_schema = schema).await
}

fn rng(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

/// A connected table (a physical table source: no `query:run` needed). Its footprint is
/// `rows + 2` rows (header and total) by `cols` columns from the anchor.
fn table(f: &Fixture, id: &str, name: &str, r: u32, c: u32, label: &str) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": c },
            "size": { "rows": 2, "cols": 2 }, "source": f.table_source("orders"),
            "columns": [{ "id": "amount", "label": label, "hidden": false, "width": 120,
                          "format": { "kind": "general" } }] })
}

/// Cell ops on `tab` with the current ETag and `extra` headers.
async fn ops_on(
    f: &Fixture,
    wb: Uuid,
    tab: &str,
    tok: &str,
    extra: &[(&str, &str)],
    list: Value,
) -> (StatusCode, Value) {
    let (_, etag) = get_wb(f, wb, &f.owner_tok).await;
    ops_at(f, wb, tab, tok, &etag, extra, list).await
}

async fn ops_at(
    f: &Fixture,
    wb: Uuid,
    tab: &str,
    tok: &str,
    etag: &str,
    extra: &[(&str, &str)],
    list: Value,
) -> (StatusCode, Value) {
    let mut h = vec![("if-match", etag)];
    h.extend(extra.iter().copied());
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/{tab}/cells"),
            tok,
            &h,
            Some(json!({ "ops": list })),
        )
        .await;
    (s, v)
}

async fn ops(f: &Fixture, wb: Uuid, list: Value) -> Value {
    let (s, v) = ops_on(f, wb, "s1", &f.owner_tok, &[], list).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

/// PUT `doc` with the current ETag and `extra` headers.
async fn put_doc(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    extra: &[(&str, &str)],
    doc: Value,
) -> (StatusCode, Value) {
    let (cur, etag) = get_wb(f, wb, &f.owner_tok).await;
    let mut h = vec![("if-match", etag.as_str())];
    h.extend(extra.iter().copied());
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            tok,
            &h,
            Some(json!({ "name": cur["name"], "doc": doc })),
        )
        .await;
    (s, v)
}

async fn doc_of(f: &Fixture, wb: Uuid) -> Value {
    get_wb(f, wb, &f.owner_tok).await.0["doc"].clone()
}

/// The objects of sheet `tab`; an empty list is not serialised.
fn objects_of(doc: &Value, tab: &str) -> Value {
    let t = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == tab)
        .expect("tab");
    t.get("objects").cloned().unwrap_or_else(|| json!([]))
}

/// What a refused write must leave alone.
async fn snapshot(f: &Fixture, wb: Uuid) -> (Value, (i64, i64, i64, i64), i64) {
    let (cur, _) = get_wb(f, wb, &f.owner_tok).await;
    (cur["doc"].clone(), revs(f, wb).await, versions(f, wb).await)
}

/// A workbook with one sheet `s1` holding table `t1` (Orders) at A1.
async fn with_table(f: &Fixture) -> Uuid {
    let wb = sheet_workbook(f).await;
    ops(
        f,
        wb,
        json!([{ "op": "object_insert", "object": table(f, "t1", "Orders", 0, 0, "Amount") }]),
    )
    .await;
    wb
}

// ── 1. the lease on object ops and on PUTs that change objects ─────────────

#[tokio::test]
async fn object_ops_and_object_puts_go_through_the_lease_check() {
    let f = fixture_at(2).await;
    let wb = with_table(&f).await;
    let holder = Uuid::new_v4();
    let lease = take(&f, wb, &f.owner_tok, holder).await;
    let lease_s = lease.to_string();

    let writes: Vec<(&str, Option<Value>)> = vec![
        (
            "object_insert",
            Some(json!([{ "op": "object_insert",
                          "object": table(&f, "t2", "Sales", 20, 0, "Amount") }])),
        ),
        (
            "object_update",
            Some(json!([{ "op": "object_update",
                          "object": table(&f, "t1", "Renamed", 0, 0, "Amount") }])),
        ),
        (
            "object_move",
            Some(json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 0, "c": 8 } }])),
        ),
        (
            "object_resize",
            Some(json!([{ "op": "object_resize", "id": "t1",
                          "size": { "rows": 4, "cols": 2 } }])),
        ),
        (
            "object_delete",
            Some(json!([{ "op": "object_delete", "id": "t1" }])),
        ),
        ("put without the object", None),
    ];
    // Each write is valid on the first state (the refused round) and after the ones before it
    // (the holder's round).
    for (what, list) in &writes {
        let before = snapshot(&f, wb).await;
        let wrong = Uuid::new_v4().to_string();
        for (hdr, code) in [
            (vec![], "edit_locked"),
            (vec![(LEASE, wrong.as_str())], "edit_lost"),
        ] {
            let (s, v) = match list {
                Some(l) => ops_on(&f, wb, "s1", &f.editor_tok, &hdr, l.clone()).await,
                None => {
                    let mut doc = doc_of(&f, wb).await;
                    doc["tabs"][0]["objects"] = json!([]);
                    put_doc(&f, wb, &f.editor_tok, &hdr, doc).await
                }
            };
            assert_eq!(s, StatusCode::CONFLICT, "{what}: {v}");
            assert!(
                matches!(v["code"].as_str(), Some("edit_locked" | "edit_lost")),
                "{what} ({code}): {v}"
            );
            assert!(v["details"]["state"].is_object(), "{what}: {v}");
        }
        assert_eq!(
            snapshot(&f, wb).await,
            before,
            "{what} changed the workbook"
        );
    }

    // The holder makes each one under the lease.
    for (what, list) in writes {
        let hdr = [(LEASE, lease_s.as_str())];
        let (s, v) = match list {
            Some(l) => ops_on(&f, wb, "s1", &f.owner_tok, &hdr, l).await,
            None => {
                let mut doc = doc_of(&f, wb).await;
                doc["tabs"][0]["objects"] = json!([]);
                put_doc(&f, wb, &f.owner_tok, &hdr, doc).await
            }
        };
        assert_eq!(s, StatusCode::OK, "{what}: {v}");
    }

    // `details.applied` on a replayed object op: true for the same write id, false otherwise.
    let (_, etag) = get_wb(&f, wb, &f.owner_tok).await;
    let write = Uuid::new_v4().to_string();
    let insert = json!([{ "op": "object_insert",
                          "object": table(&f, "t3", "Third", 40, 0, "Amount") }]);
    let hdr = [(LEASE, lease_s.as_str()), (WRITE, write.as_str())];
    let (s, v) = ops_at(&f, wb, "s1", &f.owner_tok, &etag, &hdr, insert.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = ops_at(&f, wb, "s1", &f.owner_tok, &etag, &hdr, insert.clone()).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "version_conflict", "{v}");
    assert_eq!(v["details"]["applied"], true, "{v}");
    let other = Uuid::new_v4().to_string();
    let hdr = [(LEASE, lease_s.as_str()), (WRITE, other.as_str())];
    let (s, v) = ops_at(&f, wb, "s1", &f.owner_tok, &etag, &hdr, insert).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["details"]["applied"], false, "{v}");
}

// ── 3. layout_rev ───────────────────────────────────────────────────────────

/// S5 plan B2: `object_*` ops except plain updates move `layout_rev`. The join's choice: an
/// update that renames a table, or relabels one of its columns, moves it too, as the same
/// rename of a data tab does, since `Name[Col]` in an unsent formula would then point elsewhere.
/// Pivot and chart names are not formula names and stay plain updates.
#[tokio::test]
async fn object_ops_move_layout_rev_and_plain_updates_do_not() {
    let f = fixture_at(2).await;
    let wb = with_table(&f).await;
    let mut frozen = table(&f, "t2", "Sales", 20, 4, "Amount");
    frozen["frozen"] = json!({ "columns": 1 });
    // The size the resize above left: a changed size moves layout_rev (G3 A5).
    frozen["size"] = json!({ "rows": 3, "cols": 2 });
    let table_ops = [
        (
            "object_insert",
            json!([{ "op": "object_insert",
                     "object": table(&f, "t2", "Sales", 20, 0, "Amount") }]),
            true,
        ),
        (
            "object_move",
            json!([{ "op": "object_move", "id": "t2", "anchor": { "r": 20, "c": 4 } }]),
            true,
        ),
        (
            "object_resize",
            json!([{ "op": "object_resize", "id": "t2", "size": { "rows": 3, "cols": 2 } }]),
            true,
        ),
        (
            "object_update (frozen columns)",
            json!([{ "op": "object_update", "object": frozen }]),
            false,
        ),
        (
            "object_update (rename)",
            json!([{ "op": "object_update",
                     "object": table(&f, "t2", "Revenue", 20, 4, "Amount") }]),
            true,
        ),
        (
            "object_update (column label)",
            json!([{ "op": "object_update",
                     "object": table(&f, "t2", "Revenue", 20, 4, "Total") }]),
            true,
        ),
        (
            "set beside the tables",
            json!([{ "op": "set", "r": 60, "c": 0, "input": "x" }]),
            false,
        ),
        (
            "object_delete",
            json!([{ "op": "object_delete", "id": "t2" }]),
            true,
        ),
    ];
    for (name, list, moves) in table_ops {
        let (_, _, layout0, doc0) = revs(&f, wb).await;
        let v = ops(&f, wb, list).await;
        let (rev, _, layout, doc) = revs(&f, wb).await;
        // A table changed where it stands: the others must read it again (`doc_rev`).
        if name == "object_update (frozen columns)" {
            assert_eq!(doc, rev, "{name} moves doc_rev ({v})");
        } else {
            assert_eq!(doc, doc0, "{name} leaves doc_rev ({v})");
        }
        if moves {
            assert_eq!(layout, rev, "{name} moves layout_rev");
        } else {
            assert_eq!(layout, layout0, "{name} leaves layout_rev");
        }
    }

    // A PUT: renaming a table or relabelling its column moves it; a workbook rename does not.
    type Change = fn(&mut Value);
    let put_cases: [(&str, Change, bool); 3] = [
        ("workbook name only", |_| {}, false),
        (
            "table rename",
            |d| d["tabs"][0]["objects"][0]["name"] = json!("Orders 2"),
            true,
        ),
        (
            "table column label",
            |d| d["tabs"][0]["objects"][0]["columns"][0]["label"] = json!("Net"),
            true,
        ),
    ];
    for (name, change, moves) in put_cases {
        let (_, _, layout0, _) = revs(&f, wb).await;
        let mut doc = doc_of(&f, wb).await;
        change(&mut doc);
        let (s, v) = put_doc(&f, wb, &f.owner_tok, &[], doc).await;
        assert_eq!(s, StatusCode::OK, "{name}: {v}");
        let (rev, _, layout, _) = revs(&f, wb).await;
        if moves {
            assert_eq!(layout, rev, "{name} moves layout_rev");
        } else {
            assert_eq!(layout, layout0, "{name} leaves layout_rev");
        }
    }
}

// ── 4. merges, borders and objects in one request ──────────────────────────

#[tokio::test]
async fn a_merge_and_an_object_op_in_one_request_apply_and_undo_together() {
    let f = fixture_at(2).await;
    let wb = sheet_workbook(&f).await;
    let v = ops(
        &f,
        wb,
        json!([
            { "op": "merge", "range": rng(10, 0, 11, 1), "mode": "all" },
            { "op": "object_insert", "object": table(&f, "t1", "Orders", 0, 4, "Amount") },
        ]),
    )
    .await;
    assert_eq!(v["merges"][0]["ranges"], json!([rng(10, 0, 11, 1)]), "{v}");
    assert_eq!(v["objects"][0]["objects"][0]["id"], "t1", "{v}");
    assert_eq!(objects_of(&doc_of(&f, wb).await, "s1")[0]["id"], "t1");

    // One undo puts both back.
    let undone = ops(&f, wb, v["inverse"].clone()).await;
    assert_eq!(undone["merges"][0]["ranges"], json!([]), "{undone}");
    assert_eq!(undone["objects"][0]["objects"], json!([]), "{undone}");
    assert_eq!(objects_of(&doc_of(&f, wb).await, "s1"), json!([]));
}

#[tokio::test]
async fn a_merge_across_a_table_inserted_in_the_same_request_is_refused_whole() {
    let f = fixture_at(2).await;
    let wb = sheet_workbook(&f).await;
    let before = snapshot(&f, wb).await;
    // The table covers A1:B4; the merge cuts across it.
    let (s, v) = ops_on(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([
            { "op": "object_insert", "object": table(&f, "t1", "Orders", 0, 0, "Amount") },
            { "op": "merge", "range": rng(1, 1, 2, 2), "mode": "all" },
        ]),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "object_overlap", "{v}");
    assert_eq!(v["details"]["object"], "Orders", "{v}");
    assert_eq!(v["details"]["index"], 1, "{v}");
    assert_eq!(
        snapshot(&f, wb).await,
        before,
        "a refused request stores nothing"
    );

    // A stored table blocks a later merge the same way.
    let wb = with_table(&f).await;
    let (s, v) = ops_on(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &[],
        json!([{ "op": "merge", "range": rng(3, 1, 5, 1), "mode": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["details"]["object"], "Orders", "{v}");
}

#[tokio::test]
async fn inserted_rows_and_columns_move_merges_borders_and_anchors_together() {
    let f = fixture_at(2).await;
    let wb = sheet_workbook(&f).await;
    ops(
        &f,
        wb,
        json!([
            { "op": "merge", "range": rng(0, 0, 1, 1), "mode": "all" },
            { "op": "borders", "range": rng(2, 0, 2, 0), "preset": "outer",
              "side": { "style": "thin", "color": "#000000" } },
            { "op": "object_insert", "object": table(&f, "t1", "Orders", 5, 3, "Amount") },
        ]),
    )
    .await;
    let v = ops(
        &f,
        wb,
        json!([
            { "op": "insert_rows", "at": 0, "count": 2 },
            { "op": "insert_cols", "at": 0, "count": 1 },
        ]),
    )
    .await;
    assert_eq!(v["merges"][0]["ranges"], json!([rng(2, 1, 3, 2)]), "{v}");
    let anchor = objects_of(&doc_of(&f, wb).await, "s1")[0]["anchor"].clone();
    assert_eq!(anchor, json!({ "r": 7, "c": 4 }));
    let (s, snap) = f.open(wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{snap}");
    let bordered = |r: u32, c: u32| {
        let cell = snap["sheet"]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["r"] == r && x["c"] == c);
        cell.is_some_and(|cell| {
            snap["sheet"]["styles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == cell["s"] && !s["borders"]["top"].is_null())
        })
    };
    assert!(bordered(4, 1), "the border moved with its cell: {snap}");
    assert!(!bordered(2, 0), "nothing left at the old place: {snap}");

    // One undo of the inserts moves all three back.
    ops(&f, wb, v["inverse"].clone()).await;
    let anchor = objects_of(&doc_of(&f, wb).await, "s1")[0]["anchor"].clone();
    assert_eq!(anchor, json!({ "r": 5, "c": 3 }));
}

// ── 5. schema 1 at switch 1; the content races on schema 2 ─────────────────

#[tokio::test]
async fn a_schema_1_document_opens_and_saves_unchanged_at_switch_1_under_a_lease() {
    let f = fixture_at(1).await;
    let wb = sheet_workbook(&f).await;
    let lease = take(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
    let l = lease.to_string();
    let hdr = [(LEASE, l.as_str())];
    let (s, v) = ops_on(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &hdr,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" },
               { "op": "merge", "range": rng(2, 0, 3, 1), "mode": "all" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let stored = doc_of(&f, wb).await;
    assert_eq!(stored["schema"], 1, "{stored}");
    assert!(
        stored["tabs"][0].get("objects").is_none(),
        "no objects key: {stored}"
    );
    let (s, v) = put_doc(&f, wb, &f.owner_tok, &hdr, stored.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(doc_of(&f, wb).await, stored, "the PUT changed the document");
    let (s, snap) = f.open(wb, "s1", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{snap}");
    // An object op stays refused at switch 1.
    let (s, v) = ops_on(
        &f,
        wb,
        "s1",
        &f.owner_tok,
        &hdr,
        json!([{ "op": "object_insert", "object": table(&f, "t1", "Orders", 10, 0, "A") }]),
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "doc_schema", "{v}");
}

/// Takes every global evaluation permit, so a sheet request that has read its workbook row
/// stops before it loads the tab contents (as in `s2_sheet_ops.rs`).
struct HeldGate {
    gate: Arc<egret_sheets::sheet::gate::EvalGate>,
    _held: Vec<egret_sheets::sheet::gate::Permits>,
    tracked: usize,
}

impl HeldGate {
    async fn take(f: &Fixture) -> Self {
        let gate = f.state.sheets.gate.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut held = Vec::new();
        while gate.available() > 0 {
            held.push(
                gate.acquire(Uuid::new_v4(), Uuid::new_v4(), deadline)
                    .await
                    .expect("a free global permit"),
            );
        }
        let tracked = gate.tracked();
        Self {
            gate,
            _held: held,
            tracked,
        }
    }

    async fn wait_for_waiter(&self) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.gate.tracked() < self.tracked + 2 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no request reached the gate"
            );
            tokio::task::yield_now().await;
        }
    }
}

async fn ws_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

async fn content_hashes(f: &Fixture, wb: Uuid) -> Vec<String> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT hash FROM sheets.tab_contents WHERE workbook_id = $1")
            .bind(wb)
            .fetch_all(&f.db.pool)
            .await
            .unwrap();
    rows.iter()
        .map(|h| {
            let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
            format!("sha256:{hex}")
        })
        .collect()
}

/// Two coalescing owner autosaves that set tab `in` back to the empty content, the pin of the
/// first ended in between: the content a request read the ref of is pruned.
async fn autosave_pruning(db: &egret_metastore::Db, owner: Uuid, ws: Uuid, wb: Uuid) {
    use egret_sheets::store::{self, NewContent, UpdateOutcome};
    let guard = egret_sheets::collab::lease::WriteGuard::none(UserId(owner));
    for round in 0..2 {
        let cur = store::get(db, WorkspaceId(ws), wb).await.unwrap().unwrap();
        let mut doc = cur.doc.clone();
        for t in doc.tabs.iter_mut().filter(|t| t.key == "in") {
            t.content = Some(egret_sheets::sheet::content::empty_ref());
        }
        let (saved, _) = store::update_contents(
            db,
            WorkspaceId(ws),
            wb,
            &guard,
            &doc,
            cur.rev,
            &[NewContent::empty()],
            false,
        )
        .await
        .unwrap();
        let UpdateOutcome::Updated(saved) = saved else {
            panic!("autosave: {saved:?}")
        };
        assert_eq!(saved.version, cur.version, "the autosave coalesced");
        if round == 0 {
            sqlx::query(
                "UPDATE sheets.tab_contents SET pinned_until = now() - interval '1 second' \
                  WHERE workbook_id = $1",
            )
            .bind(wb)
            .execute(&db.pool)
            .await
            .unwrap();
        }
    }
}

/// A schema-2 workbook: sheets `in` (A1 = 1, in content only the latest version names) and
/// `sum` (table `t1`). Returns (workspace, workbook, ETag, the raced content ref).
async fn raced_schema_2(f: &Fixture) -> (Uuid, Uuid, String, String) {
    let doc = json!({ "schema": 2, "active_tab": "in",
                      "tabs": [sheet_tab("in", "Inputs"), sheet_tab("sum", "Summary")] });
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb = Uuid::parse_str(v["id"].as_str().unwrap()).unwrap();
    let (s, v) = ops_on(
        f,
        wb,
        "sum",
        &f.owner_tok,
        &[],
        json!([{ "op": "object_insert", "object": table(f, "t1", "Orders", 0, 0, "Amount") }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = ops_on(
        f,
        wb,
        "in",
        &f.owner_tok,
        &[],
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (cur, etag) = get_wb(f, wb, &f.owner_tok).await;
    assert_eq!(cur["doc"]["schema"], 2, "{cur}");
    let raced = cur["doc"]["tabs"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    (ws_id(f).await, wb, etag, raced)
}

#[tokio::test]
async fn an_object_op_whose_content_was_pruned_after_its_row_read_is_409_on_schema_2() {
    let f = fixture_at(2).await;
    let (ws, wb, etag, raced) = raced_schema_2(&f).await;
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/ws/{}/sheets/{wb}/tabs/in/cells", f.slug))
        .header("Cookie", format!("egret_session={}", f.editor_tok))
        .header("Content-Type", "application/json")
        .header("If-Match", etag)
        .body(Body::from(
            serde_json::to_vec(&json!({ "ops": [{ "op": "object_insert",
                "object": table(&f, "t2", "Sales", 10, 0, "Amount") }] }))
            .unwrap(),
        ))
        .unwrap();
    let held = HeldGate::take(&f).await;
    let app = f.app.clone();
    let task = tokio::spawn(async move { app.oneshot(req).await.unwrap() });
    held.wait_for_waiter().await;
    autosave_pruning(&f.db, f.owner, ws, wb).await;
    assert!(!content_hashes(&f, wb).await.contains(&raced), "pruned");
    drop(held);
    let resp = task.await.unwrap();
    let status = resp.status();
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let b: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "version_conflict", "{b}");
    assert_eq!(b["details"]["applied"], false, "{b}");
    assert_eq!(objects_of(&doc_of(&f, wb).await, "in"), json!([]));
}

#[tokio::test]
async fn a_schema_2_duplicate_saved_mid_copy_copies_one_whole_state_with_its_objects() {
    use egret_sheets::store::{self, DuplicateOutcome};
    let f = fixture_at(2).await;
    let (ws, wb, _, raced) = raced_schema_2(&f).await;

    // The duplicate reads the source, then waits at its workbook insert (workspace row lock).
    let mut lock = f.db.pool.begin().await.unwrap();
    let lock_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *lock)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM workspaces WHERE id = $1 FOR UPDATE")
        .bind(ws)
        .execute(&mut *lock)
        .await
        .unwrap();
    let blocked_by = |pid: i32| {
        let db = f.db.clone();
        async move {
            sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
            )
            .bind(pid)
            .fetch_all(&db.pool)
            .await
            .unwrap()
        }
    };
    let db = f.db.clone();
    let owner = f.owner;
    let dup = tokio::spawn(async move {
        let caps = store::DocCaps {
            doc: egret_sheets::doc::Limits::default(),
            max_filled_cells: u64::MAX,
            max_sheet_rows: egret_sheets::sheet::content::MAX_ROWS,
        };
        store::duplicate(&db, WorkspaceId(ws), UserId(owner), wb, "Copy", None, &caps).await
    });
    let start = tokio::time::Instant::now();
    let dup_pid = loop {
        if let Some(p) = blocked_by(lock_pid).await.first() {
            break *p;
        }
        assert!(
            start.elapsed() < WAIT,
            "the duplicate never reached its insert"
        );
        tokio::task::yield_now().await;
    };
    let db = f.db.clone();
    let save = tokio::spawn(async move { autosave_pruning(&db, owner, ws, wb).await });
    let start = tokio::time::Instant::now();
    while !save.is_finished() && blocked_by(dup_pid).await.is_empty() {
        assert!(
            start.elapsed() < WAIT,
            "the autosave neither finished nor waited"
        );
        tokio::task::yield_now().await;
    }
    lock.rollback().await.unwrap();
    let copied = dup.await.unwrap();
    save.await.unwrap();
    assert!(!content_hashes(&f, wb).await.contains(&raced), "pruned");

    let copy = match copied {
        Ok(DuplicateOutcome::Created(copy)) => copy,
        other => panic!("duplicate: {other:?}"),
    };
    let (s, b) = f.open(copy.id, "in", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "open copy: {b}");
    let a1 = b["sheet"]["cells"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["r"] == 0 && x["c"] == 0)
        .map(|c| c["v"].clone());
    assert_eq!(
        a1,
        Some(json!({"t": "n", "v": "1"})),
        "the copy lost A1: {b}"
    );
    let copy_doc = doc_of(&f, copy.id).await;
    assert_eq!(
        objects_of(&copy_doc, "sum")[0]["name"],
        "Orders",
        "{copy_doc}"
    );
}

// ── 6. the live event after an object op ───────────────────────────────────

/// A viewer's open stream: frames are read until `event` comes.
struct Stream(BodyDataStream, String);

impl Stream {
    async fn open(f: &Fixture, wb: Uuid, tok: &str) -> Self {
        let req = Request::builder()
            .method("GET")
            .uri(format!(
                "/v1/ws/{}/sheets/{wb}/stream?client={}",
                f.slug,
                Uuid::new_v4()
            ))
            .header("Cookie", format!("egret_session={tok}"))
            .body(Body::empty())
            .unwrap();
        let resp = f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        Self(resp.into_body().into_data_stream(), String::new())
    }

    /// The `data` of the first `event` frame; panics when the stream ends or goes quiet first.
    async fn until(&mut self, event: &str) -> Value {
        loop {
            while let Some(i) = self.1.find("\n\n") {
                let block: String = self.1.drain(..i + 2).collect();
                let is = block
                    .lines()
                    .any(|l| l.strip_prefix("event:").map(str::trim) == Some(event));
                if is {
                    let data = block
                        .lines()
                        .find_map(|l| l.strip_prefix("data:"))
                        .unwrap_or("null");
                    return serde_json::from_str(data.trim()).unwrap();
                }
            }
            match tokio::time::timeout(WAIT, self.0.next()).await {
                Ok(Some(Ok(b))) => self.1.push_str(&String::from_utf8_lossy(&b)),
                _ => panic!("no `{event}` event"),
            }
        }
    }
}

#[tokio::test]
async fn an_object_op_reaches_a_second_viewer_as_a_rev_event() {
    let f = fixture_at(2).await;
    let wb = sheet_workbook(&f).await;
    let mut viewer = Stream::open(&f, wb, &f.viewer_tok).await;
    viewer.until("hello").await;
    tokio::time::timeout(WAIT, async {
        while !f.state.hub.listening() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the hub never listened");

    let before = revs(&f, wb).await.0;
    let v = ops(
        &f,
        wb,
        json!([{ "op": "object_insert", "object": table(&f, "t1", "Orders", 0, 0, "Amount") }]),
    )
    .await;
    let rev = viewer.until("rev").await;
    assert!(rev["rev"].as_i64().unwrap() > before, "{rev}");
    assert_eq!(
        rev["rev"], v["rev"],
        "the event names the write's rev: {rev}"
    );
    assert_eq!(
        rev["layout_rev"], v["rev"],
        "an insert moved layout_rev: {rev}"
    );
}
