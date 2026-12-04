# egret-dbt session image

One container per (user, project) session. `egret_dbt_server` is a stdlib-only HTTP server
(`EGRET_DBT_PORT`, bearer `EGRET_DBT_TOKEN`, working copy under `EGRET_DBT_WORKSPACE`) exposing
`/init`, `/fs/*`, `/git/*`, `/info`; only egret calls it (spec section 6). `dbt/*` endpoints land in P1a-4.

- `requirements.txt`: dbt-core 1.10 / dbt-trino 1.10 ranges; sqlfluff and sqlfmt are exact pins.
- `POST /lint` and `POST /format` (`egret_dbt_server/lint.py`): sqlfluff (jinja templater, dialect trino) and sqlfmt run as child processes on stdin/stdout. Input at most 1 MiB, 30 s deadline (`EGRET_DBT_LINT_TIMEOUT`), two runs at a time, nothing written to disk. A `.sqlfluff` in the project overrides the egret defaults in `sqlfluff.default` (installed as `~/.sqlfluff`); the dbt templater is not used because it needs a warehouse connection and writes `target/`.
- `packages/egret_overrides`: egret-owned dbt package, copied into `<project>/dbt_packages/` and
  excluded from `git status`.
- Tests: `python3 -m unittest discover -s tests -t .` (needs `git`; no dbt required).
- Dev without a cluster: `dbt.launcher = "subprocess"` and `dbt.allow_dev_launcher = true` (config validation refuses subprocess otherwise) with `dbt.command = ["env", "PYTHONPATH=/abs/dbt-image", "EGRET_DBT_OVERRIDES=/abs/dbt-image/packages/egret_overrides", "python3", "-m", "egret_dbt_server"]`
