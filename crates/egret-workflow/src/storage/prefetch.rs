//! W9c Task 9 (final review F2, the user's ruling of 2026-10-08): **no render
//! inside a transaction downloads anything or opens a connection.**
//!
//! # The window this closes
//!
//! `settle` renders `runIf`, an `If`'s condition, a `Switch`'s value, a
//! `Loop`'s `values:` (and its values file), a `Pause`'s `pauseDuration:`, a
//! `LoopUntil`'s condition, the SLA conditions and a `Subflow`'s target and
//! inputs **inside its caller's transaction**, holding a pool connection and
//! the row locks of every execution the transaction has touched (and, for
//! the scheduler and the Flow-trigger processor, the trigger, event and
//! window rows). Before this module a `kv()`, a namespace-file function, a
//! `read()` or a `Loop` over a file there downloaded, or connected, while
//! all of that was held.
//!
//! # The mechanism: a cache-only render, rolled back and replayed
//!
//! Inside a transaction the render scope is an [`InTransaction`]: it holds
//! the execution-file *resolutions* (taken in the transaction, statements
//! only: the one readability decision, and the only connection that sees the
//! index rows the transaction has just written) and a [`Prefetch`] cache. It
//! holds **no store and no connect options**, so it cannot do I/O. Every
//! body, namespace-file and KV read is a cache lookup.
//!
//! The transaction's outermost owner (`worker::txn`) checks the cache
//! **before it commits**: with a miss pending it rolls back -- every lock
//! and the pool connection released -- fetches every pending request with no
//! transaction open ([`Prefetch::fetch_pending`]), through the same live
//! code a render outside a transaction uses ([`super::scope::Snapshot`]), and
//! runs the transaction again, which now reads the fetched answers. **A
//! transaction never commits with a miss pending.**
//!
//! # Gather: a miss does not end the attempt (the user's ruling, 2026-10-08)
//!
//! A miss records the request and hands the render a neutral PLACEHOLDER
//! answer (an empty string, empty bytes, a zero-size file), so the render
//! carries on: every later read in the same expression, every later loop
//! iteration's settle and every later listener of the same event is
//! discovered in the SAME attempt, and one fetch answers them all. Whatever
//! the attempt computed from a placeholder -- a value, a branch taken, an
//! author's error, a failed run -- is discarded with its rollback: the
//! attempt that commits has no miss, so every value it rendered is the one a
//! live render gives. A placeholder may steer control flow down a branch the
//! real value would not take; that branch is only ever rolled back, and its
//! reads are fetched (and counted against the limits below) like any other.
//!
//! So one fetch round answers everything an attempt can see. A further
//! round is needed only where a read is REACHED through another read's
//! value -- `kv(kv('p'))`, or a task that exists only once an earlier task's
//! `runIf` is known to be true: one more attempt per level of real control
//! or data dependency.
//!
//! # Limits (the user's ruling, 2026-10-08)
//!
//! Per call of an owner, across every attempt and every re-[`bind`]:
//!
//! * at most [`MAX_FETCHES`] entries fetched;
//! * at most [`MAX_ROUNDS`] fetch rounds;
//! * at most [`CACHE_CAP_FACTOR`] × `workflow.storage.max_read_bytes` of
//!   cached values, each distinct entry counted once.
//!
//! A read past either count is answered with the AUTHOR's error naming the
//! limit and the read; an answer that would cross the byte cap is cached as
//! the author's error naming the cap. Either reaches the run that rendered
//! it with that message ([`InTransaction::take_limit_failure`]).
//!
//! [`bind`]: Prefetch::bind
//!
//! # What is not cached
//!
//! Only reads are. `now()`, `uuid()`, `randomInt()` and the rest are
//! evaluated again by each attempt, and only the committed attempt's values
//! persist. `secret()` is read through this cache where a render opts in
//! ([`Prefetch::secret`], package 10a: `runIf`); the cached value lives in
//! memory for the call and nowhere else, and every other render still refuses it. The cache lives for
//! one call of one owner -- one `tick`'s run, one `resume`, one start, one
//! trigger fire, one event -- never longer, so a `LoopUntil` reads its
//! condition's value afresh at every iteration.
//!
//! # Outages
//!
//! A fetch that meets an outage (the store or the database unreachable)
//! caches the live answer AND the outage. The replayed attempt's scope
//! reports it ([`RenderFiles::infrastructure_failure`]) exactly as the live
//! scope did, so every owner treats it exactly as before: `settle` returns
//! `Err`, the transaction rolls back, and a claimed run is re-claimed with no
//! attempt spent (spec §11).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use egret_core::{Error, Result};
use uuid::Uuid;

use super::scope::{lookup_in, resolve_in, Snapshot};
use super::{decode_utf8, IndexedFile, Unreadable};
use crate::runners::files::{
    FileMeta, FileUnavailable, KvAnswer, KvArgs, NsFileArgs, NsFileMeta, RenderFiles,
};
use crate::runners::secrets::{Held, SecretError, SecretSource};

/// How many fetch rounds one call may make (the user's ruling, 2026-10-08).
pub const MAX_ROUNDS: u32 = 64;

/// How many entries one call may fetch, over all its rounds (the user's
/// ruling, 2026-10-08).
pub const MAX_FETCHES: usize = 256;

/// One call's cache holds at most this many times
/// `workflow.storage.max_read_bytes` (the user's ruling, 2026-10-08).
pub const CACHE_CAP_FACTOR: u64 = 4;

