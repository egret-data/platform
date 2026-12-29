# Slice A10: epics, issues and tasks in Egret

- Status: approved by the owner on 2026-12-25 (Q1, Q2 and Q4 answered; Q3, Q5 and Q6 keep their defaults)
- Date: 2026-12-25
- Parent: [Airflow and Cosmos programme](2026-12-25-airflow-cosmos-programme-design.md), sections 2, 7, 9 and 13
- Code read at: `333b2387b` (`origin/main`)
- **In force again since 2026-12-29 21:56.** The owner limited planning to dbt and Airflow work. The wider
  [Planning module](2026-12-29-planning-module-design.md) is withdrawn; it changes nothing here.
- **Screens under revision:** the owner found the first mock too complex and asked for a layout like GitLab's. A new mock waits for approval.
  Until then section 10 is not final, and no screen is coded.
- Not started: implementation begins after Egret Sheets is finished. The plan with test-first steps is written before that.

**Evidence marks.** [C] read in Egret code. [S5] taken from the Sheets S5 draft, not merged. [P] approved in the
programme spec. [A] assumption, to be checked at the task named. Everything unmarked is a decision made here.

---

## 1. Goal and scope

A team plans work in Egret and sees, without leaving it, which change delivers each item and where that
change is running. Exit bar [P]: an epic can be followed from plan to production in Egret.

**Ease of use comes first.** The test is a team of two with no configuration:

- The Plan page works as soon as the Pipelines area is on. No board, workflow, label or sprint to set up.
- Creating an item needs only a title. Everything else has a default.
- Epics, tasks, labels, priority and dates are optional. A flat list of issues is a complete way to work.
- A Git project is not required to plan. It is required to link changes.
- Status follows the change request, so nobody has to update two places.

**In scope:** the three levels, list, board, detail, my work, comments, mentions, links to designs, change
requests and deployments, the derived delivery stage, starting work from an item.

**Out of scope:** section 15.

## 2. Options considered

| Question | Options | Choice and reason |
|---|---|---|
| Where the delivery stage comes from | (a) read `releases.changelog`; (b) store a stage on the item and update it by hooks; (c) store what each release contains, derive the stage on read | **(c)**. (a) is wrong, see 2.1. (b) drifts, and one activation would update many items inside the deployment transaction |
| How "Start work" makes a branch | (a) call the Git host; (b) use the Studio session; (c) only suggest a name | **(b) with (c) as fallback**. The Git host trait has no branch method [C, `githost/mod.rs`]; the session endpoint exists [C, `routes.rs:1098`] |
| Item numbers | (a) `#12`; (b) `EG-12` | **(b)**. `#12` in a pull request points at GitHub's own number 12 |
| Where the code lives | (a) new crate; (b) module in `egret-dbt` | **(b)**, `egret-dbt/src/plan/`. It must write in the same transaction as `change_store::apply_pr` |

### 2.1 Why the changelog cannot be used

Verified in code:

- `releases.change_requests` comes from the subject of the **head commit only** (`release_api.rs:307`).
- `changelog` is capped at **50 commits** (`git.rs:548`, `LOG_CAP`). A larger release loses changes silently.
- The number is parsed from the subject and the **first** `#N` wins. `Fix #45 (#50)` is read as change 45.
- For an older commit released after a newer one, the range is empty and the last 50 commits are listed.

A stage built on this would say "in production" or "not in production" wrongly. Section 6.2 replaces it for
planning. The release page keeps its changelog as it is.

---

## 3. User stories

| Role | Story |
|---|---|
| Team lead | I write an epic, add issues by typing one title per line, and see progress and what is in production |
| Team lead | I filter for items that are done but not in production |
| Engineer | I open "My work", pick an issue, press Start work and land in Studio on the right branch |
| Engineer | I open a change request and the issue moves to In review; I merge and it is Done |
| Reviewer | On a change request I see the issue it serves and the linked design |
| Release approver | Before I approve a deployment I see which items it brings, and which a rollback takes away |
| Analyst with read access | I read the epic and its stage. I do not see what my role may not see |
| Administrator | I decide who may read and who may write plans with the existing roles |

---

## 4. Data model

One migration, numbered when it is built: this tree ends at `0306`, and Sheets branches already use up to
`0310` [C]. Tables are in schema `dbt`, with prefix `plan_`.

### 4.1 Tables

