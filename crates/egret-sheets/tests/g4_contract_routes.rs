//! G4 T3 over HTTP: a client's pivot `extent` is never stored, and what T5 to T7 build answers
//! 501 after the rights and shape checks. DB-gated on `egret_test`.

mod g3_common;

use axum::http::StatusCode;
use g3_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn pivot(spec: Value) -> Value {
    json!({
        "type": "pivot", "id": "p1", "name": "Pivot 1", "anchor": { "r": 20, "c": 0 },
        "viz": { "source": { "tab": "t1" }, "viz_type": "pivot_table", "filters": [],
                 "params": { "version": 2, "settings": {}, "spec": spec } }
    })
}

fn spec() -> Value {
    json!({ "metrics": ["count:*"], "dimensions": ["region"], "rollup_groups": [["region"]],
            "temporal_units": {}, "filters": [], "row_limit": 10000 })
}

fn with_extent() -> Value {
    let mut p = pivot(spec());
    p["extent"] = json!({ "rows": 40, "cols": 6 });
    p
}

fn doc(objects: Vec<Value>) -> Value {
    let mut all = vec![json!({
        "type": "table", "id": "t1", "name": "Sales", "anchor": { "r": 0, "c": 0 },
        "size": { "rows": 15, "cols": 2 }, "source": table_source() })];
    all.extend(objects);
    json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": all }] })
}

