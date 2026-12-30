//! The tree rules of the planning store (slice A10, T2a-1): the one tree lock, 8 levels,
//! 100 sub-issues, cycles, soft delete (spec 4.3 and 4.4).
//!
//! DB-gated: with no database a test skips only when `EGRET_ALLOW_DB_SKIP` is set and
//! otherwise fails, as every database-gated suite in this workspace does.

use std::sync::LazyLock;
use std::time::Duration;

use egret_dbt::planning::errors::{PlanError, StoreError};
use egret_dbt::planning::store::{self, Actor, IssuePatch, NewIssue, PersonGate, Written};
use egret_dbt::planning::tree;
use egret_dbt::DbtApiError;
use egret_dbt_api::{DbtPlanningCloseReason, DbtPlanningIssueType, DbtPlanningStatus};
use egret_metastore::Db;
use serde_json::{json, Value};
use uuid::Uuid;

/// Nextest runs each test in its own process and database; `cargo test` shares one database
/// between the tests of this binary, so the forced races take turns.
static FORCED: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// These tests are not about who may be assigned; assignee permission is tested on the
/// HTTP routes (planning_people / planning_issues).
struct AllowAll;

#[async_trait::async_trait]
impl PersonGate for AllowAll {
    async fn may_assign(&self, _user: Uuid) -> Result<bool, StoreError> {
        Ok(true)
    }
}

async fn connect() -> Option<Db> {
    let url = egret_test_db::url().await?;
    Some(
        Db::connect(&url, 10)
            .await
            .expect("connect the test database"),
    )
}

async fn user(db: &Db) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status) \
         VALUES ($1, 'U', 'local', 'active') RETURNING id",
    )
    .bind(format!("u-{}@test.local", Uuid::new_v4().simple()))
    .fetch_one(&db.pool)
    .await
    .expect("seed user")
}

async fn workspace(db: &Db) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, 'W')")
        .bind(id)
        .bind(format!("s-{}", id.simple()))
        .execute(&db.pool)
        .await
        .expect("seed workspace");
    id
}

async fn seed_label(db: &Db, ws: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, $2) RETURNING id",
    )
    .bind(ws)
    .bind(name)
    .fetch_one(&db.pool)
    .await
    .expect("seed label")
}

async fn seed_milestone(db: &Db, ws: Uuid, title: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, $2) RETURNING id",
    )
    .bind(ws)
    .bind(title)
    .fetch_one(&db.pool)
    .await
    .expect("seed milestone")
}

fn new_issue(title: &str) -> NewIssue {
    NewIssue {
        title: title.into(),
        description: String::new(),
        r#type: None,
        status: DbtPlanningStatus::Todo,
        parent: None,
        milestone: None,
        assignees: vec![],
        labels: vec![],
    }
}

fn set_parent(number: Option<i32>) -> IssuePatch {
    IssuePatch {
        parent: Some(number),
        ..Default::default()
    }
}

async fn create_in(db: &Db, ws: Uuid, by: Uuid, new: NewIssue) -> Written {
    let mut tx = db.pool.begin().await.unwrap();
    let w = store::create(&mut tx, ws, by, new, &AllowAll)
        .await
        .expect("create issue");
    tx.commit().await.unwrap();
    w
}

async fn create_err(db: &Db, ws: Uuid, by: Uuid, new: NewIssue) -> StoreError {
    let mut tx = db.pool.begin().await.unwrap();
    let err = store::create(&mut tx, ws, by, new, &AllowAll)
        .await
        .expect_err("create must be refused");
    tx.rollback().await.ok();
    err
}

async fn update_in(
    db: &Db,
    ws: Uuid,
    by: Uuid,
    number: i32,
    patch: IssuePatch,
) -> Result<Written, StoreError> {
    let mut tx = db.pool.begin().await.unwrap();
    match store::update(&mut tx, ws, by, number, patch, &AllowAll).await {
        Ok(w) => {
            tx.commit().await.unwrap();
            Ok(w)
        }
        Err(e) => {
            tx.rollback().await.ok();
            Err(e)
        }
    }
}