```sql
ALTER TABLE dbt.projects ADD CONSTRAINT dbt_projects_id_ws UNIQUE (id, workspace_id);

CREATE TABLE dbt.plan_counters (
  workspace_id uuid PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
  last_number  integer NOT NULL
);

CREATE TABLE dbt.plan_items (
  id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  number        integer NOT NULL CHECK (number > 0),          -- shown as EG-<number>
  type          text NOT NULL CHECK (type IN ('epic','issue','task')),
  parent_id     uuid,
  parent_type   text GENERATED ALWAYS AS
                (CASE type WHEN 'issue' THEN 'epic' WHEN 'task' THEN 'issue' END) STORED,
  project_id    uuid,
  title         text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
  description   text NOT NULL DEFAULT '' CHECK (char_length(description) <= 60000),
  text_version  integer NOT NULL DEFAULT 1,                   -- title and description only
  status        text NOT NULL DEFAULT 'backlog' CHECK (status IN
                ('backlog','ready','in_progress','in_review','done','cancelled')),
  priority      smallint NOT NULL DEFAULT 0 CHECK (priority BETWEEN 0 AND 4),  -- 0 none, 1 urgent … 4 low
  due_date      date,
  design_id     uuid REFERENCES dbt.designs(id) ON DELETE SET NULL,
  only_in_egret boolean NOT NULL DEFAULT false,               -- used by A12
  branch        text,                                         -- set by Start work
  created_by    uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  updated_at    timestamptz NOT NULL DEFAULT now(),
  closed_at     timestamptz,
  deleted_at    timestamptz,
  UNIQUE (workspace_id, number),
  UNIQUE (id, workspace_id),
  UNIQUE (id, workspace_id, type),
  FOREIGN KEY (parent_id, workspace_id, parent_type)
    REFERENCES dbt.plan_items (id, workspace_id, type),
  FOREIGN KEY (project_id, workspace_id)
    REFERENCES dbt.projects (id, workspace_id) ON DELETE SET NULL (project_id),
  CHECK (type <> 'epic' OR parent_id IS NULL),
  CHECK (type <> 'task' OR parent_id IS NOT NULL)
);

CREATE TABLE dbt.plan_assignees  (item_id, user_id, PRIMARY KEY (item_id, user_id));
CREATE TABLE dbt.plan_labels     (id, workspace_id, name, color, UNIQUE (id, workspace_id));
                                 -- unique index on (workspace_id, lower(name))
CREATE TABLE dbt.plan_item_labels(item_id, label_id, workspace_id, PRIMARY KEY (item_id, label_id));
                                 -- both sides are composite keys with workspace_id

CREATE TABLE dbt.plan_changes (                               -- item ↔ change request
  item_id, change_request_id, PRIMARY KEY (item_id, change_request_id),
  closes     boolean NOT NULL DEFAULT true,                   -- false: "part of"
  source     text NOT NULL CHECK (source IN ('person','branch','description')),
  removed_at timestamptz,                                     -- a removed link is not re-added by text
  created_by, created_at
);

CREATE TABLE dbt.plan_comments (
  id, item_id,
  kind        text NOT NULL CHECK (kind IN ('comment','event')),
  actor_kind  text NOT NULL DEFAULT 'user',                   -- user | change_request; A12 adds github
  author      uuid REFERENCES users(id) ON DELETE SET NULL,
  author_label text,                                          -- a name when there is no Egret user (A12)
  body_md     text CHECK (char_length(body_md) <= 10000),
  event text, data jsonb, edited_at, deleted_at, created_at
);

CREATE TABLE dbt.plan_notices (
  id, workspace_id, user_id, item_id, comment_id NULL,
  kind       text NOT NULL CHECK (kind IN ('mention','assigned')),
  created_by, created_at, read_at,
  mail_state text NOT NULL DEFAULT 'due' CHECK (mail_state IN ('due','sent','skipped','failed')),
  mail_tries smallint NOT NULL DEFAULT 0
);

CREATE TABLE dbt.release_contents (                           -- what a release contains
  release_id      uuid PRIMARY KEY REFERENCES dbt.releases(id) ON DELETE CASCADE,
  change_requests uuid[] NOT NULL DEFAULT '{}',
  state           text NOT NULL DEFAULT 'due' CHECK (state IN ('due','ready','failed')),
  tries smallint NOT NULL DEFAULT 0, next_at timestamptz, computed_at timestamptz
);

CREATE TABLE dbt.change_request_reverts (
  project_id, change_request_id, reverts_id, source ('person','description'),
  PRIMARY KEY (change_request_id, reverts_id), CHECK (change_request_id <> reverts_id)
);                                                            -- both are composite keys with project_id
```

Column lists without types follow the style of `0290` [C]. Item rows cascade to their children tables.

Indexes: items by `(workspace_id, status, updated_at DESC, id DESC) WHERE deleted_at IS NULL`, by
`(parent_id)`, by `(project_id)`; assignees by `user_id`; changes by `change_request_id`; comments by
`(item_id, created_at, id)`; notices by `(user_id, workspace_id, created_at DESC)` and a partial index on
`mail_state = 'due'`.

The generated `parent_type` lets the database refuse a wrong level: an issue's parent can only be an epic, a
task's only an issue, always in the same workspace. The API returns readable errors first.

### 4.2 Rules

- **Project** is optional. If the workspace has exactly one project, a new item gets it. A child gets its
  parent's project. A task always has its issue's project. An epic may have none, or children in several projects.
- Moving an item with linked changes to another project is refused (`plan_has_changes`).
- **Type change:** epic ↔ issue and task → issue are allowed when the item has no children and the result
  needs no missing parent. The number does not change.
- **At most 100 children** per parent [P], counted under a lock on the parent.
- **Design:** one per item, in the item's project; an epic without a project may link any design in the
  workspace. Linking does not change the design's review.
- **Labels** belong to the workspace, up to 200. An unknown name typed in the picker is created. Colour is
  one of eight names mapped to theme tokens, never a free value. `epic` is reserved because A12 uses it [P].
- **Delete** is soft, so A12 can tell "deleted" from "never seen". An item with children cannot be deleted.
  A deleted item answers 404 and its number is not reused. No restore screen in A10.
- Deleting a user keeps their items and comments, shown as "Deleted user".

---

## 5. Status

`backlog → ready → in_progress → in_review → done`, or `cancelled` [P]. A person with write access may set
any status from any other.

