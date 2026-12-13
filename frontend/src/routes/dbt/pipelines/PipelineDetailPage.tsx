import { useMemo, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { releaseLabel } from "../deploy/deployStatus";
import { Pause, Pencil, Play } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtListReleases, dbtGetPipeline, dbtListPipelinePartitions, dbtListWorkspaceRuns, dbtPausePipeline, dbtResumePipeline } from "@/api/generated/dbt/dbt";
import type { DbtPartitionDto, DbtPipelineDetail } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { rowStatus, partitionText, triggeredByText } from "../runs/runsModel";
import { PartitionGrid, type GridCell } from "./PartitionGrid";
import { RunNowPopover } from "./RunNowPopover";
import { BackfillWizard } from "./BackfillWizard";
import { PARTITION_CLASS, PARTITION_LABEL, PARTITION_MARK, addDays, defaultPartition, envKey, pipelineErrorText, prodEnv } from "./pipelineModel";

const GRID_DAYS = 30;

/** Today in the pipeline's time zone, from the clock the app already has. */
function todayIn(tz: string, now = Date.now()): string {
  try {
    return new Intl.DateTimeFormat("en-CA", { timeZone: tz, year: "numeric", month: "2-digit", day: "2-digit" }).format(now);
  } catch {
    return new Date(now).toISOString().slice(0, 10);
  }
}

function triggerLine(t: DbtPipelineDetail["spec"]["triggers"]): string[] {
  return (t ?? []).map((x) => {
    const v = x as { kind: string; cron?: string; timezone?: string; asset?: string };
    return v.kind === "schedule" ? `Schedule ${v.cron} (${v.timezone ?? "UTC"})` : v.kind === "asset" ? `When ${v.asset} arrives` : "Manual";
  });
}

/**
 * Pipeline detail (UX §2.2 screen 2), the host of Run now and Backfill: env switcher, the last 30
 * days of partitions, triggers, pool and the latest runs. Each area fails on its own: a grid that
 * cannot load does not hide the header.
 */
