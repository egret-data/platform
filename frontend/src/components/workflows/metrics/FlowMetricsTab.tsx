import { useMemo, useState } from "react";
import dayjs from "dayjs";
import { ChartLine, RotateCw } from "lucide-react";
import { ApiError } from "@/api/client";
import {
  useWorkflowAggregateFlowMetric,
  useWorkflowAggregateTaskMetric,
  useWorkflowListFlowMetricNames,
  useWorkflowListTaskMetricNames,
  useWorkflowListTasksWithMetrics,
} from "@/api/generated/workflow/workflow";
import { EChartsRenderer } from "@/components/chart/echarts/EChartsRenderer";
import { buildCartesianOption } from "@/components/chart/echarts/options/cartesian";
import { EmptyState } from "@/components/explore/EmptyState";
import { FACET_ALL } from "@/components/explore/FacetSelect";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { DateTimePicker } from "@/components/ui/date-time-picker";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { workflowsKeys } from "@/routes/workflows/queryKeys";

/** A failed read, in words: the server's sentence, ending once, or what to do. */
const readError = (e: unknown) =>
  e instanceof ApiError && e.message ? `${e.message.replace(/\.+$/, "")}.` : "the request failed. Check your connection and try again.";

const AGGREGATIONS = ["sum", "avg", "min", "max"] as const;
type Aggregation = (typeof AGGREGATIONS)[number];
const COLUMNS = [
  { name: "date", type: "timestamp" },
  { name: "value", type: "double" },
];

function RetryAlert({ what, error, onRetry }: { what: string; error: unknown; onRetry: () => void }) {
  return (
    <Alert variant="destructive">
      <AlertDescription className="flex flex-wrap items-center gap-3">
        <span>
          The {what} could not be loaded: {readError(error)}
        </span>
        <Button variant="outline" size="sm" onClick={onRetry}>
          <RotateCw aria-hidden />
          Retry
        </Button>
      </AlertDescription>
    </Alert>
  );
}

/**
 * The flow's Metrics tab: one metric, flow-wide or for one task, aggregated over a
 * time window into a line (the server answers dense buckets, so an empty window is a
 * flat line; "no metrics" means the flow emitted none). Metric routes key on the
 * namespace and the flow key, not the flow's uuid.
 */