async fn close_in(
    db: &Db,
    ws: Uuid,
    actor: &Actor,
    issues: &[Uuid],
    reason: DbtPlanningCloseReason,
) -> Vec<i32> {
    let mut tx = db.pool.begin().await.unwrap();
    let closed = store::close(&mut tx, ws, actor, issues, reason)
        .await
        .expect("close issue");
    tx.commit().await.unwrap();
    closed
}

async fn err_body(e: StoreError) -> (u16, Value) {
    let api: DbtApiError = e.into();
    let resp = axum::response::IntoResponse::into_response(api);
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn parent_of(db: &Db, ws: Uuid, id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT parent_id FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2")
        .bind(ws)
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn status_of_id(db: &Db, ws: Uuid, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2")
        .bind(ws)
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap()
}

async fn close_reason_of_id(db: &Db, ws: Uuid, id: Uuid) -> Option<String> {
    sqlx::query_scalar(
        "SELECT close_reason FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(id)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

async fn events(db: &Db, ws: Uuid, issue_id: Uuid) -> Vec<(String, Value)> {
    sqlx::query_as(
        "SELECT event, data FROM dbt.plan_timeline \
         WHERE workspace_id = $1 AND issue_id = $2 AND kind = 'event' \
         ORDER BY created_at, id",
    )
    .bind(ws)
    .bind(issue_id)
    .fetch_all(&db.pool)
    .await
    .unwrap()
}

fn has_event(evs: &[(String, Value)], name: &str, data: Value) -> bool {
    evs.iter().any(|(e, d)| e == name && d == &data)
}

/// Holds the workspace's `plan_workspaces` row in its own transaction, so every writer that
/// starts now blocks at `lock_tree`.
async fn hold_tree_lock(db: &Db, ws: Uuid) -> sqlx::Transaction<'_, sqlx::Postgres> {
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_workspaces (workspace_id) VALUES ($1) \
         ON CONFLICT (workspace_id) DO NOTHING",
    )
    .bind(ws)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("SELECT workspace_id FROM dbt.plan_workspaces WHERE workspace_id = $1 FOR UPDATE")
        .bind(ws)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Waits until `n` other backends of this database are waiting on a row lock while their
/// current query names `plan_workspaces`.
async fn wait_for_waiters(db: &Db, n: i64) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT b.pid) FROM pg_locks b \
               JOIN pg_stat_activity a ON a.pid = b.pid \
              WHERE NOT b.granted \
                AND a.datname = current_database() \
                AND b.pid <> pg_backend_pid() \
                AND b.locktype IN ('transactionid', 'tuple') \
                AND a.query ILIKE '%plan_workspaces%'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {n} writer(s) blocked on plan_workspaces");
}

fn spawn_update(
    pool: sqlx::PgPool,
    ws: Uuid,
    by: Uuid,
    number: i32,
    patch: IssuePatch,
) -> tokio::task::JoinHandle<Result<Written, StoreError>> {
    tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        match store::update(&mut tx, ws, by, number, patch, &AllowAll).await {
            Ok(w) => {
                tx.commit().await.unwrap();
                Ok(w)
            }
            Err(e) => {
                tx.rollback().await.ok();
                Err(e)
            }
        }
    })
}

fn spawn_create(
    pool: sqlx::PgPool,
    ws: Uuid,
    by: Uuid,
    new: NewIssue,
) -> tokio::task::JoinHandle<Result<Written, StoreError>> {
    tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        match store::create(&mut tx, ws, by, new, &AllowAll).await {
            Ok(w) => {
                tx.commit().await.unwrap();
                Ok(w)
            }
            Err(e) => {
                tx.rollback().await.ok();
                Err(e)
            }
        }
    })
}

