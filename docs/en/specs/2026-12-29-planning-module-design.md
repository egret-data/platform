# Planning: one place for the work of a data team

- Status: **withdrawn by the owner on 2026-12-29 at 21:56. Do not build from this document.** Planning covers dbt and Airflow work only, as in
  [Slice A10](2026-12-25-airflow-a10-planning-design.md); a module for all of Egret is too complex. It was approved earlier the same day.
- Date: 2026-12-29
- Changes: [Slice A10](2026-12-25-airflow-a10-planning-design.md). What this document does not mention stays as approved there.
- Code read at: `4f8757ce6` (`origin/main`)
- Implementation begins after co-editing of Egret Sheets is finished.

**Evidence marks** as in A10: [C] read in code, [A] assumption to check at the task named. Everything else is a decision made here.

---

## 1. What changes and why

A10 put epics, issues and tasks inside the Pipelines area, for dbt and Airflow work. A data team also builds datasets,
charts, dashboards, sheets, APIs and data apps, and a workspace without ETL has no Pipelines area at all. Planning therefore
becomes a module of its own, and an item can name anything the team builds.

| | A10 | Now |
|---|---|---|
| Place | A heading in Pipelines, `/pipelines/:workspace/plan` | An area of its own, `/plan/:workspace`, beside Explore and Pipelines |
| Switch | Feature `dbt`, off by default | Feature `plan`, on by default |
| Permissions | `dbt:plan:read`, `dbt:plan:write` | `plan:read`, `plan:write`, `plan:manage` |
| Code | A module in `egret-dbt` | Crates `egret-plan` and `egret-plan-api` |
| Tables | `dbt.plan_*` | Schema `plan` |
| API | `/api/ws/{workspace}/dbt/plan` | `/api/ws/{workspace}/plan` |
| An item is delivered by | Change requests | Change requests **and objects** (section 3) |
| Review | Of a change request, on the Git host | Also "Ask for a review" of an object (section 5) |

**Unchanged:** the three levels and their rules, `EG-12`, the statuses, board, lists, my work, comments, mentions, mail without titles, labels,
the delivery stage of code (A10 section 6), Start work, the limits, keyboard and accessibility rules, preparation for GitHub sync (A12).

**The rule that keeps it small: planning is never required.** Nobody needs an item to make a chart. No screen outside the
area asks for one. With the feature off nothing of it is visible.

## 2. User stories that are new

| Role | Story |
|---|---|
| Analyst | From the issue "Revenue dashboard" I press Create, choose Dashboard, and what I save is attached to the issue |
| Analyst | On a dashboard I see which issue it was made for, and open it |
| Team lead | An epic shows everything it delivers: 2 models in production, 1 dataset, 1 dashboard, an API that does not exist yet |
| Team lead | I ask a colleague to look at a dashboard before I tell the business about it |
| Reviewer | "My work" lists what waits for my review. I answer "Looks good" or "Needs changes" with a comment |
| Workspace without ETL | I plan and follow dashboards. I never see the words release, stage or change request |

---

## 3. Deliverables

A **deliverable** is something an item produces. It is one of:

- a **change request** in a dbt project, exactly as in A10;
- an **object** of Egret that exists;
- a **planned object**: a kind and a short note, for something not made yet, for example "API: orders by day".

### 3.1 Kinds

| Kind | Identity | Progress comes from |
|---|---|---|
| `dataset`, `chart`, `dashboard`, `saved_query`, `sheet`, `app`, `data_api_endpoint`, `schedule` (alert or report) | object id; the spelling is the one of `ObjectKind` [C, `egret-perm-ir/src/egret_object.rs`] | the person: status of the item |
| `dbt_model` | dbt project and `unique_id` | the change requests of the item |
| `pipeline` | dbt project and name; an Airflow DAG once A3 exists | the change requests of the item |

Folders are not deliverables. Flows of the old workflow engine are not either: that engine is being removed.

**Why objects have no stage.** A dashboard has no draft beside the version in use and no environments: what is saved is live.
"In production" would only repeat "exists". For objects Egret shows facts instead: exists, planned, in the trash, last changed.
An item with only objects shows no stage; its status is enough. An item with both shows the stage of its code.

### 3.2 Rules

- Issues and tasks have deliverables. An epic shows those of its children, grouped by kind; it has none of its own.
- At most 50 objects per item, and one object may serve up to 50 items.
- The same object twice on one item is one link.
- Creating or linking an object from an item moves the item to `in_progress` if it is before it. Nothing else about an object changes a
  status: a saved chart does not mean the work is done.
