//! S5 B8: row keys and comment threads on rows of a connected table (spec
//! 2026-12-25-r5-sheets-s5-collaboration-design.md §7.1, §7.2). DB-gated.
//!
//! The rule that matters most: a person whose row filter hides a row learns nothing of its
//! threads. [`RowEngine`] holds a small table and answers each statement with the rows **that
//! person** sees, so a lookup that runs as somebody else shows at once.

mod common;
mod s5_common;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use egret_audit::AuditEvent;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, Param, QueryExecPort};
use serde_json::{json, Value};
use tokio::sync::Notify;
use uuid::Uuid;

use common::{fixture_with, sheet_mutation, Fixture};
use s5_common::*;

const CANARY: &str = "CANARY_7f3a";
const EVIL: &str = "x' OR '1'='1'; DROP TABLE t; --\"";
const EVIL_COL: &str = "we\"ird ? col";

// ── the engine ──────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Stmt {
    who: Uuid,
    sql: String,
    params: Vec<Param>,
}

struct RowEngine {
    columns: Mutex<Vec<(String, String)>>,
    rows: Mutex<Vec<HashMap<String, Value>>>,
    /// The regions a person's row filter lets through; nobody listed sees every row.
    regions: Mutex<HashMap<Uuid, HashSet<String>>>,
    /// These people are refused the table.
    refused: Mutex<HashSet<Uuid>>,
    /// Row lookups fail, with a value in the engine's message.
    broken: Mutex<bool>,
    /// The check that a row key is unique is refused.
    refuse_unique: Mutex<bool>,
    /// The next row lookup tells the first that it came and waits for the second.
    hold: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    snapshot: Mutex<i64>,
    log: Mutex<Vec<Stmt>>,
}

fn row(id: i64, code: &str, region: &str) -> HashMap<String, Value> {
    HashMap::from([
        ("id".into(), json!(id)),
        ("code".into(), json!(code)),
        ("day".into(), json!("2026-01-02")),
        ("uid".into(), json!(Uuid::from_u128(id as u128).to_string())),
        ("region".into(), json!(region)),
        ("price".into(), json!(1.5)),
        (EVIL_COL.into(), json!(format!("w{id}"))),
    ])
}

impl RowEngine {
    fn new() -> Self {
        let columns = [
            ("id", "bigint"),
            ("code", "varchar(300)"),
            ("day", "date"),
            ("uid", "uuid"),
            ("region", "varchar"),
            ("price", "double"),
            (EVIL_COL, "varchar"),
        ];
        Self {
            columns: Mutex::new(
                columns
                    .iter()
                    .map(|(n, t)| (n.to_string(), t.to_string()))
                    .collect(),
            ),
            rows: Mutex::new(vec![
                row(1, CANARY, "east"),
                row(2, "two", "west"),
                row(3, "dup", "east"),
                row(4, "four", "east"),
                row(5, EVIL, "east"),
            ]),
            regions: Mutex::default(),
            refused: Mutex::default(),
            broken: Mutex::new(false),
            refuse_unique: Mutex::new(false),
            hold: Mutex::default(),
            snapshot: Mutex::new(1),
            log: Mutex::default(),
        }
    }

    fn only(&self, who: Uuid, regions: &[&str]) {
        self.regions
            .lock()
            .unwrap()
            .insert(who, regions.iter().map(|r| r.to_string()).collect());
    }

    fn clear(&self) {
        self.log.lock().unwrap().clear();
    }

    fn log(&self) -> Vec<Stmt> {
        self.log.lock().unwrap().clone()
    }

    /// The row lookups that ran, whoever ran them.
    fn lookups(&self) -> Vec<Stmt> {
        self.log()
            .into_iter()
            .filter(|s| s.sql.contains("VALUES") && !s.sql.contains("row_number()"))
            .collect()
    }

    fn seen_by(&self, who: Uuid) -> Vec<HashMap<String, Value>> {
        let regions = self.regions.lock().unwrap();
        self.rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| match regions.get(&who) {
                Some(ok) => ok.contains(r["region"].as_str().unwrap()),
                None => true,
            })
            .cloned()
            .collect()
    }

    fn run(&self, who: Uuid, sql: &str, params: &[Param]) -> Result<TabularResult, Error> {
        self.log.lock().unwrap().push(Stmt {
            who,
            sql: sql.into(),
            params: params.to_vec(),
        });
        if self.refused.lock().unwrap().contains(&who) {
            return Err(Error::Forbidden);
        }
        let answer = |rows: Vec<Vec<Value>>| {
            Ok(TabularResult {
                columns: vec![],
                row_count: rows.len() as u64,
                rows,
                ..Default::default()
            })
        };
        if sql.starts_with("SELECT count(*)") {
            // The validation count of a refresh run.
            return answer(vec![vec![json!(5)]]);
        }
        if sql.contains("HAVING count(*) > 1") {
            if *self.refuse_unique.lock().unwrap() {
                return Err(Error::Forbidden);
            }
            let names = grouped(sql);
            let mut seen = HashSet::new();
            let twice = self
                .seen_by(who)
                .iter()
                .any(|r| !seen.insert(names.iter().map(|n| text(&r[n])).collect::<Vec<_>>()));
            return answer(if twice { vec![vec![json!(1)]] } else { vec![] });
        }
        if !sql.contains("VALUES") {
            return answer(vec![]);
        }
        if *self.broken.lock().unwrap() {
            return Err(Error::Internal(anyhow::anyhow!("cannot cast {CANARY}")));
        }
        let names = key_columns(sql);
        let mut rows = self.seen_by(who);
        let place = sql.contains("row_number()");
        if place && sql.contains("\"id\" DESC") {
            rows.sort_by_key(|r| -r["id"].as_i64().unwrap());
        }
        let tuples = sql
            .matches("(?")
            .count()
            .max(sql.matches(", ?").count() / names.len());
        let tuples = tuples.max(sql.matches("CAST(? AS uuid)").count() / names.len());
        let mut out = Vec::new();
        for i in 0..tuples.min(params.len() / names.len()) {
            let want: Vec<String> = params[i * names.len()..(i + 1) * names.len()]
                .iter()
                .map(param_text)
                .collect();
            let hits: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| names.iter().zip(&want).all(|(n, w)| text(&r[n]) == *w))
                .map(|(at, _)| at)
                .collect();
            if let Some(first) = hits.first() {
                let n = if place { *first } else { hits.len() };
                out.push(vec![json!(i), json!(n)]);
            }
        }
        answer(out)
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn param_text(p: &Param) -> String {
    match p {
        Param::I64(n) => n.to_string(),
        Param::Str(s) | Param::Date(s) => s.clone(),
        other => panic!("a key is bound as {other:?}"),
    }
}

/// The columns named `"…" AS k0`, `"…" AS k1`, … of a lookup.
fn key_columns(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(end) = sql.find(&format!("\" AS k{}", out.len())) {
        let mut start = end;
        let b = sql.as_bytes();
        loop {
            start -= 1;
            if b[start] == b'"' {
                if b[start - 1] == b'"' {
                    start -= 1;
                } else {
                    break;
                }
            }
        }
        out.push(sql[start + 1..end].replace("\"\"", "\""));
    }
    assert!(!out.is_empty(), "no key column in {sql}");
    out
}

fn grouped(sql: &str) -> Vec<String> {
    let list = sql.split("GROUP BY ").nth(1).unwrap();
    let list = list.split(" HAVING").next().unwrap();
    list.split(", ")
        .map(|c| c.trim_matches('"').replace("\"\"", "\""))
        .collect()
}

