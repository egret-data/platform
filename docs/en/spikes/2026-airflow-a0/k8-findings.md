# K-8: scheduled builds in a write-audit-publish environment

Code reading only. No stack and no engine ran. Egret sources are at `8e322713c`; the dbt-trino
macros are those of dbt-trino 1.10.6 as installed in a local Egret dbt image.

## Question

What should a scheduled build write to in a WAP environment?

## Answer

**Keep the spec's default: refuse** a DAG that builds models in a WAP environment (option (a)).
Publishing from a run branch (option (c)) is not possible without new engine features.

**This is not only an Airflow question.** Read from the code, Egret's own scheduled jobs and dbt
pipeline steps already write into the published schema of a WAP environment, without an audit.

## How WAP works today

| Statement | Where |
|---|---|
| Release tables live in `<schema>__r<release number>` | `crates/egret-dbt/src/ci_guard.rs:88`, `wap_deploy.rs:83` |
| The build pod gets that name as dbt's target schema | `wap_build.rs:283` |
| A model sent to any other schema is refused before anything is built | `wap_build.rs:41` (`nodes_of`) |
| Phases are granting, writing, auditing, publishing, gc | `wap_deploy.rs:2` |
| Only the deployment's phase machine publishes: `CREATE OR REPLACE VIEW <schema>.<model>` over the release schema | `wap_deploy.rs:478-505`, `wap_adopt.rs:195-217` |
| A failed or skipped test stops before publishing | `wap_deploy.rs:456` |
| One worker drives one deployment (heartbeat claim) | `wap_deploy.rs:161-171` |
| The gate knows of another open deployment in the environment | `deploy_gate.rs:299-301` |

## What a scheduled run does in a WAP environment

| Statement | Where |
|---|---|
| A run's plan takes the environment's `target_schema`, the published one | `run_store.rs:814` |
| Both executors hand that schema to dbt | `job_runner.rs:1480`, `job_runner_engine.rs:410` |
| Neither creating, claiming nor running a job reads the `wap` column | `run_store.rs:279-340` and `869-900`; no `wap` reference in `run_store.rs`, and in `job_runner.rs` only the deployment driver (`718-747`) |
| Turning WAP on does not look at the environment's jobs or pipelines | `release_store.rs:829-920` |
| It runs as the same account as the deployment, which may write there | `run_store.rs:816`, `wap_deploy.rs:87` |

What dbt-trino then does with the published **view** that has the model's name:

| Model | Effect | Where (dbt-trino 1.10.6, `materializations/`) |
|---|---|---|
| `table` | builds a new table, renames the view away, renames the table into the published name, drops the view | `table.sql:53-70` |
| `incremental` | drops the view, then creates a table from the model's whole query | `incremental.sql:71-77` |

So readers get unaudited data, and the published name stops being a view.

Two writers: a job and a deployment share no lock. A run is limited per workspace, per pool and to
one per job (`run_store.rs:869-900`, `migrations/0259_dbt_job_runs.sql:41`); the deployment's claim
is on its own row (`wap_deploy.rs:161-171`). Two jobs of one environment can write the same model at
once.

## Three answers compared

| | (a) refuse | (b) write to the production tables | (c) run branch, audit, publish last |
|---|---|---|---|
| Readers | unchanged until a deployment | see unaudited data | see audited data only |
| A running deployment | unaffected | can collide with publishing; a later publish meets a table where it expects a view | needs a lock between run and deployment |
| Reruns | none to handle | repeat into live tables | a new branch per run; incremental models need the current data copied or rebuilt |
| Code needed | a gate requirement, and the same check for jobs and pipelines | none, it is today's behaviour, but it contradicts WAP | schema naming, guard grants, state per run, publish step, locking, garbage collection |

Why (c) needs new features:

- The only schema name the guard and the collector accept for WAP is `<schema>__r<n>`
  (`ci_guard.rs:72`, `ci_guard.rs:166`); there is no name for a run.
- References to physical schemas are kept per release and environment
  (`migrations/0268_dbt_wap.sql:28-35`, `wap_gc.rs:40-58`).
- Publishing is a private step of the deployment machine (`wap_deploy.rs:478-505`), and it ends by
  pinning a release (`wap_deploy.rs:599`).
- Each published view can point at a different release schema (`wap_adopt.rs:195`), so a run would
  have to read that map to find the current data of an incremental model.

A variant of (b), writing into the current release schema, avoids replacing the views but still
shows readers unaudited data.

## Does a direct write bypass the audit today?

**No test covers it.** `tests/wap.rs`, `tests/wap_deploy.rs` and `tests/wap_build.rs` drive
deployments only; none creates a job or a pipeline run in a WAP environment. The answer "yes, it
bypasses" rests on the code above and on the dbt-trino macros.

## What changes in the spec

Section 8.4, second bullet, new text:

> **Scheduled runs in a WAP environment** are refused [K-8]. A run writes to the environment's
> target schema, where the published names are views; dbt replaces such a view with a table, so the
> data is published without an audit. The deploy gate refuses a DAG that builds models in a WAP
> environment and says why. Publishing from a run branch would need run schemas, their grants and
> clean-up, a publish step outside deployments and a lock against them; it is not planned.

For the owner: Egret's current jobs and pipelines have the same gap. A fix (refuse or warn when a
job or pipeline meets a WAP environment) is separate from this spike.

## Not verified

- Nothing ran against Trino. The replacement of the view is read from the macros.
- That the next WAP publish fails with "table already exists" after a job replaced a view.
- StarRocks needs no case here: WAP is refused on it (`release_store.rs:807-825`).

## Left running

Nothing.
