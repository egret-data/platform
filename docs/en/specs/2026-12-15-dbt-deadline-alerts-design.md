# dbt deadline alerts (R1.5 G5, PR 12): design

Status: agreed by Lead, 2026-12-15. Plan: `docs/en/plans/2026-12-15-dbt-deadline-alerts.md`.

## Problem

Airflow users set "the run must finish by 06:00" (Deadline Alerts). Egret's dbt alerts only fire
on failures, freshness and build time against the 14-day median (`docs/en/reviews/2026-12-13-dbt-data-engineer-gap-analysis.md` G5).
A pipeline that never started, or is still running at 06:00, sends nothing.

## Decision

A new dbt alert kind, `deadline_missed`, on one pipeline in one environment:
"this pipeline's run for today must finish successfully by HH:MM in time zone Z".
It is an ordinary Alerts & Reports schedule of type `dbt_alert` (same CRUD, permissions, channels,
quiet period and resolved message as the other kinds). No new table, route or migration.

Out of scope (follow-up issue): "N minutes after scheduled/started", per-partition deadlines for
backfills, deadlines on jobs. The engine's `Sla::MaxDuration` is not touched (it limits an
execution, it does not alert).

## Shared format (fixed before Backend and Frontend start)

`DbtAlertCondition` (`crates/egret-automation-api/src/lib.rs`) gets one optional field:

```rust
/// Only for `deadline_missed`.
#[serde(default, skip_serializing_if = "Option::is_none")]
pub deadline: Option<DbtAlertDeadline>,

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtAlertDeadline {
    /// Local wall-clock time, "HH:MM", 00:01 to 23:59.
    pub finish_by: String,
    /// IANA time zone, for example "Asia/Bangkok".
    pub timezone: String,
}
```

`DbtAlertKind` gets `DeadlineMissed` (`"deadline_missed"`). JSON example of the condition:

```json
{
  "kind": "deadline_missed",
  "project_id": "…",
  "environment_id": "…",
  "scope": { "kind": "pipeline", "value": "daily_sales" },
  "deadline": { "finish_by": "06:00", "timezone": "Asia/Bangkok" },
  "send_resolved": true
}
```

## Validation (`validate_dbt_condition`, 422 `dbt_condition_invalid`, messages verbatim)

| Case | Message |
|---|---|
| `deadline_missed` with a scope other than `pipeline` | existing message: `scope project does not fit this kind of alert` (lowercased kind) |
| `deadline_missed` without `deadline` | `deadline is required for deadline_missed` |
| `deadline` on any other kind | `deadline is only for deadline_missed` |
| `finish_by` not `HH:MM` (two digits each), hour > 23, minute > 59, or `00:00` | `deadline.finish_by must be a time from 00:01 to 23:59 (HH:MM)` |
| `timezone` not parsed by `chrono_tz::Tz` | `deadline.timezone is not a known time zone` |
| `threshold_pct` on `deadline_missed` | existing message: `threshold_pct is only for build_time_above` |

## When it fires (one incident per pipeline and local day)

Let `now` be the evaluation time, `tz` the deadline's zone, `day = now` in `tz` (its date),
`day_start` = local 00:00 of `day`, `deadline_at` = local `finish_by` on `day`, both as UTC instants.

The pipeline is **expected today** when it is not paused in the environment
(`dbt.pipeline_env_state.paused`, no row = not paused) and either
- it has no `schedule` trigger in the environment's pinned release (asset/manual pipelines: expected every day), or
- at least one of its `schedule` triggers (each with its own cron and time zone) fires at an instant in `[day_start, deadline_at)`.

A `schedule` trigger whose cron or time zone cannot be parsed is not counted as firing; the
measurement logs `tracing::warn!` with the pipeline name (and the bad cron/time zone).

There is **one incident** when all hold:
1. `now >= deadline_at`;
2. the pipeline is expected today;
3. there is no run in `dbt.job_runs` with `pipeline_name` = the pipeline, the alert's project and environment,
   `status = 'success'`, `backfill_id IS NULL` and `finished_at >= day_start`.

A late success (finished after `deadline_at`) ends the incident, so the "resolved" message reads as
"finished late". At local midnight a new day starts: before its `deadline_at` there is no incident.

Incident fields: `key` = `"{pipeline}:{day}"` (day as `YYYY-MM-DD`),
`title` = `"pipeline {pipeline} did not finish by {finish_by} ({timezone}) on {day}"`,
`path` = `/runs/{project_id}`, `since` = `Some(deadline_at)`.

DST: `deadline_at`/`day_start` use `tz.from_local_datetime(..).earliest()`; when that is `None`
(spring-forward gap) use the same local time plus one hour, `.earliest()` again.

Re-fire: as for every kind, the quiet period (`grace_period_s`) decides how often an open incident
repeats. The UI default for this kind is 4 hours. The check interval stays the user's choice (default 5 minutes).

## Runner message

The runner's alert summary for this kind is `pipeline(s) past their deadline` (when resolved:
`resolved: pipeline(s) past their deadline`).

## Frontend

- `ALERT_KIND_LABEL.deadline_missed = "A pipeline misses its deadline"`; `SCOPES_ALLOWED.deadline_missed = ["pipeline"]`.
- When the kind is `deadline_missed`, the dialog (`DbtAlertDialog.tsx`) and the generic editor
  (`ScheduleEditor.tsx`) show: pipeline (existing scope value field, required), **Finish by** (time input, `HH:MM`),
  **Time zone** (select of IANA zones from `Intl.supportedValuesOf("timeZone")`, default the browser's zone).
  The threshold field is hidden. Quiet period defaults to 4 hours for this kind.
- `draftProblem` / `conditionProblem` mirror the server table above (same rules, plain words).
- `conditionLine` reads: `daily_sales must finish by 06:00 (Asia/Bangkok)`.
- `buildDbtAlert` sends `deadline` only for `deadline_missed`, never `null` for other kinds.

## Docs (egret-data/docs)

- `platform/explore/alerts-and-reports/dbt-alerts.md`: new row in the kinds table and a "Deadline missed" section:
  what counts as today's run, late finish resolves, paused/not-scheduled days do not fire, backfills do not count, DST.
- `platform/explore/dbt-studio/alerts.md`: one line and screenshot of the dialog with the new fields.
- `platform/reference/rest-api/alerts.md`: `deadline` field and the validation table.
