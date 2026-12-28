//! Co-editing T1a — the setting `sheets.coedit`, `EditState.mode` and the table of the log
//! (plan 2026-12-28-r5-sheets-coedit-plan.md, "T1a").

mod common;
mod s5_common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{fixture_with, Fixture};
use egret_sheets::coedit;
use egret_sheets::collab::hub::{LiveHub, StreamTimes};
use egret_sheets::settings::{self, SheetsSettings};
use egret_sheets::{CoeditSetting, EditMode, EditState, SheetsSettingsResponse};
use futures_util::StreamExt;
use s5_common::*;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

async fn server(ready: bool, doc_schema: u32) -> Fixture {
    fixture_with(|st| {
        st.sheets.coedit_ready = ready;
        st.sheets.doc_schema = doc_schema;
    })
    .await
}

async fn put(f: &Fixture, body: Value) -> (StatusCode, Value) {
    f.call("PUT", "/settings", &f.admin_tok, Some(body)).await
}

/// Stores the setting without asking the server.
async fn store(f: &Fixture, value: &str) {
    sqlx::query(
        "UPDATE workspaces SET settings = jsonb_set(settings, '{sheets}', \
         jsonb_build_object('coedit', $2::text), true) WHERE slug = $1",
    )
    .bind(&f.slug)
    .bind(value)
    .execute(&f.db.pool)
    .await
    .unwrap();
}

async fn stored(f: &Fixture) -> Option<Value> {
    sqlx::query_scalar("SELECT settings -> 'sheets' FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

// ── the setting ─────────────────────────────────────────────────────────────

#[test]
fn this_build_cannot_co_edit_and_the_default_is_off() {
    let built = egret_sheets::sheet::SheetService::with_cache_bytes(1);
    assert!(!built.coedit_ready);
    assert_eq!(coedit::MAX_EDITORS, 20);
    assert_eq!(SheetsSettings::default().coedit, CoeditSetting::Off);
    let read = |v: Value| SheetsSettings::from_stored(Some(&v)).coedit;
    assert_eq!(read(json!({ "coedit": "on" })), CoeditSetting::On);
    assert_eq!(read(json!({ "coedit": "off" })), CoeditSetting::Off);
    assert_eq!(read(json!({ "coedit": "yes" })), CoeditSetting::Off);
    assert_eq!(read(json!({ "coedit": true })), CoeditSetting::Off);
}

#[tokio::test]
async fn on_is_refused_until_the_server_can_do_it() {
    let unknown = "coedit must be one of off, on";
    for (ready, schema, value, why) in [
        (false, 2, json!("on"), "\"on\" is not available yet"),
        (
            false,
            1,
            json!("on"),
            "Editing together needs document schema 2 (sheets.doc_schema)",
        ),
        (
            true,
            1,
            json!("on"),
            "Editing together needs document schema 2 (sheets.doc_schema)",
        ),
        (true, 2, json!("yes"), unknown),
        (false, 2, json!("yes"), unknown),
        (true, 2, json!(true), unknown),
        (true, 2, Value::Null, unknown),
    ] {
        let f = server(ready, schema).await;
        let (s, v) = put(&f, json!({ "max_tabs": 5, "coedit": value })).await;
        let case = format!("ready {ready}, schema {schema}, {value}: {v}");
        assert_eq!(s, StatusCode::BAD_REQUEST, "{case}");
        assert_eq!(v["code"], "invalid_input", "{case}");
        assert_eq!(v["details"]["field"], "coedit", "{case}");
        assert_eq!(v["error"], format!("invalid input: {why}"), "{case}");
        assert_eq!(stored(&f).await, None, "nothing is stored: {case}");
        let (s, _) = put(&f, json!({ "coedit": "off" })).await;
        assert_eq!(s, StatusCode::OK, "off is always taken");
    }
}

#[tokio::test]
async fn only_an_admin_turns_it_on_and_it_is_audited() {
    let f = server(true, 2).await;
    let on = json!({ "coedit": "on" });
    let (s, _) = f
        .call("PUT", "/settings", &f.owner_tok, Some(on.clone()))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    f.drain_audit().await;
    let (s, v) = put(&f, on.clone()).await;
    assert_eq!((s, &v["coedit"]), (StatusCode::OK, &json!("on")), "{v}");
    let (_, v) = f.call("GET", "/settings", &f.viewer_tok, None).await;
    assert_eq!(v["coedit"], "on");
    put(&f, on).await;
    let (_, v) = put(&f, json!({ "coedit": "off" })).await;
    assert_eq!(v.get("coedit"), None, "off is not said: {v}");

    let changes: Vec<(Value, Value)> = f
        .drain_audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            egret_audit::AuditEvent::Mutation { action, detail, .. } => {
                assert_eq!(action, "sheet.settings_update");
                let of = |k: &str| detail[k].get("coedit").cloned().unwrap_or(Value::Null);
                Some((of("before"), of("after")))
            }
            _ => None,
        })
        .collect();
    let (on, off) = (json!("on"), Value::Null);
    assert_eq!(changes, [(off.clone(), on.clone()), (on, off)]);
}