/// Test-only: every fetch round this process has run, so a test can tell
/// one round that answered N reads from N rounds that answered one each.
#[cfg(any(test, feature = "test-util"))]
static FETCH_ROUNDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Test-only: how many fetch rounds this process has run (see
/// [`Prefetch::fetch_pending`]).
#[cfg(any(test, feature = "test-util"))]
pub fn fetch_rounds_so_far() -> u64 {
    FETCH_ROUNDS.load(std::sync::atomic::Ordering::SeqCst)
}

/// What a render asked for: a function and its arguments, as the scope
/// that would have answered it live sees them.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Request {
    /// `read()`'s or a `Loop` values file's bytes. `whole` finishes the
    /// over-cap message, so it is part of the answer.
    ExecBody {
        workspace: Uuid,
        uri: String,
        whole: String,
    },
    /// `fileSize`, `fileExists`, `isFileEmpty` or `fileURI` of a namespace file.
    NsMeta(NsKey),
    /// `read()` of a namespace file.
    NsRead(NsKey),
    /// `kv()`.
    Kv {
        workspace: Uuid,
        flow_namespace: Option<String>,
        key: String,
        namespace: Option<String>,
    },
    /// `secret()`: one workspace secret's data map, by name. **Reusable by
    /// every render that runs inside a settle** (`runIf`, inputs, triggers):
    /// see [`Prefetch::secret`].
    Secret { workspace: Uuid, name: String },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct NsKey {
    workspace: Uuid,
    flow_namespace: Option<String>,
    path: String,
    namespace: Option<String>,
    revision: Option<String>,
}

impl Request {
    /// The read as a message names it.
    fn what(&self) -> String {
        match self {
            Request::ExecBody { uri, .. } => uri.clone(),
            Request::NsMeta(k) | Request::NsRead(k) => match &k.namespace {
                Some(ns) => format!("namespace file '{}' in namespace '{ns}'", k.path),
                None => format!("namespace file '{}'", k.path),
            },
            Request::Kv { key, namespace, .. } => match namespace {
                Some(ns) => format!("key '{key}' in namespace '{ns}'"),
                None => format!("key '{key}'"),
            },
            Request::Secret { name, .. } => format!("secret '{name}'"),
        }
    }

    /// The live snapshot this request is fetched on: one per workspace and
    /// running flow.
    fn group(&self) -> (Uuid, Option<String>) {
        match self {
            Request::ExecBody { workspace, .. } | Request::Secret { workspace, .. } => {
                (*workspace, None)
            }
            Request::NsMeta(k) | Request::NsRead(k) => (k.workspace, k.flow_namespace.clone()),
            Request::Kv {
                workspace,
                flow_namespace,
                ..
            } => (*workspace, flow_namespace.clone()),
        }
    }
}

/// What the live function answered, unchanged.
#[derive(Clone)]
enum Answer {
    Bytes(std::result::Result<Vec<u8>, String>),
    NsMeta(std::result::Result<NsFileMeta, FileUnavailable>),
    NsRead(std::result::Result<String, String>),
    Kv(std::result::Result<KvAnswer, String>),
    /// A secret's data map. **Holds a value**: it is cached in memory for one
    /// call, never logged (`Stored`'s and `Answer`'s `Debug` are derived, so
    /// this one is written by hand below) and never persisted.
    Secret(std::result::Result<BTreeMap<String, String>, SecretError>),
}

impl std::fmt::Debug for Answer {
    /// A secret's values never reach a `{:?}`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Answer::Bytes(b) => f.debug_tuple("Bytes").field(b).finish(),
            Answer::NsMeta(m) => f.debug_tuple("NsMeta").field(m).finish(),
            Answer::NsRead(r) => f.debug_tuple("NsRead").field(r).finish(),
            Answer::Kv(k) => f.debug_tuple("Kv").field(k).finish(),
            Answer::Secret(_) => f.write_str("Secret(<masked>)"),
        }
    }
}

impl Answer {
    /// What this answer costs the cache: the bytes of the value it carries.
    fn bytes(&self) -> u64 {
        match self {
            Answer::Bytes(Ok(b)) => b.len() as u64,
            Answer::NsRead(Ok(s)) => s.len() as u64,
            Answer::Kv(Ok(KvAnswer::Value(d))) => kv_bytes(d),
            Answer::NsMeta(Ok(m)) => (m.path.len() + m.uri.len()) as u64,
            Answer::Secret(Ok(d)) => d.iter().map(|(k, v)| (k.len() + v.len()) as u64).sum(),
            _ => 0,
        }
    }

    /// The author's error `message`, in the shape `request`'s function answers.
    fn refusal(request: &Request, message: String) -> Answer {
        match request {
            Request::ExecBody { .. } => Answer::Bytes(Err(message)),
            Request::NsMeta(_) => Answer::NsMeta(Err(FileUnavailable::Refused(message))),
            Request::NsRead(_) => Answer::NsRead(Err(message)),
            Request::Kv { .. } => Answer::Kv(Err(message)),
            Request::Secret { name, .. } => Answer::Secret(Err(SecretError::Unavailable {
                name: name.clone(),
                reason: message,
            })),
        }
    }

    /// What a render gets for a read not fetched yet: a neutral value of the
    /// function's shape, so the render carries on and every later read is
    /// discovered in the same attempt. Never committed: the attempt that
    /// handed it out has a miss pending, and the gate rolls it back.
    fn placeholder(request: &Request) -> Answer {
        match request {
            Request::ExecBody { .. } => Answer::Bytes(Ok(Vec::new())),
            Request::NsMeta(k) => Answer::NsMeta(Ok(NsFileMeta {
                path: k.path.clone(),
                size: 0,
                is_directory: false,
                uri: String::new(),
            })),
            Request::NsRead(_) => Answer::NsRead(Ok(String::new())),
            Request::Kv { .. } => Answer::Kv(Ok(KvAnswer::Value(
                crate::storage::kv::value::KvData::String(String::new()),
            ))),
            Request::Secret { .. } => Answer::Secret(Ok(BTreeMap::new())),
        }
    }
}

/// A rough size of a KV value: its text and one word per node, walked with
/// an explicit stack (a value may nest deep; see `KvData`'s `Drop`).
fn kv_bytes(d: &crate::storage::kv::value::KvData) -> u64 {
    use crate::storage::kv::value::{KvData, KvNumber};
    let mut total = 0u64;
    let mut stack = vec![d];
    while let Some(d) = stack.pop() {
        total += 8;
        match d {
            KvData::String(s) => total += s.len() as u64,
            KvData::Number(KvNumber::Int(t) | KvNumber::Decimal(t)) => total += t.len() as u64,
            KvData::List(items) => stack.extend(items.iter()),
            KvData::Struct(fields) => {
                for (name, v) in fields {
                    total += name.len() as u64;
                    stack.push(v);
                }
            }
            _ => {}
        }
    }
    total
}

/// An answer, the outage the live read met giving it, if any, and whether it
/// is a limit's refusal (the byte cap) rather than the live answer. Shared:
/// a hit hands out the `Arc`, not a copy of the body.
#[derive(Debug)]
struct Stored {
    answer: Answer,
    outage: Option<String>,
    limit: bool,
}

#[derive(Default)]
struct State {
    /// This owner's answers (see [`Prefetch::bind`]).
    answers: BTreeMap<Request, Arc<Stored>>,
    /// Asked for and not answered: the request, and for an execution file
    /// the resolution the attempt made (the attempt's rollback erases any
    /// index row it wrote, so the fetch cannot resolve it again).
    pending: BTreeMap<Request, Option<IndexedFile>>,
    /// What the cap counts, per CALL: the bytes of each distinct entry ever
    /// cached, once, kept across [`Prefetch::bind`].
    counted: BTreeSet<Request>,
    bytes: u64,
    /// Entries fetched so far in this call, across [`Prefetch::bind`].
    fetched: usize,
    /// Fetch rounds so far in this call, across [`Prefetch::bind`].
    rounds: u32,
    /// What the answers are for (`Prefetch::bind`).
    owner: Option<String>,
    /// Package #6 Task A5: objects a `settle` asked to WRITE (a `Loop`
    /// iteration's `fetchType: STORE` file), keyed by `(workspace, object
    /// URI)`, with the bytes the asking attempt computed. See
    /// [`Prefetch::upload`].
    uploads_pending: BTreeMap<(Uuid, String), Vec<u8>>,
    /// The uploads done with no transaction open: `Ok`, or the outage the
    /// store answered.
    /// `Ok` carries the size written (final review m7), which is what the
    /// index row must record when a later attempt computed other bytes.
    uploaded: BTreeMap<(Uuid, String), std::result::Result<u64, String>>,
}

