# dbt deadline alerts (R1.5 G5, PR 12) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A person can create a dbt alert "pipeline X must finish by 06:00 (Asia/Bangkok)". It fires through the existing Alerts channels when today's run has not finished successfully by then, including when it never started, and resolves when a late run succeeds.

**Architecture:**
- A new kind `deadline_missed` and an optional `deadline {finish_by, timezone}` on `DbtAlertCondition` (`egret-automation-api`). `validate_dbt_condition` (`egret-automation/src/model.rs`) checks them.
- `egret-dbt/src/alert_port.rs` measures it. A **pure** function decides the incident from `now`, the deadline, the pipeline's schedule crons, the pause flag and the last successful run. A thin DB layer loads those inputs.
- Delivery, quiet period and the resolved message are unchanged (`egret-automation` runner).
- Frontend: the kind, the two fields and the condition line in `dbtAlert.ts`, `DbtAlertDialog.tsx` and `ScheduleEditor.tsx`.

**Tech Stack:** Rust (serde, utoipa, chrono, chrono-tz, croner, sqlx tests), React/TS (vitest, Testing Library), orval.

**Spec:** `docs/en/specs/2026-12-15-dbt-deadline-alerts-design.md`. The **Shared format**, **Validation** and **When it fires** sections are binding. Copy messages verbatim.

## Global Constraints

- No migration, no new route, no new permission. The condition lives in the existing `automation.schedules.dbt_condition` jsonb.
- `DbtAlertDeadline` uses `#[serde(deny_unknown_fields)]`. `deadline` is `skip_serializing_if = "Option::is_none"`, so existing alerts serialize unchanged.
- `finish_by` is exactly `HH:MM`, from 00:01 to 23:59. `timezone` must parse as `chrono_tz::Tz`.
- Backfill runs (`backfill_id IS NOT NULL`) never count as today's run. Only `status = 'success'` counts.
- Not in this PR:
  - no "N minutes after start";
  - no change to `Sla::MaxDuration`;
  - no change to `in_grace`, `deliver_with` or the runner loop.
- Conventional Commits. No push, no PR, no issue closing (Lead does those).
- Build and test:
  - wrap heavy commands as `systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- …`;
  - set `CARGO_BUILD_JOBS=8` and a `CARGO_TARGET_DIR` under `/home`;
  - only one bot builds Rust at a time (check `pgrep -a rustc` first and wait);
  - DB tests use your own fresh Postgres container (`egret`/`egret`, port of your choice). Remove it at the end.
- Every task is TDD: write the failing test, watch it fail, implement, watch it pass, then run the mutations. Each task also needs **at least 2 mutations you invent yourself**, beyond the ones listed, and a report of whether the tests caught them.
- QA reviews after every task. Stop after each task's commit and report. Do not start the next task until Lead says so, unless the brief says otherwise.

## Review Focus

1. **Never started:** no run at all today and `now >= deadline_at` gives 1 incident. Task 2.
2. **Late success resolves:** success at 06:30 with a 06:00 deadline gives 0 incidents at 06:31. Task 2.
3. **Yesterday's success does not count:** success at 23:50 on the previous local day gives 1 incident. The day boundary is in the **deadline's** zone, not UTC (test with `Asia/Bangkok`, where local midnight is 17:00 UTC). Task 2.
4. **Not scheduled today:** cron `0 5 * * 1-5` (weekdays) on a Saturday gives 0 incidents. Cron at 07:00 with deadline 06:00 is not expected before the deadline either, so 0. Task 2.
5. **Paused:** paused gives 0. Task 2 (pure) and Task 3 (DB row).
6. **Backfill success does not count:** Task 3.
7. **Existing alerts unchanged:** an old condition JSON without `deadline` still deserializes, and serializes without a `deadline` key. Task 1.

---

### Task 1: Kind, deadline field, validation and the API contract

**Owner:** Egret Backend DS. **Files:**
- Modify: `crates/egret-automation-api/src/lib.rs` (`DbtAlertKind` ~:262, `DbtAlertCondition` ~:296). Add `DbtAlertDeadline` next to them, and register it in the routes' schema list (`crates/egret-automation/src/routes.rs` ~:219-222).
- Modify: `crates/egret-automation/src/model.rs` `validate_dbt_condition` (~:453).
  - Add `K::DeadlineMissed => &[S::Pipeline][..]` to the `allowed` match.
  - Add the deadline checks **after** the scope check and before or alongside the `threshold_pct` match. Keep the existing `threshold_pct` messages.
