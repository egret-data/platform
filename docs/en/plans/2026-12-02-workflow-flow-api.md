# Workflow Flow API — package #19 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Bring egret's flow API to Kestra parity for the six #19 operations — import/export, bulk enable/disable/delete, search-in-source/replace, validate task/trigger, delete revisions — building **only the operations Task 0's census finds missing**.

**Architecture:** Each operation is an axum handler in `crates/egret-workflow/src/routes.rs` (or a focused sibling module if Task 0 finds `routes.rs` unwieldy), matching Kestra `96893b589` `FlowController`'s path/method/request/response under egret's workspace prefix (`/api/ws/{workspace}/workflows/flows/...`), gated by egret's RBAC (`workflow:read` reads / `workflow:manage` mutations), reusing `spec::validate` (validate-task/trigger, import), the create-or-update + revision path (import, replace, delete-revisions), and any existing bulk helper. Measurement-first: Task 0 censuses the six against the current routes and drops the ones egret already serves.

**Tech Stack:** Rust (`crates/egret-workflow`): `routes.rs`, `spec::validate`, the flow/revision model, the OpenAPI export + `gen:api`. Kestra `96893b589` `FlowController` for the endpoint shapes.

## Global Constraints

- Branch `feat-workflow-19-flow-api`, off fresh `main` (`9fa0e0de3`), independent of the #18 plugin-host line. Task 0 records the real BASE.
- **Build only gaps.** Task 0 censuses each of the six operations against the current `routes.rs`; an operation egret already serves is recorded and **dropped from scope** (no redundant/ speculative endpoints). The gap list IS the task set.
- **Kestra-parity shapes.** Each endpoint matches Kestra `FlowController`'s path/method/request body/response/query (ids vs query for bulk/search), adapted to egret's workspace-scoped prefix; distinct `operation_id` per route.
- **egret's RBAC + validation.** `workflow:read` for read-only (export, search, validate-task/trigger); `workflow:manage` for mutations (import, bulk enable/disable/delete, replace, delete-revisions). Reuse `spec::validate`/`validate_trigger`/`validate_plugin_tasks` for validate-task/trigger + import; reuse the existing create-or-update + revision path for import/replace.
- **Bulk semantics match Kestra:** a bulk op reports per-item success/failure counts (a partial failure is a 200 with counts, not all-or-nothing); accepts ids and/or a query.
- **Delete-revisions never deletes the latest revision.** Task 0 confirms egret's revision model supports a history; if egret keeps only a current revision, the op is a parity no-op/named refusal (Task 0 decides) — do not fabricate a history.
- **OpenAPI + route tests.** New routes require an `openapi.json` + `gen:api` regen; scoped workflow tests MUST add `--test routes` (+ `--test execution_timestamps` if timestamps are touched) or CI fails (the egret-server openapi gate).
- **Migration-aware.** Prefer no schema change (the ops are over existing flow/revision tables). If one is unavoidable (unlikely), number it above `main` AND open PRs. Task 0 records.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; the scoped workflow suites incl. `--test routes --test execution_timestamps`; `cargo check -p egret-workflow`; the egret-server openapi gate (`gen:api` regen committed). DB-gated route tests run against the throwaway PG `egret-18c-ci-pg` (`postgres://egret:egret@localhost:55435/egret`) or a fresh `postgres:16-alpine`.
- Docs: Task N+1 updates only the in-repo roadmap; user-facing flow-API docs ride an owed docs follow-up.

---

## File Structure

- `crates/egret-workflow/src/routes.rs` *(modify, per-op tasks)* — the new flow-API handlers (one per gap op), or a focused sibling module (`flow_api_routes.rs`) if Task 0 finds `routes.rs` too large; the router registration.
- `crates/egret-workflow/src/spec/validate.rs` *(reference, validate-task/trigger task)* — reuse `validate_trigger`/`validate_plugin_tasks`/the task validator over a single fragment; add a thin fragment-entry if none exists.
- `crates/egret-workflow/src/models/flow.rs` *(reference/modify, import + delete-revisions tasks)* — the create-or-update + revision helpers.
- `crates/egret-workflow/openapi.json` (+ generated client) *(regenerate, each route task)* — `gen:api`.
- `crates/egret-workflow/tests/routes.rs` (or the flow-route test harness Task 0 names) *(add, each task)* — per-endpoint route tests.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, final task)* — #19 row bookkeeping.

---

## Task 0: Census + measurement

**Files:** none (read-only). Record findings with file:line; the gap list is the task set.

