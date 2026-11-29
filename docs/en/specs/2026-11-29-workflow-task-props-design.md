# Workflow task properties (package #13) — design

**Status:** brainstormed + scope locked 2026-11-29 (DRAFT in scratchpad; formalize to
`docs/{en,vi}/specs/2026-11-29-workflow-task-props-design.md` on the #13 worktree off
main-after-#12b `1379dd3bc`). Measured against Kestra `96893b589`.
**Roadmap:** 20-package roadmap #13 (task properties).

## 1. Goal

Honour three task-level properties egret parses-but-ignores/warns (`lift_of → Package(13)`):

- **`warningOnRetry`** (on `retry:`) — when a retried task eventually SUCCEEDS, end the run
  **WARNING** instead of SUCCESS (flag that it needed a retry). Kestra `AbstractRetry.java:37`.
- **`logLevel`** (base task key, `Level` enum) — emit/store only the task's log lines at or above
  this level. Kestra `Task.java:77`.
- **`logToFile`** (base task key, bool, default false) — write the task's log lines to a FILE in
  the execution's storage instead of the log store, with one line linking to it. Kestra
  `Task.java:85`.

**Split out (user-approved 2026-11-29):** **`taskCache`** → its own package **#13b** — it is a
caching subsystem (cache store + key + TTL + lookup/skip), far heavier than a key wire. It stays
warned (`Lift::Package(13)`, re-pointed to #13b at reconcile).

Out of scope (stay warned/EE): `version`, `assets` (→ later/EE), `workerSelector`, `policyRefs`
(Enterprise).

## 2. Measurement (Kestra `96893b589` + egret)

- Census buckets today (`property-treatment.json`): `warningOnRetry` ignored 3 (the retry rows);
  `logLevel` ignored 47 / **refused 13**; `logToFile` ignored 47 / **refused 13**; `taskCache`
  ignored 44 / refused 13 (RUNNABLE_ONLY — refused on non-runnable flowables). Task 0 pins WHICH
  13 types refuse logLevel/logToFile and WHY (likely script/plugin or flowable types), and whether
  honouring makes them honoured there or they stay refused.
- **egret already has the log level + filter infra:** `logs::LogLevel` enum (Trace..Error,
  `logs/mod.rs:95`) and a `min_level` `>=` gate (`logs/mod.rs:79-81`). So `logLevel` = wire the
  task's declared level into that per-task `min_level`. The log pipeline is `logs/run_log.rs` +
  `logs/writer.rs` (batched INSERT to the log store).
- **egret has execution storage** (7d logs download, execution_files) for `logToFile`.
- **warningOnRetry** lives beside egret's retry machinery (`executor/retry.rs`); keys.rs:1166-1172
  already warns it ("a retried task that succeeds ends SUCCESS, not WARNING").

## 3. Architecture

Each key is honoured at its existing seam; no new subsystem (that was taskCache, now #13b).

### 3.1 warningOnRetry (executor/retry.rs)
Parse `warningOnRetry` on the retry model. When a run reaches a terminal SUCCESS **after ≥1 prior
(failed) attempt** and the effective retry policy declares `warningOnRetry: true`, map the run's
terminal to WARNING (Task 0 pins Kestra's exact rule: only on retried-then-succeeded; does a
first-try success stay SUCCESS — yes). Reuse the retry-policy resolution (own → ancestor-flowable
→ flow) already in retry.rs.

### 3.2 logLevel (logs pipeline)
Parse `logLevel` on the base task model. Thread the task's declared level into the per-task
`min_level` the log pipeline already applies (`logs::LogLevel` + the `>=` gate): a line below the
level is dropped at emit/store. Default (unset) keeps today's behaviour (emit all). Task 0 pins
where the task's `min_level` is set per run so the wire is one place.

### 3.3 logToFile (logs writer + execution storage)
Parse `logToFile` on the base task model. For a task with `logToFile: true`, write its log lines
to a file in the execution's storage (reusing the execution-files store) instead of the DB log
store, and emit a single log line carrying the file URI. Task 0 pins the exact redirect point in
`logs/writer.rs`/`run_log.rs`, the storage path/URI convention, and how a `logToFile` task's lines
are collected (buffer then flush to the file on run end, or stream).

### 3.4 Reconcile
Lift `warningOnRetry`/`logLevel`/`logToFile` → honoured (handle the refused-13 per Task 0 — if
they are genuine base keys, honour them where the base keys apply; keep refused only where Kestra
or egret genuinely does not accept them). Keep `taskCache` warned, re-pointed to **#13b**. Regen
census; update README. Census moves once, in the reconcile task.

## 4. Decisions

- **D1** #13 = `warningOnRetry` + `logLevel` + `logToFile`; `taskCache` → #13b (caching subsystem).
- **D2** `logLevel` reuses the existing `logs::LogLevel` + `min_level` filter (no new log model).
- **D3** `logToFile` reuses the execution-files storage; a `logToFile` task's lines go to a storage
  file + one URI line, not the DB log store.
- **D4** `warningOnRetry` maps a retried-then-succeeded run's terminal SUCCESS → WARNING; a
  first-try success stays SUCCESS; reuse retry.rs's policy resolution.
- **D5** the refused-13 for `logLevel`/`logToFile` is resolved per Task 0 (honour where base keys
  apply; stay refused only where genuinely N/A).
- **D6** migration: expected migration-free (logLevel/logToFile are render/pipeline behaviour;
  warningOnRetry is a state map; logToFile reuses the storage) — Task 0 confirms (fallback: a
  column only if the log pipeline needs a persisted per-task flag).
- **D7** census moves once (reconcile task); behaviour tasks do not touch keys.rs/measure.rs/
  property-treatment.json.

## 5. Task 0 — load-bearing measurement

1. **warningOnRetry:** Kestra's exact rule (`AbstractRetry.java` + the executor retry path): WARNING
   only on retried-then-succeeded? interaction with `allowFailure`/`allowWarning`; where in
   `executor/retry.rs` the retried-success terminal is decided.
2. **logLevel:** the exact per-run `min_level` seam in `logs/` (where a task's min_level is set);
   how a task's declared `logLevel` reaches it; default behaviour; whether it filters emit or query.
3. **logToFile:** the exact redirect seam in `logs/writer.rs`/`run_log.rs`; the execution-storage
   write path + URI convention (reuse 7d/execution-files); how lines are collected + flushed; the
   single URI log line Kestra emits.
4. **The refused-13:** which 13 types refuse `logLevel`/`logToFile` today and why (grep the refusal
   site in keys.rs/validate.rs); whether honouring makes them honoured there or they stay refused
   (and if so, the accurate wording).
5. **Census + migration + lift map:** baseline (post-#12b: 1262/3/362/120/1747); the three keys'
   `measure.rs` read-set + `keys.rs` lift sites + the warning-assertion tests; `taskCache`'s
   re-point to #13b; the migration verdict (expect free). Record a BASE commit.

## 6. Testing

- warningOnRetry: a task that fails then succeeds on retry ends WARNING with `warningOnRetry:true`,
  SUCCESS without; a first-try success stays SUCCESS.
- logLevel: a task logging at DEBUG+INFO with `logLevel: INFO` stores only INFO+; default stores all.
- logToFile: a `logToFile:true` task's lines land in a storage file (not the log store) + one URI
  line; a normal task is unchanged.
- Census golden regenerated: the three cells ignored→honoured (+ refused-13 per Task 0); taskCache
  stays warned (#13b).
- Scoped runs include the logs/executor/retry/routes/execution_timestamps suites.

## 7. Divergences (to document)

- Any refused-13 type where egret keeps the key refused (with the reason).
- logToFile storage/URI convention vs Kestra's internal-storage path, if they differ.