- Modify: `crates/egret-dbt/src/alert_port.rs` `measure` (~:173). For now, add the arm `DbtAlertKind::DeadlineMissed => Vec::new()` (Task 3 fills it) so the crate compiles.
- Regenerate: `openapi.json`, with `cargo run -q -p egret-bin --bin egret -- openapi > openapi.json`. The check is `committed_openapi_json_is_current`.
- Regenerate: `frontend/src/api/generated/**`, with `cd frontend && npm run gen:api` (never bare `orval`). This includes `generated.digest.json`.

**Edge cases the tests must cover** (in `model.rs` `mod tests`, or the existing test module that covers `validate_dbt_condition`):
- `deadline_missed` + scope `project` → refused (existing scope message).
- `deadline_missed` + scope `pipeline` + no `deadline` → `deadline is required for deadline_missed`.
- `pipeline_failed` + `deadline` → `deadline is only for deadline_missed`.
- `finish_by`: `"6:00"`, `"06:0"`, `"24:00"`, `"12:60"`, `"00:00"`, `""`, `"06:00:00"`, `" 06:00"` → all refused with the finish_by message. `"00:01"`, `"23:59"` and `"06:00"` are accepted.
- `timezone`: `"Mars/Base"` and `""` are refused. `"Asia/Bangkok"` and `"UTC"` are accepted.
- `deadline_missed` + `threshold_pct: 50` → `threshold_pct is only for build_time_above`.
- Round-trip: an old JSON without `deadline` deserializes, and `serde_json::to_value` of it has no `deadline` key.
- `deny_unknown_fields`: `{"finish_by":"06:00","timezone":"UTC","extra":1}` fails to deserialize.
- Route level: one test in `crates/egret-automation/tests/schedule_routes.rs` (follow the dbt_alert tests ~:4048) where POST with a bad `finish_by` gives 422 `dbt_condition_invalid`, and a good one gives 201 and returns `deadline` on GET.

- [ ] **Step 1: Write the failing tests** listed above.
- [ ] **Step 2: Run, expect FAIL** (does not compile: there is no `DeadlineMissed`):
  `rtk cargo nextest run -p egret-automation -p egret-automation-api`
- [ ] **Step 3: Implement.** Parse `finish_by` with a small helper `parse_finish_by(&str) -> Option<(u32, u32)>`, public in `egret-automation-api` so `egret-dbt` reuses it in Task 2. Format is exactly 5 chars, digits at 0, 1, 3 and 4, and `:` at 2. It returns `None` for `00:00`.
- [ ] **Step 4: Run, expect PASS.** Also run `rtk cargo nextest run -p egret-server committed_openapi_json_is_current generated_client_was_emitted` after regenerating.
- [ ] **Step 5: Mutations** (restore after each):
  - drop the `00:00` refusal → a test goes red;
  - allow `S::Project` for `DeadlineMissed` → red;
  - remove `skip_serializing_if` → the round-trip test goes red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(automation): deadline_missed dbt alert kind and validation (G5)`. Report the SHA. **Frontend DS starts from this commit.**

### Task 2: The pure deadline decision

**Owner:** Egret Backend DS. **Files:**
- Create: `crates/egret-dbt/src/alert_deadline.rs` (declare it in `lib.rs`, `pub(crate)` is enough).

**Interface** (exact):

```rust
pub(crate) struct DeadlineInputs<'a> {
    pub now: DateTime<Utc>,
    pub finish_by: (u32, u32),          // from parse_finish_by
    pub tz: chrono_tz::Tz,
    /// (cron, IANA tz) of each `schedule` trigger in the pinned release; empty = expected daily.
    pub schedules: &'a [(String, String)],
    pub paused: bool,
}

