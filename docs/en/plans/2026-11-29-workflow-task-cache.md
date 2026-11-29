# Workflow task output caching (`taskCache`) — package #13b Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Honour the base task key `taskCache: { enabled, ttl }` — skip a runnable task and re-emit stored outputs when a valid cache entry exists, and store a task's outputs after it succeeds.

**Architecture:** A new worker-side module `worker/task_cache.rs` holds the cache key (SHA-256 of the rendered task form + iteration value), the JSON payload type, and load/store helpers over the existing execution storage (`storage::current()`). `worker/claim.rs::run_one` calls load before running a leaf task's block (short-circuit on hit) and store after (on a SUCCESS outcome). The census moves once, in the reconcile task.

**Tech Stack:** Rust, `sha2` + `hex` (workspace deps), `serde_json`, `chrono`, `sqlx`/Postgres, axum. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch: `worktree-feat+workflow-task-cache`, off **#13 HEAD `11f78eada`** (not #13's base — #13's reconcile owns `taskCache`'s census cell). The eventual PR targets `worktree-feat+workflow-task-props` while #13 is open; it retargets to the default branch once #13 merges.
- **Migration-free** expected (cache lives in execution storage; no new table/column). Task 0 confirms; a column is a last resort only if a persisted per-task flag is unavoidable.
- **Census moves ONLY in Task 4.** Behaviour tasks (1-3) do not touch `spec/keys.rs`, `spec/schema/measure.rs`, or `spec/schema/property-treatment.json`.
- Payload is egret-native **JSON with an embedded `cached_at`** timestamp (not zipped Ion); TTL compares against `cached_at` (not a store file-mtime).
- Cache key = **SHA-256 (lowercase hex) of the rendered task wire-form + iteration value**; never the unrendered spec alone.
- Store gate: the **worker task outcome is SUCCESS**. (Divergence from Kestra, which caches on the executor-softened final `{SUCCESS, WARNING}`; egret's state softening is executor-side while the cache is worker-side. This still captures `warningOnRetry` retried-then-succeeded — the successful attempt's outcome is SUCCESS — and intentionally does NOT cache an `allowFailure`-softened failure. Document it.)
- Conventional Commits; `Closes #N` only in the PR description, never in a commit message.
- Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets or scratch files.
- Before any push: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` must both be clean (a `cargo check` alone does NOT run clippy — the #11e/#12 lesson).
- Scoped test runs include `--test worker --test routes --test execution_timestamps` (egret-workflow scoped runs otherwise miss routes + timestamps and CI fails).
- Any user-visible feature/config change updates `egret-data/docs` bilingually (Task 4).

---

## File Structure

- `crates/egret-workflow/src/worker/task_cache.rs` *(new)* — the cache subsystem: `Cache` nothing-but-data is in the model; this module owns `CacheKey`/`cache_key`, `CachePayload`, and async `load`/`store`/`invalidate` over `FileStore`. One responsibility: turn (rendered task form, iteration, ttl) + storage into "cached outputs or not" and "persist these outputs".
- `crates/egret-workflow/src/worker/mod.rs` *(modify)* — declare `pub mod task_cache;`.
- `crates/egret-workflow/src/models/task.rs` *(modify)* — add `Cache { enabled: bool, ttl: Option<Duration> }` and `Task.task_cache: Option<Cache>`, read from the `taskCache` wire key in `Task`'s hand-written deserializer (mirror how #13 added `log_level`/`log_to_file`, commits `da0b3f168`/`8e5c6eb7e`).
- `crates/egret-workflow/src/worker/claim.rs` *(modify)* — thread `task_cache` through `Leaf`/`input_for`; call `task_cache::load` before a leaf block runs (short-circuit on hit) and `task_cache::store` after (on SUCCESS).
- `crates/egret-workflow/src/spec/{keys.rs,schema/measure.rs,schema/property-treatment.json,schema/README.md}` *(modify, Task 4 only)* — lift `taskCache` and regenerate the census.
- `crates/egret-workflow/tests/worker.rs` *(modify)* — integration tests for hit/miss/ttl/disabled/state-gate/iteration.
- `egret-data/docs/.../*` *(modify, Task 4)* — bilingual docs for `taskCache`.

---

## Task 0: Load-bearing measurement

**Files:**
- Read: `crates/egret-workflow/src/worker/claim.rs`, `src/storage/mod.rs`, `src/storage/scope.rs`, `src/models/task.rs`, `src/spec/keys.rs`, `src/spec/schema/measure.rs`, `src/spec/schema/property-treatment.json`, `src/logs/run_log.rs` (the `flush_file` storage pattern).
- Write: `.superpowers/sdd/2026-11-29-workflow-task-cache/measurement.md` (findings).

**No production code in this task.** It produces a findings file and a recorded BASE commit. Pin each item below with a `path:line`:

- [ ] **Render-for-hash seam.** Find where in `run_one` a leaf task's block runs and what rendered form of the task is available at that point. egret renders fields lazily; `Leaf.spec` (`claim.rs` ~`:380`) is the **unrendered** `serde_json::Value` of the task's handler surface. Decide the hash basis (spec §3.1) and record it: EITHER (a) render `Leaf.spec` to a `serde_json::Value` once against the run's scope before hashing (mirrors Kestra's `hashTask`), OR (b) hash the unrendered `spec` plus a deterministic snapshot of the resolved inputs/variables the run used. Record which, the exact call that produces the `serde_json::Value`, and why it is deterministic and invalidates on task/input change. **Task 1's `cache_key` takes a finished `&serde_json::Value` either way** — this decision only affects what Task 2 passes in.
- [ ] **Wiring points.** Record the exact `run_one` line for (1) the pre-run lookup/short-circuit (before the block executes) and (2) the post-run store (after the outcome's state is known, before/at the outcome emit at `claim.rs` ~`:2129-2170`). Record how a short-circuit emits a SUCCESS outcome with given outputs and no block run (what `BlockDone`/outcome shape to construct; how `outcome.outputs` is set — see `:3113` persist).
- [ ] **Iteration value.** Confirm the per-iteration value is `value: Option<String>` on the claim (`claim.rs:159`) and reachable at the wiring points. This is the `objectId` analogue.
- [ ] **Storage API.** Confirm the reuse pattern from `logs/run_log.rs::flush_file`: `crate::storage::current() -> Option<Arc<FileStore>>`; `FileStore::object_uri(workspace: Uuid, uri: &str) -> Result<String, String>`; `fs.store.put(&object, Vec<u8>) -> Result<(), StorageError>`; `fs.store.get(&object) -> Result<Vec<u8>, StorageError>` with `Err(egret_storage::StorageError::NotFound(_))` meaning miss; `fs.store.delete(&object)`. Record the workspace-id accessor used at the wiring point. Confirm the internal-URI scheme `uri::parse` accepts for the cache path (what `logToFile` passed).
- [ ] **ttl deserialization.** Record how egret deserializes a bare `Duration` from the wire (the path `timeout`/`pauseDuration` use for their `Property<Duration>`), so `Cache.ttl: Option<Duration>` can reuse it. Kestra's `Cache.ttl` is a plain (non-dynamic) `Duration`.
- [ ] **Census + lift + migration.** Record the post-#13 census baseline (`1379/3/271/94/1747`); `taskCache`'s read-set in `measure.rs` and its `not_honoured` assertion at `measure.rs:924`; the `keys.rs` lift site (currently `Lift::Package`, warned, re-pointed to #13b by a comment); which **44 runnable** types honour base keys vs which **13 non-runnable flowables** stay refused (the same RUNNABLE_ONLY split #13 applied to `logLevel`/`logToFile` — read #13's reconcile commit `11f78eada`). State the migration verdict (expect free).
- [ ] **Record BASE:** `git rev-parse HEAD` → the findings file (expected `11f78eada`).

**Deliverable:** a findings file every later task can act on without re-measuring, and a recorded BASE commit.

---

## Task 1: Cache module — key, payload, storage helpers

**Files:**
- Create: `crates/egret-workflow/src/worker/task_cache.rs`
- Modify: `crates/egret-workflow/src/worker/mod.rs` (add `pub mod task_cache;`)
- Modify: `crates/egret-workflow/src/models/task.rs` (add `Cache` + `Task.task_cache`)

**Interfaces:**
- Consumes: Task 0's storage API facts; `crate::storage::{current, FileStore}`; `egret_storage::StorageError`.
- Produces (later tasks rely on these exact signatures):
  - `models::task::Cache { pub enabled: bool, pub ttl: Option<std::time::Duration> }` (`Debug, Clone, PartialEq`).
  - `models::task::Task.task_cache: Option<Cache>`.
  - `worker::task_cache::cache_key(rendered: &serde_json::Value, iteration: Option<&str>) -> String` — lowercase hex SHA-256; deterministic for equal inputs; iteration folded in.
  - `worker::task_cache::load(fs: &FileStore, workspace: uuid::Uuid, flow_uri_base: &str, key: &str, ttl: Option<std::time::Duration>, now: chrono::DateTime<chrono::Utc>) -> CacheOutcome` where `enum CacheOutcome { Hit(serde_json::Value), Miss, Expired, Error(String) }` (`Hit` carries the outputs object).
  - `worker::task_cache::store(fs: &FileStore, workspace: uuid::Uuid, flow_uri_base: &str, key: &str, outputs: &serde_json::Value, now: chrono::DateTime<chrono::Utc>) -> Result<String, String>` (returns the object URI on success).
  - `worker::task_cache::cache_uri(flow_uri_base: &str, key: &str) -> String` — `{flow_uri_base}/{key}/outputs.json` (the egret-native path; `flow_uri_base` is an internal URI like `cache/{flow}`).
  - `CachePayload { cached_at: chrono::DateTime<chrono::Utc>, outputs: serde_json::Value }` (`Serialize, Deserialize`).

- [ ] **Step 1: Add the `Cache` model + field, failing to compile.** In `models/task.rs`, add:

```rust
/// `Cache.java` — `taskCache: { enabled, ttl }`, a base task key (package #13b).
#[derive(Debug, Clone, PartialEq)]
pub struct Cache {
    /// `@NotNull Boolean enabled`.
    pub enabled: bool,
    /// `Duration ttl` (optional; plain, non-dynamic in Kestra).
    pub ttl: Option<std::time::Duration>,
}
```

and add `pub task_cache: Option<Cache>,` to `struct Task`. Read `taskCache` in `Task`'s hand-written deserializer exactly where #13 reads `logLevel`/`logToFile` (reuse the same bare-`Duration` deserialization Task 0 recorded for `ttl`). Absent key → `None`; `{ "enabled": true }` with no ttl → `Some(Cache { enabled: true, ttl: None })`.

- [ ] **Step 2: Unit test — model deserialization.** In `models/task.rs` tests:

```rust
#[test]
fn task_cache_parses() {
    let t: Task = serde_json::from_value(serde_json::json!({
        "id": "t", "type": "io.kestra.plugin.core.log.Log",
        "taskCache": { "enabled": true, "ttl": "PT1H" }
    })).unwrap();
    assert_eq!(t.task_cache.as_ref().unwrap().enabled, true);
    assert_eq!(t.task_cache.as_ref().unwrap().ttl, Some(std::time::Duration::from_secs(3600)));

    let none: Task = serde_json::from_value(serde_json::json!({
        "id": "t", "type": "io.kestra.plugin.core.log.Log"
    })).unwrap();
    assert!(none.task_cache.is_none());
}
```

(Use the duration wire form Task 0 recorded; `PT1H` is illustrative — match egret's accepted form.)

- [ ] **Step 3: Run it — fails to compile / fails.** `cargo test -p egret-workflow --lib task_cache_parses` → FAIL (field/type absent).

- [ ] **Step 4: Create the module skeleton + key.** New `worker/task_cache.rs`:

```rust
//! Package #13b — honour `taskCache`: skip a task with a valid cache entry and
//! re-emit its stored outputs; store a task's outputs after it succeeds.
//!
//! Divergences from Kestra (all internal; behaviour matches): payload is JSON
//! with an embedded `cached_at` (not zipped Ion); TTL compares `cached_at`
//! (not a store file-mtime); the cache URI is egret-native.
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use crate::storage::FileStore;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct CachePayload {
    pub cached_at: DateTime<Utc>,
    pub outputs: serde_json::Value,
}

pub enum CacheOutcome {
    Hit(serde_json::Value),
    Miss,
    Expired,
    Error(String),
}

/// Lowercase-hex SHA-256 of the rendered task form, with the iteration value
/// folded in so each EACH/LOOP iteration caches separately.
pub fn cache_key(rendered: &serde_json::Value, iteration: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    // Canonical bytes: serde_json::to_vec on a value whose maps are ordered.
    hasher.update(canonical_bytes(rendered));
    hasher.update([0u8]); // domain separator between body and iteration
    hasher.update(iteration.unwrap_or("").as_bytes());
    hex::encode(hasher.finalize())
}

/// `serde_json` does not guarantee key order; re-serialize through a BTreeMap
/// so equal values hash equally regardless of source key order.
fn canonical_bytes(v: &serde_json::Value) -> Vec<u8> {
    fn canon(v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(m) => {
                let ordered: std::collections::BTreeMap<_, _> =
                    m.iter().map(|(k, val)| (k.clone(), canon(val))).collect();
                serde_json::to_value(ordered).unwrap_or(serde_json::Value::Null)
            }
            serde_json::Value::Array(a) => {
                serde_json::Value::Array(a.iter().map(canon).collect())
            }
            other => other.clone(),
        }
    }
    serde_json::to_vec(&canon(v)).unwrap_or_default()
}

pub fn cache_uri(flow_uri_base: &str, key: &str) -> String {
    format!("{flow_uri_base}/{key}/outputs.json")
}
```

- [ ] **Step 5: Unit tests — key determinism + canonicalization.**

```rust
#[test]
fn key_is_deterministic_and_order_independent() {
    let a = serde_json::json!({ "x": 1, "y": 2 });
    let b = serde_json::json!({ "y": 2, "x": 1 });
    assert_eq!(cache_key(&a, None), cache_key(&b, None));
}

#[test]
fn key_separates_iterations_and_bodies() {
    let v = serde_json::json!({ "x": 1 });
    assert_ne!(cache_key(&v, Some("a")), cache_key(&v, Some("b")));
    assert_ne!(cache_key(&v, None), cache_key(&v, Some("")).to_string());
    assert_ne!(cache_key(&serde_json::json!({ "x": 1 }), None),
               cache_key(&serde_json::json!({ "x": 2 }), None));
}
```

- [ ] **Step 6: Implement `load` / `store`.** Append to `worker/task_cache.rs`:

```rust
pub async fn store(
    fs: &FileStore,
    workspace: uuid::Uuid,
    flow_uri_base: &str,
    key: &str,
    outputs: &serde_json::Value,
    now: DateTime<Utc>,
) -> Result<String, String> {
    let uri = cache_uri(flow_uri_base, key);
    let object = fs.object_uri(workspace, &uri)?;
    let payload = CachePayload { cached_at: now, outputs: outputs.clone() };
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    fs.store.put(&object, bytes).await.map_err(|e| e.to_string())?;
    Ok(uri)
}

pub async fn load(
    fs: &FileStore,
    workspace: uuid::Uuid,
    flow_uri_base: &str,
    key: &str,
    ttl: Option<std::time::Duration>,
    now: DateTime<Utc>,
) -> CacheOutcome {
    let uri = cache_uri(flow_uri_base, key);
    let object = match fs.object_uri(workspace, &uri) {
        Ok(o) => o,
        Err(e) => return CacheOutcome::Error(e),
    };
    let bytes = match fs.store.get(&object).await {
        Ok(b) => b,
        Err(egret_storage::StorageError::NotFound(_)) => return CacheOutcome::Miss,
        Err(e) => return CacheOutcome::Error(e.to_string()),
    };
    let payload: CachePayload = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(e) => return CacheOutcome::Error(e.to_string()),
    };
    if let Some(ttl) = ttl {
        match chrono::Duration::from_std(ttl) {
            Ok(d) if now > payload.cached_at + d => {
                // Expired — best-effort delete so the next run re-executes cleanly.
                let _ = fs.store.delete(&object).await;
                return CacheOutcome::Expired;
            }
            Ok(_) => {}
            Err(_) => return CacheOutcome::Error("ttl out of range".into()),
        }
    }
    CacheOutcome::Hit(payload.outputs)
}
```

- [ ] **Step 7: Unit test — payload round-trip + ttl boundary (pure, no storage).** Test `CachePayload` serde round-trips and that the ttl comparison (`now > cached_at + d`) treats an entry exactly at the boundary as still valid and one past it as expired. (Storage I/O is covered by the integration tests in Tasks 2-3; keep Task 1 unit tests pure.)

- [ ] **Step 8: Run tests + clippy.** `cargo test -p egret-workflow --lib task_cache` and `cargo clippy -p egret-workflow --all-targets -- -D warnings` → PASS/clean.

- [ ] **Step 9: Commit.**

```bash
git add crates/egret-workflow/src/worker/task_cache.rs \
        crates/egret-workflow/src/worker/mod.rs \
        crates/egret-workflow/src/models/task.rs
git commit -m "feat(workflow): taskCache — cache key, payload and storage helpers

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 2: Lookup / skip before the block runs

**Files:**
- Modify: `crates/egret-workflow/src/worker/claim.rs` (`Leaf`, `input_for`, `run_one` pre-run)
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: `task_cache::{cache_key, load, CacheOutcome}`; `models::Task.task_cache`; the render-for-hash basis and wiring point from Task 0; `Leaf`/`input_for` threading pattern #13 used for `log_level`/`log_to_file`.
- Produces: a leaf task with a valid cache entry never runs its block; it emits a SUCCESS outcome whose outputs are the cached ones, plus one INFO log line.

- [ ] **Step 1: Thread `task_cache` to the worker.** Add `task_cache: Option<models::Cache>` to the `Leaf` struct and populate it in `input_for` exactly as #13 populated `log_level`/`log_to_file` (same site, `claim.rs` ~`:380`).

- [ ] **Step 2: Write the failing integration test — cache hit skips execution.** In `tests/worker.rs`, model it on Kestra's `TaskCacheTest` (a task whose output would change each run — e.g. a counter/timestamp — asserting it does NOT change on the second run):

```rust
#[sqlx::test(migrations = "./migrations")]
async fn task_cache_hit_reuses_outputs(pool: PgPool) {
    // A flow with one runnable task: taskCache.enabled = true, no ttl.
    // Run once -> outputs O1 stored. Run the identical flow again ->
    // task is skipped and outputs equal O1 (not recomputed).
    let first = run_flow(&pool, CACHE_FLOW).await;
    let second = run_flow(&pool, CACHE_FLOW).await;
    assert_eq!(outputs_of(&second, "t"), outputs_of(&first, "t"));
    assert!(logs_of(&second, "t").iter().any(|l| l.contains("existing cache entry")));
}
```

(Use the worker-test harness helpers already in `tests/worker.rs`; `CACHE_FLOW` is a small YAML constant. Match existing helper names found in that file.)

- [ ] **Step 3: Run it — fails.** `cargo test -p egret-workflow --test worker task_cache_hit_reuses_outputs` → FAIL (task re-executes; no skip log).

- [ ] **Step 4: Implement the pre-run lookup.** At Task 0's pre-run wiring point in `run_one`, when `leaf.task_cache` is `Some(c)` with `c.enabled`:
  - build the rendered basis `serde_json::Value` per Task 0's decision and the iteration value (`claim.value`);
  - `let key = task_cache::cache_key(&rendered, self.value.as_deref());`
  - `let fs = crate::storage::current();` — if `None`, skip caching (run normally);
  - `match task_cache::load(&fs, ws, &flow_base, &key, c.ttl, Utc::now()).await { Hit(outputs) => <emit SUCCESS outcome with these outputs + INFO log "Skipping task execution for '{id}': existing cache entry", return>, Miss | Expired => <run normally>, Error(why) => <log error, run normally> }`.
  - Carry `key` forward so Task 3's store does not recompute it.

- [ ] **Step 5: Run it — passes.** Same command → PASS.

- [ ] **Step 6: Clippy.** `cargo clippy -p egret-workflow --all-targets -- -D warnings` → clean.

- [ ] **Step 7: Commit.**

```bash
git add crates/egret-workflow/src/worker/claim.rs crates/egret-workflow/tests/worker.rs
git commit -m "feat(workflow): taskCache — skip a task with a valid cache entry

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 3: Store after the block runs (on SUCCESS)

**Files:**
- Modify: `crates/egret-workflow/src/worker/claim.rs` (`run_one` post-run)
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: `task_cache::store`; the `key` and `fs` from Task 2's pre-run path; the outcome + its state at Task 0's post-run wiring point; `outcome.outputs`.
- Produces: a task that finishes with a SUCCESS worker outcome and `task_cache.enabled` has its outputs stored at the cache URI; a non-SUCCESS outcome stores nothing.

- [ ] **Step 1: Failing test — miss then store, and FAILED is not cached.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn task_cache_stores_on_success_only(pool: PgPool) {
    // enabled task that SUCCEEDS: after one run the cache object exists and a
    // second run is a hit (covered in Task 2); here assert the store log line.
    let run = run_flow(&pool, CACHE_FLOW).await;
    assert!(logs_of(&run, "t").iter().any(|l| l.contains("Uploading a cache entry")));

    // enabled task that FAILS: nothing cached, and a second run also fails
    // (re-executes), proving no outputs were stored for a failure.
    let f1 = run_flow(&pool, CACHE_FLOW_FAILS).await;
    let f2 = run_flow(&pool, CACHE_FLOW_FAILS).await;
    assert!(state_of(&f1, "t").is_failed() && state_of(&f2, "t").is_failed());
    assert!(!logs_of(&f1, "t").iter().any(|l| l.contains("Uploading a cache entry")));
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --test worker task_cache_stores_on_success_only` → FAIL.

- [ ] **Step 3: Implement the post-run store.** At Task 0's post-run wiring point (after the outcome's state is known, before/at the outcome emit), when the pre-run path set `Some(key)` and the worker outcome state is SUCCESS:
  - `if let Some(fs) = crate::storage::current() { match task_cache::store(&fs, ws, &flow_base, &key, &outputs, Utc::now()).await { Ok(uri) => <INFO log "Uploading a cache entry for '{id}'">, Err(why) => <ERROR log, swallow> } }`.
  - Gate strictly on SUCCESS (Global Constraints divergence note). Do not store on FAILED/other states.

- [ ] **Step 4: Run it — passes.** Same command → PASS.

- [ ] **Step 5: Add the TTL + disabled tests.**

```rust
#[sqlx::test(migrations = "./migrations")]
async fn task_cache_ttl_expiry_reexecutes(pool: PgPool) {
    // ttl: PT1S (or the harness's smallest), run, wait past ttl, run again ->
    // outputs differ (re-executed). Use the test clock/helper if available,
    // else a real short sleep bounded by the harness.
}

#[sqlx::test(migrations = "./migrations")]
async fn task_cache_disabled_never_caches(pool: PgPool) {
    // taskCache.enabled = false (and absent): two runs both recompute; no
    // "Uploading a cache entry" / "existing cache entry" log lines.
}
```

- [ ] **Step 6: Run the scoped suite + clippy.**

```bash
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo clippy -p egret-workflow --all-targets -- -D warnings
```

Expected: PASS / clean.

- [ ] **Step 7: Commit.**

```bash
git add crates/egret-workflow/src/worker/claim.rs crates/egret-workflow/tests/worker.rs
git commit -m "feat(workflow): taskCache — store a task's outputs on success

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 4: Reconcile — lift `taskCache`, regenerate census, docs

**Files:**
- Modify: `crates/egret-workflow/src/spec/keys.rs` (the `taskCache` lift site)
- Modify: `crates/egret-workflow/src/spec/schema/measure.rs` (`:924` `not_honoured` note)
- Modify: `crates/egret-workflow/src/spec/schema/property-treatment.json` (regenerated golden)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` (recounted)
- Modify: `egret-data/docs/.../*` (bilingual docs)

**Interfaces:**
- Consumes: Task 0's census baseline (`1379/3/271/94/1747`), the runnable-44 / refused-13 split, and how #13 lifted `logLevel`/`logToFile` (commit `11f78eada` — the exact keys.rs/measure.rs edits and the un-refuse on 4 script + 9 JDBC plugin tasks).
- Produces: `taskCache` treated `honoured` on the runnable set, kept `refused` on non-runnable flowables; census and README consistent with the regenerated golden.

- [ ] **Step 1: Lift the key.** In `keys.rs`, change `taskCache`'s treatment from warned (`Lift::Package`) to honoured on the runnable set, mirroring #13's `logLevel`/`logToFile` arm; remove the `#13b`-pointer comment. In `measure.rs`, change the `taskCache` `not_honoured` assertion at `:924` to the honoured treatment (update the test's expected `property_treatment()[row].get("taskCache")`).

- [ ] **Step 2: Un-refuse on the runnable plugin/script tasks.** Apply the same un-refuse #13 applied: `taskCache` becomes honoured (not refused) on the 4 script tasks + 9 JDBC plugin tasks; it stays `refused` on the 13 non-runnable flowables. Match the exact set from #13's reconcile.

- [ ] **Step 3: Regenerate the census golden.**

```bash
EGRET_WRITE_PROPERTY_TREATMENT=1 cargo test -p egret-workflow --lib property_treatment
```

Then inspect the diff: `taskCache` cells flip `ignored`→`honoured` on the runnable set; the non-runnable flowable rows keep `refused`. Record the new totals.

- [ ] **Step 4: Recount the README.** Update `spec/schema/README.md`'s Result line and the per-row honoured counts from the regenerated JSON (recount from the file, do not hand-adjust — the #13 lesson: ~10 stale rows had drifted). Verify arithmetic: honoured rises by (44 runnable + the un-refused script/JDBC rows), ignored/refused fall correspondingly; total unchanged at 1747.

- [ ] **Step 5: Run the golden + measurement tests.**

```bash
cargo test -p egret-workflow --lib property_treatment measure
```

Expected: PASS (golden matches regenerated file; `measure.rs:924` assertion updated).

- [ ] **Step 6: Bilingual docs.** In `egret-data/docs` (Platform › Workflows), document `taskCache: { enabled, ttl }` — behaviour (skip-on-hit, store-on-success, TTL re-execution, per-iteration keying) and the three divergences (JSON payload, `cached_at` TTL, egret-native URI, and the SUCCESS-only store gate). Update both EN and VI per the docs-bilingual convention.

- [ ] **Step 7: Full gates + clippy.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo test -p egret-workflow --lib property_treatment measure
```

Expected: all clean/PASS.

- [ ] **Step 8: Commit.**

```bash
git add crates/egret-workflow/src/spec/keys.rs \
        crates/egret-workflow/src/spec/schema/measure.rs \
        crates/egret-workflow/src/spec/schema/property-treatment.json \
        crates/egret-workflow/src/spec/schema/README.md
git commit -m "feat(workflow): taskCache — lift to honoured + reconcile census (package #13b)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
# docs commit (separate, egret-data/docs path):
git add egret-data/docs
git commit -m "docs(workflow): document taskCache output caching (package #13b)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 key → Task 1 (`cache_key`) + Task 0 (render basis) + Task 2 (produce the rendered Value). §3.2 storage → Task 1 (`cache_uri`/`store`/`load`). §3.3 lookup → Task 2. §3.4 store → Task 3. §3.5 reconcile → Task 4. §4 decisions D1-D7 → Global Constraints + the respective tasks (D4 refined to a worker-SUCCESS gate, with the divergence documented in Global Constraints and Task 4 Step 6). §6 testing → Tasks 2-3 integration tests + Task 1 unit tests + Task 4 golden. §7 divergences → Task 4 docs.

**Placeholder scan:** no "TBD/handle errors/write tests for the above". The one genuine unknown (render-for-hash basis) is Task 0's explicit deliverable; Task 1's `cache_key` signature is stable regardless, so no later task depends on the unresolved choice.

**Type consistency:** `Cache { enabled: bool, ttl: Option<Duration> }`, `Task.task_cache`, `cache_key(&Value, Option<&str>) -> String`, `load(...) -> CacheOutcome`, `store(...) -> Result<String,String>`, `cache_uri(&str,&str) -> String`, `CachePayload { cached_at, outputs }` are used identically across Tasks 1-3. Storage calls (`current`, `object_uri`, `store.put/get/delete`, `StorageError::NotFound`) match the signatures recorded from `logs/run_log.rs::flush_file`.
