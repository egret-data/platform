//! S3 B4 — doc rules for pivot and chart tabs (spec 2026-12-23-r5-sheets-s3-design.md §5)
//! and `open` on those tabs (§6.2). The doc rules are pure; the open tests are DB-gated on
//! `egret_test` with a fake `QueryExecPort`.

use std::sync::{Arc, Mutex as StdMutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_audit::{AuditEvent, AuditSink};
use egret_auth::pdp::CedarPdp;
use egret_auth::session::SessionService;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_metastore::Db;
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets::doc;
use egret_sheets::session::SessionSigner;
use egret_sheets::{sheets_app, SheetsApiState};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

// ── documents ───────────────────────────────────────────────────────────────

const DB: &str = "00000000-0000-0000-0000-000000000001";

fn data_tab(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "data",
            "source": { "type": "sql", "database_id": DB, "sql": "SELECT 1" } })
}

fn sheet_tab(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "sheet" })
}

fn params() -> Value {
    json!({ "version": 2,
            "spec": { "metrics": ["sum:revenue"], "dimensions": ["region"], "columns": [],
                      "filters": [], "orderby": [], "row_limit": 10000,
                      "rollup_groups": [["region"], []], "temporal_units": {} },
            "settings": { "pivot.rows": ["region"], "pivot.cols": [],
                          "pivot.metrics": ["sum:revenue"] } })
}

fn pivot_tab(key: &str, name: &str, source: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "pivot",
            "viz": { "source": { "tab": source }, "viz_type": "pivot_table", "params": params(),
                     "filters": [{ "column": "status", "op": "eq", "values": ["paid"] }] } })
}

fn chart_tab(key: &str, name: &str, source: Value, viz_type: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "chart",
            "viz": { "source": source, "viz_type": viz_type, "params": params(), "filters": [] } })
}

fn range(tab: &str, r1: u32, c1: u32) -> Value {
    json!({ "range": { "tab": tab, "range": { "r0": 0, "c0": 0, "r1": r1, "c1": c1 } } })
}

fn wb(tabs: Vec<Value>) -> Value {
    json!({ "schema": 1, "active_tab": tabs[0]["key"], "tabs": tabs })
}

/// The S3 sample workbook: Sales (data), Plan (sheet), a pivot on Sales, a chart on the pivot,
/// a chart on Sales and a chart on a range of Plan.
fn full() -> Vec<Value> {
    vec![
        data_tab("t1", "Sales"),
        sheet_tab("t2", "Plan"),
        pivot_tab("t3", "Revenue by region", "t1"),
        chart_tab("t4", "Revenue chart", json!({ "pivot": "t3" }), "bar"),
        chart_tab("t5", "Orders line", json!({ "tab": "t1" }), "line"),
        chart_tab("t6", "Plan chart", range("t2", 12, 3), "pie"),
    ]
}

#[track_caller]
fn refused(tabs: Vec<Value>, field: &str) -> String {
    let err = doc::parse(wb(tabs)).expect_err("refused");
    assert_eq!(err.code(), "invalid_input");
    assert_eq!(err.field, field, "{}", err.message);
    err.message
}

#[test]
fn pivot_chart_and_range_tabs_are_accepted() {
    let parsed = doc::parse(wb(full())).expect("valid S3 doc");
    assert_eq!(parsed.tabs.len(), 6);
}

#[test]
fn a_viz_on_a_data_or_sheet_tab_is_refused_at_tabs_viz() {
    let mut t = data_tab("t1", "Sales");
    t["viz"] = json!({ "source": { "tab": "t1" }, "viz_type": "bar", "params": params() });
    refused(vec![t], "tabs[0].viz");
    let mut s = sheet_tab("t2", "Plan");
    s["viz"] = json!({ "source": { "tab": "t1" }, "viz_type": "bar", "params": params() });
    refused(vec![data_tab("t1", "Sales"), s], "tabs[1].viz");
}

#[test]
fn a_pivot_or_chart_without_viz_is_refused() {
    let p = json!({ "key": "t3", "name": "P", "kind": "pivot" });
    refused(vec![data_tab("t1", "Sales"), p], "tabs[1].viz");
    let c = json!({ "key": "t4", "name": "C", "kind": "chart" });
    refused(vec![data_tab("t1", "Sales"), c], "tabs[1].viz");
}

