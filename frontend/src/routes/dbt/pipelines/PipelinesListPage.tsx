import { useMemo, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useMutation, useQueries, useQueryClient } from "@tanstack/react-query";
import { Pause, Play, Workflow } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { PipelineStageBadge, designPath } from "@/routes/pipelines/designs/designUi";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { dbtGetPipeline, dbtListEnvironments, dbtListPipelines, dbtPausePipeline, dbtResumePipeline, useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { DbtPipelineListItem, DbtPipelineStatus } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { PARTITION_CLASS, PARTITION_LABEL, envOfKind } from "./pipelineModel";

const ALL = "all";
const STATUS: Record<DbtPipelineStatus, { label: string; tone: StatusTone }> = {
  ok: { label: "OK", tone: "success" },
  failing: { label: "Failing", tone: "destructive" },
  running: { label: "Running", tone: "primary" },
  paused: { label: "Paused", tone: "inactive" },
  not_deployed: { label: "Not deployed", tone: "neutral" },
  invalid: { label: "Invalid file", tone: "highlight" },
};

function triggerText(p: DbtPipelineListItem): string {
  const t = p.triggers.map((x) => (x.kind === "schedule" ? `${x.cron} ${x.timezone ?? "UTC"}` : x.kind === "asset" ? `On ${x.asset}` : "Manual"));
  return t.length ? t.join(", ") : "Manual";
}

/**
 * Pipelines (UX §2.2 screen 1): every pipeline of every project the reader can see, for one environment kind.
 * The API lists one project at a time, so a project that fails shows its own error line and the rest still list.
 */
export default function PipelinesListPage() {
  const ws = useParams().workspace!;
  const [params, setParams] = useSearchParams();
  const env = params.get("env") === "staging" ? "staging" : "production";
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const [rowError, setRowError] = useState<{ key: string; text: string } | null>(null);
  /** The id of this project's environment of the chosen kind; undefined when the reader cannot list environments. */
  const envIdOf = async (projectId: string): Promise<string | undefined> => {
    const envs = await qc.fetchQuery({
      queryKey: ["dbt", ws, "pipelines", projectId, "environments"],
      staleTime: 60_000,
      retry: false,
      queryFn: async () => {
        const r = await dbtListEnvironments(ws, projectId).catch(() => null);
        return r?.status === 200 ? r.data : [];
      },
    });
    return envOfKind(envs, env)?.id;
  };
  const pause = useMutation({
    mutationFn: async (v: { projectId: string; name: string; paused: boolean }) => {
      const fn = v.paused ? dbtResumePipeline : dbtPausePipeline;
      // Without the right to list environments, the pipeline's own detail (dbt:read) names its environments.
      let envId = await envIdOf(v.projectId);
      if (!envId) {
        const d = await dbtGetPipeline(ws, v.projectId, v.name).catch(() => null);
        envId = d?.status === 200 ? envOfKind(d.data.envs.map((e) => e.env), env)?.id : undefined;
      }
      if (!envId) throw new ApiError(409, "Could not find this environment.");
      const r = await fn(ws, v.projectId, envId, v.name, {});
      if (r.status !== 200) throw new ApiError(r.status, "Could not change the schedule.");
    },
    onMutate: () => setRowError(null),
    onError: (e, v) => setRowError({ key: `${v.projectId}/${v.name}`, text: e instanceof ApiError && e.status === 403 ? "You need the pipeline:manage permission." : "Could not change the schedule." }),
    onSettled: () => void qc.invalidateQueries({ queryKey: ["dbt", ws, "pipelines"] }),
  });
  const projectsQ = useDbtListProjects(ws, { query: { retry: false } });
  const projects = useMemo(() => (projectsQ.data?.status === 200 ? projectsQ.data.data : []), [projectsQ.data]);
  const wanted = params.get("project") ?? ALL;
  const shown = wanted === ALL ? projects : projects.filter((p) => p.id === wanted);

  const lists = useQueries({
    queries: shown.map((p) => ({
      queryKey: ["dbt", ws, "pipelines", p.id, "list", env],
      retry: false,
      queryFn: async () => {
        // `env` is an environment id. Without the permission to list environments, production still works (the server's default).
        const id = await envIdOf(p.id);
        if (!id && env === "staging") throw new ApiError(403, "Could not find the staging environment.");
        const r = await dbtListPipelines(ws, p.id, { ...(id ? { env: id } : {}), limit: 100 });
        if (r.status !== 200) throw new ApiError(r.status, "Could not load pipelines.");
        return r.data;
      },
    })),
  });
  const rows = shown.flatMap((p, i) => (lists[i]?.data?.items ?? []).map((item) => ({ project: p, item })));
  const failed = shown.flatMap((p, i) => (lists[i]?.isError ? [{ project: p, error: lists[i].error }] : []));
  const loading = projectsQ.isLoading || lists.some((l) => l.isLoading);
  const set = (k: string, v: string | null) =>
    setParams((prev) => {
      const next = new URLSearchParams(prev);
      if (v === null) next.delete(k);
      else next.set(k, v);
      return next;
    }, { replace: true });

  const toolbar = (
    <div className="flex flex-wrap items-center gap-2">
      {projects.length > 1 ? (
        <>
          <Label htmlFor="pl-project" className="text-sm text-muted-foreground">Project</Label>
          <Select value={wanted} onValueChange={(v) => v && set("project", v === ALL ? null : v)}>
            <SelectTrigger id="pl-project" className="w-44"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>All projects</SelectItem>
              {projects.map((p) => <SelectItem key={p.id} value={p.id}>{p.name}</SelectItem>)}
            </SelectContent>
          </Select>
        </>
      ) : null}
      <Label htmlFor="pl-env" className="text-sm text-muted-foreground">Environment</Label>
      <Select value={env} onValueChange={(v) => v && set("env", v === "production" ? null : v)}>
        <SelectTrigger id="pl-env" className="w-36"><SelectValue /></SelectTrigger>
        <SelectContent>
          <SelectItem value="production">Production</SelectItem>
          <SelectItem value="staging">Staging</SelectItem>
        </SelectContent>
      </Select>
    </div>
  );

  return (
    <ListPageShell title="Pipelines" description="Pipelines run dbt on a schedule or when data arrives. The copy that runs is the one in the release the environment pins." toolbar={toolbar}>
      {failed.map((f) => (
        <p key={f.project.id} role="alert" className="mb-2 text-sm text-destructive" data-testid={`list-error-${f.project.id}`}>
          {dbtErrorKind(f.error) === "not_implemented" ? `Pipelines are not available on this server yet (${f.project.name}).` : `Could not load pipelines of ${f.project.name}.`}
        </p>
      ))}
      <ListStates
        isLoading={loading}
        isError={projectsQ.isError}
        error={projectsQ.error}
        errorText="Could not load projects."
        hasData={rows.length > 0}
        skeletonCols={8}
        empty={failed.length > 0 ? <span /> : <EmptyState icon={Workflow} title="No pipelines yet" description="A pipeline runs dbt on a schedule or when data arrives. Add pipelines/<name>.yml to the project, or use New pipeline in its editor." />}
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Status</TableHead>
                <TableHead>Stage</TableHead>
                <TableHead>Trigger</TableHead>
                <TableHead>Last run</TableHead>
                <TableHead>Partitions (14 days)</TableHead>
                <TableHead>Pool</TableHead>
                <TableHead><span className="sr-only">Actions</span></TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map(({ project, item }) => {
                const st = STATUS[item.status];
                const rowKey = `${project.id}/${item.name}`;
                const detailHref = `/pipelines/${ws}/${project.id}/${encodeURIComponent(item.name)}${env === "production" ? "" : `?env=${env}`}`;
                const deployed = item.status !== "not_deployed" && item.status !== "invalid";
                const scheduled = item.triggers.some((t) => t.kind === "schedule");
                const noPerm = (perm: string) => (can(perm) ? null : `You need the ${perm} permission.`);
                const notDeployed = deployed ? null : `Not deployed to ${env} yet.`;
                const runReason = noPerm("pipeline:manage") ?? noPerm("dbt:job:run") ?? notDeployed;
                const backfillReason = !item.partition ? "This pipeline has no partitions." : noPerm("pipeline:backfill") ?? notDeployed;
                const pauseReason = noPerm("pipeline:manage") ?? notDeployed;
                const paused = item.status === "paused";
                const lock = (reason: string | null) => ({ "aria-disabled": reason ? ("true" as const) : undefined, title: reason ?? undefined, className: reason ? "opacity-50" : undefined });
                return (
                  <TableRow key={`${project.id}/${item.name}`} data-testid={`pipeline-${item.name}`}>
                    <TableCell>
                      <Link to={`/pipelines/${ws}/${project.id}/${item.name}?env=${env === "production" ? "" : env}`.replace(/\?env=$/, "")} className="font-medium underline-offset-2 hover:underline">
                        {item.name}
                      </Link>
                      {projects.length > 1 ? <div className="text-xs text-muted-foreground">{project.name}</div> : null}
                      {item.error ? <div className="text-xs text-destructive">{errorText(item.error, "The pipeline could not be read.")}</div> : null}
                    </TableCell>
                    <TableCell><StatusBadge tone={st.tone}>{st.label}</StatusBadge></TableCell>
                    <TableCell>
                      {item.stage ? (
                        item.design ? (
                          <Link to={designPath(ws, item.design.project_id, item.design.name)} title={`Design: ${item.design.title}`}><PipelineStageBadge stage={item.stage} /></Link>
                        ) : <PipelineStageBadge stage={item.stage} />
                      ) : <span className="text-muted-foreground" aria-label="No stage">—</span>}
                    </TableCell>
                    <TableCell className="text-sm">{triggerText(item)}</TableCell>
                    <TableCell className="text-sm">
                      {item.last_run ? (
                        <>
                          {item.last_run.status}
                          {item.last_run.finished_at ? <> · <RelativeTime iso={item.last_run.finished_at} /></> : null}
                        </>
                      ) : "—"}
                    </TableCell>
                    <TableCell>
                      {item.partition_summary.length === 0 ? <span className="text-sm text-muted-foreground">Not partitioned</span> : (
                        <ul className="flex gap-0.5" aria-label="Last 14 days">
                          {item.partition_summary.map((c) => (
                            <li key={c.key} title={`${c.key}: ${PARTITION_LABEL[c.status]}`} className={`h-4 w-2 rounded-sm border ${PARTITION_CLASS[c.status]}`}>
                              <span className="sr-only">{`${c.key}: ${PARTITION_LABEL[c.status]}`}</span>
                            </li>
                          ))}
                        </ul>
                      )}
                    </TableCell>
                    <TableCell className="text-sm">{item.pool ?? "—"}</TableCell>
                    <TableCell>
                      <div className="flex justify-end gap-1">
                        {/* Run and Backfill need the pipeline's inputs and partition range, which the detail page loads: they open its form. */}
                        <Button asChild={!runReason} size="sm" variant="outline" {...lock(runReason)} data-testid={`run-${item.name}`}>
                          {runReason ? <span>Run</span> : <Link to={`${detailHref}${detailHref.includes("?") ? "&" : "?"}action=run`}>Run</Link>}
                        </Button>
                        <Button asChild={!backfillReason} size="sm" variant="outline" {...lock(backfillReason)} data-testid={`backfill-${item.name}`}>
                          {backfillReason ? <span>Backfill</span> : <Link to={`${detailHref}${detailHref.includes("?") ? "&" : "?"}action=backfill`}>Backfill</Link>}
                        </Button>
                        {scheduled ? (
                          <Button size="sm" variant="ghost" {...lock(pauseReason)} disabled={pause.isPending} onClick={() => { if (!pauseReason) pause.mutate({ projectId: project.id, name: item.name, paused }); }} data-testid={`pause-${item.name}`}>
                            {paused ? <><Play className="mr-1 h-4 w-4" aria-hidden />Resume schedule</> : <><Pause className="mr-1 h-4 w-4" aria-hidden />Pause schedule</>}
                          </Button>
                        ) : null}
                      </div>
                      {rowError?.key === rowKey ? <p role="alert" className="mt-1 text-right text-xs text-destructive" data-testid={`row-error-${item.name}`}>{rowError.text}</p> : null}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>
    </ListPageShell>
  );
}