**Automation** acts only when a linked change request itself changes, inside the transaction that records it
(`change_store::apply_pr`, the one place host state is written [C]). It never moves an item backward, never touches `cancelled`
and never fights a person: setting a status by hand triggers nothing.

| Event on a change request | Effect on a linked issue or task |
|---|---|
| Opened as draft | to `in_progress`, if it is before it |
| Opened, or draft marked ready | to `in_review`, if it is before it |
| Merged, link says "closes", base is the default branch, no other open closing change | to `done`, unless it has open tasks |
| Merged with open tasks left | stays; the page says "All changes are merged. 2 tasks are still open" |
| Merged into another branch | stays; the page names the branch |
| Closed without merge, or reverted | stays; shown on the page |
| Linked after it was opened or merged | same as the event it has reached |

- An epic is never moved by automation. When all its children are done the page offers "Mark as done".
- `done` means the work is finished [P]. Whether it is live is the delivery stage.
- Each automatic move writes an event: "Moved to In review by change request #50".

---

## 6. Delivery stage

### 6.1 What people see

One value per item, next to the status, and one line per environment on the detail page:

> **In staging** · staging: 2 of 2 changes · production: 1 of 2 changes, r41 waiting for approval

Values: `not_started`, `in_development`, `in_review`, `merged`, `in_staging`, `in_production`. Flags:
`reverted`, `last_run_failed` (always false until A5; the field exists so the contract does not change).

### 6.2 What a release contains

`release_contents.change_requests` is the set of the project's merged changes whose `merged_sha` is the
release commit or an ancestor of it. It is **cumulative**, not "since the last release".

- Release creation already clones the branch with full history [C, `git.rs::inspect_with`]. It adds
  `git rev-list <sha>`, compares it with the merged changes and stores the set with the release. The walk
  stops at 200,000 commits and is then marked `failed`, never partly right.
- A failure here never fails the release. The row stays `due` and a worker retries with backoff, five
  times, one clone per project for all due rows, and removes the clone afterwards.
- Releases without a row, including those made before A10, are filled the same way when an environment or a
  deployment page needs them. Nothing is filled in the migration.
- Egret may learn of a merge after the release exists (lost webhook). When a merge is first recorded, the project's
  releases made after that change was **opened** become `due` again. This does not depend on the 50-commit changelog.
  Merges within five minutes share one clone. The old set stays in use until the new one is ready.
- While a release has no set yet the stage is `merged` and the page says "Working out what this release contains".

### 6.3 Reverts

A change that reverts another is recorded in `change_request_reverts`: from GitHub's `Reverts owner/repo#N`
line when the repository is the project's own [A, format checked in T3], or set by a person on the change
request page. A person can remove a wrong mark, for example for a partial revert.

A change `c` **counts** in a set of changes `S` when `c` is in `S` and no change that reverts it counts in
`S`. This handles the revert of a revert. A revert must have a higher number than what it reverts, so there is no cycle.

### 6.4 Rules

For one item, take its linked changes, without links that were removed and changes closed without merging.
A change that is itself a revert is treated like any other. Let `L` be those that are open or that count in the set of
all merged changes. An environment's set is the contents of its pinned release, `environments.release_id` [C].

1. `L` is empty: `not_started`, or `in_development` if Start work was used. `reverted` is set if a linked
   merged change no longer counts.
2. Any change in `L` is an open draft: `in_development`.
3. Any other change in `L` is open: `in_review`.
4. All are merged and all count in the production environment: `in_production`.
5. All count in **one same** staging environment: `in_staging`.
6. Otherwise `merged`.

The least advanced change decides, so the stage never promises more than is true. The environment lines show
the rest.

| Case | Result |
|---|---|
| Rollback | The environment pins an older release, so the stage moves back by itself |
| Deployment waiting, running or failed | The pin has not moved, so the stage has not either; the environment line shows the state |
| Reverted, not yet deployed | Flag `reverted`; the line still says production has the change |
| Follow-up change after production | Back to `in_review`, and "production: 1 of 2" |
| Several staging environments | One is enough for `in_staging`; each has its line |
| No staging environment | `merged`, then `in_production` |
| No environment | Stops at `merged` |
| One change serves several items | Each item is calculated on its own |
| Change merged into another branch | `merged` until its commit reaches the default branch. If that branch is squashed the commit is lost and a person links the outer change |
| Project without a Git host | No stage is shown. Status is enough |

**Issue:** its own changes and those of its tasks that are not cancelled. A task without changes does not
lower the stage; its status shows it is open. **Epic:** no single stage. A bar shows the number of issues in
each stage, and progress is done issues divided by issues that are not cancelled.

**Deployment page:** for `from_release_id` and `release_id` of the deployment [C], "Brings" is what counts in
the new set and not in the old, "Takes back" the opposite. A first deployment brings everything.

### 6.5 Calculation

In one function, `plan/stage.rs`, pure, with no database access. A loader reads, for a set of items, the
links, the reverts and the contents of the pinned releases with a fixed number of queries. Pages, board and
filters use the same loader. Nothing is stored on the item.

---

## 7. Starting work and linking changes

**Start work** (issue or task with a project):

1. The server assigns the person if nobody is assigned, moves the item to `in_progress` if it is before it,
   and stores the branch name `eg-12-short-title`: lower-case ASCII, at most 60 characters. A title with no ASCII
   letters gives `eg-12`. If another change request already uses that head branch, `-2` is added.
