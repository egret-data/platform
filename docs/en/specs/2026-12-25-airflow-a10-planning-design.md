# Slice A10: issues, projects and milestones for dbt and Airflow work

- Status: **model and screens approved by the owner on 2026-12-29 at 22:21.** This text was rewritten to that model the same day; section 19 lists what is still open
- Date: 2026-12-25, revised 2026-12-29
- Parent: [Airflow and Cosmos programme](2026-12-25-airflow-cosmos-programme-design.md), sections 2, 7, 9 and 13. Where they differ, this document wins (section 18)
- Code read at: `4f8757ce6` (`origin/main`, 2026-12-29)
- Approved mock: `mocks/egret-plan-v8` in the Lead's bot folder. Every earlier mock is void
- [Planning module](2026-12-29-planning-module-design.md) stays withdrawn: planning is for dbt and Airflow work, inside the Pipelines area
- Not started: code begins after co-editing in Egret Sheets is finished and slice A1 is merged

**Evidence marks.** [C] read in Egret code. [D] read in GitHub's documentation on 2026-12-29. [M] seen in the approved mock.
[P] approved in the programme spec. [A] assumption, to be checked at the task named. Everything unmarked is a decision made here.

**What changed on 2026-12-29**

| Topic | Before | Now |
|---|---|---|
| Levels | Epic, issue, task | Issues and sub-issues, nested. Type is a field: Bug, Feature, Task or none |
| Status | Six values, moved by the change request | Todo, In progress, In review, Done. Moved by people; only closing sets Done |
| End of an item | `done` or `cancelled` | Closed with a reason: completed, not planned, duplicate |
| Merge with open children | The item stayed open (Q4) | Every linked issue is closed as completed |
| Priority, due date | Fields | A label; a milestone with a due date |
| Link to a change | Four ways, "closes" or "part of" | Three ways, always closing |
| dbt project of an item | A field, with rules | None. An issue belongs to the workspace |
| Design of an item | A field | None. The pull request links the design, as today |
| Delivery stage | Of the item | Of each pull request |
| Menu | Plan with four tabs | Issues, Pull requests, Projects, Milestones |
| Word | Change request | Pull request |

---

## 1. Goal and scope

A team plans its dbt and Airflow work in Egret and sees, without leaving it, which pull request delivers each issue and where
that pull request is running. Exit bar: an issue with sub-issues can be followed from plan to production in Egret.

**Ease of use comes first.** The model is GitHub's, because people know it. The test is a team of two with no configuration:

- Issues works as soon as the Pipelines area is on. No board, workflow or label to set up.
- Creating an issue needs only a title.
- Sub-issues, types, labels, milestones and the board are optional. A flat list is a complete way to work.
- Planning works without a connected repository. Linking pull requests needs one.

**In scope:** the four menu entries, the issue page, comments, mentions, links to pull requests from both sides, creating a branch,
the missing parts of the pull request page, the delivery stage of a pull request.

**Out of scope:** section 15.

## 2. Options considered

| Question | Options | Choice and reason |
|---|---|---|
| How the tree is kept free of cycles | (a) lock the issues involved; (b) one lock per workspace for changes of the tree; (c) a database trigger | **(b)**. (a) needs the whole path and subtree, which can change before the lock. (c) sees only its own snapshot, so two moves at once still pass. The tree changes rarely and briefly |
| Open and closed, and the status | (a) two free fields; (b) one rule: closed means Done | **(b)**, as in the mock. Two free fields give a closed issue in Todo |
| Where links from text live | (a) copied once, with a tombstone when removed; (b) recalculated from the description each time it changes | **(b)**, GitHub's rule [D]: a link made by a keyword is removed by editing the description. No tombstones |
| How "Create a branch" works | (a) the Studio session; (b) the Git host; (c) only suggest a name | **(b)**. The mock has one button and no Studio. (a) needs a running pod. The token already has to write contents [C, `changes.rs`]. The trait gets a method |
| Search | (a) one parameter per filter; (b) one text parsed by the server | **(b)**. The URL, the box and the API hold the same text, and there is one parser |
| Which releases contain a change | (a) read `releases.changelog`; (b) store the contents of each release | **(b)**, see 6.1 |
| Where the code lives | (a) new crate; (b) module in `egret-dbt` | **(b)**, `egret-dbt/src/planning/`. It writes in the transaction of `change_store::apply_pr`. `plan.rs` there is the impact plan [C], so the module is not named `plan` |

---

## 3. User stories

| Role | Story |
|---|---|
| Team lead | I write an issue, split it into sub-issues, and see "2 of 5" on it |
| Team lead | I open a milestone and see what is still open before the due date |
| Engineer | I press "Assigned to me", open an issue, create a branch and later a pull request that closes it |
| Engineer | I merge, and the issues of that pull request are closed. Nobody updates two places |
| Reviewer | On a pull request I see the issue it closes, read the files and submit my review without leaving Egret |
| Anyone | On a closed issue I see that its pull request is live in production |
| Administrator | I decide with the existing roles who may read and who may write plans |

---

## 4. Data model

Tables are in schema `dbt`, prefix `plan_`. The migration takes the next free number when it is built; the highest number on any
branch on 2026-12-29 is `0321` [C].

### 4.1 Names

| Meaning | Screen | API and types | Schema |
|---|---|---|---|
| GitHub's planning board | **Projects** (menu), then the board's own name | `board`, `DbtPlanningBoard` | `plan_workspaces.board_name` |
| A dbt project, one repository | Always **dbt project** in these screens, never "project" alone | `project_id`, `DbtProjectDto`, as today | `dbt.projects` |
| A pull request in Egret | **Pull request** | `change_request`, as today | `dbt.change_requests` |

The word `project` in code, API and schema keeps its one meaning, a dbt project. The board is never called `project` there.
The URL `/pipelines/:ws/projects` already is the list of dbt projects behind Develop [C, `PipelinesRoutes.tsx`], so the board is at `/board`.

### 4.2 Tables