#[test]
fn data_fields_on_a_pivot_tab_are_refused() {
    let base = || pivot_tab("t3", "P", "t1");
    let cases: Vec<(&str, Value)> = vec![
        (
            "source",
            json!({ "type": "sql", "database_id": DB, "sql": "SELECT 1" }),
        ),
        (
            "calculated",
            json!([{ "id": "c_x", "name": "X", "formula": "=1" }]),
        ),
        ("content", json!("sha256:00")),
        (
            "columns",
            json!([{ "id": "a", "label": null, "hidden": false, "width": 80,
                                 "format": { "kind": "general" } }]),
        ),
        ("order", json!(["a"])),
        ("sort", json!([{ "column": "a", "dir": "asc" }])),
        ("filters", json!([{ "column": "a", "op": "is_null" }])),
    ];
    for (field, value) in cases {
        let mut p = base();
        p[field] = value;
        refused(
            vec![data_tab("t1", "Sales"), p],
            &format!("tabs[1].{field}"),
        );
    }
}

#[test]
fn a_pivot_on_a_sheet_tab_a_pivot_or_a_range_is_refused() {
    refused(
        vec![
            data_tab("t1", "Sales"),
            sheet_tab("t2", "Plan"),
            pivot_tab("t3", "P", "t2"),
        ],
        "tabs[2].viz.source",
    );
    // A pivot over another pivot.
    refused(
        vec![
            data_tab("t1", "Sales"),
            pivot_tab("t3", "P", "t1"),
            pivot_tab("t7", "PP", "t3"),
        ],
        "tabs[2].viz.source",
    );
    // A pivot over itself.
    refused(
        vec![data_tab("t1", "Sales"), pivot_tab("t3", "P", "t3")],
        "tabs[1].viz.source",
    );
    let mut p = pivot_tab("t3", "P", "t1");
    p["viz"]["source"] = range("t2", 1, 1);
    refused(
        vec![data_tab("t1", "Sales"), sheet_tab("t2", "Plan"), p],
        "tabs[2].viz.source",
    );
    let mut p = pivot_tab("t3", "P", "t1");
    p["viz"]["source"] = json!({ "pivot": "t9" });
    refused(
        vec![data_tab("t1", "Sales"), pivot_tab("t9", "Q", "t1"), p],
        "tabs[2].viz.source",
    );
}

#[test]
fn a_pivot_viz_type_must_be_pivot_table() {
    let mut p = pivot_tab("t3", "P", "t1");
    p["viz"]["viz_type"] = json!("bar");
    refused(vec![data_tab("t1", "Sales"), p], "tabs[1].viz.viz_type");
}

#[test]
fn chart_viz_types_are_the_spec_list() {
    for ok in [
        "bar",
        "row",
        "line",
        "area",
        "scatter",
        "combo",
        "pie",
        "scalar",
        "smartscalar",
        "progress",
        "gauge",
        "funnel",
        "waterfall",
        "boxplot",
        "sankey",
    ] {
        doc::parse(wb(vec![
            data_tab("t1", "Sales"),
            chart_tab("t4", "C", json!({ "tab": "t1" }), ok),
        ]))
        .unwrap_or_else(|e| panic!("{ok}: {e:?}"));
    }
    for bad in ["map", "table", "pivot_table", "object", "Bar", ""] {
        refused(
            vec![
                data_tab("t1", "Sales"),
                chart_tab("t4", "C", json!({ "tab": "t1" }), bad),
            ],
            "tabs[1].viz.viz_type",
        );
    }
}

#[test]
fn a_chart_source_must_be_the_right_tab_kind() {
    // `tab` names a sheet tab.
    refused(
        vec![
            data_tab("t1", "Sales"),
            sheet_tab("t2", "Plan"),
            chart_tab("t4", "C", json!({ "tab": "t2" }), "bar"),
        ],
        "tabs[2].viz.source",
    );
    // `pivot` names a data tab.
    refused(
        vec![
            data_tab("t1", "Sales"),
            chart_tab("t4", "C", json!({ "pivot": "t1" }), "bar"),
        ],
        "tabs[1].viz.source",
    );
    // A chart on a chart.
    refused(
        vec![
            data_tab("t1", "Sales"),
            chart_tab("t5", "C1", json!({ "tab": "t1" }), "bar"),
            chart_tab("t4", "C2", json!({ "pivot": "t5" }), "bar"),
        ],
        "tabs[2].viz.source",
    );
    refused(
        vec![
            data_tab("t1", "Sales"),
            chart_tab("t5", "C1", json!({ "tab": "t1" }), "bar"),
            chart_tab("t4", "C2", json!({ "tab": "t5" }), "bar"),
        ],
        "tabs[2].viz.source",
    );
    // A range on a data tab.
    refused(
        vec![
            data_tab("t1", "Sales"),
            chart_tab("t4", "C", range("t1", 1, 1), "bar"),
        ],
        "tabs[1].viz.source",
    );
}

