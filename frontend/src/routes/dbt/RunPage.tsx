import { useState } from "react";
import { Link, useLocation, useMatch, useParams } from "react-router-dom";
import { ChevronDown, ChevronRight, Download, XCircle } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useMe } from "@/api/hooks";
import { apiFetch } from "@/api/client";
import { getDbtGetRunQueryKey, getDbtRunArtifactUrl, useDbtCancelRun, useDbtGetRun, useDbtListJobs } from "@/api/generated/dbt/dbt";
import type { DbtRunDto, DbtRunStepDto } from "@/api/generated/model";
import { formatBytes } from "@/lib/formatBytes";
import { errorText } from "@/lib/errorText";
import { LogLines } from "@/components/dbt/studio/LogViewer";
import { useRunStepLogs } from "@/components/dbt/studio/useInvocationLogs";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { runsListKey, RUNS_POLL_MS } from "@/routes/dbt/deploy/RunsTab";
import { KindBadge } from "@/routes/dbt/pipelines/StepKindParts";
import { kindOfType } from "@/routes/dbt/pipelines/stepKinds";
import { FailedBanner, InputsList, ModelsTable, RunErrorDescription, WaitingNote } from "@/routes/dbt/runs/PipelineRunParts";
import { ConditionChips } from "@/routes/dbt/runs/ConditionChips";
import { isPipelineRun, stepTitle } from "@/routes/dbt/runs/runDetailModel";
import { dayLabel, triggeredByText } from "@/routes/dbt/runs/runsModel";
import { RUN_STATUS_LABEL, RUN_STATUS_TONE, isActiveRun, isActiveStep, stepStatusLabel, stepStatusTone, triggerText, runDuration, shortSha } from "@/routes/dbt/deploy/runStatus";

/**
 * One job run (`dbt:run:read`): its steps, the log of the step you open, its artifacts, and
 * Cancel for `dbt:job:run` while it is queued or running. The run is polled every 2 s until it
 * finishes; a step's log comes over the same event stream as a Studio command's, replayed in
 * full when the step is already done.
 */
