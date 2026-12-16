# R2 baseline — Governance / Control plane / Workspace settings

- Date: 2026-12-16 · Author: QA
- Stack: project `egret-qa`, port 18080, branch `batch/r15-all-2026-12-16` @ `13b7e0615` (PR #1224 still OPEN). Trino 483 only; **no StarRocks**, so Migrate/Ranger-style proofs (KI-202) were not attempted.
- KI source: egret-data/docs `platform/known-issues.md` @ 5087edd.
- Method: **API** = live request as `admin@egret.local`; **Static** = code read. No UI pass.
- Test data created: secret `qa_audit_probe` (created, then deleted); workspace `qa-scratch` (created, then archived via DELETE).

| KI | Sev | Verdict | Evidence |
|---|---|---|---|
| KI-015 | S2 | still open | Static: `frontend/src/App.tsx:803` routes `data-lineage` to `<Placeholder title="Data Lineage" …>`; the sidebar still lists it (`Sidebar.tsx:207`). Note a lineage API exists (`GET /api/control-plane/governance/lineage/{catalog_id}`), so the page could be wired. Not opened in a browser. |
| KI-133 | S3 | still open | API: `DELETE /api/admin/workspaces/{id}` is documented as "Archive workspace"; created scratch workspace `qa-scratch` (200), then `DELETE` twice → 200, 200; the workspace is still readable with `status: "archived"` (not removed). There is no hard-delete route. The "archived still counted in summary strip" part was not checked in the UI. |
| KI-134 | S3 | still open | API: created a secret (201) → `GET /control-plane/audit?kind=mutation&limit=20` lists only `workflow_flow:*`, `workflow_execution:start`, `dbt*` actions; no secret entry; `?action=secret` returns 0 entries. Action filter exact-match not re-tested. Creating users, groups, workspaces, catalogs, SMTP not tried. |
| KI-202 | S3 | not checked | Needs a catalog served by both an external and a provisioned engine plus Migrate preview; not on this stack. Keep as limitation. |
| KI-208 | S3 | not checked | Needs a second warehouse on the same bucket; not attempted. |
| KI-210 | S3 | not checked | Needs a non-member requester and a Mailpit inbox check; not attempted. |

## Summary
- 6 rows: **3 still open** (015, 133, 134), **3 not checked** (202, 208, 210). None gone.
- No severity change proposed. Closures proposed: none.
- KI-134 evidence is narrower than the KI text: only secret creation was probed.
