# Airflow A10: issues, projects and milestones, tasks T1 to T4 — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (recommended)
> or superpowers:executing-plans, task by task. Steps use checkbox (`- [ ]`) syntax.

**Status:** ready, not started. Starts when Egret Sheets co-editing is finished and slice A1 is merged (Task 0).

**Goal:** a team plans dbt and Airflow work in Egret the way it does on GitHub: issues with sub-issues, a board, milestones, and pull requests that close issues when they are merged.

**Architecture:** a new module `planning` in `egret-dbt` owns the issues. Every write goes through one store. `change_store::apply_pr` calls one hook in its own
transaction, which keeps the links from the description and closes linked issues on a merge. The frontend adds pages in the Pipelines area on the generated client. The
contract is merged first (T1), so backend and frontend then work side by side.

**Tech stack:** Rust, axum, sqlx, utoipa, Postgres 16; React, TypeScript, TanStack Query, dnd-kit, react-markdown, vitest, Playwright.

**Spec:** `docs/en/specs/2026-12-25-airflow-a10-planning-design.md` ("the spec"), revised 2026-12-29. **Mock:** `mocks/egret-plan-v8` in the Lead's bot folder. Frontend rules: `docs/en/frontend-rules.md` (`FE-…`).

**Replaces:** [the plan of 2026-12-25](2026-12-25-airflow-a10-planning-t1-t4-plan.md) (epics, issues, tasks). `2026-12-29-planning-p1-p3-plan.md` stays withdrawn.

**Marks:** [C] read in code at `4f8757ce6`. [A] assumed. Nothing here was compiled, run or measured.

