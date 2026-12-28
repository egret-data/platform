//! S5 B4: the live hub and the workbook stream (spec 2026-12-25-r5-sheets-s5-collaboration-design.md
//! §6, §9.3). Events are caused by the real routes where they exist; times of the stream are
//! shortened through `LiveHub::with_times`, or tokio time is paused.

mod common;
mod s5_common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, BodyDataStream};
use axum::http::{HeaderMap, Request, StatusCode};
use egret_core::authz::{Decision, Pdp, Resource, Subject};
use egret_core::ids::UserId;
use egret_sheets::collab::hub::{notify, LiveHub, LiveKind, StreamTimes, TooManyStreams};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

use common::{fixture, fixture_with, Fixture};
use s5_common::*;

const WAIT: Duration = Duration::from_secs(10);
const CANARY: &str = "CANARY_7f3a";

// ── helpers ─────────────────────────────────────────────────────────────────

fn hub_with(st: &egret_sheets::SheetsApiState, max: u32, times: StreamTimes) -> LiveHub {
    LiveHub::new(st.db.clone(), max, CancellationToken::new()).with_times(times)
}

fn fast_recheck() -> StreamTimes {
    StreamTimes {
        recheck: Duration::from_millis(300),
        ..StreamTimes::default()
    }
}

/// A new workspace member with `role` and a session token.
async fn member(f: &Fixture, role: &str) -> (Uuid, String) {
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (provider, email) VALUES ('local', $1) RETURNING id")
            .bind(format!("m_{}@egret.local", Uuid::new_v4().simple()))
            .fetch_one(&f.db.pool)
            .await
            .unwrap();
    if role != "guest" {
        sqlx::query(
            "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
             SELECT 'user', $2, r.id, 'workspace', w.id FROM roles r, workspaces w \
              WHERE r.scope = 'workspace' AND r.name = $3 AND w.slug = $1",
        )
        .bind(&f.slug)
        .bind(uid)
        .bind(role)
        .execute(&f.db.pool)
        .await
        .unwrap();
    }
    (uid, token(f, uid).await)
}

async fn token(f: &Fixture, uid: Uuid) -> String {
    f.state
        .sessions
        .create(UserId(uid), "test", "127.0.0.1")
        .await
        .unwrap()
        .token
}

async fn ws_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.slug)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// One frame of an event stream.
#[derive(Debug, Clone)]
struct Frame {
    event: String,
    data: Value,
    id: Option<u64>,
    comment: Option<String>,
}

/// An open stream: the response head and its body, read frame by frame.
struct Sse {
    status: StatusCode,
    headers: HeaderMap,
    body: BodyDataStream,
    buf: String,
    /// Everything received, for the canary check.
    raw: String,
    json: Value,
}

impl Sse {
    /// The next frame, `None` when the stream ended or nothing came in `wait`.
    async fn next_within(&mut self, wait: Duration) -> Option<Frame> {
        loop {
            if let Some(i) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..i + 2).collect();
                let mut f = Frame {
                    event: "message".into(),
                    data: Value::Null,
                    id: None,
                    comment: None,
                };
                for line in block.lines() {
                    if let Some(c) = line.strip_prefix(':') {
                        f.comment = Some(c.trim().to_string());
                    } else if let Some(e) = line.strip_prefix("event:") {
                        f.event = e.trim().to_string();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        f.data = serde_json::from_str(d.trim()).unwrap_or(Value::Null);
                    } else if let Some(n) = line.strip_prefix("id:") {
                        f.id = n.trim().parse().ok();
                    }
                }
                return Some(f);
            }
            match tokio::time::timeout(wait, self.body.next()).await {
                Ok(Some(Ok(bytes))) => {
                    let s = String::from_utf8_lossy(&bytes).into_owned();
                    self.raw.push_str(&s);
                    self.buf.push_str(&s);
                }
                _ => return None,
            }
        }
    }

    async fn next(&mut self) -> Option<Frame> {
        self.next_within(WAIT).await
    }

    /// Frames up to and including the first `event`; panics if it does not come.
    async fn until(&mut self, event: &str) -> (Frame, Vec<Frame>) {
        let mut seen = Vec::new();
        while let Some(f) = self.next().await {
            if f.event == event {
                return (f, seen);
            }
            seen.push(f);
        }
        panic!("no `{event}` event; saw {seen:?}");
    }

    /// The stream ended (no more frames).
    async fn ended(&mut self) -> bool {
        matches!(tokio::time::timeout(WAIT, self.body.next()).await, Ok(None))
            && !self.buf.contains("\n\n")
    }
}

