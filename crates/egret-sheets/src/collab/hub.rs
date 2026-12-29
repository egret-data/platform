//! S5 live hub (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §6.3).
//!
//! One `PgListener` per replica on channel [`CHANNEL`], on its own connection outside the
//! pool, started by the first stream. A writer calls [`notify`] inside the transaction that
//! made the change, so nobody hears of a rolled-back one. On a payload the hub re-reads one
//! small state of that workbook, at most once per [`THROTTLE`], and publishes it in a
//! `tokio::sync::watch`: a slow reader gets the newest state and misses nothing that matters.
//!
//! The state carries no value, name or `lease_id` of its own making: counters, the lease row
//! (turned into a per-receiver `EditState` by the stream) and the refresh point time.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use egret_core::{Error, Result, UserId};
use egret_metastore::Db;
use sqlx::postgres::{PgListener, PgPoolOptions};
use sqlx::PgConnection;
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::coedit::dto::{EditsEvent, PresenceEvent};
use crate::coedit::log;
use crate::coedit::presence::{self, Registry};
use crate::coedit::steps::{self, Step};
use crate::collab::lease::{self, LeaseRow};
use crate::sheet::gate::EvalGate;
use crate::store;

/// The Postgres channel of every live event.
pub const CHANNEL: &str = "sheets_events";
/// At most one state read per workbook in this time.
pub const THROTTLE: Duration = Duration::from_millis(100);
/// Streams of one workbook on this replica (§6.3).
pub const MAX_PER_WORKBOOK: u32 = 100;
/// Streams of one person on one workbook on this replica (§6.3).
pub const MAX_PER_USER: u32 = 10;
/// Writes kept for the streams of one workbook; a reader further behind reads it again.
pub(crate) const WINDOW: usize = 256;
/// Wait before the listener tries again after a failed connection.
const RETRY: Duration = Duration::from_millis(500);

/// The times of a stream (§6.3). Tests shorten the re-check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamTimes {
    /// Keep-alive comment (the Helm ingress cuts an idle connection at 60 s).
    pub keep_alive: Duration,
    /// Permission re-check.
    pub recheck: Duration,
    /// A stream lives at most this long, then `bye`.
    pub max_life: Duration,
    /// How long a new stream waits for the hub's first read of the workbook.
    pub ready: Duration,
}

impl Default for StreamTimes {
    fn default() -> Self {
        StreamTimes {
            keep_alive: Duration::from_secs(15),
            recheck: Duration::from_secs(30),
            max_life: Duration::from_secs(30 * 60),
            ready: Duration::from_secs(10),
        }
    }
}

/// What changed. The payload is `<workbook uuid>:<kind>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveKind {
    /// The document counters moved (an accepted write).
    Rev,
    /// The lease, a hand-over or an ask changed.
    Lease,
    /// A comment thread changed (B5).
    Comments,
    /// The refresh point moved.
    Refresh,
    /// The workbook went to the trash.
    Trashed,
}