2. A person with `dbt:develop` goes to Studio, which creates the branch from the default branch with the existing
   endpoint, once the session is ready. Uncommitted work is never moved silently: Studio asks first and
   offers Cancel. If the branch exists it is checked out.
3. The item always shows "Copy git command" (`git switch -c eg-12-short-title`) for local work.

Pressing it again returns the same branch. Which start point the session accepts for "default branch on the
remote" is not verified [A, T7].

**Linking.** Only issues and tasks are linked, never epics. Four ways, all into `plan_changes`:

- The create dialog in Egret has an "Items" field, filled from the branch name. Egret adds a line to the
  pull request description: `Closes EG-12` or `Part of EG-13`.
- A change request seen for the first time with a head branch `eg-<n>` or `eg-<n>-…` is linked to that item.
- `Closes EG-12`, `Fixes EG-12`, `Resolves EG-12` or `Part of EG-12` in the description, whenever it changes.
- A person adds or removes a link on either page. A removed link is not created again from text.

Links from text and branch names only find items of the workspace the project belongs to, and only those with the same project or
none; an item without a project then gets the change's project. Anything else is ignored without a message, so text cannot
test whether an item exists.
Text in code blocks is ignored. At most 20 items per change request.

**Before A12, Egret never writes `Closes #N`.** An Egret number is not a GitHub number, and GitHub would
close an unrelated issue. `Closes #N` typed by a person keeps its GitHub meaning and Egret ignores it. When A12 creates
the GitHub issue, it adds the real `Closes #N` for changes to the default branch.

---

## 8. Permissions

| Permission | Default roles | Allows |
|---|---|---|
| `dbt:plan:read` | Every role with `dbt:read` | See items, comments, labels |
| `dbt:plan:write` | Every role with `dbt:develop` | Create, edit, comment, link, start work |

- Seeded like the design permissions in `0290` [C]. Both also need `dbt:read`, as designs do. Both are added
  to the list the UI receives (`egret-workspace/src/routes.rs`).
- Editors and workspace admins have these today; **viewers do not have `dbt:read`** [C, `0249`]. See Q2.
- A comment is edited by its author. It is deleted by its author or someone with `dbt:manage`. An item is
  deleted by its creator or someone with `dbt:manage`.
- Marking a revert needs `dbt:plan:write` and `dbt:cr:read`. Adding links in the create dialog needs what
  creating a change request needs, plus `dbt:plan:write`.
- The feature `dbt` covers the routes by prefix [C, `features.rs`]. It is off by default [C]; that switch
  is the only setup step and A10 does not change it.

**Links do not widen access.** The stage value and counts are visible to every plan reader. The rest depends
on the reader's own permissions:

| Detail | Needs | Otherwise |
|---|---|---|
| Change request title, number, state | `dbt:cr:read` | "2 linked changes" |
| Environment names and lines | `dbt:environment:read` | Only the stage |
| Release number, deployment link | `dbt:release:read` (editors lack it by default [C]) | Environment line without them |
| Design title and state | `dbt:design:read` | "A design is linked" |

The server leaves the data out; the UI does not hide it.

**Automation carries no authority.** An item, a label, a status or a link never approves a design, a change
or a deployment, and no gate reads them.

---

## 9. API contract

Base `B = /api/ws/{workspace}/dbt/plan`. `{n}` is the item number. Tag `dbt`, types prefixed `DbtPlan`.
This section is frozen in T1 through `openapi.json` before backend and frontend work in parallel.

### 9.1 Endpoints

| # | Method and path | Request | Response |
|---|---|---|---|
| 1 | `GET B/items` | filters in 9.3 | 200 `ItemPage` |
| 2 | `POST B/items` | `CreateItem` | 201 `ItemDetail` |
| 3 | `GET B/items/{n}` | | 200 `ItemDetail` |
| 4 | `PATCH B/items/{n}` | `UpdateItem` | 200 `ItemDetail` |
| 5 | `DELETE B/items/{n}` | | 204 |
| 6 | `GET B/board` | filters without `status`, `sort`, `cursor` | 200 `Board` |
| 7 | `POST B/items/{n}/start` | `{}` | 200 `StartWork` |
| 8 | `GET B/items/{n}/activity` | `kind=all\|comment`, `cursor`, `limit` | 200 `ActivityPage`, oldest first |
| 9 | `POST B/items/{n}/comments` | `{body_md}` | 201 `Activity` |
| 10 | `PATCH B/comments/{id}` | `{body_md}` | 200 `Activity` |
| 11 | `DELETE B/comments/{id}` | | 204 |
| 12 | `PUT B/items/{n}/changes/{cr}` | `{closes}` | 200 `ItemDetail` |
| 13 | `DELETE B/items/{n}/changes/{cr}` | | 204 |
| 14 | `GET B/labels` | | 200 `{items: Label[]}` |
| 15 | `POST B/labels` | `{name, color?}` | 201 `Label` |
| 16 | `PATCH B/labels/{id}` | `{name?, color?}` | 200 `Label` |
| 17 | `DELETE B/labels/{id}` | | 204; removed from items |
| 18 | `GET B/people` | `q`, up to 100 characters | 200 `{people: Person[]}`, at most 10 |
| 19 | `GET B/my-work` | | 200 `MyWork` |
| 20 | `GET B/notices` | `unread`, `cursor`, `limit` | 200 `NoticePage` |
| 21 | `POST B/notices/read` | `{ids: uuid[]}`, empty means all | 204 |
| 22 | `GET /api/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}/plan` | | 200 `ChangePlan` |
| 23 | `PUT` same path `/reverts` | `{numbers: int[]}`, at most 20 | 200 `ChangePlan` |
| 24 | `GET /api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/plan` | | 200 `DeploymentPlan` |

