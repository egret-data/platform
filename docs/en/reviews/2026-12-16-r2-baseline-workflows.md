# R2 baseline — Workflows

- Date: 2026-12-16 · Author: QA
- Stack: project `egret-qa`, port 18080, branch `batch/r15-all-2026-12-16` @ `13b7e0615` (PR #1224 still OPEN). Trino 483; **no StarRocks and no plugin host**.
- KI source: egret-data/docs `platform/known-issues.md` @ 5087edd.
- Method: **API** = live request on the stack as `admin@egret.local`, with test flows created in namespace `qa.demo` (`qa-finally`, `qa-expr`, `qa-expr2`, `qa-sched`; the scheduled one was disabled afterwards). **Static** = code read only. The demo flows named in the KI steps (`docs.demo/...`) are **not** seeded on this stack, so I wrote equivalent flows instead.
- Screens: the Workflows area was **moved, not removed**: `/workflows/*` and `/settings/advanced/workflow-engine/*` redirect to Pipelines → Legacy workflows (platform #1207, hardened in #1215). No KI row is "closed by removal"; the API (`/api/ws/{ws}/workflows/...`) is unchanged.

| KI | Sev | Verdict | Evidence |
|---|---|---|---|
| KI-113 | S2 | **gone** — propose close | API: flow with top-level `finally:` and `afterExecution:`; execution `394af209-…` SUCCESS, logs show `fin` → "finally-ran" and `after` → "after-ran". (Also static: `worker.rs` test `a_flow_level_finally_leaf_is_claimed_and_run`.) The "Finally · Not run" topology label was not checked in the UI. |
| KI-114 | S2 | not checked | `checks`/`quotas` enforcement not exercised. Static grep found no enforcement; unconfirmed. Keep open. |
| KI-115 | S2 | **gone** — propose close | API: flow `qa-sched` with a `Schedule` trigger and `{{ trigger.date }}` in a task; execution `fec4ad9a-…` SUCCESS, log `sched-date=2026-12-16T02:19:00.000000Z`. |
| KI-116 | S2 | **partly gone** — keep open, narrow | API: `POST /flows/{id}/executions {}` on a flow with a required input → 400 `invalid input: Missing required input:name`. So manual/API start validates. Schedule, webhook and SELECT-value/type validation not tested. |
| KI-118 | S3 | **gone** — propose close | API: JSON input with `defaults: '{"a": 5}'`; `{{ inputs.cfg.a }}` logs `cfg-a=5`. Only a JSON-typed input was tried, not every type in the original tour. |
| KI-124 | S3 | **gone** — propose close | API: `max(1,2)`=2, `min(3,2)`=2, `'hi'|base64encode`=`aGk=`, `'a b'|urlencode`=`a+b`, `render('x')`=x, `errorLogs()`=`[]` (called on a run with no error; error content not checked). |
| KI-188 | S3 | still open | `GET http://localhost:18080/workflows/v1/default/executions/webhook/docs.demo/order-webhook/orders-demo-key` → 200 (SPA HTML); `POST` → 405 (nginx). Same as the KI. |
| KI-363 | S3 | not checked | Needs secret store + Subflow/Replay/Pause paths. Keep. |
| KI-364 | S3 | not checked | Needs a secret-store outage. Keep. |
| KI-365 | S3 | not checked | Needs Docker task runner. Keep. |
| KI-366 | S3 | not checked | Not run. Keep. |
| KI-367 | S2 | not checked | Needs two SLAs; not run. Keep. Note a Limitation row with S2 sits oddly in a table of decided limitations. |
| KI-368 | S3 | cannot reproduce | No plugin host on the stack (same as the KI says). |
| KI-369 | S3 | cannot reproduce | No plugin host. |
| KI-370 | S3 | cannot reproduce | No plugin host. |
| KI-371 | S3 | cannot reproduce | No plugin host. |

## Summary
- 16 rows: **4 gone** (113, 115, 118, 124), **1 partly gone** (116), **1 still open** (188), **10 not verified** (114, 363–371).
- Proposed closures for Lead: KI-113, KI-115, KI-118, KI-124 (each needs the closing platform PR cited; I did not look it up). KI-116: rewrite to "schedule/webhook starts and SELECT/type checks".
- Closed by removal: none (area moved by #1207).
- Not done: UI pass on the Legacy workflows screens; flows with `checks`/`quotas`/multiple SLAs; any secret/Docker/plugin-host case.