impl LiveKind {
    pub const ALL: [LiveKind; 5] = [
        LiveKind::Rev,
        LiveKind::Lease,
        LiveKind::Comments,
        LiveKind::Refresh,
        LiveKind::Trashed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            LiveKind::Rev => "rev",
            LiveKind::Lease => "lease",
            LiveKind::Comments => "comments",
            LiveKind::Refresh => "refresh",
            LiveKind::Trashed => "trashed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        LiveKind::ALL.into_iter().find(|k| k.as_str() == s)
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// Tell every replica that `wb` changed. Call it on the transaction that made the change:
/// Postgres delivers the notification only when that transaction commits.
pub async fn notify(conn: &mut PgConnection, wb: Uuid, kind: LiveKind) -> Result<()> {
    sqlx::query("SELECT pg_notify('sheets_events', $1)")
        .bind(format!("{wb}:{}", kind.as_str()))
        .execute(conn)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    Ok(())
}

/// The document counters of a workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DocCounters {
    pub rev: i64,
    pub version: i64,
    pub layout_rev: i64,
    pub doc_rev: i64,
}

/// One published state of a workbook.
#[derive(Debug, Clone, Default)]
pub struct LiveSnapshot {
    /// The last writes, for the streams of a workbook that is edited together.
    pub(crate) edits: Arc<Window>,
    /// `false` until the first read: a stream waits for it before `hello`.
    pub ready: bool,
    /// `None`: the workbook no longer exists.
    pub counters: Option<DocCounters>,
    pub trashed: bool,
    pub lease: LeaseRow,
    pub refresh_point_at: Option<DateTime<Utc>>,
    /// How many times each [`LiveKind`] was heard (by [`LiveKind::index`]). A stream compares
    /// them with the last state it sent, so states it skipped still give their events.
    pub seq: [u64; 5],
}

/// Over a limit of §6.3: `429 too_many_streams`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyStreams;

#[derive(Default)]
struct Book {
    tx: Option<watch::Sender<Arc<LiveSnapshot>>>,
    streams: u32,
    users: HashMap<UserId, u32>,
    /// Kinds heard since the last read started.
    pending: [bool; 5],
    /// Something asks for a read (a payload, a new book, a reconnect).
    dirty: bool,
    /// A read task runs for this book.
    reading: bool,
    /// A stream of it was opened where people edit together.
    together: bool,
    /// Tells this entry from an earlier one of the same workbook, so a read task of a freed
    /// entry stops instead of reading for the new one too.
    gen: u64,
}

#[derive(Default)]
struct Books {
    total: u32,
    next_gen: u64,
    map: HashMap<Uuid, Book>,
}

struct Inner {
    db: Db,
    times: StreamTimes,
    max_streams: u32,
    stop: CancellationToken,
    books: Mutex<Books>,
    reads: AtomicU64,
    presence: Registry,
    presence_ttl: Duration,
    sweeping: AtomicBool,
    listening: AtomicBool,
    started: AtomicBool,
    /// The server's calculation gate, for `refresh_min_ms` of a co-edited workbook (C6).
    gate: Arc<EvalGate>,
    /// `application_name` of the listener connection, so a test can find (and end) it.
    name: String,
}

/// The live hub of this replica. Cheap to clone.
#[derive(Clone)]
pub struct LiveHub {
    inner: Arc<Inner>,
}

impl Default for LiveHub {
    fn default() -> Self {
        let db = Db::connect_lazy("postgres://postgres@localhost/postgres")
            .expect("valid lazy postgres url");
        LiveHub::new(db, 0, CancellationToken::new())
    }
}

/// One write as every stream sends it.
#[derive(Debug, Clone)]
pub(crate) enum Frame {
    /// The data of the event `edits`, built once: every receiver gets these bytes.
    Edits(Arc<str>),
    /// A version was restored: there are no steps across it.
    Restored,
}

/// The writes after rev `floor`, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Window {
    pub(crate) floor: i64,
    pub(crate) frames: VecDeque<(i64, Frame)>,
}

/// The `refresh_min_ms` of a workbook that is edited together. Co-editing C6 makes it follow the
/// time the last calculation took and the open streams (T11): this is the one place that gives it.
pub(crate) fn coedit_refresh_min_ms(gate: &EvalGate, wb: Uuid, streams: u32) -> u64 {
    gate.refresh_min_ms(wb, streams)
}

/// The writes after rev `after` up to `upto` as frames. `None` when they cannot all be had: too
/// many, or one is not in the log.
pub(crate) async fn frames(
    db: &Db,
    gate: &EvalGate,
    wb: Uuid,
    streams: u32,
    after: i64,
    upto: i64,
) -> Result<Option<Vec<(i64, Frame)>>> {
    if upto - after > WINDOW as i64 {
        return Ok(None);
    }
    let Some(entries) = log::tail(db, wb, after, upto).await? else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        if e.steps.iter().any(|s| matches!(s, Step::Reset)) {
            out.push((e.seq, Frame::Restored));
            continue;
        }
        let (Some(author), Some(client)) = (e.author, e.client) else {
            return Ok(None);
        };
        let event = EditsEvent {
            rev: e.seq,
            author,
            client,
            steps: steps::wire(&e.steps),
            refresh_min_ms: coedit_refresh_min_ms(gate, wb, streams),
        };
        let data = serde_json::to_string(&event).map_err(|e| Error::Internal(e.into()))?;
        out.push((e.seq, Frame::Edits(data.into())));
    }
    Ok(Some(out))
}