`{cr}` in 12 and 13 is a change request number in the item's project. Endpoints 1 to 21 need
`dbt:plan:read`; 2, 4, 5, 7, 9 to 13, 15 to 17 and 23 also `dbt:plan:write`. 12, 13, 22 and 23 also need `dbt:cr:read`; 24 also
`dbt:release:read`.

**Changed:** `DbtCreateChangeRequestRequest` gets an optional `plan_items: [{number, closes}]`, at most 20.
They are checked before the pull request is created. `DbtInboxKind` gets `plan_mention`.

### 9.2 Shapes

A field with `?` may be absent in a request. In responses every field is present; `| null` is written out.

```ts
Person      { id: uuid, display_name: string, hint: string | null }   // hint only when two names are equal
Label       { id: uuid, name: string, color: "gray"|"red"|"orange"|"yellow"|"green"|"teal"|"blue"|"purple" }
ItemRef     { number: int, type: Type, title: string, status: Status }
Stage       { value: StageValue, reverted: bool, last_run_failed: bool, pending: bool }  // pending: 6.2

Item        { number, key: "EG-12", type, title, status, priority: 0..4, due_date: date | null,
              project: { id, name } | null, parent: ItemRef | null, assignees: Person[], labels: Label[],
              stage: Stage | null,               // null for an epic, or a project without a Git host
              children: { total, done, cancelled } | null,       // null for a task
              epic_stages: { [StageValue]: int } | null,         // epics only
              changes_count: int, comments_count: int, created_at, updated_at }

ItemDetail  Item & { description: string, text_version: int, created_by: Person | null, closed_at | null,
              only_in_egret: bool, branch: string | null,
              design: { name, title, state, project_id } | null, design_hidden: bool,
              children_items: Item[],            // at most 100
              changes: LinkedChange[] | null,    // null: no permission, use changes_count
              environments: EnvLine[] | null,    // null: no permission
              all_changes_merged: bool, mentions: Person[],
              viewer: { can_edit, can_delete, can_comment, can_start: bool,
                        why_not_edit, why_not_delete, why_not_start: string | null } }

LinkedChange { number, title, status: "open"|"merged"|"closed", draft: bool, closes: bool, base_branch,
               on_default_branch: bool, reverted_by: int | null, source, via: ItemRef | null, href }
EnvLine      { environment_id, name, kind: "staging"|"production", present: int, total: int,
               release_number: int | null, open_deployment: { id, status } | null, pending: bool }

CreateItem  { title, type?: "issue", description?, status?: "backlog", parent?: int, project_id?: uuid | null,
              assignees?: uuid[], labels?: uuid[], priority?, due_date?, design?: { project_id, name } }
UpdateItem  every CreateItem field optional, null clears; plus only_in_egret?,
            text_version?: int                   // required with title or description
            // assignees and labels replace the whole set

ItemPage    { items: Item[], next_cursor: string | null, counts: { [Status]: int } }
Board       { columns: [{ status, total: int, items: Item[] }] }          // 50 newest per column
StartWork   { item: ItemDetail, branch: string, base_branch: string, git_command: string,
              studio_href: string | null }       // null without dbt:develop
Activity    { id, kind, actor: Person | null, actor_label: string | null, body_md: string | null,
              event: string | null, data: object | null, mentions: Person[], created_at, edited_at | null,
              deleted: bool, can_edit: bool, can_delete: bool }
MyWork      { assigned: Item[], mentions: Notice[], reviews: ItemRef[], unread: int }  // 50, 20, 20
Notice      { id, kind: "mention"|"assigned", item: ItemRef, comment_id | null, by: Person | null,
              created_at, read: bool }
ChangePlan  { items: [{ item: ItemRef, closes, source }], reverts: int[], reverted_by: int[], can_edit: bool }
DeploymentPlan { brings: ItemRef[], takes_back: ItemRef[], changes_without_item: int,
              pending: bool, truncated: bool }   // at most 200 items each
```

`design_hidden` is true when a design is linked that the reader may not see. `reviews` are items whose
linked open change waits for the reader's review.

### 9.3 Filters

`q` (part of the title, or a key such as `EG-12`), `type`, `status`, `stage`, `project` (id or `none`),
`parent` (number or `none`), `assignee` (id, `me` or `none`), `label` (repeat for "all of these"),
`priority`, `due_before`, `closes_without_production=true`, `sort`, `cursor`, `limit` (1 to 100, default 50).
Comma lists mean "any of".

- `closes_without_production`: status `done` and stage not `in_production`.
- The browser sends `due_before` from the person's own date, so "overdue" is right in every time zone.
- `sort`: `updated` (default), `priority`, `due`, `number`. `counts` ignores `status` and honours the rest.
- An unknown filter name or value is 400, never ignored.

### 9.4 Errors

Body as today: `{error, code, details}` [A, exact field names follow `ErrorBody` in T1].