```sql
ALTER TABLE dbt.projects ADD CONSTRAINT dbt_projects_id_ws UNIQUE (id, workspace_id);

CREATE TABLE dbt.plan_workspaces (             -- one row per workspace: number, board, and the lock of the tree
  workspace_id uuid PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
  last_number  integer NOT NULL DEFAULT 0,
  board_name   text CHECK (char_length(board_name) BETWEEN 1 AND 80)     -- NULL: the workspace's name
);

CREATE TABLE dbt.plan_milestones (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  title        text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 100),
  description  text NOT NULL DEFAULT '' CHECK (char_length(description) <= 5000),
  due_date     date,
  closed_at    timestamptz,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  UNIQUE (id, workspace_id)
);
CREATE UNIQUE INDEX dbt_plan_milestones_title ON dbt.plan_milestones (workspace_id, lower(title));

CREATE TABLE dbt.plan_issues (
  id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id  uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  number        integer NOT NULL CHECK (number > 0),                       -- shown as EG-<number>
  parent_id     uuid,
  type          text CHECK (type IN ('bug','feature','task')),             -- NULL: no type
  title         text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200),
  description   text NOT NULL DEFAULT '' CHECK (char_length(description) <= 60000),
  text_version  integer NOT NULL DEFAULT 1,                                -- title and description only
  status        text NOT NULL DEFAULT 'todo' CHECK (status IN ('todo','in_progress','in_review','done')),
  close_reason  text CHECK (close_reason IN ('completed','not_planned','duplicate')),
  closed_at     timestamptz,
  closed_by     uuid REFERENCES users(id) ON DELETE SET NULL,
  milestone_id  uuid,
  created_by    uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  updated_at    timestamptz NOT NULL DEFAULT now(),
  deleted_at    timestamptz,
  UNIQUE (workspace_id, number),
  UNIQUE (id, workspace_id),
  FOREIGN KEY (parent_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id),
  FOREIGN KEY (milestone_id, workspace_id)
    REFERENCES dbt.plan_milestones (id, workspace_id) ON DELETE SET NULL (milestone_id),
  CHECK (parent_id <> id),
  CHECK ((status = 'done') = (close_reason IS NOT NULL)),
  CHECK ((status = 'done') = (closed_at IS NOT NULL)),
  CHECK (deleted_at IS NULL OR parent_id IS NULL)
);

CREATE TABLE dbt.plan_assignees (
  issue_id uuid NOT NULL, workspace_id uuid NOT NULL,
  user_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  PRIMARY KEY (issue_id, user_id),
  FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE
);

CREATE TABLE dbt.plan_labels (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  name         text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 50),
  color        text NOT NULL DEFAULT 'gray'
               CHECK (color IN ('gray','red','orange','yellow','green','teal','blue','purple')),
  UNIQUE (id, workspace_id)
);
CREATE UNIQUE INDEX dbt_plan_labels_name ON dbt.plan_labels (workspace_id, lower(name));

CREATE TABLE dbt.plan_issue_labels (
  issue_id uuid NOT NULL, label_id uuid NOT NULL, workspace_id uuid NOT NULL,
  PRIMARY KEY (issue_id, label_id),
  FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (label_id, workspace_id) REFERENCES dbt.plan_labels (id, workspace_id) ON DELETE CASCADE
);

CREATE TABLE dbt.plan_links (                                              -- this pull request closes this issue
  issue_id uuid NOT NULL, change_request_id uuid NOT NULL,
  project_id uuid NOT NULL, workspace_id uuid NOT NULL,
  source     text NOT NULL CHECK (source IN ('description','person','branch')),
  created_by uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (issue_id, change_request_id, source),
  FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (project_id, workspace_id) REFERENCES dbt.projects (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (change_request_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);

CREATE TABLE dbt.plan_branches (                                           -- a branch made for an issue
  project_id uuid NOT NULL, workspace_id uuid NOT NULL,
  name       text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 255),
  issue_id   uuid NOT NULL,
  created_by uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, name),
  FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE,
  FOREIGN KEY (project_id, workspace_id) REFERENCES dbt.projects (id, workspace_id) ON DELETE CASCADE
);

CREATE TABLE dbt.plan_timeline (                                           -- comments and events of an issue
  id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  issue_id   uuid NOT NULL, workspace_id uuid NOT NULL,
  kind       text NOT NULL CHECK (kind IN ('comment','event')),
  actor      uuid REFERENCES users(id) ON DELETE SET NULL,
  event      text, data jsonb,
  body_md    text CHECK (char_length(body_md) <= 10000),
  created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  edited_at  timestamptz, deleted_at timestamptz,
  CHECK ((kind = 'event') = (event IS NOT NULL)),
  FOREIGN KEY (issue_id, workspace_id) REFERENCES dbt.plan_issues (id, workspace_id) ON DELETE CASCADE
);
```

Indexes: issues by `(workspace_id, created_at DESC, id DESC)` and `(workspace_id, updated_at DESC, id DESC)`, both `WHERE deleted_at IS NULL`, and by
`parent_id`, `milestone_id`; assignees by `user_id`; issue labels by `label_id`; links by `change_request_id`; branches by `issue_id`; timeline by
`(issue_id, created_at, id)`.

One column is added to an existing table: `dbt.change_requests.plan_merge_pending boolean NOT NULL DEFAULT false` (section 5).

Later tasks add their own tables, so that no table exists before something writes it: `release_contents` and `change_request_reverts` (T5),
`plan_notices` (T6), `cr_comments` and `cr_review_requests` (T8).

### 4.3 The tree

- **At most 100 sub-issues per parent** [D] and **8 levels**. A top issue is level 1. GitHub allows "up to eight levels of nested
  sub-issues" [D]; counting the top issue is the stricter reading, so every tree can be synced later [A, A12].
- No cycle, no parent in another workspace, no parent that is deleted. The parent may be closed.
- Setting a parent replaces the old one. A sub-issue keeps its own type, labels, milestone, assignees and status; nothing is inherited.
- **One lock.** Creating an issue, setting or removing a parent, and deleting first take `plan_workspaces` of the workspace `FOR UPDATE`. Under it the
  code reads the path from the new parent up (at most 8 steps), the height of the moved subtree and the number of children, then writes.
  Two moves that together make a cycle, two adds at 99 children and two moves that together exceed the depth therefore run one after the other, and the second is refused.
- The database refuses an issue that is its own parent and a parent in another workspace. Longer cycles and the two limits are refused only
  by the store, which is the only code that writes these tables. Reads of a tree stop at 8 levels, so a bad row could not loop.

**Lock order for everything:** dbt project → change request → `plan_workspaces` → issues, in one statement sorted by number,
`FOR NO KEY UPDATE`. The first two are the order of `apply_pr` [C].

### 4.4 Other rules

- **Every issue is on the board.** There is one board per workspace in the first version (Q1). Its name is the workspace's name until somebody changes it.
- **Milestones** belong to the workspace, up to 200. Progress is closed issues divided by all issues in it, whatever the reason. A closed milestone is
  no longer offered in the picker and keeps its issues. Deleting one leaves its issues without a milestone.
- **Labels** belong to the workspace, up to 200, at most 20 per issue. An unknown name typed in the picker is created. No name is reserved: sync
  needs no `epic` label any more. Colour is one of eight names mapped to theme tokens.
- **Assignees:** up to 10 [M]. Only people who can read plans can be added. Someone already assigned who lost that right stays, and does not stop others from being added.
- **Closing a parent does nothing to its sub-issues.** They stay open, the parent shows "1 of 3", and they can still be worked on, moved or closed.
  Closing the last sub-issue does not close the parent. Reopening a sub-issue does not reopen the parent. New sub-issues may be added to a closed parent.
- **Delete** is soft and is in the "…" menu of the issue page. It frees the sub-issues: they become top issues, with an event on each. Links, branches
  and the milestone of the deleted issue are removed. A deleted issue answers 404, its number is not reused, and there is no restore screen.
- Deleting a user keeps their issues and comments, shown as "Deleted user".

---

## 5. Status, closing and reopening

**Closed means Done and Done means closed.** `state` in the API is derived from `status`.

