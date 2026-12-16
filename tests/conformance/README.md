# Migration conformance suite

Harness for the R1.5 Airflow → Egret migration (plan section 7). It compares an Egret run with
golden results recorded from Airflow 3.4.1 + Cosmos 1.16.0 on the same engine and data. Nightly
runs never start Airflow; the harness guards that no Airflow container, process or pod exists.

`run.sh` provisions a fresh stack, applies the project's `egret/pipeline.yaml`, runs the scenario,
collects nodes, assets and tables into `out/<project>/actual/`, compares them with `golden/` and
writes the report. It tears the stack down on every path, including after a failure.

## Run

```sh
tests/conformance/run.sh <project>       # provision -> scenario -> compare -> report
tests/conformance/run.sh --help
tests/conformance/lib/tests/run-tests.sh # compare fixture tests (or: make -C tests/conformance test)
```

Steps (each lives in `lib/`):

1. `golden` — `golden/{tables,nodes,assets}.json` must exist and be non-empty before anything is
   started. Otherwise exit 2 with a message that says how to record it. Never a pass on empty.
2. `guard` — asserts no Airflow container (`docker ps -a`), process (`ps`), or pod (`kubectl get pods -A`)
   has `airflow` in its name. Failure exits 4.
3. `provision` — runs `CONFORMANCE_PROVISION_CMD` (default `lib/stack up`) under
   `CONFORMANCE_PROVISION_TIMEOUT` (1800 s). Every run gets its own `CONFORMANCE_STACK` and
   `CONFORMANCE_SCHEMA_PREFIX` (project slug + pid), so two projects that use the same schema name
   in their pipelines never share a container, volume or table. A provision error or timeout is
   exit 5, never a skip.
4. `scenario` — for each step of `scenario.yaml`, runs `CONFORMANCE_STEP_CMD` (default `lib/drive step`,
   sees `CONFORMANCE_STEP_ID` / `CONFORMANCE_STEP_ACTION`) under the step's `timeout_s` (default
   `CONFORMANCE_STEP_TIMEOUT`, 600 s). A failed or timed-out step stops the scenario, is recorded in
   `steps.tsv` as `scenario:<id>` and gives exit 5. Then `CONFORMANCE_COLLECT_CMD` (default
   `lib/drive collect`) writes `actual/{tables,nodes,assets}.json`.
5. `compare` — `lib/compare` (Python stdlib, no extra dependency): exits 0 on match, 1 on any
   mismatch, 2 on usage/input error.
6. `report` — `lib/report` writes `out/<project>/report.md` (markdown). `out/` is git-ignored.
7. `teardown` — `CONFORMANCE_TEARDOWN_CMD` (default `lib/stack down`) from an EXIT trap, once
   provisioning has started, whatever the exit code is. A failed teardown turns a green run into exit 6
   and never hides a red one.

Exit codes for `run.sh`: `0` match, `1` mismatch, `2` usage/input error (including a missing or empty
golden), `3` not provisioned, `4` Airflow guard failed, `5` provision or a scenario step failed or
timed out, `6` teardown failed.

## Project layout

```text
tests/conformance/
  run.sh
  lib/                 guard, provision, scenario, compare, report, tests/
  projects/<project>/
    source.lock        pinned Git URL + commit of the Airflow project
    airflow/           original DAGs
    egret/             pipelines written by hand following the G0 guide
    scenario.yaml      scenario description + ignored columns
    golden/            tables.json, nodes.json, assets.json
  out/<project>/       actual/ + compare.json + steps.tsv + report.md (git-ignored)
```

`golden/<project>/` at the conformance root is also accepted (and `CONFORMANCE_GOLDEN_DIR`
overrides either); plan section 7 keeps `golden/` inside the project.

Actual results are written to `out/<project>/actual/{tables,nodes,assets}.json`.

## Golden format

`golden/tables.json` — object keyed by table name:

```json
{
  "orders": { "rows": 2, "checksum": "<64-char sha256 hex>" }
}
```

