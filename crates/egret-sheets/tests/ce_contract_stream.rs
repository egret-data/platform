//! Co-editing T1c — the stream's new events, `presence` and `cells/read` with `layout` (plan
//! 2026-12-28-r5-sheets-coedit-plan.md, "T1c"). No event is sent yet and the rest says 501; the
//! shapes are what the frontend builds against.

mod common;
mod s5_common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{fixture_with, Fixture};
use egret_sheets::coedit::dto as co;
use egret_sheets::{
    EditsEvent, PresenceEvent, PresenceRequest, ReadCellsRequest, ReadCellsResponse, ResyncEvent,
    WireStep,
};
use futures_util::StreamExt;
use s5_common::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const CLIENT: &str = "77d1e0a4-3c52-4b8e-9f06-5a7b1c2d3e4f";

/// The event's name and data; the data reads into `T` and is written back byte for byte.
fn frame<T: DeserializeOwned + Serialize>(text: &str) -> (&str, T) {
    let text = text
        .strip_suffix("\n\n")
        .expect("a frame ends in a blank line");
    let (event, data) = text.split_once('\n').expect("two lines");
    let event = event.strip_prefix("event: ").unwrap();
    let data = data.strip_prefix("data: ").unwrap();
    let read: T = serde_json::from_str(data).unwrap();
    assert_eq!(serde_json::to_string(&read).unwrap(), data);
    (event, read)
}

// ── events ──────────────────────────────────────────────────────────────────

#[test]
fn the_events_are_written_as_their_examples() {
    let (name, edits) = frame::<EditsEvent>(co::EDITS_EXAMPLE);
    assert_eq!((name, edits.rev, edits.steps.len()), ("edits", 4190, 5));
    let (name, here) = frame::<PresenceEvent>(co::PRESENCE_EXAMPLE);
    assert_eq!((name, here.left, here.editing), ("presence", false, true));
    let (name, left) = frame::<PresenceEvent>(co::LEFT_EXAMPLE);
    assert_eq!((name, left.left, left.user), ("presence", true, None));
    let (name, again) = frame::<ResyncEvent>(co::RESYNC_EXAMPLE);
    assert_eq!((name, again.reason), ("resync", co::ResyncReason::Restored));
    for (reason, word) in [
        (co::ResyncReason::TooOld, "too_old"),
        (co::ResyncReason::Mode, "mode"),
    ] {
        assert_eq!(json!(ResyncEvent { reason }), json!({ "reason": word }));
    }
    assert_eq!(json!(co::LineAxis::Cols), "cols");
}

/// The kinds come from the schema, which utoipa makes from the enum: a new one is missing here.
#[test]
fn every_wire_step_is_listed() {
    let schema = serde_json::to_value(<WireStep as utoipa::PartialSchema>::schema()).unwrap();
    let kinds: Vec<&Value> = schema["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| &v["properties"]["step"]["enum"][0])
        .collect();
    let (_, edits) = frame::<EditsEvent>(co::EDITS_EXAMPLE);
    let steps = json!(edits.steps);
    let shown: Vec<&Value> = steps
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["step"])
        .collect();
    assert_eq!(kinds, shown, "the example has one step of each kind");
}

/// A step has places only: no field can hold what someone typed, a rule or an object. A new field
/// has to be looked at and listed here.
#[test]
fn a_step_has_nothing_but_places() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let step = &api["components"]["schemas"]["WireStep"];
    assert_eq!(step["discriminator"]["propertyName"], "step");
    let mut fields: Vec<&str> = step["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|v| v["properties"].as_object().unwrap().keys())
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    fields.dedup();
    let places = [
        "at", "axis", "count", "dst", "from", "insert", "ranges", "src", "step", "tab", "to",
    ];
    assert_eq!(fields, places);
}

// ── presence ────────────────────────────────────────────────────────────────