| Action | Result |
|---|---|
| Close issue, or Close with a reason | Done, with the reason; `completed` when none is picked |
| Card dropped on Done, or status set to Done | Closed as completed |
| Card moved out of Done, or status changed on a closed issue | Reopened with that status |
| Reopen issue | Todo |
| Another reason picked on a closed issue | The reason changes; it stays closed |
| Pull request merged | Next table |
| Branch created, pull request opened, made ready, reviewed or closed without merging | **The status does not change** |

**Duplicate** is only a reason in the first version. Which issue it repeats is written in a comment.

**Merging.** The rule runs inside the transaction that records the state of the pull request (`change_store::apply_pr`, the one place it is written [C]):

| Case | Effect on each linked issue |
|---|---|
| The stored state becomes `merged` and the base is the default branch | Open: closed as completed, **also when it has open sub-issues**. The event names the pull request |
| The issue is already closed | Nothing; its reason stays |
| Another linked pull request is still open | Closed all the same, as on GitHub. The other one stays linked |
| Merged into another branch | Nothing |
| Egret first hears of the pull request through the message of its merge (`pull_request`, action `closed`, merged) | Same as the first row |
| Egret first hears of an already merged pull request in any other way: its text is edited, a review comes in, the repository was connected later | **Nothing is linked and nothing is closed.** Its text is old, and its author may edit it without being allowed to merge |
| The same, and the message of its merge comes afterwards (every message reads the pull request anew, so a late `opened` can already show it merged) | Same as the first row, once: the pull request is marked `plan_merge_pending` when it is first stored as merged without that message, and the merge message acts on the mark and clears it |
| The same message arrives again, or an older one arrives late | Nothing: the stored state does not change |
| A person reopens the issue afterwards | It stays open. Only a new merge closes it |
| The pull request is linked after it was merged | Nothing. A person closes the issue |
| The merged change is reverted later | Nothing. The issue stays closed |

An issue is closed by a merge under the name of the person who merged in Egret, or without a name when the merge happened on GitHub. Only the merge route of Egret passes a name:
someone who opened or edited the pull request in Egret is never shown as the one who closed the issue.
Then the text is "Closed as completed in #50".

Unlike GitHub's newest behaviour [D], a link never moves the status to In progress or In review. The owner decided this on 2026-12-29.

---

## 6. Delivery stage

**The stage belongs to a pull request, not to an issue.** The mock shows it as one line under the linked pull request in Development:
"#45 · Live in production". An issue with sub-issues has no stage of its own and none is calculated: its list of sub-issues shows each one's pull
request, and that icon's name says the stage too ("Merged, live in production"). This also answers what a stage of nested issues would mean: nothing has to be added up.

### 6.1 What a release contains

The changelog of a release cannot answer this [C]: `releases.change_requests` comes from the subject of the head commit only
(`release_api.rs`), the changelog stops at 50 commits (`git.rs`, `LOG_CAP`), and the number is parsed from the subject. The release page keeps it as it is.

T5 adds `dbt.release_contents (release_id PRIMARY KEY, change_requests uuid[], state 'due'|'ready'|'failed', tries, next_at, computed_at)`.
The set holds the merged pull requests of the dbt project whose `merged_sha` is the release commit or an ancestor of it. It is **cumulative**.

- Release creation already clones the branch with its history [C, `git.rs`]. It adds `git rev-list <sha>` and compares. The walk stops at 200,000 commits and is then
  `failed`, never partly right.
- A failure never fails the release. A worker retries with backoff, five times, one clone per dbt project, and removes the clone.
- Older releases are filled when an environment needs them. Nothing is filled in the migration.
- When a merge is first recorded, releases of the project made after that pull request was **opened** become `due` again, because a webhook can be late.
  Merges within five minutes share one clone; the old set stays in use until the new one is ready.

### 6.2 What people see

For a merged pull request, from the pinned release of each environment (`environments.release_id` [C]):

| Value | When | Text |
|---|---|---|
| `production` | Its change counts in a production environment | Live in production |
| `staging` | It counts in a staging environment, not in production | In staging |
| `merged` | It counts nowhere yet | no text; the icon says merged |
| `reverted` | A merged change that reverts it counts on the default branch, and no environment has it any more | Reverted by #55 |
| `pending` | A release has no set yet | no text |

- **Reverts.** GitHub writes `Reverts owner/repo#N` in the description of a revert [A, T5]. T5 stores it in `dbt.change_request_reverts`, recalculated from
  the description like links. A change `c` *counts* in a set when it is in the set and no change that reverts it counts in the set, so the revert of a revert works. A
  revert has a higher number than what it reverts, so there is no cycle.
- **Rollback** pins an older release, so the text goes back by itself. A deployment that waits, runs or failed has not moved the pin.
- A pull request that is open, a draft or closed has no stage. A dbt project without environments shows none.
- Several environments of one kind: one is enough. The deployment page has the details.
- The value is calculated on read by one pure function with a fixed number of queries. Nothing is stored on the issue or the pull request.

**Deployment page (T9):** "Issues in this deployment" lists the issues linked to what counts in the new release and not in the one before, and the opposite for a rollback.

---

## 7. Links and branches

### 7.1 The three ways

| Way | Stored as | Removed by |
|---|---|---|
| A keyword in the description of the pull request | `description` | Editing the description |
| Development on the issue: a pull request is picked, or opened from a branch made there | `person`, `branch` | Either Development menu |
| Development on the pull request: an issue is picked | `person` | Either Development menu |

Every link means "merging closes this issue". A pair may have several sources; it is linked while one is left. Both menus show a link from the
description as checked and disabled, with "Linked by the description. Edit it to remove the link." The mock lets one untick it; GitHub does not [D], and neither do we.

- **Keywords** [D]: `close`, `closes`, `closed`, `fix`, `fixes`, `fixed`, `resolve`, `resolves`, `resolved`, any case, optionally followed by a colon, then the key: `Closes EG-9`.
  Each key needs its own word: `Closes EG-9, EG-10` links only EG-9. Text in code (backticks, fences, `<code>`, `<pre>`) and in HTML comments is ignored; a comment or block that is never closed runs to the end, so an invisible keyword does nothing. Commit messages are not read.
- As on GitHub [D], keywords count only while the base is the default branch. A person may link a pull request with any base; it closes the issue only if it is
  merged into the default branch.
- The description is read again whenever it or the base changes, until the pull request is merged. After that its links are history.
- **From a branch:** a pull request seen for the first time whose head branch was made for an issue (7.2) in the same dbt project is linked to it, as on GitHub [D]. The branch *name* is
  never interpreted: a branch called `9-anything` made elsewhere links nothing. **Only the first pull request counts:** the row in `plan_branches` is deleted when it is linked, so a name used again
  later never links, or closes, the issue a second time. That the branch then leaves the list on the issue is intended: the pull request stands there instead. A link refused by the limit of ten deletes the row too.
- Up to 10 issues per pull request and 10 pull requests per issue [D]. A person gets an error; from text the first ten count.
- An issue may be linked to pull requests of any dbt project of its workspace.
- Text finds only issues of the workspace the dbt project belongs to. Anything else is ignored without a message, so text cannot test whether an issue exists.

**Both timelines show it.** Issue: "minh linked a pull request that will close this issue". Pull request: "minh linked an issue that may be closed by
this pull request", with the issue's title and state. Removing a link writes an event on both sides. A link made by text on GitHub has no name in front.

