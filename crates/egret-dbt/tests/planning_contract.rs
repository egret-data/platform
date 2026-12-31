//! Planning API contract (slice A10, T1b): the 24 operations of spec section 9.1, their
//! permissions, the error table of 9.4 and the shapes of 9.2.
//!
//! DB-gated (like `authz.rs`): the permission and route tests run against the real fixture.

mod common;

use std::collections::{BTreeSet, HashSet};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use common::Fixture;
use egret_dbt::planning::errors::PlanError;
use egret_dbt::DbtApiError;
use egret_dbt_api::*;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

struct Op {
    method: &'static str,
    rest: String,
    /// A valid request body; `{}` for a route with no body.
    valid: &'static str,
    has_body: bool,
    write: bool,
    cr: bool,
    /// Needs `dbt:develop` too (24, create a branch).
    develop: bool,
}

/// The 24 operations of spec 9.1, with concrete ids for the fixture.
fn operations() -> Vec<Op> {
    let comment = Uuid::new_v4();
    let label = Uuid::new_v4();
    let milestone = Uuid::new_v4();
    let project = Uuid::new_v4();
    vec![
        Op {
            method: "GET",
            rest: "/plan/issues".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "POST",
            rest: "/plan/issues".into(),
            valid: r#"{"title":"Card"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "GET",
            rest: "/plan/issues/1".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "PATCH",
            rest: "/plan/issues/1".into(),
            valid: r#"{"title":"Card"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "DELETE",
            rest: "/plan/issues/1".into(),
            valid: "{}",
            has_body: false,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "GET",
            rest: "/plan/issues/1/timeline".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "POST",
            rest: "/plan/issues/1/comments".into(),
            valid: r#"{"body_md":"hi"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "PATCH",
            rest: format!("/plan/comments/{comment}"),
            valid: r#"{"body_md":"hi"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "DELETE",
            rest: format!("/plan/comments/{comment}"),
            valid: "{}",
            has_body: false,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "GET",
            rest: "/plan/board".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "PATCH",
            rest: "/plan/board".into(),
            valid: r#"{"name":"Board"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "GET",
            rest: "/plan/labels".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "POST",
            rest: "/plan/labels".into(),
            valid: r#"{"name":"bug"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "PATCH",
            rest: format!("/plan/labels/{label}"),
            valid: r#"{"name":"bug"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "DELETE",
            rest: format!("/plan/labels/{label}"),
            valid: "{}",
            has_body: false,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "GET",
            rest: "/plan/milestones".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "POST",
            rest: "/plan/milestones".into(),
            valid: r#"{"title":"Sprint"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "PATCH",
            rest: format!("/plan/milestones/{milestone}"),
            valid: r#"{"title":"Sprint"}"#,
            has_body: true,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "DELETE",
            rest: format!("/plan/milestones/{milestone}"),
            valid: "{}",
            has_body: false,
            write: true,
            cr: false,
            develop: false,
        },
        Op {
            method: "POST",
            rest: "/plan/issues/1/read".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "GET",
            rest: "/plan/people".into(),
            valid: "{}",
            has_body: false,
            write: false,
            cr: false,
            develop: false,
        },
        Op {
            method: "PUT",
            rest: format!("/plan/issues/1/pull-requests/{project}/1"),
            valid: "{}",
            has_body: false,
            write: true,
            cr: true,
            develop: false,
        },
        Op {
            method: "DELETE",
            rest: format!("/plan/issues/1/pull-requests/{project}/1"),
            valid: "{}",
            has_body: false,
            write: true,
            cr: true,
            develop: false,
        },
        Op {
            method: "GET",
            rest: format!("/projects/{project}/change-requests/1/issues"),
            valid: "{}",
            has_body: false,
            write: false,
            cr: true,
            develop: false,
        },
        Op {
            method: "POST",
            rest: "/plan/issues/1/branches".into(),
            valid: "{}",
            has_body: true,
            write: true,
            cr: true,
            develop: true,
        },
        Op {
            method: "DELETE",
            rest: "/plan/issues/1/branches".into(),
            valid: r#"{"project_id":"00000000-0000-4000-8000-000000000000","name":"x"}"#,
            has_body: true,
            write: true,
            cr: true,
            develop: true,
        },
    ]
}

