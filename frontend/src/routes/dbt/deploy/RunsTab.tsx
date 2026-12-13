import { useMemo, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router-dom";
import { AlertTriangle, BookOpen, History } from "lucide-react";
import { useInfiniteQuery } from "@tanstack/react-query";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { StatusBadge } from "@/components/ui/status-badge";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { dbtListRuns, useDbtListEnvironments, useDbtListJobs, useDbtListReleases } from "@/api/generated/dbt/dbt";
import type { DbtListRunsParams, DbtRunDto, DbtRunStatus } from "@/api/generated/model";
import { useMe } from "@/api/hooks";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import {
  RUN_STATUSES,
  RUN_STATUS_LABEL,
  RUN_STATUS_TONE,
  isActiveRun,
  runDuration,
  triggerText,
  shortSha,
} from "@/routes/dbt/deploy/runStatus";
import { RUNNING_HEAD, RUNNING_HEAD_HINT, releaseLabel } from "@/routes/dbt/deploy/deployStatus";

const ALL = "all";
const PAGE = 25;
/** While a run in the list is queued or running, the list refreshes at this pace. */
export const RUNS_POLL_MS = 2000;

/** Prefix of every runs list query of a project: invalidate it after a run starts or is cancelled. */
export const runsListKey = (ws: string, projectId: string) => ["dbt", ws, "runs", projectId] as const;

/**
 * Runs of a project, newest first (`dbt:run:read`). Filters are job, environment and status; the
 * server pages by cursor, so "Load more" asks for the next page. The job and environment filters
 * come from the jobs and environments lists, which need their own read permissions: without them
 * the filter is left out and the run shows a short id instead of a name.
 */
export function RunsTab({ ws, projectId }: { ws: string; projectId: string }) {
  const can = useWorkspacePermission();
  const navigate = useNavigate();
  const me = useMe().data?.user_id;
  // `?job=<id>` opens the tab already filtered: the Jobs tab links here for one job's history.
  const [searchParams] = useSearchParams();
  const [job, setJob] = useState(searchParams.get("job") ?? ALL);
  const [environment, setEnvironment] = useState(ALL);
  const [status, setStatus] = useState<string>(ALL);

  const jobsQuery = useDbtListJobs(ws, projectId, undefined, { query: { retry: false, enabled: can("dbt:job:read") } });
  const jobs = useMemo(() => (jobsQuery.data?.status === 200 ? jobsQuery.data.data : []), [jobsQuery.data]);
  const envQuery = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: can("dbt:environment:read") } });
  const environments = useMemo(() => (envQuery.data?.status === 200 ? envQuery.data.data : []), [envQuery.data]);
  // The release a run executed, by label; without `dbt:release:read` the column shows the commit alone.
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false, enabled: can("dbt:release:read") } });
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const jobName = (id: string | null | undefined) => (id ? (jobs.find((j) => j.id === id)?.name ?? `Job ${id.slice(0, 8)}`) : "Pipeline");
  const envName = (id: string) => environments.find((e) => e.id === id)?.name ?? "—";

  const params: DbtListRunsParams = {
    limit: PAGE,
    ...(job !== ALL ? { job } : {}),
    ...(environment !== ALL ? { environment } : {}),
    ...(status !== ALL ? { status: [status as DbtRunStatus] } : {}),
  };
  const query = useInfiniteQuery({
    queryKey: [...runsListKey(ws, projectId), params],
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }) => {
      const res = await dbtListRuns(ws, projectId, { ...params, ...(pageParam ? { cursor: pageParam } : {}) });
      if (res.status !== 200) throw new Error("Could not load runs.");
      return res.data;
    },
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    retry: false,
    refetchInterval: (q) => (q.state.data?.pages.some((p) => p.items.some((r) => isActiveRun(r.status))) ? RUNS_POLL_MS : false),
  });
  const runs: DbtRunDto[] = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);
  const filtered = job !== ALL || environment !== ALL || status !== ALL;

  const picker = (label: string, id: string, value: string, set: (v: string) => void, all: string, options: [string, string][]) => (
    <div className="space-y-1">
      <Label htmlFor={id} className="text-xs text-muted-foreground">
        {label}
      </Label>
      <Select value={value} onValueChange={(v) => v && set(v)}>
        <SelectTrigger id={id} className="w-44">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ALL}>{all}</SelectItem>
          {options.map(([v, text]) => (
            <SelectItem key={v} value={v}>
              {text}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );

  return (
    <section className="mt-4 space-y-3" aria-label="Runs">
      <div className="flex flex-wrap items-end gap-3">
        {can("dbt:job:read") ? picker("Job", "runs-job", job, setJob, "All jobs", jobs.map((j) => [j.id, j.name])) : null}
        {can("dbt:environment:read")
          ? picker("Environment", "runs-env", environment, setEnvironment, "All environments", environments.map((e) => [e.id, e.name]))
          : null}
        {picker("Status", "runs-status", status, setStatus, "All statuses", RUN_STATUSES.map((s) => [s, RUN_STATUS_LABEL[s]]))}
        <Button asChild variant="outline" size="sm" className="ml-auto">
          <Link to="docs">
            <BookOpen className="mr-1 h-4 w-4" /> Project docs
          </Link>
        </Button>
        {filtered ? (
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              setJob(ALL);
              setEnvironment(ALL);
              setStatus(ALL);
            }}
          >
            Clear filters
          </Button>
        ) : null}
      </div>
      <ListStates
        isLoading={query.isLoading}
        isError={query.isError}
        error={dbtErrorKind(query.error) === "not_implemented" ? new Error("Runs are not available on this server yet.") : query.error}
        errorText="Could not load runs."
        hasData={runs.length > 0}
        skeletonCols={7}
        empty={
          <EmptyState
            icon={History}
            title={filtered ? "No run matches these filters" : "No runs yet"}
            description={filtered ? "Clear a filter to see more." : "A run appears here when a job starts, on its schedule or from Run now on the Jobs tab."}
          />
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Run</TableHead>
                <TableHead>Status</TableHead>
                <TableHead>Job</TableHead>
                <TableHead>Environment</TableHead>
                <TableHead>Started by</TableHead>
                <TableHead>Queued</TableHead>
                <TableHead>Duration</TableHead>
                <TableHead>Release</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {runs.map((r) => (
                <TableRow key={r.id} className="cursor-pointer" onClick={() => navigate(`/pipelines/${ws}/runs/${projectId}/${r.id}`)}>
                  <TableCell>
                    <Link to={`/pipelines/${ws}/runs/${projectId}/${r.id}`} onClick={(e) => e.stopPropagation()} className="font-mono text-xs underline-offset-2 hover:underline" aria-label={`Open run ${r.id.slice(0, 8)}`}>
                      {r.id.slice(0, 8)}
                    </Link>
                  </TableCell>
                  <TableCell>
                    <span className="inline-flex items-center gap-2">
                      <StatusBadge tone={RUN_STATUS_TONE[r.status]}>{RUN_STATUS_LABEL[r.status]}</StatusBadge>
                      {r.overlap_skipped ? <Badge variant="outline">Skipped: overlap</Badge> : null}
                    </span>
                  </TableCell>
                  <TableCell className="font-medium">{jobName(r.job_id)}</TableCell>
                  <TableCell>{envName(r.environment_id)}</TableCell>
                  <TableCell className="text-sm"><span title={r.triggered_by.user ?? undefined}>{triggerText(r.triggered_by, me)}</span></TableCell>
                  <TableCell className="text-sm">
                    <RelativeTime iso={r.queued_at} />
                  </TableCell>
                  <TableCell className="text-sm">{runDuration(r.started_at, r.finished_at) || "—"}</TableCell>
                  <TableCell className="text-sm">
                    {r.release_id ? (
                      <span className="font-mono text-xs">
                        {releaseLabel(releases, r.release_id)}
                        {r.git_sha ? ` ${shortSha(r.git_sha)}` : ""}
                      </span>
                    ) : (
                      <span className="inline-flex items-center gap-1" title="The environment had no release pinned, so this run used the branch head.">
                        <AlertTriangle aria-hidden="true" className="h-4 w-4" /> {RUNNING_HEAD}
                                <span className="text-xs font-normal text-muted-foreground">{RUNNING_HEAD_HINT}</span>
                        {r.git_sha ? <span className="font-mono text-xs"> {shortSha(r.git_sha)}</span> : null}
                      </span>
                    )}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </ScrollX>
        {query.hasNextPage ? (
          <Button variant="outline" size="sm" onClick={() => void query.fetchNextPage()} disabled={query.isFetchingNextPage}>
            {query.isFetchingNextPage ? "Loading…" : "Load more"}
          </Button>
        ) : null}
      </ListStates>
    </section>
  );
}