#[test]
fn a_chart_on_a_pivot_may_name_a_dimension_the_pivot_lacks_but_not_its_own_filters() {
    // Review Focus 5: checked at run time (`viz_field_missing`), not at save.
    let mut tabs = full();
    tabs[3]["viz"]["params"]["spec"]["dimensions"] = json!(["country"]);
    doc::parse(wb(tabs)).expect("accepted at save");
    let mut tabs = full();
    tabs[3]["viz"]["filters"] = json!([{ "column": "status", "op": "eq", "values": ["x"] }]);
    refused(tabs, "tabs[3].viz.filters");
}

#[test]
fn a_range_over_ten_thousand_cells_is_refused() {
    // 100 × 100 = 10,000: at the limit.
    let ok = vec![
        sheet_tab("t2", "Plan"),
        chart_tab("t6", "C", range("t2", 99, 99), "bar"),
    ];
    doc::parse(wb(ok)).expect("10,000 cells");
    refused(
        vec![
            sheet_tab("t2", "Plan"),
            chart_tab("t6", "C", range("t2", 100, 99), "bar"),
        ],
        "tabs[1].viz.source.range",
    );
    // Huge coordinates do not overflow.
    refused(
        vec![
            sheet_tab("t2", "Plan"),
            chart_tab("t6", "C", range("t2", u32::MAX, u32::MAX), "bar"),
        ],
        "tabs[1].viz.source.range",
    );
    // An inverted range.
    let mut c = chart_tab("t6", "C", range("t2", 1, 1), "bar");
    c["viz"]["source"]["range"]["range"]["r0"] = json!(5);
    refused(vec![sheet_tab("t2", "Plan"), c], "tabs[1].viz.source.range");
}

/// An edit of one tab's `viz.params`.
type ParamsEdit = Box<dyn Fn(&mut Value)>;

#[test]
fn params_must_be_version_two_with_empty_spec_filters_and_settings() {
    let cases: Vec<(&str, ParamsEdit)> = vec![
        (
            "tabs[2].viz.params.version",
            Box::new(|p| p["version"] = json!(1)),
        ),
        (
            "tabs[2].viz.params.version",
            Box::new(|p| {
                p.as_object_mut().unwrap().remove("version");
            }),
        ),
        (
            "tabs[2].viz.params.spec.filters",
            Box::new(|p| {
                p["spec"]["filters"] = json!([{ "column": "region", "op": "==", "value": "x" }])
            }),
        ),
        (
            "tabs[2].viz.params.spec",
            Box::new(|p| {
                p.as_object_mut().unwrap().remove("spec");
            }),
        ),
        (
            "tabs[2].viz.params.spec",
            Box::new(|p| p["spec"]["metrics"] = json!("sum:revenue")),
        ),
        (
            "tabs[2].viz.params.settings",
            Box::new(|p| p["settings"] = json!([])),
        ),
        ("tabs[2].viz.params", Box::new(|p| *p = json!([]))),
        // Explore's own `chartparams::validate` rules, not a private copy.
        (
            "tabs[2].viz.params.spec",
            Box::new(|p| p["spec"]["row_limit"] = json!(0)),
        ),
        (
            "tabs[2].viz.params.spec",
            Box::new(|p| p["spec"]["orderby"] = json!("region")),
        ),
    ];
    for (field, edit) in cases {
        let mut tabs = full();
        edit(&mut tabs[2]["viz"]["params"]);
        refused(tabs, field);
    }
}