/// A request with the CSRF cookie and header, but no session: the session check answers 401.
async fn anonymous(fx: &Fixture, op: &Op) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(op.method)
        .uri(format!("/api/ws/{}/dbt{}", fx.slug, op.rest))
        .header("Cookie", "egret_csrf=c1")
        .header("Content-Type", "application/json");
    if op.method != "GET" {
        b = b.header("x-egret-csrf", "c1");
    }
    let resp = fx
        .router
        .clone()
        .oneshot(b.body(Body::from(op.valid)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn refuse_naming(fx: &Fixture, op: &Op, who: &common::User, key: &str) {
    // A broken body must not be read before the permission: the answer is still 403 naming `key`.
    let (status, body) = fx
        .send_json(op.method, &op.rest, Some(who), true, "not json")
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "{} {}: {body}",
        op.method,
        op.rest
    );
    let text = body["error"].as_str().unwrap_or("");
    assert!(
        text.contains(key),
        "{} {} must name {key}, got {body}",
        op.method,
        op.rest
    );
}

#[test]
fn all_26_operations_are_documented() {
    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let mut found = BTreeSet::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        let planning_path = path.starts_with("/api/ws/{workspace}/dbt/plan/")
            || path == "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}/issues";
        if !planning_path {
            continue;
        }
        for method in item.as_object().unwrap().keys() {
            if matches!(method.as_str(), "get" | "post" | "patch" | "put" | "delete") {
                found.insert((method.to_uppercase(), path.clone()));
            }
        }
    }

    let w = "/api/ws/{workspace}";
    let expected: BTreeSet<(String, String)> = [
        ("GET", format!("{w}/dbt/plan/issues")),
        ("POST", format!("{w}/dbt/plan/issues")),
        ("GET", format!("{w}/dbt/plan/issues/{{n}}")),
        ("PATCH", format!("{w}/dbt/plan/issues/{{n}}")),
        ("DELETE", format!("{w}/dbt/plan/issues/{{n}}")),
        ("GET", format!("{w}/dbt/plan/issues/{{n}}/timeline")),
        ("POST", format!("{w}/dbt/plan/issues/{{n}}/comments")),
        ("PATCH", format!("{w}/dbt/plan/comments/{{comment}}")),
        ("DELETE", format!("{w}/dbt/plan/comments/{{comment}}")),
        ("GET", format!("{w}/dbt/plan/board")),
        ("PATCH", format!("{w}/dbt/plan/board")),
        ("GET", format!("{w}/dbt/plan/labels")),
        ("POST", format!("{w}/dbt/plan/labels")),
        ("PATCH", format!("{w}/dbt/plan/labels/{{label}}")),
        ("DELETE", format!("{w}/dbt/plan/labels/{{label}}")),
        ("GET", format!("{w}/dbt/plan/milestones")),
        ("POST", format!("{w}/dbt/plan/milestones")),
        ("PATCH", format!("{w}/dbt/plan/milestones/{{milestone}}")),
        ("DELETE", format!("{w}/dbt/plan/milestones/{{milestone}}")),
        ("DELETE", format!("{w}/dbt/plan/issues/{{n}}/branches")),
        ("GET", format!("{w}/dbt/plan/people")),
        ("POST", format!("{w}/dbt/plan/issues/{{n}}/read")),
        (
            "PUT",
            format!("{w}/dbt/plan/issues/{{n}}/pull-requests/{{project}}/{{cr}}"),
        ),
        (
            "DELETE",
            format!("{w}/dbt/plan/issues/{{n}}/pull-requests/{{project}}/{{cr}}"),
        ),
        (
            "GET",
            format!("{w}/dbt/projects/{{id}}/change-requests/{{cr}}/issues"),
        ),
        ("POST", format!("{w}/dbt/plan/issues/{{n}}/branches")),
    ]
    .into_iter()
    .map(|(m, p): (&str, String)| (m.to_string(), p))
    .collect();
    assert_eq!(expected.len(), 26);
    assert_eq!(found, expected);
}

