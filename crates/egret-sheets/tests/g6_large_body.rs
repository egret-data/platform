//! G6: a cells write over the normal body limit is read only for a caller who may write, one at a
//! time per person and a few per server. DB-gated on `egret_test`.

mod g6_common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::Request;
use egret_sheets::routes::{CELLS_BODY_LIMIT_BYTES, SHEETS_BODY_LIMIT_BYTES};
use egret_sheets::sheet::large_body::MAX_AT_ONCE;
use egret_sheets::sheets_app;
use futures_util::stream;
use g6_common::*;
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tower::ServiceExt;

/// A write of about 2 MB: 80 cells of 30,000 characters.
fn large() -> String {
    let inputs: Vec<Value> = (0..80).map(|_| json!(["a".repeat(30_000)])).collect();
    json!({ "ops": [{ "op": "set_range", "r": 20, "c": 5, "inputs": inputs }] }).to_string()
}

/// A body that notes when it is read, and waits for `go` when there is one.
fn watched(text: String, go: Option<oneshot::Receiver<()>>) -> (Body, Arc<AtomicBool>) {
    let read = Arc::new(AtomicBool::new(false));
    let seen = read.clone();
    let body = Body::from_stream(stream::once(async move {
        seen.store(true, Ordering::SeqCst);
        if let Some(go) = go {
            let _ = go.await;
        }
        Ok::<_, std::io::Error>(Bytes::from(text))
    }));
    (body, read)
}

struct Send<'a> {
    c: &'a Case,
    tok: &'a str,
    rev: i64,
    /// `Content-Length`, when the client says one.
    said: Option<usize>,
}

impl Send<'_> {
    async fn body(&self, f: &F, body: Body) -> (u16, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(format!(
                "/v1/ws/{}/sheets/{}/tabs/s1/cells",
                f.slug, self.c.wb
            ))
            .header("Cookie", format!("egret_session={}", self.tok))
            .header("content-type", "application/json")
            .header("if-match", self.rev.to_string());
        if let Some(n) = self.said {
            req = req.header("content-length", n.to_string());
        }
        let r = f.app.clone().oneshot(req.body(body).unwrap()).await;
        let r = r.unwrap();
        let status = r.status().as_u16();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 28).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

async fn send<'a>(f: &F, c: &'a Case, tok: &'a str, said: Option<usize>) -> Send<'a> {
    let rev = f.rev(c.wb).await;
    Send { c, tok, rev, said }
}

#[tokio::test]
async fn a_large_body_is_not_read_before_the_checks() {
    let f = fixture().await;
    let c = f.orders().await;
    let n = large().len();
    assert!(n > SHEETS_BODY_LIMIT_BYTES);
    let before = f.state(c.wb).await;
    let refused = |s: Send<'_>, status: u16, code: &'static str| {
        let f = &f;
        let (c, tok, rev, said) = (s.c.clone(), s.tok.to_string(), s.rev, s.said);
        async move {
            let (body, read) = watched(large(), None);
            let s = Send {
                c: &c,
                tok: &tok,
                rev,
                said,
            };
            let (got, v) = s.body(f, body).await;
            assert_eq!(got, status, "{v}");
            if !code.is_empty() {
                assert_eq!(v["code"], code, "{v}");
            }
            assert!(!read.load(Ordering::SeqCst), "{code}: the body was read");
        }
    };
    let ok = send(&f, &c, &f.a_tok, Some(n)).await;
    refused(
        Send {
            tok: "nobody",
            ..ok
        },
        401,
        "",
    )
    .await;
    refused(send(&f, &c, &f.viewer_tok, Some(n)).await, 403, "").await;
    let mut stale = send(&f, &c, &f.a_tok, Some(n)).await;
    stale.rev -= 1;
    refused(stale, 409, "version_conflict").await;
    let most = Some(CELLS_BODY_LIMIT_BYTES + 1);
    refused(send(&f, &c, &f.a_tok, most).await, 413, "payload_too_large").await;
    let start = json!({ "client": uuid::Uuid::new_v4() });
    let path = format!("/{}/edit/start", c.wb);
    f.call("POST", &path, &f.b_tok, Some(start)).await.ok();
    refused(send(&f, &c, &f.a_tok, Some(n)).await, 409, "edit_locked").await;
    assert_eq!(f.state(c.wb).await, before);
}

/// Without a size there are no checks to run first, so the normal limit holds.
#[tokio::test]
async fn a_large_body_of_unknown_size_keeps_the_normal_limit() {
    let f = fixture().await;
    let c = f.orders().await;
    let s = send(&f, &c, &f.a_tok, None).await;
    let (body, _) = watched(large(), None);
    let (status, v) = s.body(&f, body).await;
    assert_eq!((status, &v["code"]), (413, &json!("payload_too_large")));
    let small = json!({ "ops": [{ "op": "set", "r": 30, "c": 5, "input": "x" }] });
    let (body, _) = watched(small.to_string(), None);
    let (status, v) = s.body(&f, body).await;
    assert_eq!(status, 200, "{v}");
}