#[async_trait::async_trait]
impl QueryExecPort for RowEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        who: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.log.lock().unwrap().push(Stmt {
            who: who.0,
            sql: format!("DESCRIBE {sql}"),
            params: vec![],
        });
        if self.refused.lock().unwrap().contains(&who.0) {
            return Err(Error::Forbidden);
        }
        let columns = self.columns.lock().unwrap();
        Ok(columns
            .iter()
            .map(|(n, t)| ColumnMeta {
                name: n.clone(),
                ty: t.clone(),
            })
            .collect())
    }

    async fn current_snapshot_as_service(
        &self,
        _ws: Uuid,
        _db: Uuid,
        _catalog: &str,
        _schema: &str,
        _table: &str,
        _timeout: std::time::Duration,
    ) -> Result<Option<i64>, Error> {
        Ok(Some(*self.snapshot.lock().unwrap()))
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        who: UserId,
        sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.run(who.0, sql, &[])
    }

    async fn execute_as_with_params(
        &self,
        _ws: Uuid,
        _db: Uuid,
        who: UserId,
        sql: &str,
        params: &[Param],
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        let hold = sql
            .contains("VALUES")
            .then(|| self.hold.lock().unwrap().take());
        if let Some((came, go)) = hold.flatten() {
            came.notify_one();
            go.notified().await;
        }
        self.run(who.0, sql, params)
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

// ── helpers ─────────────────────────────────────────────────────────────────────────────────

struct World {
    f: Fixture,
    e: Arc<RowEngine>,
    wb: Uuid,
}

/// A workbook with the connected table `t1`; the viewer's row filter shows only `west`, so row 1
/// (`east`) is hidden from them.
async fn world() -> World {
    let e = Arc::new(RowEngine::new());
    let exec = e.clone();
    let f = fixture_with(move |st| st.exec = exec).await;
    e.only(f.viewer, &["west"]);
    let wb = f.workbook(&[("t1", "orders")]).await;
    World { f, e, wb }
}

fn code(v: &Value) -> &str {
    v["code"].as_str().unwrap_or("")
}

/// The policy as the grants are now.
async fn rebuild(f: &mut Fixture) {
    f.state.pdp = Arc::new(
        egret_auth::pdp::CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
            .await
            .unwrap(),
    );
    f.app = egret_sheets::sheets_app(f.state.clone());
}

impl World {
    /// The mentions of the viewer: (comment ids shown, unread count).
    async fn mentions(&self) -> (Vec<String>, u64) {
        let (s, v) = self
            .f
            .call("GET", "/mentions", &self.f.viewer_tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let ids = v["mentions"].as_array().unwrap().iter();
        let ids = ids.map(|m| m["comment"].as_str().unwrap().to_string());
        (ids.collect(), v["unread_count"].as_u64().unwrap())
    }

    /// A comment of the owner on this row that mentions the viewer.
    async fn mention(&self, key: Value) -> String {
        let body = format!("@[{}]", self.f.viewer);
        let (s, v) = self
            .post_with(&self.f.owner_tok, "", key, &body, &[self.f.viewer])
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        v["comments"][0]["id"].as_str().unwrap().to_string()
    }

    async fn read_all(&self) {
        let body = Some(json!({ "comments": [] }));
        let (s, v) = self
            .f
            .call("POST", "/mentions/read", &self.f.viewer_tok, body)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    }

    async fn put_key(&self, tok: &str, columns: Value) -> (StatusCode, Value) {
        self.f
            .call(
                "PUT",
                &format!("/{}/tables/t1/row-key", self.wb),
                tok,
                Some(json!({ "columns": columns })),
            )
            .await
    }

    async fn keyed(&self, columns: Value) {
        let (s, v) = self.put_key(&self.f.owner_tok, columns.clone()).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["columns"], columns);
    }

    async fn session(&self, tok: &str) -> String {
        let (s, v) = self.f.open(self.wb, "t1", tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["session"].as_str().expect("a pinned session").to_string()
    }

    async fn post_with(
        &self,
        tok: &str,
        session: &str,
        key: Value,
        body: &str,
        mentions: &[Uuid],
    ) -> (StatusCode, Value) {
        let rev = revs(&self.f, self.wb).await.0;
        self.f
            .call(
                "POST",
                &format!("/{}/comments", self.wb),
                tok,
                Some(json!({ "rev": rev, "body": body, "mentions": mentions,
                    "anchor": { "kind": "table_row", "object": "t1", "session": session,
                                "key": key, "column": null } })),
            )
            .await
    }

    async fn post(&self, tok: &str, key: Value, body: &str) -> (StatusCode, Value) {
        let session = self.session(tok).await;
        self.post_with(tok, &session, key, body, &[]).await
    }

    /// A thread of the owner on the row with this key.
    async fn thread(&self, key: Value) -> Value {
        let (s, v) = self.post(&self.f.owner_tok, key, "look at this").await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        v
    }

    async fn rows(&self, tok: &str) -> (StatusCode, Value) {
        let session = self.session(tok).await;
        self.f
            .call(
                "GET",
                &format!("/{}/comments/rows?object=t1&session={session}", self.wb),
                tok,
                None,
            )
            .await
    }

    async fn row_ids(&self, tok: &str) -> Vec<String> {
        let (s, v) = self.rows(tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        ids(&v)
    }

    async fn get(&self, tok: &str, thread: &str) -> (StatusCode, Value) {
        self.f
            .call("GET", &format!("/{}/comments/{thread}", self.wb), tok, None)
            .await
    }

    async fn put_doc(&self, change: impl FnOnce(&mut Value)) {
        let (cur, etag) = get_wb(&self.f, self.wb, &self.f.owner_tok).await;
        let mut doc = cur["doc"].clone();
        change(&mut doc);
        let (s, _, v) = self
            .f
            .call_with(
                "PUT",
                &format!("/{}", self.wb),
                &self.f.owner_tok,
                &[("if-match", &etag)],
                Some(json!({ "name": cur["name"], "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
}

fn ids(page: &Value) -> Vec<String> {
    page["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect()
}

fn id_of(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn details(events: &[AuditEvent]) -> String {
    format!("{events:?}")
}

// ── the rule ────────────────────────────────────────────────────────────────────────────────

/// Every by-id action on `thread`: method, path, body.
fn by_id(wb: Uuid, thread: &str, comment: &str) -> Vec<(&'static str, String, Option<Value>)> {
    let text = json!({ "body": "x", "mentions": [] });
    vec![
        ("GET", format!("/{wb}/comments/{thread}"), None),
        (
            "POST",
            format!("/{wb}/comments/{thread}/replies"),
            Some(text.clone()),
        ),
        (
            "PUT",
            format!("/{wb}/comments/{thread}/replies/{comment}"),
            Some(text),
        ),
        (
            "DELETE",
            format!("/{wb}/comments/{thread}/replies/{comment}"),
            None,
        ),
        (
            "PUT",
            format!("/{wb}/comments/{thread}/resolved"),
            Some(json!({ "resolved": true })),
        ),
    ]
}

#[tokio::test]
async fn hidden_row_threads_do_not_exist_for_the_viewer() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["code"])).await;
    f.drain_audit().await;
    // The owner comments on row 1 and mentions the viewer, whose filter hides it.
    let session = w.session(&f.owner_tok).await;
    let body = format!("see @[{}]", f.viewer);
    let (s, hidden) = w
        .post_with(&f.owner_tok, &session, json!([CANARY]), &body, &[f.viewer])
        .await;
    assert_eq!(s, StatusCode::CREATED, "{hidden}");
    let shown = w.thread(json!(["two"])).await;
    let (hidden_id, shown_id) = (id_of(&hidden), id_of(&shown));
    let comment = hidden["comments"][0]["id"].as_str().unwrap().to_string();

    // The owner has both, with the count.
    let (_, page) = w.rows(&f.owner_tok).await;
    assert_eq!(page["open_count"], 2, "{page}");
    assert_eq!(page["threads"].as_array().unwrap().len(), 2);

    // The viewer: their own row's thread and nothing that tells of another.
    let (s, page) = w.rows(&f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert_eq!(ids(&page), vec![shown_id]);
    assert_eq!(page["open_count"], 1, "{page}");
    assert_eq!(page["next"], Value::Null);
    let (_, list) = f
        .call(
            "GET",
            &format!("/{}/comments?status=all", w.wb),
            &f.viewer_tok,
            None,
        )
        .await;
    assert_eq!(list["threads"], json!([]));
    assert_eq!(list["open_count"], 0);
    let (_, mentions) = f.call("GET", "/mentions", &f.viewer_tok, None).await;
    assert_eq!(mentions["mentions"], json!([]), "{mentions}");
    assert_eq!(mentions["unread_count"], 0, "{mentions}");

    // By id: the same answer, and the same work for the engine, as an id nobody has.
    let unknown = Uuid::new_v4().to_string();
    let real = by_id(w.wb, &hidden_id, &comment);
    let made_up = by_id(w.wb, &unknown, &comment);
    for ((method, path, body), (_, other, _)) in real.into_iter().zip(made_up) {
        w.e.clear();
        let a = f.call(method, &path, &f.viewer_tok, body.clone()).await;
        let work: Vec<_> = shapes(&w.e.log());
        w.e.clear();
        let b = f.call(method, &other, &f.viewer_tok, body).await;
        assert_eq!(a.0, StatusCode::NOT_FOUND, "{method} {path}: {}", a.1);
        assert_eq!(code(&a.1), "comment_gone", "{method} {path}: {}", a.1);
        assert_eq!(a, b, "{method} {path}");
        assert_eq!(work, shapes(&w.e.log()), "{method} {path}: other work");
    }
    // Nothing changed, and the author still reads it.
    let (s, v) = w.get(&f.owner_tok, &hidden_id).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["comments"].as_array().unwrap().len(), 1);
    assert_eq!(v["resolved"], Value::Null);

    let events = f.drain_audit().await;
    let made = sheet_mutation(&events, "sheet.comment_create", w.wb).unwrap();
    assert_eq!(made["kind"], "table_row");
    let said = details(&events);
    for secret in [CANARY, "\"code\"", "two"] {
        assert!(!said.contains(secret), "{secret} in the audit: {said}");
    }
}

/// What the engine was asked, without the snapshot or the key's own value.
fn shapes(log: &[Stmt]) -> Vec<(Uuid, String, usize)> {
    log.iter()
        .map(|s| (s.who, s.sql.clone(), s.params.len()))
        .collect()
}

/// Being the workbook's creator or a manager opens no hidden row.
#[tokio::test]
async fn owner_and_manager_rights_do_not_open_a_hidden_row() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let (s, v) = w.post(&f.editor_tok, json!(["2"]), "mine").await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let th = id_of(&v);
    let comment = v["comments"][0]["id"].as_str().unwrap().to_string();
    w.e.only(f.owner, &["east"]);
    w.e.only(f.admin, &["east"]);
    w.e.only(f.editor, &["east"]);
    // The owner, the admin and, once the filter changed, the author.
    for tok in [&f.owner_tok, &f.admin_tok, &f.editor_tok] {
        for (method, path, body) in by_id(w.wb, &th, &comment) {
            let (s, v) = f.call(method, &path, tok, body).await;
            assert_eq!(
                (s, code(&v)),
                (StatusCode::NOT_FOUND, "comment_gone"),
                "{method}"
            );
        }
        assert!(w.row_ids(tok).await.is_empty());
    }
}

// ── the row key ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_row_key_needs_write_and_one_to_four_key_columns() {
    let w = world().await;
    let f = &w.f;
    let path = format!("/{}/tables/t1/row-key", w.wb);
    let (s, v) = f.call("GET", &path, &f.viewer_tok, None).await;
    assert_eq!((s, &v["columns"]), (StatusCode::OK, &json!([])), "{v}");
    let (s, _) = w.put_key(&f.viewer_tok, json!(["id"])).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    for bad in [
        json!(["nope"]),
        json!(["price"]),
        json!([]),
        json!(["id", "id"]),
        json!(["id", "code", "day", "uid", "region"]),
    ] {
        let (s, v) = w.put_key(&f.editor_tok, bad.clone()).await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{bad}: {v}"
        );
    }
    let (s, v) = w.put_key(&f.editor_tok, json!(["region"])).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::CONFLICT, "row_key_not_unique"),
        "{v}"
    );
    f.drain_audit().await;
    let (s, v) = w.put_key(&f.editor_tok, json!(["id", "day"])).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = f.call("GET", &path, &f.viewer_tok, None).await;
    assert_eq!(v["columns"], json!(["id", "day"]));
    let detail = sheet_mutation(&f.drain_audit().await, "sheet.row_key", w.wb).unwrap();
    assert_eq!(detail["object"], "t1");
    assert_eq!(detail["columns"], 2);
    let other = format!("/{}/tables/nope/row-key", w.wb);
    let (s, _) = f.call("GET", &other, &f.owner_tok, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = f
        .call(
            "PUT",
            &other,
            &f.owner_tok,
            Some(json!({ "columns": ["id"] })),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── creating ────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_new_row_thread_needs_exactly_one_row_the_author_sees() {
    let w = world().await;
    let f = &w.f;
    let (s, v) = w.post(&f.owner_tok, json!(["1"]), "x").await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::CONFLICT, "row_key_missing"),
        "{v}"
    );
    w.keyed(json!(["code"])).await;
    // A second `dup` arrives after the key was chosen.
    w.e.rows.lock().unwrap().push(row(6, "dup", "east"));
    let long = "k".repeat(257);
    for (key, status, want) in [
        (json!(["absent"]), StatusCode::NOT_FOUND, "row_not_found"),
        (json!(["dup"]), StatusCode::CONFLICT, "row_key_not_unique"),
        (json!([null]), StatusCode::BAD_REQUEST, "invalid_input"),
        (json!([long]), StatusCode::BAD_REQUEST, "invalid_input"),
        (json!(["a\u{0}b"]), StatusCode::BAD_REQUEST, "invalid_input"),
        (json!([]), StatusCode::BAD_REQUEST, "invalid_input"),
        (
            json!(["two", "x"]),
            StatusCode::BAD_REQUEST,
            "invalid_input",
        ),
    ] {
        let (s, v) = w.post(&f.owner_tok, key.clone(), "x").await;
        assert_eq!((s, code(&v)), (status, want), "{key}: {v}");
    }
    // 256 characters are a key, just not one of this table.
    let (_, v) = w.post(&f.owner_tok, json!(["ạ".repeat(256)]), "x").await;
    assert_eq!(code(&v), "row_not_found");
    // A hidden row and an absent one answer alike.
    let hidden = w.post(&f.viewer_tok, json!([CANARY]), "x").await;
    let absent = w.post(&f.viewer_tok, json!(["absent"]), "x").await;
    assert_eq!(hidden, absent);
    assert_eq!(code(&hidden.1), "row_not_found");
    let (n,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM sheets.comment_threads WHERE workbook_id = $1")
            .bind(w.wb)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(n, 0, "a refused comment is not stored");
}

#[tokio::test]
async fn a_session_of_somebody_else_or_of_another_table_is_refused() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let theirs = w.session(&f.editor_tok).await;
    let (s, v) = w
        .post_with(&f.owner_tok, &theirs, json!(["1"]), "x", &[])
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::FORBIDDEN, "session_forbidden"),
        "{v}"
    );
    let (s, v) = w
        .post_with(&f.owner_tok, "junk", json!(["1"]), "x", &[])
        .await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_session"),
        "{v}"
    );
    let path = format!("/{}/comments/rows?object=t1&session={theirs}", w.wb);
    let (s, v) = f.call("GET", &path, &f.owner_tok, None).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::FORBIDDEN, "session_forbidden"),
        "{v}"
    );
    // A table that opened without a session (live source) sends an empty one.
    let (s, v) = w.post_with(&f.owner_tok, "", json!(["1"]), "x", &[]).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
}

