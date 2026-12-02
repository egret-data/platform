# Workflow Flow API — package #19 design

**Status:** approved 2026-12-02 (brainstorming). User decisions in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#19** ("Flow API", roadmap line ~95:
"Import/export, bulk enable/disable/delete, search-in-source/replace, validate task/trigger, delete
revisions"). **Base:** fresh `main` (`9fa0e0de3`), independent of the #18 plugin-host line. Task 0
records BASE. Touches the flow HTTP routes (`crates/egret-workflow/src/routes.rs`), the OpenAPI export,
and flow-model/revision helpers; measured against Kestra `96893b589` (`FlowController`).

## 1. Goal

### 1.1 What exists today

egret serves a flow CRUD + lifecycle API in `crates/egret-workflow/src/routes.rs` (list/get/create/
update/delete, versions, enable/disable, an export, a bulk operation or two), with egret's RBAC
(`workflow:read` / `workflow:manage`) and save-time validation (`spec::validate`). Kestra's
`FlowController` exposes a wider operation set; several items of roadmap #19 may already exist in egret
and several are gaps — **the exact split is not yet measured** (the route surface is large and must be
censused precisely).

### 1.2 The problem #19 solves

Bring egret's flow API to Kestra parity for the six #19 operations:

1. **Import / export** — export flow source(s) (single + bulk, as YAML/zip); import flow source(s)
   (create-or-update from uploaded YAML, bulk).
2. **Bulk enable / disable / delete** — by ids and/or by query.
3. **Search-in-source / replace** — find a string across flow sources (and replace, producing new
   revisions), the Kestra `search` + `source` operations.
