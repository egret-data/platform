# The flow JSON schema's inputs

`GET /api/ws/{ws}/workflows/schema` (W7a spec §7.1) is assembled by
`mod.rs` from three committed files in this directory. This README records
where each comes from and how to reproduce it.

| File | What it is | Written by |
|---|---|---|
| `kestra-flow-schema.json` | Kestra's flow schema, trimmed to what egret can serve | `trim.py`, from the raw export below |
| `egret-task-schemas.json` | egret's own types, and the script tasks' `taskRunner` | hand |
| `property-treatment.json` | how egret treats each property Kestra documents | `measure.rs` (a test), from egret's own code |

## 1. The Kestra export

| | |
|---|---|
| Kestra version | `2.0.0-rc13` (`GET /api/v1/configs` → `version`; OSS, commit `fde6740`, 2026-09-01) — the programme's pinned artifact |
| Image | `kestra/kestra`, untagged, ID `sha256:28f59bf175e1158158022db31c5addebe4801747faf41e8bad83065c787fc4bd` (created 2026-09-01) |
| Exported | 2026-10-28 (first 2026-10-10; re-exported from the same image on 2026-10-17 when kill-and-exit Task 3 added `io.kestra.plugin.core.execution.Exit` to `KESTRA_TYPES`, on 2026-10-18 when group C1 Task 1 added the six group-C types, on 2026-10-28 when package #4 Task C3 added `io.kestra.plugin.core.http.Request`, and re-trimmed offline from that same raw export on 2026-10-28 when Task C4 added `Download` and `SseRequest`, and re-exported from the same image (`sha256:28f59bf1...`, same 16,533,865 bytes, another hash) on 2026-11-27 when package 11e added `ScheduleOnDates` and `http.Trigger`, and again from the same image on 2026-12-02 when package #18e added the nine mariadb, redshift, vertica and druid `Query`/`Queries`/`Batch` classes: raw 1,850 definitions, sha256 `b22e100cc5582b0ab53872d232cfae1ca90057e27c6c3206dac46b6caf55eee9`; 126 to 142 kept definitions) |
| Raw export | 16,533,865 bytes, 1,850 definitions, draft-07, sha256 `7c458a25e0191105f74776fcf4e012753ad2e9a27cc62bbe190aa9d1d5c78e26` |
| Committed after `trim.py` | about 980 KB, 142 definitions |

**The raw export is not byte-stable across runs of the same image.** The
2026-10-10 export had the same size and definition count and the sha256
`f29b9ae6930bd2a09dcf5851a7221d21d35c9910d9dbb34ce98d128a013522f8`; the
2026-10-17 one hashes differently. Trimmed, the new export differs from the
committed 2026-10-10 file only by the added `Exit` definition and
`x-kestra-export`'s `kept_definitions` and `raw_sha256` (compared
definition by definition, 2026-10-17).
The 2026-10-18 export hashes differently again. It differs from the
2026-10-17 file only by the six group-C definitions `OutputValues`,
`Assert`, `PurgeLogs`, `SetVariables`, `UnsetVariables` and `Labels`,
plus the same two `x-kestra-export` fields.
So the difference is in what `trim.py` drops, not in any definition it
kept.
The 2026-10-28 export (same size and definition count, another hash)
differs from the 2026-10-18 file only by the nine definitions `Request`
reaches -- `io.kestra.plugin.core.http.Request`, `HttpConfiguration`,
`TimeoutConfiguration`, `ProxyConfiguration`, `SslOptions`, the three
auth configurations and `java.nio.charset.Charset` -- plus the two
`x-kestra-export` fields and `x-egret-source.exported_at`: no definition
the file already had changed.
Task C4 (2026-10-28) ran `trim.py` again over that same raw file (no new
export, so the raw hash is unchanged) with `Download` and `SseRequest` added
to `KESTRA_TYPES`: the two definitions are added, `kept_definitions` goes
from 124 to 126, and nothing else changed (both reach only definitions
`Request` already kept).

The raw export is over 5 MB, so it is not committed; `trim.py` reproduces
`kestra-flow-schema.json` from it byte for byte (the raw file's hash is
recorded inside, under `x-kestra-export`). The Kestra version, image ID and
export date are recorded inside too, under `x-egret-source`; `mod.rs` serves
the version from there (`x-egret-kestra-version`).