async fn open(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> Sse {
    let req = Request::builder()
        .method("GET")
        .uri(format!(
            "/v1/ws/{}/sheets/{wb}/stream?client={client}",
            f.slug
        ))
        .header("Cookie", format!("egret_session={tok}"))
        .body(Body::empty())
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let mut sse = Sse {
        status,
        headers,
        body: resp.into_body().into_data_stream(),
        buf: String::new(),
        raw: String::new(),
        json: Value::Null,
    };
    if status != StatusCode::OK {
        let mut bytes = Vec::new();
        while let Some(Ok(b)) = sse.body.next().await {
            bytes.extend_from_slice(&b);
        }
        sse.json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    }
    sse
}

/// Open and read `hello`; panics unless the stream opened with it.
async fn hello(f: &Fixture, wb: Uuid, tok: &str, client: Uuid) -> (Sse, Value) {
    let mut s = open(f, wb, tok, client).await;
    assert_eq!(s.status, StatusCode::OK, "stream: {}", s.json);
    let first = s.next().await.expect("a first frame");
    assert_eq!(first.event, "hello", "{first:?}");
    assert_eq!(first.id, Some(1));
    let state = first.data.clone();
    listening(&f.state.hub).await;
    (s, state)
}

/// A committed notify, as a writer would send it.
async fn send(f: &Fixture, wb: Uuid, kind: LiveKind) {
    let mut tx = f.db.pool.begin().await.unwrap();
    notify(&mut tx, wb, kind).await.unwrap();
    tx.commit().await.unwrap();
}

/// Wait until the hub's state of `wb` satisfies `pred`.
async fn snapshot_until(
    w: &mut egret_sheets::collab::hub::LiveWatch,
    pred: impl Fn(&egret_sheets::collab::hub::LiveSnapshot) -> bool,
) -> Arc<egret_sheets::collab::hub::LiveSnapshot> {
    let rx = w.receiver();
    let got = tokio::time::timeout(WAIT, rx.wait_for(|s| s.ready && pred(s)))
        .await
        .expect("the hub state never matched")
        .expect("hub gone");
    got.clone()
}

/// The hub has read no state for half a second, five times the least time between two reads.
async fn settled(hub: &LiveHub) {
    tokio::time::timeout(WAIT, async {
        loop {
            let before = hub.reads();
            tokio::time::sleep(Duration::from_millis(500)).await;
            if hub.reads() == before {
                return;
            }
        }
    })
    .await
    .expect("the hub never stopped reading");
}

/// Wait until `hub` listens: a NOTIFY sent before the LISTEN is not heard, by design.
async fn listening(hub: &LiveHub) {
    tokio::time::timeout(WAIT, async {
        while !hub.listening() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the hub never listened");
}

async fn bump_rev(f: &Fixture, wb: Uuid, with_notify: bool) {
    let mut tx = f.db.pool.begin().await.unwrap();
    sqlx::query("UPDATE sheets.workbooks SET rev = rev + 1 WHERE id = $1")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    if with_notify {
        notify(&mut tx, wb, LiveKind::Rev).await.unwrap();
    }
    tx.commit().await.unwrap();
}

async fn rev_of(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

// ── hub ─────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_notify_in_a_rolled_back_transaction_reaches_nobody() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let mut w = f.state.hub.watch(wb, UserId(f.viewer)).await.unwrap();
    w.ready().await.unwrap();
    listening(&f.state.hub).await;

    let mut tx = f.db.pool.begin().await.unwrap();
    notify(&mut tx, wb, LiveKind::Rev).await.unwrap();
    tx.rollback().await.unwrap();
    send(&f, wb, LiveKind::Lease).await;

    let snap = snapshot_until(&mut w, |s| s.seq[LiveKind::Lease.index()] == 1).await;
    assert_eq!(
        snap.seq[LiveKind::Rev.index()],
        0,
        "the rolled-back rev was heard"
    );
}

#[tokio::test]
async fn two_hubs_on_one_database_both_hear_a_notify() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = hub_with(&f.state, 10, StreamTimes::default());
    let mut a = f.state.hub.watch(wb, UserId(f.viewer)).await.unwrap();
    let mut b = other.watch(wb, UserId(f.viewer)).await.unwrap();
    a.ready().await.unwrap();
    b.ready().await.unwrap();
    // Both listen before the change (a LISTEN after it would miss it, by design of NOTIFY).
    for h in [&f.state.hub, &other] {
        listening(h).await;
    }
    send(&f, wb, LiveKind::Comments).await;
    snapshot_until(&mut a, |s| s.seq[LiveKind::Comments.index()] == 1).await;
    snapshot_until(&mut b, |s| s.seq[LiveKind::Comments.index()] == 1).await;
}

// Several threads, as in the server: the listener and the reads run while the writer writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_quick_notifies_give_few_reads_and_the_last_state_wins() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let mut w = f.state.hub.watch(wb, UserId(f.viewer)).await.unwrap();
    w.ready().await.unwrap();
    listening(&f.state.hub).await;
    let before = f.state.hub.reads();
    let started = std::time::Instant::now();
    for _ in 0..50 {
        bump_rev(&f, wb, true).await;
        // Quick, but slower than a read: without the throttle each notify would cost one.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let last = rev_of(&f, wb).await;
    let snap = snapshot_until(&mut w, |s| s.counters.is_some_and(|c| c.rev == last)).await;
    // Let a read that is still due finish, then count.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reads = f.state.hub.reads() - before;
    let took_ms = started.elapsed().as_millis() as u64;
    println!("hub reads: {reads} for 50 notifies in {took_ms} ms");
    // At most one read per 100 ms, plus the first and the trailing one.
    let bound = took_ms / 100 + 3;
    assert!(
        reads <= bound && reads < 50,
        "{reads} reads for 50 notifies in {took_ms} ms (bound {bound})"
    );
    assert_eq!(snap.counters.unwrap().rev, last, "the last state wins");
    assert!(w.receiver().borrow().counters.unwrap().rev == last);
}

#[tokio::test]
async fn after_the_listener_is_terminated_it_reconnects_and_reads_again() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let mut w = f.state.hub.watch(wb, UserId(f.viewer)).await.unwrap();
    w.ready().await.unwrap();
    listening(&f.state.hub).await;
    // The first connect reads too, and may do so late: let that read pass, or it shows the change.
    settled(&f.state.hub).await;
    // A change nobody is told of: only the read after the reconnect can show it.
    bump_rev(&f, wb, false).await;
    let changed = rev_of(&f, wb).await;
    let killed: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1",
    )
    .bind(f.state.hub.listener_name())
    .fetch_all(&f.db.pool)
    .await
    .unwrap();
    assert_eq!(killed, vec![true], "exactly this hub's listener");
    snapshot_until(&mut w, |s| s.counters.is_some_and(|c| c.rev == changed)).await;
    // And it hears notifies again. One sent before the new LISTEN is not heard, by design, and
    // nothing here says when that is: the read above may be a late one of the first connect, and
    // `listening` may still speak of the connection that is gone. So send until one is heard.
    let seen = w.receiver();
    tokio::time::timeout(WAIT, async {
        loop {
            send(&f, wb, LiveKind::Refresh).await;
            let heard = seen.wait_for(|s| s.seq[LiveKind::Refresh.index()] >= 1);
            if tokio::time::timeout(Duration::from_millis(200), heard)
                .await
                .is_ok()
            {
                return;
            }
        }
    })
    .await
    .expect("the hub never heard a notify again");
}