async fn bench(together: bool) -> (Fixture, Uuid) {
    let f = fixture_with(|st| {
        st.sheets.coedit_ready = true;
        st.sheets.doc_schema = 2;
    })
    .await;
    if together {
        let on = json!({ "coedit": "on" });
        let (s, v) = f.call("PUT", "/settings", &f.admin_tok, Some(on)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }
    let wb = sheet_workbook(&f).await;
    (f, wb)
}

fn here(sel: Value) -> Value {
    json!({ "client": CLIENT, "tab": "s1", "sel": sel, "editing": false })
}

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

async fn say(f: &Fixture, wb: Uuid, tok: &str, body: Value) -> (u16, Value) {
    let path = format!("/{wb}/presence");
    let (s, v) = f.call("POST", &path, tok, Some(body)).await;
    (s.as_u16(), v)
}

#[tokio::test]
async fn presence_is_off_with_one_editor_at_a_time() {
    let (f, wb) = bench(false).await;
    for tok in [&f.owner_tok, &f.viewer_tok] {
        let (s, v) = say(&f, wb, tok, here(Value::Null)).await;
        let want = json!({ "error": "Editing together is off. Reload the page to continue.",
                           "code": "coedit_off", "details": {} });
        assert_eq!((s, v), (409, want));
    }
}

#[tokio::test]
async fn presence_checks_what_it_is_sent() {
    let (f, wb) = bench(true).await;
    let tok = &f.viewer_tok;
    for sel in [
        Value::Null,
        range(0, 0, 0, 0),
        range(0, 0, 99_999, 701),
        range(5, 0, 5, 701),
    ] {
        let (s, v) = say(&f, wb, tok, here(sel.clone())).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (501, Some("not_implemented")),
            "{sel}"
        );
    }
    let with = |key: &str, value: Value| {
        let mut b = here(Value::Null);
        b[key] = value;
        b
    };
    for (body, field) in [
        (with("tab", json!("s9")), "tab"),
        (with("tab", Value::Null), "tab"),
        (with("client", json!("me")), "client"),
        (with("editing", Value::Null), "editing"),
        (with("name", json!("Lan")), "name"),
        (here(range(1, 0, 0, 0)), "sel"),
        (here(range(0, 1, 0, 0)), "sel"),
        (here(range(0, 0, 100_000, 0)), "sel"),
        (here(range(0, 0, 0, 702)), "sel"),
        (json!([]), "body"),
    ] {
        let (s, v) = say(&f, wb, tok, body.clone()).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("invalid_input")),
            "{body}: {v}"
        );
        assert_eq!(v["details"]["field"], field, "{body}: {v}");
    }
}

#[tokio::test]
async fn presence_needs_read_access_before_anything_else() {
    for together in [false, true] {
        let (f, wb) = bench(together).await;
        let (_, stranger) = guest(&f, foreign_workbook(&f).await).await;
        let bad = json!({ "nonsense": true });
        for body in [here(Value::Null), bad.clone()] {
            let (s, v) = say(&f, wb, &stranger, body).await;
            assert!(s == 403 || s == 404, "{s} {v}");
            assert_ne!(v["code"], "coedit_off");
        }
        assert_eq!(
            say(&f, Uuid::new_v4(), &f.owner_tok, bad.clone()).await.0,
            404
        );
        let trash = format!("/{wb}/trash");
        f.call("POST", &trash, &f.owner_tok, None).await;
        assert_eq!(say(&f, wb, &f.owner_tok, bad).await.0, 404);
    }
}

#[test]
fn a_presence_request_round_trips() {
    for body in [here(Value::Null), here(range(6, 1, 6, 1))] {
        let read: PresenceRequest = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(json!(read), body);
    }
}

// ── the stream ──────────────────────────────────────────────────────────────

/// The status and, for a stream, its first frame as sent.
async fn stream(f: &Fixture, wb: Uuid, query: &str) -> (u16, String) {
    let req = Request::builder()
        .uri(format!("/v1/ws/{}/sheets/{wb}/stream?{query}", f.slug))
        .header("Cookie", format!("egret_session={}", f.viewer_tok))
        .body(Body::empty())
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let first = resp.into_body().into_data_stream().next().await;
    let first = first.unwrap().unwrap();
    (status, String::from_utf8(first.to_vec()).unwrap())
}

#[tokio::test]
async fn from_is_for_co_editing_only() {
    let (f, wb) = bench(false).await;
    let plain = stream(&f, wb, &format!("client={CLIENT}")).await;
    assert_eq!(plain.0, 200);
    assert!(plain
        .1
        .starts_with("event: hello\nid: 1\ndata: {\"status\""));
    let from = format!("client={CLIENT}&from=1");
    assert_eq!(stream(&f, wb, &from).await, plain, "nothing to send after");
    // With one editor at a time `from` is ignored, as the server before co-editing did.
    let (s, bad) = stream(&f, wb, &format!("client={CLIENT}&from=x")).await;
    assert_eq!((s, bad.as_str()), (plain.0, plain.1.as_str()));

    let (f, wb) = bench(true).await;
    let (s, hello) = stream(&f, wb, &format!("client={CLIENT}")).await;
    assert_eq!(s, 200);
    assert!(hello.contains("\"mode\":\"coedit\""), "{hello}");
    let (s, v) = stream(&f, wb, &from).await;
    assert_eq!(s, 501, "{v}");
    assert!(v.contains("not_implemented"), "{v}");
    let (s, _) = stream(&f, wb, &format!("client={CLIENT}&from=x")).await;
    assert_eq!(s, 400);
}

