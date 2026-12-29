# Airflow A10: Planning in Egret, tasks T1 to T4 — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (recommended)
> or superpowers:executing-plans, task by task. Steps use checkbox (`- [ ]`) syntax.

> **Replaced on 2026-12-29 by [Planning module, tasks P1 to P3](2026-12-29-planning-p1-p3-plan.md). Do not build from this plan.**
> Planning is now a module of its own, so places, names, tables, permissions, crate and API base changed. Task T3 below (links to change
> requests, text parsing, the hook in `apply_pr`) stays here as the input for the plan of P6.

**Status:** replaced. It was: plan only, start when Egret Sheets is finished and slice A1 is merged.

**Goal:** a small team can plan in Egret: epics, issues and tasks on a board and in lists, linked to change
requests, with a status that moves forward when a change is opened or merged.

**Architecture:** a new module `planning` in `egret-dbt` owns the items. Every write goes through one store
function. `change_store::apply_pr` calls one hook in its own transaction, which links items and moves their
status. The frontend adds pages in the Pipelines area on the generated client. The contract is merged first
(T1), so backend and frontend then work in parallel.

**Tech stack:** Rust, axum, sqlx, utoipa, Postgres 16; React, TypeScript, TanStack Query, dnd-kit,
react-markdown, vitest, Playwright.

