import { useEffect, useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import { keepPreviousData } from "@tanstack/react-query";
import dayjs from "dayjs";
import { ChevronLeft, ChevronRight, RotateCw } from "lucide-react";
import { ApiError } from "@/api/client";
import type { ExecutionDto, MetricPageDto, MetricRowDto } from "@/api/generated/model";
import { useWorkflowListExecutionMetrics } from "@/api/generated/workflow/workflow";
import { EmptyState } from "@/components/explore/EmptyState";
import { FACET_ALL, FacetSelect } from "@/components/explore/FacetSelect";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { isTerminalState } from "@/components/workflows/executionState";
import { workflowsKeys } from "@/routes/workflows/queryKeys";

// Defined locally (not imported from executionsListModel) so this detail-chunk tab does not
// statically pull the flow list's chunk, which would drag execution-detail-only modules
// (actions.ts) into the flow list's load — see scripts/assert-workflows-lazy.mjs.
const METRICS_PAGE_SIZE = 50;
const METRICS_POLL_MS = 5000;
const pageCount = (total: number) => Math.max(1, Math.ceil(total / METRICS_PAGE_SIZE));

const readError = (e: unknown) =>
  e instanceof ApiError && e.message ? `${e.message.replace(/\.+$/, "")}.` : "the request failed. Check your connection and try again.";

/**
 * The execution's Metrics tab: the metric rows its tasks emitted, server-paged.
 * Filters (`?taskId=`, `?taskRunId=`) and the page (`?page=`) live in the URL. A
 * running execution is read again every few seconds, as its tasks emit live.
 */
export default function ExecutionMetricsTab({ ws, execution }: { ws: string; execution: ExecutionDto }) {
  const [search, setSearch] = useSearchParams();
  const taskId = search.get("taskId") ?? "";
  const taskRunId = search.get("taskRunId") ?? "";
  const rawPage = Number(search.get("page") ?? "1");
  const pageNo = Number.isInteger(rawPage) && rawPage >= 1 ? rawPage : 1;

  const params = {
    ...(taskId ? { taskId } : {}),
    ...(taskRunId ? { taskRunId } : {}),
    limit: METRICS_PAGE_SIZE,
    offset: (pageNo - 1) * METRICS_PAGE_SIZE,
  };
  const live = !isTerminalState(execution.state);
  const query = useWorkflowListExecutionMetrics(ws, execution.id, params, {
    query: {
      queryKey: workflowsKeys.executionMetrics(execution.id, params),
      placeholderData: keepPreviousData,
      refetchInterval: live ? METRICS_POLL_MS : false,
      refetchIntervalInBackground: false,
    },
  });
  const page = query.data?.status === 200 ? query.data.data : undefined;

  // A `?page=` past the last page (rows were removed, or the URL was edited) reads empty: go to the last page.
  const total = page?.total ?? 0;
  const stale = page !== undefined && page.rows.length === 0 && total > 0 && pageNo > pageCount(total);
  useEffect(() => {
    if (!stale) return;
    const next = new URLSearchParams(search);
    const last = pageCount(total);
    if (last > 1) next.set("page", String(last));
    else next.delete("page");
    setSearch(next, { replace: true });
  }, [stale, total, search, setSearch]);

  const setFilter = (patch: Record<string, string>) => {
    const next = new URLSearchParams(search);
    for (const [k, v] of Object.entries(patch)) {
      if (v && v !== FACET_ALL) next.set(k, v);
      else next.delete(k);
    }
    next.delete("page");
    setSearch(next);
  };
  const setPage = (n: number) => {
    const next = new URLSearchParams(search);
    if (n > 1) next.set("page", String(n));
    else next.delete("page");
    setSearch(next);
  };

  const taskOptions = useMemo(
    () => [...new Set(execution.runs.map((r) => r.task_id))].map((v) => ({ value: v, label: v })),
    [execution.runs],
  );
  const runOptions = useMemo(
    () =>
      execution.runs.map((r) => ({
        value: r.id,
        label: `${r.task_id}${r.value ? ` (${r.value})` : ""} #${r.run_ix}`,
      })),
    [execution.runs],
  );

  if (query.isError && !page) {
    return (
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center gap-3">
          <span>The metrics could not be loaded: {readError(query.error)}</span>
          <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
            <RotateCw aria-hidden />
            Retry
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  if (!page) return <ListSkeleton cols={6} />;

  const filtering = taskId !== "" || taskRunId !== "";
  return (
    <div className="grid gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <FacetSelect label="Task" value={taskId} onChange={(v) => setFilter({ taskId: v })} options={taskOptions} />
        <FacetSelect label="Run" value={taskRunId} onChange={(v) => setFilter({ taskRunId: v })} options={runOptions} />
      </div>
      {page.rows.length === 0 ? (
        <EmptyState
          variant="dashed"
          title="No metrics"
          description={
            filtering
              ? "No metric matches this filter."
              : live
                ? "No task has emitted a metric yet. They appear here as tasks run."
                : "No task of this execution emitted a metric."
          }
          action={
            filtering ? (
              <Button variant="outline" size="sm" onClick={() => setFilter({ taskId: "", taskRunId: "" })}>
                Clear filters
              </Button>
            ) : undefined
          }
        />
      ) : (
        <MetricsTable rows={page.rows} />
      )}
      <Pager page={page} pageNo={pageNo} setPage={setPage} />
    </div>
  );
}

function MetricsTable({ rows }: { rows: MetricRowDto[] }) {
  return (
    <Table data-testid="metrics-table">
      <TableHeader>
        <TableRow>
          <TableHead>Task</TableHead>
          <TableHead>Name</TableHead>
          <TableHead>Type</TableHead>
          <TableHead className="text-right">Value</TableHead>
          <TableHead>Tags</TableHead>
          <TableHead>Timestamp</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((m) => (
          <TableRow key={m.id} data-testid="metric-row">
            <TableCell className="font-mono text-xs">{m.taskId}</TableCell>
            <TableCell className="font-mono text-xs">{m.name}</TableCell>
            <TableCell>
              <Badge variant="outline">{m.type}</Badge>
            </TableCell>
            <TableCell className="text-right tabular-nums">{m.value}</TableCell>
            <TableCell>
              <div className="flex flex-wrap gap-1">
                {Object.entries(m.tags ?? {}).map(([k, v]) => (
                  <Badge key={k} variant="secondary" className="font-mono text-xs">{`${k}=${v}`}</Badge>
                ))}
              </div>
            </TableCell>
            <TableCell className="tabular-nums">{dayjs(m.timestamp).format("YYYY-MM-DD HH:mm:ss")}</TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}

function Pager({ page, pageNo, setPage }: { page: MetricPageDto; pageNo: number; setPage: (n: number) => void }) {
  const pages = pageCount(page.total);
  if (pages <= 1 && pageNo <= 1) return null;
  const first = (pageNo - 1) * METRICS_PAGE_SIZE + 1;
  const last = first + page.rows.length - 1;
  return (
    <div data-testid="metrics-pager" className="text-sm text-muted-foreground">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="tabular-nums">{`Showing ${first}–${last} of ${page.total}`}</span>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" disabled={pageNo <= 1} onClick={() => setPage(pageNo - 1)}>
            <ChevronLeft aria-hidden />
            Previous
          </Button>
          <span className="tabular-nums">{`Page ${pageNo} of ${pages}`}</span>
          <Button variant="outline" size="sm" disabled={pageNo >= pages} onClick={() => setPage(pageNo + 1)}>
            Next
            <ChevronRight aria-hidden />
          </Button>
        </div>
      </div>
    </div>
  );
}