/// The window up to the rev of `snap`, from the one of `prev`.
async fn follow(
    db: &Db,
    gate: &EvalGate,
    wb: Uuid,
    streams: u32,
    prev: &LiveSnapshot,
    snap: &LiveSnapshot,
    together: bool,
) -> Result<Arc<Window>> {
    let Some(rev) = snap.counters.map(|c| c.rev) else {
        return Ok(prev.edits.clone());
    };
    let empty = || {
        Arc::new(Window {
            floor: rev,
            frames: VecDeque::new(),
        })
    };
    // The first read, or nobody edits together: nothing before this one is kept.
    let Some(last) = prev.counters.map(|c| c.rev).filter(|_| together) else {
        return Ok(empty());
    };
    if rev <= last {
        return Ok(prev.edits.clone());
    }
    let Some(new) = frames(db, gate, wb, streams, last, rev).await? else {
        return Ok(empty());
    };
    let mut window = Window {
        floor: prev.edits.floor,
        frames: prev.edits.frames.clone(),
    };
    window.frames.extend(new);
    while window.frames.len() > WINDOW {
        if let Some((seq, _)) = window.frames.pop_front() {
            window.floor = seq;
        }
    }
    Ok(Arc::new(window))
}

/// The server's `refresh_min_ms` for `streams` open on a workbook (§6.2).
pub fn refresh_min_ms(streams: u32) -> u64 {
    match streams {
        0..=10 => 1_000,
        11..=50 => 3_000,
        _ => 5_000,
    }
}

impl LiveHub {
    /// `max_streams` 0 turns streams off. `stop` ends the listener and every stream.
    pub fn new(db: Db, max_streams: u32, stop: CancellationToken) -> Self {
        LiveHub {
            inner: Arc::new(Inner {
                db,
                times: StreamTimes::default(),
                max_streams,
                stop,
                books: Mutex::new(Books::default()),
                reads: AtomicU64::new(0),
                presence: Registry::default(),
                presence_ttl: presence::TTL,
                sweeping: AtomicBool::new(false),
                listening: AtomicBool::new(false),
                started: AtomicBool::new(false),
                gate: Arc::default(),
                name: format!("egret-sheets-hub-{}", Uuid::new_v4().simple()),
            }),
        }
    }

    /// The same hub with the server's calculation gate, for `refresh_min_ms` (C6). Call before
    /// the first stream.
    pub fn with_gate(self, gate: Arc<EvalGate>) -> Self {
        let inner =
            Arc::try_unwrap(self.inner).unwrap_or_else(|_| panic!("with_gate on a shared hub"));
        LiveHub {
            inner: Arc::new(Inner { gate, ..inner }),
        }
    }

    /// The same hub with other stream times. Call before the first stream.
    pub fn with_times(self, times: StreamTimes) -> Self {
        let inner =
            Arc::try_unwrap(self.inner).unwrap_or_else(|_| panic!("with_times on a shared hub"));
        LiveHub {
            inner: Arc::new(Inner { times, ..inner }),
        }
    }

    /// How long a presence is kept when nothing more is heard from it. Call before the first
    /// stream.
    pub fn with_presence_ttl(self, presence_ttl: Duration) -> Self {
        let inner = Arc::try_unwrap(self.inner)
            .unwrap_or_else(|_| panic!("with_presence_ttl on a shared hub"));
        LiveHub {
            inner: Arc::new(Inner {
                presence_ttl,
                ..inner
            }),
        }
    }

    /// Whether a `presence` request of `client` is taken.
    pub(crate) fn admit_presence(&self, wb: Uuid, client: Uuid, user: Uuid) -> bool {
        self.start_sweeper();
        self.inner.presence.admit(wb, client, user)
    }

    /// Hands `event` to the streams of `wb`, here and on the other replicas.
    pub(crate) async fn publish_presence(
        &self,
        wb: Uuid,
        user: Uuid,
        event: PresenceEvent,
    ) -> Result<()> {
        publish(&self.inner, wb, user, event).await
    }

