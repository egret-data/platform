//! S5 B1: the frozen collaboration wire types (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §9.2). Every literal is hand-written JSON, never produced from the structs, so a renamed field
//! or tag fails here rather than round-tripping silently.

use egret_sheets::{
    openapi, Comment, CommentAnchor, CommentPage, CommentText, CommentThread, CreateThread,
    EditAnswer, EditClient, EditGrant, EditHold, EditRequest, EditState, MarkMentionsRead, Mention,
    MentionCandidates, MentionPage, Person, RowKey, StreamBye, StreamRefresh, StreamRev,
    ThreadPlace, ThreadResolved,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

const U1: &str = "00000000-0000-0000-0000-000000000001";
const U2: &str = "00000000-0000-0000-0000-000000000002";
const U3: &str = "00000000-0000-0000-0000-000000000003";
const AT: &str = "2026-12-25T01:02:03Z";

/// Parses `literal` as `T` and serialises it back: the JSON must be identical.
fn round_trip<T: Serialize + DeserializeOwned>(literal: Value) -> T {
    let parsed: T = serde_json::from_value(literal.clone())
        .unwrap_or_else(|e| panic!("{literal} does not parse: {e}"));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), literal);
    parsed
}

/// `literal` with one extra top-level field must be refused.
fn refuses_unknown<T: DeserializeOwned>(mut literal: Value) {
    literal
        .as_object_mut()
        .expect("object literal")
        .insert("surprise".into(), json!(1));
    let err = serde_json::from_value::<T>(literal.clone())
        .err()
        .unwrap_or_else(|| panic!("an unknown field was accepted: {literal}"));
    assert!(err.to_string().contains("surprise"), "{err}");
}

fn person(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name })
}

fn edit_state() -> Value {
    json!({
        "status": "held",
        "holder": { "user": person(U1, "Ana"), "you": false, "this_client": false },
        "remaining_ms": 42000,
        "idle_ms": null,
        "handover": {
            "to": person(U2, "Bao"), "this_client": true, "reason": "take_over",
            "ready": false, "remaining_ms": 9000
        },
        "requests": [ { "id": U3, "user": person(U2, "Bao"), "expires_in_ms": 60000, "can_start": false } ],
        "can": { "edit": true, "take_over": false, "comment": false },
        "rev": 7, "version": 3, "layout_rev": 5, "doc_rev": 6,
        "refresh_point_at": AT, "refresh_min_ms": 2000
    })
}

fn comment() -> Value {
    json!({
        "id": U3, "author": person(U1, "Former user"), "body": "see this",
        "mentions": [person(U2, "Bao")], "created_at": AT, "edited_at": null,
        "deleted": false, "can": { "edit": true, "delete": true }
    })
}

fn thread() -> Value {
    json!({
        "id": U1,
        "anchor": { "kind": "cell", "tab": "t2", "r": 0, "c": 3, "column": null, "row": null, "detached": null },
        "resolved": { "by": person(U2, "Bao"), "at": AT },
        "comments": [comment()],
        "can": { "reply": true, "resolve": false },
        "created_at": AT, "last_at": AT
    })
}

#[test]
fn edit_requests_round_trip_and_refuse_unknown_fields() {
    let c: EditClient = round_trip(json!({ "client": U1 }));
    assert_eq!(c.client.to_string(), U1);
    round_trip::<EditHold>(json!({ "client": U1, "lease_id": U2 }));
    let a: EditAnswer = round_trip(json!({ "client": U1, "lease_id": U2, "give": true }));
    assert!(a.give);
    refuses_unknown::<EditClient>(json!({ "client": U1 }));
    refuses_unknown::<EditHold>(json!({ "client": U1, "lease_id": U2 }));
    refuses_unknown::<EditAnswer>(json!({ "client": U1, "lease_id": U2, "give": false }));
    assert!(
        serde_json::from_value::<EditHold>(json!({ "client": U1 })).is_err(),
        "lease_id is required"
    );
}