async fn workbook(f: &Fixture, objects: Vec<Value>) -> Uuid {
    let (s, v) = create_workbook(f, &f.owner_tok, "Pivots", doc(objects)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().parse().unwrap()
}

async fn post(
    f: &Fixture,
    tok: &str,
    path: String,
    rev: Option<i64>,
    body: Value,
) -> (StatusCode, Value) {
    let rev = rev.map(|r| r.to_string());
    let headers: Vec<(&str, &str)> = rev.iter().map(|r| ("If-Match", r.as_str())).collect();
    let uri = format!("/v1/ws/{}/sheets/{path}", f.slug);
    let (s, _, v) = send(&f.app, "POST", &uri, Some(tok), &headers, Some(body)).await;
    (s, v)
}

/// No version of the workbook, the current one included, holds an extent.
async fn assert_no_extent(f: &Fixture, wb: Uuid, what: &str) {
    let docs: Vec<Value> =
        sqlx::query_scalar("SELECT doc FROM sheets.workbook_versions WHERE workbook_id = $1")
            .bind(wb)
            .fetch_all(&f.db.pool)
            .await
            .unwrap();
    assert!(!docs.is_empty());
    for d in docs {
        assert!(!d.to_string().contains("extent"), "{what}: {d}");
    }
}

#[tokio::test]
async fn a_clients_extent_is_never_stored() {
    let f = fixture(2).await;
    let wb = workbook(&f, vec![with_extent()]).await;
    assert_no_extent(&f, wb, "create").await;

    let rev = current_rev(&f, wb).await;
    let (s, _, v) = put_workbook(
        &f,
        &f.owner_tok,
        wb,
        Some(&rev.to_string()),
        None,
        doc(vec![with_extent()]),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_no_extent(&f, wb, "PUT").await;

    let mut second = with_extent();
    second["id"] = json!("p2");
    second["name"] = json!("Pivot 2");
    second["anchor"] = json!({ "r": 20, "c": 10 });
    for (op, object) in [("object_update", with_extent()), ("object_insert", second)] {
        let rev = current_rev(&f, wb).await;
        let ops = json!({ "ops": [{ "op": op, "object": object }] });
        let (s, v) = post(
            &f,
            &f.owner_tok,
            format!("{wb}/tabs/s1/cells"),
            Some(rev),
            ops,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{op}: {v}");
        assert!(!v["objects"].to_string().contains("extent"), "{op}: {v}");
        assert_no_extent(&f, wb, op).await;
    }
}

/// The header of a pivot that shows nothing says why and covers the anchor only.
#[tokio::test]
async fn an_opened_sheet_says_why_a_pivot_shows_nothing() {
    let f = fixture(2).await;
    let mut fields = spec();
    fields["metrics"] = json!([]);
    let mut empty = pivot(fields);
    empty["id"] = json!("p2");
    empty["name"] = json!("Pivot 2");
    empty["anchor"] = json!({ "r": 40, "c": 3 });
    let wb = workbook(&f, vec![with_extent(), empty]).await;
    let (s, v) = post(
        &f,
        &f.viewer_tok,
        format!("{wb}/tabs/s1/open"),
        None,
        json!({}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let o = v["objects"].as_array().unwrap();
    assert_eq!(o[0]["pivot"], Value::Null, "a table: {v}");
    // The fixture's table is on a connection that does not exist.
    assert_eq!(o[1]["pivot"]["state"], "error", "{v}");
    assert_eq!(o[1]["pivot"]["extent"], Value::Null, "{v}");
    assert_eq!(
        o[1]["footprint"],
        json!({ "r0": 20, "c0": 0, "r1": 20, "c1": 0 })
    );
    assert_eq!(o[2]["pivot"]["state"], "empty", "{v}");
    assert_eq!(
        o[2]["footprint"],
        json!({ "r0": 40, "c0": 3, "r1": 40, "c1": 3 })
    );
}

#[tokio::test]
async fn runs_are_checked_and_what_later_tasks_build_answers_501() {
    let f = fixture(2).await;
    let wb = workbook(&f, vec![pivot(spec())]).await;
    let run = |tok: String, tab: &'static str, body: Value| {
        let f = &f;
        async move {
            let (s, v) = post(f, &tok, format!("{wb}/tabs/{tab}/pivots/run"), None, body).await;
            (s, v["code"].as_str().unwrap_or_default().to_string())
        }
    };
    let body = json!({ "session": "x", "pivots": ["p1"] });
    let (viewer, outsider) = (f.viewer_tok.clone(), f.outsider_tok.clone());
    // `x` is no session.
    let (s, code) = run(viewer.clone(), "s1", body.clone()).await;
    assert_eq!(
        (s, code.as_str()),
        (StatusCode::BAD_REQUEST, "invalid_session")
    );
    assert_eq!(
        run(viewer.clone(), "nope", body.clone()).await.0,
        StatusCode::NOT_FOUND
    );
    // `{tab}` is the sheet, never the pivot or a table on it.
    for id in ["p1", "t1"] {
        assert_eq!(
            run(viewer.clone(), id, body.clone()).await.0,
            StatusCode::BAD_REQUEST,
            "{id}"
        );
    }
    assert_eq!(
        run(viewer, "s1", json!({ "pivots": [] })).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(run(outsider, "s1", body).await.0, StatusCode::FORBIDDEN);

    let rev = current_rev(&f, wb).await;
    let toggle = |v: Value| json!({ "ops": [{ "op": "set", "r": 60, "c": 0, "input": "x" }, v] });
    let cells = format!("{wb}/tabs/s1/cells");
    let ops = toggle(json!({ "op": "pivot_toggle", "id": "p1", "at": { "r": 1, "c": 0 } }));
    let (s, v) = post(&f, &f.owner_tok, cells.clone(), Some(rev), ops.clone()).await;
    assert_eq!(
        (s, &v["code"], &v["details"]["index"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_op"), &json!(1)),
        "no group is shown there: {v}"
    );
    let (s, _) = post(&f, &f.viewer_tok, cells.clone(), Some(rev), ops).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let ops = toggle(json!({ "op": "pivot_toggle", "id": "p1" }));
    let (s, v) = post(&f, &f.owner_tok, cells, Some(rev), ops).await;
    assert_eq!(
        (s, &v["details"]["field"]),
        (StatusCode::BAD_REQUEST, &json!("ops[1].at")),
        "{v}"
    );
    assert_eq!(current_rev(&f, wb).await, rev, "nothing was stored");

    let drill = |v: Value| {
        post(
            &f,
            &f.viewer_tok,
            format!("{wb}/tabs/p1/viz/drill"),
            None,
            v,
        )
    };
    let at = json!({ "r": 1, "c": 1 });
    for (body, want) in [
        (json!({ "session": "x", "at": at }), StatusCode::BAD_REQUEST),
        (json!({ "session": "x" }), StatusCode::BAD_REQUEST),
        (
            json!({ "session": "x", "at": at, "cell": {} }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (s, v) = drill(body.clone()).await;
        assert_eq!(s, want, "{body}: {v}");
        if body.get("at").is_some() && body.get("cell").is_none() {
            assert_eq!(v["code"], "invalid_session", "{v}");
        } else {
            assert_eq!(v["details"]["field"], json!("at"), "{v}");
        }
    }
}