Checksum is order-independent: for each row (a JSON object), drop the columns listed under
`ignored_columns` in `scenario.yaml`, serialise with sorted keys and compact separators
(`{"amount":10,"id":1}`), sort the rows lexicographically, then SHA-256 the UTF-8 lines each
followed by `\n`. Actual `tables.json` has the same table keys but maps each table to its rows:

```json
{
  "orders": [
    { "id": 1, "amount": 10, "updated_at": "2026-01-01T00:00:00Z" }
  ]
}
```

`golden/nodes.json` (and actual `nodes.json`) — object keyed by node id, value is the outcome
`success`, `fail` or `skip`:

```json
{ "model.jaffle_shop.stg_customers": "success" }
```

`golden/assets.json` (and actual `assets.json`) — array of emitted asset event objects (compared
as an order-independent multiset; missing or unexpected events fail):

```json
[ { "asset": "mart.customers", "event": "published" } ]
```

`scenario.yaml` contract (matches the `basic_cosmos_dag` project):

- Valid top-level keys: **`name`**, **`engine`**, **`dbt_version`**, **`steps`**, **`ignored_columns`**.
  Any other top-level key (for example `compare:`) is rejected by the parser with an error.
- `ignored_columns` is a map from table name to the list of non-deterministic columns to drop
  before checksumming. `ignored_columns: {}` is valid when every column is deterministic.
- `compare` only parses/validates `ignored_columns`; the other valid keys describe the scenario
  and are ignored by compare.

```yaml
name: basic_cosmos_dag
engine: trino
dbt_version: "1.10"
steps:
  - id: run_once
    action: run
ignored_columns:
  raw.orders:
    - updated_at
    - _ingested_at
  mart.customers: [updated_at]
```

Golden must not be empty: `golden/tables.json`, `golden/nodes.json` and `golden/assets.json` must
each have at least one entry/event (`{ }`, `{ }`, `[]` fail with `compare: error: empty golden`).

## Tests

`lib/tests/run-tests.sh` uses the small fixture in `lib/tests/fixtures/` and checks `lib/compare` and
`lib/report`: match, reordered rows, ignored columns, row-count and checksum mismatch, duplicate
rows, missing/extra table, node and asset event, empty golden, unknown scenario key, report output.

`lib/tests/run-harness-tests.sh` runs `run.sh` itself in a sandbox with fake provision, step and
collect commands (no Docker, no Egret): match, a diff, reordered rows (pass), an extra asset (diff),
missing and empty golden (no stack started), a step timeout and a failing step (named in
`steps.tsv`), a provision error and timeout, teardown after each failure, a failing teardown, the
Airflow guard, `--record-golden`, and two concurrent projects with the same schema name.

`lib/tests/mutate.sh` breaks a copy of the harness in 16 places and requires both test files to go
red for each one (`make -C tests/conformance mutate`). `make -C tests/conformance test` runs both
test files.

## Recording golden (described only; Airflow is not installed)

Golden is recorded once per pin by running the project on **Airflow 3.4.1 + Cosmos 1.16.0**
against the same engine and data, in a reviewed PR:

```sh
make golden PROJECT=<project>
```

That target is only a placeholder for now (exits 3): it needs an Airflow environment and the
project's pinned `source.lock`, and must write `golden/tables.json`, `golden/nodes.json`,
`golden/assets.json` in the format above. Normal conformance runs never invoke Airflow.

## CI

`.github/workflows/conformance.yml` runs on `workflow_dispatch` and on pull requests labelled
`run-conformance`, on the self-hosted runner (`egret-local`), matrixed by project, and uploads
`out/<project>/report.md` as an artifact. There is **no nightly schedule yet**; it will be added
in PR 19 when the suite is green (to avoid a red run occupying the runner every night).

## TODO / known gaps

- `guard` checks Docker containers, host processes and Kubernetes pods only; it does **not** yet
  check for an Airflow metadata database (plan section 7) — TODO.
- Nightly schedule is intentionally deferred to PR 19.
- `provision` and `scenario` are placeholders (`not provisioned`, exit 3) until wired to existing
  repo stacks; `make golden` is a placeholder until Airflow 3.4.1 + Cosmos 1.16.0 is installed.
