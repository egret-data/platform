# dbt Studio — P0 spike (do not merge)

Evidence for section 11 of `docs/en/specs/2026-12-04-dbt-studio-design.md` (PR #950).

- `Dockerfile`, `requirements.txt` — `egret-dbt` image (Python 3.12, dbt-core 1.10.x, dbt-trino 1.10.x, sqlfluff + dbt templater, sqlfmt, git, openssh-client, non-root).
- `p0/sample/` — sample project, `method: jwt` profile reading `EGRET_ENGINE_TOKEN` from the environment.
- `p0/scripts/` — `mint_engine_token.py` (DEMO ONLY: reads the demo signing key from the demo Postgres container), `run_in_container.sh`, `seed_raw.sh`, `measure.sh`, `token_ttl.sh`, `inproc_timing.py`.
- `p0/helm/networkpolicy-dbt.yaml` — draft NetworkPolicy, not wired into the chart (needs `dbt.pod.*` values).

Requires `just demo-up` (Trino 483, JWT mode). No secret is committed; tokens are minted at run time.