#[tokio::test]
async fn the_last_watcher_leaving_frees_the_entry() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let hub = &f.state.hub;
    let a = hub.watch(wb, UserId(f.viewer)).await.unwrap();
    let b = hub.watch(wb, UserId(f.editor)).await.unwrap();
    assert_eq!((hub.streams(wb), hub.watched()), (2, 1));
    drop(a);
    assert_eq!((hub.streams(wb), hub.watched()), (1, 1));
    drop(b);
    assert_eq!((hub.streams(wb), hub.watched()), (0, 0));
}

// ── limits ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn limits_per_workbook_per_user_and_per_replica() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let hub = hub_with(&f.state, 1000, StreamTimes::default());
    let mut held = Vec::new();
    for u in 0..10 {
        let user = UserId(Uuid::from_u128(u + 1));
        for _ in 0..10 {
            held.push(hub.watch(wb, user).await.expect("within the limits"));
        }
    }
    // The 101st of a workbook.
    assert!(matches!(
        hub.watch(wb, UserId(Uuid::from_u128(99))).await,
        Err(TooManyStreams)
    ));
    // Another workbook is not affected; the 11th of one person there is refused.
    let other = Uuid::new_v4();
    let me = UserId(Uuid::from_u128(500));
    for _ in 0..10 {
        held.push(hub.watch(other, me).await.unwrap());
    }
    assert!(matches!(hub.watch(other, me).await, Err(TooManyStreams)));
    // Closing one frees a place.
    held.pop();
    assert!(hub.watch(other, me).await.is_ok());

    // `max_streams` for the whole replica, and 0 turns streams off.
    let small = hub_with(&f.state, 2, StreamTimes::default());
    let _a = small.watch(Uuid::new_v4(), me).await.unwrap();
    let _b = small.watch(Uuid::new_v4(), me).await.unwrap();
    assert!(matches!(
        small.watch(Uuid::new_v4(), me).await,
        Err(TooManyStreams)
    ));
    let off = hub_with(&f.state, 0, StreamTimes::default());
    assert!(matches!(off.watch(wb, me).await, Err(TooManyStreams)));
}

#[tokio::test]
async fn the_route_answers_429_over_a_limit_and_a_dropped_client_frees_its_place() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let mut open_ones = Vec::new();
    for _ in 0..10 {
        let (s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
        open_ones.push(s);
    }
    let s = open(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s.status, StatusCode::TOO_MANY_REQUESTS, "{}", s.json);
    assert_eq!(s.json["code"], json!("too_many_streams"));
    assert_eq!(f.state.hub.streams(wb), 10);
    // The client goes away without a word: its place is free at once.
    drop(open_ones.pop());
    assert_eq!(f.state.hub.streams(wb), 9);
    let (_again, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(f.state.hub.streams(wb), 10);

    // `max_streams` = 0: every stream is refused, the client polls.
    let off = fixture_with(|st| st.hub = hub_with(st, 0, StreamTimes::default())).await;
    let wb = sheet_workbook(&off).await;
    let s = open(&off, wb, &off.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s.status, StatusCode::TOO_MANY_REQUESTS, "{}", s.json);
    assert_eq!(s.json["code"], json!("too_many_streams"));
}

#[tokio::test]
async fn refresh_min_ms_follows_the_number_of_streams() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let client = Uuid::new_v4();
    let mut held = Vec::new();
    let mut seen = Vec::new();
    for target in [10usize, 11, 50, 51] {
        while held.len() < target {
            let user = UserId(Uuid::from_u128(1_000 + held.len() as u128 / 10));
            held.push(f.state.hub.watch(wb, user).await.unwrap());
        }
        let (s, v) = edit_state(&f, wb, &f.viewer_tok, client).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        seen.push((target, v["refresh_min_ms"].as_u64().unwrap()));
    }
    assert_eq!(
        seen,
        vec![(10, 1_000), (11, 3_000), (50, 3_000), (51, 5_000)]
    );
}

// ── route ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_stream_has_the_headers_of_6_3() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (s, state) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s.headers["content-type"], "text/event-stream");
    assert_eq!(s.headers["cache-control"], "no-store");
    assert_eq!(s.headers["x-accel-buffering"], "no");
    assert_eq!(state["status"], json!("free"));
    assert!(state.get("lease_id").is_none());
}

