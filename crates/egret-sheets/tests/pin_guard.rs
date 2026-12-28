//! Which people read a table at an older snapshot after its columns were renamed, swapped,
//! dropped or added. The masks and the row filter are real rules and the columns come from the
//! embedded catalog's tables; the engine is a fake whose statements are what is looked at.
//! DB-gated on `egret_test`.

mod common;
#[path = "../../egret-perm-compile/tests/support/lakekeeper_stub.rs"]
mod lakekeeper_stub;
mod mask_common;

use axum::http::StatusCode;
use common::{log_line, pinned_ids, Fixture, Snap, SERVICE};
use serde_json::{json, Value};
use uuid::Uuid;

const WAS: [(i64, &str); 2] = [(1, "amount"), (2, "name")];

/// A workbook over `sales.orders`. The rule applies to the viewer; the owner reads everything.
struct Case {
    f: Fixture,
    wb: Uuid,
    /// The table in the catalog's tables: warehouse and table id.
    at: (Uuid, Uuid),
}

fn mask() -> Value {
    json!({ "type": "mask", "mask_type": "MASK_HASH", "value_expr": null })
}

impl Case {
    /// Snapshot 1 was written with the columns [`WAS`], which are still the table's.
    async fn new(kind: Value, column: Option<&str>) -> Self {
        let f = common::fixture_with(|st| {
            st.sheets.doc_schema = 2;
            st.sheets.exports = egret_sheets::export::job::ExportService::new(
                std::sync::Arc::new(egret_storage::MemStore::default()),
                "test-bucket",
            );
        })
        .await;
        let (catalog, warehouse) =
            mask_common::rule_on(&f.db, &f.slug, f.database, kind, column, f.viewer, f.owner).await;
        // The viewer may change and export the workbook: only the rule tells the two apart.
        sqlx::query(
            "UPDATE access_grants SET role_id = r.id FROM roles r, workspaces w \
              WHERE principal_id = $2 AND scope_id = w.id AND w.slug = $1 \
                AND r.scope = 'workspace' AND r.name = 'ws_editor'",
        )
        .bind(&f.slug)
        .bind(f.viewer)
        .execute(&f.db.pool)
        .await
        .unwrap();
        let lk = lakekeeper_stub::link_warehouse(&f.db, warehouse).await;
        let table = lakekeeper_stub::add_table(&f.db, lk, &["sales"], "orders", &["x"]).await;
        let c = Self {
            wb: workbook(&f, &catalog).await,
            f,
            at: (lk, table),
        };
        c.columns(10, &WAS).await;
        c.wrote(1, 10).await;
        c
    }

    /// The table's columns are `fields` from now on, as its schema `id`.
    async fn columns(&self, id: i32, fields: &[(i64, &str)]) {
        let fields: Vec<Value> = fields
            .iter()
            .map(|(i, n)| json!({ "id": i, "name": n, "type": "string", "required": false }))
            .collect();
        let schema = json!({ "type": "struct", "schema-id": id, "fields": fields });
        lakekeeper_stub::set_schema(&self.f.db, self.at.0, self.at.1, id, schema).await;
    }

    /// Rows were written: `snapshot` is the newest.
    async fn wrote(&self, snapshot: i64, schema: i32) {
        lakekeeper_stub::add_snapshot(&self.f.db, self.at.0, self.at.1, snapshot, schema).await;
        self.f.engine.set_snapshot(Snap::Id(snapshot));
    }

    async fn post(&self, tok: &str, tab: &str, what: &str, body: Value) -> (StatusCode, Value) {
        let path = format!("/{}/tabs/{tab}/{what}", self.wb);
        self.f.call("POST", &path, tok, Some(body)).await
    }