**`#9` is GitHub's number 9 and `EG-9` is Egret's.** Neither is ever read or written as the other. Egret never writes `Closes #N` before A12.

### 7.2 Create a branch

In Development, when the issue has no linked pull request [M]:

1. **Create a branch** opens a small dialog: the name, filled as `9-change-fct-revenue` (number and title, lower-case ASCII, at most 60 characters; a title without ASCII letters gives `9`), and
   the dbt project when the workspace has more than one with a GitHub connection.
2. The server creates it on GitHub from the head of the default branch and stores it in `plan_branches`. If the name is taken it answers `plan_branch_exists`.
3. Development shows the branch, "Create pull request", and "Open in Studio" and a copyable `git fetch && git switch <name>` for the next step.
4. **Create pull request** opens the dialog with the branch and `Closes EG-9` filled in. GitHub refuses a pull request without commits; the message then says to push a commit first.

Several branches per issue are allowed. When a pull request from the branch is linked, only the pull request is shown [D].
Assigning, the status and the milestone do not change.

---

## 8. Permissions

| Permission | Default roles | Allows |
|---|---|---|
| `dbt:plan:read` | Every role with `dbt:read` | See issues, the board, milestones, labels, comments |
| `dbt:plan:write` | Every role with `dbt:develop` | Create, edit, close, comment, link; manage labels, milestones and the board's name |

- Seeded like the design permissions in `0290` [C]. Both also need `dbt:read`. Both join `PAGE_PERMISSIONS` (`egret-workspace/src/routes.rs`).
- Editors and workspace admins have them by default. **Viewers do not have `dbt:read`** [C, `0249`], so they do not read plans; an administrator can give a role both read permissions.
- Every editor may edit every issue. A comment is edited by its author, and deleted by its author or someone with `dbt:manage`. An issue is deleted by its creator or someone with `dbt:manage`.
- Linking and unlinking need `dbt:plan:write` and `dbt:cr:read`, from either page.
- Creating a branch needs `dbt:plan:write` and `dbt:develop`. Creating, reviewing and merging pull requests keep `dbt:cr:create`, `dbt:review` and `dbt:merge`.
- Commenting on a pull request needs `dbt:cr:create`. Asking for a review needs the same, and the person asked must hold `dbt:review`.
- The feature `dbt` covers the routes by prefix [C, `features.rs`].

**Links do not widen access.** The server leaves the data out; the UI does not hide it.

| Detail | Needs | Otherwise |
|---|---|---|
| Linked pull requests on an issue | `dbt:cr:read` | `null` and a count: "2 linked pull requests" |
| Timeline events that name a pull request: `pull_request_linked`, `pull_request_unlinked`, and `closed` by a merge | `dbt:cr:read` | The two link events are left out. `closed` stays, without number and dbt project: "Closed as completed by a pull request" |
| Branches of an issue (name, dbt project, git command, Studio link) and `branch_created` | `dbt:cr:read` | `branches` is empty and the event is left out |
| Delivery stage | `dbt:environment:read` | Left out |
| Linked issues on a pull request | `dbt:plan:read` | The block and its timeline events are left out |

A keyword typed in a description is part of the description and visible to everyone who reads the pull request.

**No gate reads planning data.** An issue, label, status or link never approves a design, a pull request or a deployment.

---

## 9. API contract

Base `B = /api/ws/{workspace}/dbt/plan`, `C = /api/ws/{workspace}/dbt/projects/{id}/change-requests/{cr}`. `{n}` is an issue number. Tag `dbt`, types prefixed
`DbtPlanning`: `DbtPlan…` already means the impact plan [C]. Rows marked T1 are frozen in T1 through `openapi.json` before backend and frontend work side by side;
the others by the first pull request of their task.

### 9.1 Endpoints

| # | Method and path | Request | Response | Contract |
|---|---|---|---|---|
| 1 | `GET B/issues` | `q`, `cursor`, `limit` | 200 `IssuePage` | T1 |
| 2 | `POST B/issues` | `CreateIssue` | 201 `IssueDetail` | T1 |
| 3 | `GET B/issues/{n}` | | 200 `IssueDetail` | T1 |
| 4 | `PATCH B/issues/{n}` | `UpdateIssue` | 200 `IssueDetail` | T1 |
| 5 | `DELETE B/issues/{n}` | | 204 | T1 |
| 6 | `GET B/issues/{n}/timeline` | `cursor`, `limit` | 200 `TimelinePage`, oldest first | T1 |
| 7 | `POST B/issues/{n}/comments` | `{body_md}` | 201 `TimelineEntry` | T1 |
| 8 | `PATCH B/comments/{comment}` | `{body_md}` | 200 `TimelineEntry` | T1 |
| 9 | `DELETE B/comments/{comment}` | | 204 | T1 |
| 10 | `GET B/board` | `q` | 200 `Board` | T1 |
| 11 | `PATCH B/board` | `{name: string \| null}` | 200 `{name}` | T1 |
| 12 | `GET B/labels` | | 200 `{items: Label[]}` | T1 |
| 13 | `POST B/labels` | `{name, color?}` | 201 `Label` | T1 |
| 14 | `PATCH B/labels/{label}` | `{name?, color?}` | 200 `Label` | T1 |
| 15 | `DELETE B/labels/{label}` | | 204, removed from issues | T1 |
| 16 | `GET B/milestones` | `state=open\|closed\|all`, default `open` | 200 `{items: Milestone[], open: int, closed: int}` | T1 |
| 17 | `POST B/milestones` | `{title, description?, due_date?}` | 201 `Milestone` | T1 |
| 18 | `PATCH B/milestones/{milestone}` | `{title?, description?, due_date?, closed?}` | 200 `Milestone` | T1 |
| 19 | `DELETE B/milestones/{milestone}` | | 204, issues stay | T1 |
| 20 | `GET B/people` | `q`, up to 100 characters | 200 `{people: Person[]}`, at most 10 | T1 |
| 21 | `PUT B/issues/{n}/pull-requests/{project}/{cr}` | | 200 `IssueDetail` | T1 |
| 22 | `DELETE` same path | | 204 | T1 |
| 23 | `GET C/issues` | | 200 `{items: IssueLink[], can_edit: bool}` | T1 |
| 24 | `POST B/issues/{n}/branches` | `{project_id?, name?}` | 201 `Branch` | T7 |
| 25 | `POST B/issues/{n}/read` | | 204, marks notices read | T6 |
| 26 | `GET /api/ws/{workspace}/dbt/change-requests` | `q`, `cursor`, `limit` | 200 `PullRequestPage` | T8 |
| 27 | `GET C/commits` | | 200 `{items: Commit[], truncated: bool}`, at most 250 | T8 |
| 28 | `POST C/comments` | `{body_md}` | 201 `DbtCrEvent` | T8 |
| 29 | `PATCH`, `DELETE C/comments/{comment}` | `{body_md}` | 200, 204 | T8 |
| 30 | `PUT C/reviewers` | `{user_ids: uuid[]}`, at most 10 | 200 `{items: Reviewer[]}` | T8 |
| 31 | `GET /api/ws/{workspace}/dbt/projects/{id}/branches` | `q` | 200 `{items: string[], truncated: bool}`, at most 100 | T8 |
| 32 | `GET /api/ws/{workspace}/dbt/projects/{id}/deployments/{dep}/issues` | | 200 `{brings: IssueRef[], takes_back: IssueRef[], pending, truncated}` | T9 |

