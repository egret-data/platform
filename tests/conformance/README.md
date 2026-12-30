# Migration conformance suite

Harness for the R1.5 Airflow → Egret migration (plan section 7). It compares an Egret run with
golden results recorded from Airflow 3.4.1 + Cosmos 1.16.1 on the same engine and data. Nightly
runs never start Airflow; the harness guards that no Airflow container, process or pod exists.
Every golden carries `golden/provenance.json` (recorder, versions, image digest, DAG runs, time)
and `lib/compare` refuses a golden whose recorder is not `airflow` (for example Egret's own run).

`run.sh` provisions a fresh stack, applies the project's `egret/pipeline.yaml`, runs the scenario,
collects nodes, assets and tables into `out/<project>/actual/`, compares them with `golden/` and
writes the report. It tears the stack down on every path, including after a failure.

## Requirements

Docker (Compose v2) and the demo images built by `just demo-up-build` on this machine:
`egret-demo-egret-dbt:dev`, `egret-demo-githost-stub:dev`, `egret-demo-trino-tls:dev` (plus
`postgres:16` and the pinned `trinodb/trino` image). The CI build step gets them without starting
the stack with `tests/conformance/ci-build-images.sh <project>`, which pulls the base image pins
from `lib/stack base-images` and runs the same Compose build as `just demo-up-build` for only
`egret`, `trino-tls` and `githost-stub` (the egret image comes from the checked-out commit; layer
and cargo-target caches stay in the daemon). The images are overridable with
`CONFORMANCE_EGRET_IMAGE`, `CONFORMANCE_GITHOST_IMAGE`, `CONFORMANCE_TRINO_TLS_IMAGE`,
`CONFORMANCE_TRINO_IMAGE` and `CONFORMANCE_POSTGRES_IMAGE`; `CONFORMANCE_STACK_TIMEOUT` (600 s)
bounds the health wait.


## Run

```sh
tests/conformance/run.sh <project>       # provision -> scenario -> compare -> report
tests/conformance/run.sh --help
tests/conformance/lib/tests/run-tests.sh # compare fixture tests (or: make -C tests/conformance test)
```

Steps (each lives in `lib/`):

1. `golden` — `golden/{tables,nodes,assets}.json` must exist and be non-empty before anything is
   started. Otherwise exit 2 with a message that says how to record it. Never a pass on empty;
   an empty `assets.json` is allowed only when `scenario.yaml` declares `expect_assets: false`.
   A sentinel golden (`__sentinel__` keys meaning "not recorded yet") is refused before any stack
   starts with exit 7 and `golden not recorded yet` — distinct from exit 1 for a real mismatch.
2. `guard` — `assert_airflow_mode <absent|expected>` checks Airflow containers (`docker ps -a`),
   processes (`ps`) and pods (`kubectl get pods -A`). The Egret-engine run uses `absent` (the
   default until A9; `CONFORMANCE_AIRFLOW_MODE` overrides it): no Airflow may exist, else exit 4.
   The golden recorder passes `expected` after recording: Airflow must have really run, else
   exit 4. Both directions are covered in `run-harness-tests.sh`.
3. `provision` — `lib/stack up` starts a throw-away Docker Compose project (Postgres, Trino and its
   TLS front, the git host stub, Egret with `job_executor=process` and dbt 1.10) and waits for
   every health check. A project may carry its `dbt/` tree (a permissively licensed source copied
   verbatim) or be lock-only: `source.lock` names `repository`, a full 40-character `commit` SHA
   and `dbt_project` (plus an optional `dag` path for the golden recorder); `lib/source` checks that pin before any container starts, clones the
   repository into `out/<project>/source/`, checks out that exact commit (a moved upstream HEAD
   does not change the run) and seeds the git host from it. A missing or malformed field, or a
   commit not reachable in the repository, exits 3 before any stack; a clone/checkout failure
   exits 5 naming the `source` step. `lib/stack down` removes the containers, network **and
   volumes**. Every run gets its own `CONFORMANCE_STACK` and `CONFORMANCE_SCHEMA_PREFIX` (project
   slug + pid), so two projects that use the same schema name in their pipelines never share a
   container, volume or table. Nothing binds a fixed host port: Compose picks a free port and
   `lib/stack` reads it back into `out/<project>/stack/stack.env`. A stack left by a crashed run
   (the same label, a dead pid) is removed by `lib/stack up`; a live parallel run is never
   touched. The sweep uses the same lowercase project slug as the stack name and matches
   `egretconf-<slug>-<pid>` exactly, so a project name that merely prefixes another (`basic` vs
   `basic-cosmos-dag`) or another project's stack is kept. A pid owned by another user is treated
   as alive (`ps` confirms what `kill -0` reports as EPERM) and its stack is kept too. A provision
   error or timeout is exit 5, never a skip.
4. `scenario` — for each step of `scenario.yaml`, runs `lib/drive step` (sees
   `CONFORMANCE_STEP_ID` / `CONFORMANCE_STEP_ACTION` / `CONFORMANCE_STEP_SELECT`) under the
   step's `timeout_s` (default `CONFORMANCE_STEP_TIMEOUT`, 600 s). `seed` runs `dbt seed`, `run`
   runs `dbt build`, both as a dbt job on a staging environment; an optional step `select`
   becomes `--select <selector>` (one selector token). The driver polls the run until it is
   terminal and a failed run fails the step. Then `lib/drive collect` writes
   `actual/{tables,nodes,assets}.json` (`nodes` from the run's `run_results.json`, `tables` from
   every non-system schema of the engine catalog — `information_schema`, `_statistics_` and `sys`
   are excluded on StarRocks too — `assets` are `[]` for a project without `publish_assets`). A
   failed or timed-out step stops the scenario, is recorded in `steps.tsv` as `scenario:<id>` and
   gives exit 5.

5. `compare` — `lib/compare` (Python stdlib, no extra dependency): exits 0 on match, 1 on any
   mismatch, 2 on usage/input error.
6. `report` — `lib/report` writes `out/<project>/report.md` (markdown). `out/` is git-ignored.
7. `teardown` — `CONFORMANCE_TEARDOWN_CMD` (default `lib/stack down`) from an EXIT trap, once
   provisioning has started, whatever the exit code is. A failed teardown turns a green run into exit 6
   and never hides a red one. The final report is written on every exit path, including
   `CONFORMANCE_KEEP_STACK=1` (which records the skipped teardown and leaves the stack up).

Exit codes for `run.sh`: `0` match, `1` mismatch, `2` usage/input error (including a missing or empty
golden), `3` not provisioned, `4` Airflow guard failed, `5` provision or a scenario step failed or
timed out, `6` teardown failed, `7` golden is only the "not recorded yet" sentinel.

## Project layout

```text
tests/conformance/
  run.sh
  lib/                 guard, provision, scenario, compare, report, tests/
  projects/<project>/
    source.lock        pinned Git URL + commit of the Airflow project
    airflow/           original DAGs (only when the source licence allows copying)
    dbt/               the dbt project copied verbatim (only when the licence allows copying)
    egret/             pipelines written by hand following the G0 guide
                       (pipeline.yaml, or pipelines/*.yml for several pipelines)
    scenario.yaml      scenario description + ignored columns
    golden/            tables.json, nodes.json, assets.json, provenance.json
  out/<project>/       actual/ + compare.json + steps.tsv + report.md (git-ignored)
  out/<project>/stack/ docker-compose.yml, seed/, stack.env, stack.log (git-ignored)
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

`golden/provenance.json` — how the golden was recorded. `lib/compare` requires it, refuses a
`recorder` other than `airflow`, and requires a `sha256:` image digest and at least one DAG run:

```json
{
  "recorder": "airflow",
  "airflow": "3.4.1",
  "cosmos": "1.16.1",
  "image_id": "sha256:<64 hex>",
  "dag_runs": ["<dag_id>:<run_id>"],
  "recorded_at": "2026-12-30T00:00:00Z"
}
```

`lib/golden` writes it beside the three result files; `lib/tests/test_golden_provenance.py` checks
every project's provenance and the compare refusals.

`golden/assets.json` (and actual `assets.json`) — array of emitted asset event objects (compared
as an order-independent multiset; missing or unexpected events fail):

```json
[ { "asset": "mart.customers", "event": "published" } ]
```

Asset-flow projects may add fields (`partition`, `occurrence`) and pipeline events to asset events;
`g2_dataset_conditions` records producer publications and consumer runs, and `nodes.json` carries
pipeline runs (`<pipeline>@<partition>#<occurrence>`) plus consumer step observations
(`consumer_step.<step id>`).

`scenario.yaml` contract (matches the `basic_cosmos_dag` project):

- Valid top-level keys: **`name`**, **`engine`**, **`dbt_version`**, **`steps`**, **`ignored_columns`**,
  **`expect_assets`**. Any other top-level key (for example `compare:`) is rejected by the parser
  with an error. A step may carry an optional `select` key; `lib/drive` appends `--select <select>`
  to `dbt seed` / `dbt build` for that step (one selector token accepted by the dbt job step
  allowlist).
- `ignored_columns` is a map from table name to the list of non-deterministic columns to drop
  before checksumming. `ignored_columns: {}` is valid when every column is deterministic.
- `expect_assets: false` allows an empty golden `assets.json` (`[]`) **and** skips the assets section
  on both sides (the recorder still writes golden events faithfully). The report/compare output
  prints `assets: SKIPPED (expect_assets: false — see GUIDE_GAPS gap 7)` and the exit code is decided
  by tables + nodes only. Without it (true or absent), missing or unexpected asset events are a diff
  (exit 1), and an empty `assets.json` golden exits 2.
- `compare` only parses/validates `ignored_columns` and `expect_assets`; the other valid keys
  describe the scenario and are ignored by compare.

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

Step actions: `seed` and `run` drive dbt jobs; `produce` runs a named pipeline (`target`) for a
`partition` and waits for its success and optional `asset` publication; `consumer` waits (bounded
by `timeout_s`), settles for `settle_s` (default 2 s), then records whether the consumer pipeline
(`target`) has `expect_runs` runs for the partition. `expect_runs: 0` never waits for a run: a run
that appears becomes a failed `consumer_step.<id>` node so `compare` reports it (exit 1). A
positive expectation that times out fails the step (exit 5, named `scenario:<id>`).

`g2_dataset_conditions` uses `produce`/`consumer` for Airflow Dataset `&`/`|` vs Egret asset
conditions. Its `golden/` was recorded from plain Airflow with the multi-DAG recorder (see its
`golden/README.md`); the recorded result matches the earlier sentinel golden.

Golden must not be empty: `golden/tables.json`, `golden/nodes.json` and `golden/assets.json` must
each have at least one entry/event (`{ }`, `{ }`, `[]` fail with `compare: error: empty golden`),
except `assets.json` may be `[]` when the scenario sets `expect_assets: false`.

## Tests

`lib/tests/run-tests.sh` uses the small fixture in `lib/tests/fixtures/` and checks `lib/compare` and
`lib/report`: match, reordered rows, ignored columns, row-count and checksum mismatch, duplicate
rows, missing/extra table, node and asset event, empty golden, unknown scenario key, report output.

`lib/tests/run-harness-tests.sh` runs `run.sh` itself in a sandbox with fake provision, step and
collect commands (no Docker, no Egret): match, a diff, reordered rows (pass), an extra asset (diff),
missing and empty golden (no stack started), a step timeout and a failing step (named in
`steps.tsv`), a consumer step that expects no run but a run appears (diff, exit 1), a consumer wait
step timeout (exit 5, named step), a provision error and timeout, teardown after each failure, a
failing teardown, the Airflow guard, `--record-golden`, two concurrent projects with the same
schema name, and `CONFORMANCE_KEEP_STACK=1` writing the final report on success and on a failed
step while leaving the stack up.

`lib/tests/run-stack-drive-tests.sh` covers the real drivers without Docker or Egret: a fake
`docker` checks the compose file (one project per run, no fixed host port, conformance label,
`down -v`, and the g2 project's compose identical to the Trino default), the empty git-host
certificate guard, the missing-image guard and the stale-stack sweep (dead pid swept; live pid,
foreign prefix, prefix-of-prefix and mixed-case project kept or swept correctly), `base-images`
and `ci-build-images.sh` (the project's engine image pin, only base images pulled, only the
conformance services built, never `up`); a local git
fixture covers lock-only cloning (pinned SHA kept after upstream HEAD moved, runtime overlay,
missing / malformed / unreachable pin exit 3 before any stack, clone failure exit 5 naming
`source`); `lib/tests/test_drive.py` checks the driver's decisions (a terminal `error` fails the
step, unknown actions are refused, scenario selectors become `--select`, nodes come from
`run_results.json`, `collect` writes tables as rows across schemas, StarRocks collect scans every
non-system schema and refuses a duplicate table name across schemas, consumer observation mismatch
and timeout, asset-flow collect, the database-create payload carries the non-empty pinned
`tls_cert`, the JWT integration properties have all four fields with
`principal_field=preferred_username`, and the FE bootstrap sets the integration,
`authentication_chain` and the run-as user/grants). The harness tests stub `docker`, `ps` and
`kubectl` in each sandbox, so a real Airflow container on the host cannot turn them into exit 4.
`lib/tests/test_g2_project.py` checks the consumer pipeline condition truth table, the four
scenario outcomes and sentinel-golden compare (including the unexpected-run mismatch). Both Python
tests run under `timeout 60`, and fake clients stop after 1000 polls so a missing deadline fails
fast instead of looping.

`lib/tests/run-golden-tests.sh` covers `lib/golden` with fake stack, Airflow and Trino (no Docker):
a matching recording in golden format with ignored columns dropped, provenance.json written (and
left untouched on failure), a failed or timed-out DAG run leaving existing golden untouched, a
collect failure partway leaving no half-written golden, and no staging leftovers. It also runs
`test_golden_flow.py` (asset-flow recording: producers triggered in scenario order, consumer runs
observed as Airflow actually schedules them, and a no-reset Airflow result recorded instead of the
expected one) and `test_airflow_driver.py` (DAG adaptation, the 6 GB `mem_limit`, the Cosmos
1.16.1 image, `macro.<task_id>` nodes for run-operation DAGs, subcommand arguments).

`lib/tests/run-stack-drive-tests.sh` also runs `test_golden_provenance.py`: every project names
Airflow as recorder with Airflow 3.4.1, Cosmos 1.16.1, a sha256 image id, run ids and a timestamp;
`g2_dataset_conditions` lists producers a, b, c and exactly two consumer runs; compare refuses a
golden recorded by Egret, one without provenance, one without a sha256 image id and one with no
DAG runs.

`lib/tests/mutate.sh` breaks a copy of the harness in 84 places (including three G2 mutations:
collect dropping the consumer-step observation, `any` replaced by `all` in the consumer condition,
and the consumer step ignoring a run when none is expected, three L follow-up mutations:
system schemas listed on StarRocks, the keep-stack path skipping the final report, and StarRocks
duplicate table names allowed, and four CI image-build mutations: base-images disabled or listing
built images, and the build step skipping compose or its image pulls) and requires the test files to go red
for each one (`make -C tests/conformance mutate`). It caps itself to 4G (re-exec under a systemd
scope, or `ulimit -v`) and wraps each test script in a 120 s timeout; a test timeout is reported as
`TIMEOUT`, never counted as a killed mutation. `mutate.sh --batch N/M` runs one slice of the list
(for example `--batch 1/4`), so each invocation stays under a 300 s cap; `make -C tests/conformance
mutate` runs `MUTATE_BATCHES=8` batches. `make -C tests/conformance test` runs all four test files.

## Engines

`scenario.yaml`'s top-level `engine:` selects the stack and the driver's setup. Unknown values
are exit 2 before any stack starts; a scenario without the key is Trino.

- **Trino** (default, `basic_cosmos_dag`): unchanged stack (Trino and its TLS front, Postgres,
  git host stub, Egret). No StarRocks container is provisioned.
- **StarRocks** (`starrocks_jaffle_shop`): `lib/stack` starts one all-in-one container from
  egret's patched image (`ghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2@sha256:36ea4228...`,
  from `deploy/docker-compose.dev.yml` on main; never an upstream image, overridable with
  `CONFORMANCE_STARROCKS_IMAGE`), health-gated (`depends_on: condition: service_healthy` plus
  `compose up --wait`), with TLS enabled on the MySQL query port from a generated self-signed
  certificate mounted into FE conf (the connection pins it as `tls_cert`). No fixed host ports are
  published; `lib/drive` queries StarRocks through `docker compose exec`. The stack sets
  `EGRET_CATALOG__PUBLIC_URL=http://egret:8080` so the engine JWT issuer and JWKS URL are
  reachable from the StarRocks container.
  `lib/drive` registers the FE through Egret's external-engine API
  (`POST /api/control-plane/engines/external`, type `starrocks`), creates the workspace connection
  as `engine: starrocks` with the pinned certificate, configures the FE's `authentication_jwt`
  security integration (`egret_oidc`, `authentication_chain=native,egret_oidc`) and the
  environment's run-as principal user/grants, then runs `dbt seed` and `dbt build` as jobs.
  The conformance stack needs an Egret image built after G7a with `dbt-starrocks==1.12.3`; the
  local `egret-demo-egret-dbt:dev` image is overridable with `CONFORMANCE_EGRET_IMAGE`.