#[tokio::test]
async fn each_operation_checks_permissions_first() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let ops = operations();
    assert_eq!(ops.len(), 26);

    // No session: 401 for every operation.
    for op in &ops {
        let (status, body) = anonymous(&fx, op).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{} {}: {body}",
            op.method,
            op.rest
        );
    }

    // `dbt:read` alone (`dbt_d_none`): 403 naming `dbt:plan:read`, before the body is read.
    let dbt_read_only = fx.member("dbt_d_none").await;
    for op in &ops {
        refuse_naming(&fx, op, &dbt_read_only, "dbt:plan:read").await;
    }

    // No `dbt:read` at all (`ws_viewer`): 403 naming `dbt:read`.
    let viewer = fx.member("ws_viewer").await;
    for op in &ops {
        refuse_naming(&fx, op, &viewer, "dbt:read").await;
    }

    // Plan read only: reads answer 501 (or the route's own answer once it has landed); writes
    // are refused with `dbt:plan:write` (2.4) or `dbt:cr:read` (23).
    let reader = fx.member("dbt_plan_reader").await;
    for op in &ops {
        if op.write {
            refuse_naming(&fx, op, &reader, "dbt:plan:write").await;
        } else if op.cr {
            refuse_naming(&fx, op, &reader, "dbt:cr:read").await;
        } else {
            let (status, body) = fx
                .send_json(op.method, &op.rest, Some(&reader), true, op.valid)
                .await;
            if is_live(op.method, &op.rest) {
                assert!(
                    status != StatusCode::NOT_IMPLEMENTED && status != StatusCode::FORBIDDEN,
                    "{} {}: {status} {body}",
                    op.method,
                    op.rest
                );
            } else {
                assert_eq!(
                    status,
                    StatusCode::NOT_IMPLEMENTED,
                    "{} {}: {body}",
                    op.method,
                    op.rest
                );
            }
        }
    }

    // Plan read and write without `dbt:cr:read`: 21 to 23 are refused with `dbt:cr:read`.
    let writer_nocr = fx.member("dbt_plan_writer_nocr").await;
    for op in &ops {
        if op.cr {
            refuse_naming(&fx, op, &writer_nocr, "dbt:cr:read").await;
        } else {
            let (status, body) = fx
                .send_json(op.method, &op.rest, Some(&writer_nocr), true, op.valid)
                .await;
            if is_live(op.method, &op.rest) {
                assert!(
                    status != StatusCode::NOT_IMPLEMENTED && status != StatusCode::FORBIDDEN,
                    "{} {}: {status} {body}",
                    op.method,
                    op.rest
                );
            } else {
                assert_eq!(
                    status,
                    StatusCode::NOT_IMPLEMENTED,
                    "{} {}: {body}",
                    op.method,
                    op.rest
                );
            }
        }
    }

    // Everything but `dbt:develop`: 24 is refused naming it.
    let writer = fx.member("dbt_plan_writer").await;
    for op in ops.iter().filter(|o| o.develop) {
        refuse_naming(&fx, op, &writer, "dbt:develop").await;
    }

    // With every permission: a valid request passes authorisation and meets the route's own
    // answer, or the stub's 501 for a route still stubbed.
    let writer = fx.member("dbt_brancher").await;
    for op in &ops {
        let (status, body) = fx
            .send_json(op.method, &op.rest, Some(&writer), true, op.valid)
            .await;
        if is_live(op.method, &op.rest) {
            assert!(
                status != StatusCode::NOT_IMPLEMENTED && status != StatusCode::FORBIDDEN,
                "{} {}: {status} {body}",
                op.method,
                op.rest
            );
            continue;
        }
        assert_eq!(
            status,
            StatusCode::NOT_IMPLEMENTED,
            "{} {}: {body}",
            op.method,
            op.rest
        );
        assert_eq!(
            body["code"], "not_implemented",
            "{} {}: {body}",
            op.method, op.rest
        );
    }
}

/// Routes whose handler has landed. Each later task extends this list.
fn is_live(method: &str, rest: &str) -> bool {
    (method == "GET" && (rest == "/plan/issues" || rest == "/plan/board"))
        || (method == "PATCH" && rest == "/plan/board")
        || (method == "POST" && rest == "/plan/issues")
        || (rest == "/plan/issues/1" && matches!(method, "GET" | "PATCH" | "DELETE"))
        || (method == "GET" && rest == "/plan/issues/1/timeline")
        || (method == "POST" && rest == "/plan/issues/1/comments")
        || (rest.starts_with("/plan/comments/") && matches!(method, "PATCH" | "DELETE"))
        || (rest == "/plan/issues/1/branches" && matches!(method, "POST" | "DELETE"))
        || (method == "GET" && rest == "/plan/people")
        || (method == "POST" && rest == "/plan/issues/1/read")
        || (rest == "/plan/labels" && matches!(method, "GET" | "POST"))
        || (rest.starts_with("/plan/labels/") && matches!(method, "PATCH" | "DELETE"))
        || (rest == "/plan/milestones" && matches!(method, "GET" | "POST"))
        || (rest.starts_with("/plan/milestones/") && matches!(method, "PATCH" | "DELETE"))
        || (rest.starts_with("/plan/issues/1/pull-requests/") && matches!(method, "PUT" | "DELETE"))
        || (rest.ends_with("/change-requests/1/issues") && method == "GET")
}

#[tokio::test]
async fn feature_off_closes_every_route() {
    let fx = Fixture::new().await;
    let admin = fx.member("ws_admin").await;
    let (want_status, want_body) = fx.send("GET", "/designs", Some(&admin), false).await;
    assert_eq!(want_status, StatusCode::FORBIDDEN);
    assert_eq!(want_body["code"], "feature_disabled");

    let writer = fx.member("dbt_plan_writer").await;
    for op in &operations() {
        let (status, body) = fx
            .send_json(op.method, &op.rest, Some(&writer), true, op.valid)
            .await;
        assert_eq!(status, want_status, "{} {}: {body}", op.method, op.rest);
        assert_eq!(body, want_body, "{} {}", op.method, op.rest);
    }
}

#[tokio::test]
async fn unknown_fields_are_refused() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let writer = fx.member("dbt_brancher").await;
    let ops: Vec<Op> = operations().into_iter().filter(|o| o.has_body).collect();
    assert_eq!(ops.len(), 11, "eleven operations carry a request body");
    for op in &ops {
        let mut body: Value = serde_json::from_str(op.valid).unwrap();
        body.as_object_mut()
            .unwrap()
            .insert("bogus".into(), json!(true));
        let (status, resp) = fx
            .send_json(op.method, &op.rest, Some(&writer), true, &body.to_string())
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{} {}: {resp}",
            op.method,
            op.rest
        );
        assert_eq!(
            resp["code"], "invalid_input",
            "{} {}: {resp}",
            op.method, op.rest
        );
    }
}

