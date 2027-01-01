//! The pull request list of a workspace (slice A10, T8a): spec 9.1 operation 26 and 9.3.

mod common;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use common::planning_links::{add_project, ctx, LinkCtx};
use common::User;
use serde_json::Value;
use uuid::Uuid;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn query(pairs: &[(&str, &str)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    let text = s.finish();
    if text.is_empty() {
        String::new()
    } else {
        format!("?{text}")
    }
}

async fn list(c: &LinkCtx, who: &User, pairs: &[(&str, &str)]) -> (StatusCode, Value) {
    c.fx.send(
        "GET",
        &format!("/change-requests{}", query(pairs)),
        Some(who),
        true,
    )
    .await
}

async fn search(c: &LinkCtx, q: &str) -> Value {
    let (s, b) = list(c, &c.writer, &[("q", q), ("limit", "100")]).await;
    assert_eq!(s, StatusCode::OK, "{q}: {b}");
    b
}

fn numbers(body: &Value) -> Vec<i64> {
    body["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items: {body}"))
        .iter()
        .map(|i| i["number"].as_i64().unwrap())
        .collect()
}

fn counts(body: &Value) -> (i64, i64) {
    (
        body["open"].as_i64().unwrap(),
        body["closed"].as_i64().unwrap(),
    )
}

struct Pr<'a> {
    project: Uuid,
    number: i32,
    title: &'a str,
    status: &'a str,
    draft: bool,
    head: &'a str,
    login: &'a str,
    author: Option<Uuid>,
    at: DateTime<Utc>,
}

/// Open, not a draft, written by `octo`, `number` minutes after a fixed instant.
fn pr(c: &LinkCtx, number: i32) -> Pr<'static> {
    Pr {
        project: c.pid,
        number,
        title: "Change a model",
        status: "open",
        draft: false,
        head: "feat",
        login: "octo",
        author: None,
        at: DateTime::from_timestamp(1_790_000_000, 0).unwrap() + Duration::minutes(number.into()),
    }
}

async fn insert(c: &LinkCtx, p: Pr<'_>) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.change_requests (project_id, number, title, status, draft, head_branch, \
           base_branch, head_sha, host_url, author_login, author_user_id, created_at, updated_at, \
           merged_at, closed_at) \
         VALUES ($1, $2, $3, $4, $5, $6, 'main', $7, 'https://git.example.test/x', $8, $9, $10, $10, \
           CASE WHEN $4 = 'merged' THEN $10 END, CASE WHEN $4 <> 'open' THEN $10 END) RETURNING id",
    )
    .bind(p.project)
    .bind(p.number)
    .bind(p.title)
    .bind(p.status)
    .bind(p.draft)
    .bind(format!("{}-{}", p.head, p.number))
    .bind(HEAD)
    .bind(p.login)
    .bind(p.author)
    .bind(p.at)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap()
}

async fn review(c: &LinkCtx, cr: Uuid, who: Uuid, verdict: &str) {
    sqlx::query(
        "INSERT INTO dbt.cr_reviews (project_id, cr_id, reviewer_user_id, verdict, source, head_sha) \
         SELECT project_id, id, $2, $3, 'egret', head_sha FROM dbt.change_requests WHERE id = $1",
    )
    .bind(cr)
    .bind(who)
    .bind(verdict)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
}

/// A minor change at its head, with its files loaded: one approval is enough under the
/// default policy.
async fn minor(c: &LinkCtx, cr: Uuid) {
    sqlx::query("UPDATE dbt.change_requests SET change_class = 'minor', class_head_sha = head_sha WHERE id = $1")
        .bind(cr)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    loaded(c, cr).await;
}