| Status | Code | When |
|---|---|---|
| 400 | `invalid_input`, `invalid_cursor` | Malformed body, filter or cursor |
| 401 / 403 | existing | Not signed in / missing permission or feature off |
| 403 | `plan_not_author` | Editing another person's comment, deleting without the right |
| 404 | existing | Unknown, deleted, or in another workspace. The same answer for all |
| 409 | `plan_stale` | `text_version` is old. `details.current` has the current title, description and version |
| 409 | `plan_has_children`, `plan_has_changes` | Delete, type change or project change refused |
| 409 | `plan_children_limit`, `plan_label_exists`, `plan_limit_reached` | Limits of section 13 |
| 422 | `plan_invalid_parent` | Wrong level, or unknown parent |
| 422 | `plan_person_not_allowed` | Assignee or mention who is unknown or cannot read plans. One answer for both |
| 422 | `plan_design_not_found`, `plan_label_not_found` | |
| 422 | `plan_no_project` | Start or link on an item without a project |
| 422 | `plan_text_too_long`, `plan_too_many` | `details.field` and `details.max` |
| 429 | existing | More than 30 comments or 60 item writes a minute per person |

Title and description are protected by `text_version`; other fields are last write wins. So moving a card
never makes a colleague lose the text they are writing.

**Audit actions:** `dbt_plan_item:create|update|delete|start|link|unlink`, `dbt_plan_comment:create|update|delete`,
`dbt_plan_label:create|update|delete`, `dbt_change_request:set_reverts`. Audit rows hold numbers and field names,
not titles or text.

---

## 10. Screens

The Pipelines area is at `/pipelines/:workspace/…` [C]. The sidebar gets a heading **Plan** between Pipelines and
Build, with "Plan" and "Designs", which moves from Build [P]. Static routes win over `:projectId/:name` [C].

| Route | Page |
|---|---|
| `plan` | Tabs **My work**, **Board**, **Issues**, **Epics** (`?view=`). First visit opens Board, later the last tab used |
| `plan/:key` | Item detail for every type, for example `plan/EG-12` |

**Common.** One toolbar: search, filters, and **New issue**. Filters live in the URL, so a view is shared by its
link. A quick-add row at the end of a list, a column or an epic takes a title; Enter adds it and keeps the
focus for the next. The New dialog has title, description, and type; the rest is set on the detail page.

- **Board:** five columns; Cancelled is a filter. Columns are ordered by priority, then due date, then last update. Cards
  show key, title, epic, assignees, priority, due date, stage. Tasks are hidden unless the filter asks for them.
  Done shows the last 14 days, with a link to all. A full column links to the filtered list.
- **Issues:** table with key, title, status, stage, assignees, priority, due date, updated. Status, assignee and
  priority are edited in place.
- **Epics:** title, progress, stage bar, due date, owner.
- **My work:** assigned to me by status, waiting for my review, mentions. Items from others are never mixed in.
- **Detail:** back link, key, title, status. Main column: description with Write and Preview, children with
  quick add, linked changes, activity. Side column: stage with environment lines, assignees, priority, due date, labels, epic,
  project, design, branch. Start work is the main button on an issue or task that has no open change.
- **Change request page:** an "Items" card with closes or part of, add, remove, and "Reverts".
- **Deployment page:** "Brings" and "Takes back". `changes_without_item` is one neutral line, not a warning.
- **Design page:** items linked to it. **Pipelines Home:** the first five of my assigned items.

### 10.1 States

| State | Behaviour |
|---|---|
| Empty workspace | "Plan your first piece of work", one title field, no tour |
| No project | Plan works. The change card says "Connect a project to link changes" with a link for those who may |
| Nothing matches | Says so and offers "Clear filters" |
| Loading | Skeleton in the shape of the page; the toolbar works |
| Error | Server's message and Retry. Typed text stays. A failed board move returns the card and says why |
| Partial error | A failed activity or stage card shows its own error; the rest of the page works |
| No permission | `Forbidden` inside the page frame, naming the permission. Read only: controls disabled with the reason |
| Text conflict | Both texts side by side, "Keep mine", "Use theirs" or edit. Nothing is overwritten silently |
| Deleted or unknown item | Not found, with a link to the plan |
| Unsaved text | Warning on leaving [C, existing hook] |

**Light and dark:** theme tokens only; label colours are pairs tested in both. **Mobile (from 360 px):** the board
shows one column at a time with a column selector, moves use the Move menu, tables become cards, the side
column goes under the title. Targets are at least 44 px.

---

## 11. Keyboard and accessibility

| Key | Action |
|---|---|
| `c` | New issue |
| `/` | Search |
| `j` / `k`, arrows | Next and previous row or card |
| Enter | Open |
| `s`, `a`, `p` | Status, assignee or priority of the focused item |
| Ctrl/Cmd+Enter | Send comment or save description |
| `?` | List of shortcuts |

Single keys do nothing while a field, menu or dialog has the focus, and can be switched off in the shortcut
list (WCAG 2.1.4). No browser shortcut is taken.

- Every drag has the same action in the card's **Move to** menu. Drag also works from the keyboard with dnd-kit [C,
  dependency exists]. Moves are announced in a live region.
- Status, stage and priority always have text or an icon with a name, never only colour.
- The board is a set of labelled lists. Focus stays on a moved card and returns to its button after a dialog closes.
- Reduced motion is respected. Bundled axe checks run on every page in light and dark.

---

## 12. Comments, mentions and notifications