**Spec:** `docs/en/specs/2026-12-25-airflow-a10-planning-design.md` ("the spec"), with the changes in
[Corrections to the spec](#corrections-to-the-spec). Frontend rules: `docs/en/frontend-rules.md` (`FE-…`).

**Marks:** [C] read in code at `333b2387b`; the files named here are the same on `main` at `d2ff923b3`
unless stated. [A] assumed. Nothing here was compiled, run or measured, and no SQL was executed.

**Not planned here:** T5 (release contents, stage), T6 (comments, mentions, notices, mail), T7 (start work),
T8 (linked pages), T9 (finish). [What T5 to T9 need](#left-ready-for-t5-to-t9) lists what T1–T4 leave ready.

## Global Constraints

- Every query on an item, label, link or event has `workspace_id`. Designs and change requests have no
  workspace column, so they are always reached through `dbt.projects.workspace_id`.
- Unknown, deleted and "in another workspace" give the same 404 body.
- Permissions are checked in the handler, before the body, path or query is interpreted.
- `EG-12` is an Egret item. `#12` is a GitHub number. Neither is ever read or written as the other. Egret
  never writes `Closes #N`.
- Automation moves an item only forward, never an epic, never a cancelled item, and only when the stored
  state of a change request really changes.
- No gate, approval or deployment reads an item, a label, a status or a link.
- Audit rows and log lines hold numbers and field names, never titles or text.
- Merged migrations are never edited. The migration number is the next free one, see T1 step 1.
- The contract merged in T1 is frozen. A bot that needs a change asks the Lead; nobody edits `openapi.json`
  or `frontend/src/api/generated` alone.
- Frontend: theme tokens only, no raw HTML in Markdown, no new entry in `eslint-rules/legacy.js`.
- Each task has its own worktree and branch. `npm ci` is never run in a worktree. Scratch files stay outside git.

**Commands** (run in the task's worktree):

```bash
export CARGO_TARGET_DIR=/home/viethq/.cache/egret-target-a10-<bot>      # one per bot
export DATABASE_URL=postgres://…                                        # the bot's own Postgres 16 container
~/.local/bin/egret-build rust cargo nextest run -j4 -p egret-dbt --test planning_items
~/.local/bin/egret-build rust cargo clippy -p egret-dbt --all-targets -- -D warnings
cd frontend && ~/.local/bin/egret-build node npx vitest run src/routes/pipelines/plan
```

Below, `NT <crate> <test>` means the nextest line with that crate and test file. **Frontend gate** means, in
`frontend/`: `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`, `npm run test:bundle:dbt`, each through
`egret-build node`. A test without a database must fail, not skip: never set `EGRET_ALLOW_DB_SKIP`.

## Review Focus

1. **Two changes of one item merge at the same moment and the item never becomes done**, because each still
   sees the other as open. T3b: `two_closing_changes_merging_together_finish_the_item`.
2. **A delayed or repeated host message moves an item back, or undoes what a person set.**
   T3b: `a_stale_open_delivery_after_merge_does_nothing`, `a_replay_does_not_override_a_person`.
3. **Pull request text is used to probe or change items of another workspace or project.**
   T3b: `text_never_reaches_another_workspace_or_project`.
4. **A field edit loses a colleague's text, or a saved text is overwritten without a word.**
   T2a: `two_writers_on_one_text`, `status_write_does_not_touch_text`; T4b: `conflict_keeps_both_texts`.
5. **A reader learns of designs or change requests they may not see**, through counts, errors, activity events or
   item details. T2a: `details_follow_the_readers_own_permissions`; T3b: `activity_hides_change_numbers_without_cr_read`.

---

## Corrections to the spec

The code contradicts the spec in these places. The plan uses the proposal; the behaviour the owner approved does not change.

| # | Spec | What the code has | Proposal used here |
|---|---|---|---|
| C1 | 9.1, endpoints 22 and 23: `…/change-requests/{cr}/plan` | That path answers the impact plan (`change_api.rs:123`, `:768`) | `…/change-requests/{n}/plan-items` and `…/plan-items/reverts`. For symmetry 24 is `…/deployments/{dep}/plan-items` |
| C2 | 4.1: a removed revert mark | `change_request_reverts` has no `removed_at`, so the next edit of the description would bring back a mark a person removed (6.3) | Add `removed_at`, same rule as `plan_changes` |
| C3 | 9.4: `plan_stale` | The code exists with another meaning (`egret-dbt-api/src/lib.rs:268`) and the UI maps it | `plan_item_stale`. The other codes stay as in the spec |
| C4 | 9: types prefixed `DbtPlan` | 12 types with that prefix describe the impact plan, `DbtPlanChange` among them | Prefix `DbtPlanning`, operation ids `dbt_planning_…` |
| C5 | 6.5, 15.1: module `plan/` | `crates/egret-dbt/src/plan.rs` is the impact plan, 870 lines | Module `planning/`. The URL stays `/dbt/plan` |
| C6 | 5: hook "inside `apply_pr`" | Right place, but its `kinds` cannot drive the status: after a merge, a stale delivery gives `reopened` or `closed` (computed before "merged never goes back", `change_store.rs:349`), a first sight of a merged change gives only `opened`, and a changed base branch gives nothing | The hook compares the stored row with the row being written, not `kinds` |
| C7 | 9.1: the board has no `status` filter. 10: "Cancelled is a filter" on the board | Contradiction in the spec | **Cancelled** on the board opens the Issues tab with `status=cancelled` |
| C8 | 9.2: "50 newest per column". 10: ordered by priority, due date, last update | Contradiction in the spec | The first 50 in the board's order. The rest through the link to the list |
| C9 | 10.1: warning for unsaved text, "existing hook" | `lib/useUnsavedChangesWarning.ts` covers reload and close only. The app uses `<BrowserRouter>`, so in-app links leave without a warning | The hook, plus a draft kept in `sessionStorage` and offered again on return |
| C10 | 11: "bundled axe checks run on every page" | No test uses axe. `axe-core` 4.14.0 is installed only through an ESLint plugin | T4a adds it as a direct dev dependency, same version |
| C11 | 9.4: `invalid_input` | egret-dbt has no such code; its 400 answers carry none | T1 adds the code for planning routes only |
| C12 | 10.1: theme tokens for eight label colours | `index.css` has no yellow, orange, teal or purple token | T4a adds eight `--label-*` pairs for light and dark |

**Gaps filled with a default**

| # | Gap | Default |
|---|---|---|
| G1 | Stage values before T5 | `stage`, `epic_stages`, `environments` are `null`. The filters `stage` and `closes_without_production` answer 400 `invalid_input` "not available yet". The UI shows no stage column, line or filter while it is `null` |
| G2 | Start and comment before T6 and T7 | `can_comment` and `can_start` are `false` with `why_not_start: null`. UI rule: false without a reason means "do not show it" |
| G3 | A closing line is deleted from the description | The link stays. A person removes it |
| G4 | `Closes EG-12, EG-13` | Only the first is linked, as on GitHub: every number needs its own word |
| G5 | Text in HTML comments (pull request templates) | Ignored, like code |
| G6 | Issue → task, and issue with links → epic | Refused: `plan_invalid_parent`, `plan_has_changes` |
| G7 | Epics and tasks on the board | The UI sends `type=issue`; the filter can add the others. The server has no hidden default |
| G8 | One open change of two is closed unmerged after the other merged | The item stays in review and the page offers "Mark as done" (`all_changes_merged`) |

---

## What the code does today [C]

| Topic | Behaviour | Where |
|---|---|---|
| Router and OpenAPI | `dbt_router()` and `openapi()` each merge one part per area; a test compares them | `egret-dbt/src/routes.rs:152`, `:1734`; `tests/authz.rs:369` |
| Permission check | `need_to(&st, &ctx, perm, "verb")` checks `dbt:read`, then `perm`; the 403 names the missing one | `change_api.rs:28` |
| Coded error | `DbtHttpError::design(status, code, message, details)`; body `{error, code?, details?}` | `error.rs:725`, `egret-core/src/http.rs:37` |
| Committed contract | `openapi.json` = output of `egret openapi`, byte-exact | `egret-server/src/lib.rs:1167` |
| Change request write | project `FOR SHARE` → change request `FOR UPDATE` → row → events → commit → CI | `change_store.rs:349` |
| Create a change request | checks → `host.create_pr` → `apply_pr_settled` → audit | `cr_api.rs:305` |
| Role seeding | join on the permission a role already has, plus `ws_admin` | end of `migrations/0290_dbt_designs.sql` |
| Permission list for the UI | `PAGE_PERMISSIONS`; a missing key makes a page forbidden for everybody | `egret-workspace/src/routes.rs:160` |
| A person's rights without a request | `context::for_user(db, ws, user)`, then `authz::require` | `egret-workspace/src/context.rs:232` (main) |
| Rate limit | `RateLimiter::new(max, window, lockout)`, in memory. Lockout 0 hardly limits | `egret-core/src/ratelimit.rs`, `egret-bin/src/main.rs:3908` |
| Hidden menu entry | `useDesignsAvailable` asks the API once | `frontend/src/api/designs.ts`, `Sidebar.tsx:297` |
| Markdown links | `classifyHref`, `safeUrlTransform` | `components/dbt/markdownSafe.ts` |

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Item locks | Always `SELECT … ORDER BY number FOR NO KEY UPDATE`, all items of one write in **one** statement | One order for everybody means no deadlock. Foreign key checks take `KEY SHARE`, which `FOR UPDATE` would block |
| Full lock order | project → change request → items → `plan_counters` | The first two are what `apply_pr` does |
| Children locked too | Read their numbers, lock, read again. If the set changed, roll back and repeat, 3 times, then 409 `plan_item_stale` | The set can change before the lock |
| Hook failure | A database error fails the whole `apply_pr` | Otherwise the change is recorded and its effect is lost for good. The next sync repeats it |
| Automated moves | One activity event, no audit row | A webhook has no signed-in person |
| Frozen handler layout | T1 creates one stub file per later owner | Two bots never edit one file |

## File Structure

`P` = `crates/egret-dbt/src/planning`, `F` = `frontend/src`, `V` = `F/routes/pipelines/plan`.

| Owner | Files |
|---|---|
| **T1** | `migrations/NNNN_dbt_planning.sql`; `egret-dbt-api/src/planning.rs`, and `lib.rs`, `changes.rs`, `release.rs` there; `P/mod.rs`, `P/errors.rs`, `P/api/mod.rs` and stubs `P/api/{items,labels,changes,comments,notices,start,deployment}.rs`; `egret-dbt/src/{lib,routes,error}.rs`; `egret-bin/src/main.rs`; permission files (step 4); `egret-dbt/tests/{planning_contract,planning_migration}.rs`, `tests/authz.rs`, `tests/common/mod.rs`; `openapi.json`; `F/api/generated/**`; `F/components/dbt/dbtErrors.ts`; `F/routes/dbt/deploy/deployStatus.ts` |
| **T2a** | `P/{store,rules,read,query,people}.rs`, `P/api/items.rs`; tests `planning_items.rs`, `planning_isolation.rs`, `planning_people.rs` |
| **T2b** | `P/labels.rs`, `P/api/labels.rs`; test `planning_labels.rs` |
| **T3a** | `P/text.rs` with its unit tests |
| **T3b** | `P/links.rs`, `P/api/changes.rs`; `change_store.rs` (hook only), `cr_api.rs` (create only), `change_inbox.rs` (extract one function); `P/read.rs` after T2a is merged; tests `planning_status.rs`, `planning_links.rs` |
| **T3c** | `F/components/dbt/changes/{CreateChangeRequestDialog,PlanItemsField}.tsx`, test `PlanItemsField.test.tsx` |
| **T4a** | `F/api/planning.ts`; `V/{planUi.ts,PlanBadges,PlanToolbar,QuickAdd,NewItemDialog,IssuesTab,EpicsTab,PlanPage}.tsx`, `V/usePlanFilters.ts`; `F/index.css` (label tokens); `F/routes/pipelines/PipelinesRoutes.tsx`; `F/lib/pipelinesRoutes.ts`; `frontend/package.json` and lock (axe); `V/__tests__/fakePlanning.ts`; `tests/e2e/{planMock,axe}.ts`, `planning-lists-mock.spec.ts` |
| **T4b** | `V/{PlanItemPage,DescriptionCard,ChildrenCard,LinkedChangesCard,ActivityCard,ItemSidePanel,PlanMarkdown}.tsx`; `planning-detail-mock.spec.ts` |
| **T4c** | `V/{BoardTab,BoardColumn,ItemCard,MoveMenu}.tsx`, `V/useBoardMove.ts`; `planning-board-mock.spec.ts` |
| **T4d** | `V/{MyWorkTab,ShortcutsDialog}.tsx`, `V/usePlanShortcuts.ts`; `F/components/layout/Sidebar.tsx`; `planning-keyboard-mock.spec.ts`, `planning-real.spec.ts`; docs repository |

Two files are touched by more than one task, always one after the other and never in parallel:
`tests/authz.rs` (each backend task removes its routes from `is_planning_stub`) and `P/read.rs` (T2a, then T3b).
`PlanPage.tsx` imports `BoardTab` and `MyWorkTab`, and the routes import `PlanItemPage`. T4a creates the three as
one-line placeholders that their owners replace, so no other task edits `PlanPage.tsx` or the routes.

---

## Task 0: Gate — read what was really merged

**Owner:** Lead. No code.

- [ ] Sheets is finished and A1 is merged: both exit reports exist.
- [ ] `git diff --stat 333b2387b..origin/main -- crates/egret-dbt crates/egret-dbt-api crates/egret-workspace crates/egret-core
  frontend/src/components/layout frontend/src/routes/pipelines`. Read each changed file named in this plan. Update the
  plan where a name or line moved.
- [ ] Check again: `apply_pr` still has one transaction and the lock order above; `pipelinesSection` and `PIPELINES_GROUPS` still
  exist; the path in C1 is still taken; `context::for_user` has the same signature.
- [ ] `df -h /` shows at least 200 GB free. The shared `node_modules` exists and is not inside a worktree that will be removed.

---

## Task 1: Contract, tables and permissions

**Bot:** Egret Backend. **Needs:** Task 0. **Branch:** `feat/a10-t1`.

**Interfaces — Produces:**

```rust
// egret-dbt-api/src/planning.rs: the shapes of spec 9.2, each `DbtPlanning<Name>`
pub enum DbtPlanningType { Epic, Issue, Task }
pub enum DbtPlanningStatus { Backlog, Ready, InProgress, InReview, Done, Cancelled }   // Ord in this order
// egret-dbt/src/planning/mod.rs
pub struct Planning { pub db: Db, pub item_writes: RateLimiter, pub comments: RateLimiter }  // (60,60,60), (30,60,60)
impl Planning { pub fn new(db: Db) -> Self }          // DbtState gets `pub planning: Planning`
// egret-dbt/src/planning/errors.rs
pub enum PlanError { Invalid(String), Stale { current: Value }, HasChildren, HasChanges, ChildrenLimit, LimitReached,
    LabelExists, NotAuthor, InvalidParent, PersonNotAllowed, DesignNotFound, LabelNotFound, NoProject,
    TextTooLong { field: &'static str, max: u32 }, TooMany { field: &'static str, max: u32 } }
impl From<PlanError> for DbtApiError
// egret-dbt/src/lib.rs
pub const DBT_PLAN_READ: &str = "dbt:plan:read";  pub const DBT_PLAN_WRITE: &str = "dbt:plan:write";
```

Type names where the spec's name is not enough: `ItemRef` → `DbtPlanningItemRef`, `LinkedChange` → `DbtPlanningLinkedChange`,
`ChangePlan` → `DbtPlanningChangeItems`, `DeploymentPlan` → `DbtPlanningDeploymentItems`, `Activity` → `DbtPlanningActivity`.
Path parameters: `{n}` item, `{cr}` change request, `{comment}`, `{label}`.

- [ ] **Step 1: migration number.** `git fetch`, then list `migrations/` on `origin/main` **and** on every open branch
  (`git for-each-ref`, `git ls-tree`). On 2026-12-25 `main` ends at 0308 and Sheets S5 holds 0309 to 0311; more will come.
  Take the next free number, tell the Lead, and check again right before the merge.
- [ ] **Step 2: failing migration tests** in `planning_migration.rs`. Precedent: `egret-auth/tests/migration_0212_orphan_group_grants.rs`.

| Test | Asserts |
|---|---|
| `applies_on_an_empty_database` | all ten tables and their indexes exist |
| `applies_on_a_filled_database` | two workspaces with projects, designs, change requests, releases from before: no row changed, `UNIQUE (id, workspace_id)` on projects holds |
| `roles_are_seeded` | role with `dbt:read` only gets read; with `dbt:develop` also write; `ws_admin` both; `ws_viewer` and platform-scope roles neither; a second run of the seed adds nothing |
| `a_wrong_level_is_refused` | issue under issue, task under epic, task without parent, epic with parent: each fails in the database |
| `keys_stop_other_workspaces` | parent, project, item label from another workspace: each fails |
| `type_change_with_children_is_refused` | `UPDATE type` of a parent fails on the foreign key |
| `deletes_cascade_or_detach` | project deleted: item stays, `project_id` null, `workspace_id` kept. User deleted: item stays, `created_by` null. Workspace deleted: nothing left |
| `texts_have_limits` | title of 0 and 201 characters, description of 60,001, comment of 10,001: refused. A title of 200 four-byte characters is accepted |

- [ ] **Step 3: run** `NT egret-dbt planning_migration`. Expected: fails, relation `dbt.plan_items` does not exist.
  Write the migration from spec 4.1 with these additions: `removed_at` on `change_request_reverts` (C2) and an index there on `reverts_id`;
  foreign keys to `users` as `ON DELETE SET NULL` for authors and `ON DELETE CASCADE` for assignees and notices. Seed as in `0290`:
  `('dbt:read','dbt:plan:read')`, `('dbt:develop','dbt:plan:write')`, plus `ws_admin`. Run. Expected: green.
- [ ] **Step 4: permissions.** Failing first: `catalog_drift`, `features_routes`. Then change:
  `egret-core/src/rbac.rs` (two `perm!`, group "dbt Studio", workspace scope: "View epics, issues and tasks", "Create, edit, link and comment on epics, issues
  and tasks"), `egret-dbt/src/lib.rs`, `egret-workspace/src/routes.rs` (`PAGE_PERMISSIONS` and its comment),
  `egret-perm-ir/src/egret_object.rs` (total +2; it is 100 today, read it again), `egret-controlplane/tests/catalog_drift.rs` (add the handler
  files), `egret-workspace/tests/features_routes.rs`, `egret-dbt/tests/common/mod.rs` (roles `dbt_plan_reader`, `dbt_plan_writer`,
  `dbt_plan_writer_nocr`, and `only_role`/`noread_role` for both keys).
  Run `NT egret-controlplane catalog_drift`, `NT egret-workspace features_routes`, nextest on `egret-perm-ir`. Expected: green.
- [ ] **Step 5: failing contract tests** in `planning_contract.rs`.

| Test | Asserts |
|---|---|
| `all_24_operations_are_documented` | the list of method and path, written out in the test, equals the `/dbt/plan` and `/plan-items` operations of `egret_dbt::openapi()` |
| `each_operation_checks_permissions_first` | per operation: no session 401; no CSRF header on a write 403; without `dbt:read`, without the plan permission, without `dbt:cr:read` (12, 13, 22, 23) or `dbt:release:read` (24): 403 that names the missing key, even with a broken body. With all: 501 |
| `feature_off_closes_every_route` | same answer as `GET /dbt/designs` with the feature off |
| `unknown_fields_are_refused` | an extra field in each request body is 400 `invalid_input` (tested on the types, `deny_unknown_fields`) |
| `null_and_absent_differ` | `{"due_date":null}` clears, `{}` does not touch. Same for `parent`, `project_id`, `design`, `priority` sent as 0. Uses `designs::present` |
| `every_plan_error_has_its_status_and_code` | table over all `PlanError` values against spec 9.4, with C3; `details` for stale, too long, too many |
| `responses_have_every_field` | an item with everything empty serialises all keys, `null` written out |

- [ ] **Step 6: run.** Expected: fails to compile. Then write the types, `errors.rs`, and handlers that do
  `need_to(…)` and return `DbtHttpError::NotImplemented`. Merge the router and fragment in `routes.rs`; add `planning: Planning::new(db)` in
  `main.rs:4324` and `tests/common/mod.rs:575`. Each operation has a description, its 4xx codes and its limits. Add
  `plan_items: Option<Vec<DbtPlanningItemLink>>` to `DbtCreateChangeRequestRequest`, which T1 answers with 501 when it is not empty, and `PlanMention` to
  `DbtInboxKind`. In `authz.rs` add `is_planning_stub(path)` and the new path parameters. Correct the sentence in `lib.rs` that says no route answers 501.
- [ ] **Step 7: contract files.** `egret openapi > openapi.json`, then `npm run gen:api`. Add the new codes to `dbtErrors.ts`
  (sentence and next step for each) and "Mention" to `INBOX_KIND_LABEL`, which is a full `Record` and stops compiling otherwise.
  Run `committed_openapi_json_is_current`, `NT egret-dbt authz`, `NT egret-server feature_route_coverage`, frontend gate. Expected: green, and
  a second `gen:api` changes nothing.
- [ ] **Step 8: mutations.** Each must turn a test red: (1) seed write to roles with `dbt:read`; (2) leave the permission out of `PAGE_PERMISSIONS`;
  (3) drop `parent_type` from the foreign key; (4) check the body before the permission; (5) drop `present` on `due_date`. Plus two of your own.
- [ ] **Step 9: commits** `feat(dbt): planning tables and permissions`, `feat(dbt): planning API contract`.
  The pull request ticks the Docs box: `platform/reference/permissions.md` is regenerated in the docs repository by the same bot.

**Edge cases:** `ON DELETE SET NULL (project_id)` needs Postgres 15 or newer; Egret uses 16 and 18 [C]. A generated column cannot be in a
foreign key with `SET NULL`, so the parent key stays `NO ACTION`, which is right because deletion is soft.

**QA looks at:** the permission matrix by role on a database upgraded from `main`, the 24 operations against spec 9.1 to 9.4, and that nothing visible changed in the UI.

**After the merge the contract is frozen.** T2, T3a and T4 start.

---

## Task 2: Items

### T2a: store, items API, people, board, my work

**Bot:** Egret Backend (isolation, permissions, concurrency). **Needs:** T1. **Branch:** `feat/a10-t2a`.

**Interfaces — Produces:**

```rust
// store.rs — the only code that writes dbt.plan_items, plan_assignees, plan_item_labels and activity events
pub enum Actor { User(Uuid), ChangeRequest { id: Uuid, number: i32, person: Option<Uuid> } }
pub enum ItemChange { Create(NewItem), Update { number: i32, patch: ItemPatch }, Delete { number: i32 },
    MoveForward { item: Uuid, to: DbtPlanningStatus, cause: Value }, SetProject { item: Uuid, project: Uuid } }
pub struct Written { pub id: Uuid, pub number: i32, pub fields: Vec<&'static str>, pub from: Option<DbtPlanningStatus>, pub to: DbtPlanningStatus }
pub async fn write_item(tx: &mut PgConnection, ws: Uuid, actor: &Actor, change: ItemChange) -> Result<Written, StoreError>;
pub async fn lock_items(tx: &mut PgConnection, ws: Uuid, numbers: &[i32]) -> Result<Vec<ItemRow>, StoreError>;  // sorted, one statement
pub async fn with_retry<T>(db: &Db, f: impl AsyncFn(&mut PgConnection) -> Result<T, StoreError>) -> Result<T, StoreError>; // 3 tries
// rules.rs — pure
pub fn clean_title(s: &str) -> Result<String, PlanError>;
pub fn check_type_change(from: DbtPlanningType, to: DbtPlanningType, has_children: bool, has_changes: bool, parent_after: Option<DbtPlanningType>) -> Result<(), PlanError>;
pub fn may_delete(actor: Uuid, created_by: Option<Uuid>, manages: bool) -> bool;
// query.rs — pure
pub fn parse_filters(raw: Option<&str>, for_board: bool, me: Uuid) -> Result<Filters, PlanError>;
pub fn encode_cursor(sort: Sort, last: &SortKey) -> String;  pub fn decode_cursor(sort: Sort, c: &str) -> Result<SortKey, PlanError>;
// read.rs
pub struct Reader { pub user: Uuid, pub manages: bool, pub write: bool, pub cr: bool, pub env: bool, pub release: bool, pub design: bool }
pub async fn load_items(db: &Db, ws: Uuid, ids: &[Uuid]) -> Result<Vec<DbtPlanningItem>>;   // fixed number of queries
// people.rs
pub async fn can_read_plans(st: &DbtState, ws: Uuid, user: Uuid) -> Result<bool>;           // for_user + require(read, plan:read)
```

- [ ] **Step 1: failing unit tests, `rules.rs` and `query.rs`.**

| Test | Cases |
|---|---|
| `titles` | trimmed; empty, spaces only, 201 characters, newline, NUL, U+202E, U+2066 to U+2069, U+200E, U+200F refused; Vietnamese, emoji and Arabic text accepted |
| `type_changes` | all 9 pairs, with and without children, links and parent. epic↔issue and task→issue pass; the parent is cleared unless a valid one is sent |
| `filters_accept` | every name in spec 9.3; comma lists; `label` repeated; `project=none`, `parent=none`, `assignee=me,none` |
| `filters_refuse` | unknown name, unknown value, `limit` 0 and 101, `status`/`sort`/`cursor` on the board, `stage` and `closes_without_production` (G1): 400 `invalid_input` |
| `cursor_round_trip` | each sort; with an empty due date; a cursor of another sort, a cut one, a negative number: `invalid_cursor` |
| `sort_order` | priority: 1, 2, 3, 4, then 0. Due: earliest first, empty last. Ties: `updated_at` down, then id |

- [ ] **Step 2: run, see it fail, implement, see it pass. Commit** `feat(dbt): planning rules and filters`.
- [ ] **Step 3: failing store and API tests** in `planning_items.rs`.

| Test | Asserts |
|---|---|
| `create_defaults` | type issue, status backlog, number 1 then 2; second workspace starts at 1; key `EG-1` |
| `project_defaults` | one project in the workspace: filled in. Two: null. Child: parent's project. Task with another project: 422 `plan_invalid_parent` |
| `numbers_are_unique_under_load` | 50 creates at once through `store`: numbers 1 to 50, no gap, no error |
| `deleted_numbers_are_not_reused` | delete the last, create: next number. The deleted one is 404 on every route |
| `two_writers_on_one_text` | both read version 1; first write gives 2; second gets 409 `plan_item_stale` with `details.current` = title, description, version 2; the stored text is the first's |
| `status_write_does_not_touch_text` | version stays; a text write with version 1 after a status write passes |
| `text_without_version` | 400 `invalid_input` |
| `parent_rules` | unknown, deleted, other workspace, wrong level: the same 422 body |
| `child_101_is_refused` | also with two creates at once at 99: exactly one passes |
| `delete_rules` | with children 409; other than the creator 403 `plan_not_author`; with `dbt:manage` 204; creator deleted: only `dbt:manage` |
| `project_change_with_links` | link inserted by SQL: 409 `plan_has_changes`; removed link: allowed; an issue's tasks follow it |
| `design_rules` | other project, other workspace, unknown, and one the writer may not read: the same 422; project-less epic may link any design of the workspace |
| `limits` | 11 assignees, 21 labels: 422 `plan_too_many` with field and max; item 20,001 (rows by SQL): 409 `plan_limit_reached`; write 61 in a minute: 429 |
| `unknown_references` | unknown label 422 `plan_label_not_found`, design 422 `plan_design_not_found`, project 404; description of 60,001 characters 422 `plan_text_too_long` with field and max |
| `every_status_to_every_status` | 36 pairs by a person; `closed_at` set on done and cancelled, cleared on leaving |
| `events_and_audit` | one event per changed field with from and to; none when nothing changed; audit `dbt_plan_item:create\|update\|delete` without title or text |
| `list_filters_and_counts` | each filter on 40 rows with a hand-written expected set; `counts` ignores `status`; `%` and `_` in `q` are plain characters; `q=EG-12` and `q=eg-12` find 12, `q=12` searches the title, `q=#12` does not find EG-12 |
| `pages_do_not_repeat_or_skip` | 120 items, each sort, limit 50, rows with equal keys; a changed row between pages does not break it |
| `board` | five columns in order; the order of C8; total and 50 cards; done older than 14 days left out of both |
| `my_work` | only assigned to me, open, at most 50; `mentions: []`, `reviews: []`, `unread: 0` |
| `activity_pages` | oldest first, `kind`, cursor, limit |
| `details_follow_the_readers_own_permissions` | without `dbt:cr:read`: `changes` null, count kept. Without `dbt:design:read`: `design` null, `design_hidden` true, and the design event holds no name |
| `viewer_flags` | reader, writer, creator, manager against `can_*` and `why_not_*`; G2 |
| `query_count_is_fixed` | list, board and detail with 1 and with 60 items run the same number of statements. Count `sqlx::query` tracing events; the test first proves that the counter sees a known query [A] |

- [ ] **Step 4: failing people tests** in `planning_people.rs`: `only_plan_readers_are_offered`, `members_through_a_group_are_offered`, `inactive_and_removed_are_not`,
  `unknown_and_not_allowed_give_one_answer` (422 `plan_person_not_allowed`, same body), `a_kept_assignee_who_lost_access_does_not_block_other_edits` (only
  added people are checked), `equal_names_get_a_hint` (never the full email), `q_over_100_characters` (400), `at_most_10`. The search
  takes at most 30 candidates by name, then checks each with `can_read_plans`.
- [ ] **Step 5: failing isolation tests** in `planning_isolation.rs`: `other_workspace_equals_unknown` calls every implemented operation with an item number, label id,
  design, project, person and parent of workspace B from workspace A, and with random ones; status and body are equal. `numbers_do_not_cross`: EG-1 exists in both
  and each workspace gets its own. The operation list comes from the OpenAPI document minus `is_planning_stub`, so a later endpoint cannot be forgotten.
- [ ] **Step 6: run** `NT egret-dbt planning_items` (and the two others). Expected: red, 501. **Implement** in this order: `store`, `read`, handlers. Run. Expected: green.
  Take routes 1 to 6, 8, 18, 19 out of `is_planning_stub`. Labels are read and set here; managing them is T2b.
- [ ] **Step 7: mutations.** (1) Drop `workspace_id` from the item lookup; (2) lock the parent after counting; (3) compare `text_version` outside the transaction;
  (4) `max(number)+1` instead of the counter; (5) return `design.name` when hidden; (6) sort priority 0 first. Plus two of your own.
- [ ] **Step 8: clippy, `NT egret-dbt authz`, commit** `feat(dbt): planning items, board and people`.

**QA looks at:** isolation, the reader without `dbt:cr:read` and `dbt:design:read`, two browsers on one item (by API), numbers after deletes.

### T2b: labels

**Bot:** Egret Backend DS. **Needs:** T2a merged. **Branch:** `feat/a10-t2b`.

**Produces:** `labels::{list, create, update, delete}(db, ws, …)`; colours `gray red orange yellow green teal blue purple`.

- [ ] **Step 1: failing tests** in `planning_labels.rs`: `create_and_list` (by name, case ignored), `default_colour_is_gray`, `same_name_other_case` (409 `plan_label_exists`, create **and** rename; renaming
  a label to its own name in other case passes), `epic_is_reserved` (`epic`, `EPIC`, ` epic `: 409), `names` (1 to 50 characters after trimming; same refused characters as titles, **anywhere** in the name),
  `unknown_colour` (400), `label_201` (409 `plan_limit_reached`), `delete_removes_from_items` (items stay, one event each), `other_workspace_equals_unknown`
  (PATCH and DELETE), `a_reader_cannot_write` (403), `audit_has_no_name`, `two_creates_at_once` (one 201, one 409, never 500).
- [ ] **Step 2: run** `NT egret-dbt planning_labels`: red. **Implement.** Run: green. Take routes 14 to 17 out of `is_planning_stub`.
- [ ] **Step 3: mutations.** (1) Compare names without `lower`; (2) drop `workspace_id` in DELETE; (3) check `epic` before trimming. Plus at least two of your own, listed in the report.
- [ ] **Step 4: commit** `feat(dbt): planning labels`.

The 50-character limit for a name is this plan's choice; the spec gives none.

---

## Task 3: Links and status

### T3a: reading text and branch names

**Bot:** Egret Backend DS. **Needs:** T1. No database, so it runs beside T2. **Branch:** `feat/a10-t3a`.

```rust
pub struct TextLink { pub number: i32, pub closes: bool }
pub fn links_in_text(body: &str) -> Vec<TextLink>;              // first 20 different numbers, in order
pub fn item_of_branch(head: &str) -> Option<i32>;
pub fn reverts_in_text(body: &str, own_repo: &str) -> Vec<i32>;
pub fn with_item_lines(body: &str, items: &[TextLink]) -> String;
```

- [ ] **Step 1: failing table tests** in `text.rs`.

| Input | Expected |
|---|---|
| `Closes EG-12`, `fixes eg-12`, `RESOLVES: EG-12`, `- Closes EG-12.`, `(Closes EG-12)` | 12, closes |
| `Part of EG-13` | 13, part of |
| **`Closes #12`, `Part of #12`, `#12`, `EG12`, `EG #12`, `Closes GH-12`** | nothing |
| `EG-12` without a word, `Encloses EG-12`, `Closed EG-12`, `Closes EG-12a`, `Closes EG-12-x`, `Closes XEG-12` | nothing |
| `Closes EG-0`, `EG--1`, `EG-012`, `EG-99999999999` after `Closes` | nothing, no panic |
| `Closes EG-12, EG-13`; `Closes EG-12, closes EG-13` | 12; 12 and 13 |
| `Part of EG-12` and `Closes EG-12` in one text, either order | 12 once, closes |
| Inside backticks (one or more), a fence of three backticks or `~~~`, an unclosed fence (to the end), `<!-- … -->` over several lines | nothing |
| Directly **before** and **after** such a block, on the same line for inline code | found |
| A fence of four backticks that contains three | nothing inside, found after |
| Windows line ends; 60,000 characters of backticks | same result; under 100 ms |
| 25 different numbers | the first 20 |
| Branch `eg-12`, `eg-12-load-orders` | 12 |
| Branch `eg-12x`, `EG-12`, `feature/eg-12`, `eg-`, `eg-012`, `eg-99999999999`, `12` | none |
| `Reverts acme/shop#7` with own repository `Acme/Shop` | 7 |
| `Reverts other/shop#7`, `Reverts #7`, `Reverts EG-7`, the right line in a code block | none |

- [ ] **Step 2: failing tests for `with_item_lines`:** `lines_are_appended_after_a_blank_line`; `empty_body`; `no_double_line` (already closed by the text);
  `part_of_in_the_text_and_closes_asked` (adds the closing line); `unclosed_fence_puts_the_lines_first`; `never_writes_a_hash`; property on 200 generated bodies: `links_in_text(result)` contains every item asked for.
- [ ] **Step 3: run** nextest on `planning::text`: red. **Implement** as a small scanner by line that first blanks out code and comments, keeping lengths. No new crate, no regex with backtracking. Run: green.
- [ ] **Step 4: mutations.** (1) Accept `#`; (2) end a fence at any fence; (3) drop the check of the character after the number. Plus at least two of your own.
- [ ] **Step 5: commit** `feat(dbt): read planning links from text and branches`.

Not treated as code: lines indented by four spaces, because nested lists look the same. The report says so.

### T3b: links, status and the hook

**Bot:** Egret Backend (transaction with `apply_pr`, permissions). **Needs:** T2a and T3a merged. **Branch:** `feat/a10-t3b`.

```rust
pub struct CrState { pub status: String, pub draft: bool, pub body: Option<String>, pub base: String }
pub struct CrSeen<'a> { pub ws: Uuid, pub project: Uuid, pub cr: Uuid, pub number: i32, pub head: &'a str, pub own_repo: &'a str,
    pub default_branch: &'a str, pub old: Option<CrState>, pub new: CrState, pub person: Option<Uuid> }
pub async fn on_change_request(tx: &mut PgConnection, seen: &CrSeen<'_>) -> Result<()>;
pub enum Reached { Draft, Open, Merged { default_branch: bool } }          // closed unmerged: None
pub fn reached(s: &CrState, default_branch: &str) -> Option<Reached>;
pub fn advances(old: Option<&Reached>, new: &Reached) -> bool;
pub fn target(now: DbtPlanningStatus, r: &Reached, closes: bool, other_open_closing: bool, open_tasks: bool) -> Option<DbtPlanningStatus>;
pub async fn link(tx, ws, project, cr: Uuid, item: i32, closes: bool, source: Source, by: Option<Uuid>) -> Result<LinkOutcome, StoreError>;
pub async fn unlink(tx, ws, project, cr: Uuid, item: i32, by: Uuid) -> Result<bool, StoreError>;
pub async fn check_new_links(db, ws, project, items: &[DbtPlanningItemLink]) -> Result<(), PlanError>;
```

**The hook, in order,** right before `tx.commit()` in `apply_pr`:

1. `apply_pr` also reads `base_branch` of the old row and `default_branch` of the locked project. `new.status` is the **effective** one, after "merged never goes back".
2. If the change is new, or its body differs: read the text. If new, also the branch, which closes. For one item the text wins over the branch. This only **collects** candidates.
3. If the text was read: write revert marks with a lower number in the same project. Removed marks stay removed.
4. Items to look at: all linked items if `advances(old, new)`, plus the candidates. None: stop, no lock, no write.
5. `lock_items` for all of them in **one** call, with the tasks of an item whose project will be filled in.
6. Write the links, with the limits counted under the lock. A text may change `closes` on a link whose source is `branch` or `description`, never on one set by a `person`. A row with `removed_at` is left alone.
7. In **new** statements after the lock, read other open closing changes and open tasks. Apply `target` through `write_item(MoveForward)`: to every linked item if `advances`, otherwise only to those linked, or changed to closing, in step 6.

`link` for a person takes the same locks in the same order: project, change request, items.

- [ ] **Step 1: failing unit tests** `target_table` (6 statuses × draft, open, merged to default, merged elsewhere × closes × other open × open tasks, against a written table, not a copy of the code) and `advances_table`.
- [ ] **Step 2: failing tests in `planning_status.rs`.** They send real webhooks with `fx.hook` and check status and event. One per row of spec section 5:

| Row | Test | Asserts |
|---|---|---|
| Opened as draft | `draft_moves_to_in_progress` | from backlog and ready; not from in_review, done, cancelled |
| Opened, or marked ready | `open_moves_to_in_review`, `ready_for_review_moves_to_in_review` | from the three states before it; event "Moved to In review by change request #50" as data `{to, cr: 50}` |
| Merged and closing | `merge_moves_to_done` | also when the change is first seen already merged; `closed_at` set |
| … but "part of" | `part_of_never_finishes` | stays in review |
| … other open closing change | `waits_for_the_other_change` | done only at the second merge. If the second is "part of" or closed, it does not hold |
| Merged with open tasks | `open_tasks_hold_the_issue` | stays; `all_changes_merged` true. Done and cancelled tasks do not hold. Finishing the last task later does not move the issue |
| Merged into another branch | `merge_to_another_branch_stays` | stays; `on_default_branch` false and the branch name in the link |
| Closed or reverted | `close_and_revert_stay` | stays; `reverted_by` set |
| Linked after the event | `late_link_gets_the_same_effect` | by text and by a person: linked after open → in review; after merge → done, or stays with open tasks |
| Epic | `an_epic_is_never_moved` | also when its last child is done; text naming an epic makes no link |
| By hand | `a_person_may_set_anything` | nothing else moves |

- [ ] **Step 3: failing tests for repeats and order.**

| Test | Asserts |
|---|---|
| `a_replay_changes_nothing` | every webhook above sent twice: same status, `updated_at`, and number of events and links |
| `a_replay_does_not_override_a_person` | open → in review; person sets ready; same delivery, a title edit and a new head commit: stays ready |
| `a_stale_open_delivery_after_merge_does_nothing` | after merge an old `open` and an old `closed` message: done stays, no event |
| `reopened_change_counts_as_opened` | closed → open: moves forward from ready |
| `back_to_draft_moves_nothing` | in review stays |
| `two_closing_changes_merging_together_finish_the_item` | a third connection holds the item, both merges start, the test waits until `pg_locks` shows both waiting, then lets go; 20 rounds: always done, no deadlock, exactly one "done" event |
| `merge_while_a_task_is_added` | either the task holds the issue, or it is refused or added after done; never an error |
| `person_and_webhook_at_once` | status patch and merge in both orders: no deadlock, no lost event |
| `a_failure_rolls_back_the_change_request_too` | a test trigger makes the item update fail: no change row, no event; the next delivery does both |

- [ ] **Step 4: failing tests in `planning_links.rs`.**

| Test | Asserts |
|---|---|
| `branch_links_on_first_sight_only` | `eg-12-x` links; a later delivery after a person removed the link does not |
| `removed_link_stays_removed` | removed by a person; description edited, line deleted and typed again: stays removed. A person may add it again, and then it is active |
| `hash_12_is_never_eg_12` | EG-12 exists; body `Closes #12`: no link and EG-12 keeps its status; body `Closes EG-12` with a change request #12 in the project: only the item is linked |
| `text_never_reaches_another_workspace_or_project` | item of another workspace with that number, of another project, deleted, unknown: no link, same answer, no log line with the number |
| `an_item_without_a_project_gets_it` | and its tasks too |
| `fork_requests_do_nothing` | as today |
| `limits_from_text_are_silent` | item 21 of a change, change 51 of an item: not linked, the rest is. By a person: 422 `plan_too_many`, 409 `plan_limit_reached` |
| `put_and_delete_link` | 200 and 204; unknown change 404; project-less item 422 `plan_no_project`; epic 422 `plan_invalid_parent`; without `dbt:cr:read` or `dbt:plan:write` 403; audit `link`, `unlink` |
| `change_items_get_and_reverts_put` | list; higher or equal number, other project, 21 numbers refused; a removed mark is not brought back by text (C2) |
| `create_with_plan_items` | bad, duplicate, epic, other project, 21 items, no `dbt:plan:write`: refused and **the host received no pull request**; good: the body sent has `Closes EG-12` and `Part of EG-13`, never `#`; links exist |
| `item_detail_changes` | own and through tasks (`via`), draft, base, `closes`, `source`, `href` inside Egret |
| `activity_hides_change_numbers_without_cr_read` | event kept, number and title left out |
| `my_work_reviews` | same rule as the Home inbox (`needs_review`); author and people who already reviewed are left out; nothing without `dbt:cr:read` |

- [ ] **Step 5: run both files:** red. **Implement** `links.rs`, the hook, handlers 12, 13, 22, 23, `plan_items` in `create`, and the link part of `read.rs`.
  For `my_work_reviews` move the owner query of `change_inbox.rs` into `needs_review(pool, ws, user) -> Vec<(Uuid, i32, …)>` and call it from both; the inbox tests must pass unchanged.
- [ ] **Step 6: old behaviour.** `NT egret-dbt` for `change_requests`, `webhook`, `merge_gate`, `cr_inbox`, `reviews`, `authz`, `planning_isolation`. Expected: green without edits, except the stub list.
- [ ] **Step 7: mutations.** (1) Use `kinds` instead of old and new state; (2) read other changes before the item lock; (3) ignore `removed_at`; (4) drop the project condition in the text lookup;
  (5) treat "merged elsewhere" as merged; (6) validate `plan_items` after `create_pr`. Plus two of your own.
- [ ] **Step 8: commit** `feat(dbt): link change requests to planning items and move their status`.

**QA looks at:** lock order against `apply_pr`, the merge button path (`review_api.rs`) as well as the webhook, a real GitHub test repository with a revert made by GitHub's own
button (its text is [A]). A security review is required before merge.

### T3c: Items field in the create dialog

**Bot:** Egret Frontend DS. **Needs:** T4a (hooks) and T3b (the server refuses `plan_items` before it). **Branch:** `feat/a10-t3c`.

**Produces:** `PlanItemsField({ ws, projectId, branch, value, onChange })`, `value: { number: number; closes: boolean }[]`.

- [ ] **Step 1: failing tests** in `PlanItemsField.test.tsx`, typing with `userEvent.type`: `prefilled_from_branch` (`eg-12-x` → EG-12 "Closes"; unknown item: empty, no error), `search_and_add` (typing `load` **character by character**; an
  older slow answer does not replace a newer one), `hash_is_not_a_key` (typing `#12` does not select EG-12), `closes_or_part_of`, `remove`, `epics_and_other_projects_not_offered`, `max_20` (says so), `hidden_without_plan_permission_or_api`,
  `sends_plan_items` (absent when empty), `refused_by_server_keeps_the_form` (title and description still there, message at the field), `keyboard_only`, `changing_branch_keeps_a_manual_choice`.
- [ ] **Step 2: run, see it fail, implement, see it pass;** `ChangeRequests.test.tsx` passes unchanged. Frontend gate.
- [ ] **Step 3: mutations.** (1) Always send `plan_items: []`; (2) refill from the branch on every render; (3) drop the project filter. Plus at least two of your own.
- [ ] **Step 4: commit** `feat(frontend): plan items when creating a change request`.

---

## Task 4: Plan screens

Four pull requests. The routes come first, so each page can be tested, and the menu entry last, so nobody is led to half a screen: T4a → T4b and T4c in parallel → T4d.

**Building before T2 is merged.** `V/__tests__/fakePlanning.ts` is an in-memory server typed with the **generated** types, so a contract change stops the build:

```ts
export class FakePlanning {
  constructor(o?: { items?: DbtPlanningItemDetail[]; permissions?: string[]; delayMs?: number });
  failNext(method: string, path: RegExp, status: number, body: ErrorBody): void;
  handle(method: string, path: string, body?: unknown): { status: number; body?: unknown };
}
export const seedPlan: () => DbtPlanningItemDetail[];   // 2 epics, 12 issues, 5 tasks; every status, long and right-to-left titles
```

It keeps `text_version`, filters, counts and child rules, and refuses unknown filters. It serves vitest (through `apiFetch`) and Playwright (`tests/e2e/planMock.ts`). `fakeDbtServer.ts` is not edited.
Mock tests prove the screen, not the server: `planning-real.spec.ts` in T4d closes that gap, and T4 is not finished before it passes.

**Every T4 pull request** runs its Playwright file on the mock at 1440 and 360 px in light and dark, and for each page: `expectNoAxeViolations(page)`, `noHScroll`, no request to a host other than the app, no console error.
Playwright: `EGRET_E2E_DBT_MOCK=1 EGRET_E2E_BASE_URL=http://127.0.0.1:<port> npx playwright test <file>` through `egret-build node`; screenshots go to `EGRET_E2E_SHOTS` outside git.

### T4a: client, lists, new item

**Bot:** Egret Frontend DS. **Needs:** T1. **Branch:** `feat/a10-t4a`.

```ts
// api/planning.ts
export const planKeys: { all(ws); available(ws); list(ws, f: PlanFilters); board(ws, f); detail(ws, n); activity(ws, n); labels(ws); people(ws, q); myWork(ws) };
export function usePlanAvailable(ws: string | undefined, enabled: boolean): boolean;          // like useDesignsAvailable; 501, 404, 503 → false
export function usePlanItems(ws, f); usePlanBoard(ws, f); usePlanItem(ws, n); usePlanActivity(ws, n); usePlanLabels(ws); usePlanPeople(ws, q); useMyWork(ws);
export function useCreatePlanItem(ws); useUpdatePlanItem(ws); useDeletePlanItem(ws); useSetPlanLink(ws); useRemovePlanLink(ws); useCreatePlanLabel(ws);
// planUi.ts
export const STATUS_LABEL, STATUS_TONE, PRIORITY_LABEL, TYPE_LABEL;                           // full Records of the generated types
export function parseItemKey(key: string): number | null;                                      // "EG-12", "eg-12"; not "12", "#12", "EG-012"
export const planPath = (ws: string, n?: number) => string;
export function isOverdue(due: string | null, status: DbtPlanningStatus, today: string): boolean;
// usePlanFilters.ts — the URL is the only state (FE-PAGE-2)
export function usePlanFilters(): { view: PlanView; filters: PlanFilters; set(p: Partial<PlanFilters>): void; clear(): void; setView(v: PlanView): void };
```

- [ ] **Step 1: axe.** Add `axe-core` `4.14.0` to `devDependencies` and the lock file without `npm ci`: the shared `node_modules` already has it. `tests/e2e/axe.ts` injects `axe.min.js` with `page.evaluate` (the app's CSP may
  refuse a script tag [A]) and fails on any violation of WCAG 2.2 A and AA. Prove it works: a button without a name must fail. The Lead confirms the lock file with a clean install outside the worktree.
- [ ] **Step 2: failing unit tests** for `parseItemKey`, `isOverdue` (today is not overdue; done and cancelled never; the person's own date at 23:30 and 00:30), `usePlanFilters` (round trip of each filter; unknown value in the URL is dropped before the request; Back returns to the
  previous filter; first visit Board, later the last tab, `?view=` wins; blocked `localStorage` does not break).
- [ ] **Step 3: failing route and component tests.** Routes `plan` and `plan/:key`: `plan/EG-12` opens the item page, not a pipeline named EG-12; the workspace switch keeps `plan`
  and drops the item; every existing row of `PipelinesRoutes.test.tsx` passes unchanged.

| Test | Asserts |
|---|---|
| `issues_table` | columns of spec 10 without stage (G1); sorting sets the URL; link on the title; people as "Deleted user" |
| `edit_in_place` | status, assignee and priority: menu, optimistic, returned with a message on error; other rows do not jump |
| `epics_table` | progress "3 of 5 done", cancelled not counted; 0 children has no bar and no division by zero |
| `quick_add` | `userEvent.type` a title, Enter: added, field empty, **focus still there**; second title; empty and spaces only: nothing sent; error keeps the text; Enter pressed twice quickly: one item; Enter that ends an IME composition: not sent |
| `new_item_dialog` | title, description, type; task needs an issue; focus returns to the button; Escape with text asks first |
| `label_picker_creates` | unknown name creates and sets the label; `plan_label_exists` picks the existing one |
| `states` | loading skeleton with working toolbar; empty workspace "Plan your first piece of work"; nothing matches + "Clear filters"; error + Retry; no permission names `dbt:plan:read`; read only: disabled with the reason; no project |
| `search_types_letter_by_letter` | one request after the pause; the last answer wins |

- [ ] **Step 4: run** `npx vitest run src/routes/pipelines/plan src/api`: red. **Implement.** Eight `--label-*` background and text pairs in `index.css` for light and dark, at least 4.5:1. Run: green.
- [ ] **Step 5: `planning-lists-mock.spec.ts`:** both tabs, dialog, states; at 360 px tables are cards and targets are at least 44 px.
- [ ] **Step 6: mutations.** (1) Clear the quick-add text on error; (2) keep filters in component state; (3) let `parseItemKey` accept `#12`; (4) count cancelled children; (5) leave out the `plan/:key` route. Plus at least two of your own.
- [ ] **Step 7: frontend gate, commit** `feat(frontend): plan lists and new item`.

### T4b: item page

**Bot:** Egret Frontend (untrusted Markdown, text conflict). **Needs:** T4a. **Branch:** `feat/a10-t4b`.

**Produces:** `PlanItemPage()` for `plan/:key`; `PlanMarkdown({ source })`.

- [ ] **Step 1: failing tests for `PlanMarkdown`:**

| Input | Expected |
|---|---|
| `<script>`, `<img onerror>`, `<iframe>`, `<style>` | text or nothing; no such element |
| `[x](javascript:…)`, `data:`, `vbscript:`, with upper case, tabs and entities | no link |
| `![a](https://x.test/p.png)`, and a reference image | a link with the text; **no `img` in the document, no request** |
| `[x](https://x.test)` | `rel` has `noopener noreferrer nofollow` |
| `EG-12`, `#12` | plain text, no link in A10 |
| table, task list, code | shown; wide code scrolls in its own box |
| title or label with Markdown or HTML | plain text everywhere, also in the document title |

- [ ] **Step 2: failing page tests.**

| Test | Asserts |
|---|---|
| `conflict_keeps_both_texts` | save gets 409: both texts side by side; "Keep mine" sends the new version number; "Use theirs"; editing; a second 409 works too. Nothing is saved before the choice |
| `refetch_does_not_replace_typed_text` | new data arrives while typing: the text stays |
| `draft_survives_leaving` | unsaved text, link away, come back: offered with "Restore" and "Discard", kept per workspace and item; removed after saving; reload warns (C9) |
| `save_with_the_keyboard` | Ctrl+Enter and Cmd+Enter |
| `write_and_preview` | tabs; the preview uses `PlanMarkdown` |
| `children_quick_add` | issue under an epic, task under an issue; child 101 shows the server's message |
| `finish_offers` | epic with all children done: "Mark as done". `all_changes_merged` with two open tasks: "All changes are merged. 2 tasks are still open" |
| `linked_changes` | list with state, closes, branch when not the default; add and remove; `changes: null` → "2 linked changes"; no project → "Connect a project to link changes" |
| `design_card` | linked, none, `design_hidden` → "A design is linked" |
| `side_panel_edits` | each field; null clears; a refused person shows why; a removed link asks for confirmation |
| `delete` | confirmation names the key; `why_not_delete` shown; afterwards back to the list |
| `hidden_until_later_tasks` | no Start work, comment box or stage while the API says so (G1, G2) |
| `activity` | events in words, unknown event kinds do not break; a failed card has its own Retry and the page works |
| `bad_keys` | `EG-x`, `12`, `#12`, deleted: not found with a link to the plan; `eg-12` opens EG-12 |

- [ ] **Step 3: run: red. Implement. Run: green.** `planning-detail-mock.spec.ts`: page, conflict and not found; at 360 px the side column is under the title. A page with an image in the text makes no outside request.
- [ ] **Step 4: mutations.** (1) Remove the image override; (2) resend with the old version; (3) reset the editor when data changes; (4) leave out `nofollow`. Plus two of your own.
- [ ] **Step 5: frontend gate, commit** `feat(frontend): plan item page`.

### T4c: board

**Bot:** Egret Frontend (drag, focus, concurrency of refresh and move). **Needs:** T4a; runs beside T4b. **Branch:** `feat/a10-t4c`.

**Produces:** `BoardTab()`; `useBoardMove(ws, filters): { move(n: number, to: DbtPlanningStatus): void; pending: ReadonlySet<number> }`.

- [ ] **Step 1: failing tests.**

| Test | Asserts |
|---|---|
| `five_labelled_lists` | each column a list with name and count; empty columns stay; full column and Done link to the filtered list; Cancelled goes to Issues (C7) |
| `move_by_menu` | every column offered except its own; card moves at once; **focus on the moved card**; live region "EG-12 moved to Ready" |
| `failed_move_returns` | card back in its column and place, message says why, focus kept |
| `move_by_drag`, `move_by_keyboard_drag` | mouse, and Space, arrows, Space; Escape cancels and sends nothing; dropped on its own column sends nothing |
| `no_order_is_promised` | dropping between two cards changes the status only; the card takes its place by priority |
| `refresh_does_not_undo_a_move` | a refresh that started before the move does not bring the card back |
| `refresh_rules` | every 30 s while visible, none while hidden, at once on focus; paused during a drag |
| `two_quick_moves` | the last wins on screen and on the server |
| `read_only` | no drag handle; the menu is disabled with the reason |
| `narrow` | one column with a selector; Move works; no drag needed |
| `reduced_motion` | no movement animation |

- [ ] **Step 2: run: red. Implement. Run: green.** `planning-board-mock.spec.ts` drags with a real mouse and a real keyboard, light and dark, 1440 and 360 px, and once with 5 × 50 cards.
- [ ] **Step 3: mutations.** (1) Do not cancel a running refresh on move; (2) do not restore on error; (3) focus the body after a move; (4) keep refreshing while hidden. Plus two of your own.
- [ ] **Step 4: frontend gate, commit** `feat(frontend): plan board`.

### T4d: my work, shortcuts, navigation, real check, docs

**Bot:** Egret Frontend DS; Egret Frontend takes over after two failed fix rounds. **Needs:** T4b, T4c, T2b, T3b, T3c. **Branch:** `feat/a10-t4d`.

**Produces:** `usePlanShortcuts({ enabled, onNew, onSearch, onMove, onOpen, onEdit })`, preference `egret.plan.shortcuts`.

- [ ] **Step 1: failing tests for shortcuts:** each key of spec 11; `j`/`k` stop at the ends; **no effect** while a field, editable text, open menu, listbox or dialog has the focus, during IME composition, with Ctrl, Cmd or Alt, or on key repeat of `c`; typing `cs/jk?` with
  `userEvent.type` in the search, quick add and description opens nothing; switched off: single keys do nothing and the list still opens from its button; listeners are gone on other pages.
- [ ] **Step 2: failing tests for navigation:** heading **Plan** between Pipelines and Build with "Plan" and "Designs"; "Designs" is no longer in Build and keeps its own rules; "Plan" is **absent**, not disabled, on 501, 404, 503 or without the permission; `pipelinesSection` gives `plan` for `plan`
  and `plan/EG-12`. My work: grouped by status, reviews; the mentions block only when it has entries.
- [ ] **Step 3: run: red. Implement. Run: green.** `planning-keyboard-mock.spec.ts`, **without a mouse**: open the plan, create an issue, set priority and assignee, move it on the board to Done, open it, add a task, go back. Focus is visible at each step.
- [ ] **Step 4: `planning-real.spec.ts` on a real backend** with T2 and T3 merged: create an epic, an issue and a task; edit in two browsers and see the conflict; move on the board; create a change request with the item (Git host set up as in `dbt-review-real.spec.ts`); merge; the issue waits for the task, then is marked done. A second user without
  `dbt:plan:write` sees disabled controls. A third in another workspace gets not found for the URL. The menu entry appears without a flag.
- [ ] **Step 5: mutations.** (1) Leave out the menu check in the shortcuts; (2) show "Plan" disabled on 501; (3) let `pipelinesSection` ignore `plan/…`; (4) ignore the switch. Plus at least two of your own.
- [ ] **Step 6: docs** in `egret-data/docs`, own worktree, from `origin/main`: new `platform/explore/dbt-studio/planning.md` (what items are, statuses and what moves them, linking with `Closes EG-12` and branches, **why `#12` is different**, shortcuts, permissions, limits);
  `pipelines-app.md` (new heading; Designs moved, also in `designs.md`); `change-requests.md` (Items field); `sidebars-platform.ts`; regenerated `platform/reference/permissions.md` and `rest-api/dbt.md`. Screenshots in `static/img/platform/dbt-studio/`: board, issues, epics, item, conflict, create dialog, in light;
  board and item also in dark and at 360 px. Every picture that shows the old sidebar is taken again. `npm run build` there is green. The page says what is not there yet: stage, comments, Start work.
- [ ] **Step 7: frontend gate, commit** `feat(frontend): plan navigation, my work and shortcuts`.

**QA looks at (whole of T4):** each state of spec 10.1 by hand; keyboard only; a screen reader reading of one move; 360 px on both pages; light and dark; wording (FE-COPY); a hostile description; two people at once; the docs against the screen.

---

## Left ready for T5 to T9

| Task | What T1 to T4 leave |
|---|---|
| T5 | Tables `release_contents` and `change_request_reverts` (filled by T3b); `load_items` as the one place to add the stage; contract fields and filters present; UI shows a stage as soon as it is not `null` |
| T6 | Tables `plan_comments` (events in use) and `plan_notices`; routes 9 to 11, 20, 21 as stubs in their own files; `can_read_plans` and people search; `write_item` reports newly added assignees in its event |
| T7 | Route 7 as a stub; column `branch`; `item_of_branch` reads the names T7 will make; `write_item(MoveForward)` for "to in progress, if it is before it" |
| T8 | Routes 22 and 23 working; route 24 as a stub; `PlanItemsField` and badges to reuse |
| T9 | `query_count_is_fixed`, axe helper, `planning-real.spec.ts` as the start of the full journey |

## Order and assignment

```
T0 → T1 ─┬─ T2a ─┬─ T2b ───────────────┐
         ├─ T3a ─┴─ T3b ───────────────┤
         └─ T4a ─┬─ T4b ─┐             ├─ T4d
                 ├─ T4c ─┴─────────────┤
                 └─ T3c (after T3b) ───┘
```

| Task | Bot | Needs | Why this bot |
|---|---|---|---|
| T1 | Egret Backend | T0 | migration, permissions, contract |
| T2a | Egret Backend | T1 | isolation, concurrency |
| T2b | Egret Backend DS | T2a | clear and small |
| T3a | Egret Backend DS | T1 | pure functions with a full table |
| T3b | Egret Backend | T2a, T3a | transaction and security |
| T3c | Egret Frontend DS | T4a, T3b | one field |
| T4a | Egret Frontend DS | T1 | known patterns |
| T4b | Egret Frontend | T4a | untrusted text, conflicts |
| T4c | Egret Frontend | T4a | drag, focus, refresh |
| T4d | Egret Frontend DS | T4b, T4c, T2b, T3b, T3c | known patterns, docs |

Egret QA reviews each pull request before the next task that needs it. At most two fix rounds, then a stronger bot takes over. T1, T3b and T4b also get a security review.
There is one `egret-build node` slot, so T4b and T4c share it. No merge or push without the owner's permission.

## Kế hoạch dọn dẹp

| What | Who | When |
|---|---|---|
| Worktree `wt/plan-airflow-a10`, branch `docs/plan-airflow-a10` | Lead | When this document is merged |
| Worktree `wt/a10-<task>` and branch `feat/a10-<task>` for each of the ten tasks; docs worktrees `wt/docs-a10-t1`, `wt/docs-a10-t4d` | Lead: `git worktree remove`, `git worktree prune`, delete the local and remote branch | Right after each merge |
| Test Postgres `a10-<task>-pg` and its volume, dev servers, test repository on GitHub, screenshots and logs outside git | The bot that made them; the report lists what was removed | End of each task |
| `/home/viethq/.cache/egret-target-a10-<bot>` | Lead | After T3b |
| Any other `target` folder; hashes older than 2 days in `egret-target/debug/build` and `incremental` | Lead | After T3b and T4d |
| `node_modules` | Stays: shared copy `wt/fe-nm-source`. Only the link in a worktree is removed | With the worktree |
| Runner images: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h`, `builder prune -af`; stopped runners | Lead | After T4d |

Before each assignment: `df -h /`. Below 200 GB free, clean first. On 2026-12-25 it showed 972 GB free.

## Not checked

- The SQL was not run. To prove first in T1: the generated column in the composite foreign key, and `SET NULL (project_id)`.
- Whether `sqlx::query` events are visible to a test subscriber (T2a). If not, count with a wrapper around the pool.
- The exact text GitHub writes for a revert (T3b, real repository).
- Whether the app's CSP allows the axe script in the browser (T4a).
- `RateLimiter` is per process: with several replicas a person gets the limit once per replica. Accepted, it protects against loops and not against attack.
- Speed. The targets of spec 13 are measured in T9.
- What Sheets S5 and A1 change in the files named here: Task 0.

## Open questions

None blocks the start. The two that change what people see, with their default:

1. **Board and epics (G7):** show only issues at first? Default: yes.
2. **Closing line removed from a description (G3):** keep the link? Default: yes, a person removes it.
