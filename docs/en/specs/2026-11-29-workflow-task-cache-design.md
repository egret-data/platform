# Workflow task output caching (`taskCache`) — package #13b design

**Status:** approved 2026-11-29. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#13b** (split out of #13 as a
caching subsystem).
**Base:** branches off **#13's HEAD** (`11f78eada`), not #13's base — #13's reconcile
owns `taskCache`'s census cell (keeps it warned) and #13 is not yet merged, so branching
off #13 avoids a census conflict. Base branch for the eventual PR/merge is
`worktree-feat+workflow-task-props` while #13 is open; it retargets to the default branch
once #13 merges.

## 1. Goal

Honour the base task key `taskCache: { enabled, ttl }`, which egret currently parses and
warns (`Lift::Package`, re-pointed to #13b). When a runnable task declares
`taskCache.enabled: true`, egret:

- **skips execution** when a valid (unexpired) cache entry exists, re-emitting the stored
  outputs with a SUCCESS state; and
- **stores** the task's outputs after it finishes SUCCESS or WARNING, so a later identical
  run hits the cache.

The cache key is the hash of the task **after render**, so the cache invalidates
automatically when the task definition or its rendered inputs change. This matches
Kestra's semantics.

## 2. Measurement (Kestra `96893b589`)

### 2.1 Schema — `Cache.java`

```java
public class Cache {
    @NotNull private Boolean enabled;   // required
    private Duration ttl;               // optional
}
```

`Task.taskCache` is a base task key: `@PluginProperty(hidden = true, group = "advanced")`.
It therefore applies to every runnable task type (RUNNABLE_ONLY — see §6).

### 2.2 Worker path — `WorkerTaskProcessor.java:225-360`

**Before running** (`:225`), when `taskCache != null && taskCache.enabled`:

1. `hash = hashTask(runContext, task)` — `hashTask` (`:491`) renders the task's Jackson map
   (injecting a fake `{"workingDir": "workingDir"}` so a working-dir reference does not
   enter the hash), serializes to JSON, and takes the SHA-256 hex. On any exception it logs
   an error and returns empty (→ task runs uncached).
2. `cacheFile = runContext.storage().getCacheFile(hash, taskRun.getValue(), ttl)`.
   - `getCacheFile` (`InternalStorage.java:201`): if `ttl != null`, it reads the stored
     file's `lastModifiedTime`; if `now > lastModified + ttl` it **deletes** the file and
     returns empty (miss). Otherwise returns the file if it exists.
3. On a present cache file: log INFO `Skipping task execution for task '{id}' as there is an
   existing cache entry for it`, unzip → `outputs.ion` → deserialize to an outputs map →
   build one synthetic `TaskRunAttempt` with state SUCCESS → emit a `WorkerTaskResult` with
   state SUCCESS and the cached outputs, and **return** (task never runs).
4. Any `IOException | RuntimeException` → log error, fall through and run the task.

**After running** (`:337`), when `taskCache.enabled && hash.isPresent() && state ∈ {SUCCESS,
WARNING}`: log INFO `Uploading a cache entry for task '{id}'`, zip the outputs as
`outputs.ion` (Ion binary) → `runContext.storage().putCacheFile(archive, hash,
taskRun.getValue())`. Any exception → log error, do not fail the task. The state tested here
is the **final** state, i.e. after `warningOnRetry`, `assetFailureBehavior`, `allowFailure`
and `allowWarning` mapping (all computed at `:282-330`, above this block).

### 2.3 Storage convention — `StorageContext.java:54-57, 204`

```text
/{namespace}/{flow-id}/{cache-id}/cache/cache.zip               (objectId == null)
/{namespace}/{flow-id}/{cache-id}/cache/{hashed-object-id}/cache.zip   (objectId != null)
```

`cache-id` = the task hash. `objectId` = `taskRun.getValue()` — null for a normal task, the
iteration value for a task inside a ForEach/EACH flowable (so each iteration caches
separately); the object id is itself hashed into the path.

### 2.4 Semantics confirmed by `TaskCacheTest.java`

- Second identical run returns the **same** outputs without re-executing (`counter` stays 1).
- After the TTL elapses, the next run **re-executes** (`counter` becomes 2).

### 2.5 egret current treatment

- `taskCache` warned: ignored on 44 runnable core tasks, refused on 13 non-runnable
  flowables (RUNNABLE_ONLY). `plugins/mod.rs:232` lists it; `measure.rs:924` carries a
  `not_honoured` note asserting the ignored treatment.
- egret seams that exist today: worker run seam `worker/claim.rs::run_one` (`:1596`);
  task outcome `BlockDone::Finished { outputs, files }` with `outcome.outputs` persisted
  (`:3113`); execution storage store `storage::current().store.{put,get}` (used by #13's
  `logToFile`); the EACH/LOOP iteration value. **Task 0 pins** the exact point where a
  task's rendered form is available for hashing and the exact `run_one` wiring points.

## 3. Architecture

A new module `worker/task_cache.rs`, wired into `worker/claim.rs::run_one`. No new
subsystem beyond this module; cache entries live in the existing execution storage.

### 3.1 Cache key (`cache_key`)

`SHA-256` hex of the task **after render**, serialized to canonical JSON (serde_json with
sorted keys), with runtime-noise fields excluded the way Kestra excludes `workingDir`. The
EACH/LOOP **iteration value** is folded into the key (hashed into the URI path) so each
iteration caches separately. Hash failure logs and yields no key → the task runs uncached
(never fails the task).

**As built (Task 2):** the hashed value is `{id, type, rendered spec minus taskCache}` plus
the iteration value. The `taskCache` block itself is left out, so changing `ttl` or
`enabled` does not discard an existing entry (Kestra's hash would change; documented as a
divergence).

**Task 0 pins** how egret produces the rendered task form for hashing. egret renders fields
lazily rather than rendering a whole-task map upfront; if no whole-task rendered form is
available at the seam, Task 0 chooses between (a) rendering the task spec to a JSON value
once for the hash (mirroring Kestra's `hashTask`), or (b) hashing the already-resolved
inputs the run used. Either must be deterministic and invalidate on task/input change.

### 3.2 Storage

Reuse `storage::current().store`. URI (egret-native, not Kestra's path):

```text
cache/{namespace}/{flow}/{key}/outputs.json                 (no iteration value)
cache/{namespace}/{flow}/{key}/{iteration-hash}/outputs.json (iteration value present)
```

Payload is JSON, not zipped Ion:

```json
{ "cached_at": "<rfc3339>", "outputs": { "<task outputs>": "..." } }
```

### 3.3 Lookup (before run)

When `enabled`: compute the key, `store.get(uri)`. On a hit, parse the payload and check the
TTL: if `ttl` is `None`, or `now <= cached_at + ttl`, it is a **hit** — set the run's
outputs from the payload, emit a synthetic attempt with state SUCCESS, log INFO `Skipping
task execution for '{id}': existing cache entry`, and short-circuit the run. If the TTL has
elapsed, treat it as a miss (optionally delete the entry) and run normally. A `get` miss or
any parse error logs and runs normally — never fails the task.

### 3.4 Store (after run)

When `enabled && key present && the worker task outcome is SUCCESS` — evaluated at the
post-run wiring point in `run_one`, before the outcome is emitted — serialize
`{ cached_at: now, outputs }` and `store.put(uri)`, logging INFO `Uploading a cache entry
for '{id}'`. Any store error logs and is swallowed (the task's own result stands).
FAILED / other states are never cached.

**Architectural note (refines the naive Kestra mapping):** Kestra computes
`warningOnRetry`/`allowFailure`/`allowWarning` in the same worker method as the cache, so it
caches on the softened final `{SUCCESS, WARNING}`. In egret the cache is worker-side
(`claim.rs::run_one`) while that state softening is **executor-side**
(`executor/allow_failure.rs`, #13). So egret gates the store on the **worker outcome being
SUCCESS**. This still captures `warningOnRetry` retried-then-succeeded (the successful
attempt's worker outcome is SUCCESS — retries are separate claims in egret), and it
intentionally does **not** cache an `allowFailure`-softened failure (whose worker outcome is
FAILED) — arguably more correct, and a documented divergence.

### 3.5 Reconcile

Lift `taskCache` ignored → honoured on the 44 runnable core tasks, and un-refuse it on the
4 script tasks + 9 JDBC plugin tasks (the same RUNNABLE_ONLY shape #13 applied to
`logLevel`/`logToFile`: honoured wherever a runnable task accepts base keys, **kept refused**
on non-runnable flowables where it genuinely does not apply). Update `measure.rs:924`'s
`not_honoured` note to the honoured treatment. Regenerate the `property-treatment.json`
golden and recount `spec/schema/README.md`. The census moves **once**, in this task; the
behaviour tasks (1-3) do not touch `keys.rs` / `measure.rs` / `property-treatment.json`.

## 4. Decisions

- **D1** #13b = full-parity `taskCache` subsystem: hash → lookup/skip-on-hit → store on
  {SUCCESS, WARNING} → TTL expiry.
- **D2** Cache payload is egret-native JSON with an embedded `cached_at` timestamp; TTL is
  checked against `cached_at`, not a store `lastModified` attribute (store-agnostic).
- **D3** Cache key is the SHA-256 of the **rendered** task wire form plus the iteration
  value; hashing the unrendered spec is rejected (it would return stale outputs when only
  the inputs changed).
- **D4** The store decision tests the **worker task outcome being SUCCESS** (§3.4). This
  differs from Kestra's "final softened `{SUCCESS, WARNING}`" because egret softens state
  executor-side while the cache is worker-side; it still caches `warningOnRetry`
  retried-then-succeeded and intentionally skips `allowFailure`-softened failures. Documented
  divergence.
- **D5** Cache URI is egret-native (`cache/{namespace}/{flow}/{key}[/{iter}]/outputs.json`; Task 2 corrected the
  flow base from `cache/{flow}`, because a flow id is unique only within its
  namespace), not a
  byte-mirror of Kestra's `/{ns}/{flow}/{cache-id}/cache/.../cache.zip`.
- **D6** Migration-free expected (cache lives in execution storage; no new table or column).
  Task 0 confirms; fallback is a column only if a persisted per-task flag is unavoidable.
- **D7** Census moves once (reconcile task). `taskCache` leaves #13's "warned" treatment for
  "honoured".

## 5. Task 0 — load-bearing measurement

1. **Render-for-hash seam:** where in `run_one` the task's rendered form is available; choose
   the deterministic hash basis (rendered task JSON vs resolved inputs) per §3.1; confirm the
   iteration value is reachable there.
2. **Wiring points:** the exact `run_one` line for the pre-run lookup/short-circuit and the
   post-run store (after #13's state mapping, before emit); how a synthetic SUCCESS attempt +
   outputs are emitted without running the block.
3. **Storage API:** the `store.put`/`store.get` signatures and object-URI helper reused from
   #13's `logToFile`; error types; how a miss is distinguished from an error.
4. **Census + lift + migration:** the baseline census (post-#13: 1379/3/271/94/1747);
   `taskCache`'s `measure.rs` read-set and `keys.rs` lift site; the `not_honoured`
   assertion test; the runnable-vs-flowable split (which 44 honour, which 13 stay refused);
   the migration verdict (expect free). Record a BASE commit.

## 6. Testing

- **Hit:** a task run with a valid cache entry is skipped and re-emits the stored outputs
  (not re-executed); the skip log line is emitted.
- **Miss → store:** first run executes and stores; the entry is readable.
- **TTL expiry:** an entry older than `ttl` is a miss and the task re-executes.
- **Disabled/absent:** `enabled: false` or no `taskCache` → never cached (store untouched).
- **State gate:** a FAILED task is not cached; a WARNING (via `allowWarning`/`warningOnRetry`)
  and a SUCCESS are cached.
- **Iteration keying:** two EACH iterations with different values cache separately.
- **Census golden** regenerated: `taskCache` ignored → honoured on the runnable set, kept
  refused on non-runnable flowables; counts in README recounted.
- Scoped runs include the `worker`, `routes`, and `execution_timestamps` suites.

## 7. Divergences (to document in egret-data/docs)

- Payload is JSON, not zipped Ion.
- TTL is tracked by an embedded `cached_at` timestamp, not the stored file's modification
  time.
- The cache URI is egret-native, not Kestra's `/{ns}/{flow}/{cache-id}/cache/...` path.
- The store gate is the worker SUCCESS outcome, not the executor-softened final state (§3.4):
  egret does not cache an `allowFailure`-softened failure, whereas Kestra does.
- The key hashes the task without its `taskCache` block, so changing `ttl`/`enabled` keeps
  an existing entry (Kestra's hash would change). Census: `taskCache` follows `timeout`, so
  it reads `honoured` on every task row (57), with Kestra's
  `runnable_property_on_non_runnable` warning on non-runnable tasks.

The first three are internal to egret's cache; the observable behaviour (skip-on-hit,
store-on-success, TTL re-execution, per-iteration keying) matches Kestra. The fourth is a
deliberate behavioural divergence on the `allowFailure` edge, documented for users.