#[test]
fn null_and_absent_differ() {
    let absent: DbtPlanningUpdateIssue = serde_json::from_value(json!({})).unwrap();
    assert!(absent.r#type.is_none());
    assert!(absent.parent.is_none());
    assert!(absent.milestone.is_none());

    let cleared: DbtPlanningUpdateIssue = serde_json::from_value(json!({
        "type": null, "parent": null, "milestone": null
    }))
    .unwrap();
    assert_eq!(cleared.r#type, Some(None), "null clears the type");
    assert_eq!(cleared.parent, Some(None), "null removes the parent");
    assert_eq!(cleared.milestone, Some(None), "null clears the milestone");

    let id = "00000000-0000-0000-0000-000000000001";
    let set: DbtPlanningUpdateIssue = serde_json::from_value(json!({
        "type": "bug", "parent": 9, "milestone": id
    }))
    .unwrap();
    assert_eq!(set.r#type, Some(Some(DbtPlanningIssueType::Bug)));
    assert_eq!(set.parent, Some(Some(9)));
    assert_eq!(set.milestone, Some(Some(Uuid::parse_str(id).unwrap())));

    let due = chrono::NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
    let m_absent: DbtPlanningUpdateMilestone = serde_json::from_value(json!({})).unwrap();
    assert!(m_absent.due_date.is_none());
    let m_cleared: DbtPlanningUpdateMilestone =
        serde_json::from_value(json!({ "due_date": null })).unwrap();
    assert_eq!(m_cleared.due_date, Some(None), "null clears due_date");
    let m_set: DbtPlanningUpdateMilestone =
        serde_json::from_value(json!({ "due_date": "2027-01-31" })).unwrap();
    assert_eq!(m_set.due_date, Some(Some(due)));
}

#[tokio::test]
async fn every_plan_error_has_its_status_and_code() {
    let cases: Vec<(PlanError, u16, &'static str, Option<Value>)> = vec![
        (
            PlanError::Invalid("bad body".into()),
            400,
            "invalid_input",
            None,
        ),
        (
            PlanError::Search {
                term: "is:banana".into(),
            },
            400,
            "plan_search_invalid",
            Some(json!({ "term": "is:banana" })),
        ),
        (
            PlanError::SearchTooMany { term: "w21".into() },
            400,
            "plan_search_invalid",
            Some(json!({ "term": "w21" })),
        ),
        (PlanError::SearchTimeout, 503, "plan_search_timeout", None),
        (
            PlanError::Stale {
                current: json!({ "title": "T", "description": "D", "version": 3 }),
            },
            409,
            "plan_issue_stale",
            Some(json!({ "current": { "title": "T", "description": "D", "version": 3 } })),
        ),
        (PlanError::ParentCycle, 409, "plan_parent_cycle", None),
        (PlanError::DepthLimit, 409, "plan_depth_limit", None),
        (PlanError::ChildrenLimit, 409, "plan_children_limit", None),
        (PlanError::LabelExists, 409, "plan_label_exists", None),
        (
            PlanError::MilestoneExists,
            409,
            "plan_milestone_exists",
            None,
        ),
        (PlanError::BranchExists, 409, "plan_branch_exists", None),
        (PlanError::LimitReached, 409, "plan_limit_reached", None),
        (
            PlanError::LinkFromDescription,
            409,
            "plan_link_from_description",
            None,
        ),
        (PlanError::NotAuthor, 403, "plan_not_author", None),
        (
            PlanError::ParentNotFound,
            422,
            "plan_parent_not_found",
            None,
        ),
        (PlanError::LabelNotFound, 422, "plan_label_not_found", None),
        (
            PlanError::MilestoneNotFound,
            422,
            "plan_milestone_not_found",
            None,
        ),
        (
            PlanError::PersonNotAllowed,
            422,
            "plan_person_not_allowed",
            None,
        ),
        (PlanError::NoGitHost, 422, "plan_no_git_host", None),
        (
            PlanError::TextTooLong {
                field: "title",
                max: 200,
            },
            422,
            "plan_text_too_long",
            Some(json!({ "field": "title", "max": 200 })),
        ),
        (
            PlanError::TooMany {
                field: "labels",
                max: 20,
            },
            422,
            "plan_too_many",
            Some(json!({ "field": "labels", "max": 20 })),
        ),
    ];
    assert_eq!(
        cases.len(),
        21,
        "every plan code of spec 9.4 and the search timeout are in the table"
    );
    for (err, want_status, want_code, want_details) in cases {
        let api: DbtApiError = err.into();
        let resp = api.into_response();
        assert_eq!(resp.status().as_u16(), want_status, "{want_code}");
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], want_code, "{body}");
        assert!(
            body["error"].as_str().is_some_and(|s| !s.is_empty()),
            "{want_code}: {body}"
        );
        match want_details {
            Some(d) => assert_eq!(body["details"], d, "{want_code}: {body}"),
            None => assert!(body.get("details").is_none(), "{want_code}: {body}"),
        }
    }
}

fn keys(v: &Value) -> BTreeSet<String> {
    v.as_object()
        .expect("a JSON object")
        .keys()
        .cloned()
        .collect()
}

fn expected(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn stamp() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(0, 0).unwrap()
}

fn empty_base() -> DbtPlanningIssueBase {
    DbtPlanningIssueBase {
        r#ref: DbtPlanningIssueRef {
            number: 1,
            key: "EG-1".into(),
            title: "Title".into(),
            state: DbtPlanningIssueState::Open,
            close_reason: None,
            status: DbtPlanningStatus::Todo,
        },
        r#type: None,
        sub_issues: DbtPlanningSubIssueCounts {
            total: 0,
            closed: 0,
        },
        assignees: vec![],
        labels: vec![],
        milestone: None,
        author: None,
        closed_by: None,
        closed_at: None,
        pull_requests: None,
        pull_requests_count: 0,
        comments_count: 0,
        created_at: stamp(),
        updated_at: stamp(),
    }
}

