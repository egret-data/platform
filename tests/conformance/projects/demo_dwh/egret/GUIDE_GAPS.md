# Gaps found while adding `demo_dwh` to the conformance suite

Points where the conformance stack and/or the Airflow → Egret migration guide do not cover this
project. The pipeline uses only syntax the guide shows; the open questions are recorded here.

1. **Lock-only (private, no-licence) upstream projects.** The guide and harness assumed the
   project's `dbt/` and DAG files are copied into the conformance project (as `basic_cosmos_dag`
   does). demo-dwh is private (`license: null`; an anonymous clone is refused), so this project
   keeps only `source.lock` and clones the pinned commit into `out/` at run time with a deploy
   key/token; CI checks out with `persist-credentials: false`, so adding it to the matrix without
   a credential fails exit 5 at the `source` step. The guide has no guidance for "pin the source,
   never copy it".
2. **dbt version gate and `dbt deps`.** The conformance stack ships dbt-core 1.10.23 with
   dbt-trino 1.10.6 and no `dbt deps` step; the pinned project declares
   `require-dbt-version: [">=1.11.0", "<1.12.0"]` and a `packages.yml` (`dbt_utils`). An Egret job
   step cannot pass `--no-version-check` (the allowlist refuses it). To make the subset run, the
   harness applies a runtime-only overlay on the `out/` clone copy (lowers the version bound,
   removes `packages.yml`). The guide says nothing about dbt version compatibility or packages
   in the job image.
3. **Trino-era vs upstream `main`.** Upstream demo-dwh switched from Trino + Iceberg + Lakekeeper
   to StarRocks (`cbc2b22`); `main` needs dbt-core 1.12 and StarRocks. The conformance stack is
   Trino 483 + memory/tpch catalogs, so this project pins the last Trino-era commit and runs the
   `seed_market_holidays` + `dim_date` subset. Running the full pinned project would require
   Lakekeeper, an S3-compatible service, `src_core` JDBC source catalog and a stack profile; that
   was not needed for the subset and no RAM measurement for that profile was taken.
4. **Iceberg / Lakekeeper stack profile.** The stack has no profile mechanism for Iceberg or a
   REST catalog, and no object store; the guide does not say how a conformance project should
   declare extra stack services. Deferred because the Trino/memory subset runs without them.
5. **Asset-triggered DAG with ingest elsewhere.** `transform_trading` is scheduled on the
   `STG_CORE` asset published by `ingest_core`, which is outside the subset. The pipeline uses a
   daily schedule trigger as a placeholder; the guide does not say how to stand in for an asset
   trigger when the producer DAG is not migrated.
6. **Project without assets vs golden.** `collect` writes `assets: []` for a project with no
   `publish_assets`, while `compare` rejects an empty `golden/assets.json` (already noted in the
   suite README). The recorded golden has Cosmos's 1 Asset event; the scenario uses the
   explicit empty-assets compare mode (`expect_assets: false`) so tables + nodes decide the
   result, as `basic_cosmos_dag` does (suite GUIDE_GAPS gap 7).
7. **Cosmos `RenderConfig` tag selection.** The DAG selects `tag:conformed` and `tag:trading`;
   the subset selects `seed_market_holidays` and `dim_date` by name because the guide's example
   only shows `select` strings, not how tag selection maps when only part of the DAG is migrated.