fn spawn_delete(
    pool: sqlx::PgPool,
    ws: Uuid,
    by: Uuid,
    number: i32,
) -> tokio::task::JoinHandle<Result<(), StoreError>> {
    tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        match store::delete(&mut tx, ws, by, number).await {
            Ok(()) => {
                tx.commit().await.unwrap();
                Ok(())
            }
            Err(e) => {
                tx.rollback().await.ok();
                Err(e)
            }
        }
    })
}

async fn walk_ends(db: &Db, ws: Uuid, mut id: Uuid) -> bool {
    for _ in 0..=tree::MAX_LEVELS {
        match parent_of(db, ws, id).await {
            None => return true,
            Some(p) => id = p,
        }
    }
    false
}

async fn max_depth(db: &Db, ws: Uuid) -> i32 {
    sqlx::query_scalar(
        "WITH RECURSIVE t AS ( \
           SELECT id, 1 AS d FROM dbt.plan_issues \
            WHERE workspace_id = $1 AND deleted_at IS NULL AND parent_id IS NULL \
           UNION ALL \
           SELECT c.id, t.d + 1 FROM dbt.plan_issues c \
             JOIN t ON c.parent_id = t.id \
            WHERE c.workspace_id = $1 AND c.deleted_at IS NULL AND t.d < 32 \
         ) SELECT COALESCE(max(d), 0) FROM t",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn parent_is_set_replaced_and_removed() {
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;
    let a = create_in(&db, ws, by, new_issue("A")).await;
    let b = create_in(&db, ws, by, new_issue("B")).await;
    let c = create_in(&db, ws, by, new_issue("C")).await;

    // Set: A under B.
    update_in(&db, ws, by, a.number, set_parent(Some(b.number)))
        .await
        .unwrap();
    assert_eq!(parent_of(&db, ws, a.id).await, Some(b.id));
    let a_ev = events(&db, ws, a.id).await;
    assert!(has_event(
        &a_ev,
        "parent_changed",
        json!({ "from": null, "to": b.number })
    ));
    let b_ev = events(&db, ws, b.id).await;
    assert!(has_event(
        &b_ev,
        "sub_issue_added",
        json!({ "issue_id": a.id, "number": a.number })
    ));

    // Replace: A under C.
    update_in(&db, ws, by, a.number, set_parent(Some(c.number)))
        .await
        .unwrap();
    assert_eq!(parent_of(&db, ws, a.id).await, Some(c.id));
    let a_ev = events(&db, ws, a.id).await;
    assert!(has_event(
        &a_ev,
        "parent_changed",
        json!({ "from": b.number, "to": c.number })
    ));
    let b_ev = events(&db, ws, b.id).await;
    assert!(has_event(
        &b_ev,
        "sub_issue_removed",
        json!({ "issue_id": a.id, "number": a.number })
    ));
    let c_ev = events(&db, ws, c.id).await;
    assert!(has_event(
        &c_ev,
        "sub_issue_added",
        json!({ "issue_id": a.id, "number": a.number })
    ));

    // Remove the parent.
    update_in(&db, ws, by, a.number, set_parent(None))
        .await
        .unwrap();
    assert_eq!(parent_of(&db, ws, a.id).await, None);
    let a_ev = events(&db, ws, a.id).await;
    assert!(has_event(
        &a_ev,
        "parent_changed",
        json!({ "from": c.number, "to": null })
    ));
    let c_ev = events(&db, ws, c.id).await;
    assert!(has_event(
        &c_ev,
        "sub_issue_removed",
        json!({ "issue_id": a.id, "number": a.number })
    ));
}

#[tokio::test]
async fn cycles_are_refused() {
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;

    // Chain of 8 levels: chain[0] is the top, chain[7] at level 8.
    let mut chain = Vec::new();
    let mut parent = None;
    for i in 1..=8 {
        let mut new = new_issue(&format!("L{i}"));
        new.parent = parent;
        let w = create_in(&db, ws, by, new).await;
        parent = Some(w.number);
        chain.push(w);
    }
    let top = chain[0].clone();
    let child = chain[1].clone();
    let level8 = chain[7].clone();

    let before = events(&db, ws, top.id).await.len();
    for (target, who) in [
        (top.number, "itself"),
        (child.number, "its child"),
        (level8.number, "a grandchild at level 8"),
    ] {
        let err = update_in(&db, ws, by, top.number, set_parent(Some(target)))
            .await
            .expect_err(who);
        assert!(
            matches!(err, StoreError::Plan(PlanError::ParentCycle)),
            "{who}: {err:?}"
        );
        assert_eq!(
            parent_of(&db, ws, top.id).await,
            None,
            "{who}: nothing is written"
        );
        assert_eq!(
            events(&db, ws, top.id).await.len(),
            before,
            "{who}: no event is written"
        );
    }
}

#[tokio::test]
async fn two_moves_never_make_a_cycle() {
    let _serial = FORCED.lock().await;
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;

    // A under B and B under A at the same moment: one is refused, no deadlock.
    let a = create_in(&db, ws, by, new_issue("A")).await;
    let b = create_in(&db, ws, by, new_issue("B")).await;
    let holder = hold_tree_lock(&db, ws).await;
    let t1 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        a.number,
        set_parent(Some(b.number)),
    );
    let t2 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        b.number,
        set_parent(Some(a.number)),
    );
    wait_for_waiters(&db, 2).await;
    holder.commit().await.unwrap();
    let rs = [t1.await.unwrap(), t2.await.unwrap()];
    let ok = rs.iter().filter(|r| r.is_ok()).count();
    let refused = rs
        .iter()
        .filter(|r| matches!(r, Err(StoreError::Plan(PlanError::ParentCycle))))
        .count();
    assert_eq!((ok, refused), (1, 1), "{rs:?}");
    for w in [a, b] {
        assert!(walk_ends(&db, ws, w.id).await, "a cycle was left behind");
    }

    // A ring of three with three writers: the last one is refused, no deadlock.
    let x = create_in(&db, ws, by, new_issue("X")).await;
    let y = create_in(&db, ws, by, new_issue("Y")).await;
    let z = create_in(&db, ws, by, new_issue("Z")).await;
    let holder = hold_tree_lock(&db, ws).await;
    let t1 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        x.number,
        set_parent(Some(y.number)),
    );
    let t2 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        y.number,
        set_parent(Some(z.number)),
    );
    let t3 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        z.number,
        set_parent(Some(x.number)),
    );
    wait_for_waiters(&db, 3).await;
    holder.commit().await.unwrap();
    let rs = [t1.await.unwrap(), t2.await.unwrap(), t3.await.unwrap()];
    let ok = rs.iter().filter(|r| r.is_ok()).count();
    let refused = rs
        .iter()
        .filter(|r| matches!(r, Err(StoreError::Plan(PlanError::ParentCycle))))
        .count();
    assert_eq!((ok, refused), (2, 1), "{rs:?}");
    for w in [x, y, z] {
        assert!(walk_ends(&db, ws, w.id).await, "a cycle was left behind");
    }
}