    fn start_sweeper(&self) {
        if self.inner.sweeping.swap(true, Ordering::SeqCst) {
            return;
        }
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let pause = (inner.presence_ttl / 4).max(Duration::from_millis(100));
            loop {
                tokio::select! {
                    () = inner.stop.cancelled() => return,
                    () = tokio::time::sleep(pause) => {}
                }
                inner.presence.sweep(inner.presence_ttl);
            }
        });
    }

    pub fn times(&self) -> StreamTimes {
        self.inner.times
    }

    /// Ends the listener and every stream (with `bye`).
    pub fn stop_token(&self) -> &CancellationToken {
        &self.inner.stop
    }

    /// State reads so far (tests).
    pub fn reads(&self) -> u64 {
        self.inner.reads.load(Ordering::SeqCst)
    }

    /// The listener holds a live `LISTEN` (tests).
    pub fn listening(&self) -> bool {
        self.inner.listening.load(Ordering::SeqCst)
    }

    /// `application_name` of the listener connection (tests).
    pub fn listener_name(&self) -> &str {
        &self.inner.name
    }

    /// Streams open on `wb` here.
    pub fn streams(&self, wb: Uuid) -> u32 {
        let books = self.inner.books.lock().expect("hub lock");
        books.map.get(&wb).map_or(0, |b| b.streams)
    }

    /// Workbooks with an entry (tests: the last watcher frees it).
    pub fn watched(&self) -> usize {
        self.inner.books.lock().expect("hub lock").map.len()
    }

    /// `refresh_min_ms` of `wb` now.
    pub fn refresh_min_ms(&self, wb: Uuid) -> u64 {
        refresh_min_ms(self.streams(wb))
    }

    /// A place to watch `wb` as `user`, or [`TooManyStreams`]. The place is freed when the
    /// returned [`LiveWatch`] drops, also when the client just goes away.
    pub async fn watch(
        &self,
        wb: Uuid,
        user: UserId,
    ) -> std::result::Result<LiveWatch, TooManyStreams> {
        let inner = &self.inner;
        let (rx, spawn_read) = {
            let mut books = inner.books.lock().expect("hub lock");
            if inner.max_streams == 0 || books.total >= inner.max_streams {
                return Err(TooManyStreams);
            }
            books.next_gen += 1;
            let gen = books.next_gen;
            let book = books.map.entry(wb).or_insert_with(|| Book {
                gen,
                ..Book::default()
            });
            let mine = book.users.get(&user).copied().unwrap_or(0);
            if book.streams >= MAX_PER_WORKBOOK || mine >= MAX_PER_USER {
                if book.streams == 0 {
                    books.map.remove(&wb);
                }
                return Err(TooManyStreams);
            }
            book.streams += 1;
            *book.users.entry(user).or_default() += 1;
            let spawn_read = book.tx.is_none().then_some(book.gen);
            let rx = match &book.tx {
                Some(tx) => tx.subscribe(),
                None => {
                    let (tx, rx) = watch::channel(Arc::new(LiveSnapshot::default()));
                    book.tx = Some(tx);
                    book.dirty = true;
                    book.reading = true;
                    rx
                }
            };
            books.total += 1;
            (rx, spawn_read)
        };
        let guard = LiveWatch {
            hub: self.clone(),
            wb,
            user,
            rx,
            joined: None,
        };
        self.start_listener();
        if let Some(gen) = spawn_read {
            tokio::spawn(read_loop(self.inner.clone(), wb, gen));
        }
        Ok(guard)
    }

    fn release(&self, wb: Uuid, user: UserId) {
        let mut books = self.inner.books.lock().expect("hub lock");
        books.total = books.total.saturating_sub(1);
        let Some(book) = books.map.get_mut(&wb) else {
            return;
        };
        book.streams = book.streams.saturating_sub(1);
        if let Some(n) = book.users.get_mut(&user) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                book.users.remove(&user);
            }
        }
        if book.streams == 0 {
            books.map.remove(&wb);
        }
    }

    fn start_listener(&self) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        tokio::spawn(listen_loop(self.inner.clone()));
    }
}

/// A watcher's place. Dropping it frees the place at once.
pub struct LiveWatch {
    hub: LiveHub,
    wb: Uuid,
    user: UserId,
    rx: watch::Receiver<Arc<LiveSnapshot>>,
    /// The `client` whose presence ends with this stream.
    joined: Option<Uuid>,
}

impl LiveWatch {
    pub fn receiver(&mut self) -> &mut watch::Receiver<Arc<LiveSnapshot>> {
        &mut self.rx
    }

    /// This stream is of a workbook that is edited together: from the next read on, the book keeps
    /// the writes.
    pub(crate) fn together(&self) {
        let mut books = self.hub.inner.books.lock().expect("hub lock");
        if let Some(book) = books.map.get_mut(&self.wb) {
            book.together = true;
        }
    }

    /// The first read of the workbook.
    pub async fn ready(&mut self) -> Option<Arc<LiveSnapshot>> {
        let snap = self.rx.wait_for(|s| s.ready).await.ok()?;
        Some(snap.clone())
    }

