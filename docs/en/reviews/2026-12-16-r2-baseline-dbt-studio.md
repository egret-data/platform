# R2 baseline — dbt Studio

- Date: 2026-12-16 · Author: QA
- Stack: project `egret-qa`, port 18080, branch `batch/r15-all-2026-12-16` @ `13b7e0615` (PR #1224 still OPEN). Image `egret-qa-egret-dbt:dev`, githost stub present, Trino 483; no StarRocks.
- KI source: egret-data/docs `platform/known-issues.md` @ 5087edd.
- Method: **API** = live request as `admin@egret.local`. No dbt project or Studio session was created.

| KI | Sev | Verdict | Evidence |
|---|---|---|---|
| KI-377 | S3 | not checked | Needs a project, a session, then a branch/subdirectory change. |
| KI-378 | S3 | not checked | Needs a session stop and an audit-log filter. The audit feed already shows `dbt_*` and `dbt.run.finish` actions, so the dbt area writes audit rows; whether session stop does was not tried. |
| KI-380 | S3 | still open (as a limitation) | API: a workspace created with `POST /api/admin/workspaces` returned `features: []`, so dbt is off by default. |

## Summary
- 3 rows: **1 still open** (380), **2 not checked** (377, 378).
- Rerun 377/378 once a dbt project is registered on the stack against the githost stub.