#[test]
fn settings_answers_of_before_keep_their_bytes() {
    let text = r#"{"max_tabs":20,"window_max_rows":500,"copy_max_cells":100000,"max_cells":200000,"max_calc_columns":50,"max_sheet_rows":100000,"viz_max_rows":10000,"paste_from_data":"allow","import_max_mb":100,"export_max_rows":1000000,"refresh_schedules":"allow"}"#;
    let read: SheetsSettingsResponse = serde_json::from_str(text).unwrap();
    assert_eq!(serde_json::to_string(&read).unwrap(), text);
}

// ── the mode ────────────────────────────────────────────────────────────────

#[test]
fn a_workbook_is_edited_together_only_when_everything_allows_it() {
    let of = |v: &str| SheetsSettings::from_stored(Some(&json!({ "coedit": v })));
    for (setting, ready, schema, want) in [
        ("on", true, 2, EditMode::Coedit),
        ("on", true, 1, EditMode::Lease),
        ("on", true, 0, EditMode::Lease),
        ("on", false, 2, EditMode::Lease),
        ("off", true, 2, EditMode::Lease),
    ] {
        let got = coedit::mode(&of(setting), ready, schema);
        assert_eq!(got, want, "{setting}, ready {ready}, schema {schema}");
    }
}

#[test]
fn an_edit_state_of_before_keeps_its_bytes() {
    let text = r#"{"status":"free","holder":null,"remaining_ms":null,"idle_ms":null,"handover":null,"requests":[],"can":{"edit":true,"take_over":false,"comment":true},"rev":7,"version":2,"layout_rev":1,"doc_rev":1,"refresh_point_at":null,"refresh_min_ms":1000}"#;
    let mut state: EditState = serde_json::from_str(text).unwrap();
    assert_eq!(state.mode, EditMode::Lease);
    assert_eq!(serde_json::to_string(&state).unwrap(), text);
    state.mode = EditMode::Coedit;
    let together = text.replacen('{', r#"{"mode":"coedit","#, 1);
    assert_eq!(serde_json::to_string(&state).unwrap(), together);
}

/// A lease that is left over, held by someone else, asked for: none of it shows.
#[tokio::test]
async fn in_co_edit_mode_nobody_holds_the_workbook() {
    let f = server(true, 2).await;
    let wb = sheet_workbook(&f).await;
    take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    let client = Uuid::new_v4();
    let (_, before) = edit_state(&f, wb, &f.owner_tok, client).await;
    assert_eq!(before["status"], "held");
    assert_eq!(before.get("mode"), None);
    let ask = json!({ "client": client });
    let path = format!("/{wb}/edit/requests");
    let (s, v) = f.call("POST", &path, &f.owner_tok, Some(ask)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");

    store(&f, "on").await;
    for (tok, write) in [
        (&f.owner_tok, true),
        (&f.editor_tok, true),
        (&f.viewer_tok, false),
    ] {
        let (s, v) = edit_state(&f, wb, tok, client).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let want = json!({
            "mode": "coedit", "status": "free", "holder": null, "remaining_ms": null,
            "idle_ms": null, "handover": null, "requests": [],
            "can": { "edit": write, "take_over": false, "comment": true },
            "rev": before["rev"], "version": before["version"],
            "layout_rev": before["layout_rev"], "doc_rev": before["doc_rev"],
            "refresh_point_at": null, "refresh_min_ms": before["refresh_min_ms"],
        });
        assert_eq!(v, want);
    }
    assert_eq!(lease_rows(&f, wb).await, 1, "the lease itself stays");
}

#[tokio::test]
async fn a_server_that_cannot_co_edit_keeps_the_lease_whatever_is_stored() {
    for (ready, schema) in [(false, 2), (true, 1)] {
        let f = server(ready, schema).await;
        store(&f, "on").await;
        let wb = sheet_workbook(&f).await;
        take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
        let (_, v) = edit_state(&f, wb, &f.owner_tok, Uuid::new_v4()).await;
        assert_eq!(v["status"], "held", "ready {ready}, schema {schema}: {v}");
        assert_eq!(v.get("mode"), None);
    }
}

#[tokio::test]
async fn a_stream_says_the_mode_and_follows_the_setting() {
    let f = fixture_with(|st| {
        st.sheets.coedit_ready = true;
        st.sheets.doc_schema = 2;
        let times = StreamTimes {
            recheck: Duration::from_millis(200),
            ..StreamTimes::default()
        };
        st.hub = LiveHub::new(st.db.clone(), 10, Default::default()).with_times(times);
    })
    .await;
    let wb = sheet_workbook(&f).await;
    store(&f, "on").await;
    let client = Uuid::new_v4();
    let req = Request::builder()
        .uri(format!(
            "/v1/ws/{}/sheets/{wb}/stream?client={client}",
            f.slug
        ))
        .header("Cookie", format!("egret_session={}", f.viewer_tok))
        .body(Body::empty())
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body().into_data_stream();
    let mut raw = String::new();
    let mut until = async |what: &str| {
        while !raw.contains(what) {
            let next = tokio::time::timeout(Duration::from_secs(10), body.next()).await;
            let chunk = next.unwrap_or_else(|_| panic!("no {what} in {raw}"));
            raw.push_str(&String::from_utf8_lossy(&chunk.unwrap().unwrap()));
        }
    };
    until("event: hello\nid: 1\ndata: {\"mode\":\"coedit\",\"status\":\"free\"").await;
    store(&f, "off").await;
    until("event: state\nid: 2\ndata: {\"status\":\"free\"").await;
}

// ── the table ───────────────────────────────────────────────────────────────

const MIGRATION: &str = include_str!("../../../migrations/0316_sheets_coedit.sql");

async fn log_rows(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_ops WHERE workbook_id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

async fn append(f: &Fixture, wb: Uuid, seq: i64, by: Uuid, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO sheets.workbook_ops (workbook_id, seq, author, client, write_id, steps) \
         VALUES ($1, $2, $3, $4, $5, '[]')",
    )
    .bind(wb)
    .bind(seq)
    .bind(by)
    .bind(Uuid::new_v4())
    .bind(id)
    .execute(&f.db.pool)
    .await
    .map(|_| ())
}

/// The database of this process is its own (nextest), so the schema can be taken back to what it
/// was before the migration.
#[tokio::test]
async fn the_migration_runs_on_a_used_database_and_twice() {
    let f = server(false, 2).await;
    let wb = sheet_workbook(&f).await;
    take(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    let before = "DROP TABLE sheets.workbook_ops; \
                  ALTER TABLE sheets.workbook_versions DROP COLUMN authors;";
    sqlx::raw_sql(before).execute(&f.db.pool).await.unwrap();
    let file = "SELECT pg_relation_filenode('sheets.workbook_versions')::bigint";
    let node: i64 = sqlx::query_scalar(file)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&f.db.pool).await.unwrap();
        append(&f, wb, 2, f.owner, Uuid::new_v4()).await.ok();
    }
    assert_eq!(log_rows(&f, wb).await, 1, "the second run keeps the log");
    let after: i64 = sqlx::query_scalar(file)
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(node, after, "the versions are not written again");

    // As a server of the version before writes a version: it does not know the column.
    sqlx::query(
        "INSERT INTO sheets.workbook_versions (workbook_id, version, doc, author, label) \
         SELECT workbook_id, 99, doc, author, NULL FROM sheets.workbook_versions \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (s, _) = f
        .call("GET", &format!("/{wb}/versions"), &f.owner_tok, None)
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn one_write_of_one_person_is_logged_once_and_goes_with_its_workbook() {
    let f = server(false, 2).await;
    let (wb, other) = (sheet_workbook(&f).await, sheet_workbook(&f).await);
    let write = Uuid::new_v4();
    append(&f, wb, 2, f.owner, write).await.unwrap();
    let again = append(&f, wb, 3, f.owner, write).await.unwrap_err();
    assert!(again.as_database_error().unwrap().is_unique_violation());
    let place = append(&f, wb, 2, f.editor, write).await.unwrap_err();
    assert!(place.as_database_error().unwrap().is_unique_violation());
    append(&f, wb, 3, f.editor, write)
        .await
        .expect("the same id of someone else is another write");
    append(&f, other, 2, f.owner, write)
        .await
        .expect("the same id in another workbook is another write");

    for (method, path) in [
        ("POST", format!("/{wb}/trash")),
        ("DELETE", format!("/{wb}")),
    ] {
        let (s, v) = f.call(method, &path, &f.owner_tok, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{method}: {v}");
    }
    assert_eq!((log_rows(&f, wb).await, log_rows(&f, other).await), (0, 1));
}

// ── the document ────────────────────────────────────────────────────────────

#[test]
fn the_openapi_fragment_has_the_mode() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let schemas = &api["components"]["schemas"];
    assert_eq!(schemas["EditMode"]["enum"], json!(["lease", "coedit"]));
    assert_eq!(schemas["CoeditSetting"]["enum"], json!(["off", "on"]));
    for (schema, field) in [("EditState", "mode"), ("SheetsSettingsResponse", "coedit")] {
        assert!(schemas[schema]["properties"][field].is_object(), "{schema}");
        let required = schemas[schema]["required"].as_array().unwrap();
        assert!(!required.contains(&json!(field)), "{schema}.{field}");
    }
    assert!(schemas["SheetsSettingsUpdate"]["properties"]["coedit"].is_object());

    let of = |path: &str, method: &str, status: &str| {
        let at = &api["paths"][format!("/api/v1/ws/{{ws}}/sheets{path}")][method];
        at["responses"][status]["content"]["application/json"]["examples"].clone()
    };
    let states = of("/{id}/edit", "get", "200");
    for name in ["coedit", "lease"] {
        let example = &states[name]["value"];
        let state: EditState = serde_json::from_value(example.clone()).expect(name);
        assert_eq!(&serde_json::to_value(state).unwrap(), example, "{name}");
    }
    let refused = of("/settings", "put", "400");
    for (name, why) in [
        ("coedit_not_available", coedit::NOT_READY_MESSAGE),
        ("coedit_needs_schema_2", coedit::NEEDS_SCHEMA_2_MESSAGE),
    ] {
        let example = &refused[name]["value"];
        assert_eq!(example["error"], format!("invalid input: {why}"), "{name}");
        assert_eq!(example["details"]["field"], "coedit", "{name}");
    }
    assert!(settings::is_known("coedit"));
}
