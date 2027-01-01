//! A connection must never reach its next user inside a transaction.
//!
//! sqlx 0.9 counts a transaction only once the server has answered `BEGIN`, and
//! its cancel guard rolls back only counted transactions. A `begin` dropped
//! while it waits therefore returns the connection to the pool with the
//! transaction open on the server.
//!
//! Needs `DATABASE_URL`, as `migrate.rs` does; writes nothing.

use std::future::Future;
use std::pin::{pin, Pin};
use std::task::Poll;
use std::time::Duration;

use egret_metastore::Db;
use sqlx::Row;

const REPEATABLE_READ: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ";

fn url() -> Option<String> {
    let url = std::env::var("DATABASE_URL").ok();
    assert!(
        url.is_some() || std::env::var_os("EGRET_ALLOW_DB_SKIP").is_some(),
        "DATABASE_URL is not set; set EGRET_ALLOW_DB_SKIP=1 to skip deliberately"
    );
    url
}

/// Poll `fut` at most `polls` times, then drop it, as a client that hangs up
/// drops a handler. Returns whether it finished first.
async fn drop_after<F: Future>(fut: F, polls: usize) -> bool {
    let mut fut = pin!(fut);
    for _ in 0..polls {
        let done =
            std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut fut).poll(cx).is_ready())).await;
        if done {
            return true;
        }
        // Let the server's answer arrive, so each poll advances one step.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

/// `true` in autocommit: only there is this statement its own transaction.
async fn is_clean(db: &Db) -> Result<bool, sqlx::Error> {
    sqlx::raw_sql("SELECT now() = statement_timestamp()")
        .fetch_one(&db.pool)
        .await?
        .try_get(0)
}

#[tokio::test]
async fn a_dropped_begin_never_leaves_the_connection_in_a_transaction() {
    let Some(url) = url() else { return };
    let mut dirty = Vec::new();

    for statement in [None, Some(REPEATABLE_READ)] {
        for polls in 1..=12 {
            // One connection, so the next user gets the one just dropped.
            let db = Db::connect(&url, 1).await.expect("connect");
            let finished = match statement {
                None => drop_after(db.pool.begin(), polls).await,
                Some(s) => drop_after(db.pool.begin_with(s), polls).await,
            };
            if !matches!(is_clean(&db).await, Ok(true)) {
                dirty.push((statement, polls));
            }
            db.pool.close().await;
            if finished {
                break;
            }
        }
    }

    assert!(dirty.is_empty(), "left in a transaction at: {dirty:?}");
}

/// The fault as it was seen: a stray transaction runs one statement, the next
/// `REPEATABLE READ` begin aborts it, and every later statement fails.
#[tokio::test]
async fn a_dropped_begin_does_not_poison_the_pool() {
    let Some(url) = url() else { return };

    for polls in 1..=12 {
        let db = Db::connect(&url, 1).await.expect("connect");
        let finished = drop_after(db.pool.begin(), polls).await;

        is_clean(&db).await.expect("the first statement");
        let tx = db.pool.begin_with(REPEATABLE_READ).await;
        assert!(tx.is_ok(), "dropped after {polls} polls: {:?}", tx.err());
        drop(tx);
        let after = is_clean(&db).await;
        assert!(after.is_ok(), "dropped after {polls} polls: {after:?}");

        db.pool.close().await;
        if finished {
            break;
        }
    }
}

/// The check must not close a connection that is fine.
#[tokio::test]
async fn a_clean_connection_is_reused() {
    let Some(url) = url() else { return };
    let db = Db::connect(&url, 1).await.expect("connect");
    let pid = || async {
        sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
            .fetch_one(&db.pool)
            .await
            .expect("pid")
    };
    let first = pid().await;
    let mut tx = db.pool.begin().await.expect("begin");
    sqlx::query("SELECT 1")
        .execute(&mut *tx)
        .await
        .expect("query");
    drop(tx);
    assert_eq!(pid().await, first);
}

/// A `BEGIN` sqlx does not know of, left aborted by a failed statement.
#[tokio::test]
async fn an_aborted_connection_is_not_handed_out_again() {
    let Some(url) = url() else { return };
    let db = Db::connect(&url, 1).await.expect("connect");
    let mut conn = db.pool.acquire().await.expect("acquire");
    sqlx::raw_sql("BEGIN")
        .execute(&mut *conn)
        .await
        .expect("begin");
    sqlx::raw_sql("SELECT 1/0")
        .execute(&mut *conn)
        .await
        .expect_err("division by zero");
    drop(conn);

    assert!(is_clean(&db).await.expect("the next statement"));
}
