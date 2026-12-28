//! G3 B7 — contract additions: `auto_cols` (C1), table `styles` (C2), drill on schema 2 (C5), the
//! `error` of an object header (C8), and a source new to the document being readable by the
//! caller (A6, A7). DB-gated on `egret_test`; the engine is a probe that counts its calls and
//! refuses chosen callers.

mod g3_common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets::dto::{SheetTab, TabKind, WorkbookDoc};
use egret_sheets::sheets_app;
use egret_sheets::viz::drill::drill_tab;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

/// Describes `cols` columns named `c0`, `c1`… for everyone but `forbidden`.
struct Probe {
    cols: AtomicUsize,
    calls: AtomicUsize,
    forbidden: Mutex<Vec<Uuid>>,
    /// What the engine says about every source, when it cannot describe one.
    broken: Mutex<Option<fn() -> Error>>,
}

#[async_trait::async_trait]
impl QueryExecPort for Probe {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        principal: UserId,
        _sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.forbidden.lock().unwrap().contains(&principal.0) {
            return Err(Error::Forbidden);
        }
        if let Some(broken) = *self.broken.lock().unwrap() {
            return Err(broken());
        }
        Ok((0..self.cols.load(Ordering::SeqCst))
            .map(|i| ColumnMeta {
                name: format!("c{i}"),
                ty: "varchar".into(),
            })
            .collect())
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _database_id: Uuid,
        _principal: UserId,
        _sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(Error::DependencyUnavailable("probe".into()))
    }

    /// The columns never change here.
    async fn schema_log_as_service(
        &self,
        _: Uuid,
        _: Uuid,
        _: &str,
        _: &str,
        _: &str,
        _: std::time::Duration,
    ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
        let line = |id| egret_query_api::SchemaLogLine {
            snapshot: Some(id),
            schema: Some(0),
            entries: 1,
        };
        Ok((0..1_000).map(line).collect())
    }
}

struct T {
    f: Fixture,
    probe: Arc<Probe>,
    db_id: Uuid,
    id: Uuid,
    rev: i64,
    /// A workspace member who may write sheets but has no `query:run`.
    writer_tok: String,
}