**Not planned here:** T5 to T9. [What they need](#left-ready-for-t5-to-t9) lists what is left ready.

## Global Constraints

- Every query on a `plan_` table has `workspace_id`, also when it looks up by a unique id. Pull requests are reached through `dbt.projects.workspace_id`.
- Unknown, deleted and "in another workspace" give the same status and body.
- Permissions are checked in the handler before the body, path or query is interpreted.
- `EG-9` is an Egret issue. `#9` is a GitHub number. Neither is ever read or written as the other. Egret never writes `Closes #N`.
- Closed means status `done`, and the reverse. Only closing sets Done. No event of a branch or pull request changes a status, except a merge into the default branch, which closes.
- `project` in code, API and schema is a dbt project. The board is `board`. On screen the board is "Projects" and a dbt project is always "dbt project".
- Limits: 100 sub-issues per parent, 8 levels with the top issue as level 1, 10 assignees, 20 labels, 10 pull requests per issue, 10 issues per pull request, 20,000 issues, 200 labels, 200 milestones, 2,000 comments per issue.
- Lock order: dbt project → change request → `plan_workspaces` → issues in **one** statement `ORDER BY number FOR NO KEY UPDATE`.
- No gate, approval or deployment reads planning data. Audit rows and log lines hold numbers and field names, never titles, names or text.
- Merged migrations are never edited. The contract merged in T1 is frozen: a bot that needs a change asks the Lead; nobody edits `openapi.json` or `frontend/src/api/generated` alone.
- Frontend: theme tokens only, no raw HTML in Markdown, no native `<select>`, no new entry in `eslint-rules/legacy.js`.
- Each task has its own worktree and branch. `npm ci` is never run in a worktree. Scratch files stay outside git. No push or merge without the rules of the Lead.

**Commands** (in the task's worktree):

```bash
export CARGO_TARGET_DIR=/home/viethq/.cache/egret-target-a10-<bot>      # one per bot
export DATABASE_URL=postgres://…                                        # the bot's own Postgres 16 container
~/.local/bin/egret-build rust cargo nextest run -j4 -p egret-dbt --test planning_issues
~/.local/bin/egret-build rust cargo clippy -p egret-dbt --all-targets -- -D warnings
cd frontend && ~/.local/bin/egret-build node npx vitest run src/routes/pipelines/planning
```

`NT <crate> <test>` is the nextest line with that crate and test file. **Frontend gate** is, in `frontend/`: `npm run lint`, `npx tsc -b`, `npm run test`, `npm run build`,
`npm run test:bundle:dbt`, each through `egret-build node`. A test without a database must fail, not skip: never set `EGRET_ALLOW_DB_SKIP`.
Every task ends with the mutations it lists **plus two of the bot's own**; each must turn a test red, and the report says which.

## Review Focus

1. **Two people move issues at the same moment and make a circle**, or pass 100 children or 8 levels together. T2a: `two_moves_never_make_a_cycle`, `limits_hold_with_two_writers`.
2. **A delayed or repeated message from GitHub closes an issue a person has reopened.** T3b: `a_replay_does_not_close_a_reopened_issue`, `a_late_open_message_after_merge_does_nothing`. **Text written into an old merged pull request** closes one: `edit_of_an_unknown_old_merged_pr_closes_nothing`.
3. **Text of a pull request probes or closes issues of another workspace**, or `Closes #9` closes EG-9. T3b: `text_never_reaches_another_workspace`; T3a: the `#` rows.
4. **A saved text is overwritten without a word.** T2a: `two_writers_on_one_text`; T4b: `conflict_keeps_both_texts`.
5. **An issue shows pull requests to someone who may not read them.** T3b: `an_issue_hides_pull_requests_without_cr_read`.
6. **"Projects" is taken for dbt projects**, or an old link to a change request breaks. T4c: `the_board_is_never_called_dbt_project`; T4e: `every_old_url_still_opens`.

---

## What the code does today [C]

| Topic | Behaviour | Where |
|---|---|---|
| Router and OpenAPI | `dbt_router()` and `openapi()` each merge one part per area; a test compares them | `egret-dbt/src/routes.rs`, `tests/authz.rs` |
| Permission check | `need_to(&st, &ctx, perm, "verb")` checks `dbt:read`, then `perm` | `egret-dbt/src/change_api.rs:28` |
| Error body | `{error, code?, details?}` | `egret-core/src/http.rs`, `egret-dbt/src/error.rs` |
| Committed contract | `openapi.json` = output of `egret openapi`, byte-exact; the client's digest is tied to it | `egret-server/src/lib.rs` |
| Name clashes | Types `DbtPlan…`, code `plan_stale`, file `plan.rs`, route `…/change-requests/{n}/plan` belong to the impact plan | `egret-dbt-api`, `egret-dbt` |
| Change request write | project `FOR SHARE` → change request `FOR UPDATE` → row → events → commit → CI. A merged one never goes back. The old row is read without `base_branch` | `change_store.rs`, `apply_pr` |
| Event kinds | A first sight of a merged pull request gives only `opened`; a changed base gives nothing | same |
| Role seeding | join on the permission a role already has, plus `ws_admin` | end of `migrations/0290_dbt_designs.sql` |
| Permission list of the UI | `PAGE_PERMISSIONS`; a missing key makes a page forbidden for everybody | `egret-workspace/src/routes.rs:154` |
| A person's rights without a request | `context::for_user(…)` | `egret-workspace/src/context.rs:232` |
| Hidden menu entry | `useDesignsAvailable`, `liveWhen` | `frontend/src/components/layout/Sidebar.tsx` |
| Pipelines URLs | `projects` is the dbt project list; `:projectId/:name` is a pipeline; `STATIC_PAGES` for the workspace switch | `PipelinesRoutes.tsx`, `lib/pipelinesRoutes.ts` |
| Links to a change request made by the server | `change_request_href` | `release_store.rs:48` |
| Unsaved text | `useUnsavedChangesWarning` covers reload and close only | `frontend/src/lib/` |
| Axe | Three Sheets specs load `axe-core` from `node_modules`; it is not in `package.json` | `frontend/tests/e2e/sheets-g5-charts-mock.spec.ts` |

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Hook | Compares the stored row with the row being written, not `kinds` | `kinds` miss a first sight of a merge and a changed base |
| First sight of a merged pull request | Counts as a merge only when the webhook's own merge message brings it (`Heard::MergeDelivery`) | An author may edit an old text without being allowed to merge |
| Data of the frontend tests | Canned answers, no second server | Rules written twice drift apart, and the copy proves nothing |
| Hook failure | A database error fails the whole `apply_pr` | Otherwise the merge is recorded and its effect is lost for good. The next sync repeats it; for a pull request first seen in its merge message, a repeated delivery does (GitHub sends it again only when asked). The docs say so |
| Closing by merge | One event, no audit row when nobody is signed in | A webhook has no person |
| Handler layout | T1 creates one stub file per later owner | Two bots never edit one file |
| Fields of later tasks | In the contract from T1 with fixed values: `delivery: null`, `branches: []`, `mentions: []`, `can_create_branch: false` | The UI shows them as soon as they are filled |
| Locks and stale reads | After waiting for a lock, everything is read again in a new statement | In READ COMMITTED an earlier read is old |

## File Structure

`P` = `crates/egret-dbt/src/planning`, `F` = `frontend/src`, `V` = `F/routes/pipelines/planning`.

| Task | Files |
|---|---|
| **T1** | `migrations/NNNN_dbt_planning.sql`; `egret-dbt-api/src/planning.rs`, `lib.rs`; `P/{mod,errors}.rs`, `P/api/mod.rs` and stubs `P/api/{issues,list,timeline,labels,milestones,links}.rs`; `egret-dbt/src/{lib,routes,error}.rs`; `egret-bin/src/main.rs`; permission files (step 3); tests `planning_migration.rs`, `planning_contract.rs`, `tests/authz.rs`, `tests/common/mod.rs`; `tests/fixtures/plan_search.json`; `openapi.json`; `F/api/generated/**`, digest; `F/components/dbt/dbtErrors.ts` |
| **T2a** | `P/{store,tree,rules,read,people}.rs`, `P/api/{issues,timeline}.rs`; tests `planning_issues.rs`, `planning_tree.rs`, `planning_isolation.rs`, `planning_people.rs` |
| **T2b** | `P/search.rs`, `P/api/list.rs`; test `planning_list.rs` |
| **T2c** | `P/{labels,milestones}.rs`, `P/api/{labels,milestones}.rs`; test `planning_labels_milestones.rs` |
| **T3a** | `P/text.rs` with unit tests |
| **T3b** | `P/links.rs`, `P/api/links.rs`; `change_store.rs`, `review_api.rs` and `webhook.rs` (the hook and how a merge was heard); `cr_api.rs` (sync goes on after an error); link part of `P/read.rs`; tests `planning_links.rs`, `planning_closing.rs` |
| **T4a** | `F/api/planning.ts`; `V/{planUi.ts,searchTerms.ts,useSearch.ts}`, `V/{IssueBadges,SearchBox,FilterMenus,NewIssueDialog,IssuesPage}.tsx`, placeholders `V/{IssuePage,BoardPage,MilestonesPage}.tsx`; `F/index.css` (label tokens); `PipelinesRoutes.tsx`; `lib/pipelinesRoutes.ts`; `package.json` and lock (axe); `V/__tests__/planData.ts`; `tests/e2e/{planningMock,axe}.ts`, `planning-issues-mock.spec.ts` |
| **T4b** | `V/{IssuePage,DescriptionBox,SubIssues,Timeline,CommentBox,IssueSide,PlanMarkdown}.tsx`; `planning-issue-mock.spec.ts` |
| **T4c** | `V/{BoardPage,BoardColumn,IssueCard,MilestonesPage,MilestoneDialog,LabelsDialog}.tsx`, `V/useBoardMove.ts`; `planning-board-mock.spec.ts` |
| **T4d** | `V/DevelopmentBlock.tsx`, `V/IssuesOfPullRequest.tsx`; one line each in `IssueSide.tsx` and `ChangeRequestPage.tsx`; `crStatus.ts` (two event texts); `planning-development-mock.spec.ts` |
| **T4e** | The frontend files that say "change request", `egret-dbt` messages, their tests |
| **T4f** | `Sidebar.tsx`, `V/usePlanShortcuts.ts`, `planning-real.spec.ts`; docs repository |

Shared files are touched one after the other, never in parallel: `tests/authz.rs` (each backend task takes its routes out of `is_planning_stub`), `P/read.rs` (T2a, then T3b), `Sidebar.tsx` and `crStatus.ts` (T4d, T4e, then T4f).

---

## Task 0: Gate — read what was really merged

**Owner:** Lead. No code.

- [ ] Co-editing in Sheets is finished and A1 is merged: both exit reports exist.
- [ ] Read again at the start; last read at `58fc3c30a` (2026-12-30). `git diff --stat 58fc3c30a..origin/main -- crates/egret-dbt crates/egret-dbt-api crates/egret-workspace frontend/src/components/layout frontend/src/routes/{dbt,pipelines}`. Read each changed file named here and correct this plan.
- [ ] Still true: the lock order of `apply_pr`; `/dbt/plan/…` and `…/change-requests/{n}/issues` are free; `context::for_user` has the same signature.
- [ ] `df -h /` shows at least 200 GB free. `wt/fe-nm-source` exists.

---

## Task 1: Contract, tables and permissions

**Bot:** Egret Backend DS, as two pull requests: T1a steps 1 to 3, T1b the rest. **Needs:** Task 0. **Branch:** `feat/a10-t1`.

**Produces:**

```rust
// egret-dbt-api/src/planning.rs: the shapes of spec 9.2 for endpoints 1 to 23, each `DbtPlanning<Name>`
pub enum DbtPlanningStatus { Todo, InProgress, InReview, Done }
pub enum DbtPlanningCloseReason { Completed, NotPlanned, Duplicate }
pub enum DbtPlanningIssueType { Bug, Feature, Task }
// egret-dbt/src/planning/mod.rs
pub struct Planning { pub db: Db, pub issue_writes: RateLimiter, pub comments: RateLimiter }   // 60 and 30 a minute per person
// egret-dbt/src/planning/errors.rs — one value per code of spec 9.4
pub enum PlanError { Invalid(String), Search { term: String }, Stale { current: Value }, ParentCycle, DepthLimit, ChildrenLimit,
    LabelExists, MilestoneExists, LimitReached, LinkFromDescription, NotAuthor, ParentNotFound, LabelNotFound, MilestoneNotFound,
    PersonNotAllowed, TextTooLong { field: &'static str, max: u32 }, TooMany { field: &'static str, max: u32 } }
impl From<PlanError> for DbtApiError;
// egret-dbt/src/lib.rs
pub const DBT_PLAN_READ: &str = "dbt:plan:read";  pub const DBT_PLAN_WRITE: &str = "dbt:plan:write";
```

- [ ] **Step 1: migration number.** `git fetch`, list `migrations/` on `origin/main` and every open branch. `0319` is the highest on `main`; `0320` and `0321` belong to the dbt safe publish branch. Take the next free number, tell the Lead, check again right before the merge.
- [ ] **Step 2: failing migration tests,** then the SQL of spec 4.2 with its indexes and the seed as in `0290`: `('dbt:read','dbt:plan:read')`, `('dbt:develop','dbt:plan:write')`, plus `ws_admin`.

| Test in `planning_migration.rs` | Asserts |
|---|---|
| `applies_on_an_empty_database` | all nine tables and their indexes exist |
| `applies_on_a_filled_database` | two workspaces with projects and change requests from before: no row changed |
| `change_requests_get_the_mark` | `plan_merge_pending` is false on every old row, old merged ones included |
| `roles_are_seeded` | `dbt:read` gives read; `dbt:develop` also write; `ws_admin` both; `ws_viewer` neither; a second run adds nothing |
| `closed_and_done_are_one` | done without a reason, a reason without done, done without `closed_at`: refused |
| `bad_parents_are_refused` | itself; an issue of another workspace; a deleted issue that keeps a parent |
| `keys_stop_other_workspaces` | milestone, label, link (issue, dbt project and change request in every wrong mix) and branch from elsewhere: refused |
| `deletes_cascade_or_detach` | milestone deleted: issue stays, `workspace_id` kept. dbt project deleted: links and branches gone, issue stays. User deleted: author null, assignment gone. Workspace deleted: nothing left |
| `texts_have_limits` | title 0 and 201, description 60,001, comment 10,001, label 51, milestone 101: refused; 200 four-byte characters pass |

- [ ] **Step 3: permissions.** Failing first: `NT egret-controlplane catalog_drift`, `NT egret-workspace features_routes`. Change `egret-core/src/rbac.rs` (group "dbt Studio": "View issues, the board and milestones", "Create, edit, close, link and
  comment on issues; manage labels and milestones"), `PAGE_PERMISSIONS`, the catalog count in `egret-perm-ir` (+2, read it again), `EXTRA_FILES` in `catalog_drift.rs`, roles `dbt_plan_reader`, `dbt_plan_writer`, `dbt_plan_writer_nocr` in `egret-dbt/tests/common/mod.rs`.
- [ ] **Step 4: failing contract tests,** then types, errors and handlers that check permissions and answer 501.

| Test in `planning_contract.rs` | Asserts |
|---|---|
| `all_23_operations_are_documented` | the list written out in the test equals the operations of `egret_dbt::openapi()` |
| `each_operation_checks_permissions_first` | no session 401; without `dbt:read`, the plan permission, or `dbt:cr:read` (21 to 23): 403 naming the key, even with a broken body; with all: 501 |
| `feature_off_closes_every_route` | same answer as `GET /dbt/designs` with the feature off |
| `unknown_fields_are_refused` | extra field in each body: 400 `invalid_input` |
| `null_and_absent_differ` | `parent`, `milestone`, `type`, `due_date`: `null` clears, absent does not touch |
| `every_plan_error_has_its_status_and_code` | table against spec 9.4, with `details` |
| `responses_have_every_field` | an empty issue serialises all keys, `null` written out, later fields with the values of "Decisions" |

- [ ] **Step 4b: `tests/fixtures/plan_search.json`,** the shared examples of the search, written by hand from spec 9.3 before any parser exists: at least 40 rows `{q, want | error}`. T2b and T4a both read it. It holds: every qualifier and value of spec 9.3; upper case qualifiers; `label:"needs review"`; `label:a label:b`; `label:a,b`; `type:bug type:task` (the last counts); `EG-9`, `eg-9`;
  `#9`, `9`, `EG-09`, `EG-99999999999` (words); `fix: a bug`, `foo:bar`, `label:` (words); an unclosed quote (to the end); `is:banana`, `sort:up`, `no:cheese`, `parent:9` (errors with the term); empty; 501 characters (error); two spaces, tabs, a full-width space. A test checks that the file is valid and has no `q` twice.
- [ ] **Step 5: contract files.** `egret openapi > openapi.json`, `npm run gen:api`, the new codes in `dbtErrors.ts` with a sentence and a next step each. Run `committed_openapi_json_is_current`, `NT egret-dbt authz`, `NT egret-server feature_route_coverage`, frontend gate. A second `gen:api` changes nothing.
- [ ] **Step 6: mutations.** (1) Seed write to roles with `dbt:read`; (2) leave a key out of `PAGE_PERMISSIONS`; (3) drop `workspace_id` from the parent key; (4) check the body before the permission.
- [ ] **Step 7: commits** `feat(dbt): planning tables and permissions`, `feat(dbt): planning API contract`. `platform/reference/permissions.md` is regenerated in the docs repository by the same bot.

**QA looks at:** the permission matrix on a database upgraded from `main`; the operations against the spec; nothing visible changed. **After the merge the contract is frozen;** T2a, T3a, T4a and T4e start.

---

## Task 2: Issues

### T2a: store, tree, issue API, timeline and comments, people

**Bot:** Egret Backend DS, as three pull requests: T2a-1 rules, store and tree (steps 1 to 3); T2a-2 issue API and isolation (steps 4 and 5 without comments); T2a-3 comments, timeline, people. Each runs its own mutations of step 7. **Needs:** T1. **Branch:** `feat/a10-t2a-1` to `-3`.

```rust
// store.rs — the only code that writes plan_issues, plan_assignees, plan_issue_labels, plan_timeline, plan_workspaces
pub enum Actor { User(Uuid), PullRequest { project: Uuid, change_request: Uuid, number: i32, person: Option<Uuid> } }
pub async fn create(tx: &mut PgConnection, ws: Uuid, by: Uuid, new: NewIssue) -> Result<Written, StoreError>;
pub async fn update(tx: &mut PgConnection, ws: Uuid, by: Uuid, number: i32, patch: IssuePatch) -> Result<Written, StoreError>;
pub async fn close(tx: &mut PgConnection, ws: Uuid, actor: &Actor, issues: &[Uuid], reason: DbtPlanningCloseReason) -> Result<Vec<i32>, StoreError>;
pub async fn delete(tx: &mut PgConnection, ws: Uuid, by: Uuid, number: i32) -> Result<(), StoreError>;
pub async fn event(tx: &mut PgConnection, issue: Uuid, actor: Option<Uuid>, event: &'static str, data: Value) -> Result<(), StoreError>;
pub async fn lock_issues(tx: &mut PgConnection, ws: Uuid, ids: &[Uuid]) -> Result<Vec<IssueRow>, StoreError>;   // by number, one statement, live ones only
// tree.rs
pub const MAX_LEVELS: i32 = 8;  pub const MAX_CHILDREN: i64 = 100;
pub struct TreeLock(());                                                     // proof that plan_workspaces is locked
pub async fn lock_tree(tx: &mut PgConnection, ws: Uuid) -> Result<TreeLock, StoreError>;        // makes the row if it is missing
pub async fn check_parent(tx: &mut PgConnection, _: &TreeLock, ws: Uuid, issue: Option<Uuid>, parent: Uuid) -> Result<(), StoreError>;
// rules.rs — pure
pub fn clean_title(s: &str) -> Result<String, PlanError>;                    // also for labels and milestones, with their own limit
pub enum StateChange { None, Move, Close(DbtPlanningCloseReason), Reopen, Reason(DbtPlanningCloseReason) }
pub fn state_change(now: (DbtPlanningStatus, Option<DbtPlanningCloseReason>), status: Option<DbtPlanningStatus>, reason: Option<DbtPlanningCloseReason>) -> Result<StateChange, PlanError>;
// read.rs
pub struct Reader { pub user: Uuid, pub manages: bool, pub write: bool, pub cr: bool, pub env: bool }
pub async fn load_issues(db: &Db, ws: Uuid, who: &Reader, ids: &[Uuid]) -> Result<Vec<DbtPlanningIssue>>;       // fixed number of queries
// people.rs
pub async fn can_read_plans(st: &DbtState, ws: Uuid, user: Uuid) -> Result<bool>;
```

- [ ] **Step 1: failing unit tests** `titles` (trimmed; empty, over the limit, newline, NUL, U+202E, U+2066 to U+2069 refused; Vietnamese, emoji and Arabic pass) and `state_changes`: 4 statuses × sent status or none × reason or none, against a written table. A reason on an open issue without `done` is `invalid_input`.
- [ ] **Step 2: run, see red, implement, see green. Commit** `feat(dbt): planning rules`.
- [ ] **Step 3: failing tree tests** in `planning_tree.rs`.

| Test | Asserts |
|---|---|
| `parent_is_set_replaced_and_removed` | events `parent_changed` on the issue, `sub_issue_added` and `sub_issue_removed` on both parents |
| `cycles_are_refused` | itself, its child, a grandchild at level 8: 409 `plan_parent_cycle`, nothing written |
| `two_moves_never_make_a_cycle` | A under B and B under A, and a ring of three with three writers: one is refused, no deadlock, walking up from every issue ends. **Forced, not by luck:** the test holds the row of `plan_workspaces` in its own transaction, starts all writers, waits until `pg_locks` shows each of them waiting (only backends of the test's own database; a wait for a row shows as `transactionid` or `tuple`), then lets go |
| `depth_counts_the_moved_subtree` | level 8 passes, 9 is refused: by creating, by moving a leaf, by moving a subtree of height 3 under level 6 |
| `limits_hold_with_two_writers` | two adds at 99 children: one passes. Two moves that only together exceed 8 levels: one passes. Forced in the same way |
| `bad_parents_have_one_answer` | unknown, deleted, other workspace: the same 422 `plan_parent_not_found` |
| `nothing_is_inherited` | the child keeps its labels, milestone, status |
| `closing_never_spreads` | parent closed: children open; last child closed: parent open; child added to a closed parent: passes, parent stays closed |
| `delete_frees_the_children` | 3 children become top issues with an event; the deleted one leaves its parent's count; at the same moment as an add below it: the add is refused or ends as a top issue, never below a deleted one |

- [ ] **Step 4: failing issue tests** in `planning_issues.rs`.

| Test | Asserts |
|---|---|
| `create_defaults` | no type, todo, number 1 then 2, key `EG-1`; the second workspace starts at 1 |
| `numbers_are_unique_under_load` | 50 creates at once: 1 to 50, no gap; a deleted number is not used again |
| `closing_and_reopening` | each row of spec 5's first table that a person can do; `closed_by`, `closed_at` set and cleared; create with `done` is closed as completed |
| `two_writers_on_one_text` | second save 409 `plan_issue_stale` with `details.current`; the first's text stays |
| `status_write_does_not_touch_text`, `text_without_version` | version unchanged; 400 |
| `assignee_without_rights_does_not_block` | one of two assignees loses the right to read plans: adding a third passes, adding the first again after removal is refused |
| `limits` | 11 assignees, 21 labels: 422 `plan_too_many`; issue 20,001 (rows by SQL): 409; write 61 in a minute: 429 |
| `unknown_references` | label, milestone, closed milestone newly set, person: codes of spec 9.4 |
| `delete_rules` | creator 204; other 403 `plan_not_author`; `dbt:manage` 204; afterwards 404 on every route |
| `events_and_audit` | one event per changed field, none when nothing changed; audit without title or text |
| `comments` | write, edit own, edit other's 403, delete own, delete with `dbt:manage`; a deleted one keeps its place without text; 2,001: 409, also with two writers at 1,999 (forced on the issue's row); allowed on a closed issue |
| `timeline_pages` | oldest first, no repeat or gap over pages; names filled in when read; "Deleted user" as `actor: null` |
| `viewer_flags` | reader, writer, creator, manager against `can_*` |
| `query_count_is_fixed` | issue with 1 and with 60 children: the same number of statements. The test first proves that its counter sees a known query [A] |

- [ ] **Step 5: failing people and isolation tests.** People: only plan readers, members through a group, not inactive or service accounts, equal names get a hint and never the email, at most 10, `q` over 100 is 400. Isolation: `other_workspace_equals_unknown` calls every operation that is not a stub, taken from the OpenAPI document, with ids of another workspace and random ones; status and body are equal. **Issue routes take a number, and every workspace has a number 1:** so workspace B gets 30 issues and A only 3, and the calls use 4 to 30, which exist only in B; a lookup without `workspace_id` then answers 200 and the test is red. The same for references in bodies: `parent` (a number only B has), `labels`, `milestone`, `assignees`.
- [ ] **Step 6: run: red. Implement** `store` and `tree`, then `read`, then handlers. **Run: green.** Take routes 2 to 9 and 20 out of `is_planning_stub`.
- [ ] **Step 7: mutations.** (1) Count children before the lock; (2) leave out the height of the moved subtree; (3) drop `workspace_id` in the lookup; (4) compare `text_version` outside the transaction; (5) keep the children's parent on delete; (6) check all assignees instead of the added ones.
- [ ] **Step 8: clippy, `NT egret-dbt authz`, commit** `feat(dbt): planning issues, sub-issues and comments`.

**QA looks at:** isolation, the tree with two real clients, reopening, numbers after deletes.

### T2b: search, list, board

**Bot:** Egret Backend DS 2. **Needs:** T2a. **Branch:** `feat/a10-t2b`.

```rust
pub struct Search { pub words: Vec<String>, pub key: Option<i32>, pub open: Option<bool>, pub labels: Vec<Vec<String>>, pub assignee: Option<Who>, pub author: Option<Who>,
    pub milestone: Option<String>, pub issue_type: Option<DbtPlanningIssueType>, pub status: Option<DbtPlanningStatus>, pub reason: Option<DbtPlanningCloseReason>,
    pub parent: Option<i32>, pub no: Vec<Missing>, pub sort: Sort }
pub enum Who { Me, Id(Uuid), Name(String) }
pub fn parse(q: &str) -> Result<Search, PlanError>;                          // pure
```

- [ ] **Step 1:** read `tests/fixtures/plan_search.json` (T1). A missing case is added there, with the Lead's word, because T4a reads the same file.
- [ ] **Step 2: failing** `every_example_parses`, then the parser: one pass over characters, no regex. Green.
- [ ] **Step 3: failing tests** in `planning_list.rs`: `each_term_on_forty_issues` (hand-written expected sets; terms combined); `percent_and_underscore_are_characters`; `counts_ignore_state` (`open` and `closed` with `is:`, `status:`, `reason:` in `q`); `a_name_shared_by_two_people`;
  `unknown_values_find_nothing`; `pages_do_not_repeat_or_skip` (120 issues, each sort, equal timestamps, a row changed between pages); `cursor_of_another_search` (400 `invalid_cursor`); `sub_issues_are_listed`; `details_follow_the_reader` (no `dbt:cr:read`: `pull_requests` null, the count stays);
  `board_columns` (four in order, total, 50 cards by last change, `is:` in `q` ignored); `board_name` (workspace's name, rename, `null` resets, reader 403); `query_count_is_fixed`.
- [ ] **Step 4: run: red. Implement. Run: green.** Take routes 1, 10, 11 out of the stub list.
- [ ] **Step 5: mutations.** (1) Join labels with OR; (2) let `#9` match EG-9; (3) drop `id` from the cursor; (4) let counts follow `is:`.
- [ ] **Step 6: commit** `feat(dbt): search issues and board`.

### T2c: labels and milestones

**Bot:** Egret Backend DS 2, after T2b. **Needs:** T2a. **Branch:** `feat/a10-t2c`.

- [ ] **Step 1: failing tests** in `planning_labels_milestones.rs`. Labels: by name; default colour gray; same name in other case 409 on create **and** rename, own name in other case passes; name `epic` passes; hidden characters **anywhere** in the name refused; unknown colour 400; label 201: 409; delete
  removes it from issues with one event each. Milestones: same rules for the title; due date in the past passes; `due_date: null` clears; closed ones leave `state=open` and keep their issues; counts by reason (all three count as closed); a deleted issue is not counted; delete leaves issues with an event; order: due date, without one last, then title.
  Both: `two_creates_at_once` (one 201, one 409, never 500), two creates at 199 (one passes, forced on the row of `plan_workspaces`), `other_workspace_equals_unknown`, reader 403, audit without names.
- [ ] **Step 2: run: red. Implement. Run: green.** Take routes 12 to 19 out of the stub list.
- [ ] **Step 3: mutations.** (1) Compare without `lower`; (2) drop `workspace_id` in DELETE; (3) count `not_planned` as open.
- [ ] **Step 4: commit** `feat(dbt): planning labels and milestones`.

---

## Task 3: Links and closing

### T3a: keywords in text

**Bot:** Egret Backend DS 2. **Needs:** T1. No database, so it runs beside T2a. **Branch:** `feat/a10-t3a`.

```rust
pub fn closes_in_text(body: &str) -> Vec<i32>;      // the first 10 different issues, in order
```

- [ ] **Step 1: failing table test.**

| Input | Expected |
|---|---|
| Each of `close closes closed fix fixes fixed resolve resolves resolved` + ` EG-9`; `CLOSES EG-9`, `Closes: EG-9`, `closes eg-9`, `- Closes EG-9.`, `(Closes EG-9)` | 9 |
| **`Closes #9`, `#9`, `Closes GH-9`, `Closes EG9`, `Closes EG #9`, `Closes acme/shop#9`** | nothing |
| `EG-9` alone, `Part of EG-9`, `Encloses EG-9`, `Closes EG-9a`, `Closes EG-9-x`, `Closes XEG-9`, `Closes the EG-9` | nothing |
| `Closes EG-0`, `EG--1`, `EG-09`, `EG-99999999999` after `Closes` | nothing, no panic |
| `Closes EG-9, EG-10`; `Closes EG-9, closes EG-10`; `Closes EG-9` twice | 9; 9 and 10; 9 once |
| Inside backticks, a fence of three backticks or `~~~`, an unclosed fence (to the end), `<!-- … -->` over lines, **an unclosed `<!--` (to the end)**, `<pre>`, `<code>` and either of them unclosed, tags in any case | nothing |
| Directly before and after such a block | found |
| A fence of four backticks holding three | nothing inside, found after |
| Windows line ends; 60,000 backticks | same result; under 100 ms |
| 12 different issues | the first 10 |

- [ ] **Step 2: run: red. Implement** as a scanner by line that first blanks out code and comments. No new crate. **Green.**
- [ ] **Step 3: mutations.** (1) Accept `#`; (2) end a fence at any fence; (3) drop the check of the character after the number.
- [ ] **Step 4: commit** `feat(dbt): read closing keywords`. Lines indented by four spaces are not treated as code, because nested lists look the same; the report says so.

### T3b: links and the hook

**Bot:** Egret Backend DS, as two pull requests: T3b-1 links by a person and what a reader may see; T3b-2 the hook, text links and closing. **Needs:** T2a, T3a. **Branch:** `feat/a10-t3b`. **Security review before merge.**

```rust
pub struct PrSeen<'a> { pub ws: Uuid, pub project: Uuid, pub cr: Uuid, pub number: i32, pub head: &'a str, pub default_branch: &'a str,
    pub old: Option<PrState>, pub new: PrState, pub heard: Heard, pub merged_by: Option<Uuid> }
pub enum Heard { MergeDelivery, Other }     // MergeDelivery: webhook `pull_request`, action `closed`, `merged` true. Every other caller says Other
pub struct PrState { pub status: String, pub body: Option<String>, pub base: String }        // status after "merged never goes back"
pub async fn on_pull_request(tx: &mut PgConnection, seen: &PrSeen<'_>) -> Result<()>;
pub async fn link(tx: &mut PgConnection, ws: Uuid, project: Uuid, cr: i32, issue: i32, by: Uuid) -> Result<(), StoreError>;
pub async fn unlink(tx: &mut PgConnection, ws: Uuid, project: Uuid, cr: i32, issue: i32, by: Uuid) -> Result<(), StoreError>;
```

**The hook, in order,** right before `tx.commit()` in `apply_pr`, which now also reads `base_branch` of the old row and `default_branch` of the locked project. `apply_pr` and `apply_pr_settled` get `heard` and `merged_by`; only the merge route in `review_api.rs` passes a person:

1. If the row is new, already merged and `heard` is `Other`: set `plan_merge_pending` and stop; nothing is linked or closed. If the stored state was already `merged`: go on only when `heard` is `MergeDelivery` and the mark is set; clear the mark in the same transaction and treat the row as new and merging now. Otherwise stop. The mark is what separates this case from a replay after somebody reopened the issue.
2. If the row is new, or its body or base changed: the wanted issues are `closes_in_text(body)` when the base is the default branch, else none. If new, also the issue of `plan_branches (project, head)`; that row is deleted in the same transaction once it has linked.
3. Merging now = `new.status == "merged"` and the base is the default branch. If nothing is wanted, removed or merged: stop, without a lock.
4. `lock_issues` for wanted, currently linked and removed issues in one call; read again.
5. Make the `description` rows equal to the wanted set and add the `branch` row, with the limits of ten counted under the lock. Write `pull_request_linked` or `…_unlinked` and the pull request's `issue_linked` or `issue_unlinked` only when the *pair* appears or disappears.
6. If merging now: `store::close(linked, Completed)` with `Actor::PullRequest`. Closed ones are skipped inside.

`link` and `unlink` take the same locks: project `FOR SHARE`, change request `FOR UPDATE`, issue. If a `description` row exists, `unlink` answers `plan_link_from_description` and changes nothing; otherwise it removes `person` and `branch`.

- [ ] **Step 1: failing closing tests** in `planning_closing.rs`, with real webhooks through `fx.hook`; one per row of spec 5's second table:

| Test | Asserts |
|---|---|
| `merge_closes_every_linked_issue` | by text, person and branch; from todo, in progress, in review; reason completed; event with the pull request's number |
| `merge_closes_with_open_sub_issues` | the parent is closed, the sub-issues stay open |
| `closed_issues_keep_their_reason` | not planned stays; no second event |
| `the_first_of_two_merges_closes` | the second pull request stays linked and changes nothing |
| `merge_elsewhere_closes_nothing` | also when the base is later changed |
| `first_seen_in_its_merge_delivery_closes` | the message of the opening was lost; the delivery `closed` with `merged` closes |
| `edit_of_an_unknown_old_merged_pr_closes_nothing` | the pull request was merged before Egret knew it; deliveries `edited`, `synchronize` and a review, each with `Closes EG-9` in the text: no link, no event, issue unchanged; a second edit too |
| `opened_handled_after_the_merge_then_the_merge_delivery_closes` | the host already shows the pull request merged when `opened` is handled: nothing; then `closed` with `merged`: linked, closed once, the branch row used; the same delivery again after a person reopened the issue: stays open |
| `a_failed_first_sight_of_a_merge_is_not_lost` | the hook fails on the first merge delivery, a sync stores the row and sets the mark, the merge delivery sent again closes |
| `connecting_a_repository_closes_nothing` | sync of a repository with old merged pull requests |
| `only_the_merger_is_named` | opened in Egret by one, edited in Egret by another, merged on GitHub: closed without a name; merged in Egret: the person who merged |
| `nothing_else_changes_a_status` | opened, draft, ready, new commit, reviewed, closed, reopened, linked: status and `updated_at` as before, except the link event |
| `a_replay_does_not_close_a_reopened_issue` | merge, person reopens, the same delivery, a title edit and a sync: stays open |
| `a_late_open_message_after_merge_does_nothing` | |
| `link_after_merge_closes_nothing` | |
| `merge_button_and_webhook_together` | `review_api` merge and webhook at once, both held on the change request's row and let go together, in either order: one event, the person's name kept if theirs is first; no deadlock |
| `a_failure_rolls_back_the_pull_request_too` | a test trigger fails the issue update: no merged state either; the next delivery does both |
| `one_bad_pull_request_does_not_stop_the_sync` | three pull requests, the hook of the first fails: the other two are written, the dbt project is marked stale, the next pass repairs it |

- [ ] **Step 2: failing link tests** in `planning_links.rs`.

| Test | Asserts |
|---|---|
| `text_links_follow_the_description` | added, changed, removed; a person's link to the same issue survives; base changed away from default: text links go, a person's stays |
| `hash_9_is_never_eg_9` | EG-9 exists, body `Closes #9`: nothing. Body `Closes EG-9` in pull request #9: only the issue |
| `text_never_reaches_another_workspace` | elsewhere, deleted, unknown: no link, same answer, no number in the log |
| `one_repository_in_two_workspaces` | each closes its own EG-9 |
| `issue_of_any_dbt_project` | one issue, pull requests of two dbt projects |
| `branch_links_on_first_sight_only` | removed by a person: a later delivery does not bring it back. A branch `9-x` that is not in `plan_branches` links nothing |
| `a_reused_branch_name_links_once` | merged, issue reopened, a new pull request from the same name: no link, its merge closes nothing |
| `a_link_from_the_description_cannot_be_unticked` | 409 `plan_link_from_description` and nothing changes, also when a person linked it too; after the keyword is edited away the person's link is left and can be removed |
| `limits_of_ten` | person: 422 `plan_too_many`; text: the first ten, silently; two writers at nine, forced on the issue's row: one passes |
| `forks_do_nothing` | as today |
| `both_timelines_show_it` | issue and pull request; the pull request's events lose `issue` for a reader without `dbt:plan:read` |
| `an_issue_hides_pull_requests_without_cr_read` | issue, timeline, list and board for a reader with `dbt:plan:read` only: no pull request number, title, dbt project or branch name anywhere in the raw JSON; the count stays; `closed` stays without them |
| `put_delete_and_list` | permissions of spec 8; unknown pull request 404; audit |

- [ ] **Step 3: run both: red. Implement** `links.rs`, the hook, routes 21 to 23, `pull_requests` in `read.rs`. **Run: green.**
- [ ] **Step 4: old behaviour.** `NT egret-dbt` for `change_requests`, `webhook`, `merge_gate`, `cr_inbox`, `reviews`, `authz`, `planning_isolation`: green without edits, except the stub list.
- [ ] **Step 5: mutations.** (1) Use `kinds` instead of old and new state; (2) drop the default branch check; (3) close although the stored state was merged; (4) drop the workspace in the text lookup; (5) delete all sources on unlink; (6) treat every first sight of a merged pull request as a merge; (7) keep the row in `plan_branches`; (8) leave `project_id` in the `closed` event.
- [ ] **Step 6: commit** `feat(dbt): link pull requests to issues and close them on merge`.

**QA looks at:** the lock order against `apply_pr`; merging in Egret and on GitHub with a real test repository; a description edited on GitHub.

---

## Task 4: Screens

T4a first; then T4b and T4c side by side; T4d after T4b; T4e any time after T1; T4f last, because it makes the menu visible.

**Before T2 is merged** the screens run on canned answers: `V/__tests__/planData.ts` holds fixed objects of the **generated** types (issues, a board, milestones, a timeline) and small makers for them. It has **no rules**: no search, no tree, no versions, no counting. A test says which answer comes for which request, in order, errors and 409 included; `tests/e2e/planningMock.ts` does
the same for Playwright. A second server in TypeScript would only prove itself. What the server really does is proven in T2, T3 and by `planning-real.spec.ts` in T4f; T4 is not finished before that passes.

**Every T4 pull request** runs its Playwright file on the mock at 1440 and 360 px, light and dark, with axe (WCAG 2.2 A and AA), no sideways scroll of the page, no request to another host and no console error. The bot compares each page with the approved mock side by side and lists every difference in the report.

### T4a: client, search, issue list

**Bot:** Egret Frontend DS. **Needs:** T1. **Branch:** `feat/a10-t4a`.

```ts
// api/planning.ts
export function usePlanningAvailable(ws: string | undefined, enabled: boolean): boolean;      // like useDesignsAvailable; 501, 404, 503 → false
export const planningKeys: { all(ws); issues(ws, q); issue(ws, n); timeline(ws, n); board(ws, q); labels(ws); milestones(ws, state); people(ws, q); ofPullRequest(ws, project, cr) };
// searchTerms.ts — pure
export function terms(q: string): string[];                                                    // keeps quotes together
export function hasTerm(q: string, key: string, value: string): boolean;
export function toggleTerm(q: string, key: string, value: string, many?: boolean): string;     // quotes a value with a space; many: labels
// planUi.ts
export const STATUS_LABEL, TYPE_LABEL, REASON_LABEL;                                           // full Records of the generated types
export function parseIssueKey(key: string): number | null;                                     // "EG-9", "eg-9"; not "9", "#9", "EG-09"
export const issuesPath, issuePath, boardPath, milestonesPath;
```

- [ ] **Step 1: axe.** `axe-core` at the version of the lock file becomes a dev dependency without `npm ci`. `tests/e2e/axe.ts` fails on a button without a name; prove it.
- [ ] **Step 2: failing unit tests** for the pure functions; `terms` runs over every `q` of `plan_search.json` from T1, read from its place in `crates/` by the test only (never imported from `src`, which breaks the image build).
- [ ] **Step 3: failing component tests.**

| Test | Asserts |
|---|---|
| `routes` | `issues`, `issues/EG-9`, `board`, `milestones`; none is taken for a pipeline; a workspace switch keeps the page and drops the issue; `projects` is still the dbt project list |
| `the_list_matches_the_mock` | row parts of spec 10.2; ring; "was closed as not planned"; milestone; sub-issues included |
| `the_url_is_the_search` | starts with `is:open`; Enter sends; each menu changes the text; Labels adds, the others replace; Back restores; Clear |
| `assigned_to_me_is_a_toggle` | sets and removes `assignee:@me`, `aria-pressed` |
| `typing_letter_by_letter` | `userEvent.type`: no request before Enter; an older slow answer never replaces a newer one |
| `bad_search` | message under the box, list stays |
| `people_with_one_name` | the menu writes the id |
| `new_issue` | title, description, type; empty title refused; Enter twice: one issue; Enter that ends an IME composition is not sent; error keeps the text; opens the issue |
| `states` | spec 10.8: loading, none yet, nothing matches, error, no permission, read only (no New issue) |

- [ ] **Step 4: run: red. Implement.** Eight `--label-*` pairs in `index.css`, light and dark, at least 4.5:1. **Green.** `planning-issues-mock.spec.ts`.
- [ ] **Step 5: mutations.** (1) Search in component state; (2) `toggleTerm` without quotes; (3) `parseIssueKey` accepts `#9`; (4) leave out the `issues/:key` route.
- [ ] **Step 6: frontend gate, commit** `feat(frontend): issues list and search`.

### T4b: issue page

**Bot:** Egret Frontend DS, as two pull requests: T4b-1 `PlanMarkdown`, head, description, side fields; T4b-2 sub-issues, timeline, closing, conflicts. **Needs:** T4a. **Branch:** `feat/a10-t4b-1`, `-2`.

- [ ] **Step 1: failing tests for `PlanMarkdown`.** Raw HTML gives no element; `javascript:`, `data:`, `vbscript:` in any case or with entities give no link; an image becomes a link and there is no `img` and no request; links have `noopener noreferrer nofollow`; `EG-9` links to the issue, in code it does not; `#9` is text; tables, task lists and wide code work.
- [ ] **Step 2: failing page tests.**

| Test | Asserts |
|---|---|
| `head` | title, key, state badge for all four states, parent chip, ring; Edit title: save, cancel, Escape |
| `sub_issues` | create (type Task preset; parent stays open), add existing (leaves out itself, its ancestors and its children), child without title; server's `plan_children_limit`, `plan_depth_limit`, `plan_parent_cycle` shown in words |
| `relationships` | set, replace, remove the parent |
| `close_and_reopen` | Close; three reasons; a text in the box is sent as a comment first; Reopen gives Todo; a closed parent with open sub-issues shows no warning and no change below |
| `status_in_projects` | Done closes, leaving Done reopens; the badge follows |
| `side_fields` | assignees up to 10 and "Assign yourself", labels, type, milestone: menu, set, clear, error returns the old value; unknown label typed: created |
| `conflict_keeps_both_texts` | 409: both side by side; Keep mine, Use theirs, edit; a second 409 works too |
| `typed_text_survives` | a refetch while typing; leaving and coming back (draft in `sessionStorage` per workspace and issue); reload warns |
| `timeline` | each event of spec 9.2 in words; an unknown event does not break; own comment edit and delete; "Deleted user"; own Retry |
| `delete` | in the "…" menu; says that sub-issues become top issues; back to Issues |
| `read_only`, `bad_keys` | no controls; `EG-x`, `9`, `#9`, deleted: not found with a link; `eg-9` opens EG-9 |

- [ ] **Step 3: run: red. Implement. Green.** `planning-issue-mock.spec.ts`; at 360 px the side column is under the main one.
- [ ] **Step 4: mutations.** (1) Remove the image override; (2) resend with the old version; (3) reset the editor when data arrives; (4) close the children in the cache.
- [ ] **Step 5: frontend gate, commit** `feat(frontend): issue page`.

### T4c: Projects (the board) and Milestones

**Bot:** Egret Frontend DS. **Needs:** T4a. **Branch:** `feat/a10-t4c`.

**Produces:** `useBoardMove(ws, q): { move(n: number, to: DbtPlanningStatus): void; pending: ReadonlySet<number> }`.

- [ ] **Step 1: failing board tests.**

| Test | Asserts |
|---|---|
| `four_labelled_lists` | Todo, In progress, In review, Done with counts; empty ones stay; column with 73: "Show all 73" to `status:` |
| `the_board_is_never_called_dbt_project` | heading is the board's name; no text "project" on the page without "Projects" as the menu's name; rename and reset |
| `move_by_menu`, `move_by_drag`, `move_by_keyboard_drag` | card moves at once, focus stays on it, live region says "EG-9 moved to In review"; Escape and its own column send nothing |
| `done_closes_and_back_reopens` | state icon changes with it |
| `failed_move_returns` | place, focus and message |
| `refresh_does_not_undo_a_move` | a refresh that began before the move does not bring the card back; none while dragging or hidden; at once on focus |
| `add_item` | `userEvent.type`, Enter: added, field empty, focus still there; in Done: closed; error keeps the text |
| `read_only`, `narrow`, `reduced_motion` | no handle and no Add item; one column at a time at 360 px; no animation |

- [ ] **Step 2: failing milestone tests:** `rows` (spec 10.5: percent with 0 issues is 0, "Past due by 1 day", today is not past due at 23:30 in the person's own time zone), `open_and_closed`, `create_edit_close_delete`, `title_opens_the_search` (title with a space and with a quote), `labels_dialog` (rename, colour, delete with confirmation).
- [ ] **Step 3: run: red. Implement. Green.** `planning-board-mock.spec.ts` drags with a real mouse and keyboard, once with 4 × 50 cards.
- [ ] **Step 4: mutations.** (1) Do not cancel a running refresh on move; (2) do not restore on error; (3) move focus to the page; (4) divide by zero issues.
- [ ] **Step 5: frontend gate, commit** `feat(frontend): planning board and milestones`.

### T4d: Development on both pages

**Bot:** Egret Frontend DS. **Needs:** T4b, T3b. **Branch:** `feat/a10-t4d`.

- [ ] **Step 1: failing tests.** Issue: `linked_pull_requests` (icon and name for open, draft, merged, closed; dbt project's name only when there are several), `link_and_unlink` from the menu, `from_description_is_locked` (checked, disabled, the sentence of spec 7.1), `without_cr_read` ("2 linked pull requests"), `without_a_connection` (the sentence of spec 10.6), `later_parts_hidden` (no
  Create a branch and no stage while the API says so).
  Pull request page: `development_block` ("Successfully merging this pull request may close these issues."; merged: the closed issues), link and unlink, `issue_events_in_the_timeline`, `without_plan_read` (no block, no gap), `design_card_stays`. After a merge in the page the issue's cache is refreshed. All existing tests of `ChangeRequestPage` pass unchanged.
- [ ] **Step 2: run: red. Implement. Green.** `planning-development-mock.spec.ts`: link from each side; the request is right and the next answer is shown. Both sides together are checked in T4f.
- [ ] **Step 3: mutations.** (1) Enable the locked entry; (2) refresh only one of the two pages; (3) show the block without the permission.
- [ ] **Step 4: frontend gate, commit** `feat(frontend): link issues and pull requests`.

### T4e: the word "pull request"

**Bot:** Egret Frontend DS, then Egret Backend DS for the messages of the server. **Needs:** T1; before T4f. **Branches:** `feat/a10-t4e-ui`, `feat/a10-t4e-server`.

Only words people read. **Not** changed: URLs, API paths, types, permission keys, audit actions, error codes, table names, event kinds, file names. `CHANGELOG` and old specs stay.

- [ ] **Step 1: list first.** `git grep -niE "change request|\bchanges\b"` over `frontend/src` (71 lines in 25 files on 2026-12-29, without tests and generated code) and the messages in `egret-dbt`. The report has the list with "changed" or "kept, because". Kept, for example: "Changes requested" (a verdict), "Unsaved changes".
- [ ] **Step 2: failing test** `no_change_request_on_screen`: renders list, page, dialog, Studio chip, Home and Deployment with canned answers and finds no "change request" in text or accessible names. `every_old_url_still_opens`: `/changes`, `/changes/:id/:n`, `?tab=reviews`.
- [ ] **Step 3: change the words;** adjust tests that check them. The permission descriptions in `rbac.rs` change too, so `openapi.json` and the permission reference may be regenerated by this task alone; the Lead confirms that only texts differ.
- [ ] **Step 4: frontend gate; `NT egret-dbt` for `change_requests`, `reviews`, `merge_gate`. Commits** `feat(frontend): say pull request`, `feat(dbt): say pull request in messages`.

### T4f: menu, shortcuts, real check, docs

**Bot:** Egret Frontend DS. **Needs:** T2b, T2c, T4c, T4d, T4e. **Branch:** `feat/a10-t4f`.

- [ ] **Step 1: failing menu tests:** group **Plan** first, with Issues, Pull requests, Projects, Milestones; "Changes" is gone from Build; its open count is kept; without `dbt:plan:read` or on 501, 404, 503 only Pull requests is left in the group; without `dbt:cr:read` it is left out; `pipelinesSection` is right for `issues/EG-9`, `board` and `changes/…`; the heading differs from every other area's.
- [ ] **Step 2: failing shortcut tests:** `c`, `/`; nothing while a field, menu or dialog has the focus, with Ctrl, Cmd or Alt, during IME, or on key repeat; can be switched off; gone on other pages.
- [ ] **Step 3: run: red. Implement. Green.**
- [ ] **Step 4: `planning-real.spec.ts`** on a real backend: issue, sub-issue, sub-sub-issue; two browsers on one text; move on the board; milestone; a pull request with `Closes EG-…` (Git host as in `dbt-review-real.spec.ts`), merged in Egret: the issue is closed with its open sub-issue left open; reopen. Linked from the issue and seen on the pull request, and the other way round. A reader sees no controls. Another workspace gets not found.
- [ ] **Step 5: mutations.** (1) Show the group on 501; (2) shortcuts inside fields; (3) `pipelinesSection` ignores `issues/…`.
- [ ] **Step 6: docs** in `egret-data/docs`, own worktree: new page "Plan work with issues" (issues and sub-issues, search, board, milestones, `Closes EG-9` and why `#9` is different, what closes an issue, permissions, limits, one repository in two workspaces, GitLab); "pull request" in the existing pages; menu; regenerated permission and API reference. Screenshots at `deviceScaleFactor: 2`,
  cropped to what they show, PNG; every picture with the old sidebar is taken again. The page says what is not there yet: create a branch, stage, mentions.
- [ ] **Step 7: frontend gate, docs build, commit** `feat(frontend): planning in the Pipelines menu`.

**QA looks at (whole of T4):** the four screens beside the mock; each state of spec 10.8; keyboard only; 360 px; dark; a hostile description; two people at once; the docs against the screen.

---

## Left ready for T5 to T9

| Task | What T1 to T4 leave |
|---|---|
| T5 stage | `PullRef.delivery` and `reverted_by` in the contract, always `null`; `load_issues` as the one place to fill them; the UI shows a value as soon as there is one |
| T6 mentions | `mentions` in the shapes, `can_read_plans`, people search, `event` for new assignees |
| T7 branch | Table `plan_branches`, read by the hook; `branches`, `can_create_branch`, event `branch_created` in the contract; the place in `DevelopmentBlock` |
| T8 pull request page | `SearchBox`, `searchTerms`, `PlanMarkdown`, `CommentBox`, `Timeline` to reuse; the tabs and `GateBar` untouched |
| T9 finish | `query_count_is_fixed`, the axe helper, `planning-real.spec.ts` as the start of the full journey |

T7 and T8 come first after T4, because the mock shows them. Their plans are written when T3b is merged.

## Order and assignment

```
T0 → T1 ─┬─ T2a ─┬─ T2b ──────────────┐
         │       ├─ T2c ──────────────┤
         ├─ T3a ─┴─ T3b ─┐            │
         ├─ T4a ─┬─ T4b ─┴─ T4d ──────┼─ T4f
         │       └─ T4c ──────────────┤
         └─ T4e ──────────────────────┘
```

| Task | Bot | Needs | Why this bot |
|---|---|---|---|
| T1a, T1b | Egret Backend DS | T0 | migration and permissions first, then the contract |
| T2a-1, -2, -3 | Egret Backend DS | T1 | one bot keeps the store in one hand |
| T2b | Egret Backend DS 2 | T2a | a written grammar and examples |
| T2c | Egret Backend DS 2 | T2a | clear and small |
| T3a | Egret Backend DS 2 | T1 | a pure function with a full table; beside T2a |
| T3b-1, -2 | Egret Backend DS | T2a, T3a | transaction and security: QA reviews each before the next starts |
| T4a | Egret Frontend DS | T1 | known patterns, a mock to follow |
| T4b-1, -2 | Egret Frontend DS | T4a | untrusted text, conflicts: security review of T4b-1 |
| T4c | Egret Frontend DS | T4a | known patterns; after T4b |
| T4d | Egret Frontend DS | T4b, T3b | two pages and their caches |
| T4e | Egret Frontend DS, Egret Backend DS | T1 | words |
| T4f | Egret Frontend DS | T2b, T2c, T4c, T4d, T4e | menu, docs |

Egret QA reviews each pull request before the next task that needs it. **Since 2026-12-30 all code is written by the three DeepSeek bots;** Egret QA and Egret Lead review. After two failed rounds the Lead takes the diff, narrows the task or repairs it, and tells the owner. A brief names the files, the order of locks and the tests; nothing about rights, locks or the migration is left to the bot. T1, T3b and T4b also get a security review. Small pull requests are joined into batches for CI by the Lead.

## Kế hoạch dọn dẹp

| What | Who | When |
|---|---|---|
| Worktree `wt/plan-airflow-a10`, branch `docs/plan-airflow-a10` | Lead | When this document is merged |
| Worktree `wt/a10-<task>` and branch `feat/a10-<task>` for each task; docs worktrees `wt/docs-a10-t1`, `wt/docs-a10-t4f` | Lead: `git worktree remove`, `git worktree prune`, delete the local and remote branch | Right after each merge |
| Test Postgres `a10-<task>-pg` and its volume, dev servers, test repository on GitHub, screenshots and logs outside git | The bot that made them; the report lists what was removed | End of each task |
| `/home/viethq/.cache/egret-target-a10-<bot>` | Lead | After T3b |
| Any other `target` folder; hashes older than 2 days in `egret-target/debug/build` and `incremental` | Lead | After T3b and T4f |
| `node_modules` | Stays: shared copy `wt/fe-nm-source`. Only the link in a worktree is removed | With the worktree |
| Runner images: `docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h`, `builder prune -af`; stopped runners | Lead | After T4f |

Before each assignment: `df -h /`. Below 200 GB free, clean first. On 2026-12-29 it showed 598 GB free.

## Not checked

- The SQL of spec 4.2 ran on Postgres 19 (PGlite) with stand-in tables, not on Postgres 16, Egret's migrations or with two writers: T1 and T2a prove that.
- Whether a test subscriber sees `sqlx::query` events (T2a). If not, count with a wrapper around the pool.
- Whether the app's CSP allows the axe script on these pages (T4a); three Sheets specs already load it.
- `RateLimiter` is per process: with several replicas a person gets the limit once per replica. Accepted.
- Speed. The goals of spec 13 are measured in T9.
- What Sheets co-editing and A1 change in the files named here: Task 0.

## Open questions

None blocks the start. The two for the owner are Q1 and Q2 in spec section 19; this plan follows the recommendations.