fn empty_issue() -> DbtPlanningIssue {
    DbtPlanningIssue {
        base: empty_base(),
        parent: None,
    }
}

#[test]
fn responses_have_every_field() {
    let issue = serde_json::to_value(empty_issue()).unwrap();
    assert_eq!(
        keys(&issue),
        expected(&[
            "author",
            "assignees",
            "close_reason",
            "closed_at",
            "closed_by",
            "comments_count",
            "created_at",
            "key",
            "labels",
            "milestone",
            "number",
            "parent",
            "pull_requests",
            "pull_requests_count",
            "state",
            "status",
            "sub_issues",
            "title",
            "type",
            "updated_at",
        ])
    );
    for null in [
        "close_reason",
        "milestone",
        "author",
        "closed_by",
        "closed_at",
        "pull_requests",
        "type",
        "parent",
    ] {
        assert_eq!(issue[null], Value::Null, "{null} is written out as null");
    }
    assert_eq!(issue["key"], "EG-1");
    assert_eq!(issue["state"], "open");
    assert_eq!(issue["status"], "todo");
    assert_eq!(keys(&issue["sub_issues"]), expected(&["total", "closed"]));

    let detail = DbtPlanningIssueDetail {
        base: empty_base(),
        description: String::new(),
        text_version: 1,
        parent: None,
        children: vec![],
        branches: vec![],
        mentions: vec![],
        viewer: DbtPlanningViewer {
            can_edit: true,
            can_delete: false,
            can_link: true,
            can_create_branch: false,
            branch_projects: None,
            branch_name: None,
        },
    };
    let detail = serde_json::to_value(detail).unwrap();
    assert_eq!(
        keys(&detail),
        expected(&[
            "author",
            "assignees",
            "branches",
            "children",
            "close_reason",
            "closed_at",
            "closed_by",
            "comments_count",
            "created_at",
            "description",
            "key",
            "labels",
            "mentions",
            "milestone",
            "number",
            "parent",
            "pull_requests",
            "pull_requests_count",
            "state",
            "status",
            "sub_issues",
            "text_version",
            "title",
            "type",
            "updated_at",
            "viewer",
        ])
    );
    assert_eq!(detail["parent"], Value::Null);
    assert_eq!(detail["branches"], json!([]), "branches start empty");
    assert_eq!(detail["mentions"], json!([]), "mentions start empty");
    assert_eq!(detail["viewer"]["can_create_branch"], false);
    assert_eq!(
        keys(&detail["viewer"]),
        expected(&[
            "can_edit",
            "can_delete",
            "can_link",
            "can_create_branch",
            "branch_projects",
            "branch_name"
        ])
    );

    let parent = DbtPlanningParentRef {
        r#ref: empty_base().r#ref,
        sub_issues: DbtPlanningSubIssueCounts {
            total: 2,
            closed: 1,
        },
    };
    assert_eq!(
        keys(&serde_json::to_value(parent).unwrap()),
        expected(&[
            "number",
            "key",
            "title",
            "state",
            "close_reason",
            "status",
            "sub_issues"
        ])
    );

    let project = DbtPlanningProjectRef {
        id: Uuid::new_v4(),
        name: "shop".into(),
    };
    let pull = DbtPlanningPullRef {
        project: project.clone(),
        number: 50,
        title: "Book refunds".into(),
        state: DbtPlanningPullState::Open,
        delivery: None,
        reverted_by: None,
        from_description: false,
        href: "https://git.example.test/acme/shop/pull/50".into(),
    };
    let pull = serde_json::to_value(pull).unwrap();
    assert_eq!(
        keys(&pull),
        expected(&[
            "project",
            "number",
            "title",
            "state",
            "delivery",
            "reverted_by",
            "from_description",
            "href"
        ])
    );
    assert_eq!(pull["delivery"], Value::Null, "delivery is null before T5");
    assert_eq!(
        pull["reverted_by"],
        Value::Null,
        "reverted_by is null before T5"
    );
    assert_eq!(keys(&pull["project"]), expected(&["id", "name"]));

    let branch = DbtPlanningBranch {
        project,
        name: "9-change-fct-revenue".into(),
        git_command: "git fetch && git switch 9-change-fct-revenue".into(),
        studio_href: None,
    };
    let branch = serde_json::to_value(branch).unwrap();
    assert_eq!(
        keys(&branch),
        expected(&["project", "name", "git_command", "studio_href"])
    );
    assert_eq!(branch["studio_href"], Value::Null);

    let entry = DbtPlanningTimelineEntry {
        id: Uuid::new_v4(),
        kind: DbtPlanningTimelineKind::Comment,
        actor: None,
        event: None,
        data: None,
        pull_request: None,
        body_md: None,
        mentions: vec![],
        created_at: stamp(),
        edited_at: None,
        deleted: false,
        can_edit: false,
        can_delete: false,
    };
    let entry = serde_json::to_value(entry).unwrap();
    assert_eq!(
        keys(&entry),
        expected(&[
            "id",
            "kind",
            "actor",
            "event",
            "data",
            "pull_request",
            "body_md",
            "mentions",
            "created_at",
            "edited_at",
            "deleted",
            "can_edit",
            "can_delete"
        ])
    );
    assert_eq!(entry["kind"], "comment");
    for null in [
        "actor",
        "event",
        "data",
        "pull_request",
        "body_md",
        "edited_at",
    ] {
        assert_eq!(entry[null], Value::Null, "{null} is written out as null");
    }

    let milestone = DbtPlanningMilestone {
        r#ref: DbtPlanningMilestoneRef {
            id: Uuid::new_v4(),
            title: "2027-01".into(),
            due_date: None,
        },
        description: String::new(),
        closed: false,
        open_issues: 0,
        closed_issues: 0,
    };
    let milestone = serde_json::to_value(milestone).unwrap();
    assert_eq!(
        keys(&milestone),
        expected(&[
            "id",
            "title",
            "due_date",
            "description",
            "closed",
            "open_issues",
            "closed_issues"
        ])
    );
    assert_eq!(milestone["due_date"], Value::Null);

    let page = DbtPlanningIssuePage {
        items: vec![],
        next_cursor: None,
        open: 0,
        closed: 0,
    };
    let page = serde_json::to_value(page).unwrap();
    assert_eq!(
        keys(&page),
        expected(&["items", "next_cursor", "open", "closed"])
    );
    assert_eq!(page["next_cursor"], Value::Null);

    let board = DbtPlanningBoard {
        name: "Data platform".into(),
        columns: vec![DbtPlanningBoardColumn {
            status: DbtPlanningStatus::InProgress,
            total: 0,
            items: vec![],
        }],
    };
    let board = serde_json::to_value(board).unwrap();
    assert_eq!(keys(&board), expected(&["name", "columns"]));
    assert_eq!(
        keys(&board["columns"][0]),
        expected(&["status", "total", "items"])
    );
    assert_eq!(board["columns"][0]["status"], "in_progress");

    let person = DbtPlanningPerson {
        id: Uuid::new_v4(),
        display_name: "Minh".into(),
        hint: None,
    };
    let person = serde_json::to_value(person).unwrap();
    assert_eq!(keys(&person), expected(&["id", "display_name", "hint"]));
    assert_eq!(person["hint"], Value::Null);

    let label = DbtPlanningLabel {
        id: Uuid::new_v4(),
        name: "bug".into(),
        color: DbtPlanningLabelColor::Gray,
    };
    let label = serde_json::to_value(label).unwrap();
    assert_eq!(keys(&label), expected(&["id", "name", "color"]));
    assert_eq!(label["color"], "gray");

    let links = DbtPlanningIssueLinkList {
        items: vec![DbtPlanningIssueLink {
            issue: empty_base().r#ref,
            from_description: true,
        }],
        can_edit: false,
    };
    let links = serde_json::to_value(links).unwrap();
    assert_eq!(keys(&links), expected(&["items", "can_edit"]));
    assert_eq!(
        keys(&links["items"][0]),
        expected(&["issue", "from_description"])
    );
}