#[tokio::test]
async fn every_key_type_is_bound_and_no_value_or_name_reaches_the_sql() {
    let w = world().await;
    let f = &w.f;
    let uid = Uuid::from_u128(1).to_string();
    for (columns, key, back) in [
        (json!(["id"]), json!(["+1"]), json!(["1"])),
        (json!(["uid"]), json!([uid.to_uppercase()]), json!([uid])),
        (
            json!(["day", "id"]),
            json!(["2026-01-02", "1"]),
            json!(["2026-01-02", "1"]),
        ),
        (json!(["code"]), json!([EVIL]), json!([EVIL])),
        (json!([EVIL_COL]), json!(["w1"]), json!(["w1"])),
    ] {
        w.keyed(columns.clone()).await;
        w.e.clear();
        let (s, v) = w.post(&f.owner_tok, key.clone(), "x").await;
        assert_eq!(s, StatusCode::CREATED, "{columns} {key}: {v}");
        assert_eq!(v["anchor"]["kind"], "table_row");
        assert_eq!(v["anchor"]["tab"], "t1");
        assert_eq!(
            v["anchor"]["key"],
            json!({ "columns": columns, "values": back })
        );
        let asked = w.e.lookups();
        assert_eq!(asked.len(), 1);
        assert!(!asked[0].sql.contains("DROP"), "{}", asked[0].sql);
        assert!(!asked[0].sql.contains("2026-01-02"), "{}", asked[0].sql);
    }
    for (columns, key) in [
        (json!(["id"]), json!(["1; DROP"])),
        (json!(["uid"]), json!(["nope"])),
        (json!(["day"]), json!(["2026-02-30"])),
    ] {
        // `day` alone is not unique; the key is stored to reach the parser.
        sqlx::query("UPDATE sheets.table_keys SET columns = $2 WHERE workbook_id = $1")
            .bind(w.wb)
            .bind(serde_json::from_value::<Vec<String>>(columns.clone()).unwrap())
            .execute(&f.db.pool)
            .await
            .unwrap();
        let (s, v) = w.post(&f.owner_tok, key.clone(), "x").await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::BAD_REQUEST, "invalid_input"),
            "{v}"
        );
        assert!(!v.to_string().contains("DROP"), "{v}");
    }
}