#[test]
fn edit_state_grant_and_request_round_trip() {
    round_trip::<Person>(person(U1, "Ana"));
    round_trip::<EditRequest>(
        json!({ "id": U3, "user": person(U2, "Bao"), "expires_in_ms": 1, "can_start": true }),
    );
    round_trip::<EditState>(edit_state());
    let free = json!({
        "status": "free", "holder": null, "remaining_ms": null, "idle_ms": null, "handover": null,
        "requests": [], "can": { "edit": true, "take_over": false, "comment": true },
        "rev": 0, "version": 1, "layout_rev": 0, "doc_rev": 0,
        "refresh_point_at": null, "refresh_min_ms": 0
    });
    round_trip::<EditState>(free);
    for status in ["free", "held", "reserved"] {
        let mut s = edit_state();
        s["status"] = json!(status);
        round_trip::<EditState>(s);
    }
    for reason in ["take_over", "request", "own_tab"] {
        let mut s = edit_state();
        s["handover"]["reason"] = json!(reason);
        round_trip::<EditState>(s);
    }
    let mut bad = edit_state();
    bad["status"] = json!("locked");
    assert!(serde_json::from_value::<EditState>(bad).is_err());
    let grant: EditGrant =
        round_trip(json!({ "lease_id": U2, "renew_every_ms": 15000, "state": edit_state() }));
    assert_eq!(grant.renew_every_ms, 15000);
}

#[test]
fn edit_state_never_carries_a_lease_id() {
    let state: EditState = serde_json::from_value(edit_state()).unwrap();
    let text = serde_json::to_string(&state).unwrap();
    assert!(!text.contains("lease_id"), "{text}");
    let mut with_lease = edit_state();
    with_lease["lease_id"] = json!(U2);
    // A response type: the extra key is simply not part of it, and never re-emitted.
    if let Ok(s) = serde_json::from_value::<EditState>(with_lease) {
        assert!(!serde_json::to_string(&s).unwrap().contains("lease_id"));
    }
}

#[test]
fn comment_anchor_is_tagged_by_kind() {
    let cell: CommentAnchor = round_trip(json!({ "kind": "cell", "tab": "t2", "r": 4, "c": 1 }));
    assert!(matches!(cell, CommentAnchor::Cell { r: 4, c: 1, .. }));
    let row: CommentAnchor = round_trip(json!({ "kind": "row", "tab": "t2", "r": 9 }));
    assert!(matches!(row, CommentAnchor::Row { r: 9, .. }));
    let table_row: CommentAnchor = round_trip(json!({
        "kind": "table_row", "object": "iceberg.sales.orders", "session": "s.abc",
        "key": ["42", null], "column": null
    }));
    assert!(matches!(table_row, CommentAnchor::TableRow { .. }));
    round_trip::<CommentAnchor>(json!({
        "kind": "table_row", "object": "o", "session": "s", "key": [], "column": "region"
    }));
    for bad in [
        json!({ "tab": "t2", "r": 4, "c": 1 }),
        json!({ "kind": "range", "tab": "t2", "r": 4, "c": 1 }),
        json!({ "kind": "cell", "tab": "t2", "r": -1, "c": 1 }),
        json!({ "kind": "row", "tab": "t2" }),
    ] {
        assert!(
            serde_json::from_value::<CommentAnchor>(bad.clone()).is_err(),
            "accepted {bad}"
        );
    }
    refuses_unknown::<CommentAnchor>(json!({ "kind": "cell", "tab": "t2", "r": 4, "c": 1 }));
    refuses_unknown::<CommentAnchor>(json!({ "kind": "row", "tab": "t2", "r": 4 }));
    refuses_unknown::<CommentAnchor>(
        json!({ "kind": "table_row", "object": "o", "session": "s", "key": [], "column": null }),
    );
}