#[tokio::test]
async fn depth_counts_the_moved_subtree() {
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;

    // Chain of 7 levels: L1 (top) to L7.
    let mut chain = Vec::new();
    let mut parent = None;
    for i in 1..=7 {
        let mut new = new_issue(&format!("L{i}"));
        new.parent = parent;
        let w = create_in(&db, ws, by, new).await;
        parent = Some(w.number);
        chain.push(w);
    }
    let l5 = chain[4].clone();
    let l6 = chain[5].clone();
    let l7 = chain[6].clone();

    // Creating at level 8 passes; level 9 is refused, and the refused create wastes no number.
    let l8 = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(l7.number),
            ..new_issue("L8")
        },
    )
    .await;
    let mut too_deep = new_issue("L9");
    too_deep.parent = Some(l8.number);
    let err = create_err(&db, ws, by, too_deep).await;
    assert!(
        matches!(err, StoreError::Plan(PlanError::DepthLimit)),
        "{err:?}"
    );
    let next = create_in(&db, ws, by, new_issue("Next")).await;
    assert_eq!(next.number, 9, "a refused create must not waste a number");

    // Moving a leaf under level 8 is refused; under level 7 it passes.
    let leaf = create_in(&db, ws, by, new_issue("Leaf")).await;
    let err = update_in(&db, ws, by, leaf.number, set_parent(Some(l8.number)))
        .await
        .expect_err("level 9");
    assert!(
        matches!(err, StoreError::Plan(PlanError::DepthLimit)),
        "{err:?}"
    );
    update_in(&db, ws, by, leaf.number, set_parent(Some(l7.number)))
        .await
        .unwrap();
    assert_eq!(parent_of(&db, ws, leaf.id).await, Some(l7.id));

    // A subtree of height 3 under level 6 would reach level 9: refused. Under level 5: passes.
    let s = create_in(&db, ws, by, new_issue("S")).await;
    let s1 = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(s.number),
            ..new_issue("S1")
        },
    )
    .await;
    let _s2 = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(s1.number),
            ..new_issue("S2")
        },
    )
    .await;
    let err = update_in(&db, ws, by, s.number, set_parent(Some(l6.number)))
        .await
        .expect_err("6 + 3");
    assert!(
        matches!(err, StoreError::Plan(PlanError::DepthLimit)),
        "{err:?}"
    );
    update_in(&db, ws, by, s.number, set_parent(Some(l5.number)))
        .await
        .unwrap();
    assert_eq!(parent_of(&db, ws, s.id).await, Some(l5.id));
}