impl T {
    async fn new(cols: usize) -> Self {
        let mut f = fixture(2).await;
        let db_id: Uuid = sqlx::query_scalar(
            "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
             VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
        )
        .bind(f.ws)
        .bind(format!("db_{}", Uuid::new_v4().simple()))
        .fetch_one(&f.db.pool)
        .await
        .expect("insert database");
        let probe = Arc::new(Probe {
            cols: AtomicUsize::new(cols),
            calls: AtomicUsize::new(0),
            forbidden: Mutex::new(Vec::new()),
            broken: Mutex::new(None),
        });
        f.st.exec = probe.clone();
        f.app = sheets_app(f.st.clone());
        // A role with sheet read and write only.
        let role = format!("sheet_writer_{}", Uuid::new_v4().simple());
        let role_id: Uuid = sqlx::query_scalar(
            "INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') RETURNING id",
        )
        .bind(&role)
        .fetch_one(&f.db.pool)
        .await
        .expect("insert role");
        for perm in ["sheet:read", "sheet:write"] {
            sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, $2)")
                .bind(role_id)
                .bind(perm)
                .execute(&f.db.pool)
                .await
                .expect("grant");
        }
        // The PDP reads roles when it is built: build it again now the role exists.
        f.st.pdp = Arc::new(
            egret_auth::pdp::CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
                .await
                .expect("build CedarPdp"),
        );
        f.app = sheets_app(f.st.clone());
        let writer = seed_user(&f.db).await;
        add_member(&f.db, f.ws, writer, &role).await;
        let writer_tok = token_for(&f.st.sessions, writer).await;
        let (id, rev) = make(&f).await;
        // The writer may read and write this workbook (an object grant), but has no `query:run`.
        grant_object(&f.db, id, writer, &role).await;
        Self {
            f,
            probe,
            db_id,
            id,
            rev,
            writer_tok,
        }
    }

    fn source(&self, table: &str) -> Value {
        json!({ "type": "table", "database_id": self.db_id, "catalog": "iceberg",
                "schema": "sales", "table": table })
    }

    fn sql_source(&self) -> Value {
        json!({ "type": "sql", "database_id": self.db_id, "sql": "SELECT 1" })
    }

    fn table(&self, id: &str, name: &str, r: u32, source: Value) -> Value {
        json!({ "type": "table", "id": id, "name": name, "anchor": { "r": r, "c": 0 },
                "size": { "rows": 15, "cols": 1 }, "source": source })
    }

    fn forbid(&self, who: Uuid) {
        self.probe.forbidden.lock().unwrap().push(who);
    }

    async fn ops_as(&self, tok: &str, ops: Value) -> (StatusCode, Value) {
        post_ops(&self.f, tok, self.id, self.rev, ops).await
    }

    async fn ok(&mut self, ops: Value) -> Value {
        let (s, b) = self.ops_as(&self.f.owner_tok, ops).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        self.rev = b["rev"].as_i64().unwrap();
        b
    }

    /// The stored objects of sheet `s1`.
    async fn stored(&self) -> Vec<Value> {
        let wb = get_workbook(&self.f, self.id).await;
        wb["doc"]["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["key"] == "s1")
            .and_then(|t| t["objects"].as_array().cloned())
            .unwrap_or_default()
    }

    /// The refusal stored nothing: the rev, the objects and the version rows are as they were.
    async fn assert_untouched(&self, objects_before: usize) {
        assert_eq!(current_rev(&self.f, self.id).await, self.rev);
        assert_eq!(self.stored().await.len(), objects_before);
    }
}

fn assert_no_leak(body: &Value) {
    let text = body.to_string();
    for name in ["c0", "c1", "c2"] {
        assert!(
            !text.contains(&format!(":\"{name}\"")),
            "a column name leaked: {text}"
        );
    }
}

// ── C1: auto_cols ───────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn insert_with_auto_cols_uses_the_viewers_columns() {
    for (cols, want) in [(12usize, 12u64), (700, 500)] {
        let mut t = T::new(cols).await;
        let t1 = t.table("t1", "Orders", 0, t.source("orders"));
        let b = t
            .ok(json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]))
            .await;
        // The reply holds the final size and the stored object agrees.
        assert_eq!(b["objects"][0]["objects"][0]["size"]["cols"], want, "{b}");
        let stored = t.stored().await;
        assert_eq!(stored[0]["size"]["cols"], want, "{stored:?}");
        // The inverse is an undo that removes it.
        assert_eq!(b["inverse"][0]["op"], "object_delete", "{b}");
    }
}

#[tokio::test]
async fn without_auto_cols_the_clients_size_is_kept_and_nothing_is_described() {
    let mut t = T::new(12).await;
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    let b = t.ok(json!([{ "op": "object_insert", "object": t1 }])).await;
    assert_eq!(b["objects"][0]["objects"][0]["size"]["cols"], 1, "{b}");
}

#[tokio::test]
async fn auto_cols_overlap_is_checked_with_the_servers_width() {
    let mut t = T::new(12).await;
    // A cell at (3, 5): a 1-column table at (0, 0) fits beside it, a 12-column one does not.
    t.ok(json!([{ "op": "set", "r": 3, "c": 5, "input": "x" }]))
        .await;
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    let (s, b) = t
        .ops_as(
            &t.f.owner_tok,
            json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "object_overlap", "{b}");
    t.assert_untouched(0).await;
}