## Recording golden

Golden is recorded once per pin by running the project on **Airflow 3.4.1 + Cosmos 1.16.1** and
dbt-core 1.10.23 with dbt-trino 1.10.6 or dbt-starrocks 1.12.3 against the same engine and data,
in a reviewed PR:

```sh
make golden PROJECT=<project>
tests/conformance/run.sh --record-golden <project>
```

`lib/golden` (started only by `--record-golden`; normal runs and the nightly guard never start
Airflow) provisions the stack through `lib/stack`, then `lib/airflow` builds the pinned image
from `lib/airflow.Dockerfile` if missing (override with `CONFORMANCE_AIRFLOW_IMAGE`; the Airflow
service has a 6 GB `mem_limit`) and adds an Airflow service in the same Docker Compose project
(`out/<project>/stack/airflow-compose.yml`), so Cosmos runs against the same engine service
(Trino or StarRocks; the overlay depends on the project's engine). The project's `airflow/` DAGs
are copied and adapted for recording: every Cosmos `ProfileConfig(profile_mapping=...)` uses
`profiles.yml` targeting the stack's engine (Trino, or StarRocks with the FE certificate pinned),
every `ProjectConfig(...)` points at the dbt project in the container, and each DAG's schedule is
set to `None` so the scheduler does not race the manual triggers. A lock-only project (no
committed `dbt/` or `airflow/`) is copied from the pinned checkout under `out/<project>/source/`:
`source.lock`'s `dag` path names the DAG, helper packages are copied alongside it, the dbt 1.10
compatibility overlay is applied to the clone copy, and the dbt manifest is built before Airflow
starts when the DAG uses one. Scenario step `select` values narrow the recording to the same
subset as the Egret run: seed selections run `dbt seed --select ...` first, run selections replace
the DAG's Cosmos `render_config`/`RenderConfig` select list.

For a project whose scenario uses `produce`/`consumer` steps (`g2_dataset_conditions`), the
recorder loads all of its DAGs, triggers the producer DAGs in scenario order with the step's
partition as the logical date, and after each consumer step records how many new consumer DAG
runs Airflow actually created (Airflow's Dataset events are not partitioned, so each new run is
attributed to the partition of the consumer step that observed it). A mismatching expectation is
recorded as a `fail` node: the golden is what plain Airflow did. For a run-operation DAG
(`example_cosmos_cleanup_dag`) the task maps to a `macro.<task_id>` node. For a single-DAG
project it triggers once (with a logical date when a subset is pinned), polls until success with
`CONFORMANCE_DAG_TIMEOUT` (900 s), then collects:

- `tables.json` in a fixed recording schema `conf_<slug>_golden` (ignored columns from
  `scenario.yaml` dropped), so checksums and asset URIs are deterministic across recordings:
  from Trino across every non-system schema (including custom schemas), or from StarRocks through
  the stack's mysql port with typed rows;
- `nodes.json` by mapping Airflow task states onto dbt unique ids from the project manifest;
- `assets.json` from Airflow `asset_event` rows for the run (sorted; no timestamps or run ids);
- `provenance.json`: `recorder: airflow`, the Airflow and Cosmos versions read from the running
  container, the image digest (`docker image inspect`), the DAG runs (`<dag_id>:<run_id>`) and
  `recorded_at` (UTC).

All four files are staged in `out/` first and moved into `golden/` only after collect succeeds; a
failed or timed-out DAG run or collect error exits non-zero and leaves existing golden untouched.
After a successful recording `run.sh` asserts `assert_airflow_mode expected`: a recorder that
claims success without an Airflow container/process/pod exits 4.
`CONFORMANCE_KEEP_STACK=1` leaves the stack up on exit for debugging; the final report is still
written (recording the skipped teardown). Teardown always runs otherwise, including the Airflow
overlay (`down -v`). Normal conformance runs never invoke Airflow.

## CI

`.github/workflows/conformance.yml` runs nightly, on `workflow_dispatch` and on pull requests
labelled `run-conformance`, on the self-hosted runner (`egret-local`), matrixed by project, and
uploads `out/<project>/report.md` as an artifact. Before the harness runs it executes
`ci-build-images.sh` for the matrix project: the runner's Docker daemon keeps the built
`egret-demo-*` images and BuildKit caches between runs, and the egret image is rebuilt from the
checked-out commit (cargo jobs capped for the runner's memory limit). After the harness, also on
failure, the workflow removes dangling images and prunes the BuildKit cache down to 20 GB; tagged
base images and volumes are left alone.

`demo_dwh` is **not** in the matrix/nightly: its upstream repository is private (`license: null`,
anonymous clone refused) and the workflow checks out with `persist-credentials: false`, so adding
it without a deploy key/token fails at the `source` step with exit 5. Its golden is recorded
(2026-12-20) and local runs pass on the Trino stack.

## TODO / known gaps

- `guard` checks Docker containers, host processes and Kubernetes pods only; it does **not** yet
  check for an Airflow metadata database (plan section 7) — TODO.
- Nightly schedule is intentionally deferred to PR 19.
- `run` goes through a dbt **job** (`dbt build` on a staging environment); `produce`/`consumer`
  use the release → deploy → pipeline run path on the staging environment, whose default
  promotion policy auto-activates (no approval needed). `full_refresh` is a no-op on the fresh
  schema each run creates.
- `basic_cosmos_dag` records 5 Airflow Asset events emitted automatically by Cosmos 1.16 for its
  models even without dbt outlets; the Egret pipeline has no `publish_assets`. The project sets
  `expect_assets: false`, so compare skips the assets section on both sides and the run passes on
  tables + nodes (see `projects/basic_cosmos_dag/egret/GUIDE_GAPS.md` gap 7). `demo_dwh` and
  `starrocks_jaffle_shop` use the same mode for the same reason.

## Re-recording `basic_cosmos_dag`

Golden is pinned to Airflow 3.4.1 + Cosmos 1.16.1 + dbt-core 1.10.23 + dbt-trino 1.10.6; re-record
in a reviewed PR only when the pin or the dbt project changes:

```sh
# remove the cached pinned image first to also exercise the on-demand build
docker image rm egret-conformance-airflow:3.4.1-cosmos1.16.1-dbt1.10
make -C tests/conformance golden PROJECT=basic_cosmos_dag
git diff --stat tests/conformance/projects/basic_cosmos_dag/golden/
git diff --exit-code tests/conformance/projects/basic_cosmos_dag/golden/  # determinism check
```

`lib/airflow` builds `lib/airflow.Dockerfile` into the pinned image on first use, runs the DAG once
in the throw-away stack and stages all three files before publishing. Tables come from Trino in the
fixed schema `conf_basic_cosmos_dag_golden` with ignored columns dropped; nodes and asset events are
sorted with no timestamps or run ids, so two consecutive recordings diff clean. To verify
determinism, re-record once more and run `git diff --exit-code` on `golden/` (expect no diff), then
run `tests/conformance/run.sh basic_cosmos_dag` and expect exit 0 with
`assets: SKIPPED (expect_assets: false — see GUIDE_GAPS gap 7)`.
