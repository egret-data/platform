# demo_dwh — conformance project

Pinned from [github.com/viethqb/demo-dwh](https://github.com/viethqb/demo-dwh), a securities
data warehouse orchestrated by Airflow + Cosmos. **The upstream repository has no licence**, so
nothing from it is copied into this repo: only this project's `source.lock`, `scenario.yaml`,
`egret/` config and these notes are tracked. `lib/stack` clones the repository at the commit in
`source.lock` into `out/demo_dwh/source/` at run time, checks out that commit (a moved upstream
HEAD does not change the run) and seeds the throw-away git host from it.

## Pin and subset

`source.lock` pins commit `fe9bcd7274f67f9e7d98c134c9f3d6f03367b2f1`. That is the last commit
of demo-dwh's Trino + Iceberg + Lakekeeper era; upstream `main` has since switched the warehouse
to StarRocks (`cbc2b22`, PR #17) and requires dbt-core 1.12. The pinned commit requires dbt-core
1.11 and deploys Lakekeeper, object storage and a `src_core` source catalog.

This conformance stack ships Trino 483 (memory and tpch catalogs) and dbt-core 1.10.23 /
dbt-trino 1.10.6. The smallest meaningful subset that runs there is **`seed_market_holidays` →
`dim_date`** (its column tests, the `assert_dim_date_settlement_t2` singular test, and the
schema tests from `dim_date.yml`). It needs no source catalog, no Iceberg, no Lakekeeper and no
extra containers, so no stack profile is needed and the 8G conformance budget is not stressed.
The tables land in demo-dwh's custom schemas `dim_work` and `dim`; `lib/drive collect` reads
every non-system schema of the in-memory catalog.

**Trino coverage:** yes — this project covers "a Trino project" for R1.5: the subset runs on
Trino on the `memory` catalog. The full pinned project (and upstream `main`) does not run on
this stack (Iceberg/Lakekeeper and, on main, StarRocks).

## Runtime-only compatibility overlay

The clone copy seeded into the git host (under `out/`, never committed) gets a small overlay in
`lib/source` (`source_overlay`): `require-dbt-version` is lowered to `[">=1.10.0", "<1.11.0"]` and
the unvendored `packages.yml` / `package-lock.yml` are removed because the demo image has no
`dbt deps` step. This is a gap in the stack and in the migration guide, not a change to upstream.

## Golden

Real golden recording (Airflow 3.4.1 + Cosmos 1.16.0) is owned by the `lib/golden` task and is
**pending**. `golden/` here holds a clearly marked sentinel only so `run.sh` gets past the
non-empty-golden guard and the real run reaches the compare step. Compare is expected to report
a mismatch (and exit 1) until a real golden and an asset contract exist — see `golden/README.md`.

## Run

```sh
tests/conformance/run.sh demo_dwh
```

Edge cases (tested in `lib/tests/`): a missing, malformed or unreachable pinned SHA exits 3
before any stack starts; a clone network/repository failure exits 5 naming the `source` step;
upstream HEAD moving does not change the checkout; every run gets its own `CONFORMANCE_STACK`
and schema prefix and no fixed host port; teardown removes the stack and volumes on every path.
See `egret/README.md` for the pipeline mapping and `egret/GUIDE_GAPS.md` for the gaps found.