4. **Validate task / validate trigger** — standalone endpoints that validate a task or trigger spec
   fragment (reusing egret's `spec::validate`), without saving a flow.
5. **Delete revisions** — remove old flow revisions.

**Census-first (user decision):** Task 0 classifies each of the six against the current `routes.rs` +
Kestra's `FlowController`. The package builds **only the gaps** — an operation egret already serves is
recorded and skipped, exactly as #18c/#18e did. No speculative endpoints.

### 1.3 User decisions (2026-12-02)

- **One package**, with a Task 0 census that drops already-existing operations; each surviving gap is one
  task.
- **Kestra-parity shapes:** each endpoint matches Kestra `FlowController`'s path, method, request and
  response shape (measured), adapted to egret's workspace-scoped routing + RBAC + validation.
- **egret's RBAC + validation, not Kestra's:** `workflow:read` for read-only (export, search, validate),
  `workflow:manage` for mutations (import, bulk enable/disable/delete, replace, delete revisions);
  reuse `spec::validate` for validate-task/trigger and for import.

### 1.4 Non-goals

- Any #19 operation Task 0 finds already served (recorded, not rebuilt).
- Frontend/UI for these operations (API only; the UI is separate).
- Non-flow APIs (executions, namespaces, triggers — their own packages).
- Kestra EE-only flow-API features (if any) outside the six listed items.

## 2. Measurement (Task 0, before any code)

Task 0 records BASE and pins — the plan folds findings in before Task 1:

### 2.1 The existing flow-route census

Enumerate the flow routes in `routes.rs` (path, method, RBAC, handler). For **each** of the six #19
operations, record: does egret already serve it (→ drop from scope), partially (→ note the gap), or not
at all (→ a task). Produce the **gap list** — this IS the task set the plan builds.

### 2.2 Kestra's `FlowController` shapes

For each gap operation, record Kestra `96893b589`'s endpoint: path, method, request body, response,
query params (ids vs query for the bulk/search ops), and any error shape. The egret endpoint mirrors it
under egret's workspace-scoped prefix (`/api/ws/{workspace}/workflows/flows/...`), the shape the
existing flow routes use.

### 2.3 egret seams to reuse

- **Validate task/trigger:** `spec::validate` (and `validate_trigger`, `validate_plugin_tasks`) — how to
  validate a single task/trigger fragment without a whole flow. Record the entry point.
- **Import:** the create-or-update path the existing create/update routes use (validation + revisioning).
- **Delete revisions / revision model:** how flow revisions are stored (the `workflow.flows` revision
  column/history) and how a delete-revisions op is bounded (keep latest, delete older).
- **Bulk by ids/query:** any existing bulk helper (the roadmap/grep hint a bulk op exists) to extend.
- **RBAC:** the `workflow:read`/`workflow:manage` extractor the flow routes use.

### 2.4 OpenAPI + route tests

Confirm new routes require an `openapi.json` + `gen:api` regen and the scoped `--test routes` (+
`--test execution_timestamps` if timestamps are touched). Record the route-test harness the flow routes
use.

## 3. Design

Each gap operation is an axum handler in `routes.rs` (or a focused sibling module if `routes.rs` is
already large — Task 0 says), matching Kestra's shape under egret's workspace prefix, gated by egret's
RBAC, and reusing `spec::validate` / the create-update / revision / bulk seams. Specifically:

- **Export** (if a gap): GET flow source(s) by id / by query → YAML (single) or zip (bulk).
- **Import** (if a gap): POST uploaded YAML → create-or-update (validate each; one revision per flow),
  returning per-flow results.
- **Bulk enable/disable/delete** (gaps): POST by ids and/or query → the lifecycle op applied to each,
  returning counts; `workflow:manage`.
- **Search-in-source / replace** (gap): GET `search` (a string across flow sources, read-only) and POST
  `replace` (new revisions), reusing the create-update + revision path; `workflow:read` / `manage`.
- **Validate task / trigger** (gap): POST a task/trigger spec fragment → `spec::validate` result (no
  save); `workflow:read`.
- **Delete revisions** (gap): the Kestra delete-revisions op over the revision history; `workflow:manage`.

Each follows the same request/response/RBAC/validation pattern, so the tasks are uniform.

## 4. Error handling

- Validation failures (import, validate-task/trigger, replace) return egret's validation-error shape
  (the one `publish`/the save path already returns), not a 500.
- Bulk ops report per-item success/failure counts; a partial failure is a 200 with counts, not an
  all-or-nothing error, matching Kestra.
- RBAC: a read op without `workflow:read`, or a mutation without `workflow:manage`, is the standard
  403/not-authorized the existing flow routes return.
- Delete-revisions never deletes the latest revision; an out-of-range request is a no-op or a named
  refusal (Task 0 records Kestra's behaviour).

## 5. Testing

- **Rust route tests** (the flow-route harness Task 0 names): each new endpoint — happy path + RBAC
  refusal + validation failure + (for bulk) partial-failure counts. The `--test routes` suite +
  `openapi.json`/`gen:api` regen.
- Per operation: export round-trips a known flow; import creates+updates + validates; bulk
  enable/disable/delete by ids and by query; search finds + replace produces a new revision;
  validate-task/trigger returns the validation result for a bad fragment; delete-revisions keeps latest.
- Gates: `cargo fmt`/`clippy -D`/`check`; the scoped workflow suites incl. `--test routes
  --test execution_timestamps`; the egret-server openapi gate.

## 6. Risks and known gaps

- **Census accuracy** — the whole package scope rests on Task 0's existing-vs-gap census; a missed
  "already exists" means a redundant task (caught in review), a missed gap means an owed follow-up. Task
  0 must enumerate every flow route.
- **`routes.rs` size** — if it is already large, Task 0 decides whether new handlers go in a sibling
  module (follow the existing pattern; don't restructure unilaterally).
- **Revision model** — delete-revisions depends on how egret stores revisions; if egret keeps only a
  single current revision (no history), delete-revisions may be a no-op/parity-note rather than a real
  op (Task 0 determines; the roadmap assumes a revision history exists).
- **OpenAPI drift** — new routes need the regen or the egret-server gate fails; distinct `operation_id`
  per route.

## 7. Roadmap bookkeeping

- Roadmap line ~95 (#19): mark the built operations done, naming any that were already served (no-op)
  and any deferred; #19 complete when all six are served.

## 8. Task decomposition (for the plan)

- **Task 0 — Census + measurement.** BASE; §2.1 (the gap list — the task set), §2.2 (Kestra shapes per
  gap), §2.3 (egret seams: validate/import/revision/bulk/RBAC), §2.4 (openapi + route tests). Fold the
  gap list into the plan — **only gaps become tasks.**
- **Tasks 1..N — one per gap operation** (from Task 0's list; the six candidates: export, import, bulk
  enable/disable/delete, search+replace, validate-task/trigger, delete-revisions). Each: the axum
  handler matching Kestra's shape + RBAC + validation reuse + route tests + openapi regen.
- **Task N+1 — Docs/roadmap bookkeeping** (§7) + the owed user-facing flow-API docs pointer.