- Marking an item done with planned objects left is allowed; the page says "1 planned object does not exist yet".
- An object in the trash keeps its link and says so. After it is deleted for good the link says "Deleted" with the kind only.
- Renaming an object needs nothing: names are read when shown and never stored with the link.

### 3.3 Creating from an item

"Create" on an item offers the kinds the person may create in this workspace. It opens **the existing screen** of that kind with
`?for=EG-12`. The screen shows one line, "For EG-12 Revenue dashboard", with a cross to drop it. After the first successful save the browser
adds the link. If only the link fails, the object stays saved and the line offers Retry.

The create APIs of the eight modules are not changed, so a fault in planning can never stop somebody from saving a chart. The price
is that closing the browser between the two requests loses the link; the object is there and can be linked by hand.

A planned object is replaced by the real one when it is created from its row.

### 3.4 On the object's page

A small "Work" entry in the existing details panel or menu of each object: the items it serves, with status, and "Link to an item".
It needs `plan:read`; without it, or with the feature off, it is absent and no request is made. The entry loads after the page and an error in
it never affects the page. Lists of objects get no new column.

---

## 4. Access

| Permission | Default roles | Allows |
|---|---|---|
| `plan:read` | workspace editor and admin | See items, comments, labels |
| `plan:write` | workspace editor and admin | Create, edit, comment, link, ask for and give a review |
| `plan:manage` | workspace admin | Delete items and comments of others |

As decided for A10, viewers have none of them by default; an administrator can give them.

**A link gives no access and tells nothing.**

- To link an object a person needs `plan:write` and read access to the object. An unknown object and one they may not read get
  the same answer, 404.
- For each reader the server asks the existing access check for each object (`require_object` semantics, through `Pdp::probe` [C,
  `egret-core/src/authz.rs`]). What the reader may not see is not in the answer: neither name nor kind nor link, only
  a number: "2 more you cannot see". Folder shares, Blocks and object shares count as they do on the object itself.
- A module that is switched off counts as "cannot see".
- Planned objects have a note typed by a colleague. They are plan text, visible to every plan reader, like a description.
- Text in titles, descriptions and comments is visible to every plan reader. The New dialog says once: "Everyone who can read plans
  can read this."
- Change requests, environments, releases and designs follow A10 section 8 with their `dbt:*` permissions.
- Links are not an input of any access decision, and no gate reads them.

---

## 5. Ask for a review

On an issue or a task: choose a person and, optionally, one of its objects. The person gets a notice and a row in My work.

| State | Meaning |
|---|---|
| `requested` | Waits |
| `approved` | "Looks good" |
| `changes_requested` | "Needs changes", a comment is required |
| `withdrawn` | The person who asked took it back |

- **It blocks nothing.** An object can be saved, shared and published at any time, with or without a review. The page says
  "Reviewed by Lan", never "Approved for production".
- If the object was changed after the answer, the row says "Changed since this review". This compares times; it does not say what changed.
- The reviewer needs `plan:write` and, if an object is named, read access to it. If they have none the person who asks is told
  "This person cannot open it", which they may know, because sharing the object shows the same.
- Nobody reviews for themselves. Asking again makes a new row; old answers stay in the history.
- Code keeps its review where it is: in the change request, and approval of deployments in their gate. This review is not offered for them.

**Left for later, on purpose:** a rule that an object may only be published after approval. It needs a draft beside the live version
for dashboards, charts, datasets, APIs and apps, and none of them has one today. The review rows made now would be its input.

---

## 6. Data model

Tables of A10 section 4 move to schema `plan` and lose the prefix: `plan.items`, `plan.counters`, `plan.assignees`, `plan.labels`,
`plan.item_labels`, `plan.item_changes`, `plan.comments`, `plan.notices`. `release_contents` and `change_request_reverts` stay in schema `dbt`:
they describe releases and changes, and are useful without planning.

`items.project_id` is renamed `dbt_project_id`, so that nobody takes it for a "project" of planning. It stays optional and appears only where the `dbt`
feature is on. **There is no separate "project" level:** an epic is the group of work, labels cut across.