**Reuse from Sheets S5** (after it is merged): the `@[<user id>]` form, the picker, the mail sender with its
throttle, and the resolver of active members, including people who are members through a group [S5]. T6
moves them to shared modules, without changing Sheets behaviour. Tables stay separate, because Sheets threads are tied to
cells and their access rule is per workbook. If S5 lands differently, T6 follows S5 rather than building a second kind.

- Mentions work in comments and descriptions. The name is filled in when shown. Only people who can read
  plans are offered or accepted. At most 20 per text.
- **Notified:** a person who is mentioned or assigned. Nobody is notified of their own action, and
  editing notifies only people who were added. Other events appear only in the activity.
- **In Egret:** My work with an unread count, and mentions in the existing Home inbox. Opening the item marks
  its notices read.
- **Mail:** 60 seconds after the action, not if already read, and only after checking access again. At most one per person
  and item in 10 minutes. It has the sender, the item key, the workspace and a link: **no title and no text**.
  Without a mail server the list still works.
- Notices are kept 90 days after reading, 180 days after they were made.

---

## 13. Limits and performance

| Thing | Limit |
|---|---|
| Items per workspace that are not deleted | 20,000 |
| Children per parent | 100 |
| Assignees / labels per item | 10 / 20 |
| Changes per item / items per change | 50 / 20 |
| Comment / description | 10,000 / 60,000 characters |
| Comments per item | 2,000 |

Targets on the test data (10,000 items, 5,000 changes, 500 releases, 5 environments per project), server time at
the 95th percentile: list and board 300 ms, detail 200 ms, the added part of a deployment page 200 ms. These are
**goals, not measurements** [A]; T9 measures them.

- A page uses a fixed number of queries whatever the number of items. A test counts them.
- Filtering by stage calculates the stage for all items with links in the filter, then pages by id. `not_started`
  is the rest. If this misses the target, T9 adds a cached column with the calculation kept as the source of truth.
- `release_contents` holds up to 16 bytes per change and release: 5,000 changes and 500 releases are about 40 MB
  before compression.
- The board refreshes every 30 seconds while visible, and when the window gets the focus. No live connection in A10.

---

## 14. Security

- **Untrusted Markdown.** Descriptions and comments use `react-markdown` without raw HTML and the existing
  URL filter [C, `markdownSafe.ts`]. Links open with `noopener noreferrer nofollow`. **Images are shown as links**, so opening
  an item makes no request to another site. The server stores the text as written; nothing depends on input being cleaned.
- **Plain text elsewhere.** Titles, labels and branch names are text in every place. Control and bidirectional
  override characters are refused in titles and labels. Mail subjects contain no user text except the workspace
  and sender name, with line breaks removed.
- **Workspaces.** Every query has `workspace_id`; composite keys stop links across workspaces for items, labels and projects.
  Designs and changes have no workspace column, so the write path checks them through their project. A test calls every endpoint
  with ids from another workspace and compares the 404 with the one for an unknown id.
- **Branch names and commands.** The branch is generated from `[a-z0-9-]`, so nothing in a title reaches a shell
  or the copied command.
- **Text from the Git host** can link an item and move its status forward. It can do nothing else. Anyone who can open a pull
  request in the project's repository can do that; it is visible in the activity and can be undone. Pull requests from forks are never read [C, `webhook.rs`].
- **Release contents:** no new network path. It reuses the clone with its host check and credential. `merged_sha` comes from the database
  and is only compared, not passed to a command.
- Changes to permissions, links and mentions get a security review before merge.

---

## 15. Prepared for A12, and left out

### 15.1 What A12 needs from this model

| A12 need | In A10 |
|---|---|
| A stable identity | `plan_items.id`; the key EG-12 stays after sync |
| Closed reasons | `done` and `cancelled` map to completed and not planned |
| Parent and sub-issues | Levels and the limit of 100 match |
| Text that fits GitHub | Limits below GitHub's, to be confirmed in A12 [A] |
| Authors who are not Egret users | `author` may be empty, `author_label`, `actor_kind` without a CHECK |
| Private items | `only_in_egret`, stored now and shown in the UI only with A12 |
| Deleted items | Soft delete |
| One place to add the outbox | Every write goes through `plan::store::write_item(tx, actor, change)` |

A12 only **adds** tables: the external link per item (repository, number, node id, last agreed values, state),
the same for comments, unmapped assignees by login, the outbox and received deliveries. No A10 table is rebuilt. They are not created
now, because nothing would use or test them.

Two rules for A12: an item without a project is not synced, and a sub-issue removed from its parent in GitHub becomes an issue in
Egret, since a task needs a parent.

### 15.2 Left out

Sprints, estimates, time tracking, burndown, custom fields, statuses or workflows, saved views beyond links, manual
card order, bulk edit, dependencies between items, several designs per item, attachments and images, reactions, watching items,
notifications by Slack or push, a product-wide inbox, import from other tools, search in descriptions and comments,
restoring deleted items, public API clients, items across workspaces.

GitHub sync is A12. Issues from failed runs come after A5; they need only a new event and a unique key, not a change here.

---

## 16. Tasks

Each task is one pull request that can ship alone. Until T4 is merged the menu entry is hidden by the same
"is the API there" check that Designs uses [C, `useDesignsAvailable`]. Security, permission and migration tasks go to the stronger
bots; QA reviews each.

