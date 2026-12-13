import { Fragment, useMemo, useState } from "react";
import { Link, useLocation, useParams, useSearchParams } from "react-router-dom";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, History } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { StatusBadge } from "@/components/ui/status-badge";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { dbtListWorkspaceRuns, useDbtListEnvironments, useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { DbtListWorkspaceRunsParams, DbtRunRowDto, DbtRunSource } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { crPath } from "@/routes/dbt/changes/crStatus";
import {
  DEFAULT_SINCE,
  SINCE_OPTIONS,
  STATUS_FILTERS,
  TRIGGER_FILTERS,
  crNumber,
  detailText,
  durationText,
  filtersFromParams,
  isActiveRow,
  isFiltered,
  partitionText,
  rowStatus,
  toParams,
  withProject,
  triggeredByText,
} from "@/routes/dbt/runs/runsModel";

const PAGE = 25;
const POLL_MS = 15_000;
const ALL = "__all";
const SOURCE_LABEL: Record<DbtRunSource["source"], string> = { pipeline: "Pipeline", job: "Job", backfill: "Backfill", ci: "CI" };

async function loadPage(ws: string, params: DbtListWorkspaceRunsParams) {
  const res = await dbtListWorkspaceRuns(ws, params);
  if (res.status !== 200) throw new Error("Could not load runs.");
  return res.data;
}

/** Where a row leads. Job runs have their page; pipeline runs get theirs in a later change; CI goes to its change request. */
function RunName({ ws, r, showProject }: { ws: string; r: DbtRunRowDto; showProject: boolean }) {
  const { search } = useLocation();
  const cls = "rounded-sm text-sm font-medium underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";
  const label = r.kind === "backfill" ? `Backfill ${r.name}` : r.kind === "ci" ? `${r.name} checks` : r.name;
  const n = crNumber(r);
  const to = r.kind === "ci" && n !== null ? crPath(ws, r.project_id, n) : r.kind === "job" || r.kind === "pipeline" ? `/explore/${ws}/dbt/runs/${r.project_id}/${r.id}` : null;
  return (
    <>
      {to ? <Link to={to} state={{ search }} className={cls}>{label}</Link> : <span className="text-sm font-medium">{label}</span>}
      {showProject ? <span className="ml-2 text-xs text-muted-foreground">{r.project_name}</span> : null}
    </>
  );
}

function RunRow({
  ws, r, now, showProject, child, open, onToggle,
}: {
  ws: string; r: DbtRunRowDto; now: number; showProject: boolean; child?: boolean; open?: boolean; onToggle?: () => void;
}) {
  const st = rowStatus(r);
  const detail = detailText(r);
  const rel = r.release_number != null ? `#${r.release_number}` : "—";
  const env = r.env?.name ?? r.schema ?? "—";
  const by = triggeredByText(r.triggered_by);
  const part = partitionText(r);
  return (
    <TableRow data-testid={`run-row-${r.id}`} className={child ? "bg-muted/40" : undefined}>
      <TableCell className="w-32">
        <StatusBadge tone={st.tone}>{st.label}</StatusBadge>
      </TableCell>
      <TableCell className="whitespace-normal">
        <div className={child ? "pl-6" : "flex items-start gap-1"}>
          {r.kind === "backfill" && onToggle ? (
            <button
              type="button"
              onClick={onToggle}
              aria-expanded={open}
              aria-label={`${open ? "Hide" : "Show"} partitions of ${r.name}`}
              className="mt-0.5 rounded-sm text-muted-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              {open ? <ChevronDown className="h-4 w-4" aria-hidden /> : <ChevronRight className="h-4 w-4" aria-hidden />}
            </button>
          ) : null}
          <div className="min-w-0">
            <RunName ws={ws} r={r} showProject={showProject} />
            {detail ? (
              <p className={`break-words text-xs ${detail.tone === "error" ? "text-destructive" : "text-muted-foreground"}`} data-testid={`run-detail-${r.id}`}>
                {detail.text}
              </p>
            ) : null}
            {/* Below 1100px the Env, Release and Triggered by columns are hidden; the same facts sit under the name. */}
            <p className="text-xs text-muted-foreground min-[1100px]:hidden">{[env, rel, by].filter((x) => x !== "—").join(" · ")}</p>
          </div>
        </div>
      </TableCell>
      <TableCell className="hidden text-sm min-[1100px]:table-cell">{env}</TableCell>
      <TableCell className="text-sm">{part}</TableCell>
      <TableCell className="hidden text-sm tabular-nums min-[1100px]:table-cell">{rel}</TableCell>
      <TableCell className="hidden text-sm min-[1100px]:table-cell">{by}</TableCell>
      <TableCell className="text-sm">
        <RelativeTime iso={r.started_at ?? r.queued_at} />
      </TableCell>
      <TableCell className="text-right text-sm tabular-nums">{durationText(r, now) || "—"}</TableCell>
    </TableRow>
  );
}

/** The partitions of one backfill, fetched when its row is opened. */
function ChildRows({ ws, parent, now, cols }: { ws: string; parent: DbtRunRowDto; now: number; cols: number }) {
  const q = useQuery({
    queryKey: ["dbt", ws, "runs", "children", parent.id],
    queryFn: () => loadPage(ws, { parent_id: parent.id, project: [parent.project_id], limit: 100 }),
    retry: false,
  });
  if (q.isLoading) return <TableRow><TableCell colSpan={cols} className="pl-12 text-sm text-muted-foreground">Loading partitions…</TableCell></TableRow>;
  if (q.isError) {
    return (
      <TableRow>
        <TableCell colSpan={cols} className="pl-12 text-sm">
          Could not load the partitions.{" "}
          <Button variant="link" className="h-auto p-0" onClick={() => void q.refetch()}>Retry</Button>
        </TableCell>
      </TableRow>
    );
  }
  return (
    <>
      {(q.data?.items ?? []).map((c) => (
        <RunRow key={c.id} ws={ws} r={c} now={now} showProject={false} child />
      ))}
    </>
  );
}

/**
 * Runs: pipeline and job runs, backfills and (when asked for) CI runs of every project in the workspace, in one table.
 * The filters live in the URL so a link keeps them; the list refreshes itself while something is running.
 */
const nowMs = () => Date.now();

export default function WorkspaceRunsPage() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  const [params, setParams] = useSearchParams();
  const f = filtersFromParams(params);
  const [modelDraft, setModelDraft] = useState(f.model);
  const [pipelineDraft, setPipelineDraft] = useState(f.pipeline);
  const [openIds, setOpenIds] = useState<ReadonlySet<string>>(new Set());
  const allowed = can("dbt:run:read");

  const projectsQ = useDbtListProjects(ws, { query: { retry: false, enabled: allowed } });
  const projects = useMemo(() => (projectsQ.data?.status === 200 ? projectsQ.data.data : []), [projectsQ.data]);

  // Environments are listed per project, so the filter shows when one project is in view.
  const envProject = f.project || (projects.length === 1 ? projects[0].id : "");
  const envsQ = useDbtListEnvironments(ws, envProject, { query: { retry: false, enabled: allowed && !!envProject && can("dbt:environment:read") } });
  const envNames = useMemo(() => (envsQ.data?.status === 200 ? envsQ.data.data.map((e) => e.name) : []), [envsQ.data]);

  // The window is fixed when the filters change, not on every render, so the query key is stable.
  const filterKey = JSON.stringify(f);
  const query = useInfiniteQuery({
    queryKey: ["dbt", ws, "runs", filterKey],
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam }) => loadPage(ws, { ...toParams(f, nowMs(), PAGE), ...(pageParam ? { cursor: pageParam } : {}) }),
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    enabled: allowed,
    retry: false,
    refetchInterval: (q) => (q.state.data?.pages.some((p) => p.items.some(isActiveRow)) ? POLL_MS : false),
  });
  const pages = useMemo(() => query.data?.pages ?? [], [query.data]);
  const rows = useMemo(() => pages.flatMap((p) => p.items), [pages]);
  const sources = pages[0]?.sources ?? [];
  const hiddenCi = pages[0]?.hidden?.ci ?? null;
  const showProject = new Set(rows.map((r) => r.project_id)).size > 1;
  const now = query.dataUpdatedAt || 0;

  if (!allowed || isForbidden(query.error)) {
    return <Forbidden reason={isForbidden(query.error) ? refusalReason(query.error, "You need the dbt:run:read permission to see runs.") : "You need the dbt:run:read permission to see runs."} />;
  }

  const set = (key: string, v: string | null) =>
    setParams((prev) => { const n = new URLSearchParams(prev); if (v) n.set(key, v); else n.delete(key); return n; }, { replace: true });
  const filtered = isFiltered(f);
  const broken = sources.filter((s) => s.status === "error");
  const noCi = sources.some((s) => s.source === "ci" && s.status === "forbidden") && f.ci;
  const COLS = 8;

  const pick = (label: string, id: string, value: string, onChange: (v: string) => void, all: string, options: readonly { value: string; label: string }[], width = "w-44") => (
    <div className="space-y-1">
      <Label htmlFor={id} className="text-xs text-muted-foreground">{label}</Label>
      <Select value={value || ALL} onValueChange={(v) => onChange(v === ALL ? "" : v)}>
        <SelectTrigger id={id} className={width}><SelectValue /></SelectTrigger>
        <SelectContent>
          <SelectItem value={ALL}>{all}</SelectItem>
          {options.map((o) => <SelectItem key={o.value} value={o.value}>{o.label}</SelectItem>)}
        </SelectContent>
      </Select>
    </div>
  );

  return (
    <ListPageShell title="Runs" description="Pipeline, job and backfill runs across your projects. CI runs are hidden unless you include them.">
      <div className="space-y-4">
        <form
          className="flex flex-wrap items-end gap-3"
          onSubmit={(e) => { e.preventDefault(); set("model", modelDraft.trim() || null); set("pipeline", pipelineDraft.trim() || null); }}
        >
          <div className="space-y-1">
            <Label htmlFor="runs-model" className="text-xs text-muted-foreground">Model</Label>
            <Input id="runs-model" className="w-52 font-mono" placeholder="e.g. fct_revenue" value={modelDraft} onChange={(e) => setModelDraft(e.target.value)} onBlur={() => set("model", modelDraft.trim() || null)} />
          </div>
          <div className="space-y-1">
            <Label htmlFor="runs-pipeline" className="text-xs text-muted-foreground">Pipeline</Label>
            <Input id="runs-pipeline" className="w-44" placeholder="e.g. daily_sales" value={pipelineDraft} onChange={(e) => setPipelineDraft(e.target.value)} onBlur={() => set("pipeline", pipelineDraft.trim() || null)} />
          </div>
          {projects.length > 1 ? pick("Project", "runs-project", f.project, (v) => setParams((prev) => withProject(prev, v), { replace: true }), "All projects", projects.map((p) => ({ value: p.id, label: p.name }))) : null}
          {envProject && envNames.length > 0 ? pick("Environment", "runs-env", f.env, (v) => set("env", v || null), "All environments", envNames.map((n) => ({ value: n, label: n })), "w-40") : null}
          {pick("Status", "runs-status", f.status, (v) => set("status", v || null), "All statuses", STATUS_FILTERS)}
          {pick("Triggered by", "runs-by", f.by, (v) => set("by", v || null), "Anyone or anything", TRIGGER_FILTERS)}
          {pick("Period", "runs-since", f.since === DEFAULT_SINCE ? "" : f.since, (v) => set("since", v || null), SINCE_OPTIONS[0].label, SINCE_OPTIONS.slice(1))}
          {can("dbt:cr:read") ? (
            <div className="flex items-center gap-2 pb-2">
              <Switch id="runs-ci" checked={f.ci} onCheckedChange={(v) => set("ci", v ? "1" : null)} />
              <Label htmlFor="runs-ci" className="font-normal">
                Include CI
                {!f.ci && hiddenCi ? <span className="ml-2 text-xs text-muted-foreground" data-testid="runs-ci-hidden">{hiddenCi} hidden</span> : null}
              </Label>
            </div>
          ) : null}
          {filtered || f.since !== DEFAULT_SINCE ? (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => { setModelDraft(""); setPipelineDraft(""); setParams({}, { replace: true }); }}
            >
              Clear filters
            </Button>
          ) : null}
        </form>

        {broken.map((s) => (
          <Alert key={s.source} variant="destructive" data-testid={`runs-source-${s.source}`}>
            <AlertDescription className="flex flex-wrap items-center gap-2">
              {SOURCE_LABEL[s.source]} runs could not be loaded. The rows below are the rest.
              <Button variant="outline" size="sm" onClick={() => void query.refetch()}>Retry</Button>
            </AlertDescription>
          </Alert>
        ))}

        {noCi ? (
          <Alert data-testid="runs-source-ci-forbidden">
            <AlertDescription>CI runs are not shown: you need the dbt:cr:read permission to see them.</AlertDescription>
          </Alert>
        ) : null}

        <ListStates
          isLoading={query.isLoading || projectsQ.isLoading}
          isError={query.isError}
          error={query.error}
          errorText="Could not load runs."
          hasData={rows.length > 0}
          skeletonCols={6}
          empty={
            <EmptyState
              icon={History}
              title={filtered ? "No run matches these filters" : f.since === "all" ? "No runs yet" : `No runs in the ${SINCE_OPTIONS.find((o) => o.value === f.since)!.label.toLowerCase()}`}
              description={
                filtered ? "Clear a filter to see more." : f.since === "all" ? "Runs appear here after a pipeline runs or a change request is checked." : "Look further back to see older runs."
              }
              action={!filtered && f.since !== "all" ? <Button variant="outline" size="sm" onClick={() => set("since", f.since === "24h" ? "7d" : "all")}>{f.since === "24h" ? "Show last 7 days" : "Show all time"}</Button> : undefined}
            />
          }
        >
          <ScrollX>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Status</TableHead>
                  <TableHead>Run</TableHead>
                  <TableHead className="hidden min-[1100px]:table-cell">Env</TableHead>
                  <TableHead>Partition</TableHead>
                  <TableHead className="hidden min-[1100px]:table-cell">Release</TableHead>
                  <TableHead className="hidden min-[1100px]:table-cell">Triggered by</TableHead>
                  <TableHead>Started</TableHead>
                  <TableHead className="text-right">Duration</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {rows.map((r) => {
                  const open = openIds.has(r.id);
                  return (
                    <Fragment key={r.id}>
                      <RunRow
                        ws={ws} r={r} now={now} showProject={showProject} open={open}
                        onToggle={() => setOpenIds((prev) => { const n = new Set(prev); if (n.has(r.id)) n.delete(r.id); else n.add(r.id); return n; })}
                      />
                      {open ? <ChildRows ws={ws} parent={r} now={now} cols={COLS} /> : null}
                    </Fragment>
                  );
                })}
              </TableBody>
            </Table>
          </ScrollX>
          <div className="flex items-center justify-between pt-3 text-sm text-muted-foreground">
            <span>{rows.length} {rows.length === 1 ? "run" : "runs"}{query.hasNextPage ? " loaded" : ""}</span>
            {query.hasNextPage ? (
              <Button variant="outline" size="sm" disabled={query.isFetchingNextPage} onClick={() => void query.fetchNextPage()}>
                {query.isFetchingNextPage ? "Loading…" : "Load more"}
              </Button>
            ) : null}
          </div>
        </ListStates>
      </div>
    </ListPageShell>
  );
}