```sql
CREATE TABLE plan.item_objects (
  id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id  uuid NOT NULL,
  item_id       uuid NOT NULL,
  kind          text NOT NULL,                 -- checked against the registry in code, not by a CHECK
  object_id     uuid,                          -- objects of Egret
  dbt_project_id uuid REFERENCES dbt.projects(id) ON DELETE CASCADE,
  dbt_name      text CHECK (char_length(dbt_name) <= 500),  -- unique_id of a model, name of a pipeline
  note          text CHECK (char_length(note) <= 200),      -- planned objects only
  created_by    uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY (item_id, workspace_id) REFERENCES plan.items (id, workspace_id) ON DELETE CASCADE,
  CHECK ((object_id IS NOT NULL)::int + (dbt_name IS NOT NULL)::int + (note IS NOT NULL)::int = 1),
  CHECK ((dbt_name IS NULL) = (dbt_project_id IS NULL))
);
-- unique (item_id, kind, object_id) and (item_id, kind, dbt_project_id, dbt_name), each where not null
-- index (workspace_id, kind, object_id) for the object's page

CREATE TABLE plan.reviews (
  id, workspace_id, item_id,
  item_object_id uuid REFERENCES plan.item_objects(id) ON DELETE SET NULL,
  reviewer, requested_by,                      -- users, different persons
  state        text NOT NULL DEFAULT 'requested',
  body_md      text CHECK (char_length(body_md) <= 10000),
  requested_at, decided_at
);
```

There is no foreign key from `object_id` to the eight object tables. A link to an object that was deleted for good stays and shows "Deleted".
`plan.notices.kind` gets `review_requested` and `review_answered`.

## 7. How the code is cut

`egret-plan` knows no other module. The others register with it at start, in `egret-bin`, in the way ports are wired today.

```rust
// egret-plan-api
#[async_trait]
pub trait PlanTargets: Send + Sync {
    fn kinds(&self) -> &'static [TargetKind];
    /// Answers in the order of `refs`. `Hidden` for: unknown, no access, module off. Never says which.
    async fn describe(&self, ctx: &WorkspaceContext, refs: &[TargetRef]) -> Result<Vec<Target>>;
    async fn search(&self, ctx: &WorkspaceContext, kind: TargetKind, q: &str, limit: u8) -> Result<Vec<Target>>;
}
pub enum Target { Visible { name: String, href: String, updated_at: DateTime<Utc>, in_trash: bool }, Deleted, Hidden }
```

- `Deleted` is only answered to somebody who could read every object of that kind (a workspace admin). Others get `Hidden`.
- `egret-bi`, `egret-sheets`, `egret-apps`, `egret-dataapi`, `egret-automation` and `egret-dbt` each implement it with their own store and access check.
- Changes of dbt reach planning through a second port, `PlanChanges::apply(tx, event)`, called inside `change_store::apply_pr`, so the
  status moves in the same transaction as A10 section 5 asks. With `plan` off the call does nothing.
- A new kind of object later means one implementation of the trait, and no change in planning.

## 8. API changes against A10 section 9

Base `/api/ws/{workspace}/plan`, tag `plan`, types prefixed `Plan`. Endpoints 1 to 21 keep their form.

| Method and path | Request | Response |
|---|---|---|
| `GET items/{n}/objects` | | 200 `{ objects: PlanObject[], hidden: int }` |
| `POST items/{n}/objects` | `{kind, object_id}` or `{kind, dbt_project_id, dbt_name}` or `{kind, note}` | 201 `PlanObject`; the same link again 200 |
| `PATCH items/{n}/objects/{id}` | the first two forms: a planned object becomes a real one; or `{note}` | 200 `PlanObject` |
| `DELETE items/{n}/objects/{id}` | | 204 |
| `GET targets` | `kind`, `q` | 200, at most 20, only what the reader may read |
| `GET for-object` | `kind`, `object_id` or the dbt pair | 200 `{ items: ItemRef[], can_link: bool }`; 404 if the object is hidden |
| `POST items/{n}/reviews` | `{reviewer, item_object_id?}` | 201 `Review` |
| `POST reviews/{id}/answer` | `{state, body_md?}` | 200 `Review`; the reviewer only |
| `DELETE reviews/{id}` | | 204, withdrawn; the person who asked, or `plan:manage` |

`PlanObject { id, kind, state: "exists"|"planned"|"trash"|"deleted", name | null, note | null, href | null, updated_at | null }`.
`Item` gets `objects_count: int` (all links, also hidden ones) and `stage` is null when it has no change requests and no dbt project.
`ItemDetail` gets `reviews: Review[]`. `MyWork.reviews` holds both kinds of review.

New errors: 422 `plan_object_not_found` (unknown or hidden), 409 `plan_objects_limit`, 422 `plan_reviewer_not_allowed`, 409 `plan_review_closed`.
New audit actions: `plan_item:link_object|unlink_object`, `plan_review:request|answer|withdraw`, with kind and ids, without names. The others lose the `dbt_` prefix.

## 9. Screens

The area switch shows **Plan** with the feature on and `plan:read`. Its side menu: My work, Board, Issues, Epics, Labels. Pipelines keeps
Designs, and its Home keeps the card with my first five items.

- **Item page, main column:** "Deliverables" replaces "Linked changes". One list: objects first, then change requests, then planned ones. Each row: icon and
  name of the kind, name, one fact ("changed 2 hours ago", "in the trash", "In review"). Buttons **Create** and **Link existing**; the picker searches one kind at a time.
