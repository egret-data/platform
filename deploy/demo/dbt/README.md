# Demo stack with dbt Studio

DEMO / TEST ONLY. Runs the demo stack with dbt switched on, so the dbt screens and the real e2e specs
(`EGRET_E2E_DBT_REAL=1`) have a server to talk to.

```bash
just demo-dbt-up        # build (the first Rust build takes 20-40 min), start, seed
just demo-dbt-up-ghcr   # no Rust build: egret, frontend and renderer come from GHCR (tag edge, or `just demo-dbt-up-ghcr 1.2.0`); only the dbt layer is built
just demo-dbt-reset     # stop and delete the volumes
```

Stop it with `demo-dbt-reset`, which also DELETES the data volumes (`down -v`), not with `demo-down`: `demo-down` does not know the dbt override, so it leaves the `githost-stub` and `trino-tls` containers behind, and the network can then report that it is still in use.

If you edit the `dbt-demo-trino` connection in the UI or with `PUT`, `verify` is lost (the update goes through `ConnOptions`, which has no such field). Run `deploy/demo/seed-dbt.sh` again to set it back.

| Piece | What it is |
| --- | --- |
| `deploy/docker-compose.demo-dbt.yml` | Override: egret from the `demo-dbt` image stage, `dbt.launcher=subprocess`, `allow_dev_launcher`, `allow_dev_provisioner`, `job_executor=process`, webhooks on, `idle_minutes=10`, egress to `githost-stub`; the `githost-stub` service. |
| `deploy/docker/backend.Dockerfile` | Extra stages `demo-ca`, `demo-dbt` (demo image + git + dbt venv + session server + the stub's CA) and `githost-stub`. The default last stage is unchanged. |
| `deploy/demo/dbt/trino-tls.conf` | nginx with a self-signed certificate in front of the demo Trino (service `trino-tls`, port 8443). dbt-trino forces https when it sends the JWT, and the demo Trino is plain http. The engine row points at it with `verify=false`, which `seed-dbt-engine.sql` writes into `query.databases.options` (the connection API does not store it). |
| `deploy/demo/githost-stub/` | Python stub of the GitHub API egret calls (repo check, PRs, reviews, files, contents, merge, statuses, GraphQL draft) and git smart HTTP. Seed repos live in `seed/<owner>__<name>/`. |
| `deploy/seed-dbt-demo.sql`, `deploy/demo/seed-dbt-engine.sql`, `deploy/demo/seed-dbt.sh` | Workspace `default`: feature `dbt` on; `reviewer@egret.local` / `Reviewer12345!` (`ws_editor`); group `data-team` -> `ws_editor`; a Ranger-profile engine row for the demo Trino; secret `githost-stub`; project `jaffle-shop`; the git host row. |

Roles: `member-sso@egret.local` / `Member12345!` stays `ws_editor` (develop, open CR, review, merge, CI) and gets
nothing extra. `admin@egret.local` / `Admin12345!` does release, deploy and backfill.

Limits you should know:

- The stub accepts any credential and has no user database. Reviews as another login: `POST /__stub/review`
  (`{repo, number, login, state, body}`); signed webhooks: `POST /__stub/webhook`; state: `GET /__stub/state`.
  Its API is plain http (`http://githost-stub:8099`, set by SQL: `PUT git-host` demands https and the egress
  client does not trust the stub's self-signed CA); git goes over https (`https://githost-stub:8443`), trusted by the image.
- The engine is the demo Trino marked as a Ranger profile; egret does not grant the personal schema. dbt writes to the writable `memory` catalog (`dev_catalog`), because `tpch` is read-only and cannot create the personal schema.
- Subprocess launcher: no isolation between sessions. Never expose this stack to a network.