/// QA B4 S4: `chartparams::validate` refuses an unknown key, at the top of `params` and in `spec`.
#[test]
fn unknown_params_and_spec_keys_are_refused() {
    let mut tabs = full();
    tabs[2]["viz"]["params"]["colour"] = json!("red");
    let msg = refused(tabs, "tabs[2].viz.params");
    assert!(msg.contains("colour"), "{msg}");
    let mut tabs = full();
    tabs[2]["viz"]["params"]["spec"]["colour"] = json!("red");
    let msg = refused(tabs, "tabs[2].viz.params.spec");
    assert!(msg.contains("colour"), "{msg}");
    // Every `QuerySpec` field is known, `boxplot` included.
    let mut tabs = full();
    tabs[2]["viz"]["params"]["spec"]["boxplot"] =
        json!({ "category": "region", "value": "revenue" });
    doc::parse(wb(tabs)).expect("boxplot is a spec field");
}

#[test]
fn params_over_64_kib_are_refused() {
    let mut tabs = full();
    tabs[2]["viz"]["params"]["settings"]["note"] = json!("x".repeat(64 * 1024));
    let msg = refused(tabs, "tabs[2].viz.params");
    assert!(msg.contains("64"), "{msg}");
    // Just under: accepted.
    let mut tabs = full();
    let base = serde_json::to_vec(&tabs[2]["viz"]["params"]).unwrap().len();
    // `,"note":""` adds 10 bytes around the string.
    tabs[2]["viz"]["params"]["settings"]["note"] = json!("x".repeat(64 * 1024 - base - 10));
    assert_eq!(
        serde_json::to_vec(&tabs[2]["viz"]["params"]).unwrap().len(),
        64 * 1024
    );
    doc::parse(wb(tabs)).expect("exactly 64 KiB");
}

#[test]
fn deleting_a_tab_a_pivot_or_chart_uses_is_refused_naming_the_dependent() {
    // The client dropped Sales but kept the pivot over it.
    let mut tabs = full();
    tabs.remove(0);
    tabs.remove(3); // and the line chart on Sales
    let msg = refused(tabs, "tabs");
    assert_eq!(msg, "Revenue by region uses this tab");
    // Dropping the pivot while a chart reads it.
    let mut tabs = full();
    tabs.remove(2);
    let msg = refused(tabs, "tabs");
    assert_eq!(msg, "Revenue chart uses this tab");
    // Dropping the sheet tab a range chart reads.
    let mut tabs = full();
    tabs.remove(1);
    let msg = refused(tabs, "tabs");
    assert_eq!(msg, "Plan chart uses this tab");
    // Dropping the dependents with it is fine (one doc change, §9).
    let tabs = vec![data_tab("t1", "Sales"), sheet_tab("t2", "Plan")];
    doc::parse(wb(tabs)).expect("no dependents left");
}

#[test]
fn twenty_one_tabs_of_any_kind_hit_the_max_tabs_error() {
    let mut tabs = vec![data_tab("t1", "Sales")];
    for i in 0..20 {
        tabs.push(pivot_tab(&format!("p{i}"), &format!("P{i}"), "t1"));
    }
    let msg = refused(tabs, "tabs");
    assert!(msg.contains("at most 20 tabs"), "{msg}");
}

#[test]
fn renaming_the_source_tab_keeps_the_pivot_valid() {
    let mut tabs = full();
    tabs[0]["name"] = json!("Sales 2026");
    tabs[1]["name"] = json!("Plan v2");
    doc::parse(wb(tabs)).expect("keys are stable");
}

#[test]
fn an_unknown_field_in_viz_or_a_range_is_refused_naming_it() {
    let mut tabs = full();
    tabs[2]["viz"]["colour"] = json!("red");
    refused(tabs, "tabs[2].viz.colour");
    let mut tabs = full();
    tabs[5]["viz"]["source"]["range"]["sheet"] = json!("t2");
    refused(tabs, "tabs[5].viz.source.range.sheet");
    let mut tabs = full();
    tabs[5]["viz"]["source"]["range"]["range"]["r2"] = json!(3);
    refused(tabs, "tabs[5].viz.source.range.range.r2");
}

#[test]
fn an_unknown_op_in_viz_filters_names_its_path() {
    let mut tabs = full();
    tabs[2]["viz"]["filters"][0]["op"] = json!("regex");
    refused(tabs, "tabs[2].viz.filters[0].op");
}