1 to 23 need `dbt:plan:read`; 2, 4, 5, 7 to 9, 11, 13 to 15, 17 to 19, 21, 22, 24 also `dbt:plan:write`; 21 to 23 also `dbt:cr:read`; 24 also `dbt:develop`.
26 to 31 need `dbt:cr:read`; 28 to 31 also `dbt:cr:create`. 32 needs `dbt:plan:read` and `dbt:release:read`.

### 9.2 Shapes

A field with `?` may be absent in a request. In responses every field is present; `| null` is written out.

```ts
Person       { id: uuid, display_name: string, hint: string | null }      // hint only when two names are equal; never the full email
Label        { id: uuid, name: string, color: "gray"|"red"|"orange"|"yellow"|"green"|"teal"|"blue"|"purple" }
IssueType    "bug" | "feature" | "task"
Status       "todo" | "in_progress" | "in_review" | "done"
CloseReason  "completed" | "not_planned" | "duplicate"

IssueRef     { number: int, key: "EG-9", title: string, state: "open"|"closed", close_reason: CloseReason | null, status: Status }
MilestoneRef { id: uuid, title: string, due_date: date | null }
PullRef      { project: { id: uuid, name: string }, number: int, title: string, state: "open"|"draft"|"merged"|"closed",
               delivery: "production"|"staging"|"merged"|"reverted"|"pending" | null, reverted_by: int | null,
               from_description: bool, href: string }                      // delivery is null before T5 and without the permission

Issue        IssueRef & { type: IssueType | null, sub_issues: { total: int, closed: int }, assignees: Person[], labels: Label[],
               milestone: MilestoneRef | null, author: Person | null, closed_by: Person | null, closed_at: datetime | null,
               pull_requests: PullRef[] | null, pull_requests_count: int, comments_count: int, created_at, updated_at }

IssueDetail  Issue & { description: string, text_version: int,
               parent: (IssueRef & { sub_issues: { total: int, closed: int } }) | null,
               children: Issue[],                                          // by number, at most 100
               branches: Branch[],                                         // empty before T7
               mentions: Person[],                                         // people named in the description; empty before T6
               viewer: { can_edit: bool, can_delete: bool, can_link: bool, can_create_branch: bool } }
Branch       { project: { id, name }, name: string, git_command: string, studio_href: string | null }

CreateIssue  { title, description?, type?, status?: "todo", parent?: int, milestone?: uuid, assignees?: uuid[], labels?: uuid[] }
UpdateIssue  { title?, description?, text_version?: int,                   // text_version is required with title or description
               type?: IssueType | null, status?: Status, close_reason?: CloseReason,
               parent?: int | null, milestone?: uuid | null, assignees?: uuid[], labels?: uuid[] }
             // assignees and labels replace the whole set. close_reason needs status "done", sent or already set
IssuePage    { items: Issue[], next_cursor: string | null, open: int, closed: int }
Board        { name: string, columns: [{ status: Status, total: int, items: Issue[] }] }      // four columns, 50 newest changes in each
Milestone    MilestoneRef & { description: string, closed: bool, open_issues: int, closed_issues: int }
TimelineEntry { id: uuid, kind: "comment"|"event", actor: Person | null, event: string | null, data: object | null,
               body_md: string | null, mentions: Person[], created_at, edited_at: datetime | null, deleted: bool, can_edit: bool, can_delete: bool }
IssueLink    { issue: IssueRef, from_description: bool }
PullRequest  { project, number, title, state, author: DbtCrAuthor, created_at, merged_at | null, closed_at | null,
               review: "required"|"approved"|"changes_requested" | null, issues: IssueRef[] | null, ci: DbtCiState }
Commit       { sha, message_first_line, author_name, author_login: string | null, committed_at }
Reviewer     { person: Person | null, login: string | null, state: "waiting"|"approved"|"changes_requested"|"commented", by_rule: string | null }
```

`status: "done"` without a reason closes as completed. `status` other than done on a closed issue reopens it. Creating with `status: "done"` creates a closed issue, as "Add item" in the
Done column does [M]. `can_…: false` means: do not show the control; the reader sees a read-only page.

**Timeline events:** `labeled`, `unlabeled`, `assigned`, `unassigned`, `type_changed`, `milestone_changed`, `status_changed`, `renamed`, `description_edited`, `parent_changed`, `sub_issue_added`,
`sub_issue_removed`, `closed`, `reopened`, `pull_request_linked`, `pull_request_unlinked`, `branch_created`. `data` holds ids, numbers and from/to values; the server adds names when it is read.
`closed` has `reason` and, for a merge, `project_id` and `change_request`. The pull request's timeline gets `issue_linked` and `issue_unlinked` with `issue`.

### 9.3 Search

`q` is one text, at most 500 characters, in the URL, the box and the API alike. An empty `q` means every issue; the page starts with `is:open` [M]. Words without a qualifier must all be
part of the title, or be the key (`EG-9`, any case). `"two words"` is one value. All terms must hold.

| Qualifier | Values | Notes |
|---|---|---|
| `is:` | `open`, `closed` | |
| `label:` | a name | Several times: the issue has all of them. `label:a,b`: any of them |
| `assignee:`, `author:` | `@me`, a person's name, a person's id | A name matches everybody called that. The menus write the name, or the id when two people share it. Never an email |
| `milestone:` | a title | |
| `type:` | `bug`, `feature`, `task` | |
| `status:` | `todo`, `in-progress`, `in-review`, `done` | For the links from a board column |
| `reason:` | `completed`, `"not planned"`, `duplicate` | |
| `parent:` | a key | |
| `no:` | `label`, `assignee`, `milestone`, `type`, `parent` | |
| `sort:` | `created-desc` (default), `created-asc`, `updated-desc`, `updated-asc` | |

- A name, label, title or key that does not exist finds nothing. A value outside a fixed list (`is:banana`) is 400 `plan_search_invalid` with `details.term`, shown under the box while the list stays.
- An unknown qualifier (`foo:bar`) is an ordinary word, because titles contain colons.
- A single-value qualifier given twice: the last one counts. The menus replace it; the Labels menu adds [M].
- `open` and `closed` in the answer ignore `is:`, `status:` and `reason:` and honour the rest.
- The pull request list (26) takes `is:open`, `is:closed` (includes merged), `is:merged`, `is:draft`, `author:`, `review:required|approved|changes-requested`, `project:` (name of a dbt project), `head:` (branch) and words. A
  number such as `#50` finds that pull request.

The box has a small tokenizer in the browser for the menus; it only splits and joins terms. Both sides run the same list of examples, `crates/egret-dbt/tests/fixtures/plan_search.json`, which is part of the contract (T1).

### 9.4 Errors

Body as today: `{error, code, details}` [C, `ErrorBody`].