    /// The owner types `input` in column A.
    async fn set(&self, tab: &str, r: u32, input: &str) {
        let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
            .bind(self.wb)
            .fetch_one(&self.f.db.pool)
            .await
            .unwrap();
        let (path, rev) = (
            format!("/{}/tabs/{tab}/cells", self.wb),
            format!("\"{rev}\""),
        );
        let ops = json!({ "ops": [{ "op": "set", "r": r, "c": 0, "input": input }] });
        let headers = [("If-Match", rev.as_str())];
        let tok = &self.f.owner_tok;
        let (s, _, v) = self
            .f
            .call_with("POST", &path, tok, &headers, Some(ops))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    async fn open(&self, tok: &str, tab: &str) -> Value {
        let (s, v) = self.f.open(self.wb, tab, tok).await;
        assert_eq!(s, StatusCode::OK, "{tab}: {v}");
        v
    }

    /// The snapshots of `orders` that `who` was sent to since the last
    /// [`common::FakeEngine::clear`].
    fn snapshots_of(&self, who: Uuid) -> Vec<i64> {
        let mut sqls = self.f.engine.sqls_as(who);
        sqls.retain(|s| s.contains("\"orders\""));
        pinned_ids(&sqls)
    }

    fn asked(&self, who: Uuid) -> bool {
        !self.f.engine.sqls_as(who).is_empty()
    }
}

fn table(id: &str, name: &str, source: &Value, calculated: Value) -> Value {
    json!({ "type": "table", "id": id, "name": name, "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 3, "cols": 2 }, "source": source, "calculated": calculated })
}

fn viz(kind: &str, settings: Value) -> Value {
    json!({ "source": { "tab": "orders" }, "viz_type": kind, "filters": [],
        "params": { "version": 2, "settings": settings,
            "spec": { "metrics": ["sum:amount"], "dimensions": ["name"], "columns": [],
                      "rollup_groups": if kind == "bar" { json!([]) } else { json!([["name"]]) },
                      "temporal_units": {}, "filters": [], "orderby": [], "row_limit": 100 } } })
}

/// Sheets with the table `orders`; a second one, `looks`, whose formula looks into it; a formula,
/// a pivot and a chart on it.
async fn workbook(f: &Fixture, catalog: &str) -> Uuid {
    let of = |table: &str, catalog: &str| {
        let mut s = f.table_source(table);
        s["catalog"] = json!(catalog);
        s
    };
    let looks = json!([{ "id": "c_look", "name": "Look",
                         "formula": "=XLOOKUP([@name], Orders[name], Orders[amount])" }]);
    let pivot = json!({ "type": "pivot", "id": "pivot", "name": "Pivot",
        "anchor": { "r": 20, "c": 0 },
        "viz": viz("pivot_table", json!({ "pivot.rows": ["name"], "pivot.cols": [],
                                           "pivot.metrics": ["sum:amount"] })) });
    let chart = json!({ "type": "chart", "id": "chart", "name": "Chart",
        "anchor": { "r": 40, "c": 0 }, "px": { "w": 400, "h": 300 },
        "viz": viz("bar", json!({})) });
    let sheet = |key: &str, objects: Vec<Value>| json!({ "key": key, "name": key, "kind": "sheet", "objects": objects });
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        sheet("s1", vec![table("orders", "Orders", &of("orders", catalog), json!([]))]),
        sheet("s2", vec![table("looks", "Looks", &of("others", "plain"), looks)]),
        sheet("s3", vec![pivot, chart])] });
    let body = json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc });
    let (s, v) = f.call("POST", "", &f.owner_tok, Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb: Uuid = v["id"].as_str().unwrap().parse().unwrap();
    let ops = json!({ "ops": [{ "op": "set", "r": 60, "c": 0, "input": "=SUM(Orders[amount])" }] });
    let rev = format!("\"{}\"", v["rev"].as_i64().unwrap_or(1));
    let path = format!("/{wb}/tabs/s3/cells");
    let (s, _, v) = f
        .call_with(
            "POST",
            &path,
            &f.owner_tok,
            &[("If-Match", &rev)],
            Some(ops),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    f.engine.clear();
    wb
}

/// Every read of table `orders` with a session of it: route and body.
fn reads_of_the_table(session: &Value) -> Vec<(&'static str, &'static str, Value)> {
    vec![
        (
            "orders",
            "window",
            json!({ "session": session, "offset": 0, "limit": 10 }),
        ),
        (
            "orders",
            "window",
            json!({ "session": session, "offset": 500, "limit": 10 }),
        ),
        ("orders", "count", json!({ "session": session })),
        (
            "orders",
            "summary",
            json!({ "session": session, "column": "amount", "rows": "all" }),
        ),
        (
            "orders",
            "edge",
            json!({ "session": session, "column": "amount", "from_row": 0, "dir": "down" }),
        ),
        (
            "orders",
            "export",
            json!({ "session": session, "format": "csv", "scope": "tab" }),
        ),
        ("chart", "viz/run", json!({ "session": session })),
        ("pivot", "viz/run", json!({ "session": session })),
        (
            "pivot",
            "viz/drill",
            json!({ "session": session, "cell": { "name": "a" } }),
        ),
        (
            "s1",
            "extract/preview",
            json!({ "object": "orders", "source_session": session,
            "mode": "extract", "at": { "r": 0, "c": 9 }, "header": true, "extract_id": null }),
        ),
    ]
}

/// Every read of sheet `s3`, which holds a formula, a pivot and a chart.
fn reads_of_the_sheet(session: &Value) -> Vec<(&'static str, Value)> {
    let all = json!({ "r0": 0, "c0": 0, "r1": 70, "c1": 5 });
    vec![
        ("cells/read", json!({ "session": session, "range": all })),
        (
            "cells/format-view",
            json!({ "session": session, "range": all }),
        ),
        ("pivots/run", json!({ "session": session, "pivots": [] })),
        (
            "export",
            json!({ "session": session, "format": "csv", "scope": "tab" }),
        ),
        (
            "export",
            json!({ "session": session, "format": "xlsx", "scope": "tab" }),
        ),
    ]
}

/// The columns moved and nothing was written since: the newest snapshot has the old names.
#[tokio::test]
async fn an_open_after_a_rename_reads_the_newest_snapshot_only_for_who_reads_everything() {
    let c = Case::new(mask(), Some("pay")).await;
    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    for tab in ["orders", "looks", "s1", "s2", "s3"] {
        c.f.engine.clear();
        let v = c.open(&c.f.viewer_tok, tab).await;
        let orders = c.f.engine.sqls_as(c.f.viewer);
        let orders: Vec<String> = orders
            .into_iter()
            .filter(|s| s.contains("\"orders\""))
            .collect();
        assert!(!orders.is_empty(), "{tab}");
        assert!(pinned_ids(&orders).is_empty(), "{tab}: {orders:?}");
        if tab == "orders" {
            assert_eq!(v["pinned"], json!(false), "{v}");
            assert_eq!(v["warnings"], json!([]), "{v}");
        }
        c.f.engine.clear();
        c.open(&c.f.owner_tok, tab).await;
        let ids = c.snapshots_of(c.f.owner);
        assert!(
            !ids.is_empty() && ids.iter().all(|i| *i == 1),
            "{tab}: {ids:?}"
        );
    }
}

/// A session opened before the change: no read of it reaches the old snapshot again.
#[tokio::test]
async fn a_session_from_before_a_rename_ends_for_who_does_not_read_everything() {
    let c = Case::new(mask(), Some("pay")).await;
    let theirs = c.open(&c.f.viewer_tok, "orders").await["session"].clone();
    let own = c.open(&c.f.owner_tok, "orders").await["session"].clone();
    // Before: both read at the snapshot.
    c.f.engine.clear();
    for (tab, what, body) in reads_of_the_table(&theirs).into_iter().take(1) {
        let (s, v) = c.post(&c.f.viewer_tok, tab, what, body).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    assert_eq!(c.snapshots_of(c.f.viewer), vec![1, 1]);

    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    c.wrote(2, 11).await;
    for (tab, what, body) in reads_of_the_table(&theirs) {
        c.f.engine.clear();
        let (s, v) = c.post(&c.f.viewer_tok, tab, what, body).await;
        assert_eq!(s, StatusCode::GONE, "{tab}/{what}: {v}");
        assert_eq!(v["code"], json!("session_expired"), "{tab}/{what}");
        assert!(c.snapshots_of(c.f.viewer).is_empty(), "{tab}/{what}");
    }
    // Who reads everything keeps the session and its snapshot.
    for (tab, what, body) in reads_of_the_table(&own) {
        c.f.engine.clear();
        let (s, v) = c.post(&c.f.owner_tok, tab, what, body).await;
        // The fake engine has no answer for some of the statements, which is no matter here.
        assert_ne!(s, StatusCode::GONE, "{tab}/{what}: {v}");
        let ids = c.snapshots_of(c.f.owner);
        assert!(ids.iter().all(|i| *i == 1), "{tab}/{what}: {ids:?}");
        assert!(!ids.is_empty() || what == "export", "{tab}/{what}");
    }
}

/// The formulas, pivots and exports of a sheet go on in the same session, on the data as it is.
#[tokio::test]
async fn a_sheets_session_goes_on_with_the_latest_data() {
    let c = Case::new(mask(), Some("pay")).await;
    let theirs = c.open(&c.f.viewer_tok, "s3").await["session"].clone();
    let own = c.open(&c.f.owner_tok, "s3").await["session"].clone();
    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    c.wrote(2, 11).await;
    for (what, body) in reads_of_the_sheet(&theirs) {
        // An edit: nothing is answered from the values calculated before the change.
        c.set("s3", 61, "1").await;
        c.f.engine.clear();
        let (s, v) = c.post(&c.f.viewer_tok, "s3", what, body).await;
        assert!(s.is_success(), "{what}: {s} {v}");
        assert!(c.asked(c.f.viewer), "{what}");
        assert!(c.snapshots_of(c.f.viewer).is_empty(), "{what}");
    }
    let at = json!({ "session": theirs, "at": { "r": 1, "c": 1 } });
    c.f.engine.clear();
    c.post(&c.f.viewer_tok, "pivot", "viz/drill", at).await;
    assert!(c.snapshots_of(c.f.viewer).is_empty());

    c.f.engine.clear();
    for (what, body) in reads_of_the_sheet(&own) {
        let (s, v) = c.post(&c.f.owner_tok, "s3", what, body).await;
        assert!(s.is_success(), "{what}: {s} {v}");
    }
    let ids = c.snapshots_of(c.f.owner);
    assert!(ids.iter().all(|i| *i == 1), "{ids:?}");
}

/// A formula of another table looks into the renamed one, in a session of that other table.
#[tokio::test]
async fn a_lookup_leaves_the_old_snapshot_too() {
    let c = Case::new(mask(), Some("pay")).await;
    let session = c.open(&c.f.viewer_tok, "looks").await["session"].clone();
    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    c.wrote(2, 11).await;
    c.f.engine.clear();
    let body = json!({ "session": session, "offset": 0, "limit": 10 });
    c.post(&c.f.viewer_tok, "looks", "window", body).await;
    let sqls = c.f.engine.sqls_as(c.f.viewer);
    let into: Vec<&String> = sqls.iter().filter(|s| s.contains("\"orders\"")).collect();
    assert!(!into.is_empty(), "{sqls:?}");
    for s in into {
        assert!(!s.contains("\"orders\" FOR VERSION"), "{s}");
    }
    // The other table's own columns did not change.
    assert!(!pinned_ids(&sqls).is_empty(), "{sqls:?}");
}

#[tokio::test]
async fn a_refresh_point_from_before_a_rename_is_left_and_the_open_says_so() {
    let c = Case::new(mask(), Some("pay")).await;
    c.f.set_manual(c.wb).await;
    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    c.wrote(2, 11).await;
    c.f.engine.clear();
    let v = c.open(&c.f.viewer_tok, "orders").await;
    let ids = c.snapshots_of(c.f.viewer);
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 2), "{ids:?}");
    assert_eq!(v["warnings"][0]["code"], json!("point_expired"), "{v}");
    let said = v["warnings"][0]["message"].as_str().unwrap();
    assert!(said.starts_with("The columns of ") && said.ends_with("Showing the latest data."));
    assert!(!said.contains("mask") && v["point_at"].is_null(), "{v}");

    c.f.engine.clear();
    let v = c.open(&c.f.owner_tok, "orders").await;
    let ids = c.snapshots_of(c.f.owner);
    assert!(!ids.is_empty() && ids.iter().all(|i| *i == 1), "{ids:?}");
    assert!(
        v["point_at"].is_string() && v["warnings"] == json!([]),
        "{v}"
    );
}

