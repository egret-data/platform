# Airflow A3: screens

> Design: `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md`, sections 5, 8 and 9 (tasks 18 and 19). The
> owner approved the clickable mock v1 on 2027-01-02: layout, words and order follow it; the existing components of the
> product replace its own. Tests first: red, then green, commit.

**Needs:** the contract of task 1 (`openapi.json` and the generated client). No type is written by hand.
**Hidden until released:** the menu entry and the routes show only with `airflow:read`; while `options.configured` is
false the list shows what the operator has to set and no create button.

## Task 18: list, create, instance (Egret Frontend, branch `feat/airflow-a3-screens`)

**Files.** Create `frontend/src/routes/control-plane/airflow/{AirflowInstances,CreateInstanceDialog,AirflowInstance,CreationSteps,BlockedBox,IsolationChecks,DeleteInstanceDialog}.tsx`,
`airflowQueries.ts`, `airflowTexts.ts`, their `__tests__`, `frontend/tests/e2e/airflow-mock.spec.ts`.
Change the sidebar (after Engines, `airflow:read`) and the route table.

- [ ] **List.** Name, workspace, used for, status, version, age; loading, error with retry, empty, not configured. A
  workspace that is deleted shows its kept name.
- [ ] **Create.** Workspace, production or non-production, tasks at the same time (1 to the limit of `options`),
  namespace chosen from the free ones. A tier that is taken is refused before sending, and the server's `409` is shown
  at its field. No free namespace: the Helm value is named. Without `airflow:manage`: no button.
- [ ] **Instance.** One header for every phase; the phases up to `starting` show as "Being created" with the steps and
  the time; `stopping` and `deleting` as such; `degraded` names the component that is not ready.
  - Reads again every 3 s while something changes, every 30 s otherwise, not while the tab is hidden, and stops on 404.
  - `blocked`: one box with what failed, why it matters, the exact command or value with **Copy**, **Try again**. Every
    reason of section 8 has its text in `airflowTexts.ts`; a reason the screen does not know shows a general text.
  - Checks: passed with its time, failed, not checked. "Not checked" is not shown as passed, by word and icon.
  - Stop says that schedules do not run; start, **Check now**; buttons are disabled while their request runs.
- [ ] **Delete.** Names the mapped environments; history and logs are kept unless the box is ticked and the name typed
  exactly; `cluster_already_removed` is asked for only when the server says the namespace is gone.
- [ ] Everything from the server is plain text. No terminal, no component logs.

**Edge cases:** a phase that jumps back (blocked, then creating); two tabs, one deletes; `409 airflow_busy`; a name of 40
characters at 390 px; rights taken away while the page is open.

## Task 19: workspace settings (Egret Frontend, same branch, own commit)

- [ ] `Airflow` in the workspace's settings: environments with their instance and state; choosing one maps, "Not
  connected" unmaps. Only instances of the fitting tier are offered. Without `dbt:environment:manage`: read only.
  Without an instance: "No Airflow instance yet", with a create link only for those who may.
- [ ] Deleting or changing a mapped environment shows the server's `409 airflow_environment_mapped` with the way out.

## Done

Vitest of the new files, the mock spec in light, dark and 390 px, keyboard and focus (dialogs, tabs, copy), `tsc`,
eslint, the bundle checks. Docs page and pictures come with task 20, on a real server. Egret QA reviews.
**Clean-up:** dev servers, browsers, copied `node_modules`, test output, by the bot; worktree by the Lead after the merge.
