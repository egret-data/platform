# Planning module, tasks P1 to P3 — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (recommended)
> or superpowers:executing-plans, task by task. Steps use checkbox (`- [ ]`) syntax.

**Status:** **withdrawn on 2026-12-29. Do not build from this plan.** The owner limited planning to dbt and Airflow work, so the design it follows is
withdrawn. The plan in force is [A10 tasks T1 to T4](2026-12-25-airflow-a10-planning-t1-t4-plan.md).

**Goal:** a team plans epics, issues and tasks in an area of its own, "Plan", on a board and in lists, in every workspace, with or without dbt.

**Architecture:** two new crates. `egret-plan-api` holds the request and response types; `egret-plan` holds the store and the routes and knows no
other module. All writes to an item go through one store function. The contract for P1 to P5 is merged first (P1) with routes that answer 501, so
backend (P2) and frontend (P3) then work side by side. The frontend adds a lazy area at `/plan/:workspace`.

**Tech stack:** Rust 1.89, axum, sqlx, utoipa, Postgres 16; React, TypeScript, TanStack Query, dnd-kit, react-markdown, vitest, Playwright.

**Spec:** `docs/en/specs/2026-12-29-planning-module-design.md` ("the design"). It changes `docs/en/specs/2026-12-25-airflow-a10-planning-design.md` ("A10");
what the design does not mention stays as in A10. Both are on branch `docs/spec-airflow-a10`. Frontend rules: `docs/en/frontend-rules.md` (`FE-…`).

**Replaces:** [A10 tasks T1 to T4](2026-12-25-airflow-a10-planning-t1-t4-plan.md). Task T3 there (links to change requests) becomes P6 and is planned later.

**Marks:** [C] read in code at `ff878b37d` (`batch/release-17`). [A] assumed, to check in the task that uses it. Nothing here was compiled, run or
measured, and no SQL was executed.