#[tokio::test]
async fn the_column_of_an_anchor_must_exist() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let rev = revs(f, w.wb).await.0;
    for (column, want) in [
        ("region", StatusCode::CREATED),
        ("nope", StatusCode::BAD_REQUEST),
    ] {
        let (s, v) = f
            .call(
                "POST",
                &format!("/{}/comments", w.wb),
                &f.owner_tok,
                Some(json!({ "rev": rev, "body": "x", "mentions": [],
                    "anchor": { "kind": "table_row", "object": "t1", "session": "",
                                "key": ["1"], "column": column } })),
            )
            .await;
        assert_eq!(s, want, "{v}");
        if want == StatusCode::CREATED {
            assert_eq!(v["anchor"]["column"], "region");
        }
    }
}

// ── failing closed ──────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn an_engine_error_shows_no_thread_and_is_never_no_such_row() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["code"])).await;
    let th = id_of(&w.thread(json!([CANARY])).await);
    *w.e.broken.lock().unwrap() = true;
    assert!(w.row_ids(&f.owner_tok).await.is_empty());
    let (s, v) = w.get(&f.owner_tok, &th).await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
    let (s, v) = w.post(&f.owner_tok, json!([CANARY]), "x").await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert_ne!(code(&v), "row_not_found");
    assert!(!v.to_string().contains(CANARY), "{v}");
    *w.e.broken.lock().unwrap() = false;
    assert_eq!(w.row_ids(&f.owner_tok).await, vec![th]);
}

#[tokio::test]
async fn a_dropped_or_retyped_key_column_and_a_refused_table_show_no_thread() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let th = id_of(&w.thread(json!(["1"])).await);
    let columns = w.e.columns.lock().unwrap().clone();
    w.e.columns.lock().unwrap().remove(0);
    assert!(w.row_ids(&f.owner_tok).await.is_empty(), "dropped");
    assert_eq!(w.get(&f.owner_tok, &th).await.0, StatusCode::NOT_FOUND);
    *w.e.columns.lock().unwrap() = columns.clone();
    w.e.columns.lock().unwrap()[0].1 = "varchar".into();
    assert!(w.row_ids(&f.owner_tok).await.is_empty(), "another type");
    // A wider integer is the same key.
    w.e.columns.lock().unwrap()[0].1 = "integer".into();
    assert_eq!(w.row_ids(&f.owner_tok).await, vec![th.clone()]);
    *w.e.columns.lock().unwrap() = columns;
    w.e.refused.lock().unwrap().insert(f.editor);
    let (s, v) = w.get(&f.editor_tok, &th).await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
    let path = format!("/{}/comments/rows?object=t1&session=", w.wb);
    let (s, v) = f.call("GET", &path, &f.editor_tok, None).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::FORBIDDEN, "source_forbidden"),
        "{v}"
    );
}

// ── the thread stays with its row ───────────────────────────────────────────────────────────

#[tokio::test]
async fn a_thread_stays_with_its_row_when_order_key_and_rows_change() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let th = id_of(&w.thread(json!(["2"])).await);
    w.e.rows.lock().unwrap().reverse();
    assert_eq!(w.row_ids(&f.viewer_tok).await, vec![th.clone()]);
    // Another key affects new threads only.
    w.keyed(json!(["code"])).await;
    let second = id_of(&w.thread(json!(["two"])).await);
    let (_, page) = w.rows(&f.viewer_tok).await;
    assert_eq!(page["threads"].as_array().unwrap().len(), 2, "{page}");
    let of = |id: &str| {
        let ts = page["threads"].as_array().unwrap();
        ts.iter().find(|t| t["id"] == id).unwrap()["anchor"]["key"].clone()
    };
    assert_eq!(of(&th), json!({ "columns": ["id"], "values": ["2"] }));
    assert_eq!(
        of(&second),
        json!({ "columns": ["code"], "values": ["two"] })
    );
    // A second row with the same key: which one was meant is not known, so nobody is told.
    w.e.rows.lock().unwrap().push(row(2, "other", "west"));
    assert_eq!(w.row_ids(&f.viewer_tok).await, vec![second.clone()]);
    assert_eq!(w.get(&f.viewer_tok, &th).await.0, StatusCode::NOT_FOUND);
    w.e.rows.lock().unwrap().pop();
    // The row leaves the source and comes back.
    let all = w.e.rows.lock().unwrap().clone();
    w.e.rows.lock().unwrap().retain(|r| r["id"] != 2);
    assert!(w.row_ids(&f.owner_tok).await.is_empty());
    *w.e.rows.lock().unwrap() = all;
    assert_eq!(w.row_ids(&f.owner_tok).await.len(), 2);
}