/// What [`Prefetch::upload`] answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Upload {
    /// The object was written, with no transaction open, by an earlier
    /// round of this call: the attempt may index it and commit. Carries the
    /// size of what was WRITTEN -- the first attempt's bytes, not this
    /// attempt's (package #6 fix wave 6, final review m7).
    Done(u64),
    /// Recorded: this attempt will not commit; the owner writes the object
    /// with the transaction rolled back and runs the attempt again.
    Pending,
    /// The store failed the write (an outage): the attempt must answer `Err`
    /// so nothing commits, as an outage on a read does (spec §11).
    Outage(String),
    /// A limit of this call is spent ([`MAX_ROUNDS`], [`MAX_FETCHES`]).
    Final(String),
}

/// One call's read cache. See the module doc. Cheap to clone: every clone is
/// the same cache, which is how a nested settle of another execution, in
/// the same transaction, reads and records through the owner's.
#[derive(Clone, Default)]
pub struct Prefetch(Arc<Mutex<State>>);

impl std::fmt::Debug for Prefetch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state();
        f.debug_struct("Prefetch")
            .field("answers", &s.answers.len())
            .field("pending", &s.pending.len())
            .field("fetched", &s.fetched)
            .field("rounds", &s.rounds)
            .finish()
    }
}

/// What the cache had for a request.
enum Lookup {
    Hit(Arc<Stored>),
    /// Recorded as pending: this attempt will not commit.
    Missed,
    /// A limit is spent: the author's error, naming it and the read.
    Final(String),
}

impl Prefetch {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether a render of the current attempt asked for something this
    /// cache did not hold. **An attempt with a miss pending must not commit.**
    pub fn has_pending(&self) -> bool {
        let s = self.state();
        !s.pending.is_empty() || !s.uploads_pending.is_empty()
    }

    /// **Write `bytes` to the object `object` of `workspace` -- never inside
    /// the transaction** (package #6 Task A5; the rule of the module doc,
    /// applied to a write: no pool connection, row lock or open transaction
    /// is held while the store is talked to).
    ///
    /// The first attempt that asks records the write and is answered
    /// [`Upload::Pending`]: it carries on (the gather rule) and is rolled
    /// back by the owner, which writes the object in
    /// [`fetch_pending`](Self::fetch_pending) and runs the attempt again; that
    /// attempt is answered [`Upload::Done`] and may index the object in its
    /// transaction. The object is keyed by its URI alone, not its bytes: the
    /// file holds what the attempt that asked computed, and a later attempt
    /// of the same call (which may compute other bytes from `now()`, say)
    /// uses it as written. A rolled-back attempt that never commits leaves an
    /// unindexed object, which the orphan sweep removes
    /// (`storage::prune`).
    ///
    /// Counted against [`MAX_FETCHES`] and [`MAX_ROUNDS`] as a read is.
    pub(crate) fn upload(&self, workspace: Uuid, object: &str, bytes: Vec<u8>) -> Upload {
        let mut s = self.state();
        let key = (workspace, object.to_string());
        if let Some(done) = s.uploaded.get(&key) {
            return match done {
                Ok(size) => Upload::Done(*size),
                Err(outage) => Upload::Outage(outage.clone()),
            };
        }
        if s.uploads_pending.contains_key(&key) {
            return Upload::Pending;
        }
        if s.rounds >= MAX_ROUNDS {
            return Upload::Final(format!(
                "{object} could not be written: the transaction needed more than {MAX_ROUNDS} \
                 rounds of reads and writes, and {MAX_ROUNDS} is the limit"
            ));
        }
        if s.fetched + s.pending.len() + s.uploads_pending.len() >= MAX_FETCHES {
            return Upload::Final(format!(
                "{object} could not be written: the transaction read and wrote more than \
                 {MAX_FETCHES} values, and {MAX_FETCHES} is the limit"
            ));
        }
        s.uploads_pending.insert(key, bytes);
        Upload::Pending
    }

    /// **One workspace secret's data map, for a render inside a transaction**
    /// (package 10a Task 2; `runIf` now, inputs and triggers next).
    ///
    /// The same gather cycle as every other read: a hit is the cached answer;
    /// a miss is recorded and answered [`Held::Pending`] -- the render carries
    /// on with `""`, the attempt is rolled back by its owner, [`fetch_pending`]
    /// reads the secret from the installed source with no transaction open,
    /// and the next attempt hits. A limit spent ([`MAX_ROUNDS`],
    /// [`MAX_FETCHES`]) is an error naming the secret.
    ///
    /// **A hit holds a secret's value in memory for this call** and nowhere
    /// else; whoever renders with it masks it (`secrets::render_once_cached`
    /// returns every value it handed out).
    ///
    /// [`fetch_pending`]: Self::fetch_pending
    pub(crate) fn secret(&self, workspace: Uuid, name: &str) -> Held {
        let request = Request::Secret {
            workspace,
            name: name.to_string(),
        };
        match self.lookup(request, None) {
            Lookup::Hit(stored) => match &stored.answer {
                Answer::Secret(answer) => Held::Answer(answer.clone()),
                _ => Held::Answer(Err(SecretError::Unavailable {
                    name: name.to_string(),
                    reason: "egret's prefetch cache answered with the wrong kind of value".into(),
                })),
            },
            Lookup::Missed => Held::Pending,
            Lookup::Final(_) => Held::Answer(Err(SecretError::Unavailable {
                name: name.to_string(),
                reason: format!(
                    "the expressions rendered in this transaction need more than {MAX_ROUNDS} \
                     rounds of reads or {MAX_FETCHES} values, the limits"
                ),
            })),
        }
    }

    /// **Render `text` once with `secret()` answered from this cache** -- the
    /// one call a settle-time render that may use `secret()` makes (package
    /// 10a: `runIf` now, inputs and triggers next). Returns the text and every
    /// value it was handed (the caller masks what it stores with them); an
    /// `Err` is already masked. A miss leaves this attempt pending: its result
    /// is discarded by the owner's rollback ([`Self::secret`]).
    pub(crate) fn render_secret_once(
        &self,
        workspace: Uuid,
        text: &str,
        cx: &crate::runners::RenderContext,
    ) -> std::result::Result<crate::runners::secrets::RenderedText, String> {
        self.render_secret_once_noting_outage(workspace, text, cx).0
    }