export default function RunPage() {
  const { workspace: ws = "", projectId = "", runId = "" } = useParams();
  const can = useWorkspacePermission();
  const me = useMe().data?.user_id;
  const qc = useQueryClient();
  const { data, isLoading, isError, error } = useDbtGetRun(ws, projectId, runId, {
    query: {
      retry: false,
      refetchInterval: (q) => {
        const d = q.state.data;
        return d?.status === 200 && isActiveRun(d.data.status) ? RUNS_POLL_MS : false;
      },
    },
  });
  const run = data?.status === 200 ? data.data : undefined;
  const jobsQuery = useDbtListJobs(ws, projectId, undefined, { query: { retry: false, enabled: can("dbt:job:read") } });
  const jobName = run && jobsQuery.data?.status === 200 ? jobsQuery.data.data.find((j) => j.id === run.job_id)?.name : undefined;
  const cancel = useDbtCancelRun();
  const pipelineRun = !!run && isPipelineRun(run);
  // Opened from the workspace Runs list: the sidebar says Runs, and Back keeps the filters you had there.
  // Under `/pipelines` the run lives at `runs/:projectId/:runId`; the old `/explore/.../dbt/runs/...` shape matches too (a test mounts it).
  const inPipelines = useMatch("/pipelines/:workspace/*") !== null;
  const legacyRuns = useMatch("/explore/:workspace/dbt/runs/:projectId/:runId/*") !== null;
  const pipelinesRuns = useMatch("/pipelines/:workspace/runs/:projectId/:runId/*") !== null;
  const fromRuns = legacyRuns || pipelinesRuns;
  const areaBase = inPipelines ? `/pipelines/${ws}` : `/explore/${ws}/dbt`;
  const loc = useLocation();
  const listSearch = (loc.state as { search?: string } | null)?.search ?? "";
  const runBase = inPipelines || fromRuns ? `${areaBase}/runs/${projectId}` : `${areaBase}/${projectId}/runs`;
  const back = pipelineRun || fromRuns ? { to: `${areaBase}/runs${listSearch}`, label: "Runs" } : { to: "../..?tab=runs", label: "Runs" };

  async function onCancel(r: DbtRunDto) {
    try {
      await cancel.mutateAsync({ workspace: ws, id: projectId, run: r.id });
      toast.success("Run cancelled");
    } catch (err) {
      // A 409 means it finished while the button was on screen: show the result it ended in.
      toast.error(dbtErrorMessage(err, "Could not cancel the run."));
    } finally {
      await qc.invalidateQueries({ queryKey: getDbtGetRunQueryKey(ws, projectId, r.id) });
      await qc.invalidateQueries({ queryKey: runsListKey(ws, projectId) });
    }
  }

  if (isLoading) {
    return (
      <PageContainer>
        <ListSkeleton rows={5} cols={2} />
      </PageContainer>
    );
  }
  if (isError && isForbidden(error)) {
    return <Forbidden reason={refusalReason(error, "You need the dbt:run:read permission to see this run.")} />;
  }
  if (isError || !run) {
    return (
      <PageContainer>
        <DetailHeader back={back} title="Run" />
        <Alert variant="destructive">
          <AlertDescription>
            {dbtErrorKind(error) === "not_found" ? "This run does not exist." : errorText(error, "Could not load this run.")}
          </AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const active = isActiveRun(run.status);
  const duration = runDuration(run.started_at, run.finished_at);
  const fact = (label: string, value: React.ReactNode) => (
    <span className="inline-flex items-baseline gap-1.5">
      <span className="text-muted-foreground">{label}</span>
      <span>{value}</span>
    </span>
  );

  return (
    <PageContainer>
      <DetailHeader
        back={back}
        title={pipelineRun ? `${run.pipeline ?? "Pipeline"}${run.partition ? ` · ${dayLabel(run.partition)}` : ""}` : (jobName ?? `Run ${run.id.slice(0, 8)}`)}
        description={pipelineRun || jobName ? <span className="font-mono text-xs">Run {run.id}</span> : undefined}
        status={<StatusBadge tone={RUN_STATUS_TONE[run.status]}>{RUN_STATUS_LABEL[run.status]}</StatusBadge>}
        actions={
          <>
            {pipelineRun && run.pipeline && can("dbt:read") ? (
              <Button asChild variant="outline" size="sm">
                <Link to={`/pipelines/${ws}/${projectId}/${encodeURIComponent(run.pipeline)}/edit`}>Open pipeline</Link>
              </Button>
            ) : null}
            {active && can("dbt:job:run") ? (
              <Button variant="outline" size="sm" onClick={() => void onCancel(run)} disabled={cancel.isPending}>
                <XCircle className="mr-1 h-4 w-4" /> Cancel run
              </Button>
            ) : null}
          </>
        }
        meta={
          <>
            {run.env ? fact("Environment", run.env.name) : null}
            {fact("Started by", pipelineRun && run.trigger ? triggeredByText(run.trigger) : triggerText(run.triggered_by, me))}
            {fact("Queued", <RelativeTime iso={run.queued_at} />)}
            {duration ? fact("Duration", duration) : null}
            {run.git_sha ? fact("Commit", <span className="font-mono text-xs" title={run.git_sha}>{shortSha(run.git_sha)}</span>) : null}
          </>
        }
      />
      {pipelineRun ? <WaitingNote run={run} /> : null}
      {pipelineRun ? <FailedBanner ws={ws} projectId={projectId} run={run} runBase={runBase} /> : null}
      {run.retry_of ? (
        <p className="mb-4 text-sm text-muted-foreground">
          Rerun of <Link to={`${runBase}/${run.retry_of}`} state={loc.state} className="underline underline-offset-2">run {run.retry_of.slice(0, 8)}</Link>.
        </p>
      ) : null}
      {run.error && !(pipelineRun && (run.status === "error" || run.status === "timed_out")) ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription><RunErrorDescription error={run.error} /></AlertDescription>
        </Alert>
      ) : null}
      {run.overlap_skipped ? (
        <Alert className="mb-4">
          <AlertDescription>This run was skipped because the job already had a run in progress.</AlertDescription>
        </Alert>
      ) : null}
      <Steps ws={ws} projectId={projectId} run={run} />
      {pipelineRun ? <ModelsTable run={run} /> : null}
      {pipelineRun ? <InputsList run={run} /> : null}
      {run.artifacts.length > 0 ? <Artifacts ws={ws} projectId={projectId} run={run} /> : null}
      <p className="mt-6 text-sm text-muted-foreground">
        {pipelineRun || fromRuns ? (
          <Link to={back.to} className="underline underline-offset-2">Back to runs</Link>
        ) : (
          <Link to={`/pipelines/${ws}/projects/${projectId}?tab=jobs`} className="underline underline-offset-2">
            Back to jobs
          </Link>
        )}
      </p>
    </PageContainer>
  );
}

/** The step to show open when the reader has not chosen: the one running, else the first that failed, else the last. */
function defaultOpenStep(steps: DbtRunStepDto[], status: DbtRunDto["status"]): number | null {
  if (status === "queued" || status === "waiting") return null; // nothing has run, so there is no log to show
  const pick =
    steps.find((s) => s.status === "running") ??
    steps.find((s) => s.status === "error" || s.status === "timed_out") ??
    steps[steps.length - 1];
  return pick ? pick.index : null;
}

function Steps({ ws, projectId, run }: { ws: string; projectId: string; run: DbtRunDto }) {
  // `undefined` = the reader has not chosen yet; `null` = they closed every step.
  const [chosen, setChosen] = useState<number | null | undefined>(undefined);
  const open = chosen === undefined ? defaultOpenStep(run.steps, run.status) : chosen;
  if (run.steps.length === 0) return <p className="text-sm text-muted-foreground">This run has no steps yet.</p>;
  const skipped = run.steps.filter((s) => s.status === "skipped").length;
  return (
    <section aria-label="Steps" className="space-y-2">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <h2 className="text-sm font-semibold">Steps</h2>
        {skipped > 0 ? <span className="text-sm text-muted-foreground" data-testid="steps-skipped">{skipped === 1 ? "1 step skipped" : `${skipped} steps skipped`}</span> : null}
      </div>
      <ol className="space-y-2">
        {run.steps.map((s) => {
          const isOpen = open === s.index;
          return (
            <li key={s.index} className="rounded-md border">
              <button
                type="button"
                aria-expanded={isOpen}
                aria-controls={`run-step-${s.index}`}
                onClick={() => setChosen(isOpen ? null : s.index)}
                className="flex w-full items-center gap-2 px-3 py-2 text-left text-sm"
              >
                {isOpen ? <ChevronDown aria-hidden="true" className="h-4 w-4 shrink-0" /> : <ChevronRight aria-hidden="true" className="h-4 w-4 shrink-0" />}
                <span className="text-muted-foreground">{s.index + 1}.</span>
                <code className="min-w-0 flex-1 break-all font-mono text-xs">{stepTitle(s)}</code>
                {s.kind ?? kindOfType(s.step_type) ? <KindBadge kind={(s.kind ?? kindOfType(s.step_type))!} /> : null}
                {(s.attempts ?? 1) > 1 ? <span className="shrink-0 text-xs text-muted-foreground" data-testid="step-attempts">Attempt {s.attempts}</span> : null}
                <StatusBadge tone={stepStatusTone(s.status)}>{stepStatusLabel(s.status)}</StatusBadge>
              </button>
              {isOpen ? (
                <div id={`run-step-${s.index}`} className="border-t">
                  {s.step_type === "wait_asset" && s.condition_status ? <ConditionChips status={s.condition_status} stepStatus={s.status} /> : null}
                  <div className="flex h-64 flex-col">
                    <StepLog ws={ws} projectId={projectId} runId={run.id} step={s} />
                  </div>
                </div>
              ) : null}
            </li>
          );
        })}
      </ol>
    </section>
  );
}

function StepLog({ ws, projectId, runId, step }: { ws: string; projectId: string; runId: string; step: DbtRunStepDto }) {
  const running = isActiveStep(step.status);
  const { lines, error } = useRunStepLogs(ws, projectId, runId, step.index, running);
  return <LogLines lines={lines} error={error} running={running} />;
}

function Artifacts({ ws, projectId, run }: { ws: string; projectId: string; run: DbtRunDto }) {
  const [busy, setBusy] = useState<string | null>(null);
  const has = (n: string) => run.artifacts.some((a) => a.name === n);

  /** Fetched with the session's credentials and saved as a file: a plain link would carry no CSRF header. */
  async function download(name: string) {
    setBusy(name);
    try {
      const res = await apiFetch(getDbtRunArtifactUrl(ws, projectId, run.id, name).replace(/^\/api/, ""));
      const url = URL.createObjectURL(await res.blob());
      const a = document.createElement("a");
      a.href = url;
      a.download = name;
      a.click();
      URL.revokeObjectURL(url);
    } catch (err) {
      toast.error(dbtErrorMessage(err, `Could not download ${name}.`));
    } finally {
      setBusy(null);
    }
  }

  return (
    <section aria-label="Artifacts" className="mt-6 space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold">Artifacts</h2>
        <span className="flex gap-2">
          {has("run_results.json") ? (
            <Button asChild variant="outline" size="sm">
              <Link to="results">View results</Link>
            </Button>
          ) : null}
          {has("manifest.json") && has("catalog.json") ? (
            <Button asChild variant="outline" size="sm">
              <Link to="docs">View docs</Link>
            </Button>
          ) : null}
        </span>
      </div>
      <ul className="divide-y rounded-md border">
        {run.artifacts.map((a) => (
          <li key={a.name} className="flex items-center justify-between gap-3 px-3 py-2 text-sm">
            <span className="min-w-0 break-all font-mono text-xs">{a.name}</span>
            <span className="flex items-center gap-3">
              <span className="text-muted-foreground">{formatBytes(a.size)}</span>
              <Button variant="outline" size="sm" onClick={() => void download(a.name)} disabled={busy === a.name} aria-label={`Download ${a.name}`}>
                <Download className="mr-1 h-4 w-4" /> Download
              </Button>
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