export default function PipelineDetailPage() {
  const { workspace: ws = "", projectId = "", name = "" } = useParams();
  const can = useWorkspacePermission();
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false, enabled: can("dbt:release:read") } });
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const qc = useQueryClient();
  const [params, setParams] = useSearchParams();
  const [wizard, setWizard] = useState<{ from?: string } | null>(params.get("action") === "backfill" ? {} : null);

  const detailQ = useQuery({
    queryKey: ["dbt", ws, "pipelines", projectId, name],
    retry: false,
    queryFn: async () => {
      const r = await dbtGetPipeline(ws, projectId, name);
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the pipeline.");
      return r.data;
    },
  });
  const detail = detailQ.data;
  const envs = detail?.envs ?? [];
  const envParam = params.get("env");
  const current = envs.find((e) => e.env.name === envParam) ?? envs.find((e) => e.env.deployment_type === "production") ?? envs[0];
  const envId = current ? envKey(current.env) : "";
  const tz = detail?.spec.partition?.timezone ?? "UTC";
  const today = todayIn(tz);
  const partitioned = !!detail?.spec.partition;

  const gridQ = useQuery({
    queryKey: ["dbt", ws, "pipelines", projectId, name, "partitions", envId, today],
    enabled: !!detail && partitioned && !!envId,
    retry: false,
    refetchInterval: (q) => (q.state.data?.some((c) => c.status === "running" || c.status === "queued") ? 5000 : false),
    queryFn: async () => {
      const r = await dbtListPipelinePartitions(ws, projectId, name, { env: envId, from: addDays(today, -(GRID_DAYS - 1)), to: today });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the partitions.");
      return r.data.items;
    },
  });
  const runsQ = useQuery({
    queryKey: ["dbt", ws, "pipelines", projectId, name, "runs"],
    enabled: !!detail,
    retry: false,
    queryFn: async () => {
      const r = await dbtListWorkspaceRuns(ws, { project: [projectId], pipeline: name, limit: 10 });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the runs.");
      return r.data.items;
    },
  });

  const pause = useMutation({
    mutationFn: async (paused: boolean) => {
      const fn = paused ? dbtResumePipeline : dbtPausePipeline;
      const r = await fn(ws, projectId, envId, name, {});
      if (r.status !== 200) throw new ApiError(r.status, "Could not change the schedule.");
    },
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["dbt", ws, "pipelines", projectId, name] }),
  });

  if (detailQ.isError && isForbidden(detailQ.error)) return <Forbidden reason={refusalReason(detailQ.error, "You need the dbt:read permission to see pipelines.")} />;
  if (detailQ.isLoading) return <PageContainer><Skeleton className="mb-4 h-10 w-64" /><Skeleton className="mb-4 h-40 w-full" /><Skeleton className="h-40 w-full" /></PageContainer>;
  if (detailQ.isError || !detail || !current) {
    const notFound = detailQ.error instanceof ApiError && detailQ.error.status === 404;
    return (
      <PageContainer>
        <Alert variant="destructive"><AlertDescription data-testid="detail-error">
          {notFound ? `The pipeline ${name} does not exist in this release.` : pipelineErrorText(detailQ.error, "Could not load the pipeline.")}{" "}
          {!notFound ? <Button variant="link" className="h-auto p-0" onClick={() => void detailQ.refetch()}>Retry</Button> : null}
        </AlertDescription></Alert>
      </PageContainer>
    );
  }

  const prod = prodEnv(current.env.deployment_type);
  const cells = gridQ.data ?? [];
  const noPerm = (perm: string) => (can(perm) ? null : `You need the ${perm} permission.`);
  const notDeployed = current.status === "not_deployed" ? `Not deployed to ${current.env.name} yet.` : null;
  const runReason = noPerm("pipeline:manage") ?? noPerm("dbt:job:run") ?? notDeployed;
  const backfillReason = !partitioned ? "This pipeline has no partitions. Add a daily partition in the editor." : noPerm("pipeline:backfill") ?? notDeployed;
  const gridCells: GridCell[] = cells.map((c: DbtPartitionDto) => ({
    key: c.key, label: PARTITION_LABEL[c.status], mark: PARTITION_MARK[c.status], className: PARTITION_CLASS[c.status],
    detail: [c.error_short, c.duration_s ? `${Math.round(c.duration_s / 60)} min` : null].filter(Boolean).join(", ") || undefined,
  }));
  const selected = params.get("day");
  const cell = cells.find((c) => c.key === selected);
  const pool = detail.pool;
  const selector = detail.spec.steps.map((s) => (s.params as { select?: string } | undefined)?.select).filter(Boolean).join(" ; ");

  return (
    <PageContainer>
      <DetailHeader
        back={{ to: `/explore/${ws}/dbt/pipelines`, label: "Pipelines" }}
        title={detail.name}
        status={<StatusBadge tone={current.paused ? "inactive" : current.status === "ok" ? "success" : current.status === "failing" ? "destructive" : "neutral"}>{current.paused ? "Paused" : current.status === "not_deployed" ? "Not deployed" : current.status === "failing" ? "Failing" : current.status === "running" ? "Running" : "OK"}</StatusBadge>}
        description={detail.spec.description ?? undefined}
        meta={
          <>
            <span className="inline-flex items-center gap-1.5">
              <span className="text-muted-foreground">Environment</span>
              <Select value={current.env.name} onValueChange={(v) => { const n = new URLSearchParams(params); n.set("env", v); n.delete("day"); setParams(n, { replace: true }); }}>
                <SelectTrigger className="h-7 w-32" aria-label="Environment"><SelectValue /></SelectTrigger>
                <SelectContent>{envs.map((e) => <SelectItem key={e.env.id} value={e.env.name}>{e.env.name}</SelectItem>)}</SelectContent>
              </Select>
            </span>
            {current.release_id ? <span data-testid="release-chip"><span className="text-muted-foreground">Release</span> <span title={current.release_id}>{releaseLabel(releases, current.release_id)}</span></span> : null}
            <span><span className="text-muted-foreground">Source</span> <span className="font-mono text-xs">{detail.ref}</span></span>
          </>
        }
        actions={
          <>
            <RunNowPopover
              ws={ws} projectId={projectId} name={name} env={envId} envName={current.env.name} production={prod}
              partitioned={partitioned} start={detail.spec.partition?.start} today={today}
              defaultDay={defaultPartition(cells)} inputs={detail.spec.inputs ?? []} disabledReason={runReason} initiallyOpen={params.get("action") === "run" && !runReason}
            />
            <Button size="sm" variant="outline" aria-disabled={backfillReason ? "true" : undefined} title={backfillReason ?? undefined} className={backfillReason ? "opacity-50" : undefined} onClick={() => { if (!backfillReason) setWizard({}); }} data-testid="backfill-open">Backfill</Button>
            <Button asChild variant="outline" size="sm"><Link to={`/explore/${ws}/dbt/${projectId}/pipelines/${encodeURIComponent(name)}/edit`}><Pencil className="mr-1 h-4 w-4" aria-hidden />Edit</Link></Button>
          </>
        }
      />

      <div className="grid gap-4 lg:grid-cols-3">
        <section className="space-y-3 lg:col-span-2" aria-labelledby="part-h">
          <h2 id="part-h" className="text-base font-semibold">Partitions, last {GRID_DAYS} days</h2>
          {!partitioned ? <p className="text-sm text-muted-foreground" data-testid="not-partitioned">Not partitioned.</p> : gridQ.isLoading ? <Skeleton className="h-24 w-full" /> : gridQ.isError ? (
            <Alert variant="destructive"><AlertDescription data-testid="grid-error">{pipelineErrorText(gridQ.error, "Could not load the partitions.", { partition_invalid: "The first day is after the last day, so there are no partitions to show." })} <Button variant="link" className="h-auto p-0" onClick={() => void gridQ.refetch()}>Retry</Button></AlertDescription></Alert>
          ) : cells.every((c) => c.status === "missing") ? (
            <div className="text-sm"><p className="text-muted-foreground" data-testid="no-runs">No runs yet.</p></div>
          ) : (
            <>
              <PartitionGrid cells={gridCells} selected={selected} onPick={(k) => { const n = new URLSearchParams(params); n.set("day", k); setParams(n, { replace: true }); }} />
              <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground" aria-label="Legend">
                {(Object.keys(PARTITION_LABEL) as (keyof typeof PARTITION_LABEL)[]).map((k) => <li key={k}>{PARTITION_MARK[k]} {PARTITION_LABEL[k]}</li>)}
              </ul>
              {cell ? (
                <div className="rounded-md border p-3 text-sm" data-testid="cell-detail">
                  <p className="font-medium">{cell.key}: {PARTITION_LABEL[cell.status]}</p>
                  {cell.error_short ? <p className="text-destructive">{cell.error_short}</p> : null}
                  {cell.finished_at ? <p className="text-muted-foreground">Finished <RelativeTime iso={cell.finished_at} />{cell.duration_s ? `, ${Math.round(cell.duration_s / 60)} min` : ""}</p> : null}
                  <div className="mt-2 flex gap-2">
                    {cell.run_id ? <Button asChild variant="outline" size="sm"><Link to={`/explore/${ws}/dbt/runs/${projectId}/${cell.run_id}`}>Open run</Link></Button> : null}
                    {(cell.status === "missing" || cell.status === "failed") && !backfillReason ? <Button variant="outline" size="sm" onClick={() => setWizard({ from: cell.key })}>Backfill from here</Button> : null}
                  </div>
                </div>
              ) : null}
            </>
          )}
        </section>

        <aside className="space-y-4">
          <section aria-labelledby="trig-h" className="space-y-1">
            <h2 id="trig-h" className="text-base font-semibold">Triggers</h2>
            {triggerLine(detail.spec.triggers).map((t) => <p key={t} className="text-sm">{t}</p>)}
            {(detail.spec.triggers ?? []).length === 0 ? <p className="text-sm text-muted-foreground">Manual only.</p> : null}
            {can("pipeline:manage") && (detail.spec.triggers ?? []).length > 0 && current.status !== "not_deployed" ? (
              <Button variant="outline" size="sm" disabled={pause.isPending} onClick={() => pause.mutate(current.paused)} data-testid="pause-schedule">
                {current.paused ? <><Play className="mr-1 h-4 w-4" aria-hidden />Resume schedule</> : <><Pause className="mr-1 h-4 w-4" aria-hidden />Pause schedule</>}
              </Button>
            ) : null}
            {pause.isError ? <p className="text-sm text-destructive" role="alert">{pipelineErrorText(pause.error, "Could not change the schedule.")}</p> : null}
          </section>
          {pool ? (
            <section aria-labelledby="pool-h" className="space-y-1">
              <h2 id="pool-h" className="text-base font-semibold">Pool</h2>
              <p className="text-sm" data-testid="pool-line">{pool.name}: {pool.used}/{pool.slots} slots in use, {pool.waiting} waiting</p>
            </section>
          ) : null}
        </aside>
      </div>

      <section className="mt-6 space-y-2" aria-labelledby="runs-h">
        <h2 id="runs-h" className="text-base font-semibold">Latest runs</h2>
        {runsQ.isLoading ? <Skeleton className="h-24 w-full" /> : runsQ.isError ? (
          <p className="text-sm" data-testid="runs-error">Could not load the runs. <Button variant="link" className="h-auto p-0" onClick={() => void runsQ.refetch()}>Retry</Button></p>
        ) : (runsQ.data ?? []).length === 0 ? <p className="text-sm text-muted-foreground">No runs yet.</p> : (
          <ul className="divide-y rounded-md border" data-testid="latest-runs">
            {(runsQ.data ?? []).map((r) => {
              const st = rowStatus(r);
              return (
                <li key={r.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2 text-sm">
                  <StatusBadge tone={st.tone}>{st.label}</StatusBadge>
                  <Link className="font-medium underline-offset-2 hover:underline" to={r.kind === "backfill" ? `/explore/${ws}/dbt/backfills/${r.project_id}/${r.id}` : `/explore/${ws}/dbt/runs/${r.project_id}/${r.id}`}>{r.kind === "backfill" ? `Backfill ${r.name}` : r.name}</Link>
                  <span className="text-muted-foreground">{partitionText(r)} · {triggeredByText(r.triggered_by)}</span>
                  <RelativeTime className="ml-auto text-muted-foreground" iso={r.started_at ?? r.queued_at} />
                </li>
              );
            })}
          </ul>
        )}
      </section>

      {wizard && partitioned && !backfillReason ? (
        <BackfillWizard
          ws={ws} projectId={projectId} name={name} env={envId} envName={current.env.name} production={prod}
          open onOpenChange={(o) => { if (!o) setWizard(null); }}
          start={detail.spec.partition!.start} today={today} initialFrom={wizard.from} selector={selector}
        />
      ) : null}
    </PageContainer>
  );
}