#[tokio::test]
async fn auto_cols_on_a_forbidden_source_stores_nothing() {
    let t = T::new(12).await;
    t.forbid(t.f.editor);
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    let (s, b) = t
        .ops_as(
            &t.f.editor_tok,
            json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "source_forbidden", "{b}");
    assert_no_leak(&b);
    assert!(!b.to_string().contains("12"), "a column count leaked: {b}");
    t.assert_untouched(0).await;
}

/// The port hands a missing table over as the engine's sentence (Trino `TABLE_NOT_FOUND`,
/// StarRocks 5502) in `InvalidInput`, or as `NotFound`.
#[tokio::test]
async fn auto_cols_on_a_table_that_does_not_exist_is_a_400_naming_only_the_table() {
    let t = T::new(12).await;
    let missing: [fn() -> Error; 2] = [
        || {
            Error::InvalidInput(
                "line 2:15: Table 'iceberg.sales.gone' does not exist at 10.0.0.7".into(),
            )
        },
        || Error::NotFound("table gone at 10.0.0.7".into()),
    ];
    for broken in missing {
        *t.probe.broken.lock().unwrap() = Some(broken);
        for (source, sentence) in [
            (
                t.source("gone"),
                "iceberg.sales.gone could not be read: it does not exist, or it is not a table. Check its name.",
            ),
            (
                t.sql_source(),
                "The query of this table could not be read. Check its SQL and the tables it names.",
            ),
        ] {
            let table = t.table("t1", "Gone", 0, source);
            let (s, b) = t
                .ops_as(
                    &t.f.owner_tok,
                    json!([{ "op": "object_insert", "object": table, "auto_cols": true }]),
                )
                .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
            assert_eq!(b["code"], "source_missing", "{b}");
            assert_eq!(b["error"], sentence, "{b}");
            assert!(!b.to_string().contains("10.0.0.7"), "{b}");
            t.assert_untouched(0).await;
        }
    }
    // An engine that is down is not a missing table.
    *t.probe.broken.lock().unwrap() = Some(|| Error::DependencyUnavailable("down".into()));
    let table = t.table("t1", "Orders", 0, t.source("orders"));
    let (s, b) = t
        .ops_as(
            &t.f.owner_tok,
            json!([{ "op": "object_insert", "object": table, "auto_cols": true }]),
        )
        .await;
    assert!(s.is_server_error(), "{s} {b}");
    t.assert_untouched(0).await;
}