    /// The presence of the others, for a stream of `client`: what comes from now, and who is
    /// there already.
    pub(crate) fn join(&mut self, client: Uuid) -> (broadcast::Receiver<Arc<str>>, Vec<Arc<str>>) {
        self.hub.start_sweeper();
        self.joined = Some(client);
        let presence = &self.hub.inner.presence;
        presence.join(self.wb, client, self.user.0)
    }

    pub fn workbook(&self) -> Uuid {
        self.wb
    }
}

impl Drop for LiveWatch {
    fn drop(&mut self) {
        let (wb, user) = (self.wb, self.user.0);
        if let Some(client) = self.joined {
            let inner = self.hub.inner.clone();
            if inner.presence.part(wb, client, user) {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(async move {
                        let gone = Registry::gone(client);
                        if let Err(e) = publish(&inner, wb, user, gone).await {
                            tracing::warn!(error = %e, "sheets hub: presence end not sent");
                        }
                    });
                }
            }
        }
        self.hub.release(self.wb, self.user);
    }
}

/// Mark `wb` (all watched books when `None`) as needing a read and start its read task.
fn mark(inner: &Arc<Inner>, wb: Option<Uuid>, kinds: &[LiveKind]) {
    let mut spawn = Vec::new();
    {
        let mut books = inner.books.lock().expect("hub lock");
        let mut touch = |id: Uuid, book: &mut Book| {
            for k in kinds {
                book.pending[k.index()] = true;
            }
            book.dirty = true;
            if !book.reading {
                book.reading = true;
                spawn.push((id, book.gen));
            }
        };
        match wb {
            Some(id) => {
                if let Some(book) = books.map.get_mut(&id) {
                    touch(id, book);
                }
            }
            None => {
                for (id, book) in books.map.iter_mut() {
                    touch(*id, book);
                }
            }
        }
    }
    for (id, gen) in spawn {
        tokio::spawn(read_loop(inner.clone(), id, gen));
    }
}

/// Reads and publishes `wb` while it is dirty, then sleeps [`THROTTLE`] between reads.
async fn read_loop(inner: Arc<Inner>, wb: Uuid, gen: u64) {
    loop {
        let (kinds, prev, together, streams) = {
            let mut books = inner.books.lock().expect("hub lock");
            let Some(book) = books.map.get_mut(&wb).filter(|b| b.gen == gen) else {
                return;
            };
            if !book.dirty {
                book.reading = false;
                return;
            }
            book.dirty = false;
            let kinds = std::mem::take(&mut book.pending);
            let prev = book.tx.as_ref().map(|tx| tx.borrow().clone());
            (kinds, prev, book.together, book.streams)
        };
        let prev = prev.unwrap_or_default();
        inner.reads.fetch_add(1, Ordering::SeqCst);
        let read = match read_state(&inner.db, wb).await {
            Ok(mut snap) => follow(&inner.db, &inner.gate, wb, streams, &prev, &snap, together)
                .await
                .map(|edits| {
                    snap.edits = edits;
                    snap
                }),
            Err(e) => Err(e),
        };
        match read {
            Ok(mut snap) => {
                snap.seq = prev.seq;
                for (i, heard) in kinds.iter().enumerate() {
                    if *heard {
                        snap.seq[i] += 1;
                    }
                }
                let books = inner.books.lock().expect("hub lock");
                let book = books.map.get(&wb).filter(|b| b.gen == gen);
                if let Some(tx) = book.and_then(|b| b.tx.as_ref()) {
                    tx.send_replace(Arc::new(snap));
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, workbook = %wb, "sheets hub: state read failed");
                // Read again after the pause, keeping what was heard.
                let mut books = inner.books.lock().expect("hub lock");
                if let Some(book) = books.map.get_mut(&wb).filter(|b| b.gen == gen) {
                    for (i, heard) in kinds.iter().enumerate() {
                        book.pending[i] |= *heard;
                    }
                    book.dirty = true;
                }
            }
        }
        tokio::select! {
            () = inner.stop.cancelled() => {
                let mut books = inner.books.lock().expect("hub lock");
                if let Some(book) = books.map.get_mut(&wb).filter(|b| b.gen == gen) {
                    book.reading = false;
                }
                return;
            }
            () = tokio::time::sleep(THROTTLE) => {}
        }
    }
}

async fn publish(inner: &Inner, wb: Uuid, user: Uuid, event: PresenceEvent) -> Result<()> {
    let Some(payload) = inner.presence.publish(wb, user, event) else {
        return Ok(());
    };
    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(presence::CHANNEL)
        .bind(payload)
        .execute(&inner.db.pool)
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    Ok(())
}