/// The B1 S2 sample: S2 documents still parse and re-serialise byte-identical under B4.
const S2_DOC: &str = r#"{"schema":1,"tabs":[{"key":"t1","name":"Orders","kind":"data","source":{"type":"table","database_id":"00000000-0000-0000-0000-000000000001","catalog":"iceberg","schema":"sales","table":"orders"},"calculated":[{"id":"c_net","name":"Net","formula":"=[revenue]-[cost]"}],"columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]},{"key":"t2","name":"Plan","kind":"sheet","columns":[],"order":[],"frozen":{"columns":0},"sort":[],"filters":[]}],"active_tab":"t1"}"#;
const S1_DOC: &str = r#"{"schema":1,"tabs":[{"key":"t1","name":"Orders","kind":"data","source":{"type":"table","database_id":"00000000-0000-0000-0000-000000000001","catalog":"iceberg","schema":"sales","table":"orders"},"columns":[{"id":"amount","label":"Amount","hidden":false,"width":120,"format":{"kind":"general"}}],"order":["amount"],"frozen":{"columns":1},"sort":[{"column":"amount","dir":"desc"}],"filters":[{"column":"amount","op":"gt","values":["0"]}]}],"active_tab":"t1"}"#;

#[test]
fn s1_and_s2_docs_still_parse_byte_identical() {
    for raw in [S1_DOC, S2_DOC] {
        let parsed = doc::parse(serde_json::from_str(raw).unwrap())
            .unwrap_or_else(|e| panic!("{e:?}: {raw}"));
        assert_eq!(serde_json::to_string(&parsed).unwrap(), raw);
    }
}

// ── open on a pivot or chart tab (§6.2) ─────────────────────────────────────

const SECRET: &[u8] = b"s3-b4-test-secret";

struct FakeEngine {
    log: StdMutex<Vec<(Uuid, String)>>,
}