| Task | Content | Needs | Tests that prove it |
|---|---|---|---|
| **T1** Contract and tables | Migration, permissions, types, routes answering 501, `openapi.json`, generated client | Sheets finished | Migration on empty and filled databases; level and workspace keys refuse bad rows; roles seeded; contract test |
| **T2** Items | Store and API for items, labels, people, activity, board, my work without stage | T1 | Every error in 9.4; two writers on one text; numbers unique under load; workspace isolation; query count |
| **T3** Links and status | `plan_changes`, hook in `apply_pr`, text and branch parser, reverts, create dialog field | T2 | Every row of section 5; replayed events change nothing; removed link stays removed; `#12` is never read as EG-12 |
| **T4** Plan screens | Board, Issues, Epics, detail, quick add, navigation | T1, then T2 | States in 10.1; keyboard only path; axe light and dark; 360 px; browser test create to done |
| **T5** Release contents and stage | `release_contents`, worker, stage function, environment lines, stage filter | T3 | Every row of 6.4 as a table test; real repositories with squash, merge commit, 60 commits in one release, older commit released later, revert of a revert; rollback; late webhook |
| **T6** Comments and mentions | Comments, shared mention parts, notices, mail, Home inbox | T2, Sheets S5 | Sheets tests unchanged; no mail after losing access; mail contains no title |
| **T7** Start work | Endpoint, Studio hand-over, copy command | T3, T4 | Existing branch; uncommitted work; session not ready; no `dbt:develop`; title without ASCII |
| **T8** Linked pages | Change request, deployment, design and Home cards | T4, T5 | Brings and Takes back for promote and rollback; details left out without permission |
| **T9** Finish | Test data and measurements, full journey, docs in `egret-data/docs`, screenshots | All | Exit bar as one browser test: epic, issue, branch, change, release, staging, production, rollback |

T4 can start with T2 after T1. T5, T6 and T7 can run in parallel. T1 to T4 already give a small team a usable planner.

**Prerequisite:** the programme places A10 after A1 [P]. Nothing above uses a table or screen from A1, so if A1 is late
the only cost is moving menu entries once more.

---

## 17. Cleanup plan

| What | Who | When |
|---|---|---|
| This worktree `wt/spec-airflow-a10` and branch `docs/spec-airflow-a10` | Lead | When the document is merged |
| One worktree `wt/a10-t<N>` and branch `feat/a10-t<N>` per task | Lead: `git worktree remove`, `git worktree prune`, delete the branch | Right after the task's merge |
| Test databases, containers, volumes, test repositories, screenshots outside git | The bot that made them | End of the task, stated in its report |
| `node_modules` | Shared stable copy; never a link into a worktree that will be removed | Checked by the Lead when assigning |
| Rust build output: shared `/home/viethq/.cache/egret-target` only | Lead removes separate `target` folders and hashes older than 2 days | After T5 and T9 |
| Old images and stopped runners | Lead | After T9 |
| Temporary clones of the release contents worker | The code itself, also on failure; tested in T5 | Each run |

Before each assignment: `df -h /`. Below 200 GB free, clean first.

---

## 18. Differences from the programme spec

1. **"Start work fills the change request with `Closes #N`"** (9.1). Before A12 it writes `Closes EG-N`, because no
   GitHub number exists. A12 adds the real one.
2. **"A deployment lists the issues from the change requests between two releases"** (9.1). The data stored today cannot
   answer this reliably (2.1), so A10 adds `release_contents`. This is extra work the programme did not list.
3. **"Linking a change request moves an item forward to `in_progress` or `in_review`"** (9.1). Merging also moves it to
   `done`, following the approved default "done at merge".
4. **"Project"** is a field in 9.1. Here it may be empty, so a team can plan before connecting a repository. Such items will not sync.
5. **"Last run failed"** (9.1) stays off until A5.
6. **An epic has no single stage.** It shows the number of issues in each stage.

## 19. Product decisions

The owner agreed to Q1, Q2 and Q4 on 2026-12-25. Q3, Q5 and Q6 were not put to the owner one by one: they
keep their defaults and can still change before the task that builds them.

| # | Question | Decision |
|---|---|---|
| Q1 (agreed) | Is `EG-12` the right key? It appears in branches and pull requests, so changing it later is costly | Yes, the same prefix in every workspace, so nothing to set up |
| Q2 (agreed) | Should workspace viewers read plans? Today they cannot open the Pipelines area at all | No change now. An administrator can give a role `dbt:read` and `dbt:plan:read` |
| Q3 (default) | May every editor change every item, not only their own? | Yes. History shows who changed what |
| Q4 (agreed) | Should an issue with open tasks stay open when its change is merged? | Yes, with a clear message |
| Q5 (default) | When a finished item's change is reverted, should it reopen? | No. It is marked "Reverted" and a person decides |
| Q6 (default) | Mail without the item's title? | Yes, only the key and a link, as in the Sheets draft |

## 20. What was checked

**Read in code:** the places marked [C], including release creation and its log cap, deployment pinning, the change request writer,
designs, permissions, feature gates, Studio branch endpoint, Pipelines routes and sidebar, and the Markdown filter.

**Not checked:** nothing was built, run or measured, and the SQL was not executed. Open points: the start point accepted by the
session's branch endpoint (T7), GitHub's text for reverts (T3), the performance targets (T9), GitHub's length limits (A12), and
the final form of the Sheets S5 mention code (T6).