// ── cells/read ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_read_says_rev_and_layout_only_when_asked() {
    for together in [false, true] {
        let (f, wb) = bench(together).await;
        let path = format!("/{wb}/tabs/s1/cells/read");
        let mut body = json!({ "range": range(0, 0, 9, 9) });
        let (s, v) = f
            .call("POST", &path, &f.viewer_tok, Some(body.clone()))
            .await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "cells": [] })));
        body["layout"] = json!(false);
        let (s, v) = f
            .call("POST", &path, &f.viewer_tok, Some(body.clone()))
            .await;
        assert_eq!((s, v), (StatusCode::OK, json!({ "cells": [] })));
        body["layout"] = json!(true);
        let (s, v) = f
            .call("POST", &path, &f.viewer_tok, Some(body.clone()))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["cells"], json!([]));
        assert_eq!(v["rev"], json!(1));
        assert_eq!(v["layout"]["cells"], json!([]));
        assert_eq!(v["layout"]["truncated"], json!(false));
        let (s, open) = f
            .call("POST", &format!("/{wb}/tabs/s1/open"), &f.viewer_tok, None)
            .await;
        assert_eq!(s, StatusCode::OK, "{open}");
        let mut sheet = open["sheet"].clone();
        sheet["cells"] = json!([]);
        sheet["truncated"] = json!(false);
        assert_eq!(v["layout"], sheet);
        body["layout"] = json!(1);
        let (s, v) = f.call("POST", &path, &f.viewer_tok, Some(body)).await;
        assert_eq!(
            (s, &v["details"]["field"]),
            (StatusCode::BAD_REQUEST, &json!("layout"))
        );
    }
}

#[test]
fn the_read_keeps_its_bytes_without_layout_and_takes_one_with() {
    let old = r#"{"session":null,"range":{"r0":0,"c0":0,"r1":9,"c1":9}}"#;
    let req: ReadCellsRequest = serde_json::from_str(old).unwrap();
    assert!(!req.layout);
    assert_eq!(serde_json::to_string(&req).unwrap(), old);
    let old = r#"{"cells":[]}"#;
    let answer: ReadCellsResponse = serde_json::from_str(old).unwrap();
    assert_eq!(serde_json::to_string(&answer).unwrap(), old);
    let new = json!({ "cells": [], "rev": 4190, "layout": {
        "rows": 40, "cols": 6, "cells": [], "styles": [], "col_widths": { "0": 90 },
        "row_heights": {}, "frozen": { "rows": 1, "columns": 0 }, "truncated": false,
        "merges": [] } });
    let answer: ReadCellsResponse = serde_json::from_value(new.clone()).unwrap();
    assert_eq!(serde_json::to_value(answer).unwrap(), new);
}

// ── the document ────────────────────────────────────────────────────────────

#[test]
fn the_openapi_fragment_has_the_stream_presence_and_read() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let schemas = &api["components"]["schemas"];
    for name in [
        "EditsEvent",
        "WireStep",
        "LineAxis",
        "PresenceEvent",
        "PresenceRequest",
        "ResyncEvent",
        "ResyncReason",
    ] {
        assert!(schemas[name].is_object(), "{name}");
    }
    let required = schemas["PresenceEvent"]["required"].as_array().unwrap();
    assert_eq!(required.len(), 8, "every field is always there");
    assert_eq!(schemas["PresenceRequest"]["additionalProperties"], false);
    for (schema, field) in [
        ("ReadCellsRequest", "layout"),
        ("ReadCellsResponse", "layout"),
        ("ReadCellsResponse", "rev"),
    ] {
        assert!(schemas[schema]["properties"][field].is_object());
        let required = schemas[schema]["required"].as_array().unwrap();
        assert!(!required.contains(&json!(field)), "{schema}.{field}");
    }

    let base = "/api/v1/ws/{ws}/sheets/{id}";
    let stream = &api["paths"][format!("{base}/stream")]["get"];
    let from = stream["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "from");
    assert_eq!(from.expect("from")["required"], false);
    let examples = &stream["responses"]["200"]["content"]["text/event-stream"]["examples"];
    for (name, text) in [
        ("edits", co::EDITS_EXAMPLE),
        ("presence", co::PRESENCE_EXAMPLE),
        ("presence_left", co::LEFT_EXAMPLE),
        ("resync", co::RESYNC_EXAMPLE),
    ] {
        assert_eq!(examples[name]["value"], text, "{name}");
    }
    let read = &api["paths"][format!("{base}/tabs/{{tab}}/cells/read")]["post"];
    assert!(read["responses"]["501"].is_null(), "layout is built now");
    let presence = &api["paths"][format!("{base}/presence")]["post"];
    let sent = &presence["requestBody"]["content"]["application/json"]["example"];
    serde_json::from_value::<PresenceRequest>(sent.clone()).unwrap();
    for status in ["204", "400", "403", "404", "409", "501"] {
        assert!(presence["responses"][status].is_object(), "{status}");
    }
    let off = &presence["responses"]["409"]["content"]["application/json"]["example"];
    assert_eq!(off["code"], "coedit_off");
}