/// The local day and the deadline instant, when that deadline has passed for today.
/// `None` before the deadline, when paused, or when no schedule fires in [day_start, deadline_at).
pub(crate) fn due_deadline(i: &DeadlineInputs) -> Option<(NaiveDate, DateTime<Utc>, DateTime<Utc>)>; // (day, day_start, deadline_at)
```

Task 3 then checks for a success with `finished_at >= day_start`. Keep the DB out of this file.

- Cron evaluation uses `croner` (already a dependency; see how `deploy_store::next_run_at` parses cron at `crates/egret-dbt/src/deploy_store.rs:687` and use the same parser options). A cron that does not parse is treated as "not firing", never as a panic.
- DST: see the spec. Use `earliest()`, and on `None` add one hour and try again.

**Edge cases the tests must cover** (unit tests in the same file, fixed `now` values):
- Asia/Bangkok, deadline 06:00, now 05:59 local → `None`. Now 06:00 local → `Some`, with day = local date and deadline_at = 23:00 UTC of the previous UTC date.
- Day boundary: now = 2026-12-15 17:30 UTC (00:30 on Dec 16 in Bangkok), deadline 00:15 → day is 2026-12-16 and day_start is 2026-12-15 17:00 UTC.
- Weekday cron `0 5 * * 1-5` (tz Asia/Bangkok) on Saturday 2026-12-19, 07:00 local → `None`. On Friday → `Some`.
- Cron at 07:00, deadline 06:00, now 08:00 → `None` (not expected before the deadline).
- Two schedules, one fires before the deadline → `Some`.
- Empty `schedules` → `Some` after the deadline.
- `paused: true` → `None`.
- Bad cron string as the only schedule → `None`, with no panic.
- Schedule cron in a different zone than the deadline (cron `0 22 * * *` UTC, deadline 06:00 Bangkok, which is 23:00 UTC the previous day): the 22:00 UTC fire is inside `[day_start, deadline_at)` → `Some`.
- DST gap: `America/New_York`, deadline 02:30 on 2026-03-08 → deadline_at = 03:30 local (07:30 UTC).

- [ ] **Step 1: Write the failing tests.** **Step 2:** `rtk cargo nextest run -p egret-dbt --lib alert_deadline`, expect FAIL.
- [ ] **Step 3: Implement. Step 4:** run it again, expect PASS.
- [ ] **Step 5: Mutations:**
  - compute `day` in UTC instead of `tz` → the boundary test goes red;
  - change `>=` to `>` on `now >= deadline_at` → the 06:00 test goes red;
  - make the schedule window `..=deadline_at` → the "cron at 06:00, deadline 06:00" case must be red (add that test if it is not already red);
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(dbt): decide when a pipeline deadline has passed (G5)`.

### Task 3: Measure `deadline_missed` from the database

**Owner:** Egret Backend DS. **Files:**
- Modify: `crates/egret-dbt/src/alert_port.rs`. Replace the Task 1 placeholder arm with `self.deadline_missed(&t, value, c.deadline.as_ref(), Utc::now())`. Add `pub async fn deadline_missed_at(&self, ws, cond, now)` on `DbtAlerts`, which the integration test calls with a fixed `now`; `measure` uses it with `Utc::now()`.
- Inputs:
  - **paused:** `dbt.pipeline_env_state.paused` for `(environment_id, pipeline)`. A missing row means false. `PipelineStateRepo::state` (`crates/egret-dbt/src/pipeline_state.rs`) may already return it; reuse it.
  - **schedules:** the pipeline spec in the environment's pinned release (`dbt.release_pipelines.spec`, read the same way `check` does ~:150). Collect `DbtPipelineTrigger::Schedule { cron, timezone }`. If the pipeline is not in the pinned release, return no incident.
  - **success:** `SELECT EXISTS (… FROM dbt.job_runs WHERE project_id=$1 AND environment_id=$2 AND pipeline_name=$3 AND status='success' AND backfill_id IS NULL AND finished_at >= $4)`.
- Incident: `key`, `title`, `path` and `since` exactly as in the spec.
- Test: `crates/egret-dbt/tests/dbt_alert_port.rs`. Follow the fixtures of the existing `pipeline_failed` / `build_time` tests (~:340, :369).

**Edge cases the tests must cover** (each with a fixed `now` past a deadline on a known day):
- no runs → 1 incident with the exact key and title;
- success that day → 0;
- success at 23:50 local on the day before → 1;
- success that day with `backfill_id` set → 1;
- `status='error'` that day → 1;
- `status='running'` → 1;
- paused row (`paused=true`) → 0; row with `paused=false` → 1;
- another pipeline's success → 1;
- pipeline missing from the pinned release → 0.