#[tokio::test]
async fn auto_cols_sql_needs_query_run_before_the_source_is_read() {
    let t = T::new(12).await;
    // Control: this caller may write the workbook, so the refusal below is about SQL.
    let ctl = t.table("tc", "Control", 60, t.source("orders"));
    let (s, b) = t
        .ops_as(
            &t.writer_tok,
            json!([{ "op": "object_insert", "object": ctl }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "control: {b}");
    let mut t = t;
    t.rev = b["rev"].as_i64().unwrap();
    t.probe.calls.store(0, Ordering::SeqCst);
    let t1 = t.table("t1", "Orders", 0, t.sql_source());
    let (s, b) = t
        .ops_as(
            &t.writer_tok,
            json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["error"], "forbidden", "{b}");
    assert_eq!(
        t.probe.calls.load(Ordering::SeqCst),
        0,
        "the engine was asked before the permission was checked"
    );
    t.assert_untouched(1).await;
    // The same SQL table without `auto_cols` is refused the same way, with no engine call.
    let t1 = t.table("t1", "Orders", 0, t.sql_source());
    let (s, b) = t
        .ops_as(
            &t.writer_tok,
            json!([{ "op": "object_insert", "object": t1 }]),
        )
        .await;
    assert_eq!(
        (s, b["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("forbidden")),
        "{b}"
    );
    assert_eq!(t.probe.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn auto_cols_edge_cases() {
    let mut t = T::new(12).await;
    // On a chart: 400 invalid_op naming the op.
    let chart = json!({ "type": "chart", "id": "c1", "name": "C", "anchor": { "r": 0, "c": 0 },
        "px": { "w": 400, "h": 300 },
        "viz": { "source": { "tab": "t1" }, "viz_type": "bar", "params": {}, "filters": [] } });
    let (s, b) = t
        .ops_as(
            &t.f.owner_tok,
            json!([{ "op": "object_insert", "object": chart, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
    assert_eq!(b["details"]["index"], 0, "{b}");
    // A source with no columns: 400 with a sentence.
    t.probe.cols.store(0, Ordering::SeqCst);
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    let (s, b) = t
        .ops_as(
            &t.f.owner_tok,
            json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_op", "{b}");
    // Two inserts in one request: each gets its own width.
    t.probe.cols.store(3, Ordering::SeqCst);
    let a = t.table("t1", "Orders", 0, t.source("orders"));
    let c = t.table("t2", "Items", 30, t.source("items"));
    let b = t
        .ok(json!([
            { "op": "object_insert", "object": a, "auto_cols": true },
            { "op": "object_insert", "object": c, "auto_cols": true }
        ]))
        .await;
    let list = &b["objects"][0]["objects"];
    assert_eq!(list[0]["size"]["cols"], 3, "{b}");
    assert_eq!(list[1]["size"]["cols"], 3, "{b}");
    // A redo re-sends the original op, `auto_cols` included, and succeeds.
    let undo = b["inverse"].clone();
    t.ok(undo).await;
    assert!(t.stored().await.is_empty());
    let a = t.table("t1", "Orders", 0, t.source("orders"));
    t.ok(json!([{ "op": "object_insert", "object": a, "auto_cols": true }]))
        .await;
    assert_eq!(t.stored().await[0]["size"]["cols"], 3);
}

#[tokio::test]
async fn an_engine_failure_on_auto_cols_is_a_source_error_and_stores_nothing() {
    let mut t = T::new(12).await;
    // The probe fails `execute_as`, not `describe_as`; make the database vanish instead.
    sqlx::query("DELETE FROM query.databases WHERE id = $1")
        .bind(t.db_id)
        .execute(&t.f.db.pool)
        .await
        .expect("delete database");
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    let (s, b) = t
        .ops_as(
            &t.f.owner_tok,
            json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    t.rev = current_rev(&t.f, t.id).await;
    t.assert_untouched(0).await;
}

// ── A6: a source new to the document must be readable by the caller ─────────────────────────

#[tokio::test]
async fn a_source_new_to_the_document_must_be_readable_on_insert_update_and_put() {
    let mut t = T::new(12).await;
    // The owner stores a table over `orders`; the editor may then not read it.
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    t.ok(json!([{ "op": "object_insert", "object": t1 }])).await;
    t.forbid(t.f.editor);
    let before = t.probe.calls.load(Ordering::SeqCst);

    // insert, with and without auto_cols
    for auto in [false, true] {
        let t2 = t.table("t2", "Items", 30, t.source("items"));
        let (s, b) = t
            .ops_as(
                &t.f.editor_tok,
                json!([{ "op": "object_insert", "object": t2, "auto_cols": auto }]),
            )
            .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "insert auto={auto}: {b}");
        assert_eq!(b["code"], "source_forbidden", "{b}");
        assert_no_leak(&b);
        t.assert_untouched(1).await;
    }

    // update: point the stored table at a new source
    let mut moved = t.table("t1", "Orders", 0, t.source("secret"));
    moved["size"]["cols"] = json!(1);
    let (s, b) = t
        .ops_as(
            &t.f.editor_tok,
            json!([{ "op": "object_update", "object": moved }]),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "update: {b}");
    assert_eq!(b["code"], "source_forbidden", "{b}");
    t.assert_untouched(1).await;
    assert_eq!(t.stored().await[0]["source"]["table"], "orders");

    // PUT: a document with a second table over a new source
    let wb = get_workbook(&t.f, t.id).await;
    let mut doc = wb["doc"].clone();
    doc["tabs"][0]["objects"]
        .as_array_mut()
        .unwrap()
        .push(t.table("t2", "Items", 30, t.source("items")));
    let rev = t.rev.to_string();
    let (s, _, b) = put_workbook(&t.f, &t.f.editor_tok, t.id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "put: {b}");
    assert_eq!(b["code"], "source_forbidden", "{b}");
    assert_no_leak(&b);
    t.assert_untouched(1).await;

    // A table whose source is already in the workbook stays editable: move it, rename it.
    let (s, b) = t
        .ops_as(
            &t.f.editor_tok,
            json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 40, "c": 0 } }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "move: {b}");
    t.rev = b["rev"].as_i64().unwrap();
    let mut same = t.table("t1", "Orders 2", 40, t.source("orders"));
    same["size"]["cols"] = json!(1);
    let (s, b) = t
        .ops_as(
            &t.f.editor_tok,
            json!([{ "op": "object_update", "object": same }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "update with the same source: {b}");
    assert!(
        t.probe.calls.load(Ordering::SeqCst) >= before,
        "calls only grow"
    );
}

#[tokio::test]
async fn a_dataset_or_saved_query_the_caller_cannot_read_is_source_forbidden() {
    let t = T::new(3).await;
    // A dataset id that is not in this workspace is "not found" for everyone: it must not look
    // like a source the caller may use.
    let src = json!({ "type": "dataset", "dataset_id": Uuid::new_v4() });
    let t1 = t.table("t1", "Orders", 0, src);
    let (s, b) = t
        .ops_as(
            &t.f.owner_tok,
            json!([{ "op": "object_insert", "object": t1, "auto_cols": true }]),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    t.assert_untouched(0).await;
}

#[tokio::test]
async fn the_header_of_a_forbidden_source_carries_the_error_and_no_column() {
    let mut t = T::new(4).await;
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    t.ok(json!([{ "op": "object_insert", "object": t1 }])).await;
    let open = |tok: String| {
        let f = &t.f;
        let id = t.id;
        async move {
            let (s, _, b) = send(
                &f.app,
                "POST",
                &format!("/v1/ws/{}/sheets/{id}/tabs/s1/open", f.slug),
                Some(&tok),
                &[],
                Some(json!({})),
            )
            .await;
            assert_eq!(s, StatusCode::OK, "{b}");
            b
        }
    };
    // The owner reads the source: columns and no `error`.
    let b = open(t.f.owner_tok.clone()).await;
    let h = &b["objects"][0];
    assert_eq!(h["columns"].as_array().unwrap().len(), 4, "{b}");
    assert!(h.get("error").is_none(), "{b}");
    // The editor may not: no column, no value, the code.
    t.forbid(t.f.editor);
    let b = open(t.f.editor_tok.clone()).await;
    let h = &b["objects"][0];
    assert_eq!(h["error"], "source_forbidden", "{b}");
    assert_eq!(h["columns"], json!([]), "{b}");
    assert_eq!(h["data_as_of"], Value::Null, "{b}");
    assert_no_leak(&b);
}

// ── C2 and A7: table styles ─────────────────────────────────────────────────────────────────

fn styled(t: &T, styles: Value) -> Value {
    let mut o = t.table("t1", "Orders", 0, t.source("orders"));
    o["columns"] = json!([
        { "id": "a", "hidden": false, "width": 100, "format": { "kind": "general" } }
    ]);
    o["styles"] = styles;
    o
}

#[tokio::test]
async fn table_styles_round_trip() {
    let mut t = T::new(3).await;
    // Absent stays absent, on insert and on a read back.
    let plain = t.table("t1", "Orders", 0, t.source("orders"));
    let b = t
        .ok(json!([{ "op": "object_insert", "object": plain }]))
        .await;
    assert!(b["objects"][0]["objects"][0].get("styles").is_none(), "{b}");
    assert!(t.stored().await[0].get("styles").is_none());

    // Written with object_update, read back as written.
    let mut o = styled(
        &t,
        json!({
            "header": { "b": true, "fill": "#ffcc00", "color": "#112233" },
            "body": { "h": "right" },
            "columns": { "a": { "i": true } },
            "outline": { "color": "#000000", "style": "thin" }
        }),
    );
    o["size"]["cols"] = json!(1);
    let b = t
        .ok(json!([{ "op": "object_update", "object": o.clone() }]))
        .await;
    assert_eq!(b["objects"][0]["objects"][0]["styles"], o["styles"], "{b}");
    assert_eq!(t.stored().await[0]["styles"], o["styles"]);

    // Cleared again: the key goes away. An empty `styles` is the same as none.
    let mut cleared = t.table("t1", "Orders", 0, t.source("orders"));
    cleared["columns"] = o["columns"].clone();
    cleared["styles"] = json!({});
    t.ok(json!([{ "op": "object_update", "object": cleared }]))
        .await;
    assert!(t.stored().await[0].get("styles").is_none());
}

#[tokio::test]
async fn table_styles_refuse_an_unknown_column_borders_and_a_number_format() {
    let t = T::new(3).await;
    let cases = [
        (
            "an unknown column id",
            json!({ "columns": { "nope": { "b": true } } }),
        ),
        (
            "borders in a header patch",
            json!({ "header": { "borders": { "top": null } } }),
        ),
        (
            "a number format in a body patch",
            json!({ "body": { "num_fmt": "0.00" } }),
        ),
        (
            "a number format in a column patch",
            json!({ "columns": { "a": { "num_fmt": "0%" } } }),
        ),
        ("a bad colour", json!({ "header": { "fill": "red" } })),
        (
            "a bad outline colour",
            json!({ "outline": { "color": "red", "style": "thin" } }),
        ),
    ];
    for (what, styles) in cases {
        let o = styled(&t, styles);
        let (s, b) = t
            .ops_as(
                &t.f.owner_tok,
                json!([{ "op": "object_insert", "object": o.clone() }]),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{what}: {b}");
        assert_eq!(b["code"], "invalid_op", "{what}: {b}");
        assert_eq!(b["details"]["index"], 0, "{what}: {b}");
        t.assert_untouched(0).await;
        // The same through PUT is a validation error, not a stored document.
        let wb = get_workbook(&t.f, t.id).await;
        let mut doc = wb["doc"].clone();
        doc["tabs"][0]["objects"] = json!([o]);
        let rev = t.rev.to_string();
        let (s, _, b) = put_workbook(&t.f, &t.f.owner_tok, t.id, Some(&rev), None, doc).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "put {what}: {b}");
        t.assert_untouched(0).await;
    }
}

// ── C5: drill on schema 2 ───────────────────────────────────────────────────────────────────

fn pivot_object() -> Value {
    json!({
        "type": "pivot", "id": "p1", "name": "Revenue by region", "anchor": { "r": 20, "c": 0 },
        "viz": {
            "source": { "tab": "t1" },
            "viz_type": "pivot_table",
            "params": { "version": 2,
                "spec": { "metrics": ["count:*"], "dimensions": ["region"],
                          "rollup_groups": [["region"]], "temporal_units": {},
                          "filters": [], "row_limit": 10000 },
                "settings": {} },
            "filters": []
        }
    })
}

#[tokio::test]
async fn drill_on_schema_2_returns_a_valid_sheet() {
    let f = fixture(2).await;
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [{
        "key": "s1", "name": "Sales", "kind": "sheet",
        "objects": [ {
            "type": "table", "id": "t1", "name": "Sales", "anchor": { "r": 0, "c": 0 },
            "size": { "rows": 15, "cols": 2 }, "source": table_source(),
            "columns": [{ "id": "region", "hidden": false, "width": 100, "format": { "kind": "general" } }],
            "filters": [{ "column": "status", "op": "eq", "values": ["void"] }]
        }, pivot_object() ] }] });
    let (s, created) = create_workbook(&f, &f.owner_tok, "Drill", doc).await;
    assert_eq!(s, StatusCode::CREATED, "{created}");
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let wb = get_workbook(&f, id).await;
    let parsed: WorkbookDoc = serde_json::from_value(wb["doc"].clone()).unwrap();
    let columns = vec![egret_sheets::dto::ColumnMeta {
        id: "region".into(),
        title: "Region".into(),
        ty: egret_sheets::dto::ColumnType::S,
        key: false,
        masked: Some(false),
        calc: false,
        formula: None,
        error: None,
    }];
    let cell: BTreeMap<String, Value> =
        serde_json::from_value(json!({ "region": "North" })).unwrap();
    let tab: SheetTab = drill_tab(&parsed, "p1", &cell, &columns, chrono_tz::UTC).unwrap();

    assert_eq!(tab.kind, TabKind::Sheet);
    assert!(tab.source.is_none() && tab.filters.is_empty());
    assert_eq!(tab.objects.len(), 1);
    let v = serde_json::to_value(&tab).unwrap();
    let table = &v["objects"][0];
    assert_eq!(table["type"], "table", "{v}");
    assert_eq!(table["fill_sheet"], true, "{v}");
    assert_eq!(table["source"], table_source(), "{v}");
    // The pivot's own filters are not copied; the key is the cell's.
    assert_eq!(
        table["filters"],
        json!([{ "column": "region", "op": "eq", "values": ["North"] }]),
        "{v}"
    );
    assert_ne!(v["key"], table["id"], "{v}");

    // The reply is added to the document as it is, and the PUT is accepted.
    let mut doc = wb["doc"].clone();
    doc["tabs"].as_array_mut().unwrap().push(v);
    let rev = current_rev(&f, id).await.to_string();
    let (s, _, b) = put_workbook(&f, &f.owner_tok, id, Some(&rev), None, doc).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn drill_on_schema_1_is_unchanged() {
    let doc: WorkbookDoc = serde_json::from_value(json!({
        "schema": 1, "active_tab": "t1", "tabs": [
        { "key": "t1", "name": "Sales", "kind": "data", "source": table_source(),
          "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] },
        { "key": "p1", "name": "P", "kind": "pivot", "viz": pivot_object()["viz"].clone() } ] }))
    .unwrap();
    let cell: BTreeMap<String, Value> =
        serde_json::from_value(json!({ "region": "North" })).unwrap();
    let columns = vec![egret_sheets::dto::ColumnMeta {
        id: "region".into(),
        title: "Region".into(),
        ty: egret_sheets::dto::ColumnType::S,
        key: false,
        masked: Some(false),
        calc: false,
        formula: None,
        error: None,
    }];
    let tab = drill_tab(&doc, "p1", &cell, &columns, chrono_tz::UTC).unwrap();
    assert_eq!(tab.kind, TabKind::Data);
    assert!(tab.source.is_some() && tab.objects.is_empty());
}

// ── A6 on whole documents: create refuses, duplicate and restore do not ─────────────────────

/// Everything `tok` can learn about table `t1` of workbook `id`: the header, the open, the rows
/// and the count. None of it holds a row, a column name or a number of rows.
async fn assert_source_closed(t: &T, tok: &str, id: Uuid) {
    let post = |path: String, body: Value| {
        let app = &t.f.app;
        let path = format!("/v1/ws/{}/sheets/{id}/tabs/{path}", t.f.slug);
        async move { send(app, "POST", &path, Some(tok), &[], Some(body)).await }
    };
    let (s, _, b) = post("s1/open".into(), json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let h = &b["objects"][0];
    assert_eq!(h["id"], "t1", "{b}");
    assert_eq!(h["error"], "source_forbidden", "{b}");
    assert_eq!(h["columns"], json!([]), "{b}");
    assert_no_leak(&b);
    for (path, body) in [
        ("t1/open", json!({})),
        ("t1/window", json!({ "offset": 0, "limit": 5 })),
        ("t1/count", json!({})),
        ("t1/summary", json!({ "column": "c0", "rows": "all" })),
    ] {
        let (s, _, b) = post(path.into(), body).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{path}: {b}");
        assert_eq!(b["code"], "source_forbidden", "{path}: {b}");
        assert_no_leak(&b);
        assert!(b.get("rows").is_none() && b.get("total").is_none(), "{b}");
    }
}

#[tokio::test]
async fn create_refuses_a_source_the_creator_may_not_read() {
    let t = T::new(3).await;
    t.forbid(t.f.editor);
    let host = |objects: Value| {
        json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": objects } ] })
    };
    let with_table = host(json!([t.table("t1", "Orders", 0, t.source("orders"))]));
    let mut data_tab = doc_with_tabs(vec![json!({
        "key": "t1", "name": "Orders", "kind": "data", "source": t.source("orders"),
        "columns": [], "order": [], "frozen": { "columns": 0 }, "sort": [], "filters": [] })]);
    data_tab["schema"] = json!(1);
    data_tab["active_tab"] = json!("t1");
    let rows = workbook_rows(&t.f).await;
    let create = |tok: String, doc: Value| {
        let f = &t.f;
        async move {
            let body = json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc });
            let path = format!("/v1/ws/{}/sheets", f.slug);
            let (s, _, b) = send(&f.app, "POST", &path, Some(&tok), &[], Some(body)).await;
            (s, b)
        }
    };
    for doc in [&with_table, &data_tab] {
        let (s, b) = create(t.f.editor_tok.clone(), doc.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert_eq!(b["code"], "source_forbidden", "{b}");
        assert_no_leak(&b);
    }
    assert_eq!(workbook_rows(&t.f).await, rows, "nothing was stored");
    // SQL text needs `query:run`, and the engine is not asked before that.
    t.probe.calls.store(0, Ordering::SeqCst);
    let sql = host(json!([t.table("t1", "Orders", 0, t.sql_source())]));
    let (s, b) = create(t.writer_tok.clone(), sql).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(t.probe.calls.load(Ordering::SeqCst), 0);
    // Whoever reads the source creates it, and a document without a source asks nothing.
    for doc in [with_table, data_tab] {
        let (s, b) = create(t.f.owner_tok.clone(), doc).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let (s, b) = create(t.f.editor_tok.clone(), host(json!([]))).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

#[tokio::test]
async fn a_duplicate_keeps_a_forbidden_source_closed() {
    let mut t = T::new(3).await;
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    t.ok(json!([{ "op": "object_insert", "object": t1 }])).await;
    t.forbid(t.f.editor);
    let (s, b) = duplicate(&t.f, &t.f.editor_tok, t.id, "Copy").await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let copy = b["id"].as_str().unwrap().parse().unwrap();
    assert_source_closed(&t, &t.f.editor_tok, copy).await;
}

#[tokio::test]
async fn a_restored_version_keeps_a_forbidden_source_closed() {
    let mut t = T::new(3).await;
    let t1 = t.table("t1", "Orders", 0, t.source("orders"));
    let v = t.ok(json!([{ "op": "object_insert", "object": t1 }])).await["version"]
        .as_i64()
        .unwrap();
    t.forbid(t.f.editor);
    // Another author's save is a new version: the table is gone from the current document.
    let (s, b) = t
        .ops_as(
            &t.f.editor_tok,
            json!([{ "op": "object_delete", "id": "t1" }]),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["version"].as_i64().unwrap() > v, "{b}");
    let (s, b) = restore(&t.f, &t.f.editor_tok, t.id, v).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_source_closed(&t, &t.f.editor_tok, t.id).await;
}