- [ ] **BASE + migration.** `git rev-parse HEAD` on `feat-workflow-19-flow-api` (off `main` `9fa0e0de3`). Record the newest `migrations/` number; confirm the ops need no schema change (or name the one that does).
- [ ] **(§2.1) Existing flow-route census.** Enumerate every flow route in `routes.rs` (path, method, RBAC, handler). For EACH of the six operations — export, import, bulk enable/disable/delete, search-in-source, replace, validate-task, validate-trigger, delete-revisions — record: already served (DROP), partial (note the gap), or absent (a TASK). Produce the **gap list**.
- [ ] **(§2.2) Kestra `FlowController` shapes.** For each gap op, record Kestra `96893b589`'s endpoint: path, method, request body, response, query params, error shape. Map each to egret's workspace prefix.
- [ ] **(§2.3) egret seams.** The validate entry for a single task/trigger fragment (`spec::validate`/`validate_trigger`/`validate_plugin_tasks`); the create-or-update + revision path (for import/replace); the revision model (does egret keep a history? — decides delete-revisions); any existing bulk helper; the RBAC extractor the flow routes use.
- [ ] **(§2.4) OpenAPI + route tests.** Confirm new routes need `openapi.json` + `gen:api` regen + `--test routes`; record the flow-route test harness + the DB-gate for route tests.
- [ ] **Output:** the ordered gap list (each a Task below), with its Kestra shape + egret seam, folded into the plan before Task 1. Mark any of the six that are DROPPED (already served) with the route that serves them.

---

## Task 0 findings — FOLDED (2026-12-02; full report in the workspace `task-0-report.md`)

BASE `79149bad5` (rebased onto main `eefba44b3`). Newest migration **0248**; **no schema change** for any op. **All six operations are ABSENT** — none already served, so all six become tasks. **These findings + the rulings below OVERRIDE the task text where they differ. Re-grep every `~` line before editing.**

