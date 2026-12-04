# egret-dbt session image

One container per (user, project) session. `egret_dbt_server` is a stdlib-only HTTP server
(`EGRET_DBT_PORT`, bearer `EGRET_DBT_TOKEN`, working copy under `EGRET_DBT_WORKSPACE`) exposing
`/init`, `/fs/*`, `/git/*`, `/info`; only egret calls it (spec section 6). `dbt/*` endpoints land in P1a-4.

- `requirements.txt`: pinned dbt-core 1.10 / dbt-trino 1.10, sqlfluff, sqlfmt.
- `packages/egret_overrides`: egret-owned dbt package, copied into `<project>/dbt_packages/` and
  excluded from `git status`.
- Tests: `python3 -m unittest discover -s tests -t .` (needs `git`; no dbt required).
- Dev without a cluster: `dbt.launcher = "subprocess"` and `dbt.allow_dev_launcher = true` (config validation refuses subprocess otherwise) with `dbt.command = ["env", "PYTHONPATH=/abs/dbt-image", "EGRET_DBT_OVERRIDES=/abs/dbt-image/packages/egret_overrides", "python3", "-m", "egret_dbt_server"]`