- **Side column:** stage and environments only with change requests; Reviews with "Ask for a review".
- **Epic page:** "Delivers", counts by kind, each opens the list below it.
- **Cards and tables:** a number with an icon for deliverables, no names, so lists need no access check per object.
- **Filter:** `delivers=<kind>`. It counts links only and is offered to every plan reader.
- **Words.** Without the `dbt` feature the area never shows change request, stage, environment or branch.
- **Empty workspace:** "Plan your first piece of work", one field, as in A10.

A clickable mock of the board, the item page and "Create from an item" was shown to the owner and **approved on 2026-12-29**. The screens follow it.

## 10. Performance and failure

- Lists, board and My work read no object. Only the item page and the epic page describe objects: at most 50, and 200 on an epic, the rest behind "Show more".
- One `describe` call per kind, side by side, 2 seconds each. A module that fails gives "Could not load dashboards", with Retry; the page works.
- The access check has no form for many objects at once [C], so 50 objects are 50 checks. P4 measures it. Target for the item page 300 ms at the 95th percentile [A];
  if it is missed, `Pdp` gets a call for many objects, which other lists can use too.

## 11. Tests that must exist

1. A reader without access to a linked dashboard: its name, kind and id are nowhere in any answer, activity entry, notice, mail or audit row they can read.
2. Access taken away after linking; a Block on the folder; the module switched off; each at once, without a cache.
3. `for-object`, `POST objects` and the reviewer check answer the same for unknown and hidden objects.
4. Every kind of `ObjectKind` is either registered or on a written list of exceptions, so a new kind cannot be forgotten.
5. Workspace isolation for each endpoint, as in A10.
6. A failed link after a save: the object is saved, Retry works, nothing is made twice.
7. With `plan` off: no route, no request from an object's page, `apply_pr` behaves byte for byte as before.
8. A workspace without `dbt`: the journey epic, issue, Create dashboard, review, done, with no word of section 9 "Words".

## 12. Order of work

| Task | Content | Needs |
|---|---|---|
| **P0** | Clickable mock for the owner. **Done: approved on 2026-12-29** | This document |
| **P1** | Schema, permissions, feature, crates, contract with routes answering 501 | Co-editing finished |
| **P2** | Items, labels, people, board, my work (A10 T2) | P1 |
| **P3** | Screens (A10 T4) in the new area | P1, P0 |
| **P4** | Objects: links, registry with all kinds, Create from an item, "Work" on object pages | P2 |
| **P5** | Comments, mentions, notices (A10 T6) and reviews | P2 |
| **P6** | Change requests and status (A10 T3) | P2 |
| **P7** | Release contents and stage (A10 T5) | P6 |
| **P8** | Start work and the pages of changes, deployments, designs (A10 T7, T8) | P3, P6 |
| **P9** | Measurements, both journeys as browser tests, docs, screenshots | all |

**P1 to P5 are useful alone and need neither dbt nor Airflow.** They touch other crates than the Airflow slices, so they can run beside them. P4 is the
only task that touches many modules; it goes one module at a time, BI first.

The plan for A10 T1 to T4 (`docs/plan-airflow-a10`) is written again as P1 to P3 after approval. Its analysis of numbers under load, level keys and
parsing stays valid.

## 13. Left out

As A10 section 15.2: sprints, estimates, time tracking, Gantt or burndown, custom fields, custom statuses or workflows, dependencies between items, bulk edit.
New to the list: publishing only after approval (section 5), links to tables and columns of the catalog, requests from people without `plan:write` (an intake form),
suggesting links from lineage, templates for items.

## 14. Decisions for the owner

| # | Question | Default |
|---|---|---|
| D1 | On by default in every workspace? | Yes. It needs no setup, and an administrator can switch it off |
| D2 | May viewers read plans? | No, as decided for A10; an administrator can give them the permission |
| D3 | May a review block publishing? | No, not in this version |
| D4 | Does an object with nobody's access show its kind? | No, only "2 more you cannot see" |
| D5 | When is it built? | P1 to P5 right after co-editing, beside Airflow; P6 to P8 with the Airflow programme |

## 15. What was checked

**Read in code:** the kinds of `ObjectKind`, the features and their defaults, the access check, the side menus, dbt permissions, dependencies of
`egret-dbt`, the last migration (`0319`), soft delete of the object tables.

**Not checked:** nothing was built or measured. Where each create screen can take `?for=` and report its first save (P4) [A]; how each module's search applies access (P4) [A];
whether every object table has a usable `updated_at` (P4) [A].