#[test]
fn comment_requests_round_trip_and_refuse_unknown_fields() {
    let create = json!({
        "rev": 7, "anchor": { "kind": "cell", "tab": "t2", "r": 0, "c": 0 },
        "body": "hello @Bao", "mentions": [U2]
    });
    let parsed: CreateThread = round_trip(create.clone());
    assert_eq!(parsed.mentions.len(), 1);
    refuses_unknown::<CreateThread>(create.clone());
    let mut nested = create;
    nested["anchor"]["extra"] = json!(true);
    assert!(
        serde_json::from_value::<CreateThread>(nested).is_err(),
        "an unknown field inside the anchor was accepted"
    );
    round_trip::<CommentText>(json!({ "body": "x", "mentions": [] }));
    refuses_unknown::<CommentText>(json!({ "body": "x", "mentions": [] }));
    round_trip::<ThreadResolved>(json!({ "resolved": true }));
    refuses_unknown::<ThreadResolved>(json!({ "resolved": false }));
    round_trip::<MarkMentionsRead>(json!({ "comments": [] }));
    round_trip::<MarkMentionsRead>(json!({ "comments": [U1, U2] }));
    refuses_unknown::<MarkMentionsRead>(json!({ "comments": [] }));
    let key: RowKey = round_trip(json!({ "columns": ["order_id", "line"] }));
    assert_eq!(key.columns.len(), 2);
    round_trip::<RowKey>(json!({ "columns": [] }));
    refuses_unknown::<RowKey>(json!({ "columns": [] }));
}

#[test]
fn comment_responses_round_trip() {
    round_trip::<Comment>(comment());
    let mut deleted = comment();
    deleted["deleted"] = json!(true);
    deleted["edited_at"] = json!(AT);
    round_trip::<Comment>(deleted);
    round_trip::<CommentThread>(thread());
    let mut open = thread();
    open["resolved"] = Value::Null;
    round_trip::<CommentThread>(open);
    for kind in ["cell", "row", "table_row"] {
        for detached in [
            json!(null),
            json!("line_deleted"),
            json!("overwritten"),
            json!("tab_deleted"),
            json!("restored"),
        ] {
            round_trip::<ThreadPlace>(json!({
                "kind": kind, "tab": "t2", "r": 1, "c": null, "column": "region", "row": 12,
                "detached": detached
            }));
        }
    }
    round_trip::<ThreadPlace>(json!({
        "kind": "table_row", "tab": "t1", "r": null, "c": null, "column": null, "row": null,
        "detached": null, "key": { "columns": ["id"], "values": ["7"] }
    }));
    assert!(serde_json::from_value::<ThreadPlace>(json!({
        "kind": "cell", "tab": "t2", "r": 1, "c": 1, "column": null, "row": null, "detached": "moved"
    }))
    .is_err());
    round_trip::<CommentPage>(json!({ "threads": [thread()], "next": "c1", "open_count": 3 }));
    round_trip::<CommentPage>(json!({ "threads": [], "next": null, "open_count": 0 }));
}

#[test]
fn mention_shapes_round_trip() {
    round_trip::<MentionCandidates>(json!({
        "people": [ { "id": U1, "name": "Ana", "hint": "ana@example.com" }, { "id": U2, "name": "Bao", "hint": null } ]
    }));
    let mention = json!({
        "comment": U3, "thread": U1, "workbook": { "id": U2, "name": "Plan" },
        "author": person(U1, "Ana"), "at": AT, "read": false
    });
    round_trip::<Mention>(mention.clone());
    round_trip::<MentionPage>(json!({ "mentions": [mention], "next": null, "unread_count": 1 }));
}

#[test]
fn stream_event_payloads_round_trip() {
    round_trip::<StreamRev>(
        json!({ "rev": 8, "version": 3, "layout_rev": 5, "doc_rev": 8, "refresh_min_ms": 2000 }),
    );
    round_trip::<StreamRefresh>(json!({ "refresh_point_at": AT }));
    round_trip::<StreamRefresh>(json!({ "refresh_point_at": null }));
    round_trip::<StreamBye>(json!({ "retry_ms": 5000 }));
}

/// §9.3: `lease_id` is only in the three schemas that carry it on purpose.
#[test]
fn lease_id_appears_only_in_edit_grant_hold_and_answer() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    let mut with_lease: Vec<&str> = schemas
        .iter()
        .filter(|(_, s)| s.to_string().contains("\"lease_id\""))
        .map(|(name, _)| name.as_str())
        .collect();
    with_lease.sort_unstable();
    assert_eq!(with_lease, ["EditAnswer", "EditGrant", "EditHold"]);
}

/// Request bodies refuse unknown fields in the published contract too.
#[test]
fn request_schemas_say_additional_properties_false() {
    let doc = serde_json::to_value(openapi()).unwrap();
    let schemas = &doc["components"]["schemas"];
    for name in [
        "EditClient",
        "EditHold",
        "EditAnswer",
        "CreateThread",
        "CommentText",
        "ThreadResolved",
        "MarkMentionsRead",
        "RowKey",
    ] {
        assert_eq!(
            schemas[name]["additionalProperties"],
            json!(false),
            "{name}: {}",
            schemas[name]
        );
    }
}