#[tokio::test]
async fn limits_hold_with_two_writers() {
    let _serial = FORCED.lock().await;
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;

    // Two adds at 99 sub-issues: one passes (the 100th), the other is refused.
    let parent = create_in(&db, ws, by, new_issue("Parent")).await;
    {
        let mut tx = db.pool.begin().await.unwrap();
        for i in 0..99 {
            store::create(
                &mut tx,
                ws,
                by,
                NewIssue {
                    parent: Some(parent.number),
                    ..new_issue(&format!("Child {i}"))
                },
                &AllowAll,
            )
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }
    let holder = hold_tree_lock(&db, ws).await;
    let t1 = spawn_create(
        db.pool.clone(),
        ws,
        by,
        NewIssue {
            parent: Some(parent.number),
            ..new_issue("C1")
        },
    );
    let t2 = spawn_create(
        db.pool.clone(),
        ws,
        by,
        NewIssue {
            parent: Some(parent.number),
            ..new_issue("C2")
        },
    );
    wait_for_waiters(&db, 2).await;
    holder.commit().await.unwrap();
    let rs = [t1.await.unwrap(), t2.await.unwrap()];
    let ok = rs.iter().filter(|r| r.is_ok()).count();
    let refused = rs
        .iter()
        .filter(|r| matches!(r, Err(StoreError::Plan(PlanError::ChildrenLimit))))
        .count();
    assert_eq!((ok, refused), (1, 1), "{rs:?}");
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND parent_id = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(parent.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(count, 100);

    // Two moves that only together exceed 8 levels: one passes, the other is refused.
    let mut chain = Vec::new();
    let mut p = None;
    for i in 1..=6 {
        let mut new = new_issue(&format!("T{i}"));
        new.parent = p;
        let w = create_in(&db, ws, by, new).await;
        p = Some(w.number);
        chain.push(w);
    }
    let t6 = chain[5].clone();
    let s = create_in(&db, ws, by, new_issue("S")).await;
    let s1 = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(s.number),
            ..new_issue("S1")
        },
    )
    .await;
    let l7 = create_in(&db, ws, by, new_issue("L7")).await;

    let holder = hold_tree_lock(&db, ws).await;
    // S (height 2) under T6 (level 6) reaches level 8 alone.
    let t1 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        s.number,
        set_parent(Some(t6.number)),
    );
    // L7 under S1 is level 3 alone, but level 9 after the other move.
    let t2 = spawn_update(
        db.pool.clone(),
        ws,
        by,
        l7.number,
        set_parent(Some(s1.number)),
    );
    wait_for_waiters(&db, 2).await;
    holder.commit().await.unwrap();
    let rs = [t1.await.unwrap(), t2.await.unwrap()];
    let ok = rs.iter().filter(|r| r.is_ok()).count();
    let refused = rs
        .iter()
        .filter(|r| matches!(r, Err(StoreError::Plan(PlanError::DepthLimit))))
        .count();
    assert_eq!((ok, refused), (1, 1), "{rs:?}");
    assert!(
        max_depth(&db, ws).await <= 8,
        "the tree is deeper than 8 levels"
    );
}

