# Workflow metrics UI — package #15c Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** egret's React frontend for metrics: an execution **Metrics tab** (a run's metric rows table) and a flow **Metrics tab** (an echarts line chart of aggregated metrics over a time window, with metric/task/aggregation/window controls), consuming #15b's read API.

**Architecture:** Thin react-query data over the already-generated orval client; an `ExecutionMetricsTab` (hand-paged `ui/table`, mirroring `ExecutionsList`) and a `FlowMetricsTab` (controls + an echarts line via `EChartsRenderer` + `buildCartesianOption`, mirroring `FunnelChart`), each registered in its detail-page tab list, each Vitest-tested. Frontend only.

**Tech Stack:** React 19, Vite, TypeScript, `@tanstack/react-query`, echarts (via the repo's `EChartsRenderer` wrapper), orval, shadcn. Follows the repo's workflow-component conventions.

> **Task 0 reconciliation (2026-11-30, measured against the #15b-merged branch — see `.superpowers/sdd/2026-11-30-workflow-metrics-ui/measurement.md`):** #15b is MERGED (PR #927); its routes/DTOs are on this branch and the orval client is ALREADY generated + committed, so `npm run gen:api` is a clean no-op. The original plan assumed several things the repo does NOT have — this plan is corrected for the repo as it is:
> - **No i18n.** No i18next, no `t()`, no keys file, no missing-keys check. Every workflow component uses hard-coded sentence-case English literals. The metrics tabs do the same. (The original "i18n" task is dropped.)
> - **Commands:** `npm run typecheck` (tsc --noEmit), `npm run test` (vitest run), `npm run lint` (eslint + lint-legacy). There is NO `check:types` / `test:unit` script. Lazy-chunk guard: `npm run build && npm run test:bundle:workflows`.
> - **Test attribute is `data-testid`**, not `data-test`.
> - **No shared `@tanstack/react-table` paged component.** The server-paged precedent is the hand-rolled Previous/Next footer in `routes/workflows/ExecutionsList.tsx` over `components/ui/table.tsx`. Mirror it.
> - **Tests mount the real component through the real orval hooks over a stubbed `fetch`** (`FakeWorkflowServer` / `FileServer`), NOT by mocking the hook. The chart is tested by mocking the `EChartsRenderer` module (the `FunnelChart.test.tsx` precedent).
> - **Chart:** use `EChartsRenderer` + `buildCartesianOption` (mirror `FunnelChart`/`MapChart`), NOT `ChartRenderer` (that is the dataset-query viz router).
> - **Flow metric routes key on (namespace, flow key)** — pass `namespace` + `flowKey` (`FlowDto.flow_id`), never the flow uuid.
> - **No range-picker component** — use two `DateTimePicker`s (start/end), `dayjs(x).toISOString()` for the RFC-3339 params.

## Global Constraints

- **Frontend only** — no backend/Rust change. Everything is under `frontend/`.
- **Base:** this worktree is rebased onto #15b-merged `main` (`9705c7f5c`); BASE = `f3c5cb9a2`. The orval client is already generated + committed; do not hand-edit generated files.
- **No i18n** — hard-coded sentence-case English literals, like every sibling workflow component. Errors end once with a period (use the `readError` pattern). No keys file, no `t()`.
- **Follow the repo's workflow-component conventions** (measurement.md): shadcn + the existing `ui/*` and `explore/*` primitives (`EmptyState`, `ListSkeleton`/`ListStates`, `Alert`+Retry, `FacetSelect`, `Select`, `DateTimePicker`); loading/empty/error states on every async surface (error BEFORE data — FE-STATE-1); `data-testid` selectors; a Vitest test per component mirroring the sibling `__tests__/`.
- **API client:** use the **orval-generated** hooks/types (already committed), never a hand-written fetch. Read the `{data, status}` wrapper as `query.data?.status === 200 ? query.data.data : undefined`.
- Conventional Commits; `Closes #N` only in the PR description (no GitHub issue — omit, as #922–#927 did). Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets/scratch.
- **Subagent git is blocked here** (rtk-hook + worktree guard): implementers do NOT run `git` — they leave changes in the working tree and report the exact stage-by-path list + commit message; the CONTROLLER commits with `/usr/bin/git`.
- **Gates before push (from `frontend/`), read the real output not a tail'd exit code:** `npm run typecheck`, `npm run lint`, `npm run test` (or a scoped `npx vitest run <paths>` per task), and `npm run gen:api` must leave the tree clean. Before the final PR: `npm run build && npm run test:bundle:workflows` (lazy-chunk guard). No `timeout` (not on macOS).
- **Lazy-chunk guard:** do NOT statically import the new tabs from anything in the entry graph. Importing them inside `FlowDetail`/`ExecutionDetail` (themselves lazy splits) is fine. echarts is already in the Workflows chunk via charts.
- **Docs:** this is a user-visible UI change → owed bilingual docs in `egret-data/docs` (Platform section) + refreshed screenshots + the PR-template Docs box. (Tracked as combined-docs debt with #13…#16 per the programme; note it in the PR.)
- Census/backend gates are untouched (no Rust change).

---

## File Structure

- `frontend/src/routes/workflows/queryKeys.ts` *(modify)* — add metric query keys to `workflowsKeys`.
- `frontend/src/components/workflows/executions/metrics/ExecutionMetricsTab.tsx` *(new)* + `__tests__/ExecutionMetricsTab.test.tsx`.
- `frontend/src/components/workflows/metrics/FlowMetricsTab.tsx` *(new)* + `__tests__/FlowMetricsTab.test.tsx` (the repo has no `workflows/flows/` subdir; flow-scoped components that aren't execution/trigger specific live under `components/workflows/metrics/`).
- `frontend/src/components/workflows/metrics/__tests__/renderMetricsTab.tsx` *(new, optional)* — a render helper modelled on `triggers/__tests__/renderTriggersTab.tsx`.
- `frontend/src/routes/workflows/ExecutionDetail.tsx` *(modify)* — `EXECUTION_TABS` + `TabsTrigger`/`TabsContent` + import; fix the "minus Metrics" doc comment.
- `frontend/src/routes/workflows/FlowDetail.tsx` *(modify)* — `FLOW_TABS` + `TabsTrigger`/`TabsContent` + import; update the tabs doc comment.
- `frontend/src/routes/workflows/__tests__/fakeWorkflowServer.ts` *(modify)* — add the metric GET routes so full-route renders don't 404.

---

## Task 0: Load-bearing measurement — COMPLETE

Done; see `.superpowers/sdd/2026-11-30-workflow-metrics-ui/measurement.md`. BASE = `f3c5cb9a2`. gen:api is a clean no-op; generated hook/type names, the two tab seams, the chart seam, the test-stub pattern, the pager precedent, and the exact gate commands are all pinned there. The reconciliation box above folds its divergences into this plan.

---

## Task 1: Metric query keys + thin data hooks

**Files:** `frontend/src/routes/workflows/queryKeys.ts` (modify); optionally `frontend/src/components/workflows/metrics/useMetrics.ts` (new, thin wrappers).

The orval client is already generated and committed. This task adds the query-key entries the tabs use and (only if it improves ergonomics) thin wrappers that apply the defaults.

- [ ] **Step 1: Verify the client is current.** From `frontend/`, run `npm run gen:api`; confirm `git status --short` is clean (no diff). If it produces a diff, STOP and report — the committed client is stale.
- [ ] **Step 2: Add query keys** to `workflowsKeys` in `queryKeys.ts`, following the file's doc-comment rule (ws must appear in any key not unique by uuid):
  - `executionMetrics(id: string, params: WorkflowListExecutionMetricsParams) => ["workflows","execution",id,"metrics",params]`
  - `flowMetricNames(ws, ns, flow) => ["workflows","ws",ws,"metrics",ns,flow,"names"]`
  - `taskMetricNames(ws, ns, flow, taskId) => ["workflows","ws",ws,"metrics",ns,flow,"names",taskId]`
  - `tasksWithMetrics(ws, ns, flow) => ["workflows","ws",ws,"metrics",ns,flow,"tasks"]`
  - `flowMetricAggregate(ws, ns, flow, metric, params) => ["workflows","ws",ws,"metrics",ns,flow,"agg",metric,params]`
  - `taskMetricAggregate(ws, ns, flow, taskId, metric, params) => ["workflows","ws",ws,"metrics",ns,flow,"agg",taskId,metric,params]`
- [ ] **Step 3: (Optional) thin hooks.** Only if it reduces duplication across the two tabs, add `useMetrics.ts` wrappers that call the generated hooks with `query: { queryKey: workflowsKeys.… , placeholderData: keepPreviousData }` and apply the default window/aggregation. If the generated hooks + inline keys read cleanly, skip this and note it in the report.
- [ ] **Step 4: Typecheck.** `npm run typecheck` clean.
- [ ] **Step 5: Report for commit (do NOT git).** Stage-by-path list + message `"feat(ui): metric query keys for workflow metrics tabs"` + trailer.

---

## Task 2: Execution Metrics tab

**Files:** `frontend/src/components/workflows/executions/metrics/ExecutionMetricsTab.tsx` + `__tests__/ExecutionMetricsTab.test.tsx`; `frontend/src/routes/workflows/ExecutionDetail.tsx` (register); `frontend/src/routes/workflows/__tests__/fakeWorkflowServer.ts` (serve the route).

- [ ] **Step 1: Failing test.** Mirror the fetch-stub pattern (NOT hook-mocking): render through the real hook over a stubbed `fetch`. Reuse/extend `fakeWorkflowServer.ts` to serve `GET /api/ws/{ws}/workflows/metrics/executions/{id}` returning a `MetricPageDto` with 2 `MetricRowDto` rows + `total`. Assert the tab renders a `ui/table` with header columns **task · name · type · value · tags · timestamp** and the 2 rows (`data-testid`); the pager footer shows `Showing 1–2 of N`; empty-state (`EmptyState variant="dashed"`) when `rows: []`; destructive `Alert` + Retry on a 500. (Write the test first; it fails — no component.)
- [ ] **Step 2: Run — fails.** `cd frontend && npx vitest run src/components/workflows/executions/metrics`.
- [ ] **Step 3: Implement the tab.** Default-export `function ExecutionMetricsTab({ ws, execution }: { ws: string; execution: ExecutionDto })`. Data via `useWorkflowListExecutionMetrics(ws, execution.id, { taskId, taskRunId, limit: PAGE_SIZE, offset }, { query: { queryKey: workflowsKeys.executionMetrics(execution.id, params), placeholderData: keepPreviousData } })`. Read the `{data,status}` wrapper. States in order: error-before-data (`Alert` + `readError` + Retry) → `ListSkeleton cols={6}` → `EmptyState` "No metrics" → the table. Columns task·name·type·value·tags·timestamp over `components/ui/table` primitives; render `tags` as compact `key=value` badges/text; format `timestamp` with dayjs; `type` shows counter/gauge/timer. Server-paged footer copied from `ExecutionsList.tsx` (Previous/Next, `Page x of y`, returns null if single page); filters (task / run) via `FacetSelect` driven by `execution.runs`, held in URL via `useSearchParams` (`taskRunId` = the run's `id`). Consider `refetchInterval` while `!isTerminalState(execution.state)` (running runs emit live). `data-testid` on the table + rows + pager. Register in `ExecutionDetail.tsx`: append `"metrics"` to `EXECUTION_TABS`, add the `TabsTrigger value="metrics"` after Outputs, the `TabsContent` with `<ExecutionMetricsTab ws={ws} execution={execution} />`, the static import; fix the "Kestra's minus Metrics" doc comment. Serve the route in `fakeWorkflowServer.ts` so other full-route tests don't 404.
- [ ] **Step 4: Run — passes.** Same scoped command → PASS.
- [ ] **Step 5: Typecheck + lint + report for commit.** `npm run typecheck` + `npm run lint` clean. Stage-by-path + message `"feat(ui): execution metrics tab"` + trailer.

---

## Task 3: Flow Metrics tab (controls + echarts line)

**Files:** `frontend/src/components/workflows/metrics/FlowMetricsTab.tsx` + `__tests__/FlowMetricsTab.test.tsx` (+ optional `renderMetricsTab.tsx`); `frontend/src/routes/workflows/FlowDetail.tsx` (register); `fakeWorkflowServer.ts` (serve names/tasks/aggregate routes).

- [ ] **Step 1: Failing test.** Mock the `EChartsRenderer` module (FunnelChart precedent) to a `data-testid="echarts" data-option={JSON.stringify(...)}` stub; serve `names`, `tasks`, and `aggregates` routes via `fakeWorkflowServer`. Assert: the metric `Select` lists the names from `useWorkflowListFlowMetricNames`; choosing a metric renders the echarts stub whose parsed `data-option` has `series[0].type === "line"` and `series[0].data.length === aggregations.length`; the task `Select` (from `useWorkflowListTasksWithMetrics`) narrows metric options via `useWorkflowListTaskMetricNames`; no metric names → `EmptyState`; a 400 on aggregate → `Alert` + Retry. (Write first; fails.)
- [ ] **Step 2: Run — fails.** `cd frontend && npx vitest run src/components/workflows/metrics`.
- [ ] **Step 3: Implement the tab.** Default-export `function FlowMetricsTab({ ws, namespace, flowKey }: { ws: string; namespace: string; flowKey: string })`. Controls row: metric-name `Select` (`useWorkflowListFlowMetricNames(ws, namespace, flowKey)`, or `useWorkflowListTaskMetricNames` when a task is chosen); optional task `Select` (`useWorkflowListTasksWithMetrics`); aggregation `Select` (sum/avg/min/max, default sum); two `DateTimePicker`s (start/end, default now−30d..now), converted to RFC-3339 with `dayjs(x).toISOString()`. Chart: `const columns = [{name:"date",type:"timestamp"},{name:"value",type:"double"}]; const rows = agg.aggregations.map(a => [a.date, a.value]); const option = useMemo(() => buildCartesianOption(columns, rows, { kind:"line", xAxis:"date", yMetrics:["value"], showLegend:false, yLabel: metric }), [agg, metric]); <EChartsRenderer option={option} className="h-72 w-full" />`. Empty = names hook returns `[]` (an empty window still returns dense zero buckets, so an empty series is NOT the empty case). Error-before-data + Retry; `ListSkeleton`/loading. `data-testid` on the chart + each control. Register in `FlowDetail.tsx`: append `"metrics"` to `FLOW_TABS`, `TabsTrigger` after Triggers, `TabsContent` with `<FlowMetricsTab ws={ws} namespace={flow.namespace} flowKey={flow.flow_id} />`, the import; update the tabs doc comment. Serve the routes in `fakeWorkflowServer`.
- [ ] **Step 4: Run — passes.**
- [ ] **Step 5: Typecheck + lint + report for commit.** Message `"feat(ui): flow metrics tab with aggregation line chart"` + trailer.

---

## Task 4: Full gates + docs note

**Files:** none expected beyond any cleanup; this task is the whole-area gate run.

- [ ] **Step 1: Full gates (from `frontend/`), read the real output:**

```bash
cd frontend
npm run gen:api        # tree must stay clean
npm run typecheck
npm run lint
npm run test           # the two new tabs + no regressions
npm run build && npm run test:bundle:workflows   # lazy-chunk guard (prod build)
```

Expected: all clean/PASS. Fix any regression here (e.g. a tab accidentally pulled into the entry chunk → make the import lazy / keep it inside the lazy detail route).

- [ ] **Step 2: Report.** Confirm the gate results. Note the owed bilingual docs (egret-data/docs Platform section + screenshots) as combined-docs debt with #13…#16. If any trivial cleanup was staged, give the stage-by-path + message `"chore(ui): workflow metrics UI gate fixes"` + trailer; otherwise report "no changes".

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0 (done). §3.1 client+keys → Task 1. §3.2 execution tab → Task 2. §3.3 flow tab (controls + echarts line) → Task 3. §3.4 states/tests → folded into Tasks 2–3; the spec's i18n sub-point is void (no i18n in repo). §4 decisions D1 (echarts line → `EChartsRenderer`+`buildCartesianOption`), D2 (flow-detail tab), D3 (FE-only, orval client), D4 (stacks on #15b — done, merged), D5 (defaults now−30d/sum), D6 (repo conventions, not a non-existent i18n rulebook) → Global Constraints + tasks.

**Placeholder scan:** the FE seams are no longer guesses — they are the exact files/hooks/components/commands pinned in measurement.md and copied into the tasks above.

**Type consistency:** hooks (`useWorkflowListExecutionMetrics`, `useWorkflowListFlowMetricNames`, `useWorkflowListTaskMetricNames`, `useWorkflowListTasksWithMetrics`, `useWorkflowAggregateFlowMetric`, `useWorkflowAggregateTaskMetric`) and DTOs (`MetricPageDto.rows`, `MetricRowDto` camelCase, `MetricAggregationsDto{group_by, aggregations:[{name,value,date}]}`) are used identically across Tasks 1–3. No backend change; no census touch.