async fn read_state(db: &Db, wb: Uuid) -> Result<LiveSnapshot> {
    let mut conn = db
        .pool
        .acquire()
        .await
        .map_err(|e| Error::Internal(e.into()))?;
    let row: Option<(i64, i64, i64, i64, bool)> = sqlx::query_as(
        "SELECT rev, version, layout_rev, doc_rev, deleted_at IS NOT NULL \
           FROM sheets.workbooks WHERE id = $1",
    )
    .bind(wb)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    let Some((rev, version, layout_rev, doc_rev, trashed)) = row else {
        return Ok(LiveSnapshot {
            ready: true,
            ..LiveSnapshot::default()
        });
    };
    let lease = lease::state_in(&mut conn, wb).await?;
    let refresh_point_at = store::policy_get(&mut *conn, wb)
        .await?
        .and_then(|p| p.point_at);
    Ok(LiveSnapshot {
        edits: Arc::default(),
        ready: true,
        counters: Some(DocCounters {
            rev,
            version,
            layout_rev,
            doc_rev,
        }),
        trashed,
        lease,
        refresh_point_at,
        seq: [0; 5],
    })
}

async fn connect_listener(inner: &Inner) -> std::result::Result<PgListener, sqlx::Error> {
    let opts = (*inner.db.pool.connect_options())
        .clone()
        .application_name(&inner.name);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .max_lifetime(None)
        .idle_timeout(None)
        .connect_with(opts)
        .await?;
    let mut listener = PgListener::connect_with(&pool).await?;
    // The pool is ours alone; a reconnect builds a new one.
    listener.ignore_pool_close_event(true);
    listener.listen_all([CHANNEL, presence::CHANNEL]).await?;
    Ok(listener)
}

/// Listens until `stop`. After every (re)connect every watched workbook is read again: a
/// change made while nobody listened is in that read.
async fn listen_loop(inner: Arc<Inner>) {
    let mut first = true;
    loop {
        let mut listener = tokio::select! {
            () = inner.stop.cancelled() => return,
            l = connect_listener(&inner) => match l {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!(error = %e, "sheets hub: cannot listen");
                    tokio::select! {
                        () = inner.stop.cancelled() => return,
                        () = tokio::time::sleep(RETRY) => continue,
                    }
                }
            },
        };
        inner.listening.store(true, Ordering::SeqCst);
        // Counters, trash and the refresh point are compared by the stream; a lease or comment
        // change in the gap cannot be seen from the read, so both are sent.
        // On the first connect no stream has sent anything yet that could be stale.
        let gap: &[LiveKind] = if first {
            &[]
        } else {
            &[LiveKind::Lease, LiveKind::Comments]
        };
        first = false;
        mark(&inner, None, gap);
        loop {
            let next = tokio::select! {
                () = inner.stop.cancelled() => {
                    inner.listening.store(false, Ordering::SeqCst);
                    return;
                }
                n = listener.try_recv() => n,
            };
            match next {
                Ok(Some(n)) if n.channel() == presence::CHANNEL => inner.presence.hear(n.payload()),
                Ok(Some(n)) => {
                    if let Some((wb, kind)) = parse_payload(n.payload()) {
                        mark(&inner, Some(wb), &[kind]);
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
        inner.listening.store(false, Ordering::SeqCst);
        tracing::warn!("sheets hub: listener lost, reconnecting");
        drop(listener);
    }
}

fn parse_payload(p: &str) -> Option<(Uuid, LiveKind)> {
    let (id, kind) = p.split_once(':')?;
    Some((Uuid::parse_str(id).ok()?, LiveKind::parse(kind)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trip() {
        let id = Uuid::new_v4();
        for k in LiveKind::ALL {
            assert_eq!(
                parse_payload(&format!("{id}:{}", k.as_str())),
                Some((id, k))
            );
        }
        assert_eq!(parse_payload("nope"), None);
        assert_eq!(parse_payload(&format!("{id}:values")), None);
    }

    #[test]
    fn refresh_min_ms_steps() {
        assert_eq!(refresh_min_ms(10), 1_000);
        assert_eq!(refresh_min_ms(11), 3_000);
        assert_eq!(refresh_min_ms(50), 3_000);
        assert_eq!(refresh_min_ms(51), 5_000);
    }
}