#[tokio::test]
async fn bad_parents_have_one_answer() {
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let other = workspace(&db).await;
    let by = user(&db).await;

    let deleted = create_in(&db, ws, by, new_issue("Deleted")).await;
    {
        let mut tx = db.pool.begin().await.unwrap();
        store::delete(&mut tx, ws, by, deleted.number)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let target = create_in(&db, ws, by, new_issue("Target")).await;
    // Three issues in the other workspace: number 3 exists only there.
    let mut other_issues = Vec::new();
    for i in 1..=3 {
        other_issues.push(create_in(&db, other, by, new_issue(&format!("O{i}"))).await);
    }
    let other_only = other_issues[2].clone();

    let mut answers = Vec::new();
    for (label, parent_number) in [
        ("unknown", 999),
        ("deleted", deleted.number),
        ("other workspace", other_only.number),
    ] {
        let err = update_in(&db, ws, by, target.number, set_parent(Some(parent_number)))
            .await
            .expect_err(label);
        answers.push(err_body(err).await);
    }
    for (i, answer) in answers.iter().enumerate() {
        assert_eq!(answer.0, 422, "case {i}: {answer:?}");
        assert_eq!(answer.1["code"], "plan_parent_not_found", "case {i}");
        assert_eq!(answer, &answers[0], "every bad parent answers the same");
    }
    assert_eq!(parent_of(&db, ws, target.id).await, None);

    // Creating with a bad parent answers the same.
    let err = create_err(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(other_only.number),
            ..new_issue("X")
        },
    )
    .await;
    assert_eq!(err_body(err).await, answers[0]);

    // Nothing of another workspace is reached by an id either: closing its issue does
    // nothing, and its label or milestone is not found.
    let closed = close_in(
        &db,
        ws,
        &Actor::User(by),
        &[other_only.id],
        DbtPlanningCloseReason::Completed,
    )
    .await;
    assert!(closed.is_empty());
    assert_eq!(status_of_id(&db, other, other_only.id).await, "todo");

    let other_label = seed_label(&db, other, "other-label").await;
    let err = create_err(
        &db,
        ws,
        by,
        NewIssue {
            labels: vec![other_label],
            ..new_issue("With other label")
        },
    )
    .await;
    assert!(
        matches!(err, StoreError::Plan(PlanError::LabelNotFound)),
        "{err:?}"
    );
    let other_milestone = seed_milestone(&db, other, "other-milestone").await;
    let err = create_err(
        &db,
        ws,
        by,
        NewIssue {
            milestone: Some(other_milestone),
            ..new_issue("With other milestone")
        },
    )
    .await;
    assert!(
        matches!(err, StoreError::Plan(PlanError::MilestoneNotFound)),
        "{err:?}"
    );
}