#[tokio::test]
async fn hello_first_then_each_event_from_the_real_route() {
    let f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let viewer_client = Uuid::new_v4();
    let editor_client = Uuid::new_v4();
    let (mut viewer, v0) = hello(&f, wb, &f.viewer_tok, viewer_client).await;
    let (mut editor, e0) = hello(&f, wb, &f.editor_tok, Uuid::new_v4()).await;
    // Each receiver gets its own rights: the editor may edit, the viewer may not.
    assert_eq!(e0["can"]["edit"], json!(true), "{e0}");
    assert_eq!(v0["can"]["edit"], json!(false), "{v0}");

    // state: the editor starts editing.
    let lease = take(&f, wb, &f.editor_tok, editor_client).await;
    let (st, _) = viewer.until("state").await;
    assert_eq!(st.data["status"], json!("held"));
    assert_eq!(st.data["holder"]["you"], json!(false));
    let (est, _) = editor.until("state").await;
    assert_eq!(est.data["holder"]["you"], json!(true));
    assert_eq!(
        est.data["holder"]["this_client"],
        json!(false),
        "another tab"
    );

    // rev: an accepted write.
    let before = rev_of(&f, wb).await;
    let (s, v) = put_with(&f, wb, &f.editor_tok, Some(lease), Some(Uuid::new_v4())).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (rev, _) = viewer.until("rev").await;
    assert!(rev.data["rev"].as_i64().unwrap() > before, "{rev:?}");
    for k in ["version", "layout_rev", "doc_rev", "refresh_min_ms"] {
        assert!(rev.data[k].is_number(), "{k} in {rev:?}");
    }

    // refresh: the refresh point moves.
    f.set_manual(wb).await;
    let (s, v) = f.run(wb, &f.owner_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (refresh, _) = viewer.until("refresh").await;
    assert!(refresh.data["refresh_point_at"].is_string(), "{refresh:?}");

    // comments: B5 builds the comment routes; its writes call the same notify.
    send(&f, wb, LiveKind::Comments).await;
    let (c, _) = viewer.until("comments").await;
    assert_eq!(c.data, json!({}));

    // trashed: the stream says so and ends.
    let (s, v) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert!(s.is_success(), "trash: {s} {v}");
    let (t, _) = viewer.until("trashed").await;
    assert_eq!(t.data, json!({}));
    assert!(viewer.ended().await, "the stream ends after `trashed`");

    // Ids count per connection.
    let ids: Vec<u64> = [&st, &rev, &refresh, &c, &t]
        .iter()
        .map(|f| f.id.unwrap())
        .collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
}

#[tokio::test]
async fn keep_alive_after_15_seconds_of_quiet() {
    // No re-check in this test: the clock is paused and jumps.
    let quiet = fixture_with(|st| {
        st.hub = hub_with(
            st,
            100,
            StreamTimes {
                recheck: Duration::from_secs(3_600),
                ..StreamTimes::default()
            },
        )
    })
    .await;
    let wb2 = sheet_workbook(&quiet).await;
    let (mut s, _) = hello(&quiet, wb2, &quiet.viewer_tok, Uuid::new_v4()).await;
    tokio::time::pause();
    let t0 = tokio::time::Instant::now();
    let frame = s
        .next_within(Duration::from_secs(20))
        .await
        .expect("a frame");
    assert_eq!(frame.comment.as_deref(), Some("keep-alive"), "{frame:?}");
    let waited = t0.elapsed();
    assert!(
        // The keep-alive timer starts at hello, a moment before the clock was paused.
        waited > Duration::from_secs(14) && waited <= Duration::from_secs(15),
        "keep-alive after {waited:?}"
    );
}

#[tokio::test]
async fn bye_after_30_minutes() {
    let f = fixture_with(|st| {
        st.hub = hub_with(
            st,
            100,
            StreamTimes {
                recheck: Duration::from_secs(7_200),
                ..StreamTimes::default()
            },
        )
    })
    .await;
    let wb = sheet_workbook(&f).await;
    let (mut s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    tokio::time::pause();
    let t0 = tokio::time::Instant::now();
    let mut keep_alives = 0;
    let bye = loop {
        let fr = s
            .next_within(Duration::from_secs(3_600))
            .await
            .expect("a frame");
        if fr.comment.is_some() {
            keep_alives += 1;
            continue;
        }
        break fr;
    };
    assert_eq!(bye.event, "bye", "{bye:?}");
    assert!(bye.data["retry_ms"].is_number());
    // The deadline starts at open, a moment before the clock was paused.
    let took = t0.elapsed();
    assert!(
        took > Duration::from_secs(1_790) && took <= Duration::from_secs(1_800),
        "bye after {took:?}"
    );
    assert!(keep_alives >= 100, "{keep_alives} keep-alives in 30 min");
    assert!(s.ended().await);
}

#[tokio::test]
async fn bye_on_shutdown() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (mut s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    f.state.hub.stop_token().cancel();
    let (bye, _) = s.until("bye").await;
    assert!(bye.data["retry_ms"].is_number());
    assert!(s.ended().await);
    assert_eq!(f.state.hub.streams(wb), 0, "the place is free");
}

// ── re-check ────────────────────────────────────────────────────────────────

/// Opens a stream for a fresh `role` member, applies `change`, expects `revoked` at the next
/// check, within a few checks.
async fn revoked_after<F, Fut>(role: &str, change: F)
where
    F: FnOnce(Fixture, Uuid, Uuid, String) -> Fut,
    Fut: std::future::Future<Output = Fixture>,
{
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (uid, tok) = member(&f, if role == "guest" { "guest" } else { role }).await;
    if role == "guest" {
        share(&f, wb, uid).await;
    }
    let (mut s, _) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    // A check that passes changes nothing.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let f = change(f, wb, uid, tok).await;
    let (r, seen) = s.until("revoked").await;
    assert_eq!(r.data, json!({}));
    assert!(
        seen.iter()
            .all(|f| f.comment.is_some() || f.event != "state"),
        "{seen:?}"
    );
    assert!(s.ended().await, "the stream ends after `revoked`");
    assert_eq!(f.state.hub.streams(wb), 0);
}

/// Share `wb` with a guest (an object grant with the viewer role).
async fn share(f: &Fixture, wb: Uuid, uid: Uuid) {
    grant_object(f, wb, uid, "ws_viewer").await;
}

#[tokio::test]
async fn revoked_after_sign_out() {
    revoked_after("ws_viewer", |f, _, _, tok| async move {
        f.state.sessions.revoke(&tok).await.unwrap();
        f
    })
    .await;
}

#[tokio::test]
async fn revoked_after_the_user_is_deactivated() {
    revoked_after("ws_viewer", |f, _, uid, _| async move {
        sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
            .bind(uid)
            .execute(&f.db.pool)
            .await
            .unwrap();
        f
    })
    .await;
}

#[tokio::test]
async fn revoked_after_the_role_is_removed() {
    revoked_after("ws_viewer", |f, _, uid, _| async move {
        sqlx::query(
            "DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'workspace'",
        )
        .bind(uid)
        .execute(&f.db.pool)
        .await
        .unwrap();
        f
    })
    .await;
}

/// The person is still a member; only this workbook is denied to them. The membership checks
/// pass, so the read permission is what ends the stream.
#[tokio::test]
async fn revoked_after_this_workbook_is_denied() {
    revoked_after("ws_viewer", |f, wb, uid, _| async move {
        sqlx::query(
            "INSERT INTO access_grants \
               (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
             SELECT 'user', $1, r.id, 'object', 'sheet', $2, 'deny' FROM roles r \
              WHERE r.scope = 'workspace' AND r.name = 'ws_viewer'",
        )
        .bind(uid)
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
        f
    })
    .await;
}

#[tokio::test]
async fn revoked_after_the_share_is_removed() {
    revoked_after("guest", |f, wb, uid, _| async move {
        sqlx::query(
            "DELETE FROM access_grants WHERE principal_id = $1 AND scope_type = 'object' \
               AND scope_id = $2",
        )
        .bind(uid)
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
        f
    })
    .await;
}

#[tokio::test]
async fn revoked_after_the_feature_is_turned_off() {
    revoked_after("ws_viewer", |f, _, _, _| async move {
        let ws = ws_id(&f).await;
        sqlx::query(
            "INSERT INTO workspace_features (workspace_id, feature, enabled) \
             VALUES ($1, 'sheets', false) \
             ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = false",
        )
        .bind(ws)
        .execute(&f.db.pool)
        .await
        .unwrap();
        f
    })
    .await;
}

#[tokio::test]
async fn revoked_after_the_session_expires() {
    revoked_after("ws_viewer", |f, _, _, tok| async move {
        sqlx::query(
            "UPDATE sessions SET idle_expires_at = now() - interval '1 second' \
              WHERE token_hash = $1",
        )
        .bind(egret_auth::token::hash_token(&tok))
        .execute(&f.db.pool)
        .await
        .unwrap();
        f
    })
    .await;
}

#[tokio::test]
async fn a_workbook_deleted_for_good_while_open_ends_the_stream() {
    // No notify at all (a workspace purge, a script): the next check sees the row gone.
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (mut s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    // Let the listener's first-connect read finish, so only the check can see the row gone.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let reads = f.state.hub.reads();
    sqlx::query("DELETE FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (t, seen) = s.until("trashed").await;
    assert_eq!(t.data, json!({}));
    assert!(seen.iter().all(|f| f.event != "revoked"), "{seen:?}");
    assert_eq!(
        f.state.hub.reads(),
        reads,
        "the check saw it, not a hub read"
    );
    assert!(s.ended().await, "the stream ends after `trashed`");
    assert_eq!(f.state.hub.streams(wb), 0);

    // With a notify (any kind), the hub's own read already finds it gone, before a check.
    let wb = sheet_workbook(&f).await;
    let (mut s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    let mut tx = f.db.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .unwrap();
    notify(&mut tx, wb, LiveKind::Rev).await.unwrap();
    tx.commit().await.unwrap();
    let (t, _) = s.until("trashed").await;
    assert_eq!(t.data, json!({}));
    assert!(s.ended().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trash_is_heard_only_once_it_is_committed() {
    // The trash commits 1.5 s after its UPDATE (a deferred trigger sleeps at COMMIT). A notify
    // sent outside that transaction would be heard while the row still reads untrashed, and the
    // stream would learn of it only at the next check (30 s).
    let f = fixture().await;
    sqlx::raw_sql(
        "CREATE FUNCTION pg_temp_slow_commit() RETURNS trigger LANGUAGE plpgsql AS \
           $$BEGIN PERFORM pg_sleep(1.5); RETURN NULL; END$$; \
         CREATE CONSTRAINT TRIGGER slow_commit AFTER UPDATE ON sheets.workbooks \
           DEFERRABLE INITIALLY DEFERRED FOR EACH ROW \
           WHEN (NEW.deleted_at IS NOT NULL AND OLD.deleted_at IS NULL) \
           EXECUTE FUNCTION pg_temp_slow_commit();",
    )
    .execute(&f.db.pool)
    .await
    .unwrap();
    let wb = sheet_workbook(&f).await;
    let (mut s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    let (st, v) = f
        .call("POST", &format!("/{wb}/trash"), &f.owner_tok, None)
        .await;
    assert!(st.is_success(), "trash: {st} {v}");
    let (t, _) = s.until("trashed").await;
    assert_eq!(t.data, json!({}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_reader_gets_the_newest_state_and_nothing_piles_up() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let (mut s, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    // The reader reads nothing while 200 writes land.
    for _ in 0..200 {
        bump_rev(&f, wb, true).await;
    }
    let last = rev_of(&f, wb).await;
    // Let the hub's trailing read publish the last state.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut frames = Vec::new();
    while let Some(fr) = s.next_within(Duration::from_millis(700)).await {
        if fr.comment.is_none() {
            frames.push(fr);
        }
    }
    let revs: Vec<i64> = frames
        .iter()
        .filter(|fr| fr.event == "rev")
        .map(|fr| fr.data["rev"].as_i64().unwrap())
        .collect();
    // Nothing was queued per write: the stream holds only the newest state.
    assert!(
        frames.len() <= 3,
        "{} frames queued: {frames:?}",
        frames.len()
    );
    assert_eq!(
        revs.last().copied(),
        Some(last),
        "the newest state: {frames:?}"
    );
    assert_eq!(f.state.hub.streams(wb), 1, "still open");
}

#[tokio::test]
async fn a_right_that_changes_at_the_check_gives_a_state() {
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (uid, tok) = member(&f, "ws_editor").await;
    let (mut s, h) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    assert_eq!(h["can"]["edit"], json!(true));
    sqlx::query(
        "UPDATE access_grants g SET role_id = r.id FROM roles r \
          WHERE g.principal_id = $1 AND g.scope_type = 'workspace' \
            AND r.scope = 'workspace' AND r.name = 'ws_viewer'",
    )
    .bind(uid)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (st, _) = s.until("state").await;
    assert_eq!(st.data["can"]["edit"], json!(false), "{st:?}");
}

// ── no values ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn stream_carries_no_values() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let viewer_client = Uuid::new_v4();
    let editor_client = Uuid::new_v4();
    let (mut viewer, _) = hello(&f, wb, &f.viewer_tok, viewer_client).await;
    let (mut holder, _) = hello(&f, wb, &f.editor_tok, editor_client).await;

    let lease = take(&f, wb, &f.editor_tok, editor_client).await;
    // A tab name, a workbook name and a cell full of canaries.
    let (cur, etag) = get_wb(&f, wb, &f.editor_tok).await;
    let mut doc = cur["doc"].clone();
    doc["tabs"][0]["name"] = json!(format!("{CANARY} tab"));
    let l = lease.to_string();
    let w = Uuid::new_v4().to_string();
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            &f.editor_tok,
            &heads(&etag, Some(&l), Some(&w)),
            Some(json!({ "name": format!("{CANARY} book"), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, etag) = get_wb(&f, wb, &f.editor_tok).await;
    let w = Uuid::new_v4().to_string();
    let body = json!({ "ops": [
        { "op": "set", "r": 0, "c": 0, "input": format!("{CANARY} cell") },
        { "op": "set", "r": 1, "c": 0, "input": format!("=\"{CANARY}\"&\"formula\"") },
    ] });
    let (s, _, v) = f
        .call_with(
            "POST",
            &format!("/{wb}/tabs/s1/cells"),
            &f.editor_tok,
            &heads(&etag, Some(&l), Some(&w)),
            Some(body),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // An ask, a comment notify, a release: more events with names and ids around.
    let (_, ask_tok) = member(&f, "ws_editor").await;
    let (s, v) = f
        .call(
            "POST",
            &format!("/{wb}/edit/requests"),
            &ask_tok,
            Some(json!({ "client": Uuid::new_v4() })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    send(&f, wb, LiveKind::Comments).await;
    let (s, v) = release(&f, wb, &f.editor_tok, editor_client, lease).await;
    assert!(s.is_success(), "{v}");

    viewer.until("comments").await;
    holder.until("comments").await;
    // Drain what is left of the burst.
    while viewer
        .next_within(Duration::from_millis(400))
        .await
        .is_some()
    {}
    while holder
        .next_within(Duration::from_millis(400))
        .await
        .is_some()
    {}
    for (who, s) in [("viewer", &viewer), ("holder", &holder)] {
        assert!(
            !s.raw.contains(CANARY),
            "{who} stream has a value: {}",
            s.raw
        );
        assert!(
            !s.raw.contains(&lease.to_string()),
            "{who} stream has the lease id"
        );
        assert!(!s.raw.contains("lease_id"), "{who}: {}", s.raw);
        assert!(
            s.raw.contains("event: rev"),
            "{who} saw the write: {}",
            s.raw
        );
    }
}

// ── cost ────────────────────────────────────────────────────────────────────

/// Counts every permission question.
struct CountingPdp {
    inner: Arc<dyn Pdp>,
    calls: Arc<AtomicU64>,
}

#[async_trait::async_trait]
impl Pdp for CountingPdp {
    async fn authorize(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.authorize(subject, action, resource).await
    }

    async fn probe(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.probe(subject, action, resource).await
    }
}

#[tokio::test]
async fn fifty_streams_and_twenty_events_ask_no_permission_per_event() {
    let calls = Arc::new(AtomicU64::new(0));
    let counter = calls.clone();
    let f = fixture_with(move |st| {
        st.pdp = Arc::new(CountingPdp {
            inner: st.pdp.clone(),
            calls: counter,
        });
        // No check inside the measured time.
        st.hub = hub_with(
            st,
            1000,
            StreamTimes {
                recheck: Duration::from_secs(3_600),
                ..StreamTimes::default()
            },
        );
    })
    .await;
    let wb = sheet_workbook(&f).await;
    let mut toks = Vec::new();
    for _ in 0..5 {
        toks.push(member(&f, "ws_viewer").await.1);
    }
    let at_start = calls.load(Ordering::SeqCst);
    let mut streams = Vec::new();
    for i in 0..50 {
        let (s, _) = hello(&f, wb, &toks[i / 10], Uuid::new_v4()).await;
        streams.push(s);
    }
    let opened = calls.load(Ordering::SeqCst) - at_start;

    for _ in 0..20 {
        send(&f, wb, LiveKind::Lease).await;
        bump_rev(&f, wb, true).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    let last = rev_of(&f, wb).await;
    for s in &mut streams {
        loop {
            let fr = s.next().await.expect("events");
            if fr.event == "rev" && fr.data["rev"].as_i64() == Some(last) {
                break;
            }
        }
    }
    let per_events = calls.load(Ordering::SeqCst) - at_start - opened;
    println!(
        "permission calls: open 50 streams = {opened} ({} per stream), 20 events x 50 streams = {per_events}",
        opened as f64 / 50.0
    );
    assert_eq!(per_events, 0, "events must not ask permissions");
    assert!(opened <= 50 * 3, "{opened} calls to open 50 streams");
}

// ── comments reach the hub (S5 B5 + B4) ────────────────────────────────────────

async fn comment(f: &Fixture, wb: Uuid, tok: &str, rev: i64, body: &str) -> (StatusCode, Value) {
    f.call(
        "POST",
        &format!("/{wb}/comments"),
        tok,
        Some(json!({
            "rev": rev,
            "anchor": { "kind": "cell", "tab": "s1", "r": 0, "c": 0 },
            "body": body,
            "mentions": [],
        })),
    )
    .await
}

/// A comment that is saved is heard by every viewer of the workbook and by no one else; the
/// event carries neither text nor names; a refused comment is heard by nobody.
#[tokio::test]
async fn a_saved_comment_is_heard_by_a_second_viewer_and_not_by_a_stranger() {
    let f = fixture().await;
    let wb = sheet_workbook(&f).await;
    let other = sheet_workbook(&f).await;
    let (mut viewer, _) = hello(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    let (mut elsewhere, _) = hello(&f, other, &f.viewer_tok, Uuid::new_v4()).await;
    // Someone with no right on the workspace cannot even open the stream.
    let (_, stranger_tok) = member(&f, "guest").await;
    let denied = open(&f, wb, &stranger_tok, Uuid::new_v4()).await;
    assert_ne!(denied.status, StatusCode::OK);

    let rev = revs(&f, wb).await.0;
    // Refused (a rev from the future): nothing is saved, nothing is heard.
    let (s, _) = comment(&f, wb, &f.editor_tok, rev + 50, CANARY).await;
    assert!(s.is_client_error(), "{s}");
    assert!(viewer
        .next_within(Duration::from_millis(400))
        .await
        .is_none());

    let (s, v) = comment(&f, wb, &f.editor_tok, rev, CANARY).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (ev, _) = viewer.until("comments").await;
    assert_eq!(ev.data, json!({}));
    assert!(
        !viewer.raw.contains(CANARY),
        "text in the stream: {}",
        viewer.raw
    );
    // The other workbook's stream heard nothing of it.
    assert!(
        elsewhere
            .next_within(Duration::from_millis(400))
            .await
            .is_none(),
        "{}",
        elsewhere.raw
    );

    // Every kind of write to a thread is heard: reply, edit, resolve, reopen, delete.
    let thread = v["id"].as_str().unwrap().to_string();
    let first = v["comments"][0]["id"].as_str().unwrap().to_string();
    let base = format!("/{wb}/comments/{thread}");
    let steps = [
        (
            "POST",
            format!("{base}/replies"),
            Some(json!({ "body": "r", "mentions": [] })),
        ),
        (
            "PUT",
            format!("{base}/replies/{first}"),
            Some(json!({ "body": "e", "mentions": [] })),
        ),
        (
            "PUT",
            format!("{base}/resolved"),
            Some(json!({ "resolved": true })),
        ),
        (
            "PUT",
            format!("{base}/resolved"),
            Some(json!({ "resolved": false })),
        ),
        ("DELETE", format!("{base}/replies/{first}"), None),
    ];
    for (method, path, body) in steps {
        let (s, v) = f.call(method, &path, &f.editor_tok, body).await;
        assert!(s.is_success(), "{method} {path}: {s} {v}");
        viewer.until("comments").await;
    }
}

// ── B4 follow-ups: the first read has a time limit ─────────────────────────────

/// The hub cannot read (its only connection is taken): the stream answers `503
/// stream_not_ready` after `ready` and gives its place back, instead of waiting for ever.
#[tokio::test]
async fn a_stream_whose_first_read_never_comes_answers_503_and_frees_its_place() {
    let slot: Arc<std::sync::Mutex<Option<sqlx::PgPool>>> = Arc::default();
    let put = slot.clone();
    let f = fixture_with(move |st| {
        let opts = (*st.db.pool.connect_options()).clone();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(opts);
        *put.lock().unwrap() = Some(pool.clone());
        st.hub = LiveHub::new(egret_metastore::Db { pool }, 100, CancellationToken::new())
            .with_times(StreamTimes {
                ready: Duration::from_millis(300),
                ..StreamTimes::default()
            });
    })
    .await;
    let wb = sheet_workbook(&f).await;
    let pool = slot.lock().unwrap().clone().unwrap();
    let _held = pool.acquire().await.unwrap();
    let t = std::time::Instant::now();
    let s = open(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
    assert_eq!(s.status, StatusCode::SERVICE_UNAVAILABLE, "{}", s.json);
    assert_eq!(s.json["code"], "stream_not_ready", "{}", s.json);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert_eq!(f.state.hub.streams(wb), 0, "the place is free");
    // Ten failed opens in a row do not use up the viewer's ten places.
    for _ in 0..11 {
        let s = open(&f, wb, &f.viewer_tok, Uuid::new_v4()).await;
        assert_eq!(s.status, StatusCode::SERVICE_UNAVAILABLE, "{}", s.json);
    }
    assert_eq!(f.state.hub.watched(), 0);
}

// ── QA probes (kill M2, M3, M8, group removal) ─────────────────────────────

/// A stream only re-checks while someone reads it, so the body is polled here: a check must not
/// move the session's expiry or last-seen time.
#[tokio::test]
async fn qa_polled_check_does_not_keep_the_session_alive() {
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (_, tok) = member(&f, "ws_viewer").await;
    let (mut s, _) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    let times = || async {
        let t: (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
            "SELECT idle_expires_at, last_seen_at FROM sessions WHERE token_hash = $1",
        )
        .bind(egret_auth::token::hash_token(&tok))
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
        t
    };
    let before = times().await;
    // Poll for four check periods (300 ms each).
    assert!(s.next_within(Duration::from_millis(1_300)).await.is_none());
    assert_eq!(times().await, before, "a stream check moved the session");
}

#[tokio::test]
async fn qa_revoked_after_the_workspace_is_archived() {
    revoked_after("ws_viewer", |f, _, _, _| async move {
        sqlx::query("UPDATE workspaces SET status = 'archived' WHERE slug = $1")
            .bind(&f.slug)
            .execute(&f.db.pool)
            .await
            .unwrap();
        f
    })
    .await;
}

/// A workbook trashed straight in the table (no notify, as a restore job or an admin tool would)
/// still ends the stream at the next check.
#[tokio::test]
async fn qa_trashed_without_notify_ends_at_the_check() {
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (_, tok) = member(&f, "ws_viewer").await;
    let (mut s, _) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    sqlx::query("UPDATE sheets.workbooks SET deleted_at = now() WHERE id = $1")
        .bind(wb)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (e, _) = s.until("trashed").await;
    assert_eq!(e.data, json!({}));
    assert!(s.ended().await);
}

/// A person whose only access is a group's role loses the stream when they leave the group.
#[tokio::test]
async fn qa_revoked_after_leaving_the_group() {
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (uid, tok) = member(&f, "guest").await; // no workspace grant of their own
    let gid: Uuid = sqlx::query_scalar("INSERT INTO groups (name) VALUES ($1) RETURNING id")
        .bind(format!("g_{}", Uuid::new_v4().simple()))
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_groups (user_id, group_id) VALUES ($1, $2)")
        .bind(uid)
        .bind(gid)
        .execute(&f.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'group', $2, r.id, 'workspace', w.id FROM roles r, workspaces w \
          WHERE r.scope = 'workspace' AND r.name = 'ws_viewer' AND w.slug = $1",
    )
    .bind(&f.slug)
    .bind(gid)
    .execute(&f.db.pool)
    .await
    .unwrap();
    let (mut s, _) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    sqlx::query("DELETE FROM user_groups WHERE user_id = $1")
        .bind(uid)
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (r, _) = s.until("revoked").await;
    assert_eq!(r.data, json!({}));
    assert!(s.ended().await);
}

// ── re-check: failures, impersonation scope, a switched user ────────────────

/// A permission service that can be told to fail.
struct FlakyPdp {
    inner: Arc<dyn Pdp>,
    fail: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl Pdp for FlakyPdp {
    async fn authorize(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(egret_core::Error::Internal(anyhow::anyhow!("pdp is down")));
        }
        self.inner.authorize(subject, action, resource).await
    }

    async fn probe(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> egret_core::Result<Decision> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(egret_core::Error::Internal(anyhow::anyhow!("pdp is down")));
        }
        self.inner.probe(subject, action, resource).await
    }
}

/// A check that cannot be answered is not an answer of "yes": the stream ends (the client
/// reconnects and is judged again), it does not stay open on the old rights.
#[tokio::test]
async fn a_check_that_cannot_be_answered_ends_the_stream() {
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = fail.clone();
    let f = fixture_with(move |st| {
        st.pdp = Arc::new(FlakyPdp {
            inner: st.pdp.clone(),
            fail: flag,
        });
        st.hub = hub_with(st, 100, fast_recheck());
    })
    .await;
    let wb = sheet_workbook(&f).await;
    let (_, tok) = member(&f, "ws_viewer").await;
    let (mut s, _) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    // Healthy checks pass and say nothing.
    assert!(s.next_within(Duration::from_millis(700)).await.is_none());
    assert_eq!(f.state.hub.streams(wb), 1);
    fail.store(true, Ordering::SeqCst);
    let (bye, seen) = s.until("bye").await;
    assert!(bye.data["retry_ms"].is_number(), "{bye:?}");
    assert!(
        seen.iter()
            .all(|f| f.comment.is_some() || f.event != "state"),
        "no state from a failed check: {seen:?}"
    );
    assert!(s.ended().await);
    assert_eq!(f.state.hub.streams(wb), 0, "the place is free");
}

async fn session_id(f: &Fixture, tok: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM sessions WHERE token_hash = $1")
        .bind(egret_auth::token::hash_token(tok))
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// An admin session impersonating `target` inside this workspace only.
async fn impersonate_here(f: &Fixture) -> (Uuid, String, Uuid) {
    let (admin, tok) = member(f, "ws_viewer").await;
    let (target, _) = member(f, "ws_viewer").await;
    sqlx::query(
        "INSERT INTO impersonations \
         (admin_session_id, impersonator_id, target_user_id, workspace_scope_id, reason, expires_at) \
         VALUES ($1, $2, $3, $4, 'test', now() + interval '1 hour')",
    )
    .bind(session_id(f, &tok).await)
    .bind(admin)
    .bind(target)
    .bind(ws_id(f).await)
    .execute(&f.db.pool)
    .await
    .unwrap();
    (target, tok, admin)
}

/// An impersonation limited to this workspace keeps the stream; moved to another workspace it
/// ends it (the person behind the token may no longer act here).
#[tokio::test]
async fn revoked_when_the_impersonation_scope_is_not_this_workspace() {
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (target, tok, admin) = impersonate_here(&f).await;
    let (mut s, h) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    assert!(h["can"].is_object(), "{h}");
    // Scope equals this workspace: checks pass, nothing is said.
    assert!(s.next_within(Duration::from_millis(900)).await.is_none());
    assert_eq!(f.state.hub.streams(wb), 1);
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug, name, created_by, status) \
         VALUES ($1, 'other', $2, 'active') RETURNING id",
    )
    .bind(format!("o-{}", Uuid::new_v4().simple()))
    .bind(admin)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    let moved =
        sqlx::query("UPDATE impersonations SET workspace_scope_id = $1 WHERE target_user_id = $2")
            .bind(other)
            .bind(target)
            .execute(&f.db.pool)
            .await
            .unwrap();
    assert_eq!(moved.rows_affected(), 1);
    let (r, _) = s.until("revoked").await;
    assert_eq!(r.data, json!({}));
    assert!(s.ended().await);
    assert_eq!(f.state.hub.streams(wb), 0);
}

/// The token now belongs to somebody else (same rights): it is another person, so the stream
/// ends.
#[tokio::test]
async fn revoked_when_the_session_belongs_to_another_user() {
    let f = fixture_with(|st| st.hub = hub_with(st, 100, fast_recheck())).await;
    let wb = sheet_workbook(&f).await;
    let (_, tok) = member(&f, "ws_viewer").await;
    let (other, _) = member(&f, "ws_viewer").await;
    let (mut s, _) = hello(&f, wb, &tok, Uuid::new_v4()).await;
    assert!(s.next_within(Duration::from_millis(700)).await.is_none());
    sqlx::query("UPDATE sessions SET user_id = $1 WHERE token_hash = $2")
        .bind(other)
        .bind(egret_auth::token::hash_token(&tok))
        .execute(&f.db.pool)
        .await
        .unwrap();
    let (r, _) = s.until("revoked").await;
    assert_eq!(r.data, json!({}));
    assert!(s.ended().await);
}