export default function FlowMetricsTab({ ws, namespace, flowKey }: { ws: string; namespace: string; flowKey: string }) {
  const [task, setTask] = useState(FACET_ALL);
  const [chosen, setChosen] = useState<string | null>(null);
  const [aggregation, setAggregation] = useState<Aggregation>("sum");
  const [start, setStart] = useState<Date | null>(() => dayjs().subtract(30, "day").toDate());
  const [end, setEnd] = useState<Date | null>(() => new Date());
  const taskId = task === FACET_ALL ? null : task;

  const tasksQuery = useWorkflowListTasksWithMetrics(ws, namespace, flowKey, {
    query: { queryKey: workflowsKeys.tasksWithMetrics(ws, namespace, flowKey) },
  });
  const flowNames = useWorkflowListFlowMetricNames(ws, namespace, flowKey, {
    query: { queryKey: workflowsKeys.flowMetricNames(ws, namespace, flowKey), enabled: taskId === null },
  });
  const taskNames = useWorkflowListTaskMetricNames(ws, namespace, flowKey, taskId ?? "", {
    query: { queryKey: workflowsKeys.taskMetricNames(ws, namespace, flowKey, taskId ?? ""), enabled: taskId !== null },
  });
  const namesQuery = taskId === null ? flowNames : taskNames;
  const names = namesQuery.data?.status === 200 ? namesQuery.data.data : undefined;
  const tasks = tasksQuery.data?.status === 200 ? tasksQuery.data.data : [];
  // A metric that the chosen task does not emit falls back to the first name.
  const metric = names && chosen && names.includes(chosen) ? chosen : (names?.[0] ?? null);

  const params = {
    ...(start && { startDate: dayjs(start).toISOString() }),
    ...(end && { endDate: dayjs(end).toISOString() }),
    aggregation,
  };
  const flowAgg = useWorkflowAggregateFlowMetric(ws, namespace, flowKey, metric ?? "", params, {
    query: {
      queryKey: workflowsKeys.flowMetricAggregate(ws, namespace, flowKey, metric ?? "", params),
      enabled: metric !== null && taskId === null,
    },
  });
  const taskAgg = useWorkflowAggregateTaskMetric(ws, namespace, flowKey, taskId ?? "", metric ?? "", params, {
    query: {
      queryKey: workflowsKeys.taskMetricAggregate(ws, namespace, flowKey, taskId ?? "", metric ?? "", params),
      enabled: metric !== null && taskId !== null,
    },
  });
  const aggQuery = taskId === null ? flowAgg : taskAgg;
  const agg = aggQuery.data?.status === 200 ? aggQuery.data.data : undefined;

  const option = useMemo(
    () =>
      agg
        ? buildCartesianOption(
            COLUMNS,
            agg.aggregations.map((a) => [a.date, a.value]),
            { kind: "line", xAxis: "date", yMetrics: ["value"], showLegend: false, xScale: "timeseries", yLabel: metric ?? undefined },
          )
        : null,
    [agg, metric],
  );

  // The controls stay mounted through loading and errors, so a failed task can be switched away from.
  if (names && names.length === 0 && taskId === null && !tasksQuery.isPending && tasks.length === 0) {
    return (
      <EmptyState variant="dashed" icon={ChartLine} title="No metrics yet" description="Metrics appear here once a run of this flow emits them." />
    );
  }

  return (
    <div className="flex flex-col gap-4" data-testid="flow-metrics">
      <div className="flex flex-wrap items-center gap-3">
        <Select value={task} onValueChange={setTask} disabled={tasksQuery.isError && taskId === null}>
          <SelectTrigger
            className="h-9 w-auto min-w-32"
            aria-label="Task"
            data-testid="task-select"
            title={tasksQuery.isError ? `The task list could not be loaded: ${readError(tasksQuery.error)}` : undefined}
          >
            <span className="text-muted-foreground">Task:</span>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={FACET_ALL}>All tasks</SelectItem>
            {tasks.map((t) => (
              <SelectItem key={t} value={t}>
                {t}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={metric ?? undefined} onValueChange={setChosen} disabled={!names || names.length === 0}>
          <SelectTrigger className="h-9 w-auto min-w-40" aria-label="Metric" data-testid="metric-select">
            <span className="text-muted-foreground">Metric:</span>
            <SelectValue placeholder="None" />
          </SelectTrigger>
          <SelectContent>
            {(names ?? []).map((n) => (
              <SelectItem key={n} value={n}>
                {n}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Select value={aggregation} onValueChange={(v) => setAggregation(v as Aggregation)}>
          <SelectTrigger className="h-9 w-auto min-w-28" aria-label="Aggregation" data-testid="aggregation-select">
            <span className="text-muted-foreground">Aggregate:</span>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {AGGREGATIONS.map((a) => (
              <SelectItem key={a} value={a}>
                {a}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <DateTimePicker value={start} onChange={setStart} max={end ?? undefined} aria-label="Start" className="w-44" />
        <DateTimePicker value={end} onChange={setEnd} min={start ?? undefined} defaultTime="23:59" aria-label="End" className="w-44" />
      </div>
      {namesQuery.isError && !names ? (
        <RetryAlert what="metric names" error={namesQuery.error} onRetry={() => void namesQuery.refetch()} />
      ) : !names ? (
        <ListSkeleton cols={4} />
      ) : metric === null ? (
        <EmptyState variant="dashed" icon={ChartLine} title={taskId === null ? "No metrics yet" : "No metrics for this task"} description={taskId === null ? "Choose a task once a run emits metrics." : "Choose another task or all tasks."} />
      ) : aggQuery.isError && !agg ? (
        <RetryAlert what="metric" error={aggQuery.error} onRetry={() => void aggQuery.refetch()} />
      ) : !option ? (
        <ListSkeleton cols={4} />
      ) : (
        <div data-testid="metrics-chart">
          <EChartsRenderer option={option} className="h-72 w-full" />
        </div>
      )}
    </div>
  );
}