#[tokio::test]
async fn nothing_is_inherited() {
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;
    let label_a = seed_label(&db, ws, "parent-label").await;
    let label_b = seed_label(&db, ws, "child-label").await;
    let ms_a = seed_milestone(&db, ws, "2027-01").await;
    let ms_b = seed_milestone(&db, ws, "2027-02").await;
    let assignee_a = user(&db).await;
    let assignee_b = user(&db).await;

    let parent = create_in(
        &db,
        ws,
        by,
        NewIssue {
            r#type: Some(DbtPlanningIssueType::Feature),
            status: DbtPlanningStatus::InProgress,
            labels: vec![label_a],
            milestone: Some(ms_a),
            assignees: vec![assignee_a],
            ..new_issue("Parent")
        },
    )
    .await;
    let child = create_in(
        &db,
        ws,
        by,
        NewIssue {
            r#type: Some(DbtPlanningIssueType::Task),
            status: DbtPlanningStatus::InReview,
            labels: vec![label_b],
            milestone: Some(ms_b),
            assignees: vec![assignee_b],
            ..new_issue("Child")
        },
    )
    .await;
    update_in(&db, ws, by, child.number, set_parent(Some(parent.number)))
        .await
        .unwrap();

    let row: (String, Option<String>, Option<Uuid>) = sqlx::query_as(
        "SELECT status, type, milestone_id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(child.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(row.0, "in_review", "status is not inherited");
    assert_eq!(row.1.as_deref(), Some("task"), "type is not inherited");
    assert_eq!(row.2, Some(ms_b), "milestone is not inherited");
    let labels: Vec<Uuid> = sqlx::query_scalar(
        "SELECT label_id FROM dbt.plan_issue_labels WHERE workspace_id = $1 AND issue_id = $2",
    )
    .bind(ws)
    .bind(child.id)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(labels, vec![label_b], "labels are not inherited");
    let assignees: Vec<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM dbt.plan_assignees WHERE workspace_id = $1 AND issue_id = $2",
    )
    .bind(ws)
    .bind(child.id)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(assignees, vec![assignee_b], "assignees are not inherited");
    let p_row: (String, Option<String>, Option<Uuid>) = sqlx::query_as(
        "SELECT status, type, milestone_id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(parent.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        p_row,
        (
            "in_progress".to_string(),
            Some("feature".to_string()),
            Some(ms_a)
        ),
        "the parent is unchanged"
    );
}

#[tokio::test]
async fn closing_never_spreads() {
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;
    let actor = Actor::User(by);

    let parent = create_in(&db, ws, by, new_issue("Parent")).await;
    let c1 = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(parent.number),
            ..new_issue("C1")
        },
    )
    .await;
    let c2 = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(parent.number),
            ..new_issue("C2")
        },
    )
    .await;

    // Closing the parent changes no child.
    let closed = close_in(
        &db,
        ws,
        &actor,
        &[parent.id],
        DbtPlanningCloseReason::Completed,
    )
    .await;
    assert_eq!(closed, vec![parent.number]);
    assert_eq!(status_of_id(&db, ws, parent.id).await, "done");
    assert_eq!(status_of_id(&db, ws, c1.id).await, "todo");
    assert_eq!(status_of_id(&db, ws, c2.id).await, "todo");
    let p_ev = events(&db, ws, parent.id).await;
    assert!(has_event(&p_ev, "closed", json!({ "reason": "completed" })));
    assert!(
        events(&db, ws, c1.id).await.is_empty(),
        "a child gets no event when its parent is closed"
    );

    // Closing the last child leaves an open parent open.
    let other = create_in(&db, ws, by, new_issue("Other")).await;
    let only = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(other.number),
            ..new_issue("Only")
        },
    )
    .await;
    close_in(
        &db,
        ws,
        &actor,
        &[only.id],
        DbtPlanningCloseReason::NotPlanned,
    )
    .await;
    assert_eq!(status_of_id(&db, ws, only.id).await, "done");
    assert_eq!(
        close_reason_of_id(&db, ws, only.id).await.as_deref(),
        Some("not_planned")
    );
    assert_eq!(status_of_id(&db, ws, other.id).await, "todo");

    // A child added to a closed parent passes, and the parent stays closed.
    let late = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(parent.number),
            ..new_issue("Late")
        },
    )
    .await;
    assert_eq!(parent_of(&db, ws, late.id).await, Some(parent.id));
    assert_eq!(status_of_id(&db, ws, parent.id).await, "done");

    // Closing an already closed issue keeps its reason and writes no second event.
    let again = close_in(
        &db,
        ws,
        &actor,
        &[parent.id],
        DbtPlanningCloseReason::Duplicate,
    )
    .await;
    assert!(again.is_empty());
    assert_eq!(
        close_reason_of_id(&db, ws, parent.id).await.as_deref(),
        Some("completed")
    );
    let p_ev = events(&db, ws, parent.id).await;
    assert_eq!(
        p_ev.iter().filter(|(e, _)| e == "closed").count(),
        1,
        "no second closed event"
    );
}