| Status | Code | When |
|---|---|---|
| 400 | `invalid_input`, `invalid_cursor`, `plan_search_invalid` | Malformed body, cursor or search |
| 401 / 403 | existing | Not signed in / missing permission or feature off |
| 403 | `plan_not_author` | Editing another person's comment, deleting without the right |
| 404 | existing | Unknown, deleted, or in another workspace. One answer for all |
| 409 | `plan_issue_stale` | `text_version` is old. `details.current` has title, description, version. (`plan_stale` has another meaning [C]) |
| 409 | `plan_parent_cycle`, `plan_depth_limit`, `plan_children_limit` | The tree rules of 4.3 |
| 409 | `plan_label_exists`, `plan_milestone_exists`, `plan_branch_exists`, `plan_limit_reached` | |
| 409 | `plan_link_from_description` | Removing a link that the description makes |
| 422 | `plan_parent_not_found`, `plan_label_not_found`, `plan_milestone_not_found` | Unknown, deleted or elsewhere |
| 422 | `plan_person_not_allowed` | Assignee or mention who is unknown or cannot read plans. One answer for both |
| 422 | `plan_no_git_host` | Branch without a GitHub connection |
| 422 | `plan_text_too_long`, `plan_too_many` | `details.field` and `details.max` |
| 429 | existing | More than 30 comments or 60 issue writes a minute per person |

Title and description are protected by `text_version`; other fields are last write wins. So moving a card never makes a colleague lose text.

**Audit actions:** `dbt_plan_issue:create|update|delete|link|unlink|create_branch`, `dbt_plan_comment:…`, `dbt_plan_label:…`, `dbt_plan_milestone:…` with `create|update|delete`,
`dbt_plan_board:update`, `dbt_change_request:comment|request_review`. Rows hold numbers and field names, never titles or text.

---

## 10. Screens

They follow the mock. Shared rules of the frontend (`docs/en/frontend-rules.md`) decide the details: `PageTitle` sizes, tokens, `StatusBadge`, `ui/select`.

### 10.1 Menu and URLs

| Entry | URL | Page |
|---|---|---|
| Issues | `/pipelines/:ws/issues`, `/issues/EG-9` | List; issue |
| Pull requests | `/pipelines/:ws/changes`, `/changes/:projectId/:n` | The existing pages, with new names. The URLs stay, because mails, commit statuses and inbox links point to them |
| Projects | `/pipelines/:ws/board` | The board, opened directly: there is one |
| Milestones | `/pipelines/:ws/milestones` | List |

They form one group, **Plan**, at the top of the Pipelines sidebar. "Changes" leaves Build. Home, Designs, Develop, Deploy and the rest stay where they are; the
mock shows them only in outline. Static routes win over `:projectId/:name` [C].

### 10.2 Issues

- Title and **New issue**; the search box; **Assigned to me**, a toggle for `assignee:@me`, not a menu entry.
- One list, sub-issues included like any issue. Its head has Open and Closed with counts, and the menus Author, Labels, Milestones, Assignees, Types.
- A row: state icon, title, sub-issue ring "1 / 3", type, labels (a click filters), then `EG-3 · minh opened 3 days ago · 2027-01`; on the right the linked pull requests, comments, assignees.
- Pages of 25 with "Show more". The search text is the URL's `?q=`.
- New issue: title, description, type. A sub-issue starts with type Task [M]. After Create the issue opens; after Create sub-issue the parent stays open.

### 10.3 Issue

- Head: title with key, Edit, New issue; state badge (Open; Closed; Closed as not planned; Closed as duplicate), chip of the parent, chips of pull requests, ring.
- Main column: description with a pencil; **Sub-issues** with Create sub-issue and Add existing issue; the timeline; the comment box with Close issue, Close with a reason, or Reopen issue.
- Side column: Assignees ("Assign yourself"), Labels, Type, Projects (the board and the status), Milestone, Relationships (parent), Development.
- "Add existing issue" and "Set parent" leave out what would make a cycle; the server decides again.
- The mock has no Delete, no label management and no milestone form. Delete is in a "…" menu; "Edit labels" and "New milestone" open small dialogs from the picker and the Milestones page.

### 10.4 Projects (the board)

- Four columns with counts, in the order of last change. No manual order in the first version. A column shows 50 cards, then "Show all 73" to the list with `status:`.
- Drag a card, or use **Move to** on the card, with mouse, keyboard or touch. Moving to Done closes, moving out reopens.
- "Add item" at the foot of a column creates an issue with that status and keeps the focus for the next.
- The board's name is edited in place by editors.

### 10.5 Milestones

Open and Closed with counts, **New milestone**; per row title, "Due by January 31", description, bar, "40% complete · 3 open · 2 closed". The title opens
Issues with `milestone:"2027-01"`. Row menu: Edit, Close, Delete. A due date in the past reads "Past due by 3 days". Ordered by due date, those without one last.

### 10.6 Pull requests: what the mock has and the code lacks

No second page: `ChangesPage.tsx` and `ChangeRequestPage.tsx` get the new parts.

| In the mock | In the code today [C] | Decision |
|---|---|---|
| The word "Pull request" | "Change", "Change request" in 25 frontend files and in server messages | **First version**, T4e. Code, API and permission names stay |
| One list for the workspace, searched with text | One dbt project at a time, with Open / Merged / Closed tabs, Mine, Branch | **First version**, T8. Merged ones are under Closed. The dbt project's name is on the row when there are several |
| "Review required", "Approved" and the linked issue on a row | Not in the list | **First version**, T8 |
| New pull request with a branch picker | Only from Studio, for its current branch. The host trait cannot list branches | **First version**, T8. "Create pull request" from an issue uses the same dialog |
| Tabs Conversation, Commits, Checks, Files changed | Overview, Files, Impact, Reviews, Checks, Plan, Preview | **First version**, T8: Conversation (was Overview, with the reviews in the timeline), Commits, Checks, Files changed, **then Impact, Plan, Preview**, which the mock does not draw and which we keep. Old `?tab=` links still work |
| Merge box under the timeline: review, checks, conflicts | `GateBar`, above the tabs, with all rules of the policy and the merge button (`MergeControl`) | **First version**, T8: `GateBar` moves under the timeline. Its rules stay; the three lines of the mock are examples |
| Submit review: approve, request changes | **Exists**: `POST …/reviews`, stored in Egret, counted by the merge gate, published to GitHub as the commit status `egret/review`. The form is in the Reviews tab | **First version**, T8: the same form opens from Files changed |
| Comments | Only a review with the verdict `comment`: needs `dbt:review`, an open pull request and the current head | **First version**, T8: plain comments, also after merging, stored in Egret (Q2) |
| Reviewers with a menu to ask | Only "Waiting on", from the policy | **First version**, T8: ask a person; it shows in their Home inbox. The policy's reviewers stay in the list and cannot be removed |
| Development: linked issues | None | **First version**, T4d |
| Commits list | The host trait has no call | **First version**, T8 |
| Ready for review; Close; edit | The API can do all three. The page has Close; ready and edit send people to GitHub or are missing | **First version**, T8 |
| Linked design | `CrDesignCard` | Stays in the side column |
| Comments on lines of a file; resolving; suggestions | None | **Waits** |
| Comments and reviews written in Egret appear on GitHub, and GitHub's plain comments in Egret | GitHub's reviews are read; nothing is sent. The trait has `list_reviews` and no call to submit a review or a comment | **Waits for A12** (Q2) |

