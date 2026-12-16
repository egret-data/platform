# R2 baseline — Data API / Alerts / Apps

- Date: 2026-12-16 · Author: QA
- Stack: project `egret-qa`, port 18080, branch `batch/r15-all-2026-12-16` @ `13b7e0615` (PR #1224 still OPEN). Trino 483 only; no StarRocks; the stack has no seeded Data API endpoints, alerts or apps, and I did not create any.
- KI source: egret-data/docs `platform/known-issues.md` @ 5087edd.
- Method: **API** = live request as `admin@egret.local`; **Static** = code read. Most rows here need seeded objects, a mail check in Mailpit, or a second user; those are marked "not checked" rather than guessed.

| KI | Sev | Verdict | Evidence |
|---|---|---|---|
| KI-028 | S3 | not checked | Needs an endpoint with `naming: camel` and a call. |
| KI-029 | S3 | cannot reproduce | API: `GET /api/ws/default/data-api/activity/summary?range=24h` → `total.endpoint_name: null` — but the stack has no calls (`calls: 0`), so the case in the KI (many endpoints) was not set up. Keep open. |
| KI-035 | S3 | not checked | Needs an alert Run-now to a loopback URL. |
| KI-037 | S3 | not checked | Static: `components/alerts/` has no `between` operator text (grep); API acceptance of `between` not tested. |
| KI-041 | S3 | still open | Static: `routes/explore/Apps.tsx:72` `create.mutateAsync({ name: name.trim() })` — only `name` is sent. |
| KI-156 | S2 | not checked | Needs the marimo editor open with the apps proxy; no app exists on this stack. |
| KI-170 | S3 | not checked | Needs an alert with notes and Mailpit's Text tab. |
| KI-172 | S3 | not checked | Needs a report alert POST with `targets`. |
| KI-178 | S3 | not checked | Apps image not present in the `egret` container (`/opt/egret-apps` holds only `config` and `venv-shim`); the `egret` container's own Python has no numpy, which is a different environment. Cannot tell for the apps image. |
| KI-179 | S2 | still open | API: `POST /api/auth/login` over http sets `egret_session=…; HttpOnly; SameSite=Lax; Path=/` — no `__Host-` prefix. Cross-site cookie tossing itself was not attempted. |
| KI-181 | S3 | not checked | Needs a second user outside the workspace. |
| KI-186 | S3 | not checked | Editor not exercised. |

## Summary
- 12 rows: **2 still open** (041, 179), **1 cannot reproduce** (029), **9 not checked**. None gone.
- Severity: none proposed. KI-179 stays S2.
- Next step for these rows: seed the demo (`deploy/seed-alerts.sh`, an app, an endpoint) and a second user, then rerun. I did not run the seeds.