#[tokio::test]
async fn delete_frees_the_children() {
    let _serial = FORCED.lock().await;
    let Some(db) = connect().await else {
        return;
    };
    let ws = workspace(&db).await;
    let by = user(&db).await;

    let gp = create_in(&db, ws, by, new_issue("GP")).await;
    let doomed = create_in(
        &db,
        ws,
        by,
        NewIssue {
            parent: Some(gp.number),
            ..new_issue("Doomed")
        },
    )
    .await;
    let mut kids = Vec::new();
    for i in 1..=3 {
        kids.push(
            create_in(
                &db,
                ws,
                by,
                NewIssue {
                    parent: Some(doomed.number),
                    ..new_issue(&format!("Kid {i}"))
                },
            )
            .await,
        );
    }
    {
        let mut tx = db.pool.begin().await.unwrap();
        store::delete(&mut tx, ws, by, doomed.number).await.unwrap();
        tx.commit().await.unwrap();
    }
    for k in &kids {
        assert_eq!(parent_of(&db, ws, k.id).await, None);
        let ev = events(&db, ws, k.id).await;
        assert!(has_event(
            &ev,
            "parent_changed",
            json!({ "from": doomed.number, "to": null })
        ));
    }
    let gp_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND parent_id = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(gp.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(gp_count, 0, "the deleted issue leaves its parent's count");
    let gp_ev = events(&db, ws, gp.id).await;
    assert!(has_event(
        &gp_ev,
        "sub_issue_removed",
        json!({ "issue_id": doomed.id, "number": doomed.number })
    ));
    let deleted_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT deleted_at FROM dbt.plan_issues WHERE workspace_id = $1 AND id = $2",
    )
    .bind(ws)
    .bind(doomed.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(deleted_at.is_some());

    // At the same moment as an add below it: the add is refused or ends as a top issue,
    // never below a deleted one.
    let doomed2 = create_in(&db, ws, by, new_issue("Doomed2")).await;
    let holder = hold_tree_lock(&db, ws).await;
    let del = spawn_delete(db.pool.clone(), ws, by, doomed2.number);
    let add = spawn_create(
        db.pool.clone(),
        ws,
        by,
        NewIssue {
            parent: Some(doomed2.number),
            ..new_issue("Late")
        },
    );
    wait_for_waiters(&db, 2).await;
    holder.commit().await.unwrap();
    let del_res = del.await.unwrap();
    let add_res = add.await.unwrap();
    del_res.expect("delete succeeds");
    match add_res {
        Ok(w) => assert_eq!(
            parent_of(&db, ws, w.id).await,
            None,
            "a late child of a deleted issue becomes a top issue"
        ),
        Err(StoreError::Plan(PlanError::ParentNotFound)) => {}
        other => panic!("unexpected add result: {other:?}"),
    }
    let below_deleted: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1 AND parent_id = $2",
    )
    .bind(ws)
    .bind(doomed2.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(below_deleted, 0, "never a child below a deleted issue");
    let bad: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND deleted_at IS NOT NULL AND parent_id IS NOT NULL",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(bad, 0, "no deleted issue keeps a parent");
}