/// An error, its status, code, sentence (empty: not shown) and extra field.
type ErrorCase = (
    egret_sheets::SheetsHttpError,
    axum::http::StatusCode,
    &'static str,
    &'static str,
    Option<(&'static str, Value)>,
);

/// §9.4: every S5 error code with its status, sentence and extra field.
#[tokio::test]
async fn s5_errors_have_the_spec_codes_statuses_and_sentences() {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use egret_sheets::SheetsHttpError as E;

    let state = || Box::new(serde_json::from_value::<EditState>(edit_state()).unwrap());
    let cases: Vec<ErrorCase> = vec![
        (
            E::EditLocked { holder: Some("Ana".into()), state: state() },
            StatusCode::CONFLICT,
            "edit_locked",
            "Ana is editing this workbook.",
            Some(("state", edit_state())),
        ),
        (
            E::EditLocked { holder: None, state: state() },
            StatusCode::CONFLICT,
            "edit_locked",
            "You are editing this workbook in another tab.",
            Some(("state", edit_state())),
        ),
        (
            E::EditLost { state: state() },
            StatusCode::CONFLICT,
            "edit_lost",
            "You no longer have control of this workbook. Your unsent changes are kept in this tab.",
            Some(("state", edit_state())),
        ),
        (E::TakeOverForbidden, StatusCode::FORBIDDEN, "take_over_forbidden", "Only the workbook owner or an admin can take over.", None),
        (E::TooManyEditRequests, StatusCode::CONFLICT, "too_many_requests", "Too many people are asking to edit. Try again in a minute.", None),
        (E::RequestClosed, StatusCode::NOT_FOUND, "request_closed", "This request is no longer open.", None),
        (E::TooManyStreams, StatusCode::TOO_MANY_REQUESTS, "too_many_streams", "", None),
        (
            E::PlaceMoved { layout_rev: 12 },
            StatusCode::CONFLICT,
            "place_moved",
            "The sheet changed while you were writing. Pick the cell again.",
            Some(("layout_rev", json!(12))),
        ),
        (E::CommentGone, StatusCode::NOT_FOUND, "comment_gone", "This comment was deleted, or you cannot see its row.", None),
        (E::CommentForbidden, StatusCode::FORBIDDEN, "comment_forbidden", "You cannot comment in this workbook.", None),
        (
            E::CommentLimit { limit: 2000, thread: false },
            StatusCode::CONFLICT,
            "comment_limit",
            "This workbook has reached its limit of 2,000 comment threads.",
            Some(("limit", json!(2000))),
        ),
        (
            E::CommentLimit { limit: 200, thread: true },
            StatusCode::CONFLICT,
            "comment_limit",
            "This thread is full.",
            Some(("limit", json!(200))),
        ),
        (E::CommentRate, StatusCode::TOO_MANY_REQUESTS, "comment_rate", "Too many comments in a short time. Wait a minute.", None),
        (E::MentionNoAccess, StatusCode::BAD_REQUEST, "mention_no_access", "Someone you mentioned cannot open this workbook.", None),
        (E::RowNotFound, StatusCode::NOT_FOUND, "row_not_found", "This row was not found.", None),
        (E::RowKeyNotUnique, StatusCode::CONFLICT, "row_key_not_unique", "Several rows have the same key. Choose other key columns.", None),
        (E::RowKeyMissing, StatusCode::CONFLICT, "row_key_missing", "Choose the row key of this table first.", None),
    ];
    for (err, status, code, sentence, extra) in cases {
        let resp = err.into_response();
        assert_eq!(resp.status(), status, "{code}");
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], code, "{body}");
        if !sentence.is_empty() {
            assert_eq!(body["error"], sentence, "{body}");
        }
        let text = body.to_string();
        assert!(!text.contains("lease_id"), "{code}: {text}");
        match extra {
            Some((key, value)) => assert_eq!(body["details"][key], value, "{code}: {body}"),
            None => assert!(body["details"].is_null(), "{code}: {body}"),
        }
    }
}