#[test]
fn plan_search_fixture_is_valid() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/plan_search.json"
    );
    let text = std::fs::read_to_string(path).expect("read plan_search.json");
    let rows: Vec<Value> = serde_json::from_str(&text).expect("plan_search.json is valid JSON");
    assert!(
        rows.len() >= 40,
        "at least 40 examples, found {}",
        rows.len()
    );

    let mut seen = HashSet::new();
    for row in &rows {
        let q = row["q"].as_str().expect("each row has a string q");
        assert!(seen.insert(q.to_string()), "duplicate q: {q:?}");
        let want = row.get("want");
        let error = row.get("error");
        assert!(
            want.is_some() ^ error.is_some(),
            "a row has want or error, never both or neither: {q:?}"
        );
        if let Some(e) = error {
            assert_eq!(e["code"], "plan_search_invalid", "{q:?}");
            assert!(e["term"].is_string(), "error carries the term: {q:?}");
        }
        if let Some(w) = want {
            let object = w.as_object().expect("want is an object");
            for key in [
                "words",
                "key",
                "open",
                "labels",
                "assignee",
                "author",
                "milestone",
                "issue_type",
                "status",
                "reason",
                "parent",
                "no",
                "sort",
            ] {
                assert!(
                    object.contains_key(key),
                    "want has every field, missing {key}: {q:?}"
                );
            }
        }
    }

    for required in [
        "",
        "is:open",
        "is:closed",
        "label:\"needs review\"",
        "label:a label:b",
        "label:a,b",
        "type:bug type:task",
        "EG-9",
        "eg-9",
        "#9",
        "9",
        "EG-09",
        "EG-99999999999",
        "fix: a bug",
        "foo:bar",
        "label:",
        "is:banana",
        "sort:up",
        "no:cheese",
        "parent:9",
        "foo\tbar",
        "foo\u{3000}bar",
    ] {
        assert!(
            seen.contains(required),
            "the fixture holds the example {required:?}"
        );
    }
    assert!(
        rows.iter()
            .any(|r| r["q"].as_str().is_some_and(|q| q.chars().count() == 501)),
        "the fixture holds a 501-character example"
    );
}