```bash
# A throwaway container on a free port. Kestra 2.0 asks for a first user
# before any API answers; any credentials do.
docker run -d --name kestra-schema-export -p 18093:8080 28f59bf175e1 server local
# ... wait until the log says the server is up (about a minute), then:
curl -s -X POST -H 'Content-Type: application/json' localhost:18093/api/v1/basicAuth \
  -d '{"username":"admin@egret.local","password":"W7aAdmin1234","firstName":"a","lastName":"b"}'
AUTH='admin@egret.local:W7aAdmin1234'
curl -s -u "$AUTH" localhost:18093/api/v1/configs            # records the version
curl -s -u "$AUTH" -o raw-flow-schema.json localhost:18093/api/v1/plugins/schemas/flow

# Outputs are not in the flow schema; each class's own documentation has them.
mkdir -p plugin-docs
for t in $(python3 -c 'import trim; print(" ".join(trim.KESTRA_TYPES))'); do
  curl -s -u "$AUTH" -o "plugin-docs/$t.json" "localhost:18093/api/v1/plugins/$t"
done
docker rm -f kestra-schema-export

python3 trim.py raw-flow-schema.json plugin-docs kestra-flow-schema.json \
  2.0.0-rc13 sha256:28f59bf175e1158158022db31c5addebe4801747faf41e8bad83065c787fc4bd 2026-10-18
```

What `trim.py` does is in its docstring: task and trigger unions become
`#/$defs/egret.task` / `#/$defs/egret.trigger` (which `mod.rs` builds per
workspace), only the flow, the classes egret accepts and what they reference
are kept, `#/definitions/` becomes `#/$defs/`, and each class gets its outputs
as `x-egret-outputs`. It removes no property; that is `mod.rs`'s job.

`trim.py`'s `KESTRA_TYPES` lists the Kestra classes egret accepts.
`tests/flow_schema.rs` fails if egret starts accepting a Kestra class that is
not there.

## 2. The property-treatment measurement (W7a Task 1 Step 2, fix round 1)

Every object the served schema can offer is a *row*: each Kestra class egret
accepts (62), the flow document (`Flow`), and every nested Kestra definition
those reach that egret parses -- the 20 input definitions, `DependsOn`, the
three retry definitions, `Concurrency`, `Check`, `Quota`, both SLA
definitions, `Output`, `Label`, the Flow trigger's `Flow-Dependency` and
`Window`, `Dag-DagTask`, `LoopUntil-CheckFrequency`, `NamespaceFiles`, and the
purge tasks' `behavior` (`kv.Key-2`, `kv.Version-2`, `namespace.Version-2`).

`measure.rs` holds the instrument and its doc has the full rule table. It runs
as the test `spec::schema::measure::the_committed_property_treatment_is_what_egret_does_today`,
which fails when `property-treatment.json` differs from a fresh measurement by
one byte; `EGRET_WRITE_PROPERTY_TREATMENT=1` rewrites the file.

For each property, a minimal flow holding the row's object is built with and
without it and put through three stages:

1. **parse + validate** -- a parse failure or a new error;
2. **the later stage that refuses by name**, where there is one:
   `ScheduleTrigger::resolve` (what `scheduler::sync` runs), and for a
   Webhook `build_output` (the 409 a `fetchType: STORE` firing answers; the
   sync-response keys are honoured since package 11c Task 4). These are the
   refusal sites found by grepping
   `trigger/`, `webhook_routes.rs` and the worker handlers for "not
   supported" / "unsupported" / "not implemented" errors. The other hits refuse
   *values* of a property egret honours (cron syntax, window durations,
   `outputFiles` globs, the run-time `secret()` refusal), which a schema cannot
   express, and are not counted;