#[tokio::test]
async fn threads_follow_their_tables_source_also_after_the_row_key_changed() {
    let w = world().await;
    let f = &w.f;
    w.put_doc(|d| {
        let tabs = d["tabs"].as_array_mut().unwrap();
        tabs.push(sheet_tab("s1", "Sheet 1"));
    })
    .await;
    w.keyed(json!(["id"])).await;
    let th = id_of(&w.thread(json!(["1"])).await);
    w.keyed(json!(["code"])).await;
    let (cur, _) = get_wb(f, w.wb, &f.owner_tok).await;
    let with = cur["doc"].clone();
    // The same id over another table: its row 1 is another row.
    let customers = f.table_source("customers");
    w.put_doc(|d| d["tabs"][0]["source"] = customers).await;
    assert!(w.row_ids(&f.owner_tok).await.is_empty(), "another source");
    assert_eq!(w.get(&f.owner_tok, &th).await.0, StatusCode::NOT_FOUND);
    // Then the table goes, then it comes back as it was.
    w.put_doc(|d| {
        d["tabs"].as_array_mut().unwrap().remove(0);
        d["active_tab"] = json!("s1");
    })
    .await;
    assert_eq!(w.get(&f.owner_tok, &th).await.0, StatusCode::NOT_FOUND);
    let place = || async {
        sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT tab, detached FROM sheets.comment_threads WHERE id = $1::uuid",
        )
        .bind(&th)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
    };
    assert_eq!(place().await, ("t1".into(), Some("tab_deleted".into())));
    w.put_doc(|d| *d = with).await;
    assert_eq!(place().await, ("t1".into(), None));
    assert_eq!(w.row_ids(&f.owner_tok).await, vec![th.clone()]);
    let (s, v) = w.get(&f.owner_tok, &th).await;
    assert_eq!(
        (s, &v["anchor"]["detached"]),
        (StatusCode::OK, &Value::Null)
    );
}

/// The lookup itself compares the source, whatever the thread's place says.
#[tokio::test]
async fn a_key_of_another_source_is_never_looked_up_in_this_table() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let th = id_of(&w.thread(json!(["2"])).await);
    sqlx::query(
        "UPDATE sheets.comment_threads \
            SET row_key = jsonb_set(row_key, '{source}', '\"src:other\"') WHERE id = $1::uuid",
    )
    .bind(&th)
    .execute(&f.db.pool)
    .await
    .unwrap();
    assert!(w.row_ids(&f.owner_tok).await.is_empty());
    let (s, v) = w.get(&f.owner_tok, &th).await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
}

#[tokio::test]
async fn a_row_is_looked_up_at_the_workbooks_refresh_point() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let th = id_of(&w.thread(json!(["2"])).await);
    f.set_manual(w.wb).await;
    *w.e.snapshot.lock().unwrap() = 7;
    let (s, v) = f.run(w.wb, &f.owner_tok).await;
    assert_eq!((s, &v["state"]), (StatusCode::OK, &json!("ok")), "{v}");
    *w.e.snapshot.lock().unwrap() = 9;
    w.e.clear();
    assert_eq!(w.get(&f.viewer_tok, &th).await.0, StatusCode::OK);
    let asked = w.e.lookups();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].who, f.viewer);
    assert!(
        asked[0].sql.contains("FOR VERSION AS OF 7"),
        "{}",
        asked[0].sql
    );
}

// ── lists ───────────────────────────────────────────────────────────────────────────────────

/// `n` threads of the owner on rows `from..from+n`, written straight to the tables.
async fn seed_threads(w: &World, like: &str, from: i64, n: i64, region: &str) {
    {
        let mut rows = w.e.rows.lock().unwrap();
        rows.extend((from..from + n).map(|i| row(i, &format!("c{i}"), region)));
    }
    for i in from..from + n {
        sqlx::query(
            "WITH t AS (INSERT INTO sheets.comment_threads \
                 (id, workbook_id, kind, tab, row_key, created_by) \
               SELECT gen_random_uuid(), workbook_id, kind, tab, \
                      jsonb_set(row_key, '{values}', jsonb_build_array($2::text)), created_by \
                 FROM sheets.comment_threads WHERE id = $1::uuid RETURNING id, created_by) \
             INSERT INTO sheets.comments (id, thread_id, author, body) \
             SELECT gen_random_uuid(), id, created_by, 'x' FROM t",
        )
        .bind(like)
        .bind(i.to_string())
        .execute(&w.f.db.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn two_hundred_threads_are_one_query_and_pages_tell_nothing_of_hidden_ones() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let th = id_of(&w.thread(json!(["2"])).await);
    seed_threads(&w, &th, 1000, 199, "west").await;
    let path = format!("/{}/comments/rows?object=t1&session=", w.wb);
    w.e.clear();
    let (s, page) = f.call("GET", &path, &f.viewer_tok, None).await;
    assert_eq!(s, StatusCode::OK, "{page}");
    assert_eq!(page["threads"].as_array().unwrap().len(), 200);
    assert_eq!(w.e.lookups().len(), 1);
    // 50 more the viewer cannot see: no next page and no other count for them.
    seed_threads(&w, &th, 2000, 50, "east").await;
    let (_, again) = f.call("GET", &path, &f.viewer_tok, None).await;
    assert_eq!(again["next"], Value::Null);
    assert_eq!(again["open_count"], 200);
    assert_eq!(again["threads"], page["threads"]);
    // The owner has 250: two pages, each thread once.
    let (_, one) = f.call("GET", &path, &f.owner_tok, None).await;
    assert_eq!(one["open_count"], 250);
    let next = one["next"].as_str().expect("a next page");
    let (_, two) = f
        .call("GET", &format!("{path}&cursor={next}"), &f.owner_tok, None)
        .await;
    assert_eq!(two["next"], Value::Null);
    let all: HashSet<String> = ids(&one).into_iter().chain(ids(&two)).collect();
    assert_eq!(all.len(), 250);
}

#[tokio::test]
async fn a_sorted_table_gives_the_rows_place_and_a_plain_one_does_not() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    w.thread(json!(["2"])).await;
    let (_, page) = w.rows(&f.owner_tok).await;
    assert_eq!(
        page["threads"][0]["anchor"]["row"],
        Value::Null,
        "engine order"
    );
    w.put_doc(|d| d["tabs"][0]["sort"] = json!([{ "column": "id", "dir": "desc" }]))
        .await;
    let (_, page) = w.rows(&f.owner_tok).await;
    assert_eq!(page["threads"][0]["anchor"]["row"], 3, "5 4 3 2 1: {page}");
    // The viewer's own order: row 2 is the only one they see.
    let (_, page) = w.rows(&f.viewer_tok).await;
    assert_eq!(page["threads"][0]["anchor"]["row"], 0, "{page}");
}

// ── mentions ────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn mentions_and_candidates_of_a_row_are_people_who_see_it() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let path = format!("/{}/mention-candidates", w.wb);
    let people = |v: &Value| -> HashSet<String> {
        v["people"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect()
    };
    let anchor = |id: &str| {
        json!({ "anchor": { "kind": "table_row", "object": "t1", "session": "",
                            "key": [id], "column": null } })
    };
    let (viewer, editor) = (f.viewer.to_string(), f.editor.to_string());
    let (s, v) = f.call("POST", &path, &f.owner_tok, Some(anchor("1"))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        people(&v).contains(&editor) && !people(&v).contains(&viewer),
        "{v}"
    );
    let (_, v) = f.call("POST", &path, &f.owner_tok, Some(anchor("2"))).await;
    assert!(people(&v).contains(&viewer), "{v}");
    // The caller must see the row themselves; a hidden thread is gone.
    let (s, v) = f
        .call("POST", &path, &f.viewer_tok, Some(anchor("1")))
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "row_not_found"));
    let th = id_of(&w.thread(json!(["1"])).await);
    let by_thread = Some(json!({ "thread": th }));
    let (s, v) = f
        .call("POST", &path, &f.viewer_tok, by_thread.clone())
        .await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
    let (_, v) = f.call("POST", &path, &f.owner_tok, by_thread.clone()).await;
    assert!(
        people(&v).contains(&editor) && !people(&v).contains(&viewer),
        "{v}"
    );
    // Somebody whose check fails is left out.
    w.e.refused.lock().unwrap().insert(f.editor);
    let (_, v) = f.call("POST", &path, &f.owner_tok, by_thread).await;
    assert!(!people(&v).contains(&editor), "{v}");
    // Without a row it is the list of the workbook's readers.
    let (_, v) = f
        .call("POST", &path, &f.owner_tok, Some(json!({ "q": "" })))
        .await;
    assert!(
        people(&v).contains(&editor) && people(&v).contains(&viewer),
        "{v}"
    );

    // A mention on a visible row is listed, and goes with the row.
    let body = format!("@[{}]", f.viewer);
    let (s, v) = w
        .post_with(&f.owner_tok, "", json!(["2"]), &body, &[f.viewer])
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (_, m) = f.call("GET", "/mentions", &f.viewer_tok, None).await;
    assert_eq!(
        (&m["unread_count"], m["mentions"].as_array().unwrap().len()),
        (&json!(1), 1)
    );
    w.e.only(f.viewer, &["north"]);
    let (_, m) = f.call("GET", "/mentions", &f.viewer_tok, None).await;
    assert_eq!(
        (&m["unread_count"], &m["mentions"]),
        (&json!(0), &json!([]))
    );
}