**Not planned here:** P4 (objects), P5 (comments, mentions, notices, reviews), P6 to P9. [What they need](#left-ready-for-p4-to-p9) lists what is left ready.

## Global Constraints

- Every query on a table of schema `plan` has `workspace_id`, also when it looks up by a unique id.
- Unknown, deleted and "in another workspace" give the same status and body.
- Permissions are checked in the handler before the body, path or query is interpreted. Handlers take `Bytes` and `RawQuery`, not `Json<T>` or `Query<T>`.
- `egret-plan` depends on no feature crate (`egret-dbt`, `egret-bi`, `egret-sheets`, `egret-apps`, `egret-dataapi`, `egret-automation`). They come in through ports in P4 and P6.
- No screen outside the area changes, except the area switch in the header. With the feature off nothing of planning is visible.
- No access decision reads an item, a label, a status or a link.
- Audit rows and log lines hold numbers, ids and field names, never titles, names or text.
- Merged migrations are never edited. The migration number is fixed at the start of P1.
- The contract merged in P1 is frozen. A bot that needs a change asks the Lead; nobody edits `openapi.json` or `frontend/src/api/generated` alone.
- Without the `dbt` feature the area never says change request, stage, environment or branch. P1 to P3 never say it at all.
- Frontend: theme tokens only, no raw HTML in Markdown, no new entry in `eslint-rules/legacy.js`.
- Each task has its own worktree and branch. `npm ci` is never run in a worktree. Scratch files stay outside git.

**Commands** (in the task's worktree):

```bash
export CARGO_TARGET_DIR=/home/viethq/.cache/egret-target-plan-<bot>      # one per bot
export DATABASE_URL=postgres://…                                         # the bot's own Postgres 16 container
~/.local/bin/egret-build rust cargo nextest run -j4 -p egret-plan --test items
~/.local/bin/egret-build rust cargo clippy -p egret-plan --all-targets -- -D warnings
cd frontend && ~/.local/bin/egret-build node npx vitest run src/routes/plan
```

Below, `NT <crate> <test>` is the nextest line with that crate and test file. **Frontend gate** is, in `frontend/`: `npm run lint`, `npx tsc -b`, `npm run test`,
`npm run build`, `npm run test:bundle:plan` (from P3a), each through `egret-build node`. A test without a database must fail, not skip: never set `EGRET_ALLOW_DB_SKIP`.

## Review Focus

1. **A person of another workspace, or without `plan:read`, learns that an item, label or person exists**, from a status, a body or a count.
   P2a: `other_workspace_equals_unknown`; P1: `each_operation_checks_permissions_first`.
2. **A field edit loses a colleague's text, or a saved text is overwritten without a word.**
   P2a: `two_writers_on_one_text`, `status_write_does_not_touch_text`; P3c: `conflict_keeps_both_texts`.
3. **Two people add at the same moment**: double numbers, child 101, a child under a deleted parent.
   P2a: `numbers_are_unique_under_load`, `child_101_is_refused`, `delete_and_add_child_together`.
4. **A card jumps back after a move**, because a refresh that began before the move arrives after it. P3d: `refresh_does_not_undo_a_move`.
5. **The new entry breaks the header or appears where it must not**: a fifth entry on a phone, a workspace shared through an app only, a workspace with the feature off.
   P3a: `five_entries_fit`, `plan_entry_rules`.

---

## Corrections to the design

The behaviour the owner approved does not change.

| # | Design | What the code has | Used here |
|---|---|---|---|
| K1 | 3.1: the kind of an alert or report is `schedule`, "the spelling is the one of `ObjectKind`" | `ObjectKind::Schedule.as_str()` is `"alert"` [C, `egret-perm-ir/src/egret_object.rs:57`] | `alert`. The UI says "Alert or report" |
| K2 | 6: `created_by`, `reviewer` and the like without a rule for deleted users; A10: "Deleted user" | Users are rows in `users`, also service accounts (`provider = 'service'`) [C, `0119`] | Authors, reviewers: `ON DELETE SET NULL`. Assignees and notices: `ON DELETE CASCADE`. People search leaves service accounts out |
| K3 | 6: `item_object_id` of a review only points at `item_objects(id)` | A review could name an object of another item | Composite key `(item_object_id, item_id)`, `ON DELETE SET NULL (item_object_id)` |
| K4 | 8: `GET items/{n}/objects` gives `objects` and `hidden`; 9 and 10: an epic shows 200, then "Show more" | No page in the shape, and no way to say which child an object belongs to | `next_cursor: string \| null` and `via: ItemRef \| null` on `PlanObject` (null for the item's own) |
| K5 | A10 9.4: `plan_stale`, `invalid_input` | `plan_stale` has another meaning in dbt [C, `egret-dbt-api`] and one frontend table maps codes by name | `plan_item_stale`. `invalid_input` stays, it is not used by dbt |
| K6 | A10 9.1: the board has no `status` filter; A10 10: "Cancelled is a filter" on the board | Contradiction | "Cancelled" on the board opens Issues with `status=cancelled` |
| K7 | A10 9.2: "50 newest per column"; A10 10: by priority, due date, last update | Contradiction | The first 50 in the board's order, the rest through the link to the list |
| K8 | A10 10.1: warning for unsaved text, "existing hook" | `lib/useUnsavedChangesWarning.ts` covers reload and close only; the app uses `<BrowserRouter>` [C] | The hook, plus a draft in `sessionStorage` that is offered on return |
| K9 | A10 10: tabs with `?view=` | The design gives the area a side menu | One path per view (P3a) |
| K10 | A10 10.1: theme tokens for eight label colours | `index.css` has none for yellow, orange, teal or purple | P3a adds eight `--label-*` pairs |

## Decisions

| Topic | Decision | Why |
|---|---|---|
| What P1 freezes | The 27 operations of P2 to P5. Start work, change links, stage, environments, design, dbt project and `closes_without_production` are **not** in it; P6 to P8 add them as new fields, filters and routes | They need ports nobody has designed yet, and P1 to P5 must be complete without dbt. New response fields and routes break no client. Until then an unknown filter is 400, as A10 asks |
| Tables in P1 | All of P2 to P5. `item_changes` and the columns `dbt_project_id`, `design_id`, `branch` come with P6 to P8, `only_in_egret` with A12. `item_objects` keeps its dbt columns | P4 and P5 run side by side and must not both write a migration. Adding a nullable column later costs nothing; a column nobody writes cannot be tested |
| Roles | Built-in roles by name, as `0303` and `0310` do [C]. Custom roles are left alone | The design names editor and admin. `0290` copied dbt rights, which have no meaning here. An administrator grants the keys on purpose |
| Feature | No row and no migration: a missing row means `default_enabled` [C, `features.rs`] | That is how "on by default" works for every existing and new workspace |
| Gate for `plan:manage` | One helper `manage_or_author` that asks only when the caller is not the author | An author must not leave a "denied" line in the audit log for deleting their own item |
| Lock order | items, sorted by number, in **one** statement `FOR NO KEY UPDATE`; then `counters` | One order for everybody means no deadlock. Foreign key checks take `KEY SHARE`, which `FOR UPDATE` would block |
| People check | One query for active members and their groups, then one `Pdp::probe_many` | The way Sheets does it for mentions [C, `collab/mentions.rs`]; not one policy call per person, and it writes no denied decisions |
| Code of the area | `frontend/src/routes/plan/`, lazy | FE-ROUTE-2 |
| When the entry appears | The last pull request (P3e) adds it to the header. Until then `/plan/…` works by its URL only | Nobody is led to half a screen, and no "is the API there" request is needed: `features` says it |
| "Delivers" filter | The server has it from P2b. The toolbar shows it with P4 | Before P4 it could only answer "nothing" |

**One visible effect before P3e:** the workspace feature list of administrators shows a "Plan" switch from P1 on. It should not be in a release without P3.

---

## What the code does today [C]

| Topic | Behaviour | Where |
|---|---|---|
| Feature catalog | `FEATURE_KEYS` and `FEATURES` in the same order; `prefix("…")` claims a path; a disabled feature is 403 `feature_disabled` in `WsContext`, before membership | `egret-workspace/src/features.rs`, `context.rs` |
| Every segment is classified | A `/api/ws/{workspace}/x` that no feature claims fails a test | `egret-server/tests/feature_route_coverage.rs` |
| Permission catalog | `perm!(key, group, description, Scope::Workspace)` | `egret-core/src/rbac.rs` |
| Count of the catalog | 101 today, pinned; a new key is a typed permission unless `classify` says otherwise | `egret-perm-ir/src/egret_object.rs:320` |
| Every key is enforced | A text scan of listed files for gate calls such as `authz::require(`; constants resolve over all scanned files. No exceptions allowed | `egret-controlplane/tests/catalog_drift.rs` (`EXTRA_FILES`) |
| Permissions the UI sees | `PAGE_PERMISSIONS`; a missing key makes a page forbidden for everybody. One test holds the exact list of an editor and of a viewer | `egret-workspace/src/routes.rs:154`, `tests/features_routes.rs` |
| Roles | Rows of `roles` are global, not per workspace (`UNIQUE (scope, name)`), so one insert covers all workspaces | `migrations/0003` |
| A module in the server | `AppState.<module>: Option<State>`, `with_<module>` for tests, `doc.merge(<crate>::openapi())`, a router nested at `/api` with the CSRF layer | `egret-server/src/lib.rs:26`, `:223`, `:292`, `:538` |
| A module in the binary | Built from the shared `sessions`, `WorkspaceRepo`, `Authorizer`, `pdp`, `audit_sink` | `egret-bin/src/main.rs:3999` (Sheets), `:4688` (`AppState`) |
| Schema names | Global after the merge: two crates with one type name overwrite each other. No schema begins with `Plan` today | `egret-server/src/lib.rs`, `openapi.json` |
| Contract files | `openapi.json` is byte-exact; `generated.digest.json` ties the client to it. `npm run gen:api` writes both client and digest | `egret-server/src/lib.rs` (`committed_openapi_json_is_current`, `generated_client_was_emitted_from_the_committed_spec`) |
| Names in the client | `<tag><OperationId>`: tag `plan` and `list_items` give `planListItems` and `usePlanListItems` | `frontend/orval.config.ts` |
| Rate limit | `RateLimiter::new(max, window_secs, lockout_secs)`, per process. Lockout 0 hardly limits | `egret-core/src/ratelimit.rs` |
| Error body | `{error, code?, details?}`; `ApiError<D>` joins core and module errors | `egret-core/src/http.rs` |
| Areas | `AppArea`, `appForPath`, `qualifiesForPipelines`, `pipelinesTargetWorkspace` | `frontend/src/auth/appAccess.ts` |
| Area frame | `WorkspaceAreaShell` → `RequireFeature` → `LazyRouteArea` | `frontend/src/App.tsx:293` |
| Side menu | A list of groups per area. Headings must differ between all areas, because closed groups share one storage key | `components/layout/Sidebar.tsx` |
| Workspace switch | Special case for Pipelines; every other area goes to `/explore/<ws>` | `components/layout/WorkspaceSwitcher.tsx` |
| Header | Labels from 1024 px, icons below, one icon button of 36 px each. Written for four entries | `Header.tsx`, `lib/useIsNarrowViewport.ts` |
| Loading | `ALL_FEATURE_KEYS` names every key, so a page does not flash "Forbidden" | `hooks/useWorkspaceFeatures.ts` |
| Axe | One spec loads `node_modules/axe-core/axe.min.js` with `addScriptTag`. 4.14.0 is in the lock file, not in `package.json` | `tests/e2e/sheets-g7b-bands-mock.spec.ts:42` |

## File Structure

`A` = `crates/egret-plan-api/src`, `B` = `crates/egret-plan`, `F` = `frontend/src`, `V` = `F/routes/plan`.

| Task | Files |
|---|---|
| **P1** | `migrations/NNNN_plan.sql`; `A/{lib,items,labels,people,activity,objects,reviews,notices}.rs`; `B/src/{lib,access,errors,routes}.rs`; stubs `B/src/api/{mod,items,list,board,activity,comments,labels,people,my_work,notices,objects,reviews}.rs`; `B/tests/{migration,contract}.rs`, `B/tests/common/mod.rs`; root `Cargo.toml`, `Cargo.lock`; the shared files of step 4; `egret-server/{Cargo.toml,src/lib.rs,tests/plan_api_mounted.rs}`; `egret-bin/{Cargo.toml,src/main.rs}`; `openapi.json`; `F/api/generated/**`, `F/api/generated.digest.json` |
| **P2a** | `B/src/{store,rules,read,people}.rs`, `B/src/api/{items,activity,people}.rs`; tests `items.rs`, `isolation.rs`, `people.rs` |
| **P2b** | `B/src/query.rs`, `B/src/api/{board,my_work}.rs` and `list_items` in `B/src/api/list.rs`; test `lists.rs` |
| **P2c** | `B/src/labels.rs`, `B/src/api/labels.rs`; test `labels.rs` |
| **P3a** | `F/auth/appAccess.ts`, `F/App.tsx`, `F/hooks/useWorkspaceFeatures.ts`, `F/lib/planRoutes.ts`, `F/components/layout/{Header,AppsMenu,Sidebar,WorkspaceSwitcher}.tsx`, `F/index.css`, `F/api/plan.ts`; `V/{PlanRoutes.tsx,planUi.ts,usePlanFilters.ts,PlanBadges.tsx,PlanToolbar.tsx}` and one-line pages for P3b to P3e; `V/__tests__/fakePlanServer.ts`; `scripts/assert-plan-lazy.mjs`, `package.json`, lock file, `.github/workflows/ci.yml`; `tests/e2e/{planMock,axe}.ts`, `plan-area-mock.spec.ts` |
| **P3b** | `V/{IssuesPage,EpicsPage,QuickAdd,NewItemDialog,LabelPicker,PeoplePicker}.tsx`; `plan-lists-mock.spec.ts` |
| **P3c** | `V/{ItemPage,DescriptionCard,ChildrenCard,ActivityCard,ItemSidePanel,PlanMarkdown}.tsx`; `plan-item-mock.spec.ts` |
| **P3d** | `V/{BoardPage,BoardColumn,ItemCard}.tsx`, `V/useBoardMove.ts`; `plan-board-mock.spec.ts` |
| **P3e** | `V/{MyWorkPage,LabelsPage,ShortcutsDialog}.tsx`, `V/usePlanShortcuts.ts`; one line in `Header.tsx`; `plan-keyboard-mock.spec.ts`, `plan-real.spec.ts`; docs repository |

P1 puts `list_items` in `api/list.rs` so that P2a and P2b never edit one file. `B/src/read.rs` belongs to P2a and P2b only calls it. `B/tests/contract.rs` holds the list
of stubs; P2a, P2b and P2c each take their own lines out of it, which is the only shared edit. `PlanRoutes.tsx` imports every page from P3a on, so no later task edits it.

---

## Task 0: Gate — read what was really merged

**Owner:** Lead. No code.

- [ ] Co-editing of Sheets is merged and its exit report exists. #1388 is in `main`.
- [ ] `git diff --stat ff878b37d..origin/main -- crates/egret-core crates/egret-workspace crates/egret-perm-ir crates/egret-controlplane/tests crates/egret-server
  frontend/src/components/layout frontend/src/auth frontend/src/hooks frontend/src/App.tsx`. Read each changed file named in this plan and correct the plan.
- [ ] Check again: the count in `egret_object.rs`, the exact permission list of an editor in `features_routes.rs`, that no schema in `openapi.json` begins with `Plan`,
  the header entries, and whether co-editing left a push channel the board could use later (not in P3).
- [ ] The two documents of branch `docs/spec-airflow-a10` and this plan are on `main`, or the briefs name the branches.
- [ ] The approved mock of P0 is a file the frontend bots can open. It is not in the repository today; the briefs of P3 attach it.
- [ ] `df -h /` shows at least 200 GB free. The shared `node_modules` exists and is not inside a worktree that will be removed.

---

## Task P1: Schema, permissions, feature, crates and contract

**Bot:** Egret Backend. **Needs:** Task 0. **Branch:** `feat/plan-p1`. One pull request: the drift test refuses a permission that no code checks.

**Interfaces — Produces:**

```rust
// egret-plan-api: types only; depends on serde, serde_json, utoipa, uuid, chrono. Every type begins with `Plan`.
pub enum PlanItemType { Epic, Issue, Task }
pub enum PlanStatus { Backlog, Ready, InProgress, InReview, Done, Cancelled }          // Ord in this order
pub enum PlanObjectKind { Dataset, Chart, Dashboard, SavedQuery, Sheet, App, DataApiEndpoint, Alert, DbtModel, Pipeline }  // snake_case on the wire
pub(crate) fn present<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>;         // absent and null differ; a copy of egret-dbt-api/src/designs.rs:260

// egret-plan/src/lib.rs
#[derive(Clone)]
pub struct PlanState { pub db: Db, pub sessions: SessionService, pub workspaces: WorkspaceRepo, pub authz: Authorizer, pub pdp: Arc<dyn Pdp>,
    pub audit: AuditSink, pub item_writes: RateLimiter, pub comment_writes: RateLimiter }       // (60,60,60) and (30,60,60)
impl PlanState { pub fn new(db: Db, sessions: SessionService, pdp: Arc<dyn Pdp>, audit: AuditSink) -> Self }
impl Default for PlanState                                                               // lazy pool, denies all: as SheetsApiState
pub fn plan_router() -> Router<PlanState>;   pub fn openapi() -> utoipa::openapi::OpenApi;

// egret-plan/src/access.rs: the only file with gate calls
pub const PLAN_READ: &str = "plan:read";  pub const PLAN_WRITE: &str = "plan:write";  pub const PLAN_MANAGE: &str = "plan:manage";
pub async fn read(st: &PlanState, ctx: &WorkspaceContext, what: &str) -> PlanResult<()>;    // plan:read
pub async fn write(st: &PlanState, ctx: &WorkspaceContext, what: &str) -> PlanResult<()>;   // plan:read, then plan:write
pub async fn manage_or_author(st: &PlanState, ctx: &WorkspaceContext, author: Option<Uuid>) -> PlanResult<()>; // else 403 plan_not_author
pub async fn holds(st: &PlanState, ctx: &WorkspaceContext, perm: &'static str) -> bool;      // Pdp::probe; false on any error; for flags only

// egret-plan/src/errors.rs
pub enum PlanError { NotImplemented, MissingPermission(String), NotFound, Invalid(String), InvalidCursor, Stale { current: Value },
    HasChildren, ChildrenLimit, LimitReached, LabelExists, NotAuthor, InvalidParent, PersonNotAllowed, LabelNotFound,
    TextTooLong { field: &'static str, max: u32 }, TooMany { field: &'static str, max: u32 },
    ObjectNotFound, ObjectsLimit, ReviewerNotAllowed, ReviewClosed }
pub type PlanResult<T> = Result<T, ApiError<PlanError>>;
pub fn body<T: DeserializeOwned>(raw: &Bytes) -> PlanResult<T>;                             // 400 invalid_input
```

| Error | Status, code | Error | Status, code |
|---|---|---|---|
| `NotImplemented` | 501 `not_implemented` | `InvalidParent` | 422 `plan_invalid_parent` |
| `MissingPermission` | 403, names the key | `PersonNotAllowed` | 422 `plan_person_not_allowed` |
| `NotFound` | 404 | `LabelNotFound` | 422 `plan_label_not_found` |
| `Invalid` | 400 `invalid_input` | `TextTooLong` | 422 `plan_text_too_long` + `details` |
| `InvalidCursor` | 400 `invalid_cursor` | `TooMany` | 422 `plan_too_many` + `details` |
| `Stale` | 409 `plan_item_stale` + `details.current` | `ObjectNotFound` | 422 `plan_object_not_found` |
| `HasChildren` | 409 `plan_has_children` | `ObjectsLimit` | 409 `plan_objects_limit` |
| `ChildrenLimit` | 409 `plan_children_limit` | `ReviewerNotAllowed` | 422 `plan_reviewer_not_allowed` |
| `LimitReached` | 409 `plan_limit_reached` | `ReviewClosed` | 409 `plan_review_closed` |
| `LabelExists` | 409 `plan_label_exists` | `NotAuthor` | 403 `plan_not_author` |

**The contract.** Base `/api/ws/{workspace}/plan`, tag `plan`. R is `plan:read`, W is `plan:write` (which also needs R).

| # | Method and path | Operation id | Needs | Request → response | Built in |
|---|---|---|---|---|---|
| 1 | `GET items` | `list_items` | R | filters → `PlanItemPage` | P2b |
| 2 | `POST items` | `create_item` | W | `PlanCreateItem` → 201 `PlanItemDetail` | P2a |
| 3 | `GET items/{n}` | `get_item` | R | → `PlanItemDetail` | P2a |
| 4 | `PATCH items/{n}` | `update_item` | W | `PlanUpdateItem` → `PlanItemDetail` | P2a |
| 5 | `DELETE items/{n}` | `delete_item` | W | → 204 | P2a |
| 6 | `GET board` | `get_board` | R | filters → `PlanBoard` | P2b |
| 7 | `GET items/{n}/activity` | `list_activity` | R | `kind`, `cursor`, `limit` → `PlanActivityPage`, oldest first | P2a |
| 8 | `POST items/{n}/comments` | `create_comment` | W | `{body_md}` → 201 `PlanActivity` | P5 |
| 9 | `PATCH comments/{id}` | `update_comment` | W | `{body_md}` → `PlanActivity` | P5 |
| 10 | `DELETE comments/{id}` | `delete_comment` | W | → 204 | P5 |
| 11 | `GET labels` | `list_labels` | R | → `{items: PlanLabel[]}` | P2c |
| 12 | `POST labels` | `create_label` | W | `{name, color?}` → 201 `PlanLabel` | P2c |
| 13 | `PATCH labels/{id}` | `update_label` | W | `{name?, color?}` → `PlanLabel` | P2c |
| 14 | `DELETE labels/{id}` | `delete_label` | W | → 204 | P2c |
| 15 | `GET people` | `search_people` | R | `q` → `{people: PlanPerson[]}`, at most 10 | P2a |
| 16 | `GET my-work` | `get_my_work` | R | → `PlanMyWork` | P2b |
| 17 | `GET notices` | `list_notices` | R | `unread`, `cursor`, `limit` → `PlanNoticePage` | P5 |
| 18 | `POST notices/read` | `read_notices` | R | `{ids}`, empty means all → 204 | P5 |
| 19 | `GET items/{n}/objects` | `list_objects` | R | `cursor` → `PlanObjectPage` | P4 |
| 20 | `POST items/{n}/objects` | `link_object` | W | `PlanLinkObject` → 201 `PlanObject`, 200 if it was there | P4 |
| 21 | `PATCH items/{n}/objects/{id}` | `update_object` | W | `PlanLinkObject` or `{note}` → `PlanObject` | P4 |
| 22 | `DELETE items/{n}/objects/{id}` | `unlink_object` | W | → 204 | P4 |
| 23 | `GET targets` | `search_targets` | W | `kind`, `q` → `{targets: PlanTarget[]}`, at most 20 | P4 |
| 24 | `GET for-object` | `items_for_object` | R | `kind`, `object_id` or `dbt_project_id`+`dbt_name` → `{items: PlanItemRef[], can_link}` | P4 |
| 25 | `POST items/{n}/reviews` | `request_review` | W | `{reviewer, item_object_id?}` → 201 `PlanReview` | P5 |
| 26 | `POST reviews/{id}/answer` | `answer_review` | W | `{state, body_md?}` → `PlanReview` | P5 |
| 27 | `DELETE reviews/{id}` | `withdraw_review` | W | → 204 | P5 |

```ts
// every response field is present; `| null` is written out. A field with `?` may be absent in a request.
PlanPerson     { id, display_name: string, hint: string | null }        // id null: "Deleted user"
PlanLabel      { id, name, color: "gray"|"red"|"orange"|"yellow"|"green"|"teal"|"blue"|"purple" }
PlanItemRef    { number: int, type, title, status }
PlanItem       { number, key: "EG-12", type, title, status, priority: 0..4, due_date: date | null, parent: PlanItemRef | null,
                 assignees: PlanPerson[], labels: PlanLabel[], children: { total, done, cancelled } | null,   // null for a task
                 objects_count: int, comments_count: int, created_at, updated_at }
PlanItemDetail PlanItem & { description, text_version: int, created_by: PlanPerson | null, closed_at | null, children_items: PlanItem[],
                 mentions: PlanPerson[], reviews: PlanReview[],
                 viewer: { can_edit, can_delete: bool, why_not_edit, why_not_delete: string | null } }
PlanCreateItem { title, type?: "issue", description?, status?: "backlog", parent?: int, assignees?: uuid[], labels?: uuid[], priority?, due_date? }
PlanUpdateItem every field optional, null clears `parent` and `due_date`; text_version?: int, required with title or description;
               assignees and labels replace the whole set
PlanItemPage   { items, next_cursor | null, counts: { [status]: int } }                 // all six keys, also at 0
PlanBoard      { columns: [{ status, total: int, items: PlanItem[] }] }                 // five columns
PlanActivity   { id, kind: "comment"|"event", actor: PlanPerson | null, body_md | null, event | null, data: object | null,
                 mentions: PlanPerson[], created_at, edited_at | null, deleted, can_edit, can_delete: bool }
PlanMyWork     { assigned: PlanItem[], mentions: PlanNotice[], reviews: PlanReview[], unread: int }          // 50, 20, 20
PlanNotice     { id, kind: "mention"|"assigned"|"review_requested"|"review_answered", item: PlanItemRef, comment_id | null, review_id | null,
                 by: PlanPerson | null, created_at, read: bool }
PlanObject     { id, kind, state: "exists"|"planned"|"trash"|"deleted", name | null, note | null, href | null, updated_at | null, via: PlanItemRef | null }
PlanObjectPage { objects: PlanObject[], hidden: int, next_cursor | null }
PlanLinkObject one of {kind, object_id}, {kind, dbt_project_id, dbt_name}, {kind, note}
PlanTarget     { kind, object_id | null, dbt_project_id | null, dbt_name | null, name, href, updated_at }
PlanReview     { id, item: PlanItemRef, object: PlanObject | null, object_hidden: bool, reviewer: PlanPerson | null, requested_by: PlanPerson | null,
                 state: "requested"|"approved"|"changes_requested"|"withdrawn", body_md | null, requested_at, decided_at | null, changed_since: bool }
```

Filters of 1: `q`, `type`, `status`, `parent` (number or `none`), `assignee` (id, `me`, `none`), `label` (repeat for all of these), `priority`, `due_before`, `delivers`
(kinds), `sort` (`updated`, `priority`, `due`, `number`), `cursor`, `limit` (1 to 100, default 50). Comma lists mean any of. 6 has the same without `status`, `sort`, `cursor`, `limit`.

- [ ] **Step 1: migration number.** `git fetch`, then list `migrations/` on `origin/main` **and** on every open branch. On 2026-12-29 the last one is `0319`; `0320` and `0321`
  are taken by dbt work in review [C, `feat/dbt-wap-schedule`]. Take the next free number, tell the Lead, check again right before the merge.
- [ ] **Step 2: failing migration tests**, `B/tests/migration.rs`. Create both crates empty first; `members = ["crates/*"]` finds them [C], the root `Cargo.toml` gets two workspace dependencies.

| Test | Asserts |
|---|---|
| `applies_on_an_empty_database` | the nine tables of schema `plan` and their indexes exist |
| `applies_on_a_filled_database` | two workspaces, users, dbt projects from before: no row of them changed |
| `roles_are_seeded` | `ws_editor`: read and write. `ws_admin`: all three. `ws_viewer`, platform roles and a **custom** workspace role that holds `dbt:develop`: none. The seed run twice adds nothing |
| `a_wrong_level_is_refused` | issue under issue, task under epic, task without parent, epic with parent: each fails in the database |
| `keys_stop_other_workspaces` | parent, item label, assignee, comment, object, review and notice whose item is in another workspace: each fails |
| `a_review_cannot_name_an_object_of_another_item` | fails; deleting the object keeps the review with `item_object_id` null |
| `type_change_with_children_is_refused` | `UPDATE type` of a parent fails on the foreign key |
| `an_object_has_exactly_one_identity` | none, two and three of `object_id`, `dbt_name`, `note`: refused; `dbt_name` without project: refused; the same object twice on one item: refused; two planned ones with one note: allowed |
| `closed_at_follows_the_status` | `done` without `closed_at` and `ready` with it: refused |
| `deletes_cascade_or_detach` | user deleted: item, comment and review stay with a null author, assignee and notice rows go. dbt project deleted: its object links go. Workspace deleted (with three levels of items): nothing left |
| `texts_have_limits` | title of 0 and 201 characters, description 60,001, comment 10,001, note 201: refused. A title of 200 four-byte characters: accepted |

- [ ] **Step 3: run** `NT egret-plan migration`. Expected: red, schema `plan` does not exist. **Write the migration:**

```sql
-- Planning module (docs/en/specs/2026-12-29-planning-module-design.md): epics, issues and tasks of a workspace.
CREATE SCHEMA plan;

CREATE TABLE plan.counters (
  workspace_id uuid PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
  last_number  integer NOT NULL
);

CREATE TABLE plan.items (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  number       integer NOT NULL CHECK (number > 0),                  -- shown as EG-<number>
  type         text NOT NULL CHECK (type IN ('epic','issue','task')),
  parent_id    uuid,
  parent_type  text GENERATED ALWAYS AS (CASE type WHEN 'issue' THEN 'epic' WHEN 'task' THEN 'issue' END) STORED,
  title        text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
  description  text NOT NULL DEFAULT '' CHECK (char_length(description) <= 60000),
  text_version integer NOT NULL DEFAULT 1,                           -- title and description only
  status       text NOT NULL DEFAULT 'backlog'
               CHECK (status IN ('backlog','ready','in_progress','in_review','done','cancelled')),
  priority     smallint NOT NULL DEFAULT 0 CHECK (priority BETWEEN 0 AND 4),   -- 0 none, 1 urgent … 4 low
  due_date     date,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  closed_at    timestamptz,
  deleted_at   timestamptz,
  UNIQUE (workspace_id, number),
  UNIQUE (id, workspace_id),
  UNIQUE (id, workspace_id, type),
  FOREIGN KEY (parent_id, workspace_id, parent_type) REFERENCES plan.items (id, workspace_id, type),
  CHECK (type <> 'epic' OR parent_id IS NULL),
  CHECK (type <> 'task' OR parent_id IS NOT NULL),
  CHECK ((status IN ('done','cancelled')) = (closed_at IS NOT NULL))
);
CREATE INDEX ON plan.items (workspace_id, status, updated_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE INDEX ON plan.items (parent_id);

CREATE TABLE plan.assignees (
  item_id uuid NOT NULL, workspace_id uuid NOT NULL,
  user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  PRIMARY KEY (item_id, user_id),
  FOREIGN KEY (item_id, workspace_id) REFERENCES plan.items (id, workspace_id) ON DELETE CASCADE
);
CREATE INDEX ON plan.assignees (user_id, workspace_id);

CREATE TABLE plan.labels (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name  text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 50),
  color text NOT NULL DEFAULT 'gray' CHECK (color IN ('gray','red','orange','yellow','green','teal','blue','purple')),
  UNIQUE (id, workspace_id)
);
CREATE UNIQUE INDEX plan_labels_name ON plan.labels (workspace_id, lower(name));

CREATE TABLE plan.item_labels (
  item_id uuid NOT NULL, label_id uuid NOT NULL, workspace_id uuid NOT NULL,
  PRIMARY KEY (item_id, label_id),
  FOREIGN KEY (item_id, workspace_id)  REFERENCES plan.items  (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (label_id, workspace_id) REFERENCES plan.labels (id, workspace_id) ON DELETE CASCADE
);
CREATE INDEX ON plan.item_labels (label_id);

CREATE TABLE plan.comments (                                         -- comments and events of an item
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  item_id      uuid NOT NULL, workspace_id uuid NOT NULL,
  kind         text NOT NULL CHECK (kind IN ('comment','event')),
  actor_kind   text NOT NULL DEFAULT 'user',                         -- P6 and A12 add others
  author       uuid REFERENCES users(id) ON DELETE SET NULL,
  author_label text,
  body_md      text CHECK (char_length(body_md) <= 10000),
  event        text, data jsonb,
  created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),       -- keeps the order of events written in one transaction
  edited_at    timestamptz, deleted_at timestamptz,
  UNIQUE (id, workspace_id),
  FOREIGN KEY (item_id, workspace_id) REFERENCES plan.items (id, workspace_id) ON DELETE CASCADE,
  CHECK ((kind = 'event') = (event IS NOT NULL))
);
CREATE INDEX ON plan.comments (item_id, created_at, id);

CREATE TABLE plan.item_objects (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  item_id        uuid NOT NULL, workspace_id uuid NOT NULL,
  kind           text NOT NULL,                                      -- checked in code against the registered kinds
  object_id      uuid,
  dbt_project_id uuid REFERENCES dbt.projects(id) ON DELETE CASCADE,
  dbt_name       text CHECK (char_length(dbt_name) BETWEEN 1 AND 500),
  note           text CHECK (char_length(note) BETWEEN 1 AND 200),
  created_by     uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at     timestamptz NOT NULL DEFAULT now(),
  UNIQUE (id, item_id),
  FOREIGN KEY (item_id, workspace_id) REFERENCES plan.items (id, workspace_id) ON DELETE CASCADE,
  CHECK (num_nonnulls(object_id, dbt_name, note) = 1),
  CHECK ((dbt_name IS NULL) = (dbt_project_id IS NULL))
);
CREATE UNIQUE INDEX plan_item_objects_object ON plan.item_objects (item_id, kind, object_id) WHERE object_id IS NOT NULL;
CREATE UNIQUE INDEX plan_item_objects_dbt ON plan.item_objects (item_id, kind, dbt_project_id, dbt_name) WHERE dbt_name IS NOT NULL;
CREATE INDEX ON plan.item_objects (workspace_id, kind, object_id);
CREATE INDEX ON plan.item_objects (dbt_project_id, dbt_name) WHERE dbt_name IS NOT NULL;

CREATE TABLE plan.reviews (
  id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  item_id        uuid NOT NULL, workspace_id uuid NOT NULL,
  item_object_id uuid,
  reviewer       uuid REFERENCES users(id) ON DELETE SET NULL,
  requested_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  state          text NOT NULL DEFAULT 'requested' CHECK (state IN ('requested','approved','changes_requested','withdrawn')),
  body_md        text CHECK (char_length(body_md) <= 10000),
  requested_at   timestamptz NOT NULL DEFAULT now(),
  decided_at     timestamptz,
  UNIQUE (id, workspace_id),
  FOREIGN KEY (item_id, workspace_id) REFERENCES plan.items (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (item_object_id, item_id) REFERENCES plan.item_objects (id, item_id) ON DELETE SET NULL (item_object_id),
  CHECK (reviewer <> requested_by),
  CHECK ((state = 'requested') = (decided_at IS NULL))
);
CREATE INDEX ON plan.reviews (item_id, requested_at);
CREATE INDEX ON plan.reviews (reviewer, workspace_id) WHERE state = 'requested';

CREATE TABLE plan.notices (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  item_id      uuid NOT NULL, workspace_id uuid NOT NULL,
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  comment_id   uuid, review_id uuid,
  kind         text NOT NULL CHECK (kind IN ('mention','assigned','review_requested','review_answered')),
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  read_at      timestamptz,
  mail_state   text NOT NULL DEFAULT 'due' CHECK (mail_state IN ('due','sent','skipped','failed')),
  mail_tries   smallint NOT NULL DEFAULT 0,
  FOREIGN KEY (item_id, workspace_id)    REFERENCES plan.items    (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (comment_id, workspace_id) REFERENCES plan.comments (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (review_id, workspace_id)  REFERENCES plan.reviews  (id, workspace_id) ON DELETE CASCADE
);
CREATE INDEX ON plan.notices (user_id, workspace_id, created_at DESC);
CREATE INDEX ON plan.notices (created_at) WHERE mail_state = 'due';

-- Built-in roles only: an administrator gives a custom role these keys on purpose. Viewers have none (design, section 4).
INSERT INTO role_permissions (role_id, permission)
SELECT r.id, p.permission FROM roles r, (VALUES ('plan:read'), ('plan:write')) AS p(permission)
 WHERE r.scope = 'workspace' AND r.name IN ('ws_editor', 'ws_admin')
ON CONFLICT DO NOTHING;
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'plan:manage' FROM roles WHERE scope = 'workspace' AND name = 'ws_admin'
ON CONFLICT DO NOTHING;
```

  Run again. Expected: green. **Commit** `feat(plan): schema and role defaults`.
- [ ] **Step 4: permissions and feature.** Change the tests first and see each fail:

| File | Test change | Code change |
|---|---|---|
| `egret-core/src/rbac.rs` | `plan_permissions_are_workspace_scoped`, like the one for sheets | three `perm!`, group "Plan": "View epics, issues and tasks"; "Create and edit epics, issues and tasks, comment and ask for reviews"; "Delete items and comments of others" |
| `egret-perm-ir/src/egret_object.rs` | total 101 → 104 and its comment; `classify("plan:read")` is `TypedEpPrivilege` | none |
| `egret-controlplane/tests/catalog_drift.rs` | `plan_permissions_are_seen_as_enforced` | `"../egret-plan/src/access.rs"` in `EXTRA_FILES`, with its reason |
| `egret-workspace/src/features.rs` | `plan_is_on_by_default_and_gates_its_surface`: known, `default_enabled` true, `plan` and `plan/items/3` gated, `planning` not | key `plan` last in both lists; label "Plan"; description "Plan work with epics, issues and tasks, and follow what they deliver."; `rules: &[prefix("plan")]`; no dependency |
| `egret-workspace/tests/features_routes.rs` | the exact list of an editor gets `plan:read` and `plan:write`, not `plan:manage`; the viewer's stays; the three keys in `page_permissions_list_every_key_the_ui_gates_on` | `PAGE_PERMISSIONS` and its comment |

  `features_db.rs` must pass **unchanged**: it proves that no other default moved. Run `NT egret-workspace features_routes`, `NT egret-workspace features_db`, `NT egret-controlplane catalog_drift`, nextest on `egret-core` and `egret-perm-ir`.
  Expected: green once step 6 has written `access.rs`; commit together with it.
- [ ] **Step 5: failing contract tests**, `B/tests/contract.rs`. The fixture in `common/mod.rs` has a real database, the real Cedar PDP, real `WsContext` and the CSRF layer, after `egret-dbt/tests/common/mod.rs`,
  and roles `reader` (R), `writer` (R, W), `manager` (all), `only_write` (W without R), `nothing`, plus a user of another workspace and a guest who holds only an object share.

| Test | Asserts |
|---|---|
| `all_27_operations_are_documented` | the list of method and path, written out in the test, equals the paths of `egret_plan::openapi()` and of the router |
| `each_operation_checks_permissions_first` | per operation: no session 401; no CSRF header on a write 403; `nothing`, `only_write` and the guest 403 naming `plan:read`; `reader` on a W operation 403 naming `plan:write`; each **also with a broken body, a bad path number and an unknown filter**. With the rights: 501 while the operation is in `STUBS` |
| `feature_off_closes_every_route` | a `false` row: 403 `feature_disabled` for all 27, also for a platform admin |
| `works_with_dbt_off` | a workspace with no feature rows (dbt off): the writer passes the gates |
| `unknown_fields_are_refused` | an extra field in each request body: 400 `invalid_input` |
| `null_and_absent_differ` | `{"due_date":null}` clears, `{}` does not touch; the same for `parent`; `priority: 0` is a value |
| `link_object_is_exactly_one_form` | two forms at once, none, `note` with `object_id`: 400 |
| `every_error_has_its_status_and_code` | table over all `PlanError` values against the table above, with `details` |
| `responses_have_every_field` | each response type with everything empty serialises all keys, `null` written out |
| `manage_or_author` | author: passes and **no** policy decision is written; other with manage: passes; other without: 403 `plan_not_author`; author null: only manage |

- [ ] **Step 6: run.** Expected: does not compile. **Write** the types, `errors.rs`, `access.rs`, and 27 handlers that call `access::read` or `access::write` and return `PlanError::NotImplemented`. Each operation has a summary, its 4xx codes and its
  limits. In `egret-server`: field `plan`, `with_plan`, `doc.merge(egret_plan::openapi())` after dbt, the router group with CSRF. In `egret-bin`: build `PlanState` beside `sheets_api`. `egret-server/tests/plan_api_mounted.rs`, after
  `sheets_api_mounted.rs`: mounted and 401 with the state, 404 without, writes behind CSRF. Run `NT egret-plan contract`, `NT egret-server plan_api_mounted`, `NT egret-server feature_route_coverage` and step 4. Expected: green.
- [ ] **Step 7: contract files.** `egret openapi > openapi.json`, then `npm run gen:api` in `frontend/`. Run the two contract tests of `egret-server` and the frontend gate. Expected: green, a second `gen:api` changes nothing, and
  `git diff openapi.json` only **adds** lines, apart from commas.
- [ ] **Step 8: mutations.** Each must turn a test red: (1) seed `plan:read` to `ws_viewer`; (2) leave `plan:write` out of `PAGE_PERMISSIONS`; (3) `default_enabled: false`; (4) drop `parent_type` from the foreign key; (5) parse the body before the gate;
  (6) let `access::write` skip `plan:read`. Plus two of your own.
- [ ] **Step 9: clippy on both crates, commit** `feat(plan): permissions, feature and API contract`. Docs, same bot, own worktree of `egret-data/docs`: regenerate `platform/reference/permissions.md` with `scripts/gen-permissions-reference.mjs`. The REST reference waits for P2, since every
  route still answers 501.

**Edge cases.** `SET NULL (column)` needs Postgres 15 or newer. `CHECK (reviewer <> requested_by)` passes when one is null, which is wanted after a user is deleted. The parent key stays `NO ACTION`: deletion is soft, and deleting a workspace removes all
its items in one statement [A, proved by `deletes_cascade_or_detach`].

**Acceptance.** All tests above green; nothing visible changed except the feature switch of administrators; the server starts on a database upgraded from `main`.
**QA looks at:** the role matrix on such a database, a custom role, the 27 operations against design section 8 and A10 section 9, the size of the `openapi.json` diff. Security review of `access.rs`.

**After the merge the contract is frozen.** P2a and P3a start.

---

## Task P2: Items, labels, people, board, my work

### P2a: store, items, activity, people

**Bot:** Egret Backend (isolation, permissions, concurrency). **Needs:** P1. **Branch:** `feat/plan-p2a`.

**Interfaces — Produces:**

```rust
// store.rs: the only code that writes plan.items, assignees, item_labels and activity events
pub enum ItemChange { Create(PlanCreateItem), Update { number: i32, patch: PlanUpdateItem }, Delete { number: i32 } }
pub struct Written { pub id: Uuid, pub number: i32, pub fields: Vec<&'static str>, pub assigned: Vec<Uuid> }      // `assigned`: newly added people, for P5
pub async fn write_item(tx: &mut PgConnection, ws: Uuid, actor: Uuid, change: ItemChange) -> PlanResult<Written>;
pub async fn lock_items(tx: &mut PgConnection, ws: Uuid, numbers: &[i32]) -> PlanResult<Vec<ItemRow>>;             // one statement, ORDER BY number
pub async fn add_event(tx: &mut PgConnection, ws: Uuid, item: Uuid, actor: Uuid, event: &str, data: Value) -> PlanResult<()>;
// rules.rs: pure
pub fn clean_name(field: &'static str, s: &str, max: u32) -> Result<String, PlanError>;                             // titles, and label names in P2c
pub fn check_type_change(from: PlanItemType, to: PlanItemType, has_children: bool, parent_after: Option<PlanItemType>) -> Result<(), PlanError>;
pub fn closed_at(from: PlanStatus, to: PlanStatus, was: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<DateTime<Utc>>;
// read.rs
pub async fn load_items(db: &Db, ws: Uuid, ids: &[Uuid]) -> PlanResult<Vec<PlanItem>>;                              // order of `ids`, fixed number of queries
pub async fn load_detail(st: &PlanState, ctx: &WorkspaceContext, number: i32) -> PlanResult<PlanItemDetail>;
// people.rs
pub async fn readers_among(st: &PlanState, ws: Uuid, users: &[Uuid]) -> PlanResult<HashSet<Uuid>>;                  // active members who hold plan:read
pub async fn search(st: &PlanState, ctx: &WorkspaceContext, q: &str) -> PlanResult<Vec<PlanPerson>>;
```

**How a write runs:** gate → `body::<T>` → rate limit, key `ctx.principal.user_id` → `readers_among` for added people → transaction: `lock_items` (the item and its new parent together) → checks → counter (create only) → rows → one event per changed field → commit → audit.
A number is `INSERT INTO plan.counters VALUES ($1, 1) ON CONFLICT (workspace_id) DO UPDATE SET last_number = plan.counters.last_number + 1 RETURNING last_number`; the limit of 20,000 is counted after it, under its lock.

- [ ] **Step 1: failing unit tests**, in `rules.rs`.

| Test | Cases |
|---|---|
| `titles` | trimmed; empty, spaces only, 201 characters, newline, NUL, U+202E, U+2066 to U+2069, U+200E, U+200F **anywhere** refused; Vietnamese, emoji and Arabic text accepted |
| `type_changes` | all 9 pairs, with and without children and parent. epic↔issue and task→issue pass without children; issue→epic drops the parent; anything → task needs an issue as parent in the same request, else `InvalidParent` |
| `closing` | done and cancelled set it; done → cancelled keeps the first time; leaving clears it |

- [ ] **Step 2: run, see it fail, implement, see it pass. Commit** `feat(plan): item rules`.
- [ ] **Step 3: failing tests**, `B/tests/items.rs`.

| Test | Asserts |
|---|---|
| `create_defaults` | only a title: issue, backlog, priority 0, number 1 then 2, key `EG-1`; a second workspace starts at 1 |
| `numbers_are_unique_under_load` | 50 creates at once: 1 to 50, no gap, no error |
| `deleted_numbers_are_not_reused` | the next number follows; the deleted one is 404 on every route |
| `two_writers_on_one_text` | both read version 1; the first gets 2; the second 409 `plan_item_stale` with `details.current` = title, description, version 2; the stored text is the first's |
| `status_write_does_not_touch_text` | version stays; a text write with version 1 after a status write passes |
| `text_without_version` | 400 `invalid_input`; the same text again changes nothing and needs a version too |
| `parent_rules` | unknown, deleted, other workspace, wrong level, itself: the same 422 body |
| `child_101_is_refused` | also with two creates at once at 99: exactly one passes; also by moving an item |
| `delete_and_add_child_together` | 20 rounds: either the parent is deleted and the child refused, or 409 `plan_has_children`; never a live child of a deleted parent |
| `two_moves_across_do_not_deadlock` | A to parent B and B's sibling to parent A at once, 20 rounds |
| `delete_rules` | with children 409; not the creator 403 `plan_not_author`; with `plan:manage` 204; creator deleted: only `plan:manage` |
| `limits` | 11 assignees, 21 labels: 422 `plan_too_many` with field and max; item 20,001 (rows by SQL) 409 `plan_limit_reached`; write 61 in a minute 429; reads are not counted |
| `references` | unknown label 422; description of 60,001 characters 422; a person twice in the list counts once |
| `every_status_to_every_status` | 36 pairs by a person |
| `events_and_audit` | one event per changed field with from and to; none when nothing changed, and `updated_at` stays; audit `plan_item:create\|update\|delete` without title or text; under impersonation the real admin is named |
| `activity_pages` | oldest first, `kind`, `limit`, cursor; events of one write keep their order; `kind=comment` is empty |
| `viewer_flags` | reader, writer, creator, manager against `can_*` and `why_not_*`; asking for flags writes no denied decision |
| `detail_of_an_epic` | children by number, counts of done and cancelled, at most 100; `reviews: []`, `objects_count: 0` |
| `query_count_is_fixed` | detail with 1 and with 60 children runs the same number of statements. Counts `sqlx::query` tracing events; first proves that the counter sees a known query [A] |

- [ ] **Step 4: failing tests**, `B/tests/people.rs`: `only_plan_readers_are_offered` (a viewer is not), `members_through_a_group_are_offered`, `inactive_removed_and_service_accounts_are_not`, `a_deny_grant_counts`, `the_caller_is_always_offered` (a platform admin who is no member),
  `unknown_and_not_allowed_give_one_answer` (422 `plan_person_not_allowed`, same body), `a_kept_assignee_who_lost_access_does_not_block_other_edits` (only **added** people are checked), `equal_names_get_a_hint` (never the full email), `percent_and_underscore_are_plain`,
  `q_over_100_characters` (400), `at_most_10`, `a_failed_probe_offers_nobody`.
- [ ] **Step 5: failing tests**, `B/tests/isolation.rs`: `other_workspace_equals_unknown` calls every operation that is not in `STUBS` from workspace A with item number, label, person and parent of workspace B, and with random ones; status and body are equal. The list comes from
  the OpenAPI document, so a later endpoint cannot be forgotten. `numbers_do_not_cross`: EG-1 exists in both and each gets its own.
- [ ] **Step 6: run** the three files. Expected: red, 501. **Implement** `store`, `read`, `people`, then handlers 2 to 5, 7 and 15; take them out of `STUBS`. Run. Expected: green.
- [ ] **Step 7: mutations.** (1) Drop `workspace_id` from the item lookup; (2) lock the parent after counting; (3) compare `text_version` before the transaction; (4) `max(number) + 1` instead of the counter; (5) check all assignees instead of added ones; (6) use `authorize` instead of `probe` for flags. Plus two of your own.
- [ ] **Step 8: clippy, `NT egret-plan contract`, commit** `feat(plan): items, activity and people`.

**Acceptance.** Items can be made, edited and deleted by API in a workspace without dbt. **QA looks at:** isolation, two clients on one text, numbers after deletes, what a viewer and a guest get. Security review of `people.rs`.

### P2b: lists, board, my work

**Bot:** Egret Backend DS. **Needs:** P2a merged. **Branch:** `feat/plan-p2b`. Reads only.

```rust
// query.rs
pub struct Filters { … }   pub enum Sort { Updated, Priority, Due, Number }
pub fn parse_filters(raw: Option<&str>, for_board: bool, me: Uuid) -> Result<Filters, PlanError>;     // pure
pub fn encode_cursor(sort: Sort, last: &SortKey) -> String;   pub fn decode_cursor(sort: Sort, c: &str) -> Result<SortKey, PlanError>;   // pure
pub async fn page_ids(db: &Db, ws: Uuid, f: &Filters) -> PlanResult<(Vec<Uuid>, Option<String>)>;     // then read::load_items
pub async fn counts(db: &Db, ws: Uuid, f: &Filters) -> PlanResult<BTreeMap<PlanStatus, i64>>;
```

- [ ] **Step 1: failing unit tests.**

| Test | Cases |
|---|---|
| `filters_accept` | every name of the contract; comma lists; `label` twice; `parent=none`; `assignee=me,none`; each of the ten kinds in `delivers` |
| `filters_refuse` | unknown name (`stage`, `project` too), unknown value, a name given twice other than `label`, `limit` 0 and 101, `status`, `sort`, `cursor`, `limit` on the board, `due_before=2027-02-30`, `q` over 100 characters: 400 `invalid_input` |
| `cursor_round_trip` | each sort, with an empty due date; a cursor of another sort, a cut one, random text, a negative number: `invalid_cursor` |

- [ ] **Step 2: run, see it fail, implement, see it pass. Commit** `feat(plan): list filters and cursors`.
- [ ] **Step 3: failing tests**, `B/tests/lists.rs`.

| Test | Asserts |
|---|---|
| `each_filter` | on 40 rows against a hand-written set per filter; two filters together are "and"; two labels are "all of these" |
| `search` | `%` and `_` are plain; `EG-12` and `eg-12` find number 12; `12` searches titles; `#12` does not find EG-12; upper and lower case in Vietnamese titles |
| `counts` | ignore `status`, honour the rest; six keys, also at 0 |
| `sort_order` | priority 1, 2, 3, 4, then 0; due earliest first, empty last; ties by `updated_at` down, then id. The rows are inserted in another order |
| `pages_do_not_repeat_or_skip` | 120 items, each sort, limit 50, many equal keys |
| `a_change_between_pages_is_no_error` | the page still answers; the moved row may show twice or not at all |
| `delivers` | rows in `item_objects` by SQL: an item with that kind, planned ones too; an epic matches through a child; **the answer holds no object id, name or kind** |
| `board` | five columns in order, each in the order of K7; total and 50 cards; done older than 14 days left out of both; without `type` all three types are there |
| `my_work` | only assigned to me and open, at most 50, ordered like the board; `mentions: []`, `reviews: []`, `unread: 0`; nothing from another workspace |
| `deleted_items_are_nowhere` | list, counts, board, my work, children count |
| `query_count_is_fixed` | list and board with 1 and with 60 items |

- [ ] **Step 4: run** `NT egret-plan lists`: red. **Implement** with `sqlx::QueryBuilder` and bound values only. Handlers 1, 6, 16; take them out of `STUBS`. Run: green.
- [ ] **Step 5: mutations.** (1) Priority 0 first; (2) cursor without the id; (3) counts with `status`; (4) `label` as "any of"; (5) drop `workspace_id` in the `delivers` subquery. Plus at least two of your own, listed in the report.
- [ ] **Step 6: clippy, `NT egret-plan contract`, `NT egret-plan isolation`, commit** `feat(plan): lists, board and my work`.

**Acceptance.** Every filter works by API. **QA looks at:** SQL built from values, isolation of `parent`, `label` and `assignee` filters, equal sort keys.

### P2c: labels

**Bot:** Egret Backend DS 2. **Needs:** P2a merged; runs beside P2b. **Branch:** `feat/plan-p2c`.

**Produces:** `labels::{list, create, update, delete}(db: &Db, ws: Uuid, …)`.

- [ ] **Step 1: failing tests**, `B/tests/labels.rs`: `create_and_list` (by name, case ignored), `default_colour_is_gray`, `same_name_other_case` (409 `plan_label_exists` on create **and** rename; its own name in other case passes), `epic_is_reserved` (`epic`, `EPIC`, ` epic `: 409, because A12 uses it),
  `names` (1 to 50 characters after trimming, same refused characters as titles, anywhere in the name), `unknown_colour` (400), `label_201` (409 `plan_limit_reached`), `delete_removes_from_items` (items stay, one event each, `updated_at` stays), `other_workspace_equals_unknown` (PATCH and DELETE),
  `a_reader_cannot_write` (403), `audit_has_no_name` (`plan_label:create|update|delete`), `two_creates_at_once` (one 201, one 409, never 500), `writes_count_in_the_rate_limit`.
- [ ] **Step 2: run:** red. **Implement** with `rules::clean_name` and `store::add_event`. Handlers 11 to 14; take them out of `STUBS`. Run: green.
- [ ] **Step 3: mutations.** (1) Compare names without `lower`; (2) drop `workspace_id` in DELETE; (3) check `epic` before trimming. Plus at least two of your own.
- [ ] **Step 4: clippy, commit** `feat(plan): labels`. After P2b and P2c the later of the two regenerates `platform/reference/rest-api/plan.md` in the docs repository, saying which routes are not there yet.

---

## Task P3: Screens

Five pull requests: P3a → P3b, P3c and P3d → P3e.

**Before P2 is merged** the pages run on `V/__tests__/fakePlanServer.ts`, an in-memory server typed with the **generated** types, so a contract change stops the build:

```ts
export class FakePlanServer {
  constructor(o?: { items?: PlanItemDetail[]; permissions?: string[]; features?: string[]; delayMs?: number });
  failNext(method: string, path: RegExp, status: number, body: ErrorBody): void;
  handle(method: string, path: string, body?: unknown): { status: number; body?: unknown };
}
export const seedPlan: () => PlanItemDetail[];   // 2 epics, 12 issues, 5 tasks; every status, long, Vietnamese and right-to-left titles
```

It keeps `text_version`, filters, counts, limits and child rules, and refuses unknown filters. It serves vitest and Playwright (`tests/e2e/planMock.ts`). Mock tests prove the screen, not the server: `plan-real.spec.ts` in P3e closes that gap.

**Every P3 pull request** runs its Playwright file on the mock at 1440, 1024 and 390 px, light and dark: no axe violation, no sideways scroll, no request to another host, no console error.
`EGRET_E2E_PLAN_MOCK=1 EGRET_E2E_BASE_URL=http://127.0.0.1:<port> npx playwright test <file>` through `egret-build node`; the Vite server runs in its own `systemd-run` scope; screenshots go to `EGRET_E2E_SHOTS`, outside git.

### P3a: the area, client, filters

**Bot:** Egret Frontend (guards, header and shared layout). **Needs:** P1. **Branch:** `feat/plan-p3a`.

| Path | Page |
|---|---|
| `/plan` | the workspace the entry would open; `/` if there is none |
| `/plan/:workspace` | the last view used (`egret.plan.view`), first time `board` |
| `/plan/:workspace/{my-work,board,issues,epics,labels}` | the views |
| `/plan/:workspace/:key` | the item, for example `/plan/acme/EG-12`; any other word is not found |

```ts
// auth/appAccess.ts
export type AppArea = "explore" | "plan" | "governance" | "control-plane" | "pipelines";
export const isWorkspaceArea = (a: AppArea) => a === "explore" || a === "plan" || a === "pipelines";
export function qualifiesForPlan(w): boolean;                 // feature `plan`, `plan:read` (or permissions unknown), not a shared workspace
export function planTargetWorkspace(workspaces, current, last): string | null;      // shares one function with pipelinesTargetWorkspace
// lib/planRoutes.ts: pure
export const planPath = (ws: string, rest?: string) => string;   export const itemPath = (ws: string, n: number) => string;
export function parseItemKey(key: string): number | null;     // "EG-12", "eg-12"; not "12", "#12", "EG-012", "EG-12x"
export function planPathAfterSwitch(pathname: string, ws: string): { path: string; kept: boolean };
// api/plan.ts
export const planKeys: { all(ws); list(ws, f); board(ws, f); detail(ws, n); activity(ws, n); labels(ws); people(ws, q); myWork(ws) };
export function usePlanItems(ws, f); usePlanBoard(ws, f); usePlanItem(ws, n); usePlanActivity(ws, n); usePlanLabels(ws); usePlanPeople(ws, q); useMyWork(ws);
export function useCreatePlanItem(ws); useUpdatePlanItem(ws); useDeletePlanItem(ws); useSavePlanLabel(ws); useDeletePlanLabel(ws);
// planUi.ts: full Records of the generated types
export const STATUS_LABEL, STATUS_TONE, PRIORITY_LABEL, TYPE_LABEL;
export function isOverdue(due: string | null, status: PlanStatus, today: string): boolean;
// usePlanFilters.ts: the URL is the only state (FE-PAGE-2)
export function usePlanFilters(): { filters: PlanFilters; set(p: Partial<PlanFilters>): void; clear(): void };
```

- [ ] **Step 1: failing tests for access and paths.** `appAccess.test.ts`: `/plan`, `/plan/acme`, and **not** `/planning` or `/explore/plan`; `qualifiesForPlan` for feature off, no `plan:read`, permissions unknown, shared workspace; every existing case passes unchanged. `planRoutes.test.ts`: keys, and a switch from
  `board` keeps `board`, from `EG-12` goes to `board` with `kept: false`; query and hash are dropped. `useWorkspaceFeatures.test`: `plan` is in `ALL_FEATURE_KEYS`; `useDefaultExplorePath` never answers it.
- [ ] **Step 2: failing tests for the frame**, `V/__tests__/PlanRoutes.test.tsx`.

| Test | Asserts |
|---|---|
| `side_menu` | group "Plan" with My work, Board, Issues, Epics, Labels; exactly one is current; on an item none; nothing of Explore or Pipelines; the heading differs from all others |
| `feature_off`, `no_permission` | `Forbidden` inside the frame, the second names `plan:read`; no request to `/plan` was made |
| `item_route` | `EG-12` and `eg-12` open the item; `EG-x`, `12`, `foo` are not found; `board` is not an item |
| `last_view` | remembered; blocked `localStorage` does not break |
| `switch_workspace` | lists only workspaces with Plan and stays in the area; from an item to the board with "That page is not in Beta: opened Board." |
| `plan_entry_rules` | with the entry switched on in the test: shown in the rules of `qualifiesForPlan`, order Explorer, Plan, Pipelines, Governance, Control Plane; an editor without dbt sees Explorer and Plan |

- [ ] **Step 3: failing tests for filters and labels.** Round trip of each filter; an unknown value in the URL is dropped before the request; Back returns to the last filter; `isOverdue` (today is not overdue; done and cancelled never; the person's own date at 23:30 and 00:30).
- [ ] **Step 4: run** `npx vitest run src/routes/plan src/auth src/lib src/components/layout src/hooks`: red. **Implement.** `PlanArea` in `App.tsx` is a copy of `PipelinesArea` with `feature="plan"`. `Header`, `Sidebar` and `WorkspaceSwitcher` use `isWorkspaceArea` instead of the two-way tests.
  The header entry ("Plan", icon `SquareKanban` [C, lucide-react 1.31.0]) is written behind `const PLAN_ENTRY = false`, which P3e removes. Eight `--label-*` background and text pairs in `index.css`, at least 4.5:1 in both themes. Run: green, the older layout tests unchanged.
- [ ] **Step 5: five entries fit.** Failing first, `plan-area-mock.spec.ts`: an administrator with all five entries at 1440, 1280, 1024, 768 and 390 px: the avatar is inside the window, nothing overlaps, the workspace name shows at least 6 characters from 640 px up. **Implement:** with five entries the labels
  show from 1280 px (icons below); on a phone with five entries they fold into one "Apps" menu button (`AppsMenu.tsx`) with names and the current one marked. With four or fewer nothing changes. The arithmetic for 390 px: nine buttons of 36 px, the logo of 32 px, the gaps and the padding make about 408 px.
- [ ] **Step 6: lazy chunk and axe.** `scripts/assert-plan-lazy.mjs` after `assert-dbt-lazy.mjs`, marker "Plan your first piece of work" (P3a puts it in the empty state of the board placeholder); script `test:bundle:plan`; one step in `ci.yml` beside `test:bundle:dbt`. `axe-core` `4.14.0` becomes a direct dev dependency, lock file edited
  without `npm ci`; `tests/e2e/axe.ts` exports `expectNoAxeViolations(page)` for WCAG 2.2 A and AA. Prove it: a button without a name must fail. The Lead confirms the lock file with a clean install outside the worktree.
- [ ] **Step 7: mutations.** (1) Let a shared workspace qualify; (2) leave `plan` out of `ALL_FEATURE_KEYS` (a flash of Forbidden); (3) `appForPath` with `startsWith("/plan")`; (4) import a page eagerly; (5) `parseItemKey` accepts `#12`. Plus two of your own.
- [ ] **Step 8: frontend gate, commit** `feat(frontend): plan area, client and filters`.

**Acceptance.** `/plan/<ws>` works by its URL with placeholders; no visible change anywhere else. **QA looks at:** header at all widths with 2 to 5 entries, keyboard use of the Apps menu, Pipelines and Explore switching as before.

### P3b: issues, epics, new item

**Bot:** Egret Frontend DS. **Needs:** P3a. **Branch:** `feat/plan-p3b`.

**Produces:** `QuickAdd({ ws, defaults, label })`, `NewItemDialog({ ws, open, defaults, onOpenChange })`, `LabelPicker({ ws, value, onChange, disabledReason })`, `PeoplePicker({ ws, value, max, onChange, disabledReason })`. P3c and P3d use them; their props are final after this merge.

- [ ] **Step 1: failing tests**, in `V/__tests__/`.

| Test | Asserts |
|---|---|
| `issues_table` | key, title, status, assignees, priority, due date, deliverables (a number with an icon and a name, nothing at 0), updated; sorting sets the URL; the title is the link; "Deleted user"; uses `ListPageShell` and `ui/table` |
| `edit_in_place` | status, assignee, priority: menu, optimistic, returned with the server's message on error; other rows do not jump |
| `epics_table` | progress "3 of 5 done", cancelled not counted; 0 children has no bar and no division by zero |
| `quick_add` | `userEvent.type` a title, Enter: added, field empty, **focus still there**; a second title; empty and spaces only: nothing sent; error keeps the text; Enter twice quickly: one item; Enter that ends an IME composition: not sent |
| `new_item_dialog` | title, description, type; a task needs an issue; the sentence "Everyone who can read plans can read this."; focus returns to the button; Escape with text asks first; error keeps everything |
| `label_picker_creates` | unknown name creates and sets the label; `plan_label_exists` picks the existing one; at 20 it says so |
| `people_picker` | typing letter by letter: one request after the pause, the last answer wins; the hint shows for equal names; `plan_person_not_allowed` is shown at the field |
| `states` | skeleton with a working toolbar; empty workspace "Plan your first piece of work" with one field; nothing matches with "Clear filters"; error with Retry; read only: controls disabled with the reason |
| `no_words_of_dbt` | the rendered pages never say change request, stage, environment, branch, release |

- [ ] **Step 2: run:** red. **Implement.** Run: green. `plan-lists-mock.spec.ts`: both pages, dialog, states; at 390 px tables become cards and targets are at least 44 px.
- [ ] **Step 3: mutations.** (1) Clear the quick-add text on error; (2) count cancelled children; (3) keep filters in component state; (4) let an older people answer replace a newer one. Plus at least two of your own.
- [ ] **Step 4: frontend gate, commit** `feat(frontend): plan issues, epics and new item`.

### P3c: item and epic page

**Bot:** Egret Frontend (untrusted Markdown, text conflict). **Needs:** P3a; the pickers of P3b (starts with steps 1 and 2 if P3b is not merged). **Branch:** `feat/plan-p3c`.

**Layout, as in the mock.** Main column: title, description, **Deliverables**, children with quick add, **Comments**. Side column: status, assignee, stage, **Reviews**, priority, due date, labels, epic. P3 leaves the bold ones and the stage out completely, with no empty card: P4 puts
`DeliverablesCard` between description and children, P5 the comment box above the activity and `ReviewsCard` in the side column. The page is a list of cards in that order, so each later task adds one line. An epic uses the same page without epic field; "Delivers" comes with P4.

- [ ] **Step 1: failing tests for `PlanMarkdown({ source })`.** It reuses `classifyHref` and `safeUrlTransform` [C, `components/dbt/markdownSafe.ts`]; the file moves to `F/lib/markdownSafe.ts` with a re-export, so the area does not import from the dbt folder.

| Input | Expected |
|---|---|
| `<script>`, `<img onerror>`, `<iframe>`, `<style>` | text or nothing; no such element |
| `[x](javascript:…)`, `data:`, `vbscript:`, upper case, tabs, entities | no link |
| `![a](https://x.test/p.png)`, and a reference image | a link with the text; **no `img`, no request** |
| `[x](https://x.test)` | `rel` has `noopener noreferrer nofollow` |
| `EG-12`, `#12` | plain text |
| table, task list, code | shown; wide code scrolls in its own box |
| title or label with Markdown or HTML | plain text everywhere, also in the document title |

- [ ] **Step 2: failing page tests.**

| Test | Asserts |
|---|---|
| `conflict_keeps_both_texts` | save gets 409: both texts side by side; "Keep mine" sends the new version number; "Use theirs"; editing; a second 409 works too. Nothing is saved before the choice |
| `refetch_does_not_replace_typed_text` | new data arrives while typing: the text stays |
| `draft_survives_leaving` | unsaved text, link away, come back: offered with "Restore" and "Discard", kept per workspace, item and person; gone after saving and after logging out; reload warns (K8) |
| `save_with_the_keyboard` | Ctrl+Enter and Cmd+Enter |
| `write_and_preview` | tabs; the preview uses `PlanMarkdown` |
| `children_quick_add` | issue under an epic, task under an issue, none under a task; child 101 shows the server's message |
| `finish_an_epic` | all children done: "Mark as done" |
| `side_panel_edits` | each field; null clears; a refused person shows why; only the changed field is sent |
| `delete` | the dialog names the key; `why_not_delete` shown; afterwards back to the list it came from |
| `activity` | events in words; an unknown event kind does not break; a failed card has its own Retry and the page works |
| `bad_keys` | deleted and unknown: not found with a link to the plan |
| `left_out` | no Deliverables, Comments, Reviews or stage, and no request for them |

- [ ] **Step 3: run:** red. **Implement.** Run: green, and the tests of the moved Markdown file unchanged. `plan-item-mock.spec.ts`: page, conflict, not found; at 390 px the side column is under the title; an image in the text makes no outside request.
- [ ] **Step 4: mutations.** (1) Remove the image override; (2) resend with the old version; (3) reset the editor when data changes; (4) leave out `nofollow`; (5) send all side fields on each edit. Plus two of your own.
- [ ] **Step 5: frontend gate, commit** `feat(frontend): plan item page`.

**QA looks at:** a hostile description, two browsers on one text, a draft after a change of user. Security review of `PlanMarkdown`.

### P3d: board

**Bot:** Egret Frontend (drag, focus, refresh against move). **Needs:** P3b. **Branch:** `feat/plan-p3d`. After P3c, same bot.

**Produces:** `useBoardMove(ws, filters): { move(n: number, to: PlanStatus): void; pending: ReadonlySet<number> }`.

A card shows key, epic, title, assignees, priority, due date and the number of deliverables (nothing at 0); room for the stage is one optional line that P7 fills. The board asks for `type=issue`; the type filter adds others. Quick add stands at the end of each column and creates in that status.
A card moves by drag and by the **status select on the card**, which is the "Move to" action of A10 section 11.

- [ ] **Step 1: failing tests.**

| Test | Asserts |
|---|---|
| `five_labelled_lists` | each column a list with name and total; empty columns stay; a full column and Done link to the filtered list; Cancelled opens Issues (K6) |
| `quick_add_in_a_column` | creates with the column's status; the card takes its place by order; the filter `assignee=me` and an item that does not match: it says "Added EG-20. Your filters hide it." with a link |
| `move_by_select` | every column offered; the card moves at once; **focus on the moved card's select**; live region "EG-12 moved to Ready" |
| `failed_move_returns` | back in its column and place, the message says why, focus kept |
| `move_by_drag`, `move_by_keyboard_drag` | mouse; Space, arrows, Space; Escape sends nothing; dropped on its own column sends nothing |
| `no_order_is_promised` | dropping between two cards changes the status only |
| `refresh_does_not_undo_a_move` | a refresh that started before the move does not bring the card back |
| `refresh_rules` | every 30 s while visible, none while hidden, at once on focus; paused during a drag and an open select |
| `two_quick_moves` | the last wins on screen and on the server, also when the answers arrive in reverse |
| `read_only` | no drag; the select is disabled with the reason; no quick add |
| `narrow` | one column with a selector; the status select works |
| `reduced_motion` | no movement animation |

- [ ] **Step 2: run:** red. **Implement.** Run: green. `plan-board-mock.spec.ts` drags with a real mouse and a real keyboard, and once with 5 × 50 cards.
- [ ] **Step 3: mutations.** (1) Do not cancel a running refresh on move; (2) do not restore on error; (3) focus the body after a move; (4) keep refreshing while hidden. Plus two of your own.
- [ ] **Step 4: frontend gate, commit** `feat(frontend): plan board`.

### P3e: my work, labels, shortcuts, the entry, real check, docs

**Bot:** Egret Frontend DS; Egret Frontend takes over after two failed fix rounds. **Needs:** P3c, P3d, P2b, P2c. **Branch:** `feat/plan-p3e`.

**Produces:** `usePlanShortcuts({ enabled, onNew, onSearch, onMove, onOpen, onEdit })`, preference `egret.plan.shortcuts`.

- [ ] **Step 1: failing tests for shortcuts:** each key of A10 section 11; `j` and `k` stop at the ends; **no effect** while a field, editable text, open menu, listbox or dialog has the focus, during IME composition, with Ctrl, Cmd or Alt, or on key repeat of `c`; typing `cs/jk?` with `userEvent.type` in the search, quick add
  and description opens nothing; switched off: single keys do nothing and the list still opens from its button; listeners are gone outside the area.
- [ ] **Step 2: failing tests for the two pages.** My work: my open items by status, nothing assigned says so with a link to the board; the blocks for mentions and reviews appear only with entries. Labels: list, create, rename, colour, delete with the number of items that lose it (from `GET items?label=<id>&limit=1`, the sum of `counts`);
  `plan_label_exists` at the field; read only.
- [ ] **Step 3: failing test for the entry:** `plan_entry_rules` without the switch in the test. **Implement** steps 1 to 3 and remove `PLAN_ENTRY`. Run: green. Existing header tests that count entries now name Plan only where the fixture has the feature.
- [ ] **Step 4: `plan-keyboard-mock.spec.ts`, without a mouse:** open the plan from the header, create an issue, set priority and assignee, move it to Done on the board, open it, add a task, go back. Focus is visible at each step.
- [ ] **Step 5: `plan-real.spec.ts` on a real backend, in a workspace where dbt is off:** an epic, an issue, a task; two browsers and a conflict; a move on the board; labels; a second user with `plan:read` only sees disabled controls; a viewer has no entry and gets Forbidden by the URL; a user of another workspace gets not found;
  the feature switched off: the entry is gone after a reload.
- [ ] **Step 6: mutations.** (1) Leave out the menu check in the shortcuts; (2) show the entry without `plan:read`; (3) ignore the shortcut switch; (4) show empty blocks in My work. Plus at least two of your own.
- [ ] **Step 7: docs** in `egret-data/docs`, own worktree from `origin/main`: new `platform/plan/index.md` (what epics, issues and tasks are, statuses, board, my work, labels, shortcuts, limits, who can read, how an administrator switches it off or gives viewers access); `sidebars-platform.ts`; the page on workspace features; `permissions.md` if it moved.
  It says what is not there yet: deliverables, comments, reviews. Screenshots in `static/img/platform/plan/` at `deviceScaleFactor: 2`, cut to what they explain: board, issues, item, conflict, my work; the board also dark and on a phone. Pictures that show the header are listed for the Lead, who decides which are taken again. `npm run build` there is green.
- [ ] **Step 8: frontend gate, commit** `feat(frontend): plan entry, my work, labels and shortcuts`.

**Acceptance of P3.** A team of two without dbt plans, moves and finishes work with no setup. **QA looks at:** each state of A10 section 10.1 by hand; keyboard only; a screen reader reading of one move; 390 px; light and dark; wording (FE-COPY); the pages against the approved mock; the docs against the screen.

---

## Left ready for P4 to P9

| Task | What P1 to P3 leave |
|---|---|
| P4 | `item_objects`; routes 19 to 24 as stubs in `api/objects.rs`; `delivers` on the server; `objects_count`; a place for the card and the toolbar filter. P4 adds the trait `PlanTargets`, the registry in `PlanState`, and "move to in progress, if it is before it" as a new `ItemChange` |
| P5 | `comments` (events in use), `notices`, `reviews`; routes 8 to 10, 17, 18, 25 to 27 as stubs in their own files; `readers_among` and people search; `Written.assigned`; `PlanMarkdown`; blocks in My work |
| P6 | One write function to hook into. P6 adds `item_changes`, `dbt_project_id`, the fields and routes for changes, and the port `PlanChanges`. T3 of the older plan stays valid for text parsing, the hook in `apply_pr` and its tests |
| P7, P8 | An optional stage line on the card; `design_id` and `branch` as new columns |
| P9 | `query_count_is_fixed`, the axe helper, `plan-real.spec.ts` as the start of both journeys |

## Order and assignment

```
0 → P1 ─┬─ P2a ─┬─ P2b ─────────────────┐
        │       └─ P2c ─────────────────┤
        └─ P3a ─── P3b ─┬───────────────┼─ P3e
                   P3c ─┴─ P3d ─────────┘
```

| Task | Bot | Needs | Side by side with | Why this bot |
|---|---|---|---|---|
| P1 | Egret Backend | 0 | nothing | migration, permissions, contract |
| P2a | Egret Backend | P1 | P3a, P3b, P3c | isolation, concurrency |
| P2b | Egret Backend DS | P2a | P2c, P3 | reads with a full table of cases |
| P2c | Egret Backend DS 2 | P2a | P2b, P3 | clear and small |
| P3a | Egret Frontend | P1 | P2a | guards and shared layout |
| P3b | Egret Frontend DS | P3a | P3c | known patterns |
| P3c | Egret Frontend | P3a, pickers of P3b | P3b | untrusted text, conflicts |
| P3d | Egret Frontend | P3b, P3c | P2b, P2c | drag, focus, refresh |
| P3e | Egret Frontend DS | P2b, P2c, P3c, P3d | nothing | known patterns, docs |

Egret QA reviews each pull request before the next task that needs it. At most two fix rounds, then a stronger bot takes over. P1, P2a and P3c also get a security review. For few CI runs the Lead joins them into three batches: P1; P2 with P3a and P3b; P3c to P3e.
None of these tasks touches a crate of the Airflow slices, except `openapi.json` and the generated client, which the later merge regenerates.

## Kế hoạch dọn dẹp

| What | Who | When |
|---|---|---|
| Worktrees `wt/spec-airflow-a10`, `wt/plan-airflow-a10` and their branches | Lead | When these documents are merged |
| Worktree `wt/plan-<task>` and branch `feat/plan-<task>` for each of the nine tasks; docs worktrees `wt/docs-plan-p1`, `-p2`, `-p3e` | Lead: `git worktree remove`, `git worktree prune`, delete the local and remote branch | Right after each merge |
| Test Postgres `plan-<task>-pg` and its volume, Vite servers, browsers, screenshots and logs outside git | The bot that made them; the report lists what was removed | End of each task |
| `/home/viethq/.cache/egret-target-plan-<bot>` | Lead | After P2c |
| Any other `target` folder; hashes older than 2 days in `egret-target/debug/build` and `incremental` | Lead | After P2c and P3e |
| `node_modules` | Stays: shared copy `wt/fe-nm-source`. Only the link in a worktree is removed | With the worktree |
| Runner images: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h`, `builder prune -af`; stopped runners | Lead | After P3e |

Before each assignment: `df -h /`. Below 200 GB free, clean first. On 2026-12-29 it showed 512 GB free.

## Not checked

- The SQL was not run. To prove first in P1: the generated column in the composite foreign key, `SET NULL (item_object_id)`, and deleting a workspace with three levels of items.
- Nothing was built, so the counts (104 permissions, 27 operations) are arithmetic, not output.
- The mock was read from the Lead's description, not from its file.
- Whether `sqlx::query` events are visible to a test subscriber (P2a). If not, count with a wrapper around the pool.
- The widths of the header with five entries are calculated from class names; P3a measures them.
- `RateLimiter` is per process: with several replicas a person gets the limit once per replica. Accepted, it protects against loops, not against attack.
- Speed. The targets of A10 section 13 are measured in P9.
- What co-editing changes in the files named here: Task 0.

## Open questions

None blocks the start. Defaults that people will see:

1. **The board shows only issues at first.** Default: yes, the type filter adds epics and tasks.
2. **The header now shows an app switch to nearly every editor**, since Plan is on by default; today it is hidden for people with Explore only. It follows from D1. Default: yes.
3. **Custom roles get no planning rights by themselves**, also when they can edit everything else. Default: yes, an administrator adds them; the release notes say so.
