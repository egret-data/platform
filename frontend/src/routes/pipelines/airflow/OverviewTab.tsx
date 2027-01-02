import { Link } from "react-router-dom";
import { StatusBadge } from "@/components/ui/status-badge";
import { releasePath, runPath } from "./airflowPaths";
import type { AirflowPipelineDetail } from "./airflowRunTypes";
import { FailureBox } from "./FailureBox";
import { runState } from "./runStates";
import { dayTime } from "./runTexts";

export function OverviewTab({ ws, detail }: { ws: string; detail: AirflowPipelineDetail }) {
  const { pipeline, last_failure: last, failing_tests: tests, alerts } = detail;
  const shown = last ? runState(last.run) : null;
  return (
    <div className="max-w-3xl space-y-5 text-sm">
      {detail.description ? <p className="break-words">{detail.description}</p> : null}
      <dl className="grid grid-cols-[8rem_1fr] gap-y-1">
        <dt className="text-muted-foreground">Schedule</dt>
        <dd>{pipeline.schedule ?? "No schedule"}</dd>
        <dt className="text-muted-foreground">Release</dt>
        <dd>
          {pipeline.release ? (
            <Link className="font-medium hover:underline" to={releasePath(ws, pipeline.project.id, pipeline.release.id)}>
              {pipeline.release.label}
            </Link>
          ) : "—"}
        </dd>
      </dl>
      <section aria-label="Last failure" className="space-y-2">
        <h2 className="text-base font-semibold">Last failure</h2>
        {last && shown ? (
          <>
            <p className="flex items-center gap-2">
              <Link className="font-medium tabular-nums hover:underline" to={runPath(ws, last.run.id)}>{dayTime(last.run.run_after)}</Link>
              <StatusBadge tone={shown.tone} icon={shown.icon}>{shown.label}</StatusBadge>
            </p>
            <FailureBox failure={last.failure} long />
          </>
        ) : <p className="text-muted-foreground">No run has failed.</p>}
      </section>
      {tests ? (
        <section className="space-y-1">
          <h2 className="text-base font-semibold">Tests that fail now</h2>
          {tests.length === 0 ? <p className="text-muted-foreground">None.</p> : (
            <ul>
              {tests.map((t) => (
                <li key={t.unique_id} className="break-all">
                  <span className="font-mono">{t.name}</span>
                  <span className="text-muted-foreground">{` · ${t.failures} failing since ${dayTime(t.since)}`}</span>
                </li>
              ))}
            </ul>
          )}
        </section>
      ) : null}
      {alerts ? (
        <section className="space-y-1">
          <h2 className="text-base font-semibold">Who is told</h2>
          {alerts.length === 0 ? <p className="text-muted-foreground">Nobody.</p> : (
            <ul>{alerts.map((a) => <li key={a.id}>{a.name}</li>)}</ul>
          )}
        </section>
      ) : null}
    </div>
  );
}