/// Each call may ask the engine once per person, so one person gets 30 a minute. Calls that ask
/// no engine are not counted.
#[tokio::test]
async fn suggestions_for_a_row_are_limited_per_person() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let path = format!("/{}/mention-candidates", w.wb);
    let on_row = json!({ "q": "nobody", "anchor": { "kind": "table_row", "object": "t1",
                         "session": "", "key": ["2"], "column": null } });
    let ask = async |tok: &str, body: &Value| f.call("POST", &path, tok, Some(body.clone())).await;
    for i in 0..30 {
        let (s, v) = ask(&f.owner_tok, &on_row).await;
        assert_eq!(s, StatusCode::OK, "call {i}: {v}");
    }
    let th = json!({ "thread": id_of(&w.thread(json!(["2"])).await) });
    w.e.clear();
    for body in [&on_row, &th] {
        let (s, v) = ask(&f.owner_tok, body).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{v}");
    }
    assert!(w.e.log().is_empty(), "refused before the engine is asked");
    let (s, v) = ask(&f.owner_tok, &json!({ "q": "" })).await;
    assert_eq!(s, StatusCode::OK, "no row: {v}");
    let (s, v) = ask(&f.editor_tok, &on_row).await;
    assert_eq!(s, StatusCode::OK, "somebody else: {v}");
}

#[tokio::test]
async fn one_list_of_suggestions_asks_the_engine_about_at_most_forty_people() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let people: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) \
         SELECT 'local', gen_random_uuid() || '@egret.local', 'zzz ' || i \
           FROM generate_series(1, 45) i RETURNING id",
    )
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', p, r.id, 'workspace', w.id FROM unnest($1::uuid[]) p, roles r, workspaces w \
          WHERE r.scope = 'workspace' AND r.name = 'ws_viewer' AND w.slug = $2",
    )
    .bind(&people)
    .bind(&f.slug)
    .execute(&f.db.pool)
    .await
    .unwrap();
    for p in &people {
        w.e.only(*p, &["north"]);
    }
    w.e.clear();
    let body = json!({ "q": "zzz", "anchor": { "kind": "table_row", "object": "t1", "session": "",
                       "key": ["2"], "column": null } });
    let path = format!("/{}/mention-candidates", w.wb);
    let (s, v) = f.call("POST", &path, &f.owner_tok, Some(body)).await;
    assert_eq!((s, &v["people"]), (StatusCode::OK, &json!([])), "{v}");
    let asked: Vec<Uuid> = w.e.lookups().iter().map(|l| l.who).collect();
    let asked: Vec<&Uuid> = asked.iter().filter(|p| people.contains(p)).collect();
    assert_eq!(asked.len(), 40);
}

/// The list asks no engine about a workbook the person can no longer read.
#[tokio::test]
async fn a_mention_in_a_workbook_one_can_no_longer_read_is_not_looked_up() {
    let mut w = world().await;
    w.keyed(json!(["id"])).await;
    let body = format!("@[{}]", w.f.viewer);
    let (s, v) = w
        .post_with(&w.f.owner_tok, "", json!(["2"]), &body, &[w.f.viewer])
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let list = async |w: &World| {
        w.e.clear();
        let (s, v) = w.f.call("GET", "/mentions", &w.f.viewer_tok, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        (v["mentions"].as_array().unwrap().len(), w.e.log().len())
    };
    let before = list(&w).await;
    assert_eq!(before.0, 1);
    assert!(before.1 > 0, "the row is looked up");
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
         SELECT 'user', $1, r.id, 'object', 'sheet', $2, 'deny' FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_viewer'",
    )
    .bind(w.f.viewer)
    .bind(w.wb)
    .execute(&w.f.db.pool)
    .await
    .unwrap();
    rebuild(&mut w.f).await;
    assert_eq!(list(&w).await, (0, 0));
}

/// The row is read before the comment is written; the table may be another one by then.
#[tokio::test]
async fn a_source_changed_while_commenting_takes_no_comment() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let (came, go) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    *w.e.hold.lock().unwrap() = Some((came.clone(), go.clone()));
    let customers = f.table_source("customers");
    let ((s, v), ()) = tokio::join!(
        w.post_with(&f.owner_tok, "", json!(["2"]), "x", &[]),
        async {
            came.notified().await;
            w.put_doc(|d| d["tabs"][0]["source"] = customers).await;
            go.notify_one();
        }
    );
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let threads: i64 = sqlx::query_scalar("SELECT count(*) FROM sheets.comment_threads")
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(threads, 0, "nothing is stored");
}

// ── masks ───────────────────────────────────────────────────────────────────────────────────