#[tokio::test]
async fn one_large_body_per_person_and_a_few_per_server() {
    let f = fixture().await;
    let c = f.orders().await;
    let n = large().len();
    let (go, wait) = oneshot::channel();
    let s = send(&f, &c, &f.a_tok, Some(n)).await;
    let (body, read) = watched(large(), Some(wait));
    let first = s.body(&f, body);
    let meanwhile = async {
        while !read.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        let (body, read) = watched(large(), None);
        let (status, v) = s.body(&f, body).await;
        assert_eq!((status, &v["code"]), (429, &json!("too_many_large_edits")));
        assert_eq!(
            v["error"],
            "Your last large change is still being saved. Try again when it is done."
        );
        assert!(!read.load(Ordering::SeqCst));
        // A normal write of theirs is not held up.
        let set = json!([{ "op": "set", "r": 30, "c": 5, "input": "x" }]);
        let other = f.orders().await;
        f.ops(other.wb, "s1", &f.a_tok, set).await.ok();
        // The other places of the server.
        let all = &f.st.sheets.large_bodies;
        let rest: Vec<_> = (1..MAX_AT_ONCE)
            .map(|_| all.take(uuid::Uuid::new_v4()).expect("a place"))
            .collect();
        let b = send(&f, &c, &f.b_tok, Some(n)).await;
        let (body, _) = watched(large(), None);
        let (status, v) = b.body(&f, body).await;
        assert_eq!((status, &v["code"]), (429, &json!("too_many_large_edits")));
        assert_eq!(
            v["error"],
            "The server is saving other large changes. Try again in a moment."
        );
        drop(rest);
        go.send(()).unwrap();
    };
    let ((status, v), ()) = tokio::join!(first, meanwhile);
    assert_eq!(status, 200, "{v}");
    // Its place is free again.
    let b = send(&f, &c, &f.a_tok, Some(n)).await;
    let (body, _) = watched(large(), None);
    let (status, v) = b.body(&f, body).await;
    assert_eq!(status, 200, "{v}");
}

/// A client that goes away while it sends frees its place.
#[tokio::test]
async fn a_dropped_large_body_frees_its_place() {
    let f = fixture().await;
    let c = f.orders().await;
    let s = send(&f, &c, &f.a_tok, Some(large().len())).await;
    let (_go, wait) = oneshot::channel();
    let (body, read) = watched(large(), Some(wait));
    {
        let going = s.body(&f, body);
        tokio::pin!(going);
        while !read.load(Ordering::SeqCst) {
            tokio::select! {
                r = &mut going => panic!("answered: {r:?}"),
                () = tokio::task::yield_now() => {}
            }
        }
        assert!(f.st.sheets.large_bodies.take(f.a).is_err());
    }
    assert!(f.st.sheets.large_bodies.take(f.a).is_ok());
}

/// The place is kept while the change is applied and saved, not only while the body is read.
#[tokio::test]
async fn a_large_body_holds_its_place_until_it_is_saved() {
    let f = fixture().await;
    let c = f.orders().await;
    let (go, wait) = oneshot::channel();
    let s = send(&f, &c, &f.a_tok, Some(large().len())).await;
    let (body, read) = watched(large(), Some(wait));
    let write = s.body(&f, body);
    let meanwhile = async {
        while !read.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        // The checks are done; the save will wait for this lock.
        let mut tx = f.db.pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM sheets.workbooks WHERE id = $1 FOR UPDATE")
            .bind(c.wb)
            .execute(&mut *tx)
            .await
            .unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        go.send(()).unwrap();
        for i in 0.. {
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
            if waits {
                break;
            }
            assert!(i < 3_000, "the save never waited");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(f.st.sheets.large_bodies.take(f.a).is_err());
        tx.rollback().await.unwrap();
    };
    let ((status, v), ()) = tokio::join!(write, meanwhile);
    assert_eq!(status, 200, "{v}");
    assert!(f.st.sheets.large_bodies.take(f.a).is_ok());
}

/// A change that takes too long answers 503 while its thread goes on; the place is free when the
/// thread is done, not before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_body_that_ran_out_of_time_holds_its_place_until_its_work_ends() {
    let f = fixture().await;
    let c = f.orders().await;
    let mut st = f.st.clone();
    st.sheets.limits.eval_timeout = std::time::Duration::from_millis(400);
    // Seconds of work in a debug build: 90,000 cells.
    let row: Vec<String> = (0..90).map(|i| format!("some text {i}")).collect();
    let inputs = vec![row; 1_000];
    let ops = json!({ "ops": [{ "op": "set_range", "r": 0, "c": 5, "inputs": inputs }] });
    let ops = ops.to_string();
    let rev = f.rev(c.wb).await;
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/ws/{}/sheets/{}/tabs/s1/cells", f.slug, c.wb))
        .header("Cookie", format!("egret_session={}", f.a_tok))
        .header("content-type", "application/json")
        .header("content-length", ops.len().to_string())
        .header("if-match", rev.to_string())
        .body(Body::from(ops))
        .unwrap();
    let r = sheets_app(st).oneshot(req).await.unwrap();
    assert_eq!(r.status().as_u16(), 503);
    assert!(f.st.sheets.large_bodies.take(f.a).is_err(), "still at work");
    for i in 0.. {
        if f.st.sheets.large_bodies.take(f.a).is_ok() {
            break;
        }
        assert!(i < 1_200, "the place is never freed");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