3. **what egret keeps**:
   * a type row: `models::Task`'s base keys plus the handler's spec struct
     (serde's own field list, `wire_fields_of`), the typed model struct
     (flowables, triggers), `ScriptKind::implemented_properties` (scripts) or
     the catalog (plugins). For a trigger, only the base fields its firing
     path reads: `id`, `type`, `description` and `disabled` everywhere, plus
     `when` and `labels` on Flow. A Schedule also reads `when` at fire time
     (package 11b, so it is `honoured`); a Webhook reads neither, so its
     `labels`/`when` are `ignored` (`labels` on a Schedule is `ignored` too);
   * a nested row egret models with a struct: whether the key survives
     `parse` and re-serialising the parsed `Flow` -- serde drops every key
     the struct lacks, which is exactly the silent drop to rule out;
   * the purge `behavior` rows, which a handler deserializes
     `deny_unknown_fields` at run time: their fields, anything else refused.

| stage 1 | stage 2 | kept | treatment | served |
|---|---|---|---|---|
| any | new refusal | any | `refused` | no |
| fails | -- | no | `refused` | no |
| new error refusing the property by name (`unsupported_pause_property`) | -- | any | `refused` | no |
| new `not_yet_enforced` warning | -- | any | `warned` | yes |
| clean | clean | yes | `honoured` | yes |
| clean | clean | no | `ignored` | no |

The by-name row (2026-10-11 ruling) exists because a read property whose
sample draws a validation error is otherwise kept `honoured` as a bad sample.
`models::Pause` reads `behavior`, `onPause` and `errors`, but `spec::validate`
refuses each of them whatever its value (`executor::pause_gap` names them), so
they are `refused` and the editor no longer offers them.

**Enum values.** Each served property's `enum` values are tried one by one;
a value that does not parse or that stage 2 refuses is removed from the served
enum, and the property's description says so ("**Not accepted by egret:**").

Two adjustments: the script tasks' `warningOnStdErr` is read and has no effect
(Kestra's own "not used anymore"), and a retry's `warningOnRetry` is read and
nothing in egret acts on it (KI-121), so both are `ignored`.

`warned` is served because it is not silent: the editor shows the warning.
`ignored` is not served, and since KI-121 it is not silent either: a draft
that writes an `ignored` property, or a key its object's row does not list
at all, is told so when it is saved (`spec::validate_source`, package #1): the
first as a `not_honoured` warning that names the package which lifts it, the
second as an `unknown_property` error (KI-121 warned `ignored_property` /
`unknown_property`). That KI-121 wording is superseded (2026-10-26): the codes
`ignored_property` and `unknown_property`-as-warning no longer exist, and
`spec/properties.rs` is deleted.

**What `honoured` measures (2026-10-29, package #6, spec D8).** The three
stages above are all on the **save** path: `honoured` means the key is
*saved and passed to the run* (it parses, validates clean and survives in
the model egret keeps), not that the run acts on it. Package #1 measured
only this path, so two keys were recorded `honoured` before anything ran
them: the flow-level `outputs` (`Flow.outputs`, never evaluated) and a
`Loop`'s `retry` (dropped when the iteration's flow is built). Package #6
runs both, and `Loop.outputs`/`Loop.fetchType`, which it moved from
`ignored` to `honoured` (Task A1) when it modelled them. Because the table
cannot see the run, the fence test
`spec::keys::tests::every_honoured_flow_and_loop_key_is_run_or_warned`
holds the `Flow` and `Loop` rows to it by hand: every key either row
calls `honoured` must be named there as run by egret, or carry a
`not_honoured` lift (`keys::lift_of`). The four package #6 keys were first
named in their own list; once all four ran, Task Z (2026-10-29) moved them
into the test's run list, and the test still checks that each is
`honoured` in the measured file.

A `not_honoured` warning does **not** make a key `warned` (2026-10-26,
package #1, D3). `warned` means a new `not_yet_enforced` warning appeared, and
only a `warned` key is served to the editor; `not_honoured` is a different code
on purpose, so the key stays `ignored` (or `honoured`) and the editor does not
start offering `taskCache` on every core task. The test
`a_not_honoured_warning_is_not_served` pins it. The only rows package #1 moved
are `io.kestra.plugin.core.flow.Parallel.onChildFailure` and
`io.kestra.plugin.core.flow.Dag.onChildFailure`, from `ignored` to `refused`:
rc13's schema has the key, the pinned Kestra source (`96893b589`) does not, so
it is an `unknown_property` error and the pin governs.

### Passed through unfiltered

* unions (`KvPurgeBehavior`, `FilesPurgeBehavior`, `ReusableInputsInput-2`)
  -- each member is a row of its own;
* `io.kestra.core.models.tasks.common.EncryptedString`, one shape of a
  SECRET input's `defaults`, which egret keeps as an opaque value;
* `java.lang.Void`, empty;
* `ValueOption` and the other definitions reachable only from a property
  that is no longer served (SELECT `values`, the *base 4*, Docker's runner
  internals) are pruned from the document with it.

### The type set and the deployment

Which gated types are offered is decided by the two publish gates
themselves, with the workspace's features **and the deployment's**
`workflow.plugin_configurations` and default runner (`routes::WorkflowState::scripts`):
a script type needs `scripts::gate::check_unrendered` to pass with the
default runner (a runner, and an `allowed-images` entry for it); a plugin
class needs `plugins::gate::check` (both features, a runner, its FQCN in
`allowed-types`). The cache is keyed by that outcome.

### Result

2117 properties over 115 rows: 1766 honoured, 1 warned, 243 ignored, 107 refused (counted from `property-treatment.json`, 2026-12-20, after KI-114 honoured `Flow.checks` (`warned`→`honoured`, one cell): `Flow` is now 17 honoured with only `quotas` warned; before that, 1765 honoured, 2 warned, 243 ignored, 107 refused (counted from `property-treatment.json`, 2026-12-02, after package #18e admitted the mariadb, redshift, vertica and druid JDBC dialects: nine new plugin rows, +9 rows and +287 properties in all, each new row's keys `honoured` or `refused` like the existing JDBC rows, none `ignored` or `warned`; before that, 1830 properties over 106 rows: 1514 honoured, 2 warned, 243 ignored, 71 refused (counted from `property-treatment.json`, 2026-12-01, after package #17d honoured `dependencies` on the two python rows (`io.kestra.plugin.scripts.python.{Commands,Script}`): `refused`→`honoured`, two cells in all, each row now 26 honoured and 10 refused; the other python keys stay `refused` by design, with a message; before that, 1512 honoured, 2 warned, 243 ignored, 73 refused, 2026-12-01, after package #17e honoured the legacy `runner` and `targetOS` on the four script rows (`io.kestra.plugin.scripts.{shell,python}.{Commands,Script}`): `refused`→`honoured`, eight cells in all, each of the four rows now 25 honoured; before that, 1504 honoured, 2 warned, 243 ignored, 81 refused, 2026-12-01, after package #16 enforced `MAX_DURATION` SLAs and lifted `Flow.sla` from `warned` to `honoured`: the only cell that moved, `Flow` is now 16 honoured with `quotas` still warned; before that, 1503 honoured, 3 warned, 243 ignored, 81 refused, 2026-11-30, after package #14b lifted `io.kestra.plugin.core.templating.TemplatedTask` from `refused` (`unknown_task_type`) to `honoured`: one new row, 13 honoured including `spec`, the *base 4* ignored, none refused; before that, 1813 properties over 105 rows: 1490 honoured, 3 warned, 239 ignored, 81 refused, after package #14a added the `io.kestra.plugin.core.execution.PurgeExecutions`, `io.kestra.plugin.core.storage.PurgeStorage` and `io.kestra.plugin.core.flow.PurgeFlows` rows: 22, 17 and 15 honoured, the *base 4* ignored, none refused; the per-row table is recounted from the file, which also adds six group-C rows (`Assert`, `Labels`, `OutputValues`, `SetVariables`, `UnsetVariables`, `PurgeLogs`) it had been missing; before that, 1747 properties over 102 rows: 1436 honoured, 3 warned, 227 ignored, 81 refused, 2026-11-29, after package #13b honoured `taskCache`: `ignored`→`honoured` on the 44 core-task and flowable rows and `refused`→`honoured` on the 13 script and JDBC-plugin rows, 57 rows in all; it follows `timeout`, so a flowable or `Exit`/`Labels`/`SetVariables`/`UnsetVariables` row reads it as `honoured` too while validation draws Kestra's own `runnable_property_on_non_runnable` warning there, and only the 29 runnable core tasks and the 13 script/plugin rows act on it; the per-row table is recounted from the file, which also corrects stale `ignored`/`refused` lists on the `Flow`, flowable and trigger rows; before that, 1379 honoured, 3 warned, 271 ignored, 94 refused, after package #13 honoured `warningOnRetry` (the three retry rows, `ignored`→`honoured`) and `logLevel` and `logToFile` (each `ignored`→`honoured` on the 44 core-task and flowable rows and `refused`→`honoured` on the 13 script and JDBC-plugin rows; both stay `ignored` on the five trigger rows, whose firing path is out of #13's scope); `taskCache` is unchanged (`ignored` on core tasks and flowables, `refused` on the 13), deferred to package #13b; the per-row table also recounts a pre-existing honoured drift on the flowable rows (end-hook and output keys added since those rows were last written); before that, 1262 honoured, 3 warned, 362 ignored, 120 refused, 2026-11-28, after package #12b moved `Subflow.scheduleDate` from `ignored` to `honoured`: a future instant parks the child and `claim::wake` starts it when due, and the `Lift::Deferred` variant, its only user gone, was removed; before that, 1261 honoured, 3 warned, 363 ignored, 120 refused, 2026-11-27, after package #12 Subflow parity moved `Subflow.labels`, `inheritLabels`, `revision` and `restartBehavior` from `ignored` to `honoured`; `scheduleDate` stays `ignored` and warned, package #12b; before that, 1257 honoured, 3 warned, 367 ignored, 120 refused, after package 11e lifted `io.kestra.plugin.core.trigger.ScheduleOnDates` and `io.kestra.plugin.core.http.Trigger`: two new rows, 12 and 17 honoured, 7 and 6 ignored (the base `assets`, `logLevel`, `logToFile`, `policyRefs`, `version`, `workerSelector`, plus `failOnTriggerError` on ScheduleOnDates), and `options`, `encryptBody` and `formData` refused on http.Trigger (the poll refuses each, `trigger::http_trigger::refusals`); `failOnTriggerError` is now `honoured` on http.Trigger, the polling trigger Kestra reads it for, and stays `ignored` on every other trigger; `allowConcurrent` is `honoured` on both; before that, 1702 properties over 100 rows: 1228 honoured, 3 warned, 354 ignored, 117 refused, 2026-11-26, after package 11d Task 3 fix round caught up `Schedule.stopAfter` (11b) and `Webhook.stopAfter` (11c) from `ignored` to `honoured` (the settle-time stop in `worker/stop_after.rs` has acted on them since those packages, a measurement gap); before that, 1226 honoured, 3 warned, 356 ignored, 117 refused, after package 11d Task 3 moved `Schedule.allowConcurrent` (the derived hold) and `Flow.stopAfter` (the settle-time stop) from `ignored` to `honoured`; `failOnTriggerError` stays `ignored` on every trigger because Kestra reads it only for worker/polling triggers egret lacks; before that, 1224 honoured, 3 warned, 358 ignored, 117 refused, after package 11c Task 4 implemented the synchronous Webhook response and moved `Webhook.wait`, `Webhook.returnOutputs`, `Webhook.responseContentType` and `Webhook.responseCode` from `refused` to `honoured`, and caught up `Webhook.labels` from `ignored` to `honoured` (its firing path has rendered them since Task 1, a measurement gap, exactly as `Schedule.labels`); before that, 1219 honoured, 3 warned, 359 ignored, 121 refused, 2026-11-26, after package 11c read `Webhook.when` at request time and moved it from `ignored` to `honoured`; before that, 1218 honoured, 3 warned, 360 ignored, 121 refused, 2026-11-26, after package 11b lifted `Schedule.when` from `refused` to `honoured` and marked `Schedule.labels` `honoured` (its firing path has rendered them since Task 1, so by the probe's definition it is read — `ignored` was a measurement gap); these totals also **correct** the running total, which had drifted from the committed file over earlier packages — this entry recounts it from the file; before that, 1212 honoured, 4 warned, 361 ignored, 125 refused, 2026-11-26, after package 11b lifted `Schedule.lateMaximumDelay` from `refused` to `honoured`; before that, 1211 honoured, 4 warned, 361 ignored, 126 refused, 2026-11-15, after package 7c modelled `Pause.onResume` and moved it from `ignored` to `honoured`; before that, 1210 honoured, 4 warned, 362 ignored, 126 refused, 2026-10-29, after package #6 Task A1 modelled `Loop.outputs` and `Loop.fetchType` and moved both from `ignored` to `honoured`; before that, 1208 honoured, 4 warned, 364 ignored, 126 refused, 2026-10-28, after package #4 Task C4 added the `io.kestra.plugin.core.http.Download` and `io.kestra.plugin.core.http.SseRequest` rows: 19 honoured each, the *base 7* ignored; before that, 1650 properties over 98 rows: 1170 honoured, 4 warned, 350 ignored, 126 refused, 2026-10-28, after package #4 Task C3 added the `io.kestra.plugin.core.http.Request` row: 17 honoured, the *base 7* ignored, and `encryptBody` refused, which egret refuses unless it is false (spec D4); before that, 1625 properties over 97 rows: 1153 honoured, 4 warned, 343 ignored, 125 refused, 2026-10-28, after inputs package A3 moved `JsonInput.jsonSchema` back to `ignored`, because no JSON Schema validator is in the dependency tree (spec D12); A5 then took `jsonSchema` out of `models::Input` so the served inputs stay exactly the keys `models::Input` keeps, which leaves every count unchanged; before that, 1154 honoured, 4 warned, 342 ignored, 125 refused, 2026-10-28, after inputs package A1 modelled the 24 input validation keys `validator`, `min`, `max`, `after`, `before`, `values`, `expression`, `allowCustomValue`, `isRadio`, `autoSelectFirst`, `jsonSchema` and moved them from `ignored` to `honoured`; before that, 1130 honoured, 4 warned, 366 ignored, 125 refused, 2026-10-27, after end hooks A2 moved `finally` on the flowables and `errors` on the three loop-like ones from `ignored` to `honoured` and `Pause.finally` to `refused`; before that, 1119 honoured, 4 warned, 378 ignored, 124 refused, 2026-10-26, after package #1 moved the two `onChildFailure` rows from `ignored` to `refused`; before that, 380 ignored and 122 refused, counted from `property-treatment.json`, 2026-10-25, after KI-121 measured the three retry rows' `warningOnRetry` `ignored`; the line said 1512 / 1051 / 335 before, counted 2026-10-17, while the committed file already held 1625 / 1122 / 377).

*base 4* = `assets`, `policyRefs`, `version`, `workerSelector`: `ignored` on core tasks and flowables, `refused` on script and plugin tasks. (These were the *base 7* until package #13 lifted `logLevel` and `logToFile` out of it and package #13b lifted `taskCache` — egret's `Task` model reads them now, so both are `honoured` on every task type; they stay `ignored` on triggers, whose firing path does not act on them.)

| Row | honoured | warned | ignored | refused |
|---|---|---|---|---|
| `Flow` | 17 | `quotas` | `deleted`, `draft`, `policyRefs`, `revision`, `updated`, `workerSelector` | — |
| `io.kestra.plugin.core.debug.Return` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.Assert` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.Exit` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.Fail` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.Labels` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.PurgeExecutions` | 22 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.SetVariables` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.execution.UnsetVariables` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.AllowFailure` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Dag` | 16 | — | *base 4* | `onChildFailure` |
| `io.kestra.plugin.core.flow.If` | 17 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Loop` | 20 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.LoopUntil` | 18 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Parallel` | 16 | — | *base 4* | `onChildFailure` |
| `io.kestra.plugin.core.flow.Pause` | 17 | — | *base 4* | `finally` |
| `io.kestra.plugin.core.flow.PurgeFlows` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Sequential` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Sleep` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Subflow` | 22 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.Switch` | 17 | — | *base 4* | — |
| `io.kestra.plugin.core.flow.WorkingDirectory` | 19 | — | *base 4* | — |
| `io.kestra.plugin.core.http.Download` | 22 | — | *base 4* | — |
| `io.kestra.plugin.core.http.Request` | 20 | — | *base 4* | `encryptBody` |
| `io.kestra.plugin.core.http.SseRequest` | 22 | — | *base 4* | — |
| `io.kestra.plugin.core.http.Trigger` | 17 | — | *base 4*, `logLevel`, `logToFile` | `encryptBody`, `formData`, `options` |
| `io.kestra.plugin.core.kv.Delete` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.kv.Get` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.kv.GetKeys` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.kv.PurgeKV` | 17 | — | *base 4* | — |
| `io.kestra.plugin.core.kv.Put` | 16 | — | *base 4* | — |
| `io.kestra.plugin.core.kv.Set` | 19 | — | *base 4* | — |
| `io.kestra.plugin.core.log.Log` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.log.PurgeLogs` | 21 | — | *base 4* | — |
| `io.kestra.plugin.core.namespace.DeleteFiles` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.namespace.DownloadFiles` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.namespace.PurgeFiles` | 17 | — | *base 4* | — |
| `io.kestra.plugin.core.namespace.UploadFiles` | 17 | — | *base 4* | — |
| `io.kestra.plugin.core.output.OutputValues` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.Concat` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.DeduplicateItems` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.Delete` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.FilterItems` | 16 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.PurgeCurrentExecutionFiles` | 12 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.PurgeStorage` | 17 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.Reverse` | 15 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.Size` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.Split` | 18 | — | *base 4* | — |
| `io.kestra.plugin.core.storage.Write` | 14 | — | *base 4* | — |
| `io.kestra.plugin.core.templating.TemplatedTask` | 13 | — | *base 4* | — |
| `io.kestra.plugin.core.trigger.Flow` | 13 | — | *base 4*, `allowConcurrent`, `failOnTriggerError`, `logLevel`, `logToFile` | — |
| `io.kestra.plugin.core.trigger.Schedule` | 14 | — | *base 4*, `failOnTriggerError`, `logLevel`, `logToFile` | — |
| `io.kestra.plugin.core.trigger.ScheduleOnDates` | 12 | — | *base 4*, `failOnTriggerError`, `logLevel`, `logToFile` | — |
| `io.kestra.plugin.core.trigger.Webhook` | 14 | — | *base 4*, `allowConcurrent`, `failOnTriggerError`, `logLevel`, `logToFile` | — |
| `io.kestra.plugin.scripts.python.Commands` | 26 | — | `warningOnStdErr` | *base 4*, `dependencyCacheEnabled`, `packageManager`, `pythonVersion`, `uvAutoInstallEnabled`, `uvInstallerSha256`, `uvInstallerVersion` |
| `io.kestra.plugin.scripts.python.Script` | 26 | — | `warningOnStdErr` | *base 4*, `dependencyCacheEnabled`, `packageManager`, `pythonVersion`, `uvAutoInstallEnabled`, `uvInstallerSha256`, `uvInstallerVersion` |
| `io.kestra.plugin.scripts.shell.Commands` | 25 | — | `warningOnStdErr` | *base 4* |
| `io.kestra.plugin.scripts.shell.Script` | 25 | — | `warningOnStdErr` | *base 4* |
| `kestra.io.kestra.plugin.jdbc.mysql.Batch` | 29 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.mysql.Queries` | 29 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.mysql.Query` | 28 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.postgresql.Batch` | 35 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.postgresql.CopyIn` | 37 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.postgresql.CopyOut` | 37 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.postgresql.Queries` | 34 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.postgresql.Query` | 33 | — | — | *base 4* |
| `kestra.io.kestra.plugin.jdbc.trino.Query` | 27 | — | — | *base 4* |
| `io.kestra.core.models.Label` | 2 | — | — | — |
| `io.kestra.core.models.flows.Concurrency` | 2 | — | — | — |
| `io.kestra.core.models.flows.DependsOn` | 2 | — | — | — |
| `io.kestra.core.models.flows.Output` | 6 | — | — | — |
| `io.kestra.core.models.flows.check.Check` | 4 | — | — | — |
| `io.kestra.core.models.flows.input.ArrayInput-2` | 9 | — | — | — |
| `io.kestra.core.models.flows.input.BoolInput-2` | 8 | — | — | — |
| `io.kestra.core.models.flows.input.DateInput-2` | 10 | — | — | — |
| `io.kestra.core.models.flows.input.DateTimeInput-2` | 10 | — | — | — |
| `io.kestra.core.models.flows.input.DurationInput-2` | 10 | — | — | — |
| `io.kestra.core.models.flows.input.EmailInput-2` | 8 | — | — | — |
| `io.kestra.core.models.flows.input.FileInput-2` | 9 | — | — | — |
| `io.kestra.core.models.flows.input.FloatInput-2` | 10 | — | — | — |
| `io.kestra.core.models.flows.input.FormInput-2` | 8 | — | `inputs` | — |
| `io.kestra.core.models.flows.input.IntInput-2` | 10 | — | — | — |
| `io.kestra.core.models.flows.input.IonInput-2` | 8 | — | — | — |
| `io.kestra.core.models.flows.input.JsonInput-2` | 8 | — | `jsonSchema` | — |
| `io.kestra.core.models.flows.input.MultiselectInput-2` | 13 | — | — | — |
| `io.kestra.core.models.flows.input.ReusableInputsInput-1` | 8 | — | `namespace`, `ref`, `revision` | — |
| `io.kestra.core.models.flows.input.SecretInput-2` | 9 | — | — | — |
| `io.kestra.core.models.flows.input.SelectInput-2` | 13 | — | — | — |
| `io.kestra.core.models.flows.input.StringInput-2` | 9 | — | — | — |
| `io.kestra.core.models.flows.input.TimeInput-2` | 10 | — | — | — |
| `io.kestra.core.models.flows.input.URIInput-2` | 8 | — | — | — |
| `io.kestra.core.models.flows.input.YamlInput-2` | 8 | — | — | — |
| `io.kestra.core.models.flows.quota.Quota` | 3 | — | — | — |
| `io.kestra.core.models.flows.sla.types.ExecutionAssertionSLA-2` | 5 | — | — | — |
| `io.kestra.core.models.flows.sla.types.MaxDurationSLA-2` | 5 | — | — | — |
| `io.kestra.core.models.tasks.NamespaceFiles` | 6 | — | — | — |
| `io.kestra.core.models.tasks.retrys.Constant-2` | 6 | — | — | — |
| `io.kestra.core.models.tasks.retrys.Exponential-2` | 8 | — | — | — |
| `io.kestra.core.models.tasks.retrys.Random-2` | 7 | — | — | — |
| `io.kestra.core.models.triggers.Window` | 7 | — | — | — |
| `io.kestra.plugin.core.flow.Dag-DagTask` | 2 | — | — | — |
| `io.kestra.plugin.core.flow.LoopUntil-CheckFrequency` | 3 | — | — | — |
| `io.kestra.plugin.core.kv.Key-2` | 2 | — | — | — |
| `io.kestra.plugin.core.kv.Version-2` | 3 | — | — | — |
| `io.kestra.plugin.core.namespace.Version-2` | 3 | — | — | — |
| `io.kestra.plugin.core.trigger.Flow-Dependency` | 5 | — | — | — |

**Refused at a later stage** (`refused_downstream`; parse and validate accept these):

| Row | Property or value | Site |
|---|---|---|
| `io.kestra.plugin.core.trigger.Schedule` | `timezone` = 38 of Kestra's Java short ids (`ACT`, `AET`, … `VST`) | `trigger::schedule::ScheduleTrigger::resolve` (`unknown timezone`) |
| `io.kestra.plugin.core.http.Trigger` | `options`, `encryptBody`, `formData` (any value) | `trigger::http_trigger::refusals` (never polled) |
| `io.kestra.plugin.core.trigger.Webhook` | `fetchType="STORE"` | `trigger::webhook::build_output` (409 at firing) |

**Refused enum values** (`refused_values`, removed from the served enum and named in its description): `Schedule.timezone`: 38 values; `Webhook.fetchType`: `STORE`.

## 3. `egret-task-schemas.json`

Hand-written, for what the export cannot describe:

* `egret.sql`, `egret.dataapi.call`, `egret.report.send` -- egret's own
  registry types. `mod.rs` adds Kestra's schemas of the base task properties
  (`id`, `type`, `description`, `retry`, `timeout`, `disabled`, `runIf`,
  `allowFailure`, `allowWarning`). `egret.sql`'s properties are its handler's
  struct; the other two have no handler on any deployment (package #4 spec
  D10 defers them), so each offers only the field publish resolves, and says
  so. They are never served (`runtime::served()` lacks them); their
  definitions are kept for the day a handler is wired. `egret.dataset.refresh`,
  `core.http` and `core.slack` had entries here until package #4 Task C6
  (2026-10-28) removed their registry rows; none of them is a measured row,
  so `property-treatment.json` did not change.
* `taskRunner` on the four script tasks: Kestra's definition offers
  `io.kestra.plugin.core.runner.Process` (refused by egret) and lacks
  Kubernetes (Enterprise-only in Kestra, implemented by egret), so it is
  replaced by the two runners and the properties egret implements on each
  (`scripts::DOCKER_IMPLEMENTED`, `scripts::KUBERNETES_IMPLEMENTED`).
  (Docker's `memory` sub-properties and `shmSize` / `killGracePeriod` are in
  the schema since package #17a; the census does not track nested runner
  properties, so it did not move.)

## 4. Plugin classes

Note: the catalog's `excluded` map records interface admissibility (not a flow or task property), so it is not a `property-treatment.json` cell, and #18c moves no census cell.

The eighteen `plugins/catalog.json` classes are served as `kestra.<FQCN>`. The
catalog decides which properties exist and which are required; Kestra's
definition gives their titles and descriptions; for any property whose `type`
or `enum` differs between the two, the catalog's schema is served
(W7a spec §7.1, *Precedence*). At 2.0.0-rc13 none differs: compared after
removing annotations, the only difference is how `retry`'s three subtypes are
wrapped.

## 5. The served shape of `required` (W7a Task 4)

Every served task and trigger type requires only `id` and `type` outright.
The rest of its required properties sit in `then.required`, behind
`if: { required: [type], properties: { type: { type: string } } }`
(`defer_required_to_type` in `mod.rs`). The documents it accepts are the
same: a type only matches when `type` is one of its string `const`s, and then
the guard holds.

The reason is the editor. `monaco-yaml`'s language service (yaml-language-server)
completes `type: |` from the best-scoring `oneOf` members only, and a missing
required property lowers a member's score. With the plain `required` list,
`type:` completion offered 10 of the 54 task spellings and 2 of the 6 trigger
spellings; with the guard it offers all of them, and "Missing property"
still appears once `type` has a value. The measurement drove `monaco-yaml`
5.5.1's own worker (`yaml.worker.js`) in Node against the served document;
the W7a Task 4 report has the script and both runs.

The plugin-host `RunContext` surface (for example `namespaceKv()`, #18a) is not tracked by `property-treatment.json`, which counts flow, task and trigger properties, so #18a moves no census cell. Likewise the plugin-host render surface (`ShimRunContext.render*`, #18b) is not tracked there either (`RunContext|ShimRunContext|plugin.host` has no hit in `property-treatment.json`), so #18b moves no census cell.

Everything else in the served document already works with that language
service: draft 2020-12, `$defs`, and `allOf` wrappers (it has no `$ref` with
sibling keywords; the language service would rewrite one into `allOf` itself).