/// A real mask rule on `iceberg.sales.orders.code` for everybody but the owner: the engine session
/// runs as the person's username, as with a delegated connection.
async fn mask_code(w: &World) {
    let f = &w.f;
    let pool = &f.db.pool;
    let policy = egret_policy::PolicyStore::new(f.db.clone());
    egret_policy::seed_starrocks(&policy).await.unwrap();
    let service = policy
        .create_service("sr_b8", "starrocks", &json!({}))
        .await
        .unwrap();
    let catalog: Uuid = sqlx::query_scalar(
        "WITH sc AS (INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
             VALUES ('b8', 'us-east-1', 'egret-b8', 'AKIATEST') RETURNING id), \
         wh AS (INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
             SELECT 'b8', w.id, sc.id FROM workspaces w, sc WHERE w.slug = $1 RETURNING id) \
         INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
             SELECT 'iceberg', 'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type', 'egret', 'warehouse_id', wh.id::text)), wh.id \
               FROM wh RETURNING id",
    )
    .bind(&f.slug)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH e AS (INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
             VALUES ('b8', 'starrocks', 'egret', '{\"starrocksConfig\":{\"feImage\":\
                     \"ghcr.io/egret-data/egret-starrocks-fe:4.2.0-egret.2\"}}'::jsonb, $1) \
             RETURNING id) \
         INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
             SELECT e.id, $2 FROM e",
    )
    .bind(service.id)
    .bind(catalog)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE query.databases SET delegated = true WHERE id = $1")
        .bind(f.database)
        .execute(pool)
        .await
        .unwrap();
    for (who, name) in [
        (f.owner, "b8owner"),
        (f.editor, "b8editor"),
        (f.viewer, "b8viewer"),
    ] {
        sqlx::query("UPDATE users SET username = $2 WHERE id = $1")
            .bind(who)
            .bind(name)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type) \
         SELECT 'user', $1, id, 'platform' FROM roles \
          WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(f.admin)
    .execute(pool)
    .await
    .unwrap();
    let pdp = egret_auth::pdp::CedarPdp::build(f.db.clone(), &egret_events::EventBus::new())
        .await
        .unwrap();
    let app = egret_perm_compile::perm_router().with_state(egret_perm_compile::PermState {
        opa_cache: None,
        perm: egret_perm::PermStore::new(pool.clone()),
        policy,
        sessions: f.state.sessions.clone(),
        pdp: Arc::new(pdp),
    });
    let rule = json!({
        "name": "b8-mask-code",
        "kind": { "type": "mask", "mask_type": "MASK_HASH", "value_expr": null },
        "selector": { "type": "path", "catalog_id": catalog,
                      "schema": "sales", "table": "orders", "column": "code" },
        "exempt": { "include": [{ "kind": "user", "ref": "b8owner" }], "exclude": [] }
    });
    let req = axum::http::Request::post("/perm/rules")
        .header("Cookie", format!("egret_session={}", f.admin_tok))
        .header("Content-Type", "application/json")
        .body(axum::body::Body::from(rule.to_string()))
        .unwrap();
    let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn a_key_column_one_sees_masked_shows_no_thread_and_takes_no_comment() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["code"])).await;
    let th = id_of(&w.thread(json!(["two"])).await);
    assert_eq!(w.row_ids(&f.viewer_tok).await, vec![th.clone()], "before");
    mask_code(&w).await;
    // The row itself is one they see, and the engine here would still match it.
    for tok in [&f.viewer_tok, &f.editor_tok] {
        assert!(w.row_ids(tok).await.is_empty());
        let (s, v) = w.get(tok, &th).await;
        assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
        let (s, v) = w.post(tok, json!(["two"]), "x").await;
        assert_eq!(
            (s, code(&v)),
            (StatusCode::NOT_FOUND, "row_not_found"),
            "{v}"
        );
        // Not "several rows" either.
        w.e.rows.lock().unwrap().push(row(9, "two", "west"));
        let (_, v) = w.post(tok, json!(["two"]), "x").await;
        assert_eq!(code(&v), "row_not_found", "{v}");
        w.e.rows.lock().unwrap().pop();
    }
    let (s, v) = w.put_key(&f.editor_tok, json!(["code"])).await;
    assert_eq!(
        (s, code(&v)),
        (StatusCode::BAD_REQUEST, "invalid_input"),
        "{v}"
    );
    assert_eq!(w.row_ids(&f.owner_tok).await, vec![th], "exempt");
}

/// Whether a key column is masked cannot be asked: nobody is shown a thread, nobody writes one and
/// nobody chooses the key. "Could not ask" is not "not masked".
#[tokio::test]
async fn a_failed_mask_lookup_refuses() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["code"])).await;
    let th = id_of(&w.thread(json!(["two"])).await);
    mask_code(&w).await;
    let rename = async |from: &str, to: &str| {
        let sql = format!("ALTER TABLE registry.{from} RENAME TO {to}");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&f.db.pool)
            .await
            .unwrap();
    };
    assert_eq!(w.row_ids(&f.owner_tok).await, vec![th.clone()], "exempt");
    rename("catalogs", "catalogs_away").await;
    for tok in [&f.owner_tok, &f.viewer_tok] {
        assert!(w.row_ids(tok).await.is_empty());
        let (s, v) = w.get(tok, &th).await;
        assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
        let (s, v) = w.post(tok, json!(["two"]), "x").await;
        assert!(s.is_server_error(), "{s} {v}");
        assert!(!v.to_string().contains("catalogs"), "{v}");
    }
    let (s, v) = w.put_key(&f.editor_tok, json!(["code"])).await;
    assert!(s.is_server_error(), "{s} {v}");
    rename("catalogs_away", "catalogs").await;
    assert_eq!(w.row_ids(&f.owner_tok).await, vec![th]);
}

/// "Mark all read" is about the mentions one was shown: a mention on a hidden row is still unread
/// when the row comes back.
#[tokio::test]
async fn marking_all_read_leaves_a_mention_on_a_hidden_row_unread() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let hidden = w.mention(json!(["1"])).await;
    let shown = w.mention(json!(["2"])).await;
    assert_eq!(w.mentions().await, (vec![shown.clone()], 1));
    w.read_all().await;
    assert_eq!(w.mentions().await, (vec![shown.clone()], 0));
    w.e.only(f.viewer, &["west", "east"]);
    assert_eq!(w.mentions().await, (vec![shown.clone(), hidden.clone()], 1));
    w.read_all().await;
    assert_eq!(w.mentions().await, (vec![shown, hidden], 0));
}

/// All row checks of the list share 3 s. A table that has not answered by then is left out: not
/// shown, and not marked read.
#[tokio::test]
async fn a_silent_table_does_not_hold_up_the_mentions_list() {
    let w = world().await;
    w.put_doc(|d| {
        let mut second = d["tabs"][0].clone();
        second["key"] = json!("t2");
        second["name"] = json!("t2");
        d["tabs"].as_array_mut().unwrap().push(second);
    })
    .await;
    w.keyed(json!(["id"])).await;
    let first = w.mention(json!(["2"])).await;
    // The same mention on the other table, whose check starts first: it is the newer one.
    sqlx::query("UPDATE sheets.comment_threads SET tab = 't2'")
        .execute(&w.f.db.pool)
        .await
        .unwrap();
    let other = w.mention(json!(["2"])).await;
    let silent = async |what: &str| {
        // Never released: the first lookup gets no answer.
        let pair = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *w.e.hold.lock().unwrap() = Some(pair.clone());
        let limit = std::time::Duration::from_secs(12);
        let out = tokio::time::timeout(limit, async {
            if what == "list" {
                w.mentions().await
            } else {
                w.read_all().await;
                (vec![], 0)
            }
        });
        out.await
            .unwrap_or_else(|_| panic!("{what} never answered"))
    };
    let (shown, unread) = silent("list").await;
    assert_eq!((shown.len(), unread), (1, 1), "one of the two tables");
    assert_eq!(w.mentions().await.1, 2, "it answers again");
    silent("read").await;
    let (shown, unread) = w.mentions().await;
    assert_eq!(unread, 1, "the one that did not answer stays unread");
    assert_eq!(
        shown.into_iter().collect::<HashSet<_>>(),
        HashSet::from([first, other])
    );
}

/// An engine error shows no mention on a row; it is not "every row is seen".
#[tokio::test]
async fn an_engine_error_leaves_row_mentions_out_of_the_list() {
    let w = world().await;
    w.keyed(json!(["id"])).await;
    let comment = w.mention(json!(["2"])).await;
    *w.e.broken.lock().unwrap() = true;
    assert_eq!(w.mentions().await, (vec![], 0));
    *w.e.broken.lock().unwrap() = false;
    assert_eq!(w.mentions().await, (vec![comment], 1));
}