#[test]
fn plan_timeline_fixture_is_valid() {
    use DbtPlanningTimelineEvent as Ev;

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/plan_timeline.json"
    );
    let text = std::fs::read_to_string(path).expect("read plan_timeline.json");
    let entries: Vec<DbtPlanningTimelineEntry> =
        serde_json::from_str(&text).expect("plan_timeline.json deserialises into timeline entries");

    let all_events = [
        Ev::Labeled,
        Ev::Unlabeled,
        Ev::Assigned,
        Ev::Unassigned,
        Ev::TypeChanged,
        Ev::MilestoneChanged,
        Ev::StatusChanged,
        Ev::Renamed,
        Ev::DescriptionEdited,
        Ev::ParentChanged,
        Ev::SubIssueAdded,
        Ev::SubIssueRemoved,
        Ev::Closed,
        Ev::Reopened,
        Ev::PullRequestLinked,
        Ev::PullRequestUnlinked,
        Ev::BranchCreated,
        Ev::BranchRemoved,
    ];
    assert_eq!(all_events.len(), 18);
    let want_names: BTreeSet<String> = all_events
        .iter()
        .map(|e| {
            serde_json::to_value(e)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let data_keys = expected(&[
        "from",
        "to",
        "label",
        "person",
        "milestone_from",
        "milestone_to",
        "issue",
        "reason",
        "branch",
        "by_pull_request",
    ]);

    let mut events: Vec<Ev> = Vec::new();
    let mut comments = 0;
    let mut deleted_comments = 0;
    for entry in &entries {
        match entry.kind {
            DbtPlanningTimelineKind::Comment => {
                assert!(entry.event.is_none(), "a comment has no event name");
                assert!(entry.data.is_none(), "a comment has no event data");
                if entry.deleted {
                    deleted_comments += 1;
                    assert!(
                        entry.body_md.is_none(),
                        "a deleted comment keeps its place without text"
                    );
                } else {
                    comments += 1;
                    assert!(entry.body_md.is_some(), "a comment has text");
                }
            }
            DbtPlanningTimelineKind::Event => {
                let ev = entry.event.expect("an event has a name");
                events.push(ev);
                let data = entry.data.as_ref().expect("an event has data");
                let value = serde_json::to_value(data).unwrap();
                assert_eq!(
                    keys(&value),
                    data_keys,
                    "{ev:?}: every field of data is written"
                );
                match ev {
                    Ev::Labeled | Ev::Unlabeled => {
                        let label = data.label.clone().expect("a label");
                        assert_eq!(label.name, if ev == Ev::Labeled { "urgent" } else { "bug" });
                        assert!(data.from.is_none() && data.to.is_none());
                        assert!(data.person.is_none() && data.issue.is_none());
                    }
                    Ev::Assigned | Ev::Unassigned => {
                        let person = data.person.clone().expect("a person");
                        assert_eq!(
                            person.display_name,
                            if ev == Ev::Assigned { "Lan" } else { "Ha" }
                        );
                        assert!(data.label.is_none() && data.issue.is_none());
                    }
                    Ev::TypeChanged => {
                        assert_eq!(data.from.as_deref(), Some("bug"));
                        assert_eq!(data.to.as_deref(), Some("task"));
                    }
                    Ev::MilestoneChanged => {
                        let from = data.milestone_from.clone().expect("milestone_from");
                        let to = data.milestone_to.clone().expect("milestone_to");
                        assert_eq!(from.title, "2027-01");
                        assert_eq!(to.title, "2027-02");
                        assert_eq!(from.due_date, chrono::NaiveDate::from_ymd_opt(2027, 1, 31));
                        assert!(data.from.is_none() && data.to.is_none());
                    }
                    Ev::StatusChanged => {
                        assert_eq!(data.from.as_deref(), Some("todo"));
                        assert_eq!(data.to.as_deref(), Some("in_progress"));
                    }
                    Ev::Renamed => {
                        assert_eq!(data.from.as_deref(), Some("Revenue figures"));
                        assert_eq!(
                            data.to.as_deref(),
                            Some("Revenue figures Finance can trust")
                        );
                    }
                    Ev::DescriptionEdited => {
                        assert_eq!(data.from.as_deref(), Some("1"));
                        assert_eq!(data.to.as_deref(), Some("2"));
                    }
                    Ev::ParentChanged => {
                        assert_eq!(data.from.as_deref(), Some("EG-1"));
                        assert_eq!(data.to.as_deref(), Some("EG-3"));
                    }
                    Ev::SubIssueAdded | Ev::SubIssueRemoved => {
                        let issue = data.issue.as_ref().expect("an issue ref");
                        assert_eq!(issue.number, 5);
                        assert_eq!(issue.key, "EG-5");
                        assert_eq!(issue.title, "Rebuild the last 90 days once");
                        if ev == Ev::SubIssueAdded {
                            assert_eq!(issue.state, DbtPlanningIssueState::Open);
                            assert_eq!(issue.status, DbtPlanningStatus::Todo);
                        } else {
                            assert_eq!(issue.state, DbtPlanningIssueState::Closed);
                            assert_eq!(issue.close_reason, Some(DbtPlanningCloseReason::Completed));
                            assert_eq!(issue.status, DbtPlanningStatus::Done);
                        }
                    }
                    Ev::Closed => {
                        assert_eq!(data.reason, Some(DbtPlanningCloseReason::Completed));
                        assert!(data.from.is_none() && data.branch.is_none());
                    }
                    Ev::Reopened => {
                        let v = serde_json::to_value(data).unwrap();
                        assert!(
                            v.as_object()
                                .unwrap()
                                .iter()
                                .all(|(k, val)| k == "by_pull_request"
                                    && val == &Value::Bool(false)
                                    || k != "by_pull_request" && val.is_null()),
                            "reopened has no data fields but by_pull_request: false"
                        );
                    }
                    Ev::PullRequestLinked | Ev::PullRequestUnlinked => {
                        let v = serde_json::to_value(data).unwrap();
                        assert!(
                            v.as_object()
                                .unwrap()
                                .iter()
                                .all(|(k, val)| k == "by_pull_request"
                                    && val == &Value::Bool(false)
                                    || k != "by_pull_request" && val.is_null()),
                            "{ev:?} names its pull request in pull_request, not data"
                        );
                    }
                    Ev::BranchCreated | Ev::BranchRemoved => {
                        let branch = data.branch.as_ref().expect("a branch");
                        assert_eq!(branch.project.name, "shop");
                        assert_eq!(branch.name, "9-change-fct-revenue");
                        assert!(data.from.is_none() && data.to.is_none());
                    }
                }
            }
        }
    }

    let names: BTreeSet<String> = events
        .iter()
        .map(|e| {
            serde_json::to_value(e)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(events.len(), names.len(), "every event name appears once");
    assert_eq!(
        names, want_names,
        "the fixture holds every event name of spec 9.2"
    );
    assert_eq!(comments, 1, "exactly one comment");
    assert_eq!(deleted_comments, 1, "exactly one deleted comment");

    let with_pull_request: BTreeSet<String> = entries
        .iter()
        .filter_map(|e| {
            e.pull_request.as_ref().map(|_| {
                serde_json::to_value(e.event.expect("an event"))
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string()
            })
        })
        .collect();
    assert_eq!(
        with_pull_request,
        [
            "closed".to_string(),
            "pull_request_linked".to_string(),
            "pull_request_unlinked".to_string()
        ]
        .into_iter()
        .collect(),
        "only events naming a pull request carry the typed field"
    );
    let closed = entries
        .iter()
        .find(|e| e.event == Some(Ev::Closed))
        .unwrap();
    let pull = closed
        .pull_request
        .as_ref()
        .expect("closed names its pull request");
    assert_eq!(pull.project.name, "shop");
    assert_eq!(pull.number, 50);
    assert_eq!(pull.state, DbtPlanningPullState::Merged);

    // `by_pull_request` is written on every event and is true only on the close a merge caused.
    for entry in &entries {
        if let Some(data) = &entry.data {
            assert_eq!(
                data.by_pull_request,
                entry.event == Some(Ev::Closed),
                "{:?}: by_pull_request is true only on closed by a merge",
                entry.event
            );
        }
    }

    // `issue_linked` and `issue_unlinked` belong to the pull request timeline, not this one.
    for name in ["issue_linked", "issue_unlinked"] {
        assert!(
            serde_json::from_value::<Ev>(json!(name)).is_err(),
            "{name} is not an issue timeline event"
        );
    }
}