/// The files of the change at its head are loaded.
async fn loaded(c: &LinkCtx, cr: Uuid) {
    sqlx::query(
        "INSERT INTO dbt.cr_snapshots (cr_id, project_id, head_sha, verified, files) \
         SELECT id, project_id, head_sha, true, '[{\"path\":\"models/a.sql\",\"status\":\"modified\",\"additions\":1,\"deletions\":0}]'::jsonb \
           FROM dbt.change_requests WHERE id = $1",
    )
    .bind(cr)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn rights() {
    let c = ctx().await;
    let n = c.issue(&c.writer, "Fix revenue").await;
    let cr = insert(&c, pr(&c, 1)).await;
    sqlx::query(
        "INSERT INTO dbt.plan_links (workspace_id, issue_id, change_request_id, project_id, source) \
         SELECT workspace_id, id, $2, $4, 'person' FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $3",
    )
    .bind(c.fx.ws.0)
    .bind(cr)
    .bind(n)
    .bind(c.pid)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    let (s, b) = list(&c, &c.writer, &[]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["items"][0]["issues"][0]["number"], n, "{b}");
    assert_eq!(b["items"][0]["project"]["id"], c.pid.to_string());
    assert_eq!(b["items"][0]["ci"], "none");
    assert_eq!(b["items"][0]["state"], "open");

    // No dbt:plan:read: the list, with the linked issues left out.
    let (s, b) = list(&c, &c.blind, &[]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["items"][0]["issues"].is_null(), "{b}");

    // No dbt:cr:read.
    let (s, b) = list(&c, &c.nocr, &[]).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

#[tokio::test]
async fn another_workspace_is_not_seen() {
    let a = ctx().await;
    let b = ctx().await;
    insert(&a, pr(&a, 1)).await;
    insert(&b, pr(&b, 2)).await;
    assert_eq!(numbers(&search(&a, "").await), vec![1]);
    let (s, body) =
        a.fx.send("GET", "/change-requests", Some(&b.writer), true)
            .await;
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s} {body}"
    );
}