/// Two authorization profiles serve the catalog and disagree, so Egret cannot say whether the
/// engine masks the key: it counts as masked. A catalog no profile serves is one whose masks
/// Egret does not manage, and row comments work there.
#[tokio::test]
async fn an_undecided_mask_counts_as_masked_and_an_unmanaged_catalog_does_not() {
    let w = world().await;
    let f = &w.f;
    let pool = &f.db.pool;
    w.keyed(json!(["code"])).await;
    let th = id_of(&w.thread(json!(["two"])).await);
    mask_code(&w).await;
    let second = egret_policy::PolicyStore::new(f.db.clone())
        .create_service("sr_b8_two", "starrocks", &json!({}))
        .await
        .unwrap();
    sqlx::query(
        "WITH e AS (INSERT INTO engine_mgmt.engines (name, type, namespace, spec, authz_service_id) \
             SELECT 'b8two', type, namespace, spec, $1 FROM engine_mgmt.engines WHERE name = 'b8' \
             RETURNING id) \
         INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
             SELECT e.id, a.catalog_id FROM e, registry.engine_catalog_attachments a LIMIT 1",
    )
    .bind(second.id)
    .execute(pool)
    .await
    .unwrap();
    assert!(w.row_ids(&f.viewer_tok).await.is_empty(), "undecided");
    let (s, v) = w.get(&f.viewer_tok, &th).await;
    assert_eq!((s, code(&v)), (StatusCode::NOT_FOUND, "comment_gone"));
    let (s, v) = w.put_key(&f.editor_tok, json!(["code"])).await;
    assert_eq!((s, code(&v)), (StatusCode::BAD_REQUEST, "invalid_input"));
    assert_eq!(
        w.row_ids(&f.owner_tok).await,
        vec![th.clone()],
        "both clear"
    );
    sqlx::query("DELETE FROM registry.engine_catalog_attachments")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(w.row_ids(&f.viewer_tok).await, vec![th], "no profile");
}

/// "Could not be looked up" is said, and says nothing of what is there: the answer and the work
/// are the same for a table without comments and for one whose comments are all hidden.
#[tokio::test]
async fn an_engine_error_makes_the_list_unavailable_whether_or_not_there_are_comments() {
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let ask = async |broken: bool| {
        *w.e.broken.lock().unwrap() = broken;
        w.e.clear();
        let path = format!("/{}/comments/rows?object=t1&session=", w.wb);
        let (s, v) = f.call("GET", &path, &f.viewer_tok, None).await;
        *w.e.broken.lock().unwrap() = false;
        assert_eq!(s, StatusCode::OK, "{v}");
        (v, shapes(&w.e.log()))
    };
    let (none, none_broken) = (ask(false).await, ask(true).await);
    assert!(none.0.get("unavailable").is_none(), "{}", none.0);
    assert_eq!(none_broken.0["unavailable"], true, "{}", none_broken.0);
    w.thread(json!(["1"])).await;
    assert_eq!(ask(false).await, none, "only a hidden one");
    assert_eq!(ask(true).await, none_broken, "only a hidden one");
    // One whose key is of another source is not looked up; that shows neither.
    sqlx::query(
        "UPDATE sheets.comment_threads SET row_key = jsonb_set(row_key, '{source}', '\"src:x\"')",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(ask(true).await, none_broken, "of another source");
    w.thread(json!(["2"])).await;
    let shown = ask(false).await.0;
    assert_eq!(shown["threads"].as_array().unwrap().len(), 1);
    assert!(shown.get("unavailable").is_none(), "{shown}");
    assert_eq!(ask(true).await, none_broken, "a visible one");
}

/// A person refused the source itself is not suggested, whatever the engine would show them.
#[tokio::test]
async fn a_person_without_the_dataset_is_not_suggested() {
    let mut w = world().await;
    let role = format!("sheets_only_{}", Uuid::new_v4().simple());
    let dataset: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.datasets \
           (workspace_id, database_id, name, catalog, schema_name, table_name) \
         SELECT id, $2, 'b8 orders', 'iceberg', 'sales', 'orders' FROM workspaces WHERE slug = $1 \
         RETURNING id",
    )
    .bind(&w.f.slug)
    .bind(w.f.database)
    .fetch_one(&w.f.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH r AS (INSERT INTO roles (scope, name, description) VALUES ('workspace', $1, 't') \
                    RETURNING id) \
         INSERT INTO role_permissions (role_id, permission) SELECT id, 'sheet:read' FROM r",
    )
    .bind(&role)
    .execute(&w.f.db.pool)
    .await
    .unwrap();
    let editor = w.f.editor;
    set_ws_role(&w.f, editor, &role).await;
    rebuild(&mut w.f).await;
    let f = &w.f;
    let suggested = async || {
        let body = json!({ "anchor": { "kind": "table_row", "object": "t1", "session": "",
                           "key": ["2"], "column": null } });
        let path = format!("/{}/mention-candidates", w.wb);
        let (s, v) = f.call("POST", &path, &f.owner_tok, Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v.to_string().contains(&editor.to_string())
    };
    w.keyed(json!(["id"])).await;
    assert!(suggested().await, "the plain table asks the engine only");
    let source = json!({ "type": "dataset", "dataset_id": dataset });
    w.put_doc(|d| d["tabs"][0]["source"] = source).await;
    assert!(!suggested().await, "no `dataset:read`");
}

#[tokio::test]
async fn a_refused_uniqueness_check_sets_no_key() {
    let w = world().await;
    let f = &w.f;
    *w.e.refuse_unique.lock().unwrap() = true;
    let (s, v) = w.put_key(&f.owner_tok, json!(["id"])).await;
    assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, "source_forbidden"));
    let path = format!("/{}/tables/t1/row-key", w.wb);
    let (_, v) = f.call("GET", &path, &f.owner_tok, None).await;
    assert_eq!(v["columns"], json!([]), "nothing is stored");
}

/// The mail asks this. A detached thread is on no row, also when its table looks the same.
#[tokio::test]
async fn nobody_is_told_of_a_detached_row_thread() {
    use egret_sheets::collab::mentions::ReadAccess;
    use egret_sheets::collab::row_threads::row_access;
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["id"])).await;
    let th = Uuid::parse_str(&id_of(&w.thread(json!(["2"])).await)).unwrap();
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    let access = async || row_access(&f.state, ws, f.viewer, w.wb, th).await;
    assert!(matches!(access().await, ReadAccess::Yes));
    sqlx::query("UPDATE sheets.comment_threads SET detached = 'tab_deleted' WHERE id = $1")
        .bind(th)
        .execute(&f.db.pool)
        .await
        .unwrap();
    assert!(matches!(access().await, ReadAccess::No));
}

// ── live events, limits ─────────────────────────────────────────────────────────────────────

/// Every reader hears that some comment changed, and nothing else: not the kind, the thread or
/// the row (§7.2 accepts the empty event).
#[tokio::test]
async fn the_live_event_of_a_row_comment_is_empty() {
    use futures_util::StreamExt;
    let w = world().await;
    let f = &w.f;
    w.keyed(json!(["code"])).await;
    let uri = format!(
        "/v1/ws/{}/sheets/{}/stream?client={}",
        f.slug,
        w.wb,
        Uuid::new_v4()
    );
    let req = axum::http::Request::get(uri)
        .header("Cookie", format!("egret_session={}", f.viewer_tok))
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = tower::ServiceExt::oneshot(f.app.clone(), req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body().into_data_stream();
    let mut heard = String::new();
    let mut read_until = async |what: &str| {
        let wait = std::time::Duration::from_secs(10);
        while !heard.contains(what) {
            let part = tokio::time::timeout(wait, body.next()).await.expect(what);
            heard.push_str(&String::from_utf8_lossy(&part.unwrap().unwrap()));
        }
        heard.clone()
    };
    read_until("event: hello").await;
    // The stream may be open before this replica listens.
    while !f.state.hub.listening() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let th = id_of(&w.thread(json!([CANARY])).await);
    let all = read_until("event: comments").await;
    let after = all.split("event: comments").nth(1).unwrap();
    assert!(after.contains("data: {}"), "{all}");
    for secret in [CANARY, th.as_str(), "table_row", "\"code\""] {
        assert!(!all.contains(secret), "{secret}: {all}");
    }
}