#[async_trait::async_trait]
impl QueryExecPort for FakeEngine {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        principal: UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        self.log
            .lock()
            .unwrap()
            .push((principal.0, format!("DESCRIBE {sql}")));
        Ok(vec![
            ColumnMeta {
                name: "region".into(),
                ty: "varchar".into(),
            },
            ColumnMeta {
                name: "revenue".into(),
                ty: "decimal(12, 2)".into(),
            },
        ])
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
        Ok(Some(42))
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        principal: UserId,
        sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        self.log
            .lock()
            .unwrap()
            .push((principal.0, sql.to_string()));
        if sql.contains("$history") {
            return Err(Error::Forbidden);
        }
        Ok(TabularResult::default())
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

struct Fixture {
    app: Router,
    slug: String,
    database: Uuid,
    owner: Uuid,
    owner_tok: String,
    signer: SessionSigner,
    audit_rx: Arc<Mutex<tokio::sync::mpsc::Receiver<AuditEvent>>>,
}

async fn fixture() -> Fixture {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let owner: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("u_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let slug = format!("ws-{}", Uuid::new_v4().simple());
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'Sheets S3', $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(owner)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $2, r.id, 'workspace', $1 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'ws_editor' ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(owner)
    .execute(&db.pool)
    .await
    .unwrap();
    let database: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port) \
         VALUES ($1, $2, 'trino', 'localhost', 8080) RETURNING id",
    )
    .bind(ws)
    .bind(format!("db_{}", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let pdp: Arc<dyn egret_core::authz::Pdp> = Arc::new(
        CedarPdp::build(db.clone(), &egret_events::EventBus::new())
            .await
            .unwrap(),
    );
    let sessions = SessionService::new(
        db.clone(),
        chrono::Duration::hours(24),
        chrono::Duration::minutes(60),
    );
    let (sink, rx) = AuditSink::new(1024);
    let signer = SessionSigner::new(SECRET);
    let st = SheetsApiState {
        db: db.clone(),
        sessions: sessions.clone(),
        workspaces: egret_workspace::workspaces::WorkspaceRepo::new(db.clone()),
        authz: egret_workspace::rbac::Authorizer::new(db.clone()),
        pdp,
        audit: sink,
        exec: Arc::new(FakeEngine {
            log: StdMutex::new(Vec::new()),
        }),
        signer: signer.clone(),
        windows: Default::default(),
        sheets: Default::default(),
        hub: Default::default(),
    };
    let owner_tok = sessions
        .create(UserId(owner), "test", "127.0.0.1")
        .await
        .unwrap()
        .token;
    Fixture {
        app: sheets_app(st),
        slug,
        database,
        owner,
        owner_tok,
        signer,
        audit_rx: Arc::new(Mutex::new(rx)),
    }
}

impl Fixture {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{}/sheets{path}", self.slug))
            .header("Cookie", format!("egret_session={}", self.owner_tok));
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    /// The `full()` workbook with Sales reading an Iceberg table of this fixture's database.
    async fn workbook(&self) -> (Uuid, i64) {
        let mut tabs = full();
        tabs[0]["source"] = json!({ "type": "table", "database_id": self.database,
            "catalog": "iceberg", "schema": "sales", "table": "orders" });
        let (s, v) = self
            .call(
                "POST",
                "",
                Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": wb(tabs) })),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        (
            Uuid::parse_str(v["id"].as_str().unwrap()).unwrap(),
            v["version"].as_i64().unwrap(),
        )
    }

    async fn open(&self, wb: Uuid, tab: &str) -> (StatusCode, Value) {
        self.call("POST", &format!("/{wb}/tabs/{tab}/open"), None)
            .await
    }

    async fn opens_audited(&self, wb: Uuid) -> Vec<Value> {
        let mut rx = self.audit_rx.lock().await;
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            if let AuditEvent::Mutation {
                action,
                resource_id,
                detail,
                ..
            } = e
            {
                if action == "sheet.open" && resource_id == Some(wb.to_string()) {
                    out.push(detail);
                }
            }
        }
        out
    }
}

#[tokio::test]
async fn open_on_a_pivot_returns_the_source_tabs_session_and_columns() {
    let f = fixture().await;
    let (wb, ver) = f.workbook().await;
    f.opens_audited(wb).await;
    let (s, data) = f.open(wb, "t1").await;
    assert_eq!(s, StatusCode::OK, "{data}");
    let (s, v) = f.open(wb, "t3").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], json!("pivot"));
    assert_eq!(v["viz_source"], json!({ "tab": "t1" }));
    assert_eq!(v["columns"], data["columns"], "the source tab's columns");
    assert_eq!(v["pinned"], json!(true));
    assert!(v.get("sheet").is_none());
    // The session names the source data tab, so its window and viz run validate against t1.
    let session = v["session"].as_str().expect("session");
    let claims = f
        .signer
        .validate(session, wb, "t1", f.owner, chrono::Utc::now())
        .expect("a t1 session");
    assert_eq!(claims.ver, ver);
    assert!(f
        .signer
        .validate(session, wb, "t3", f.owner, chrono::Utc::now())
        .is_err());
    // Audited as an open of the pivot tab.
    let opens = f.opens_audited(wb).await;
    assert_eq!(opens.last().unwrap()["tab"], json!("t3"), "{opens:?}");
}

#[tokio::test]
async fn open_on_a_chart_over_a_pivot_reads_the_pivots_source() {
    let f = fixture().await;
    let (wb, _) = f.workbook().await;
    for (tab, src) in [
        ("t4", json!({ "pivot": "t3" })),
        ("t5", json!({ "tab": "t1" })),
    ] {
        let (s, v) = f.open(wb, tab).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["kind"], json!("chart"));
        assert_eq!(v["viz_source"], src);
        assert_eq!(v["columns"].as_array().unwrap().len(), 2, "{v}");
        let session = v["session"].as_str().expect("session");
        f.signer
            .validate(session, wb, "t1", f.owner, chrono::Utc::now())
            .expect("a session on the data tab");
    }
}

#[tokio::test]
async fn open_on_a_range_chart_returns_the_sheet_session_and_no_columns() {
    let f = fixture().await;
    let (wb, _) = f.workbook().await;
    let (s, v) = f.open(wb, "t6").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], json!("chart"));
    assert_eq!(v["columns"], json!([]));
    let mut src = range("t2", 12, 3);
    src["range"]["headers"] = json!(true);
    assert_eq!(v["viz_source"], src);
    assert!(
        v.get("sheet").is_none(),
        "the grid stays with the sheet tab"
    );
    let session = v["session"].as_str().expect("session");
    f.signer
        .validate(session, wb, "t2", f.owner, chrono::Utc::now())
        .expect("the S2 sheet session of t2");
}