#[tokio::test]
async fn every_term() {
    let c = ctx().await;
    let dev = c.fx.member("ws_editor").await;
    sqlx::query("UPDATE users SET name = 'Minh Tran' WHERE id = $1")
        .bind(dev.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let other = add_project(
        &c.fx,
        &c.admin,
        &format!("acme/{}", Uuid::new_v4().simple()),
    )
    .await;
    sqlx::query("UPDATE dbt.projects SET name = 'Marketing' WHERE id = $1")
        .bind(other.pid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    insert(
        &c,
        Pr {
            title: "Add orders 100% test",
            ..pr(&c, 1)
        },
    )
    .await;
    insert(
        &c,
        Pr {
            draft: true,
            author: Some(dev.id),
            ..pr(&c, 2)
        },
    )
    .await;
    insert(
        &c,
        Pr {
            status: "merged",
            login: "Lan",
            ..pr(&c, 3)
        },
    )
    .await;
    insert(
        &c,
        Pr {
            status: "closed",
            ..pr(&c, 4)
        },
    )
    .await;
    insert(
        &c,
        Pr {
            project: other.pid,
            title: "See #1 later",
            ..pr(&c, 50)
        },
    )
    .await;

    for (q, want) in [
        ("", vec![50, 4, 3, 2, 1]),
        ("is:open", vec![50, 2, 1]),
        ("IS:CLOSED", vec![4, 3]),
        ("is:merged", vec![3]),
        ("is:draft", vec![2]),
        ("is:closed is:open", vec![50, 2, 1]),
        ("orders 100%", vec![1]),
        ("10_%", vec![]),
        ("#3", vec![3]),
        ("#1", vec![50, 1]),
        ("project:marketing", vec![50]),
        ("project:\"no such\"", vec![]),
        ("head:feat-3", vec![3]),
        ("head:FEAT-3", vec![]),
        ("author:lan", vec![3]),
        ("author:\"Minh Tran\"", vec![2]),
        ("foo:bar", vec![]),
    ] {
        assert_eq!(numbers(&search(&c, q).await), want, "{q}");
    }
    let me = format!("author:{}", dev.id);
    assert_eq!(numbers(&search(&c, &me).await), vec![2]);
    let (s, b) = list(&c, &dev, &[("q", "author:@me")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(numbers(&b), vec![2]);

    let states = search(&c, "").await;
    let state: Vec<&str> = states["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["state"].as_str().unwrap())
        .collect();
    assert_eq!(state, ["open", "closed", "merged", "draft", "open"]);

    // Counts obey the search without is:.
    assert_eq!(counts(&search(&c, "is:merged").await), (3, 2));
    assert_eq!(counts(&search(&c, "is:draft").await), (3, 2));
    assert_eq!(
        counts(&search(&c, "is:open project:marketing").await),
        (1, 0)
    );
    assert_eq!(counts(&search(&c, "is:open author:lan").await), (0, 1));
}

#[tokio::test]
async fn bad_searches_and_the_limits() {
    let c = ctx().await;
    let twenty = (0..20)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let many = format!("{twenty} w20");
    let long = "a".repeat(501);
    for (q, term) in [
        ("is:nope", "is:nope"),
        ("review:nope", "review:nope"),
        (many.as_str(), "w20"),
        (long.as_str(), long.as_str()),
        ("a\0b", "a\0b"),
    ] {
        let (s, b) = list(&c, &c.writer, &[("q", q)]).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}: {b}");
        assert_eq!(b["code"], "plan_search_invalid", "{q}");
        assert_eq!(b["details"]["term"], term, "{q}");
    }
    // The same word twice is one term.
    search(&c, &format!("{twenty} W0 w1")).await;
}

#[tokio::test]
async fn an_approval_waits_while_the_file_list_is_unverified() {
    let c = ctx().await;
    let author = c.fx.member("ws_editor").await;
    let reviewer = c.fx.member("ws_editor").await;
    let owner = c.fx.member("ws_editor").await;
    let cr = insert(
        &c,
        Pr {
            author: Some(author.id),
            ..pr(&c, 1)
        },
    )
    .await;
    minor(&c, cr).await;
    review(&c, cr, reviewer.id, "approve").await;
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc, errors, loaded_at) \
         VALUES ($1, $2, '[]', now())",
    )
    .bind(c.pid)
    .bind(serde_json::json!({
        "version": 1,
        "review": {"required_approvals": 1, "dismiss_stale": true, "allow_self_approval": false,
                   "model_extending": {"required_approvals": 1, "require": []}},
        "merge": {"methods": ["squash"], "require_mergeable": true},
        "checks": {"required": [], "custom": []},
        "owners": [{"paths": ["models/finance/**"], "owners": [format!("user:{}", owner.id)],
                    "approvals": 1}],
        "project_owners": [], "protected_paths": [],
        "design_gate": {"enabled": false, "path": "designs/", "status": "approved", "require": "changed"},
    }))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    // The stored files touch nothing the owner rule names.
    assert_eq!(search(&c, "").await["items"][0]["review"], "approved");
    sqlx::query("UPDATE dbt.cr_snapshots SET verified = false")
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(search(&c, "").await["items"][0]["review"], "required");
}

#[tokio::test]
async fn review_states() {
    let c = ctx().await;
    let author = c.fx.member("ws_editor").await;
    let reviewer = c.fx.member("ws_editor").await;
    let outsider = c.fx.member("dbt_plan_reader").await;
    let by = |n| Pr {
        author: Some(author.id),
        ..pr(&c, n)
    };
    // 1 nobody reviewed; 2 approved; 3 changes requested; 4 approved by someone without
    // dbt:review; 5 approved by the author; 6 approved, but the class is not known (needs 2);
    // 7 merged and approved; 8 draft; 9 merged without a review; 10 class not known and two
    // approvals.
    let second = c.fx.member("ws_editor").await;
    let ids = [
        insert(&c, by(1)).await,
        insert(&c, by(2)).await,
        insert(&c, by(3)).await,
        insert(&c, by(4)).await,
        insert(&c, by(5)).await,
        insert(&c, by(6)).await,
        insert(
            &c,
            Pr {
                status: "merged",
                ..by(7)
            },
        )
        .await,
        insert(
            &c,
            Pr {
                draft: true,
                ..by(8)
            },
        )
        .await,
        insert(
            &c,
            Pr {
                status: "merged",
                ..by(9)
            },
        )
        .await,
        insert(&c, by(10)).await,
    ];
    loaded(&c, ids[9]).await;
    review(&c, ids[9], reviewer.id, "approve").await;
    review(&c, ids[9], second.id, "approve").await;
    for i in [0, 1, 2, 3, 4, 6, 8] {
        minor(&c, ids[i]).await;
    }
    review(&c, ids[1], reviewer.id, "approve").await;
    review(&c, ids[2], reviewer.id, "request_changes").await;
    review(&c, ids[3], outsider.id, "approve").await;
    review(&c, ids[4], author.id, "approve").await;
    review(&c, ids[5], reviewer.id, "approve").await;
    review(&c, ids[6], reviewer.id, "approve").await;

    let b = search(&c, "").await;
    let got: Vec<(i64, Option<&str>)> = b["items"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .map(|i| (i["number"].as_i64().unwrap(), i["review"].as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (1, Some("required")),
            (2, Some("approved")),
            (3, Some("changes_requested")),
            (4, Some("required")),
            (5, Some("required")),
            (6, Some("required")),
            (7, Some("approved")),
            (8, None),
            (9, None),
            (10, Some("approved")),
        ]
    );
    let b = search(&c, "review:approved").await;
    assert_eq!(numbers(&b), vec![10, 7, 2]);
    assert_eq!(counts(&b), (2, 1));
    assert_eq!(
        numbers(&search(&c, "is:open review:approved").await),
        vec![10, 2]
    );
    assert_eq!(
        numbers(&search(&c, "review:changes-requested").await),
        vec![3]
    );
    let b = search(&c, "is:open review:required").await;
    assert_eq!(numbers(&b), vec![6, 5, 4, 1]);
    assert_eq!(counts(&b), (4, 0));

    // The list says what the merge gate says. Only pull requests whose class the fixture did
    // not set: the gate computes the class anew and stores it.
    for (n, want) in [(10, "met"), (6, "unmet")] {
        let (s, gate) =
            c.fx.send(
                "GET",
                &format!("/projects/{}/change-requests/{n}/gate", c.pid),
                Some(&c.admin),
                false,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{gate}");
        let approvals = gate["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "approvals")
            .unwrap();
        assert_eq!(approvals["status"], want, "{n}: {gate}");
    }

    // Pages of a review: search follow each other.
    let (s, first) = list(&c, &c.writer, &[("q", "review:required"), ("limit", "3")]).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    assert_eq!(numbers(&first), vec![6, 5, 4]);
    let cursor = first["next_cursor"].as_str().unwrap();
    let (_, second) = list(
        &c,
        &c.writer,
        &[("q", "review:required"), ("limit", "3"), ("cursor", cursor)],
    )
    .await;
    assert_eq!(numbers(&second), vec![1]);
    assert!(second["next_cursor"].is_null());
}

#[tokio::test]
async fn cursor_with_equal_times() {
    let c = ctx().await;
    let at = DateTime::from_timestamp(1_790_000_000, 0).unwrap();
    for n in 1..=7 {
        insert(&c, Pr { at, ..pr(&c, n) }).await;
    }
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let mut pairs = vec![("q", "is:open"), ("limit", "3")];
        if !cursor.is_empty() {
            pairs.push(("cursor", cursor.as_str()));
        }
        let (s, b) = list(&c, &c.writer, &pairs).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        seen.extend(numbers(&b));
        match b["next_cursor"].as_str() {
            Some(n) => cursor = n.to_string(),
            None => break,
        }
    }
    assert_eq!(seen.len(), 7, "{seen:?}");
    seen.sort_unstable();
    assert_eq!(seen, (1..=7).collect::<Vec<_>>());
    // A cursor belongs to its search.
    let (_, b) = list(&c, &c.writer, &[("q", "is:open"), ("limit", "3")]).await;
    let other = b["next_cursor"].as_str().unwrap().to_string();
    let (s, b) = list(&c, &c.writer, &[("q", "is:closed"), ("cursor", &other)]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "invalid_cursor");
}

#[tokio::test]
async fn the_statement_count_does_not_grow_with_the_page() {
    let c = ctx().await;
    let reviewer = c.fx.member("ws_editor").await;
    let author = c.fx.member("ws_editor").await;
    let n = c.issue(&c.writer, "Fix revenue").await;
    for i in 1..=60 {
        let cr = insert(
            &c,
            Pr {
                author: Some(author.id),
                ..pr(&c, i)
            },
        )
        .await;
        minor(&c, cr).await;
        review(&c, cr, reviewer.id, "approve").await;
        sqlx::query(
            "INSERT INTO dbt.plan_links (workspace_id, issue_id, change_request_id, source) \
             SELECT workspace_id, id, $2, 'person' FROM dbt.plan_issues \
              WHERE workspace_id = $1 AND number = $3 AND $4 <= 9",
        )
        .bind(c.fx.ws.0)
        .bind(cr)
        .bind(n)
        .bind(i)
        .execute(&c.fx.db.pool)
        .await
        .ok();
    }
    search(&c, "").await;
    for q in ["is:open", "review:approved"] {
        let one = [("q", q), ("limit", "1")];
        let fifty = [("q", q), ("limit", "50")];
        let ((s1, b1), t1) = count_statements_text(list(&c, &c.writer, &one)).await;
        let ((s2, b2), t2) = count_statements_text(list(&c, &c.writer, &fifty)).await;
        assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK), "{b1} {b2}");
        assert_eq!((numbers(&b1).len(), numbers(&b2).len()), (1, 50));
        let ours = |t: &[String]| {
            t.iter()
                .filter(|s| s.contains("dbt.") || s.contains("user_groups"))
                .count()
        };
        assert!(ours(&t1) > 0, "the counter saw the queries");
        assert_eq!(ours(&t1), ours(&t2), "{q}: {t2:#?}");
    }
}

/// The 5 s limit holds for the whole request, the deciding of the review states included, and not
/// only for the first query.
#[tokio::test]
async fn a_list_that_takes_too_long_to_decide_is_a_timeout() {
    let c = ctx().await;
    let cr = insert(&c, pr(&c, 1)).await;
    minor(&c, cr).await;
    let mut held = c.fx.db.pool.begin().await.unwrap();
    // Read only while the review states are decided.
    sqlx::query("LOCK TABLE dbt.project_policy IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    for q in ["", "review:required"] {
        let (s, b) = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            list(&c, &c.writer, &[("q", q)]),
        )
        .await
        .unwrap_or_else(|_| panic!("{q:?}: no answer within 15 s"));
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{q:?}: {b}");
        assert_eq!(b["code"], "plan_search_timeout", "{q:?}: {b}");
    }
}

#[tokio::test]
async fn the_owners_of_a_policy_are_read_in_a_fixed_number_of_statements() {
    let c = ctx().await;
    let cr = insert(&c, pr(&c, 1)).await;
    minor(&c, cr).await;
    let mut seen = Vec::new();
    for owners in [
        vec!["group:a", "role:ws_admin"],
        vec![
            "group:a",
            "group:b",
            "group:c",
            "role:ws_admin",
            "role:ws_editor",
        ],
    ] {
        sqlx::query(
            "INSERT INTO dbt.project_policy (project_id, doc, errors, loaded_at) \
             VALUES ($1, $2, '[]', now()) \
             ON CONFLICT (project_id) DO UPDATE SET doc = EXCLUDED.doc",
        )
        .bind(c.pid)
        .bind(serde_json::json!({
            "version": 1,
            "review": {"required_approvals": 1, "dismiss_stale": true, "allow_self_approval": false,
                       "model_extending": {"required_approvals": 2, "require": []}},
            "merge": {"methods": ["squash"], "require_mergeable": true},
            "checks": {"required": [], "custom": []},
            "owners": [], "project_owners": owners, "protected_paths": [],
            "design_gate": {"enabled": false, "path": "designs/", "status": "approved", "require": "changed"},
        }))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
        search(&c, "").await;
        let ((s, b), texts) = count_statements_text(list(&c, &c.writer, &[])).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        seen.push(
            texts
                .iter()
                .filter(|t| t.contains("dbt.") || t.contains("user_groups"))
                .count(),
        );
    }
    assert_eq!(seen[0], seen[1], "{seen:?}");
}

#[tokio::test]
async fn an_author_without_a_name_is_never_shown_by_email() {
    let c = ctx().await;
    let author = c.fx.member("ws_editor").await;
    let by = |n, login| Pr {
        author: Some(author.id),
        login,
        ..pr(&c, n)
    };
    let cr = insert(&c, by(1, "octo")).await;
    review(&c, cr, author.id, "approve").await;
    sqlx::query("UPDATE dbt.change_requests SET closed_by = $2 WHERE id = $1")
        .bind(cr)
        .bind(author.id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let one = format!("/projects/{}/change-requests/1", c.pid);
    let (s, said) =
        c.fx.send_json(
            "POST",
            &format!("{one}/comments"),
            Some(&author),
            true,
            r#"{"body_md":"hello"}"#,
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{said}");
    // An owner of a changed path, without a host login: the merge box waits on them by name.
    let owner = c.fx.member("ws_editor").await;
    // The gate loads files only for a head the host confirms.
    let n = common::forge_open(&c.repo, "feat-1", false);
    common::forge_change(&c.repo, n, |pr| pr.head_sha = HEAD.into());
    common::forge_files(&c.repo, n, &[("models/a.sql", "modified", 1, 1)]);
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc, errors, loaded_at) \
         VALUES ($1, $2, '[]', now())",
    )
    .bind(c.pid)
    .bind(serde_json::json!({
        "version": 1,
        "review": {"required_approvals": 1, "dismiss_stale": true, "allow_self_approval": false,
                   "model_extending": {"required_approvals": 1, "require": []}},
        "merge": {"methods": ["squash"], "require_mergeable": true},
        "checks": {"required": [], "custom": []},
        "owners": [{"paths": ["models/**"], "owners": [format!("user:{}", owner.id)],
                    "approvals": 1}],
        "project_owners": [], "protected_paths": [],
        "design_gate": {"enabled": false, "path": "designs/", "status": "approved", "require": "changed"},
    }))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    for name in ["", "  ", "someone@example.test"] {
        sqlx::query("UPDATE users SET name = $2 WHERE id IN ($1, $3)")
            .bind(author.id)
            .bind(name)
            .bind(owner.id)
            .execute(&c.fx.db.pool)
            .await
            .unwrap();
        let (s, gate) =
            c.fx.send("GET", &format!("{one}/gate"), Some(&author), false)
                .await;
        assert_eq!(s, StatusCode::OK, "{gate}");
        assert!(
            gate.to_string()
                .contains(r#""display_name":"Unknown user""#),
            "{name:?}: {gate}"
        );
        assert!(!gate.to_string().contains('@'), "{name:?}: {gate}");
        let b = search(&c, "").await;
        assert_eq!(
            b["items"][0]["author"]["user"]["display_name"], "octo",
            "{b}"
        );
        assert!(!b.to_string().contains('@'), "{b}");
        // The pull request page: the detail, its reviews and its timeline.
        for tail in ["", "/reviews", "/timeline"] {
            let (s, b) =
                c.fx.send("GET", &format!("{one}{tail}"), Some(&author), false)
                    .await;
            assert_eq!(s, StatusCode::OK, "{tail}: {b}");
            assert!(!b.to_string().contains('@'), "{name:?} {tail}: {b}");
        }
    }
}

/// Five thousand pull requests of two projects, every tenth one reviewed.
async fn five_thousand(c: &LinkCtx) {
    let dev = c.fx.member("ws_editor").await;
    sqlx::query(
        "INSERT INTO dbt.change_requests (project_id, number, title, status, head_branch, \
           base_branch, head_sha, host_url, author_login, created_at, updated_at) \
         SELECT $1, g, 'Change model ' || g, CASE WHEN g % 5 = 0 THEN 'open' ELSE 'merged' END, \
                'feat-' || g, 'main', $2, 'https://git.example.test/x', 'octo', \
                now() - make_interval(mins => g), now() \
           FROM generate_series(1, 5000) g",
    )
    .bind(c.pid)
    .bind(HEAD)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.cr_reviews (project_id, cr_id, reviewer_user_id, verdict, source, head_sha) \
         SELECT project_id, id, $1, 'approve', 'egret', head_sha FROM dbt.change_requests \
          WHERE number % 10 = 0",
    )
    .bind(dev.id)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE dbt.change_requests, dbt.cr_reviews")
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn five_thousand_pull_requests_are_listed_in_time() {
    let c = ctx().await;
    five_thousand(&c).await;
    for q in [
        "is:open",
        "is:closed",
        "model 77",
        "is:open review:required",
        "review:approved",
    ] {
        let mut times = Vec::new();
        for _ in 0..20 {
            let t = std::time::Instant::now();
            search(&c, q).await;
            times.push(t.elapsed().as_millis());
        }
        times.sort_unstable();
        println!(
            "5000 rows, {q:?}: median {} ms, p95 {} ms",
            times[10], times[18]
        );
        assert!(times[18] < 3_000, "{q}: {times:?}");
    }
}

// ── Statement counter ───────────────────────────────────────────────────────

type Captured = (std::thread::ThreadId, String);
type QueryLog = std::sync::Mutex<Vec<Captured>>;

static QUERY_LOG: std::sync::OnceLock<std::sync::Arc<QueryLog>> = std::sync::OnceLock::new();

#[derive(Clone)]
struct QueryCapture(std::sync::Arc<QueryLog>);

impl<S> tracing_subscriber::Layer<S> for QueryCapture
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        struct Sql(String);
        impl tracing::field::Visit for Sql {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(&format!("{v:?} "));
                }
            }
            fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(v);
                    self.0.push(' ');
                }
            }
        }
        let mut sql = Sql(String::new());
        event.record(&mut sql);
        // The pool's own check before it hands a connection out.
        if sql.0.contains("pool_check") {
            return;
        }
        self.0
            .lock()
            .unwrap()
            .push((std::thread::current().id(), sql.0));
    }
}

fn install_query_capture() {
    use tracing_subscriber::layer::SubscriberExt;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let seen = QUERY_LOG
            .get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(Vec::new())))
            .clone();
        let subscriber =
            tracing_subscriber::registry().with(tracing_subscriber::Layer::with_filter(
                QueryCapture(seen),
                tracing_subscriber::filter::Targets::new()
                    .with_target("sqlx::query", tracing::Level::TRACE),
            ));
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
}

async fn count_statements_text<T>(fut: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
    install_query_capture();
    let me = std::thread::current().id();
    let log = QUERY_LOG.get().expect("installed");
    let before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(thread, _)| *thread == me)
        .count();
    let out = fut.await;
    let all = log.lock().unwrap();
    let texts: Vec<String> = all
        .iter()
        .filter(|(thread, _)| *thread == me)
        .skip(before)
        .map(|(_, sql)| sql.clone())
        .collect();
    (out, texts)
}