/// A read without a session is at the point: the pivots of a sheet and a table's window.
#[tokio::test]
async fn reads_without_a_session_leave_the_point_too() {
    let c = Case::new(mask(), Some("pay")).await;
    c.f.set_manual(c.wb).await;
    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    for (tab, what, body) in [
        ("orders", "window", json!({ "offset": 0, "limit": 10 })),
        ("orders", "count", json!({})),
        ("chart", "viz/run", json!({ "session": "" })),
        (
            "s3",
            "cells/read",
            json!({ "range": { "r0": 0, "c0": 0, "r1": 70, "c1": 5 } }),
        ),
    ] {
        c.f.engine.clear();
        c.post(&c.f.viewer_tok, tab, what, body).await;
        assert!(c.asked(c.f.viewer), "{tab}/{what}");
        assert!(c.snapshots_of(c.f.viewer).is_empty(), "{tab}/{what}");
    }
}

/// The refresh stores the newest snapshot for everybody, whoever presses the button.
#[tokio::test]
async fn a_refresh_by_someone_with_a_mask_keeps_the_point_for_the_others() {
    let mut c = Case::new(mask(), Some("pay")).await;
    // One table only: a lookup into it would store the same snapshot by itself.
    let doc =
        c.f.call("GET", &format!("/{}", c.wb), &c.f.owner_tok, None)
            .await
            .1["doc"]
            .clone();
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [doc["tabs"][0]] });
    let body = json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc });
    let (s, v) = c.f.call("POST", "", &c.f.owner_tok, Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    c.wb = v["id"].as_str().unwrap().parse().unwrap();
    c.f.set_manual(c.wb).await;
    c.columns(11, &[(1, "pay"), (2, "name")]).await;
    let (s, v) = c.f.run(c.wb, &c.f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let point: Value = sqlx::query_scalar(
        "SELECT point->'pins' FROM sheets.refresh_policies WHERE workbook_id = $1",
    )
    .bind(c.wb)
    .fetch_one(&c.f.db.pool)
    .await
    .unwrap();
    let pins = point.as_object().unwrap();
    assert!(pins.keys().any(|k| k.ends_with(".sales.orders")), "{point}");
}

/// Two columns swapped their names: the same names in the same order, other values under them.
#[tokio::test]
async fn swapped_names_count_as_renamed() {
    let c = Case::new(mask(), Some("name")).await;
    let session = c.open(&c.f.viewer_tok, "orders").await["session"].clone();
    c.columns(11, &[(1, "name"), (2, "amount")]).await;
    c.f.engine.clear();
    let body = json!({ "session": session, "offset": 0, "limit": 10 });
    let (s, _) = c.post(&c.f.viewer_tok, "orders", "window", body).await;
    assert_eq!(s, StatusCode::GONE);
    c.open(&c.f.viewer_tok, "orders").await;
    assert!(c.asked(c.f.viewer) && c.snapshots_of(c.f.viewer).is_empty());
}

/// The fields inside a column have names of their own.
#[tokio::test]
async fn fields_inside_a_column_count_too() {
    let c = Case::new(mask(), Some("name")).await;
    let person = |id: i32, a: &str, b: &str| {
        let of = |id: i64, name: &str| json!({ "id": id, "name": name, "type": "string", "required": false });
        let inner = json!({ "type": "struct", "fields": [of(4, a), of(5, b)] });
        let outer = json!({ "id": 3, "name": "person", "type": inner, "required": false });
        let fields = json!([of(1, "amount"), of(2, "name"), outer]);
        json!({ "type": "struct", "schema-id": id, "fields": fields })
    };
    let (lk, table) = c.at;
    lakekeeper_stub::set_schema(&c.f.db, lk, table, 11, person(11, "region", "city")).await;
    c.wrote(2, 11).await;
    let session = c.open(&c.f.viewer_tok, "orders").await["session"].clone();
    assert!(!c.snapshots_of(c.f.viewer).is_empty(), "read at snapshot 2");
    lakekeeper_stub::set_schema(&c.f.db, lk, table, 12, person(12, "city", "region")).await;
    c.f.engine.clear();
    let body = json!({ "session": session, "offset": 0, "limit": 10 });
    let (s, _) = c.post(&c.f.viewer_tok, "orders", "window", body).await;
    assert_eq!(s, StatusCode::GONE);
    c.open(&c.f.viewer_tok, "orders").await;
    assert!(c.asked(c.f.viewer) && c.snapshots_of(c.f.viewer).is_empty());
    c.f.engine.clear();
    c.open(&c.f.owner_tok, "orders").await;
    assert!(
        !c.snapshots_of(c.f.owner).is_empty(),
        "who reads everything stays"
    );
}

/// A table that lost a column is read as it is now, by everybody.
#[tokio::test]
async fn a_dropped_column_is_read_by_nobody() {
    let c = Case::new(mask(), Some("other")).await;
    c.columns(11, &[(2, "name")]).await;
    for (who, tok) in [(c.f.viewer, &c.f.viewer_tok), (c.f.owner, &c.f.owner_tok)] {
        c.f.engine.clear();
        c.open(tok, "orders").await;
        assert!(c.asked(who) && c.snapshots_of(who).is_empty());
    }
}

/// Adding, moving or retyping columns is no rename: the session goes on, mask or not.
#[tokio::test]
async fn an_added_column_changes_nothing() {
    let c = Case::new(mask(), Some("amount")).await;
    let session = c.open(&c.f.viewer_tok, "orders").await["session"].clone();
    c.columns(11, &[(3, "new"), (2, "name"), (1, "amount")])
        .await;
    c.wrote(2, 11).await;
    c.f.engine.clear();
    let body = json!({ "session": session, "offset": 0, "limit": 10 });
    let (s, v) = c.post(&c.f.viewer_tok, "orders", "window", body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(c.snapshots_of(c.f.viewer), vec![1, 1]);
}

/// A row filter names columns too.
#[tokio::test]
async fn a_row_filter_counts_as_a_mask_does() {
    let filter = json!({ "type": "row_filter", "filter_expr": "wage > 1" });
    let c = Case::new(filter, None).await;
    c.columns(11, &[(1, "wage"), (2, "name")]).await;
    c.open(&c.f.viewer_tok, "orders").await;
    assert!(c.asked(c.f.viewer) && c.snapshots_of(c.f.viewer).is_empty());
    c.f.engine.clear();
    c.open(&c.f.owner_tok, "orders").await;
    assert!(!c.snapshots_of(c.f.owner).is_empty());
}

/// The catalog's own tables answer without the engine, so an open waits for nothing new.
#[tokio::test]
async fn a_table_of_the_embedded_catalog_costs_no_engine_statement() {
    let c = Case::new(mask(), Some("amount")).await;
    for tok in [&c.f.viewer_tok, &c.f.owner_tok] {
        c.open(tok, "orders").await;
    }
    let asked = c.f.engine.sqls_as(SERVICE);
    assert_eq!(asked.len(), 2, "one snapshot read per open: {asked:?}");
    assert!(asked.iter().all(|s| s.contains("$history")), "{asked:?}");
}

/// A table of a catalog Egret does not hold: only the engine's metadata log can say that the
/// columns are the same, and whoever reads it, Egret does not know their masks.
#[tokio::test]
async fn a_table_elsewhere_is_pinned_only_when_the_log_proves_it() {
    let f = common::fixture_with(|st| st.sheets.doc_schema = 2).await;
    let wb = workbook(&f, "elsewhere").await;
    let (_, v) = f.open(wb, "orders", &f.viewer_tok).await;
    let session = v["session"].clone();
    assert_eq!(pinned_ids(&f.engine.sqls_as(f.viewer)), vec![1], "{v}");

    for (why, log) in [
        (
            "changed after the last write",
            Some(vec![log_line(1, 0, 2)]),
        ),
        (
            "changed between the writes",
            Some(vec![log_line(2, 1, 1), log_line(1, 0, 1)]),
        ),
        ("may not be read", None),
        ("is empty", Some(vec![])),
    ] {
        *f.engine.schema_log.lock().unwrap() = log;
        f.engine.clear();
        let (s, v) = f.open(wb, "orders", &f.viewer_tok).await;
        assert_eq!((s, &v["pinned"]), (StatusCode::OK, &json!(false)), "{why}");
        assert!(pinned_ids(&f.engine.sqls_as(f.viewer)).is_empty(), "{why}");
        let body = json!({ "session": session, "offset": 0, "limit": 10 });
        let path = format!("/{wb}/tabs/orders/window");
        let (s, _) = f.call("POST", &path, &f.viewer_tok, Some(body)).await;
        assert_eq!(s, StatusCode::GONE, "{why}");
        assert!(pinned_ids(&f.engine.sqls_as(f.viewer)).is_empty(), "{why}");
    }
}

/// The snapshot of a session is gone: it expired, or the table was dropped and made again. Every
/// read of the session answers 410, so the table opens again by itself; an engine that fails for
/// another reason does not.
#[tokio::test]
async fn a_session_whose_snapshot_is_gone_ends() {
    let f = common::fixture_with(|st| st.sheets.doc_schema = 2).await;
    let wb = workbook(&f, "elsewhere").await;
    let (_, v) = f.open(wb, "orders", &f.owner_tok).await;
    let session = v["session"].clone();
    *f.engine.reject_snapshot.lock().unwrap() = Some(1);
    // An export needs a file store, which this server has not.
    let reads = reads_of_the_table(&session);
    for (tab, what, body) in reads.into_iter().filter(|(_, what, _)| *what != "export") {
        let path = format!("/{wb}/tabs/{tab}/{what}");
        let (s, v) = f.call("POST", &path, &f.owner_tok, Some(body)).await;
        assert_eq!(s, StatusCode::GONE, "{tab}/{what}: {v}");
        assert_eq!(v["code"], json!("session_expired"), "{tab}/{what}");
    }
}

/// A session of a dataset that was a table and now is a query of its own, naming a version that is
/// gone: the source is not pinned any more, so opening it again would not help.
#[tokio::test]
async fn a_gone_version_of_a_source_that_is_not_pinned_does_not_end_the_session() {
    let f = common::fixture_with(|st| st.sheets.doc_schema = 2).await;
    let dataset: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.datasets (workspace_id, database_id, name, catalog, schema_name, \
                table_name) VALUES ($1, $2, $3, 'iceberg', 'sales', 'orders') RETURNING id",
    )
    .bind(
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM workspaces WHERE slug = $1")
            .bind(&f.slug)
            .fetch_one(&f.db.pool)
            .await
            .unwrap(),
    )
    .bind(f.database)
    .bind(format!("ds_{}", Uuid::new_v4().simple()))
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let source = json!({ "type": "dataset", "dataset_id": dataset });
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "s1", "kind": "sheet",
          "objects": [table("own", "Own", &source, json!([]))] } ] });
    let body = json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc });
    let (s, v) = f.call("POST", "", &f.owner_tok, Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb: Uuid = v["id"].as_str().unwrap().parse().unwrap();
    let (s, v) = f.open(wb, "own", &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let session = v["session"].clone();
    assert!(session.is_string(), "the table is pinned: {v}");
    let sql = "SELECT amount, name FROM t WHERE name <> 'FOR VERSION AS OF 999'";
    sqlx::query("UPDATE analytics.datasets SET table_name = NULL, sql = $2 WHERE id = $1")
        .bind(dataset)
        .bind(sql)
        .execute(&f.db.pool)
        .await
        .unwrap();
    *f.engine.reject_snapshot.lock().unwrap() = Some(999);
    f.engine.clear();
    let path = format!("/{wb}/tabs/own/window");
    let body = json!({ "session": session, "offset": 500, "limit": 10 });
    let (s, v) = f.call("POST", &path, &f.owner_tok, Some(body)).await;
    assert!(
        f.engine.sqls_as(f.owner).iter().any(|s| s.contains("999")),
        "{s} {v}"
    );
    assert_ne!(s, StatusCode::GONE, "{v}");
    assert_ne!(v["code"], json!("session_expired"), "{v}");
}
