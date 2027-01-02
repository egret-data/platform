import { Link } from "react-router-dom";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { runPath, taskPath } from "./airflowPaths";
import type { AirflowGridRun, AirflowRunSummary } from "./airflowRunTypes";
import { FailureBox } from "./FailureBox";
import { runState } from "./runStates";
import { dayTime, duration } from "./runTexts";

const KIND = new Map<AirflowRunSummary["kind"], string>([
  ["scheduled", "Scheduled run"], ["manual", "Manual run"], ["pipeline", "Started by a pipeline"],
  ["data", "Run on new data"], ["backfill", "Backfill run"],
]);

/** The chosen run of the grid. Stop run comes with the run page; until then there is no button. */
export function RunSummaryCard({ ws, chosen }: { ws: string; chosen: AirflowGridRun }) {
  const { run, failure } = chosen;
  const shown = runState(run);
  const facts = [
    KIND.get(run.kind) ?? "Run",
    run.duration_s === null ? null : duration(run.duration_s),
    run.release ? `release ${run.release.label}` : null,
    run.is_try ? "Try" : null,
  ].filter(Boolean);
  const task = failure?.task;
  return (
    <section aria-label="Chosen run" className="space-y-3 rounded-md border p-4 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-base font-semibold tabular-nums">{dayTime(run.run_after)}</h2>
        <StatusBadge tone={shown.tone} icon={shown.icon}>{shown.label}</StatusBadge>
      </div>
      <p className="text-muted-foreground">{facts.join(" · ")}</p>
      {failure ? <FailureBox failure={failure} /> : null}
      <div className="flex flex-wrap gap-2">
        <Button asChild size="sm"><Link to={runPath(ws, run.id)}>Open run</Link></Button>
        {task ? (
          <Button asChild size="sm" variant="outline">
            <Link to={taskPath(ws, run.id, task.task_id, { index: task.map_index >= 0 ? task.map_index : undefined, tab: "log" })}>
              Open log
            </Link>
          </Button>
        ) : null}
      </div>
    </section>
  );
}
