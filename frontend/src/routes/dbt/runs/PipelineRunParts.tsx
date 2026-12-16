import { useState } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { RotateCcw } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { getDbtGetRunQueryKey, useDbtRerunRun } from "@/api/generated/dbt/dbt";
import type { DbtModelRunStatus, DbtRunDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { canRetryFromFailed, failedTitle, failedWhere, rerunBlockText, varsText } from "./runDetailModel";
import { dayLabel, waitingText } from "./runsModel";
import { runErrorText } from "../pipelines/stepKinds";

/** A run's error in words: a known wait.object code becomes a sentence, else the server's text remains; keeps the raw code for support. */
export function RunErrorDescription({ error }: { error: string | null | undefined }) {
  const info = runErrorText(error);
  if (!info) return null;
  return (
    <>
      <span className="break-words">{info.text}</span>
      {info.known ? <code className="ml-1 font-mono text-xs text-muted-foreground" data-testid="run-error-code">{info.code}</code> : null}
      {info.docsUrl ? (
        <>
          {" "}
          <a href={info.docsUrl} target="_blank" rel="noreferrer" className="text-xs underline underline-offset-2" data-testid="run-error-docs">
            Storage permissions for wait.object
          </a>
        </>
      ) : null}
    </>
  );
}

/** Why a waiting run has not started, in words (the pool and its place in the queue, or the asset). Not an error. */
export function WaitingNote({ run }: { run: DbtRunDto }) {
  if ((run.status !== "waiting" && run.status !== "queued") || !run.waiting) return null;
  return (
    <Alert className="mb-4" data-testid="run-waiting">
      <AlertDescription>
        {waitingText(run.waiting)}. It starts by itself when it is free. Waiting since <RelativeTime iso={run.waiting.since} />.
      </AlertDescription>
    </Alert>
  );
}

/**
 * Where a failed pipeline run broke, and what to do next. "Rerun from failed model" keeps the models
 * that finished; the server answers 409 `retry_unavailable` when it cannot (a newer release is pinned,
 * results were deleted), and then the one left is a rerun from the start.
 */
export function FailedBanner({ ws, projectId, run, runBase }: { ws: string; projectId: string; run: DbtRunDto; runBase?: string }) {
  const can = useWorkspacePermission();
  const nav = useNavigate();
  const loc = useLocation();
  const qc = useQueryClient();
  const rerun = useDbtRerunRun();
  const [needStart, setNeedStart] = useState(false);
  const [problem, setProblem] = useState("");
  if (run.status !== "error" && run.status !== "timed_out") return null;
  const f = run.failed;
  const missing = ["pipeline:manage", "dbt:job:run"].filter((k) => !can(k));
  const block = run.rerun && !run.rerun.can ? rerunBlockText(run.rerun.reason) : "";
  // Why the buttons are off, in words: a missing permission first, then what the server said.
  const why = missing.length ? `You need the ${missing.join(" and ")} permission${missing.length > 1 ? "s" : ""} to rerun.` : block;
  const off = !!why;
  const fromFailedOk = !off && !!run.rerun?.can && canRetryFromFailed(f) && !needStart;
  const showFailed = canRetryFromFailed(f);

  async function go(from: "failed" | "start") {
    setProblem("");
    try {
      const next = await rerun.mutateAsync({ workspace: ws, id: projectId, run: run.id, data: { from } });
      toast.success(from === "failed" ? "Rerun started from the failed model" : "Rerun started from the beginning");
      // The Runs list shows the new run when you go back to it.
      await qc.invalidateQueries({ queryKey: ["dbt", ws, "runs"] });
      if (next.status === 202) nav(`${runBase ?? `/pipelines/${ws}/runs/${projectId}`}/${next.data.id}`, { state: loc.state });
    } catch (err) {
      if (dbtErrorKind(err) === "retry_unavailable") {
        setNeedStart(true);
        setProblem("This run cannot continue from the failed model. You can rerun it from the start.");
        toast.error("This run cannot continue from the failed model.");
      } else {
        const m = dbtErrorMessage(err, "Could not rerun.");
        setProblem(m);
        toast.error(m);
      }
      await qc.invalidateQueries({ queryKey: getDbtGetRunQueryKey(ws, projectId, run.id) });
    }
  }
  // A disabled button never shows a tooltip, so the reason sits on a wrapper too.
  const btn = (label: string, from: "failed" | "start", primary: boolean, disabled: boolean) => (
    <span title={disabled && why ? why : undefined} className="inline-block">
      <Button size="sm" variant={primary ? "default" : "outline"} onClick={() => void go(from)} disabled={disabled || rerun.isPending}>
        <RotateCcw className="mr-1 h-4 w-4" /> {label}
      </Button>
    </span>
  );

  return (
    <Alert variant="destructive" className="mb-4" data-testid="run-failed">
      <AlertTitle>{f ? failedTitle(f) : run.status === "timed_out" ? "The run took too long and was stopped" : "The run failed"}</AlertTitle>
      <AlertDescription className="space-y-2">
        {f?.message || run.error ? <p className="break-words"><RunErrorDescription error={f?.message || run.error} /></p> : null}
        {f ? (
          <p className="text-xs">
            {failedWhere(f)}{failedWhere(f) ? " · " : ""}<RelativeTime iso={f.at} />
          </p>
        ) : null}
        {run.failing_since ? (
          <p className="text-xs" data-testid="run-failing-since">
            Failing since release #{run.failing_since.release_number}, <RelativeTime iso={run.failing_since.since} />.
          </p>
        ) : null}
        {run.rerun ? (
          <div className="flex flex-wrap items-center gap-2 pt-1">
            {showFailed ? btn("Rerun from failed model", "failed", true, off || !fromFailedOk) : null}
            {btn("Rerun from start", "start", !showFailed || !fromFailedOk, off)}
          </div>
        ) : null}
        {why ? <p className="text-xs" data-testid="rerun-why">{why}</p> : null}
        {problem ? <p className="text-xs font-medium" role="alert" data-testid="rerun-problem">{problem}</p> : null}
      </AlertDescription>
    </Alert>
  );
}

const MODEL_TONE: Record<DbtModelRunStatus, { label: string; tone: StatusTone }> = {
  success: { label: "Success", tone: "success" },
  pass: { label: "Passed", tone: "success" },
  warn: { label: "Warning", tone: "highlight" },
  error: { label: "Error", tone: "destructive" },
  fail: { label: "Failed", tone: "destructive" },
  skipped: { label: "Skipped", tone: "inactive" },
};

const secs = (n: number | null | undefined) => {
  if (n == null) return "";
  if (n < 60) return `${Math.round(n * 10) / 10}s`;
  const t = Math.round(n);
  return `${Math.floor(t / 60)}m ${t % 60}s`;
};

/** Per-model results of the run, failures first. Empty until the run has results. */
export function ModelsTable({ run }: { run: DbtRunDto }) {
  const models = run.models ?? [];
  const bad = (s: DbtModelRunStatus) => s === "error" || s === "fail";
  const rows = [...models].sort((a, b) => Number(bad(b.status)) - Number(bad(a.status)));
  return (
    <section aria-label="Models" className="mt-6 space-y-2">
      <h2 className="text-sm font-semibold">Models</h2>
      {rows.length === 0 ? (
        <p className="text-sm text-muted-foreground">{run.status === "queued" || run.status === "waiting" || run.status === "running" ? "Models appear when the run starts." : "No model results were kept for this run."}</p>
      ) : (
        <div className="overflow-x-auto rounded-md border">
          <table className="w-full text-sm">
            <thead>
              <tr className="border-b text-left text-xs text-muted-foreground">
                <th className="px-3 py-2 font-medium">Name</th>
                <th className="px-3 py-2 font-medium">Result</th>
                <th className="px-3 py-2 text-right font-medium">Time</th>
                <th className="px-3 py-2 text-right font-medium">Rows</th>
              </tr>
            </thead>
            <tbody className="divide-y">
              {rows.map((m) => (
                <tr key={m.unique_id} data-testid={`run-model-${m.name}`}>
                  <td className="px-3 py-2">
                    <span className="font-mono text-xs">{m.name}</span>
                    {m.resource_type !== "model" ? <span className="ml-2 text-xs text-muted-foreground">{m.resource_type}</span> : null}
                    {m.error_short ? <div className="text-xs text-destructive">{m.error_short}</div> : null}
                  </td>
                  <td className="px-3 py-2"><StatusBadge tone={MODEL_TONE[m.status].tone}>{MODEL_TONE[m.status].label}</StatusBadge></td>
                  <td className="px-3 py-2 text-right tabular-nums">{secs(m.duration_s)}</td>
                  <td className="px-3 py-2 text-right tabular-nums">{m.rows == null ? "" : m.rows.toLocaleString("en-US")}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

/** What the run was started with: partition, variables, full refresh, and who it ran as. */
export function InputsList({ run }: { run: DbtRunDto }) {
  const vars = varsText(run.inputs?.vars);
  const partition = run.inputs?.partition ?? run.partition;
  const rows: [string, React.ReactNode][] = [
    ["Partition", partition ? dayLabel(partition) : ""],
    ["Full refresh", run.inputs ? (run.inputs.full_refresh ? "Yes" : "No") : ""],
    ["Variables", vars.length ? <span className="font-mono text-xs">{vars.join(", ")}</span> : run.inputs ? "None" : ""],
    ["Ran as", run.run_as ? <span className="font-mono text-xs">{run.run_as}</span> : ""],
  ];
  const shown = rows.filter(([, v]) => v !== "");
  if (shown.length === 0) return null;
  return (
    <section aria-label="Inputs" className="mt-6 space-y-2">
      <h2 className="text-sm font-semibold">Inputs</h2>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1 text-sm">
        {shown.map(([k, v]) => (
          <div key={k} className="contents">
            <dt className="text-muted-foreground">{k}</dt>
            <dd>{v}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}
