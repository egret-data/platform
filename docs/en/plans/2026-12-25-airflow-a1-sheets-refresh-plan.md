# Airflow A1: Sheets scheduled refresh in egret-automation — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (recommended)
> or superpowers:executing-plans, task by task. Steps use checkbox (`- [ ]`) syntax.

**Status:** plan only. Work starts when Sheets is finished. Task 0 is a gate.

**Goal:** scheduled workbook refreshes run from a small scheduler in `egret-automation`, with no part of
the workflow engine involved, and stop when the workbook's owner loses access.

**Architecture:** `egret-automation` gets its own table and loop and implements `SheetRefreshFlowPort`.
It calls `SheetRefreshPort`, which `egret-sheets` implements as today. `egret-bin` connects the two, so
neither crate depends on the other. A repair loop in `egret-sheets` keeps the table equal to the refresh
policies, which stay the only source of truth.

**Tech stack:** Rust, sqlx, Postgres 16, tokio, croner 3.0.1, chrono-tz.

**Spec:** `docs/en/specs/2026-12-25-airflow-cosmos-programme-design.md`, sections 6.2, 6.6, 13.
Sheets S4: `docs/en/specs/2026-12-23-r5-sheets-s4-design.md`, sections 4.2 to 4.6.

**Marks:** [C] read in code at commit `98bb99139` (PR #1331). That commit is not on `main`. [A] assumed.
Nothing in this plan was compiled or run.

## Global Constraints

- Every query of a refresh runs as the workbook's owner. There is no service identity and no fallback.
- A failure to look something up never pauses a schedule. Only a definite "no" does.
- `automation.schedules` and its claim code are not changed: alerts must behave exactly as before.
- Migrations that are already merged are never edited.
- Time comes from the database (`now()`) for claims and leases, so replicas with different clocks agree.
- The HTTP API does not change. `openapi.json` must have no diff.
- Rust runs through `~/.local/bin/egret-build rust`. Commit messages follow Conventional Commits.

## Review Focus

1. **Two replicas refresh the same workbook**, or a replica that lost its lease overwrites a newer claim.
   Task 3: `a_lost_lease_cancels_the_run_and_writes_nothing`.
2. **Owner's access is lost but queries still run**, or the reverse: a database hiccup pauses everybody's
   schedules. Task 4: `demoted_owner_pauses_and_runs_no_query`, `a_pdp_error_does_not_pause`.
3. **`put_refresh` deadlocks against the scheduler.** It holds the policy row lock while the port writes
   through another connection. Task 2: `sync_works_while_the_policy_row_is_locked`.
4. **A daylight-saving change makes a row due forever**, so it fires on every tick.
   Task 1: `next_is_always_after`.
5. **The upgrade fires twice or never**, because an old flow survives or a schedule was not copied.
   Tasks 5 and 7: `upgrade_leaves_one_row_per_schedule_and_no_flow`.

---

## What the code does today [C, at 98bb99139]

| Topic | Behaviour | Where |
|---|---|---|
| Schedule | A hidden flow `egret.sheets/refresh-<workbook>` with a `Schedule` trigger | `egret-workflow/src/managed.rs:677` |
| Needs | Workflow worker **and** scheduler enabled. Both are off by default in the Helm values, so a schedule can be saved and never run | `deploy/helm/egret/values.yaml:150` |
| Missed runs | Not recovered (`recoverMissedSchedules: NONE`) | `managed.rs`, `sheets_source` |
| Retry | Once after 5 minutes, only if every failed tab is `engine_timeout`. It **sleeps in the task**, so a restart loses it, and reuses the identity built before the sleep | `refresh/schedule.rs` |
| Overlap | A second run is skipped. In one process this is safe. Between processes the lock is only probed and released **before** validation, so two processes can validate the same workbook | `refresh/point.rs:346` |
| Daylight saving | Daily run in the spring gap: 0 runs. In the repeated autumn hour: 2 runs | `tests/s4_schedule.rs:441` |
| Owner gone | Removed or deactivated owner: no query, schedule paused, code `owner_inactive` | `refresh/schedule.rs` |
| **Owner lost access** | **Not checked.** See below | `refresh/schedule.rs`, `run_scheduled` |

### The open finding

`run_scheduled` builds the owner's identity with `context::for_user`. That checks that the user is active
and has a role in the workspace. It does **not** ask whether the owner may still use the workbook, while
the HTTP route for the same action requires `sheet:write` on it. Three consequences:

1. An owner demoted to viewer, or denied on the workbook or its folder, keeps moving the shared refresh
   point on schedule, although they may not do it by hand.
2. `for_user` does not check the `sheets` feature either, so refreshes continue in a workspace where
   Sheets is switched off.
3. An owner who lost only the *source* fails with `source_forbidden` and gets an email on every tick.

The queries themselves still run as the owner, so no extra rows are disclosed.

The pause message is also wrong today: it tells another editor to "take over the workbook and set the
schedule again". No route changes a workbook's owner, and `PUT …/refresh` refuses everyone else with 403
`not_owner`. The other editor has no way to follow the message.

---

## Decisions

| # | Topic | Decision | Why |
|---|---|---|---|
| D1 | Table | New `automation.sheet_refreshes`, one row per workbook | `automation.schedules` has alert columns and rules (grace, recipients) that do not apply. `sheets.refresh_policies` is locked by `put_refresh` while the port runs, so writing there from another connection would deadlock |
| D2 | Claim | `FOR UPDATE SKIP LOCKED`, plus a lease of 120 s renewed every 30 s and a random claim token | A run has no upper time limit, so a fixed timeout like the one for alerts could start a second run beside a slow one |
| D3 | Concurrency | Own loop, 4 runs per replica; it never waits for a batch | A slow workbook must not delay alerts or other workbooks |
| D4 | Overlap | A workbook with a live claim is not claimed. Times that pass meanwhile are dropped | Same result as today's "skipped" |
| D5 | Retry | Stored as `retry_at`, not a sleep. Same rule: once, after 5 minutes, only timeouts. Also once after an internal error | Survives a restart, holds no slot during an engine outage, and checks identity and access again |
| D6 | Missed runs | Start up to **30 minutes** late, once; later than that, skip to the next time | Recovers from a deployment or restart, which today silently loses a daily run. Does not start a morning refresh in the middle of the working day |
| D7 | Crash | The lease expires and another replica runs it again, **once**. If that also dies, skip to the next time | A refresh can safely be repeated: it stores a newer point. The limit stops a workbook that kills the process from doing so in a loop |
| D8 | Daylight saving | **Change:** daily and weekly run exactly once per local day; hourly runs every real hour | "Every day at 02:30" means one refresh a day. Zero leaves day-old data without a message; two is harmless but useless. S4 knowingly accepted the old engine's rule (comment in `s4_schedule.rs:441`, which itself calls a skipped day not harmless), while its spec, line 462, expects one run in March. With our own scheduler there is no reason to keep it |
| D9 | Owner's access | Before every attempt: owner active, `sheets` on, `sheet:write` on the workbook. A definite "no" on write → no query, schedule paused, code `owner_no_access` | The scheduled run does what "Update for everyone" does, so it needs the same right |
| D10 | Source access lost | Stays a failure (`source_forbidden`), not a pause | Another tab may still be fine, and rights on sources change more often. The repeated email is a separate product question (open question 2) |
| D11 | Sheets switched off | Skip without a query; keep the schedule | Switching the feature on again should restore it |
| D12 | Switch | Runs when `[automation] enabled` is true, which is the default | One fewer hidden dependency. **After the upgrade, schedules that never ran because the workflow scheduler was off start to run** → release note |
| D13 | Truth | `sheets.refresh_policies`. A repair loop fixes differences every 10 minutes and at start | `put_refresh` calls the port before its own commit; a failed commit leaves the table wrong |

### One deviation from the programme spec

Section 6.2 says `SheetRefreshPort` does not change. D5 needs two small additions: the caller passes the
attempt number, and the result says what to do next. Keeping the trait as it is would keep the sleep. With
four slots and an engine outage, four sleeping workbooks would then block all others. Task 8 corrects the
spec's sentence.

---

## File Structure

| Path | Change |
|---|---|
| `migrations/0318_sheet_refreshes.sql` | New table |
| `migrations/0319_drop_sheets_flows.sql` | Removes old flows, narrows the check |
| `crates/egret-analytics-api/src/sheet_refresh.rs` | `ScheduledRun`, `AfterRun` |
| `crates/egret-automation/src/sheet_refresh/mod.rs` | `SheetRefreshScheduler`, the port implementation |
| `crates/egret-automation/src/sheet_refresh/next_fire.rs` | Time calculation, pure |
| `crates/egret-automation/src/sheet_refresh/store.rs` | Claim, renew, finish, release |
| `crates/egret-automation/src/sheet_refresh/runner.rs` | Loop |
| `crates/egret-sheets/src/refresh/schedule.rs` | Access check, no sleep |
| `crates/egret-sheets/src/refresh/reconcile.rs` | Repair loop |
| `crates/egret-bin/src/main.rs` | Wiring |
| `crates/egret-workflow/…` | Sheets parts removed |

---

## Task 0: Gate — read what Sheets really merged

No code. The result is a comment in the task's brief and, if needed, a commit that corrects this plan.

- [ ] PR #1331 and the later Sheets slices are on `main`; no Sheets PR is open that touches
  `refresh/`, `managed.rs` or `sheet_refresh.rs`.
- [ ] `git diff 98bb99139 origin/main -- crates/egret-sheets/src/refresh crates/egret-sheets/src/routes_refresh.rs crates/egret-analytics-api/src/sheet_refresh.rs crates/egret-workflow/src/managed.rs crates/egret-workflow/src/worker/handlers/sheets_refresh.rs crates/egret-bin/src/main.rs migrations`
- [ ] Check each statement below; correct the task it belongs to:

| Re-check | Used in |
|---|---|
| Next free migration number. `main` has 0306; the PR adds 0307 and 0308 | 2, 7 |
| `SheetRefreshFlowPort` and `SheetRefreshPort` signatures | 2, 4 |
| `put_refresh` still calls the port while it holds the policy row lock | 2, 5 |
| `delete_workbook` still calls `on_delete` **after** the row is deleted. Inside that transaction, our `DELETE` would wait for its own cascade | 2 |
| Whether the open finding was already fixed, or `for_user` changed | 4 |
| Whether a route to change a workbook's owner now exists | 4 (message) |
| Which tests name `SheetFlows`, `RefreshWorkbook` or `egret.sheets` (`git grep -l`) | 6, 7 |
| Whether S5 or a grid slice added another kind of scheduled run or another caller of the port | all |
| Whether any user-visible release already contains S4. If not, Task 7 still keeps the data step, because the demo and staging have flows | 7 |
| Sheets docs pages: `refresh.md` and the administrators' schedule page are planned in the S4 spec, but are not in `origin/main` of the docs repository today | 8 |
| `df -h /` ≥ 200 GB | — |

### Gate result (2026-12-29, at `batch/release-13` 8e322713c + `fix/owner-may-run` da6408dce)

- [x] Release line is `batch/release-13` (merged into `feat/airflow-a1-sheets-refresh`), which carries
  S4 and later Sheets slices (folder FK 0317, S5 live hub, co-edit). `98bb99139` is not an ancestor;
  the diff of the refresh files against it is empty except `main.rs` (new slices' wiring).
- [x] Next free migration is **0318**; this slice uses `0318_sheet_refreshes.sql` and
  `0319_drop_sheets_flows.sql` (0317 is `0317_sheets_folder_fk.sql` on this base).
- [x] `SheetRefreshFlowPort` (sync/remove/next_run with `RefreshFlowSpec`) and `SheetRefreshPort`
  (`run_scheduled(workspace, workbook, fired_at) -> RefreshOutcome`) are unchanged.
- [x] `put_refresh` still holds the policy row (`load_policy_locked`) while calling `port.sync`
  before its own commit (`routes_refresh.rs:162-224`), so the port must write from another
  connection and must not touch `refresh_policies` (as planned).
- [x] `delete_workbook` still calls `on_delete` after `store::delete` (`routes_workbook.rs:2037-2044`).
- [x] Open finding stands: `context::for_user` is unchanged (principal + active workspace + a role;
  no `sheets` feature, no `sheet:write`); `fix/owner-may-run` only added a creator check for
  `egret.sql` workflow tasks. D9's `sheet:write` check and the Task 4 table stay as written.
- [x] No route changes a workbook's owner; `POST …/duplicate` exists (`routes_workbook.rs:1590`).
  The pause message suggesting a copy is valid.
- [x] Tests naming `SheetFlows`/`RefreshWorkbook`/`egret.sheets`:
  `egret-sheets/tests/{s4_b3_followups,s4_refresh_policy,s4_schedule,s4_settings_schedules}.rs`,
  `egret-workflow/src/{managed.rs,runtime.rs,spec/registry.rs,spec/schema/egret-task-schemas.json,worker/handlers/sheets_refresh.rs}`,
  `egret-workflow/tests/{managed_sheets,runtime}.rs`. No S5 or grid slice added a scheduled run or
  another caller of the refresh port.
- [x] Docs repo: no `platform/explore/sheets/refresh.md` page yet; administrators' schedules page is
  `platform/explore/alerts-and-reports/schedules.md`.
- [x] `df -h /` free 676 GB (≥ 200 GB).

---

## Task 1: Next run time

**Files:** create `crates/egret-automation/src/sheet_refresh/next_fire.rs`, `mod.rs`; tests in the file.

**Interfaces:**
- Consumes: `crate::cron::{next_run_after, CronError}`
- Produces: `pub fn next_fire(cron: &str, timezone: &str, after: DateTime<Utc>) -> Result<DateTime<Utc>, CronError>`,
  always strictly later than `after`

**Why not call `next_run_after` directly** [C, read in croner 3.0.1's source, not run]:
- Fixed times are right on their own: 02:30 in a spring gap moves to 03:00, and in autumn the first
  02:30 is used.
- But if `after` lies in the second pass of the repeated hour, croner can return the first occurrence,
  which is **before** `after`. The row would be due on every tick.
- For `M * * * *` it skips the second pass, so one real hour is missed.

**Rule:** hour field `*` → step through UTC minutes, at most 180, to the first one whose local minute is M.
Otherwise → croner; while the result is not after `after`, ask again from one hour later, at most 4 times,
then `NoOccurrence`.

- [ ] **Step 1: failing tests**

| Test | Input | Expected (UTC) |
|---|---|---|
| `daily_in_the_spring_gap_runs_once` | `30 2 * * *` Berlin, after 2027-03-27T12:00Z; then again after the result | `2027-03-28T01:00Z`; `2027-03-29T00:30Z` |
| `daily_in_the_repeated_hour_runs_once` | the same, after 2027-10-30T12:00Z; then again | `2027-10-31T00:30Z`; `2027-11-01T01:30Z` |
| `inside_the_second_pass_goes_to_the_next_day` | after 2027-10-31T01:10Z (02:10 CET) | `2027-11-01T01:30Z` |
| `hourly_runs_every_real_hour` | `15 * * * *` Berlin, local days 2027-03-28 and 2027-10-31 | 23 runs; 25 runs; always 60 minutes apart |
| `weekly_on_the_change_day` | `30 2 * * 0` Berlin | one run on each change day |
| `half_hour_shift` | `45 1 * * *` and `45 * * * *`, Australia/Lord_Howe, a year | daily: one per local day; hourly: gaps of 30 to 90 minutes |
| `no_dst_zone` | `0 8 * * *` Asia/Ho_Chi_Minh, after 2026-12-25T02:00Z | `2026-12-26T01:00Z` |
| `next_is_always_after` | Berlin, New_York, Lord_Howe, Ho_Chi_Minh; every 7th minute of 2027; patterns daily 01:30, 02:30, 03:00 and hourly 0, 30 | result > `after`; calling it on its own result also moves forward |
| `unknown_zone`, `bad_cron` | `Mars/Base`; `x` | `UnknownTimezone`; `InvalidCrontab` |

- [ ] **Step 2: run** `egret-build rust cargo test -p egret-automation sheet_refresh::next_fire`.
  Expected: fails to compile, then fails.
- [ ] **Step 3: implement.** Run. Expected: green, `next_is_always_after` under 10 s.
- [ ] **Step 4: mutations.** Remove the "ask again" loop; use croner for hourly; plus two of your own. Each
  must turn a test red.
- [ ] **Step 5: commit** `feat(automation): next refresh time that is exact across DST`.

Alerts have the same croner edge in zones with daylight saving. Do **not** change them here: file an issue.

---

## Task 2: Table and store

**Files:** create `migrations/0318_sheet_refreshes.sql`, `src/sheet_refresh/store.rs`,
`crates/egret-automation/tests/sheet_refresh_store.rs`; modify `sheet_refresh/mod.rs`.

```sql
CREATE TABLE automation.sheet_refreshes (
    workbook_id  uuid PRIMARY KEY REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    workspace_id uuid        NOT NULL REFERENCES workspaces(id)  ON DELETE CASCADE,
    cron         text        NOT NULL,
    timezone     text        NOT NULL,
    enabled      boolean     NOT NULL,
    generation   bigint      NOT NULL DEFAULT 1,  -- +1 on every real change of the schedule
    next_run_at  timestamptz NULL,                -- NULL iff not enabled
    attempt      smallint    NOT NULL DEFAULT 1 CHECK (attempt IN (1, 2)),
    retry_at     timestamptz NULL,
    claim_token  uuid        NULL,
    lease_until  timestamptz NULL,
    reclaims     smallint    NOT NULL DEFAULT 0,
    updated_by   uuid        NOT NULL,
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (enabled = (next_run_at IS NOT NULL)),
    CHECK (enabled OR retry_at IS NULL),
    CHECK ((claim_token IS NULL) = (lease_until IS NULL))
);
CREATE INDEX sheet_refreshes_due_idx
    ON automation.sheet_refreshes ((COALESCE(retry_at, next_run_at))) WHERE enabled;
```

**Interfaces — produces:**

```rust
pub struct SheetRefreshScheduler { db: Db }          // impl SheetRefreshFlowPort: sync, remove, next_run
pub struct Claim { pub workspace: Uuid, pub workbook: Uuid, pub token: Uuid, pub generation: i64,
                   pub fired_at: DateTime<Utc>, pub due_at: DateTime<Utc>, pub now: DateTime<Utc>,
                   pub attempt: u8, pub reclaims: u8 }
pub enum Finish { Next, RetryAfter(Duration), Stop }
pub async fn claim_due(db: &Db, limit: i64, lease: Duration) -> Result<Vec<Claim>, AutomationError>;
pub async fn renew(db: &Db, c: &Claim, lease: Duration) -> Result<bool, AutomationError>;  // false = lost
pub async fn finish(db: &Db, c: &Claim, how: Finish) -> Result<bool, AutomationError>;     // false = lost
pub async fn release(db: &Db, c: &Claim) -> Result<bool, AutomationError>;
```

**Rules:**
- `fired_at` is `next_run_at` and stays the same for the retry; `due_at` is `COALESCE(retry_at, next_run_at)`.
- Claimable: `enabled`, due, and no claim or an expired lease. Claiming a row whose lease expired adds 1 to
  `reclaims`; any other claim sets it to 0.
- `sync` with the same cron, zone and `enabled` writes **nothing**: a repeated save must not cancel a
  retry or move the time. A real change sets a new `next_run_at` from now, `attempt=1`, `retry_at=NULL`,
  `generation+1`, and leaves a running claim alone.
- `finish` locks the row by workbook **and token**. `RetryAfter` and `Stop` count only if `generation` is
  unchanged; otherwise it is treated as `Next`, so an edit made during a run wins. `Next` computes
  from `now()`, so times passed during a long run are dropped. A disabled row keeps `next_run_at` NULL.

- [ ] **Step 1: failing tests**

| Test | Asserts |
|---|---|
| `sync_creates_a_row_with_its_next_time` | Daily 08:00 Ho Chi Minh: one row, `next_run_at` at 01:00 UTC |
| `same_sync_changes_nothing` | `generation`, `next_run_at`, `retry_at`, `updated_at` equal |
| `pause_and_resume_do_not_catch_up` | Paused → `next_run()` is `None`; resumed → later than now |
| `sync_works_while_the_policy_row_is_locked` | Another transaction holds `refresh_policies … FOR UPDATE`; `sync` and `remove` return within 1 s |
| `remove_twice_is_fine` | `Ok`, `Ok` |
| `deleting_the_workbook_deletes_the_row` | 0 rows |
| `two_claimers_never_share_a_row` | 50 due rows, 5 parallel claimers: 50 different workbooks |
| `a_live_lease_is_not_claimed`, `an_expired_lease_is_claimed_and_counted` | None; `reclaims = 1`, new token |
| `an_old_token_writes_nothing` | `renew`, `finish` and `release` give `false`; row unchanged |
| `finish_drops_times_that_passed` | Hourly, a run of 3 hours: next time is in the future, one row |
| `an_edit_during_a_run_wins` | `sync` during a claim, then `finish(Stop)`: still enabled, with the new cron |
| `retry_keeps_fired_at` | `attempt = 2`, `retry_at` = now + 300 s, `fired_at` unchanged |
| `another_workspace_cannot_remove` | Wrong workspace id: row stays, `next_run` is `None` |

- [ ] **Step 2: run** `egret-build rust cargo test -p egret-automation --test sheet_refresh_store`.
  Expected: red.
- [ ] **Step 3: implement.** Expected: green. The existing `egret-automation` tests stay green.
- [ ] **Step 4: mutations:** drop `SKIP LOCKED`; ignore the token in `finish`; ignore `generation`; plus
  two of your own.
- [ ] **Step 5: commit** `feat(automation): schedule table for workbook refreshes`.

---

## Task 3: The loop

**Files:** create `src/sheet_refresh/runner.rs`, `tests/sheet_refresh_runner.rs`.

**Interfaces:**
- Consumes: Task 2's store; `SheetRefreshPort` as changed in Task 4. Merge Task 4's change of
  `egret-analytics-api` first (its Step 1).
- Produces:

```rust
pub struct RunnerOptions { pub tick: Duration, pub concurrency: usize, pub lease: Duration,
                           pub renew_every: Duration, pub max_late: Duration }
// Default: tick from config (30 s), 4, 120 s, 30 s, 30 min
pub fn spawn(db: Db, port: Arc<dyn SheetRefreshPort>, o: RunnerOptions, cancel: CancellationToken) -> JoinHandle<()>;
pub(crate) fn decide(c: &Claim, max_late: Duration) -> Decision;  // Run | SkipLate | SkipCrashed
```

**Rules:** each tick claims as many rows as there are free slots and starts them without waiting.
`now - due_at > max_late` → `SkipLate`; `reclaims >= 2` → `SkipCrashed`; both log a warning and call
`finish(Next)`. While running, renew every 30 s. If renewal says "lost", or none has succeeded for 90 s,
drop the run: the old holder then stops before the lease ends at 120 s. On shutdown: stop claiming, drop
runs, `release` the claims, so another replica starts them at once. A panic in a run counts as an error.
`Err` from the port on attempt 1 → `RetryAfter(300 s)`, on attempt 2 → `Next`.

- [ ] **Step 1: failing tests**, with a fake port that records calls and can wait, fail or panic:

| Test | Asserts |
|---|---|
| `runs_a_due_row_once_and_moves_on` | One call; `next_run_at` in the future; no claim left |
| `two_runners_one_call_each` | 2 runners, 30 rows: 30 calls, no workbook twice |
| `a_slow_run_is_never_doubled` | Lease 2 s, run 7 s, second runner active: 1 call |
| `a_lost_lease_cancels_the_run_and_writes_nothing` | Token replaced during the run: the fake's drop guard fires within one renewal; the row keeps the new token |
| `a_dead_replica_is_replaced_once` | A claim left behind and expired: one call with the same `fired_at`; expired again: skipped, next time set |
| `late_29_minutes_runs_and_31_does_not` | 1 call; 0 calls |
| `one_late_run_not_many` | Hourly, 20 minutes late after 5 missed hours: 1 call |
| `a_slow_workbook_does_not_block_others` | 1 slow and 10 fast: the fast ones finish first |
| `shutdown_releases_claims` | Claim cleared, still due, `reclaims = 0` |
| `a_panic_does_not_stop_the_loop` | The next row still runs; the first has `attempt = 2` |
| `alerts_are_not_delayed` | 4 refreshes that wait: a due alert still runs in the next tick |

- [ ] **Step 2: red. Step 3: implement, green,** 20 repetitions of `two_runners_one_call_each`.
- [ ] **Step 4: mutations:** never renew; `reclaims` limit removed; wait for the batch; plus two of your own.
- [ ] **Step 5: commit** `feat(automation): run due workbook refreshes`.

**A gap that stays:** a scheduled run in one replica and "Update for everyone" in another can still
validate at the same time, as today. The last to finish wins, and both points are valid. Follow-up issue.

---

## Task 4: Retry without sleeping, and the access check

Security task: Egret Backend, with its own QA round.

**Files:** modify `egret-analytics-api/src/sheet_refresh.rs`, `egret-sheets/src/refresh/schedule.rs`,
`egret-workflow/src/worker/handlers/sheets_refresh.rs` (only so that it compiles until Task 7);
create `crates/egret-sheets/tests/s4_refresh_access.rs`.

**Interfaces — produces:**

```rust
pub struct ScheduledRun { pub fired_at: DateTime<Utc>, pub attempt: u8 }   // attempt: 1 or 2
pub enum AfterRun { Next, RetryAfter(Duration), Stop }
pub struct RefreshOutcome { pub state: String, pub failed_tabs: Vec<String>, pub after: AfterRun }
async fn run_scheduled(&self, workspace: Uuid, workbook: Uuid, run: ScheduledRun) -> Result<RefreshOutcome, String>;

pub const OWNER_NO_ACCESS: &str = "owner_no_access";
```

**Order inside `run_scheduled`.** The first match decides:

| # | Condition | Query | `after` | Stored |
|---|---|---|---|---|
| 1 | Workbook missing, in the trash, not `scheduled`, or paused | none | `Stop` | nothing |
| 2 | Feature `sheets` off for the workspace | none | `Next` | nothing |
| 3 | Owner removed or deactivated | none | `Stop` | paused, `owner_inactive` (as today) |
| 4 | Owner has no `sheet:write` on the workbook | none | `Stop` | paused, `owner_no_access`, audit event |
| 5 | Any error in steps 1 to 4 | none | — returns `Err` | nothing |
| 6 | Run: only timeouts, attempt 1 | yes | `RetryAfter(300 s)` | status, **no email** |
| 7 | Any other result, or attempt 2 | yes | `Next` | status; email if failed |

Step 2 uses `WorkspaceRepo::disabled_features`. Step 4 uses `object_ref_for` and `object_allowed`
from `routes_workbook.rs`, which turn only `Forbidden` into `false`. Rename `pause_for_gone_owner` to
`pause(&self, workspace, wb, row, code)`. No email in cases 3 and 4: the owner may not know the workbook
any more, and its name is in the email.

New message for both codes: `Paused: the owner can no longer update this workbook. Restore their access, or
duplicate the workbook and schedule the copy.` `POST …/duplicate` exists and makes the caller the owner of
the copy [C]. Only the owner can switch the schedule on again (`not_owner`), which fits: they must have
access again to do it.

**A limit that stays:** access is checked at the start of an attempt. If it is lost during a run, that run
finishes. The engine still checks each query.

- [ ] **Step 1: change the types**, adapt callers, and commit separately, so that Task 3 can start:
  `refactor(sheets): refresh port reports what to do next`.
- [ ] **Step 2: failing tests** (they use the fixture of `s4_schedule.rs`):

| Test | Asserts |
|---|---|
| `demoted_owner_pauses_and_runs_no_query` | Owner changed from `ws_editor` to `ws_viewer`: engine log empty, `Stop`, `enabled=false`, code `owner_no_access`, point unchanged, one audit event, no email |
| `owner_denied_on_the_workbook_or_its_folder` | The same for an object rule and for a folder rule, if the PDP supports a denial there |
| `access_lost_between_attempts_stops_the_retry` | Attempt 1 times out, owner demoted, attempt 2: no query, paused |
| `a_pdp_error_does_not_pause` | PDP returns an internal error: `Err`, still enabled, no status written |
| `a_database_error_does_not_pause` | The same for the lookup of the owner |
| `restored_owner_can_be_resumed` | Rights back, `PUT` with `enabled: true`: next run is `ok` |
| `a_platform_admin_owner_still_runs` | `ok` |
| `sheets_switched_off_skips_and_keeps_the_schedule` | No query, `Next`, still enabled |
| `first_timeout_asks_for_a_retry_and_sends_no_email` | `RetryAfter(300 s)`, 0 emails, returns in under 1 s |
| `second_timeout_emails_once` | `Next`, 1 email |
| `mixed_failures_are_not_retried` | A timeout and `source_forbidden`: `Next`, 1 email |
| `lost_source_fails_but_stays_scheduled` | `source_forbidden`, `Next`, enabled |

- [ ] **Step 3: red, implement, green:** `egret-build rust cargo test -p egret-sheets --test s4_refresh_access`.
- [ ] **Step 4: mutations:** check `sheet:read` instead of `sheet:write`; treat every PDP error as "no";
  check only on attempt 1; run the check after `run_point`; plus two of your own.
- [ ] **Step 5: commit** `fix(sheets): stop a scheduled refresh when its owner loses access`.

If the owner wants this fix before A1, Step 4 of the table can ship alone in today's `run_scheduled`: it does
not depend on the new scheduler.

---

## Task 5: Repair loop, and existing schedules

**Files:** create `crates/egret-sheets/src/refresh/reconcile.rs`, `tests/s4_reconcile.rs`.

**Interfaces — produces:**
`pub async fn reconcile_once(st: &SheetsApiState) -> Result<Reconciled, String>` with
`Reconciled { synced: usize, removed: usize, busy: usize, failed: usize }`, and
`pub fn spawn(st: SheetsApiState, every: Duration, cancel: CancellationToken)`; runs at start, then every
10 minutes.

**Rules:** one replica at a time (`pg_try_advisory_lock` on a dedicated connection). Read policies in pages of
500. For each, in its own short transaction: `SELECT … FOR UPDATE SKIP LOCKED`, then `sync_flow` with
`enabled && not in the trash`. The lock stops the loop from writing an old schedule over one that
`put_refresh` is saving. Both take locks in the same order: policy, then schedule row. One broken row is
counted and logged, and the loop goes on.

**This is also the upgrade path.** The cron text is built in Rust from the policy's JSON, so SQL does not
copy it. The first pass after an upgrade creates all rows. A run due in the minutes between the migration
and that pass is missed; the release note says so.

- [ ] **Step 1: failing tests:** `creates_rows_for_every_scheduled_policy` (3 cadences, 3 zones);
  `a_paused_or_trashed_workbook_gets_a_disabled_row`; `on_open_and_manual_get_no_row`;
  `second_pass_changes_nothing` (`generation` equal); `repairs_a_wrong_cron`;
  `skips_a_policy_that_is_being_saved` (`busy = 1`, nothing overwritten); `one_bad_zone_does_not_stop_others`
  (`failed = 1`); `two_replicas_one_pass`.
- [ ] **Step 2: red, implement, green. Mutations:** no `SKIP LOCKED`; ignore the trash; plus two of your own.
- [ ] **Step 3: commit** `feat(sheets): keep refresh schedules equal to their policies`.

---

## Task 6: Wiring, and moving the S4 tests

**Files:** modify `crates/egret-bin/src/main.rs` (near 4012 and 4036), `crates/egret-sheets/Cargo.toml`
(dev-dependency `egret-automation`; confirm there is no cycle), `tests/s4_schedule.rs`,
`tests/s4_b3_followups.rs`, `tests/s4_settings_schedules.rs`, `tests/s4_refresh_policy.rs`.

- [ ] **Step 1: wire.** `svc.refresh_flow = Some(Arc::new(SheetRefreshScheduler::new(db.clone())))`. After
  `sheets_api` exists: spawn the repair loop always, and the runner if `config.automation.enabled`, both
  with `reaper_cancel`. If it is off, log one line: `sheets refresh schedules do not run on this replica`.
- [ ] **Step 2: move the tests.** Helpers change: `flow()` and `trigger()` read
  `automation.sheet_refreshes`; `fire()` calls the port directly; a new `fire_due()` sets the row due and
  runs one tick.

| S4 test | Becomes |
|---|---|
| `a_daily_schedule_makes_one_hidden_flow_…` | `a_daily_schedule_makes_one_row_with_its_cron_zone_and_next_run` |
| `the_scheduled_run_moves_the_point_as_the_owner_…` | Same assertions, through `fire_due` |
| `an_owner_who_lost_read_fails_the_run_…` | Same; renamed to `…_lost_the_source_…`, which is what it tests |
| `a_failed_update_for_everyone_…`, `without_smtp_…` | Unchanged |
| `removed_owner_pauses_…`, `a_deactivated_owner_…` | Same, row disabled instead of trigger |
| `trash_restore_and_delete_…`, `a_paused_schedule_stays_paused_…` | Same, on the row |
| `switching_to_on_open_removes_the_flow` | Removes the row |
| `a_blocked_workspace_…` | Same: an existing row is left alone |
| `europe_berlin_0230_…` | **New expectation:** 1 run on 2027-03-28 and 1 on 2027-10-31 (D8) |
| `each_workbook_has_its_own_flow_…` | Two workbooks, two rows |

- [ ] **Step 3: end to end**, new `s4_scheduler_e2e.rs`: real store, real runner, fake engine, **no
  `egret-workflow` type imported**: a due schedule moves the point; timeout → retry → success with
  no email; two runners → one audit event; a time zone case.
- [ ] **Step 4: run** `egret-build rust cargo test -p egret-sheets -p egret-automation -p egret-bin`.
  Expected: green. Compare the number of tests with the number before; explain each one that is gone.
- [ ] **Step 5: commit** `feat(sheets): schedule refreshes without the workflow engine`.

---

## Task 7: Remove the managed flow

**Files:** create `migrations/0319_drop_sheets_flows.sql`,
`crates/egret-workflow/tests/migration_0319_drop_sheets_flows.rs` (pattern:
`migration_0192_backfills.rs`). In `crates/egret-workflow` remove `SheetFlows`, `sheets_*` and the Sheets
branch of `refuse_managed_only_tasks` (`src/managed.rs`), `worker/handlers/sheets_refresh.rs`, its use in
`handlers/mod.rs`, `runtime.rs:895` and `:1174`, `spec/registry.rs:110`,
`spec/schema/egret-task-schemas.json`, the use in `publish.rs`, `tests/managed_sheets.rs` and its lines in
`tests/runtime.rs`. Drop the dev-dependency on `egret-workflow` in `egret-sheets` if nothing else uses it.

**Migration, in this order:**
1. End executions of `namespace = 'egret.sheets'` that are not finished (`workflow.state_is_terminal`) as
   `KILLED`, with their history and `ended_at` as the engine writes them. Otherwise they wait for a handler
   that no longer exists.
2. `DELETE FROM workflow.flows WHERE managed_by = 'sheets'`. Triggers go through `ON DELETE CASCADE`;
   finished executions stay as history.
3. Replace `flows_managed_by_check` with `('dbt', 'release')`.

**During a rolling update** the old replica may still be running. If somebody saves a schedule there, its
flow violates the check and the save fails with an error; saving again works a moment later. This is
deliberate: without the check, a flow would appear that nothing removes. An old replica that is running a
refresh at that moment may finish it. It uses the same lock and stores a valid point.

There is no way back to the old version after this migration, as with every other migration here.

- [ ] **Step 1: failing migration test** `upgrade_leaves_one_row_per_schedule_and_no_flow`: apply all
  migrations before this one, insert two `sheets` flows with triggers, one `dbt` flow, one `release` flow,
  one running and one finished Sheets execution, and two scheduled policies; apply it. Assert: no Sheets
  flow or trigger; the running execution is `KILLED`; the finished one is unchanged; the `dbt` and `release`
  flows are unchanged; an insert with `managed_by = 'sheets'` fails. The Sheets-side test then runs
  `reconcile_once`: two rows.
- [ ] **Step 2: red, write the migration, green.** Also run it on an empty database.
- [ ] **Step 3: remove the code.** Keep `egret.sheets` a **reserved namespace** until A2 removes user
  workflows, with one test: a person's flow there is refused. Replace the refresh-task tests by one: the
  type `io.egret.sheets.RefreshWorkbook` is unknown and gives 400.
- [ ] **Step 4: check.**
  `git grep -nE "SheetFlows|RefreshWorkbook|sheets_refresh|SHEETS_MANAGED_BY" -- crates` returns only the
  test above. `openapi.json` is regenerated without a diff.
- [ ] **Step 5: commit** `refactor(workflow): remove the hidden Sheets refresh flow`.

Tasks 6 and 7 must ship in the same release: with only one of them, a schedule fires twice or never.

---

## Task 8: Docs and specs

**Platform repository:** programme spec 6.2 (the port's two additions; S4's managed flow is gone); S4 spec
4.2, 4.3, 4.6 and line 462, each with a dated note.

**Docs repository** (`egret-data/docs`, own branch, English and Vietnamese; pages to be confirmed in Task 0):

| Page | Text |
|---|---|
| `platform/explore/sheets/refresh.md` | One run a day, also when the clocks change; up to 30 minutes late after a restart; retry; pauses when the owner loses access, and what to do |
| Administrators' schedules page | The status text for `owner_no_access` |
| `platform/reference/rest-api/sheets.md` | New reason code `owner_no_access` |
| Configuration reference | `[automation] enabled` also controls Sheets refreshes; the workflow settings do not |
| Audit reference | The pause event |
| Release note | D12, D8, D6, and the missed run during the upgrade |

- [ ] Search the frontend for a fixed list of refresh codes. At 98bb99139 the banner is expected to show the
  server's message [A]; if there is a list, add the code. If the text on the screen changes, take new
  screenshots in both themes.
- [ ] Commit in each repository; tick the Docs box in the PR.

---

## Task 9: Final check

- [ ] S4 tests green with `EGRET_WORKFLOW__WORKER_ENABLED=false` and
  `EGRET_WORKFLOW__SCHEDULER_ENABLED=false` [C]. This is the slice's exit bar: retry,
  overlap and time zones included.
- [ ] On a private Compose project, not the shared demo: two backend replicas, workflow off, an hourly
  schedule set to the next minutes. One run, one audit event. Kill the replica that is running it: the
  other finishes within 3 minutes. Demote the owner: the next run pauses with the message on the page.
- [ ] Upgrade a copy of a database that has two S4 schedules: both have a row and a next run time.
- [ ] Whole-branch review by QA: Review Focus 1 to 5, each with the test that covers it.
- [ ] `cargo fmt --check`, clippy without warnings, the complete CI.

---

## Order and assignment

```text
0 ─▶ 1 ─▶ 2 ─┐
   └ 4.1 ────┼─▶ 3 ─┐
   └ 4.2–4.5 ┴─▶ 5 ─┴─▶ 6 ─▶ 7 ─▶ 8 ─▶ 9
```

| Task | Who | Why |
|---|---|---|
| 1, 8 | DS bot | Clear input and output |
| 2, 3, 4, 5, 6, 7 | Egret Backend | Concurrency, permissions, migrations |
| 9 | Egret QA | A view that is not the builder's |

One branch, `feat/airflow-a1-sheets-refresh`, and one PR, so that no state in between reaches `main`. QA
reviews after each task; at most two rounds of fixes.

## Kế hoạch dọn dẹp

| What | Created by | Who removes it | When |
|---|---|---|---|
| Worktree `wt/plan-airflow-a0a1`, branch `docs/plan-airflow-a0-a1` | this plan | Lead: `git worktree remove`, `git worktree prune` | Right after merge |
| Worktree `wt/airflow-a1`, branch `feat/airflow-a1-sheets-refresh` | 1 to 7 | Lead | Right after merge |
| Worktree and branch in the docs repository | 8 | Lead | Right after merge |
| Test databases, including those of the migration tests | 2 to 7 | The builder | End of each task |
| Compose project `egret-a1-qa`, its volumes and images | 9 | QA: `docker compose -p egret-a1-qa down -v` | End of Task 9 |
| Copy of the database for the upgrade test | 9 | QA | End of Task 9 |
| Rust build output | 1 to 7 | Stays in `/home/viethq/.cache/egret-target`; no private `target` | Lead's batch cleanup |
| `node_modules` | 8, only if the frontend changes | Use the shared stable copy; never link to a worktree that will be removed | — |

Before each assignment: `df -h /` shows at least 200 GB free. After the slice, Lead runs the usual batch
cleanup: merged worktrees, private `target` folders, build hashes older than 2 days, and old images in dind1
(`docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h` and `builder prune -af`).

## Open questions

| # | Question | Default |
|---|---|---|
| 1 | Pause when the owner may still read but not write the workbook? | Yes (D9): a viewer cannot update the shared data by hand either |
| 2 | An owner who lost a source gets an email on every run, up to 24 a day. Pause after several failures? | Not in A1. File an issue |
| 3 | 30 minutes as the limit for a late start | Keep; it is one constant |
| 4 | Ship the access fix before A1? | Yes, if S4 reaches users before A1 starts; otherwise in A1 |
| 5 | A route to change a workbook's owner, so a paused schedule can be taken over | Not in A1. The message suggests a copy |