- [ ] **Steps 1–4** TDD as above. Command: `rtk cargo nextest run -p egret-dbt --test dbt_alert_port`.
- [ ] **Step 5: Mutations:**
  - drop `backfill_id IS NULL` → red;
  - drop the `pipeline_name` filter → red;
  - ignore `paused` → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(dbt): measure deadline_missed alerts (G5)`.

### Task 4: Frontend: kind, fields and condition line

**Owner:** Egret Frontend DS. Start from the Task 1 commit on your own branch `feat/dbt-deadline-alerts-fe`. The generated client already has `DbtAlertDeadline`. **Files:**
- Modify: `frontend/src/components/dbt/alerts/dbtAlert.ts`:
  - `ALERT_KIND_LABEL`, `SCOPES_ALLOWED`, `scopeKindsFor` (pipeline only for this kind);
  - `DbtAlertDraft` gets `finishBy: string` and `timezone: string`;
  - `draftProblem`, `buildDbtAlert`, `conditionLine` and `conditionProblem`.
- Modify: `frontend/src/components/dbt/alerts/DbtAlertDialog.tsx` (kind picker ~:84-95, threshold ~:98).
- Modify: `frontend/src/components/alerts/ScheduleEditor.tsx` (dbtKind ~:218, condition build ~:392-416, picker ~:872, threshold ~:888).
- Modify: `frontend/src/routes/explore/ScheduleDetail.tsx` only if it prints the condition without `conditionLine`.
- Tests:
  - `frontend/src/components/dbt/__tests__/ObsP3.test.tsx` (dialog; also update `fakeDbtServer.ts` if it validates kinds);
  - `frontend/src/routes/explore/__tests__/ScheduleDetail.test.tsx` or the ScheduleEditor test that already covers dbt kinds.
- Labels, exactly: kind "A pipeline misses its deadline", fields "Finish by" and "Time zone". The default zone is `Intl.DateTimeFormat().resolvedOptions().timeZone`. The quiet-period default for this kind is `4h`.

**Edge cases the tests must cover:**
- Picking the kind hides the threshold field, shows "Finish by" and "Time zone", and offers only the pipeline scope.
- Created body: `deadline: {finish_by: "06:00", timezone: "Asia/Bangkok"}`, `scope: {kind: "pipeline", value: "daily_sales"}`, and no `threshold_pct` key.
- Switching from `deadline_missed` back to `pipeline_failed` sends **no** `deadline` key (not `null`).
- `draftProblem`: empty "Finish by" and `00:00` are refused with plain-word messages. An empty pipeline is refused.
- Typing the time with `userEvent.type` keystroke by keystroke ends as `06:00` (a time input, not a reformatting text box).
- Editing an existing deadline alert pre-fills both fields from `dbt_condition.deadline`.
- `conditionLine` gives `daily_sales must finish by 06:00 (Asia/Bangkok)`.
- A server 422 `dbt_condition_invalid` message shows in the dialog's existing error spot.

- [ ] **Steps 1–4** TDD. Commands:
  - `cd frontend && npx vitest run src/components/dbt src/routes/explore/__tests__/ScheduleDetail.test.tsx`;
  - `npx tsc --noEmit`;
  - `npm run lint`.
- [ ] **Step 5: Mutations:**
  - send `deadline: null` for other kinds → red;
  - keep the threshold field visible → red;
  - default quiet to `1h` → red;
  - plus ≥2 of your own.
- [ ] **Step 6: Commit** `feat(frontend): deadline missed dbt alerts (G5)`.

### Task 5: Docs and screenshots

**Owner:** Egret Frontend DS, after Task 4 has QA approval. In egret-data/docs, branch `docs/dbt-deadline-alerts` from `origin/main`:
- `platform/explore/alerts-and-reports/dbt-alerts.md`: a kinds-table row and a "Deadline missed" section with the content in the spec's Docs section;
- `platform/explore/dbt-studio/alerts.md`: one line and a new screenshot `static/img/platform/dbt-studio/dbt-alert-deadline-light.png` of the dialog with the kind picked (light theme, the repo's Playwright screenshot pattern);
- `platform/reference/rest-api/alerts.md`: the `deadline` field and the validation table.

- [ ] Commit `docs(alerts): deadline missed dbt alerts (G5)`. Run the docs build if the repo has one (`npm run build`), and report the result.

### Task 6: Whole-branch checks

**Owner:** Egret Backend DS, after Tasks 3 and 4 are approved and Lead has merged the FE branch into `feat/dbt-deadline-alerts`.
- [ ] `rtk cargo fmt --all -- --check`, then `rtk cargo clippy -p egret-automation-api -p egret-automation -p egret-dbt -p egret-dbt-api -p egret-server --all-targets -- -D warnings`.
- [ ] `rtk cargo nextest run -p egret-automation -p egret-automation-api -p egret-dbt -p egret-dbt-api`, wrapped in systemd-run. Report the counts.
- [ ] Report to Lead:
  - every SHA (platform and docs);
  - the output lines of the commands above;
  - each mutation and its result;
  - anything not run, stated plainly;
  - `rtk gain`.
