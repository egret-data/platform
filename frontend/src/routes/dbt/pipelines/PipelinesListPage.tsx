import { useMemo } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useQueries } from "@tanstack/react-query";
import { Workflow } from "lucide-react";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { dbtListPipelines, useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { DbtPipelineListItem, DbtPipelineStatus } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { PARTITION_CLASS, PARTITION_LABEL } from "./pipelineModel";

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
  const projectsQ = useDbtListProjects(ws, { query: { retry: false } });
  const projects = useMemo(() => (projectsQ.data?.status === 200 ? projectsQ.data.data : []), [projectsQ.data]);
  const wanted = params.get("project") ?? ALL;
  const shown = wanted === ALL ? projects : projects.filter((p) => p.id === wanted);

  const lists = useQueries({
    queries: shown.map((p) => ({
      queryKey: ["dbt", ws, "pipelines", p.id, "list", env],
      retry: false,
      queryFn: async () => {
        const r = await dbtListPipelines(ws, p.id, { env, limit: 100 });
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
        skeletonCols={6}
        empty={failed.length > 0 ? <span /> : <EmptyState icon={Workflow} title="No pipelines yet" description="A pipeline runs dbt on a schedule or when data arrives. Add pipelines/<name>.yml to the project, or use New pipeline in its editor." />}
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Status</TableHead>
                <TableHead>Trigger</TableHead>
                <TableHead>Last run</TableHead>
                <TableHead>Partitions (14 days)</TableHead>
                <TableHead>Pool</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map(({ project, item }) => {
                const st = STATUS[item.status];
                return (
                  <TableRow key={`${project.id}/${item.name}`} data-testid={`pipeline-${item.name}`}>
                    <TableCell>
                      <Link to={`/explore/${ws}/dbt/${project.id}/pipelines/${item.name}?env=${env === "production" ? "" : env}`.replace(/\?env=$/, "")} className="font-medium underline-offset-2 hover:underline">
                        {item.name}
                      </Link>
                      {projects.length > 1 ? <div className="text-xs text-muted-foreground">{project.name}</div> : null}
                      {item.error ? <div className="text-xs text-destructive">{item.error.message}</div> : null}
                    </TableCell>
                    <TableCell><StatusBadge tone={st.tone}>{st.label}</StatusBadge></TableCell>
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