    /// [`render_secret_once`](Self::render_secret_once), and whether any
    /// `secret()` it asked for met a store **outage** ([`SecretError::Unavailable`])
    /// rather than a missing secret. A caller that can retry (a Flow trigger's
    /// `when:`, KI-364) tells the two apart: a missing secret is the author's
    /// to fix, an outage is not.
    pub(crate) fn render_secret_once_noting_outage(
        &self,
        workspace: Uuid,
        text: &str,
        cx: &crate::runners::RenderContext,
    ) -> (
        std::result::Result<crate::runners::secrets::RenderedText, String>,
        bool,
    ) {
        let pf = self.clone();
        let outage = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let noted = outage.clone();
        let rendered = crate::runners::secrets::render_once_cached(
            text,
            cx,
            Arc::new(move |name: &str| {
                let held = pf.secret(workspace, name);
                if matches!(&held, Held::Answer(Err(SecretError::Unavailable { .. }))) {
                    noted.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                held
            }),
        );
        (rendered, outage.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// How many fetch rounds this call has made.
    pub fn rounds(&self) -> u32 {
        self.state().rounds
    }

    /// How many entries this call has fetched.
    pub fn fetched(&self) -> usize {
        self.state().fetched
    }

    /// Say what this cache's answers are for -- a trigger, an event -- before
    /// the attempt reads through it. An owner that claims its item afresh on
    /// every attempt (the scheduler, the Flow-trigger processor) may claim a
    /// different one on a retry, when another replica took the first; the
    /// ANSWERS then start over, so they are always one item's, read after
    /// that item was claimed. **The limits do not**: the rounds, the fetches
    /// and the bytes are the call's, whatever it claims, so a call whose
    /// retries keep claiming different items still ends (final review m1).
    pub fn bind(&self, owner: &str) {
        let mut s = self.state();
        if s.owner.as_deref() != Some(owner) {
            s.owner = Some(owner.to_string());
            s.answers.clear();
            s.pending.clear();
            s.uploads_pending.clear();
            s.uploaded.clear();
        }
    }

    fn lookup(&self, request: Request, file: Option<IndexedFile>) -> Lookup {
        let mut s = self.state();
        if let Some(stored) = s.answers.get(&request) {
            return Lookup::Hit(stored.clone());
        }
        if s.pending.contains_key(&request) {
            return Lookup::Missed;
        }
        if s.rounds >= MAX_ROUNDS {
            return Lookup::Final(over_rounds(&request));
        }
        if s.fetched + s.pending.len() >= MAX_FETCHES {
            return Lookup::Final(over_fetches(&request));
        }
        s.pending.insert(request, file);
        Lookup::Missed
    }

    /// Fetch every pending request **with no transaction open**: the caller
    /// has rolled its attempt back. Each is answered by the live code a
    /// render outside a transaction runs -- a [`Snapshot`] per workspace and
    /// running flow, on a thread of its own that may block, as a render's
    /// does -- and its answer cached as it came, an outage with it. Counts
    /// one round. `Err` only for egret's own failure to run the fetch.
    pub async fn fetch_pending(&self) -> Result<()> {
        self.fetch_pending_from(crate::runners::secrets::current())
            .await
    }

    /// [`fetch_pending`](Self::fetch_pending) with the secret source given
    /// (`None`: this process has none, and a pending secret is answered
    /// unavailable).
    pub(crate) async fn fetch_pending_from(
        &self,
        secrets: Option<Arc<dyn SecretSource>>,
    ) -> Result<()> {
        let (pending, uploads) = {
            let mut s = self.state();
            (
                std::mem::take(&mut s.pending),
                std::mem::take(&mut s.uploads_pending),
            )
        };
        if pending.is_empty() && uploads.is_empty() {
            return Ok(());
        }
        // Secrets are read from their source, on the runtime, with no
        // transaction open: no store and no snapshot are needed for them.
        let (secret_reads, pending): (BTreeMap<_, _>, BTreeMap<_, _>) = pending
            .into_iter()
            .partition(|(r, _)| matches!(r, Request::Secret { .. }));
        if !secret_reads.is_empty() {
            let cap = super::current()
                .map(|s| s.caps.max_read_bytes.saturating_mul(CACHE_CAP_FACTOR))
                .unwrap_or(u64::MAX);
            let mut answers = Vec::with_capacity(secret_reads.len());
            for request in secret_reads.into_keys() {
                let Request::Secret { workspace, name } = &request else {
                    continue;
                };
                let answer = match &secrets {
                    Some(source) => source.get(*workspace, name).await,
                    None => Err(SecretError::Unavailable {
                        name: name.clone(),
                        reason: "this process has no secret source".into(),
                    }),
                };
                answers.push((request, Answer::Secret(answer)));
            }
            let mut s = self.state();
            for (request, answer) in answers {
                s.store(request, answer, None, cap);
            }
            if pending.is_empty() && uploads.is_empty() {
                s.rounds += 1;
                #[cfg(any(test, feature = "test-util"))]
                FETCH_ROUNDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Ok(());
            }
        }
        let store = super::current().ok_or_else(|| {
            Error::Internal(anyhow::anyhow!(
                "a render recorded a read, and this process has no internal storage to fetch it from"
            ))
        })?;
        // Package #6 Task A5: the writes, here with no transaction open
        // (see `upload`). An outage is cached and answered to the next
        // attempt, which then fails without committing.
        if !uploads.is_empty() {
            let mut done = Vec::with_capacity(uploads.len());
            for ((workspace, object), bytes) in uploads {
                let size = bytes.len() as u64;
                let answer = store
                    .store
                    .put(&object, bytes)
                    .await
                    .map(|_| size)
                    .map_err(|e| format!("{object} could not be written: {e}"));
                done.push(((workspace, object), answer));
            }
            let mut s = self.state();
            for (key, answer) in done {
                s.fetched += 1;
                s.uploaded.insert(key, answer);
            }
            if pending.is_empty() {
                s.rounds += 1;
                #[cfg(any(test, feature = "test-util"))]
                FETCH_ROUNDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Ok(());
            }
        }
        let cap = store.caps.max_read_bytes.saturating_mul(CACHE_CAP_FACTOR);
        let ns_db = super::nsfiles::db_options();
        // One live snapshot per (workspace, running flow); built here, on the
        // runtime, because it captures the runtime's handle.
        let mut groups: BTreeMap<(Uuid, Option<String>), Group> = BTreeMap::new();
        for (request, file) in pending {
            let group = groups.entry(request.group()).or_default();
            if let (Request::ExecBody { uri, .. }, Some(file)) = (&request, file) {
                group.0.insert(uri.clone(), Ok(file));
            }
            group.1.push(request);
        }
        let work: Vec<(Snapshot, Vec<Request>)> = groups
            .into_iter()
            .map(|((workspace, flow_namespace), (files, requests))| {
                (
                    Snapshot::for_fetch(
                        files,
                        store.clone(),
                        workspace,
                        flow_namespace,
                        ns_db.clone(),
                    ),
                    requests,
                )
            })
            .collect();
        let (sent, answered) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("egret-prefetch".to_string())
            .spawn(move || {
                let _ = sent.send(fetch_on_this_thread(work));
            })
            .map_err(|e| {
                Error::Internal(anyhow::anyhow!("could not start a prefetch thread: {e}"))
            })?;
        let fetched = answered.await.map_err(|_| {
            Error::Internal(anyhow::anyhow!(
                "the prefetch thread ended without answering"
            ))
        })?;
        let mut s = self.state();
        for (request, answer, outage) in fetched {
            s.store(request, answer, outage, cap);
        }
        s.rounds += 1;
        #[cfg(any(test, feature = "test-util"))]
        FETCH_ROUNDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

impl State {
    /// Cache one fetched answer -- or, when it would take what this call has
    /// cached past `cap` bytes, the author's error naming the cap in its
    /// place. Each distinct entry counts against the cap ONCE per call, and
    /// against [`MAX_FETCHES`] each time it is fetched.
    fn store(&mut self, request: Request, answer: Answer, outage: Option<String>, cap: u64) {
        self.fetched += 1;
        let counted = self.counted.contains(&request);
        let size = if counted { 0 } else { answer.bytes() };
        let stored = if self.bytes.saturating_add(size) > cap {
            Stored {
                answer: Answer::refusal(&request, over_cache_cap(&request, cap)),
                outage: None,
                limit: true,
            }
        } else {
            self.bytes += size;
            self.counted.insert(request.clone());
            Stored {
                answer,
                outage,
                limit: false,
            }
        };
        self.answers.insert(request, Arc::new(stored));
    }
}

/// One live snapshot's work: the execution-file resolutions it reads by, and
/// the requests it answers.
type Group = (
    BTreeMap<String, std::result::Result<IndexedFile, Unreadable>>,
    Vec<Request>,
);

/// Run each request on its snapshot, on this (non-runtime) thread, and close
/// each snapshot's namespace connection when its requests are done.
fn fetch_on_this_thread(
    work: Vec<(Snapshot, Vec<Request>)>,
) -> Vec<(Request, Answer, Option<String>)> {
    let mut out = Vec::new();
    for (live, requests) in work {
        for request in requests {
            let answer = match &request {
                Request::ExecBody { uri, whole, .. } => Answer::Bytes(live.read_bytes(uri, whole)),
                Request::NsMeta(k) => Answer::NsMeta(live.namespace_file(&ns_args(k))),
                Request::NsRead(k) => Answer::NsRead(live.read_namespace_file(&ns_args(k))),
                Request::Kv { key, namespace, .. } => Answer::Kv(live.kv(&KvArgs {
                    key,
                    namespace: namespace.as_deref(),
                })),
                // Fetched on the runtime by `fetch_pending_from`.
                Request::Secret { .. } => continue,
            };
            let outage = live.take_outage();
            out.push((request, answer, outage));
        }
        live.end_render();
    }
    out
}

fn ns_args(k: &NsKey) -> NsFileArgs<'_> {
    NsFileArgs {
        path: &k.path,
        namespace: k.namespace.as_deref(),
        revision: k.revision.clone(),
    }
}

/// The author's error when the rounds are spent ([`MAX_ROUNDS`]).
fn over_rounds(request: &Request) -> String {
    format!(
        "{} could not be read: the expressions rendered in this transaction need more than \
         {MAX_ROUNDS} rounds of reads (a read reached only through another read's value -- \
         kv(kv(...)), or a task that exists only once an earlier task's runIf is known -- needs \
         one more round), and {MAX_ROUNDS} is the limit",
        request.what()
    )
}

/// The author's error when the fetches are spent ([`MAX_FETCHES`]).
fn over_fetches(request: &Request) -> String {
    format!(
        "{} could not be read: the expressions rendered in this transaction read more than \
         {MAX_FETCHES} values (kv(), read() and namespace-file functions together), and \
         {MAX_FETCHES} is the limit",
        request.what()
    )
}

/// The author's error when an answer would cross the cache cap.
fn over_cache_cap(request: &Request, cap: u64) -> String {
    format!(
        "{} could not be read: the values the expressions rendered in this transaction read \
         add up to more than {cap} bytes, the limit of {CACHE_CAP_FACTOR} x \
         workflow.storage.max_read_bytes",
        request.what()
    )
}

/// The render scope inside a transaction. See the module doc. **No store and
/// no connect options**: nothing here can download or connect.
pub struct InTransaction {
    files: BTreeMap<String, std::result::Result<IndexedFile, Unreadable>>,
    workspace: Uuid,
    task_prefix: Option<String>,
    flow_namespace: Option<String>,
    max_read_bytes: u64,
    prefetch: Prefetch,
    /// A cached outage this scope handed back (see the module doc).
    outage: Mutex<Option<String>>,
    /// The latest limit's refusal this scope handed back
    /// ([`RenderFiles::take_limit_failure`]).
    limit: Mutex<Option<String>>,
}

impl InTransaction {
    pub(crate) fn new(
        files: BTreeMap<String, std::result::Result<IndexedFile, Unreadable>>,
        workspace: Uuid,
        task_prefix: Option<String>,
        flow_namespace: Option<String>,
        max_read_bytes: u64,
        prefetch: Prefetch,
    ) -> Self {
        Self {
            files,
            workspace,
            task_prefix,
            flow_namespace,
            max_read_bytes,
            prefetch,
            outage: Mutex::new(None),
            limit: Mutex::new(None),
        }
    }

    /// The cached answer to `request`; a placeholder for a miss (recorded as
    /// pending, so the attempt is rolled back); or a limit's refusal, which
    /// is also noted for [`RenderFiles::take_limit_failure`].
    fn answer(&self, request: Request, file: Option<IndexedFile>) -> Answer {
        match self.prefetch.lookup(request.clone(), file) {
            Lookup::Hit(stored) => {
                if let Some(outage) = &stored.outage {
                    let mut held = self.outage.lock().unwrap_or_else(|p| p.into_inner());
                    held.get_or_insert_with(|| outage.clone());
                }
                if stored.limit {
                    if let Some(message) = refusal_message(&stored.answer) {
                        self.note_limit(message);
                    }
                }
                stored.answer.clone()
            }
            Lookup::Missed => Answer::placeholder(&request),
            Lookup::Final(message) => {
                self.note_limit(message.clone());
                Answer::refusal(&request, message)
            }
        }
    }

    fn note_limit(&self, message: String) {
        *self.limit.lock().unwrap_or_else(|p| p.into_inner()) = Some(message);
    }

    fn ns_key(&self, args: &NsFileArgs<'_>) -> NsKey {
        NsKey {
            workspace: self.workspace,
            flow_namespace: self.flow_namespace.clone(),
            path: args.path.to_string(),
            namespace: args.namespace.map(str::to_string),
            revision: args.revision.clone(),
        }
    }
}

/// The message a refusal carries.
fn refusal_message(answer: &Answer) -> Option<String> {
    match answer {
        Answer::Bytes(Err(m)) | Answer::NsRead(Err(m)) | Answer::Kv(Err(m)) => Some(m.clone()),
        Answer::NsMeta(Err(FileUnavailable::Refused(m))) => Some(m.clone()),
        _ => None,
    }
}

/// An answer of the wrong shape for its request: egret's bug, never the author's.
fn mismatched(request: &Request) -> String {
    format!(
        "{}: egret's prefetch cache answered with the wrong kind of value",
        request.what()
    )
}

impl RenderFiles for InTransaction {
    fn lookup(&self, uri: &str) -> std::result::Result<FileMeta, FileUnavailable> {
        lookup_in(&self.files, uri)
    }

    fn read_utf8(&self, uri: &str) -> std::result::Result<String, String> {
        let bytes = self.read_bytes(uri, "read() returns the whole file as a string")?;
        decode_utf8(uri, bytes).map_err(|e| e.to_string())
    }

    fn read_bytes(&self, uri: &str, whole: &str) -> std::result::Result<Vec<u8>, String> {
        let file = resolve_in(&self.files, uri)?.clone();
        let request = Request::ExecBody {
            workspace: self.workspace,
            uri: uri.to_string(),
            whole: whole.to_string(),
        };
        match self.answer(request.clone(), Some(file)) {
            Answer::Bytes(answer) => answer,
            _ => Err(mismatched(&request)),
        }
    }

    fn infrastructure_failure(&self) -> Option<String> {
        self.outage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn take_limit_failure(&self) -> Option<String> {
        self.limit.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn task_prefix(&self) -> Option<&str> {
        self.task_prefix.as_deref()
    }

    fn max_read_bytes(&self) -> Option<u64> {
        Some(self.max_read_bytes)
    }

    fn namespace_file(
        &self,
        args: &NsFileArgs<'_>,
    ) -> std::result::Result<NsFileMeta, FileUnavailable> {
        let request = Request::NsMeta(self.ns_key(args));
        match self.answer(request.clone(), None) {
            Answer::NsMeta(answer) => answer,
            _ => Err(FileUnavailable::Refused(mismatched(&request))),
        }
    }

    fn read_namespace_file(&self, args: &NsFileArgs<'_>) -> std::result::Result<String, String> {
        let request = Request::NsRead(self.ns_key(args));
        match self.answer(request.clone(), None) {
            Answer::NsRead(answer) => answer,
            _ => Err(mismatched(&request)),
        }
    }

    fn flow_namespace(&self) -> Option<&str> {
        self.flow_namespace.as_deref()
    }

    fn kv(&self, args: &KvArgs<'_>) -> std::result::Result<KvAnswer, String> {
        let request = Request::Kv {
            workspace: self.workspace,
            flow_namespace: self.flow_namespace.clone(),
            key: args.key.to_string(),
            namespace: args.namespace.map(str::to_string),
        };
        match self.answer(request.clone(), None) {
            Answer::Kv(answer) => answer,
            _ => Err(mismatched(&request)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runners::{render_str, RenderContext};
    use crate::storage::{Caps, FileStore};

    const WS: Uuid = Uuid::from_u128(0x7e9);

    /// A source holding one secret, counting its reads.
    struct One(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl SecretSource for One {
        async fn get(
            &self,
            workspace: Uuid,
            name: &str,
        ) -> std::result::Result<BTreeMap<String, String>, SecretError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if workspace == WS && name == "k" {
                Ok(BTreeMap::from([("value".to_string(), "v-1".to_string())]))
            } else {
                Err(SecretError::NotFound { name: name.into() })
            }
        }
    }

    /// Package 10a Task 2: the miss -> pending -> fetch -> hit cycle of a
    /// `secret()` read, and its masking contract. A miss renders `""` and
    /// leaves the attempt pending; the fetch (no transaction open) reads the
    /// source ONCE however many times the render asked; the next attempt gets
    /// the value, and returns it for masking; a computed key and a key of
    /// another workspace are refused or not found.
    #[tokio::test]
    async fn a_secret_read_misses_then_hits_after_one_fetch() {
        let pf = Prefetch::new();
        let source = Arc::new(One(Default::default()));
        let cx = RenderContext::new();
        let text = "{{ secret('k') }}-{{ secret('k') }}";

        // Attempt 1: a miss. Placeholder text, nothing handed out, pending.
        let first = pf.render_secret_once(WS, text, &cx).unwrap();
        assert_eq!(first.text, "-");
        assert!(first.values.is_empty());
        assert!(pf.has_pending(), "the attempt must not commit");

        // The owner's fetch: one round, one read of the source.
        pf.fetch_pending_from(Some(source.clone())).await.unwrap();
        assert!(!pf.has_pending());
        assert_eq!(pf.rounds(), 1);
        assert_eq!(source.0.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Attempt 2: a hit. The value renders and is handed out to be masked.
        let second = pf.render_secret_once(WS, text, &cx).unwrap();
        assert_eq!(second.text, "v-1-v-1");
        assert_eq!(second.values, vec!["v-1".to_string()]);
        assert!(!pf.has_pending());

        // A secret that does not exist is the author's error, naming it.
        let missing = pf.render_secret_once(WS, "{{ secret('nope') }}", &cx);
        assert!(pf.has_pending());
        pf.fetch_pending_from(Some(source)).await.unwrap();
        let err = pf
            .render_secret_once(WS, "{{ secret('nope') }}", &cx)
            .unwrap_err();
        assert!(err.contains("'nope' was not found"), "{err}");
        drop(missing);

        // No source installed: unavailable, never a panic.
        let bare = Prefetch::new();
        let _ = bare.render_secret_once(WS, "{{ secret('k') }}", &cx);
        bare.fetch_pending_from(None).await.unwrap();
        let err = bare
            .render_secret_once(WS, "{{ secret('k') }}", &cx)
            .unwrap_err();
        assert!(err.contains("no secret source"), "{err}");
    }

    fn uri_of(name: &str) -> String {
        format!(
            "kestra:///w9c/t9/f/executions/{}/tasks/w/{}/{name}",
            Uuid::from_u128(1),
            Uuid::from_u128(2)
        )
    }

    fn file(uri: &str, size: u64) -> IndexedFile {
        IndexedFile {
            uri: uri.to_string(),
            execution_id: Uuid::from_u128(1),
            task_run_id: Some(Uuid::from_u128(2)),
            size,
        }
    }

    fn in_tx(files: &[(String, u64)], pf: &Prefetch, cap: u64) -> Arc<InTransaction> {
        let files = files
            .iter()
            .map(|(u, n)| (u.clone(), Ok(file(u, *n))))
            .collect();
        Arc::new(InTransaction::new(
            files,
            WS,
            None,
            Some("w9c.t9".into()),
            cap,
            pf.clone(),
        ))
    }

    fn scope(files: &[(String, u64)], pf: &Prefetch, cap: u64) -> crate::runners::files::FileScope {
        crate::runners::files::FileScope(in_tx(files, pf, cap))
    }

    fn render(
        template: &str,
        scope: crate::runners::files::FileScope,
    ) -> std::result::Result<String, String> {
        let cx = RenderContext::new().with_files(scope);
        render_str(template, &cx).map_err(|e| e.to_string())
    }

    fn kv_request(key: &str) -> Request {
        Request::Kv {
            workspace: WS,
            flow_namespace: Some("w9c.t9".into()),
            key: key.into(),
            namespace: None,
        }
    }

    /// The same answers a live snapshot gives, through the cache: what the
    /// fetch stores is what the in-transaction scope hands back.
    fn seeded(pf: &Prefetch, request: Request, answer: Answer) {
        pf.state().answers.insert(
            request,
            Arc::new(Stored {
                answer,
                outage: None,
                limit: false,
            }),
        );
    }

    /// **Package #6 Task A5: a write is recorded, not done, inside the
    /// attempt.** The first ask is `Pending` and makes the attempt
    /// uncommittable; [`Prefetch::fetch_pending`] writes the object (no
    /// transaction open there) and counts one round; the next attempt's ask
    /// is `Done`, whatever bytes it computed (the object is keyed by its URI);
    /// `bind` to another owner starts the writes over.
    #[tokio::test]
    async fn an_upload_is_pending_in_the_attempt_and_written_by_the_fetch() {
        let fs = crate::storage::install_mem_for_tests();
        let object = fs
            .object_uri(
                WS,
                &format!(
                    "kestra:///w9c/t9/f/executions/{}/outputs.ion",
                    Uuid::from_u128(3)
                ),
            )
            .unwrap();
        let pf = Prefetch::new();
        pf.bind("owner-a");
        assert!(!pf.has_pending());
        assert_eq!(pf.upload(WS, &object, b"{v:1}".to_vec()), Upload::Pending);
        assert!(pf.has_pending(), "the attempt must not commit");
        assert_eq!(pf.upload(WS, &object, b"{v:1}".to_vec()), Upload::Pending);
        assert!(
            fs.store.get(&object).await.is_err(),
            "nothing is written inside the attempt"
        );
        let rounds = pf.rounds();
        pf.fetch_pending().await.unwrap();
        assert!(!pf.has_pending());
        assert_eq!(pf.rounds(), rounds + 1);
        assert_eq!(fs.store.get(&object).await.unwrap(), b"{v:1}");
        // Final review m7: the size of what was written (5 bytes), not of
        // this attempt's bytes (6).
        assert_eq!(pf.upload(WS, &object, b"{v:22}".to_vec()), Upload::Done(5));
        assert!(!pf.has_pending());
        pf.bind("owner-b");
        assert_eq!(pf.upload(WS, &object, b"{v:1}".to_vec()), Upload::Pending);
    }

    #[test]
    fn a_miss_records_the_request_and_renders_on_with_a_placeholder() {
        let pf = Prefetch::new();
        let uri = uri_of("a.txt");
        assert_eq!(
            render(
                &format!("[{{{{ read('{uri}') }}}}]"),
                scope(&[(uri.clone(), 3)], &pf, 10),
            ),
            Ok("[]".into()),
            "the placeholder is an empty body"
        );
        assert!(pf.has_pending());
        let pending = pf.state().pending.clone();
        assert_eq!(pending.len(), 1);
        let (request, f) = pending.into_iter().next().unwrap();
        assert!(matches!(request, Request::ExecBody { .. }), "{request:?}");
        assert_eq!(
            f,
            Some(file(&uri, 3)),
            "the resolution rides with the request"
        );
    }

    /// The user's ruling of 2026-10-08 (gather): one attempt discovers every
    /// read its renders reach, so one fetch answers them all.
    #[test]
    fn every_read_of_one_expression_is_recorded_in_one_attempt() {
        let pf = Prefetch::new();
        let uri = uri_of("a.txt");
        let out = render(
            &format!(
                "{{{{ kv('a') ~ kv('b') ~ read('{uri}') ~ fileExists('nsfile:///x.txt') ~ \
                 read('nsfile:///y.txt') ~ kv('a') }}}}"
            ),
            scope(&[(uri.clone(), 3)], &pf, 10),
        );
        assert!(out.is_ok(), "every placeholder is neutral: {out:?}");
        let pending: Vec<String> = pf.state().pending.keys().map(Request::what).collect();
        assert_eq!(
            pending,
            vec![
                uri.clone(),
                "namespace file 'nsfile:///x.txt'".to_string(),
                "namespace file 'nsfile:///y.txt'".to_string(),
                "key 'a'".to_string(),
                "key 'b'".to_string(),
            ],
            "each distinct read once"
        );
    }

    #[test]
    fn metadata_is_answered_in_the_transaction_with_no_miss() {
        let pf = Prefetch::new();
        let uri = uri_of("a.txt");
        assert_eq!(
            render(
                &format!("{{{{ fileSize('{uri}') }}}} {{{{ fileExists('{uri}') }}}}"),
                scope(&[(uri.clone(), 3)], &pf, 10)
            ),
            Ok("3 true".into())
        );
        assert!(!pf.has_pending());
    }

    #[test]
    fn a_hit_hands_back_the_cached_answer_unchanged_error_or_value() {
        let pf = Prefetch::new();
        let uri = uri_of("a.txt");
        seeded(
            &pf,
            Request::ExecBody {
                workspace: WS,
                uri: uri.clone(),
                whole: "read() returns the whole file as a string".into(),
            },
            Answer::Bytes(Ok(b"abc".to_vec())),
        );
        seeded(
            &pf,
            kv_request("gone"),
            Answer::Kv(Ok(KvAnswer::Missing(
                "The key 'gone' does not exist".into(),
            ))),
        );
        let s = scope(&[(uri.clone(), 3)], &pf, 10);
        assert_eq!(
            render(&format!("{{{{ read('{uri}') }}}}"), s.clone()),
            Ok("abc".into())
        );
        let err = render("{{ kv('gone') }}", s).unwrap_err();
        assert!(err.contains("The key 'gone' does not exist"), "{err}");
        assert!(!pf.has_pending());
    }

    #[test]
    fn a_cached_outage_is_reported_by_the_scope_that_hands_it_back() {
        let pf = Prefetch::new();
        pf.state().answers.insert(
            kv_request("k"),
            Arc::new(Stored {
                answer: Answer::Kv(Err("store down".into())),
                outage: Some("store down".into()),
                limit: false,
            }),
        );
        let s = scope(&[], &pf, 10);
        assert!(render("{{ kv('k') }}", s.clone()).is_err());
        assert_eq!(s.0.infrastructure_failure(), Some("store down".into()));
    }

    #[test]
    fn after_max_rounds_a_miss_is_the_authors_error_naming_the_limit_and_the_read() {
        let pf = Prefetch::new();
        pf.state().rounds = MAX_ROUNDS;
        let t = in_tx(&[], &pf, 10);
        let err = render(
            "{{ kv('deep') }}",
            crate::runners::files::FileScope(t.clone()),
        )
        .unwrap_err();
        assert!(
            err.contains("key 'deep'") && err.contains(&format!("more than {MAX_ROUNDS} rounds")),
            "{err}"
        );
        assert!(!pf.has_pending(), "a final miss is answered, not pending");
        let noted = t.take_limit_failure().expect("noted for the run's message");
        assert!(noted.contains("key 'deep'"), "{noted}");
        assert_eq!(t.take_limit_failure(), None, "taken once");
    }

    /// [`MAX_FETCHES`] counts what this call fetched AND what this attempt
    /// has already recorded: the read past it is the author's error.
    #[test]
    fn past_max_fetches_a_miss_is_the_authors_error_naming_the_limit_and_the_read() {
        let pf = Prefetch::new();
        pf.state().fetched = MAX_FETCHES - 1;
        let err = render("{{ kv('last') ~ kv('over') }}", scope(&[], &pf, 10)).unwrap_err();
        assert!(
            err.contains("key 'over'") && err.contains(&format!("more than {MAX_FETCHES} values")),
            "{err}"
        );
        let pending: Vec<String> = pf.state().pending.keys().map(Request::what).collect();
        assert_eq!(pending, vec!["key 'last'".to_string()]);
    }

    /// m1: a re-bind clears the ANSWERS (they are one item's), never the
    /// call's limits.
    #[test]
    fn bind_clears_the_answers_for_another_owner_and_keeps_the_calls_limits() {
        let pf = Prefetch::new();
        pf.bind("a");
        seeded(&pf, kv_request("k"), Answer::Kv(Err("x".into())));
        {
            let mut s = pf.state();
            s.rounds = 3;
            s.fetched = 7;
            s.bytes = 11;
        }
        pf.bind("a");
        assert_eq!(pf.state().answers.len(), 1, "the same owner keeps them");
        pf.bind("b");
        let s = pf.state();
        assert_eq!(s.answers.len(), 0, "another owner's answers start over");
        assert_eq!(
            (s.rounds, s.fetched, s.bytes),
            (3, 7, 11),
            "the limits do not"
        );
    }

    /// m4: an entry counts against the byte cap once per call, however many
    /// times a re-bind makes it fetched again.
    #[test]
    fn the_cap_counts_each_distinct_entry_once_per_call() {
        let pf = Prefetch::new();
        let value = || {
            Answer::Kv(Ok(KvAnswer::Value(
                crate::storage::kv::value::KvData::String("abcd".into()),
            )))
        };
        pf.state().store(kv_request("k"), value(), None, 100);
        pf.bind("other");
        pf.state().store(kv_request("k"), value(), None, 100);
        let s = pf.state();
        assert_eq!(s.bytes, 8 + 4, "counted once");
        assert_eq!(s.fetched, 2, "fetched twice");
    }

    fn mem_store(max_read_bytes: u64) -> Arc<FileStore> {
        Arc::new(FileStore {
            store: Arc::new(egret_storage::MemStore::new()),
            bucket: "egret-test".into(),
            prefix: "workflow/".into(),
            caps: Caps {
                max_read_bytes,
                ..Caps::default()
            },
            retention_days: 30,
        })
    }

    /// The fetch's per-request work, on the live snapshot, as
    /// `fetch_pending` runs it -- and the cap applied as it stores.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_fetch_answers_as_the_live_snapshot_and_the_cap_refuses_by_name() {
        let fs = mem_store(4);
        let (a, b) = (uri_of("a.txt"), uri_of("b.txt"));
        for (u, bytes) in [(&a, b"abcd"), (&b, b"efgh")] {
            fs.store
                .put(&fs.object_uri(WS, u).unwrap(), bytes.to_vec())
                .await
                .unwrap();
        }
        let files: BTreeMap<_, _> = [(a.clone(), Ok(file(&a, 4))), (b.clone(), Ok(file(&b, 4)))]
            .into_iter()
            .collect();
        let live = Snapshot::for_fetch(files, fs, WS, None, None);
        let whole = "read() returns the whole file as a string".to_string();
        let requests = vec![
            Request::ExecBody {
                workspace: WS,
                uri: a.clone(),
                whole: whole.clone(),
            },
            Request::ExecBody {
                workspace: WS,
                uri: b.clone(),
                whole,
            },
        ];
        let out = tokio::task::spawn_blocking(move || {
            // Not a runtime thread: what `may_block` asks of a reader.
            std::thread::spawn(move || fetch_on_this_thread(vec![(live, requests)]))
                .join()
                .unwrap()
        })
        .await
        .unwrap();
        let bytes: Vec<_> = out
            .iter()
            .map(|(_, answer, _)| match answer {
                Answer::Bytes(Ok(b)) => b.clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(bytes, vec![b"abcd".to_vec(), b"efgh".to_vec()]);

        // The cap: 4 x 1 bytes holds the first four-byte value only.
        let pf = Prefetch::new();
        for (request, answer, outage) in out {
            pf.state().store(request, answer, outage, CACHE_CAP_FACTOR);
        }
        let t = in_tx(&[(a.clone(), 4), (b.clone(), 4)], &pf, 1);
        let s = crate::runners::files::FileScope(t.clone());
        assert_eq!(
            render(&format!("{{{{ read('{a}') }}}}"), s.clone()),
            Ok("abcd".into())
        );
        assert_eq!(t.take_limit_failure(), None, "a plain hit is no limit");
        let err = render(&format!("{{{{ read('{b}') }}}}"), s).unwrap_err();
        assert!(
            err.contains(&b) && err.contains("more than 4 bytes") && err.contains("max_read_bytes"),
            "{err}"
        );
        let noted = t.take_limit_failure().expect("the cap is a limit");
        assert!(noted.contains("more than 4 bytes"), "{noted}");
    }

    #[test]
    fn kv_bytes_counts_text_and_nodes() {
        use crate::storage::kv::value::KvData;
        let d = KvData::Struct(vec![("ab".into(), KvData::String("xyz".into()))]);
        assert_eq!(kv_bytes(&d), 8 + 2 + 8 + 3);
    }
}