**Why a verdict is not sent to GitHub.** Egret acts with one token. GitHub sees every pull request made in Egret as written by the token's owner, and
does not let an author approve their own pull request [A, A12]. So a verdict could only be sent as a comment. The commit status already carries the result.

**A dbt project on GitLab.** The connection kinds are GitHub and GitHub Enterprise only [C, `DbtGitHostKind`]. A GitLab repository can be cloned and edited in Studio and has no
pull requests in Egret today. Issues, Projects and Milestones work fully. Pull requests says "Pull requests need a GitHub connection. shop-gitlab is on another host."; Development on an
issue offers no branch and no link when no dbt project has a connection, and says why. GitLab's merge requests need their own host implementation.

### 10.7 Details of the mock that are only drawings

The flat menu without headings; people as one lower-case letter and a login (Egret shows names and `Avatar`); free colours; `text-[28px]` titles; the names of the two checks; the timeline
entry "deployed this to production" (the stage is a line, not an event); unticking a link made by the description; Submit review that needs no text for "Request changes" (the server needs it [C]);
one merge method (the policy's methods stay [C]); native `<select>`.

### 10.8 States

| State | Behaviour |
|---|---|
| No issue yet | "Plan your first piece of work" and New issue. No tour |
| Nothing matches | "No results" and "Clear filters", which sets `is:open` |
| Bad search | The message under the box; the last list stays |
| Loading | Skeleton in the shape of the page; the box works |
| Error | The server's message and Retry. Typed text stays. A failed move returns the card and says why |
| Partial error | A failed timeline or Development block shows its own error |
| No permission | `Forbidden` naming the permission. Read only: no controls |
| Text conflict | Both texts, "Keep mine", "Use theirs" or edit. Nothing is overwritten silently |
| Deleted or unknown issue | Not found, with a link to Issues |
| Unsaved text | Warning on reload [C, existing hook covers only that] and a draft offered on return |

Theme tokens only, tested light and dark. From 360 px: rows wrap, the board scrolls sideways one column at a time inside its container, the side column goes under the main one. Targets are at least 44 px on touch.

---

## 11. Keyboard and accessibility

| Key | Action |
|---|---|
| `c` | New issue |
| `/` | Search |
| Ctrl/Cmd+Enter | Send a comment or save the description |

These are GitHub's. Single keys do nothing while a field, menu or dialog has the focus, and can be switched off (WCAG 2.1.4). More shortcuts wait.

- Every drag has the same action in **Move to**, and works from the keyboard with dnd-kit [C, dependency exists]. Moves are announced.
- State, status and type have text or an icon with a name, never only colour. The board is a set of labelled lists. Focus stays on a moved card.
- Reduced motion is respected. Axe runs on every page, light and dark.

---

## 12. Comments, mentions and notifications

Comments come with T2. Mentions and notifications are T6.

- **Mentions** use the form of Sheets, `@[<user id>]`, merged since [C, `egret-sheets/src/collab/mentions.rs`]. Its access rule and tables belong to workbooks, so T6 shares the parser and the picker, not the store.
- Only people who can read plans are offered or accepted. At most 20 per text. They work in issue descriptions and in comments on issues and pull requests.
- **Notified:** a person who is mentioned, assigned or asked for a review, never for their own action. Editing notifies only people who were added.
- **In Egret:** the existing Home inbox. Opening the issue marks its notices read. There is no separate page.
- **Mail** follows the Sheets rules [C, `sheets_mention_mail.rs`]: after 60 seconds, not if already read, only after checking access again, at most one per person and issue in 10 minutes. It
  holds the sender, the key, the workspace and a link: **no title and no text**.
- Notices are kept 90 days after reading, 180 days after they were made.

---

## 13. Limits and performance

| Thing | Limit |
|---|---|
| Issues per workspace, not deleted | 20,000 |
| Sub-issues per parent / levels | 100 / 8 |
| Assignees / labels per issue | 10 / 20 |
| Pull requests per issue / issues per pull request | 10 / 10 |
| Labels / milestones per workspace | 200 / 200 |
| Comment / description | 10,000 / 60,000 characters |
| Comments per issue | 2,000 |

Goals on the test data (10,000 issues, 5,000 pull requests, 500 releases), server time at the 95th percentile: list and board 300 ms, issue 200 ms. **Not measured** [A]; T9 measures them.

- A page uses a fixed number of queries whatever the number of issues. A test counts them.
- The board refreshes every 30 seconds while visible and when the window gets the focus. No live connection.
- The lock of the tree is held for one short transaction, without any call to a host.
- The limits of 200 labels and 200 milestones are counted under the lock of the row in `plan_workspaces`, the limit of 2,000 comments under the lock of the issue, so two writers cannot pass them.
- One pull request that cannot be written does not stop the sync of the others: `reconcile_project` logs it, goes on, and marks the dbt project stale at the end. Today it stops at the first error [C, `cr_api.rs`].

---

## 14. Security

- **Untrusted Markdown.** `react-markdown` without raw HTML and the existing URL filter [C, `markdownSafe.ts`]. Links open with `noopener noreferrer nofollow`. **Images are shown as links**, so opening an
  issue makes no request to another site. `EG-9` becomes a link to an issue; `#9` stays text.
- Titles, labels, milestones and branch names are text everywhere. Control and bidirectional override characters are refused in them.
- **Workspaces.** Every query has `workspace_id`, and composite keys stop rows across workspaces, links to pull requests included. A test calls every endpoint with ids of another workspace and compares with an unknown id.
- **Text from the Git host can close issues of the workspace**, when the pull request is merged into the default branch. It takes a merge that Egret sees happen: a pull request that was merged
  before Egret knew it closes nothing, whatever is written into it later (section 5). So it takes someone who can merge there. The text is what the host shows when Egret reads the merge; if the
  message of a merge was lost, that is at the next sync that works, normally within five minutes, and an edit by the author in between counts. Accepted: a closed issue is visible in the timeline and undone with Reopen. It can do nothing else. Pull requests from forks are never read [C, `webhook.rs`].
- **A repository connected in two workspaces:** `Closes EG-9` means EG-9 in each of them. This is written in the docs.
- **Branches:** the name is checked against Git's rules and sent as a value in the request body. The branch starts at the default branch. The call uses the existing egress guard and token.
- **Release contents:** no new network path. It reuses the clone with its host check and credential.
- Changes to permissions, links, branches and mentions get a security review before merge.
- **This repository is public.** An open security matter is never described in an issue, a document or a branch that is pushed.

---

## 15. Prepared for A12, and left out

### 15.1 GitHub sync

The new model is GitHub's, so A12 loses most of its translation:

| A12 need | Now |
|---|---|
| Hierarchy | One to one: issue and sub-issue, same limits. No `epic` label |
| Open, closed, reasons | One to one |
| Assignees, labels | One to one; people through `dbt.host_identities` [C] |
| Type | One to one where the organisation has types [D]; otherwise Egret only |
| Milestone | GitHub's belong to a repository. A12 makes one with the same title in each repository it needs |
| Status, board | Egret only at first. GitHub's Projects are a separate product and API |
| Which repository | An issue has none. A12 asks for one repository per workspace, or per issue, and stores it with the external link |
| Closing | A12 adds the real `Closes #N` beside `Closes EG-9` |
| Identity | `plan_issues.id`; the key EG-9 stays |

A12 only adds tables and columns: external links, authors who are not Egret users, "only in Egret", outbox, deliveries. Every write goes through one function, so there is one place for the outbox.

### 15.2 Left out

Several boards, custom fields, views, charts, iterations; manual order of cards and sub-issues; bulk edit; pinned, locked or transferred issues; templates; "blocked by"; picking the original of a duplicate; estimates; attachments and images; reactions;
watching; saved searches; search in descriptions and comments; OR and NOT in search; restoring deleted issues; public API clients; issues across workspaces; keywords in commit messages.

Issues opened from failed runs come after A5. They need only a new event and a unique key.

---

## 16. Tasks

Each task is one pull request, or a few as its plan says. Until T4 is complete the menu entries are hidden by the same "is the API there" check that Designs uses [C, `useDesignsAvailable`].

| Task | Content | Needs | Owner |
|---|---|---|---|
| **T1** Contract and tables | Migration, permissions, types, routes answering 501, `openapi.json`, client | Sheets co-editing finished, A1 merged | Backend DS |
| **T2** Issues | Store, tree, timeline, comments, people (a); search, list, board (b); labels, milestones (c) | T1 | a: Backend DS; b, c: Backend DS bots |
| **T3** Links and closing | Keyword parser (a); links, hook in `apply_pr` (b) | T1, T2a | a: Backend DS; b: Backend DS |
| **T4** Screens | List (a), issue (b), board and milestones (c), Development on both pages (d), "Pull request" everywhere (e), menu, real check, docs (f) | T1, then T2 and T3 | b, d: Frontend DS; others: Frontend DS |
| **T7** Create a branch | Host methods, endpoint, dialog, Studio hand-over | T3b, T4d | Backend DS, Frontend DS |
| **T8** Pull request page | Contract and tables; workspace list, branches, commits, comments, reviewers; screens | T4 | contract, comments, reviewers: Backend DS; rest: DS bots |
| **T5** Delivery stage | `release_contents`, reverts, worker, stage function | T3b | Backend DS |
| **T6** Mentions | Shared parser and picker, notices, inbox, mail | T2a | Backend DS, Frontend DS |
| **T9** Finish | Deployment page, test data and measurements, full journey, docs | All | Lead assigns |

Order after T4: **T7 and T8 first**, since the owner sees them in the mock, then T5 and T6 side by side, then T9. T1 to T4 have a detailed plan. T5 to T9 get theirs after T3 is merged.

Tests that must exist: every row of section 5; two moves that together make a cycle; the 100 and 8 limits with two writers; replayed and late webhooks; `#9` never read as EG-9; the search examples on both sides; real
repositories for T5 (squash, merge commit, 60 commits in one release, revert of a revert, rollback, late webhook); the exit bar as one browser test in T9.

---

## 17. Cleanup plan

| What | Who | When |
|---|---|---|
| Worktree `wt/spec-airflow-a10`, branch `docs/spec-airflow-a10` | Lead | When the document is merged |
| One worktree `wt/a10-<task>` and branch `feat/a10-<task>` per task | Lead: `git worktree remove`, `git worktree prune`, delete the branch | Right after the merge |
| Test databases, containers, volumes, test repositories, screenshots outside git | The bot that made them | End of the task, stated in its report |
| `node_modules` | Shared copy `wt/fe-nm-source`; never a link into a worktree that will be removed | Checked by the Lead when assigning |
| Rust output `/home/viethq/.cache/egret-target-a10-<bot>` | Lead | After T3 and T9 |
| Old images and stopped runners | Lead | After T4 and T9 |
| Temporary clones of the release contents worker | The code itself, also on failure; tested in T5 | Each run |

Before each assignment: `df -h /`. Below 200 GB free, clean first. On 2026-12-29 it showed 598 GB free.

---

## 18. Differences from the programme spec

1. **Levels and status** (9.1): replaced by sections 4 and 5. Sync maps issues to issues; no `epic` label.
2. **"Start work"** (9.1): is "Create a branch" and changes no status. Pull requests say `Closes EG-9`; A12 adds the GitHub number.
3. **"Linking moves an item to `in_progress` or `in_review`"** (9.1): no longer.
4. **Priority, due date, project, design as fields** (9.1): a label, a milestone, none, none. A design is linked to the pull request, as today.
5. **Delivery stage of the item** (9.1): of the pull request. "Last run failed" can join it after A5.
6. **"A deployment lists the issues … between two releases"** (9.1): kept, in T9, with `release_contents`, because today's data cannot answer it (6.1).

## 19. Decisions and questions

**Decided by the owner**

| Date | Decision |
|---|---|
| 2026-12-25 | Keys are EG-9, the same prefix in every workspace. Viewers do not read plans by default; an administrator can allow it |
| 2026-12-25, as defaults | Every editor edits every issue. A reverted change does not reopen an issue. Mail holds only the key and a link |
| 2026-12-29 | Only for dbt and Airflow work. GitHub's model and screens, mock v8. Merging closes linked issues even with open sub-issues (replaces Q4 of 2026-12-25). Opening a branch or pull request changes no status |

**Questions for the owner.** None blocks T1 to T4; work goes on with the recommendation.

| # | Question | Recommendation |
|---|---|---|
| Q1 | One board per workspace, or several as on GitHub? The mock shows one | One. Several mean a status per board and a page to choose; it can be added when a team asks |
| Q2 | Should comments and reviews written in Egret also appear on GitHub in the first version? | No, with GitHub sync (A12). Until then the page says "Comments stay in Egret". GitHub would show them all under the token owner's name |

## 20. What was checked

**Read in code at `4f8757ce6`:** the places marked [C], among them `apply_pr`, creating and updating a change request, webhook, reviews and merge gate, the host trait, migrations 0249 to 0290, Pipelines routes and sidebar, `ChangesPage`, `ChangeRequestPage`, `GateBar`,
`ReviewsPanel`, the create dialog, the Sheets mention code. **Read at GitHub:** linking pull requests, sub-issues, branches for an issue. **The mock:** source read in full; issue, pull request, review, merge, board and milestones clicked through.

**Run:** the SQL of 4.2 on an empty Postgres 19 (PGlite, one connection) with stand-ins for the four tables it refers to: it is accepted, the wrong rows are refused and the deletes do what 4.2 and 4.4 say. Not run on Egret's own migrations, on Postgres 16, or with two writers.

**Not checked:** nothing was built or measured. Open points: GitHub's text for a revert (T5); its answer when the token's owner reviews their own pull request, and how it counts eight levels (A12); creating a branch with a
fine-grained token, and whether Studio can check out a branch made after its clone (T7); the goals of section 13 (T9).