**The gap list (= the task set), each with its Kestra shape + egret seam:**
1. **Export** — Kestra `GET /export/by-query` + `POST /export/by-ids`, both → zip. Reuse the streaming zip **writer** at `storage/nsfiles/zip.rs:151`.
2. **Import** — Kestra `POST /import` (multipart; zip or multi-doc YAML; `failOnError`) → list of failed names. egret `create_flow` handles a single JSON source only, no update-by-identity. **RULING (user 2026-12-02): multi-doc YAML only (`---` separated), NO zip** (no zip reader exists; adding the `zip` crate was declined) — zip import is a recorded follow-up. Import is a **draft** create-or-update, **no auto-publish** (see ruling below).
3. **Bulk enable/disable/delete** — Kestra 6 routes `/{enable,disable,delete}/by-{ids,query}` → `{count}`. **RULING (user 2026-12-02): follow egret's 7f convention — reuse `bulk_apply` (`bulk.rs`), ALL-OR-NOTHING (invalid ids → 400 listing them), NOT Kestra's per-item counts.** Record the divergence from Kestra in the spec/roadmap. enable/disable have **no** writer today: a flow is disabled via `disabled: true` in its YAML or `state='disabled'` — Kestra-parity enable/disable **rewrites the `disabled:` line in the source then `repo.update`** (build the helper).
4. **Search + replace** — Kestra `GET /source`, `POST /source/replace/{preview,apply}`, `/line`. `list_flows` has no source filter. Replace = **draft** update, **no auto-publish**.
5. **Validate task / trigger** — Kestra `POST /validate/task` + `/validate/trigger` → **200 with `constraints`** even for violations. **No fragment validator exists** (`walk_task`/`validate_trigger`/`validate_plugin_tasks` are private, take a whole `Flow`): **seam = wrap the fragment in a synthetic flow, run `validate_flow_source` (`routes.rs:1054`), filter findings by path.** **RULING: `workflow:manage`** (the existing whole-flow validate routes at `routes.rs:1025`/`:1070` use manage; reviewer-recommended for consistency — overrides the spec's `workflow:read`).
6. **Delete revisions** — Kestra `DELETE {ns}/{id}/revisions?revisions=N...` → 204. **egret keeps a real revision history: `workflow.flow_versions`, written only by publish (`repo.rs:818`).** Real op (not a no-op). Copy `prune_revisions` (`repo.rs:908`); **MUST protect the live version — the FK is `ON DELETE SET NULL` and would silently null the live pointer.**

**Cross-cutting rulings (controller, 2026-12-02):**
- **Replace + import write the DRAFT only, no auto-publish.** In egret, create/update/replace write the draft; only **publish** creates a `flow_versions` row. The spec's "produce new revisions" wording is corrected: replace/import are draft updates.
- **Ids are egret-native UUIDs** (by-ids takes UUIDs; by-query takes a filter) — NOT Kestra's `{namespace,id}` tuples. Resolve via `FlowRepo::find_in_workspace` (`repo.rs:1023`) where needed.
- **RBAC:** `workflow:read` for read-only (export, search `GET /source`), `workflow:manage` for mutations AND for validate-task/trigger (per ruling 5).
- **Editor autocomplete** for new routes is not in scope (parity is the API surface).

**Task order (6 build + docs):** T1 validate-task/trigger (simplest, no state) · T2 export (zip writer) · T3 bulk enable/disable/delete (bulk_apply + `disabled:` rewrite helper) · T4 delete-revisions (prune_revisions + protect live) · T5 search + replace · T6 import (multi-doc YAML) · T7 docs/roadmap. Each: route(s) + RBAC + reuse the seam above + route tests + `openapi.json`/`gen:api` regen + `--test routes`.

---

## Tasks 1..N: one per gap operation

*(Task 0 produces the exact list; the candidates below are the six #19 operations. Each follows the SAME pattern — build only those Task 0 marks as gaps.)*

For each gap operation, the task is:

- [ ] **Step 1: Write the failing route test(s).** In the flow-route harness (Task 0): the happy path (correct request → Kestra-shaped response), an RBAC refusal (missing `workflow:read`/`manage` → 403), a validation/error case (and, for bulk, a partial-failure counts case). Assert against the Kestra-shaped response Task 0 recorded.
- [ ] **Step 2: Run them to verify they fail** (route not mounted).
- [ ] **Step 3: Implement the handler** in `routes.rs` (or the sibling module): the axum handler matching Kestra's path/method/request/response under egret's workspace prefix, gated by egret's RBAC, reusing the Task 0 seam (`spec::validate` / create-or-update+revision / bulk helper). Register it in the router.
- [ ] **Step 4: Run the tests to verify they pass.**
- [ ] **Step 5: Regenerate OpenAPI.** `gen:api`; commit the updated `openapi.json` + generated client; a distinct `operation_id`.
- [ ] **Step 6: Gates** — `cargo fmt`/`clippy -D`/`check`; `--test routes --test execution_timestamps`.
- [ ] **Step 7 (controller commits).** Stage the handler + tests + openapi by explicit path. Commit: `feat(workflow): <operation> flow-API endpoint (#19)`.

**The specific operations (from Task 0's gap list):**
- **Export** — GET flow source(s) by id / by query → YAML (single) / zip (bulk); `workflow:read`.
- **Import** — POST uploaded YAML → create-or-update (validate each, one revision per flow); per-flow results; `workflow:manage`.
- **Bulk enable / disable / delete** — POST by ids and/or query → the lifecycle op per flow, returning counts; `workflow:manage`.
- **Search-in-source** — GET a string across flow sources → matches; `workflow:read`. **Replace** — POST find/replace → new revisions; `workflow:manage`.
- **Validate task / validate trigger** — POST a task/trigger spec fragment → `spec::validate` result (no save); `workflow:read`.
- **Delete revisions** — remove old revisions (keep latest); `workflow:manage` (or the parity no-op Task 0 determines if no history).

---

## Task N+1: Roadmap bookkeeping (docs-only)

**Files:** `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`.

- [ ] **Step 1: Roadmap.** #19 row: mark the built operations done, naming any that were already served (no-op) and any deferred; #19 is complete when all six are served. Factual; keep the table structure.
- [ ] **Step 2: Gate + commit.** `cargo check -p egret-workflow`. Commit: `docs(workflow): record #19 flow-API operations in roadmap (#19)`.

---

## Whole-branch review + finish

After the last task, dispatch the whole-branch review (most capable model). On MERGEABLE: controller opens the PR (`feat(workflow): flow API operations [#19]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. The owed user-facing flow-API docs follow-up (egret-data/docs) covers the new endpoints.

---

## Self-review (writing-plans)

- **Spec coverage:** §2 (measurement)→Task 0; §3 (each op's design)→Tasks 1..N (one per gap); §4 (error/RBAC/bulk-counts)→Global Constraints + each task's Step 1/3; §5 (testing)→each task's route tests; §6 (risks: census accuracy, routes.rs size, revision model, openapi drift)→Global Constraints + Task 0; §7 (bookkeeping)→Task N+1. No gap.
- **Type consistency:** the gap list is defined once (Task 0) and consumed by Tasks 1..N; the RBAC split (`workflow:read`/`workflow:manage`) is stated once (Global Constraints) and applied per op; `spec::validate` reuse named consistently for validate-task/trigger + import.
- **Placeholder scan:** the task list is **parameterized by Task 0's census** — the six candidate operations are concrete, but which become tasks (and which are dropped as already-served) is a genuine measurement, exactly the census-first pattern #18c/#18e used. Each task carries a concrete per-op pattern (test → handler → openapi → gates). No vague "add endpoints" steps; the per-op Kestra shape + egret seam are pinned by Task 0 before Task 1.
