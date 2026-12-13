import { useState, type ReactNode } from "react";
import { errorText } from "@/lib/errorText";
import { Link } from "react-router-dom";
import { useInfiniteQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { AlertTriangle, CheckCircle2, CircleHelp, RefreshCw, XCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { dbtCheckFreshness, dbtHealthFailures, dbtRerunRun } from "@/api/generated/dbt/dbt";
import type { DbtFreshnessDto, DbtHealthFailure, DbtHealthFailurePage, DbtProjectHealth, DbtSlowModel } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { DBT_NOT_CONFIGURED_MESSAGE, isDbtNotConfigured } from "@/components/dbt/dbtErrors";
import { catalogPath, hasCatalogPage, FAILURE_VIEW, FRESHNESS_VIEW, changeText, countText, policyText, runPath, secondsText, sortFreshness } from "@/routes/dbt/observability/obsModel";
import { AlertMeButton } from "@/components/dbt/alerts/AlertMeButton";
import { Spark } from "@/routes/dbt/observability/Spark";
import type { PartitionRowWithLastRun } from "@/routes/dbt/observability/lastRunFailedTemp";

const RERUN_WHY: Record<string, string> = {
  not_failed: "Nothing failed in this run.",
  release_not_active: "The environment no longer runs this release.",
  artifact_expired: "The run's results were cleaned up.",
  running: "A run is in progress.",
};

export function Region({ id, title, hint, children, open }: { id: string; title: string; hint?: string; children: ReactNode; open: boolean }) {
  return (
    <section id={`health-${id}`} aria-labelledby={`health-${id}-h`} data-testid={`region-${id}`} data-open={open} className="scroll-mt-4 rounded-lg border bg-card">
      <header className="border-b px-4 py-3">
        <h2 id={`health-${id}-h`} className="text-base font-semibold">
          {title}
        </h2>
        {hint ? <p className="text-xs text-muted-foreground">{hint}</p> : null}
      </header>
      <div className="p-4">{children}</div>
    </section>
  );
}

function RerunButton({ ws, projectId, f }: { ws: string; projectId: string; f: DbtHealthFailure }) {
  const qc = useQueryClient();
  const m = useMutation({
    mutationFn: async () => {
      const r = await dbtRerunRun(ws, projectId, f.last_run_id, { from: "failed" });
      if (r.status !== 202) throw new ApiError(r.status, "Could not start the rerun.");
    },
    onSuccess: () => {
      toast.success(`Rerun of ${f.name} started.`);
      void qc.invalidateQueries({ queryKey: ["dbt", ws] });
    },
    onError: (e) => toast.error(isDbtNotConfigured(e) ? DBT_NOT_CONFIGURED_MESSAGE : e instanceof ApiError && e.status === 501 ? "Rerun is not available on this server yet." : (e as Error).message),
  });
  const blocked = !f.rerun.can;
  const why = f.rerun.reason ? RERUN_WHY[f.rerun.reason] : undefined;
  return (
    <Button size="sm" variant="outline" disabled={blocked || m.isPending} title={blocked ? why : undefined} onClick={() => m.mutate()} aria-label={`Rerun ${f.name} from failed`}>
      Rerun from failed
    </Button>
  );
}

/** The name of a node, a link to its catalog page when it has one (a test opens the model it guards). */
function NodeLink({ ws, projectId, envId, node, name, tab }: { ws: string; projectId: string; envId: string | undefined; node: string; name: string; tab?: string }) {
  if (!hasCatalogPage(node)) return <p className="text-sm font-medium">{name}</p>;
  return (
    <Link to={catalogPath(ws, projectId, node, { env: envId, tab })} className="text-sm font-medium hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
      {name}
    </Link>
  );
}

function FailureRow({ ws, projectId, envId, f }: { ws: string; projectId: string; envId: string | undefined; f: DbtHealthFailure }) {
  const v = FAILURE_VIEW[f.kind];
  return (
    <TableRow data-testid={`failure-${f.unique_id}`}>
      <TableCell className="whitespace-normal">
        <NodeLink ws={ws} projectId={projectId} envId={envId} node={f.unique_id} name={f.name} />
        {f.attached_node ? (
          <p className="text-xs text-muted-foreground">
            on{" "}
            {hasCatalogPage(f.attached_node) ? (
              <Link to={catalogPath(ws, projectId, f.attached_node, { env: envId, tab: "tests" })} className="underline">
                {f.attached_node.split(".").pop()}
              </Link>
            ) : (
              f.attached_node.split(".").pop()
            )}
          </p>
        ) : null}
        {f.last_error_short ? <p className="break-words text-xs text-muted-foreground">{f.last_error_short}</p> : null}
      </TableCell>
      <TableCell>
        <StatusBadge tone={v.tone} icon={f.kind === "test_warn" ? AlertTriangle : XCircle}>
          {v.label}
        </StatusBadge>
      </TableCell>
      <TableCell className="text-sm tabular-nums">{f.count_today}×</TableCell>
      <TableCell className="whitespace-normal text-sm">{f.failing_since ? <RelativeTime iso={f.failing_since.at} /> : <span className="text-muted-foreground">—</span>}</TableCell>
      <TableCell className="text-sm">{f.pipeline ?? "—"}</TableCell>
      <TableCell className="text-right">
        <div className="flex justify-end gap-2">
          <Button size="sm" variant="outline" asChild>
            <Link to={runPath(ws, projectId, f.last_run_id)} aria-label={`Open the last run of ${f.name}`}>
              Open run
            </Link>
          </Button>
          <RerunButton ws={ws} projectId={projectId} f={f} />
          <AlertMeButton ws={ws} projectId={projectId} envId={envId} preset={{ kind: "node_failed", node: hasCatalogPage(f.unique_id) ? { uniqueId: f.unique_id, name: f.name } : f.attached_node && hasCatalogPage(f.attached_node) ? { uniqueId: f.attached_node, name: f.attached_node.split(".").pop() ?? f.attached_node } : null }} ariaLabel={`Alert me about ${f.name}`} />
        </div>
      </TableCell>
    </TableRow>
  );
}

export function FailuresRegion({ ws, projectId, envId, day, health }: { ws: string; projectId: string; envId: string | undefined; day: string; health: DbtProjectHealth }) {
  const [all, setAll] = useState(false);
  const q = useInfiniteQuery({
    queryKey: ["dbt", ws, projectId, "failures", envId, day],
    enabled: all,
    retry: false,
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (p: DbtHealthFailurePage) => p.next_cursor ?? undefined,
    queryFn: async ({ pageParam }): Promise<DbtHealthFailurePage> => {
      const r = await dbtHealthFailures(ws, projectId, { ...(envId ? { env: envId } : {}), day, ...(pageParam ? { cursor: pageParam } : {}) });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the failures.");
      return r.data;
    },
  });
  const items = all && q.data ? q.data.pages.flatMap((p) => p.items) : health.failures_preview;
  const t = health.totals;
  if (health.failures_total === 0) {
    return (
      <p className="flex items-center gap-2 text-sm" data-testid="nothing-failed">
        <CheckCircle2 className="h-4 w-4 text-success" aria-hidden />
        {t.runs === 0
          ? "No runs on this day."
          : t.failed_runs > 0
            ? `${t.failed_runs} of ${t.runs} runs failed, but no model or test failure was recorded for them. Open Runs to see why.`
            : `Nothing failed (${t.runs} runs, ${t.tests_passed} tests passed).`}
      </p>
    );
  }
  return (
    <>
      <ScrollX>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Node</TableHead>
              <TableHead>Kind</TableHead>
              <TableHead>Today</TableHead>
              <TableHead>Failing since</TableHead>
              <TableHead>Pipeline</TableHead>
              <TableHead className="text-right">Actions</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {items.map((f) => (
              <FailureRow key={f.unique_id} ws={ws} projectId={projectId} envId={envId} f={f} />
            ))}
          </TableBody>
        </Table>
      </ScrollX>
      {all && q.isLoading ? <Skeleton className="mt-2 h-8 w-full" /> : null}
      {all && q.isError ? (
        <Alert variant="destructive" className="mt-2">
          <AlertDescription>{errorText(q.error, "Could not load the failures.")}</AlertDescription>
        </Alert>
      ) : null}
      <div className="mt-3 flex items-center gap-3 text-sm text-muted-foreground">
        <span data-testid="failures-count">
          Showing {items.length} of {health.failures_total}
        </span>
        {!all && health.failures_total > health.failures_preview.length ? (
          <Button size="sm" variant="outline" onClick={() => setAll(true)}>
            Show all failures
          </Button>
        ) : null}
        {all && q.hasNextPage ? (
          <Button size="sm" variant="outline" onClick={() => void q.fetchNextPage()} disabled={q.isFetchingNextPage}>
            Load more
          </Button>
        ) : null}
      </div>
    </>
  );
}

const FRESH_ICON = { error: XCircle, warn: AlertTriangle, unknown: CircleHelp, fresh: CheckCircle2, not_configured: CircleHelp } as const;

/** The sentence for a refused Check now: the shared "not switched on" text for 503, plain words for the other known answers. */
function checkNowError(e: unknown): string {
  if (isDbtNotConfigured(e)) return DBT_NOT_CONFIGURED_MESSAGE;
  if (e instanceof ApiError && e.code === "freshness_check_running") return "A freshness check is already running here.";
  if (e instanceof ApiError && e.code === "freshness_not_configured") return "This source has no freshness rule, so there is nothing to check.";
  if (e instanceof ApiError && e.status === 501) return "Check now is not available on this server yet.";
  return errorText(e, "Could not start the check.");
}

function CheckNow({ ws, projectId, envId, f }: { ws: string; projectId: string; envId: string; f: DbtFreshnessDto }) {
  const qc = useQueryClient();
  const m = useMutation({
    mutationFn: async () => {
      const r = await dbtCheckFreshness(ws, projectId, envId, { select: [f.unique_id] });
      if (r.status !== 202) throw new ApiError(r.status, "Could not start the check.");
    },
    onSuccess: () => {
      toast.success(`Checking ${f.name}. The run shows in Runs.`);
      void qc.invalidateQueries({ queryKey: ["dbt", ws, projectId] });
    },
    onError: (e) => toast.error(checkNowError(e)),
  });
  return (
    <Button size="sm" variant="outline" disabled={m.isPending} onClick={() => m.mutate()} aria-label={`Check ${f.name} now`}>
      <RefreshCw aria-hidden /> Check now
    </Button>
  );
}

export function FreshnessRegion({ ws, projectId, envId, health, canCheck }: { ws: string; projectId: string; envId: string | undefined; health: DbtProjectHealth; canCheck: boolean }) {
  const rows = sortFreshness(health.freshness);
  if (rows.length === 0) {
    return (
      <p className="text-sm text-muted-foreground" data-testid="freshness-empty">
        No source or model has a freshness policy. Write one in the project's YAML (<code>freshness:</code> on a source, <code>config.meta.egret.freshness</code> on a model); it goes through a change request like any code.
      </p>
    );
  }
  return (
    <>
      <ScrollX>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Name</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>Policy</TableHead>
              <TableHead>Last data</TableHead>
              <TableHead>Late by</TableHead>
              <TableHead>Checked</TableHead>
              <TableHead className="text-right">Actions</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((f) => {
              const v = FRESHNESS_VIEW[f.status];
              return (
                <TableRow key={f.unique_id} data-testid={`fresh-${f.unique_id}`}>
                  <TableCell className="whitespace-normal">
                    <NodeLink ws={ws} projectId={projectId} envId={envId} node={f.unique_id} name={f.name} tab="freshness" />
                    <p className="text-xs text-muted-foreground">{f.resource_type}</p>
                    {f.error ? <p className="text-xs text-destructive">{f.error}</p> : null}
                  </TableCell>
                  <TableCell>
                    <StatusBadge tone={v.tone} icon={FRESH_ICON[f.status]}>
                      {v.label}
                    </StatusBadge>
                  </TableCell>
                  <TableCell className="text-sm">{policyText(f.policy)}</TableCell>
                  <TableCell className="text-sm">{f.last_loaded_at ? <RelativeTime iso={f.last_loaded_at} /> : "Never"}</TableCell>
                  <TableCell className="text-sm tabular-nums">{secondsText(f.lag_s)}</TableCell>
                  <TableCell className="text-sm">{f.checked_at ? <RelativeTime iso={f.checked_at} /> : "Not checked"}</TableCell>
                  <TableCell className="text-right">
                    <div className="flex justify-end gap-2">
                    <AlertMeButton ws={ws} projectId={projectId} envId={envId} preset={{ kind: "freshness_error", node: { uniqueId: f.unique_id, name: f.name } }} ariaLabel={`Alert me about ${f.name}`} />
                    {f.resource_type === "source" && envId ? (
                      <span title={canCheck ? undefined : "You need the dbt:job:run permission."}>
                        {canCheck ? <CheckNow ws={ws} projectId={projectId} envId={envId} f={f} /> : (
                          <Button size="sm" variant="outline" disabled aria-label={`Check ${f.name} now`}>
                            <RefreshCw aria-hidden /> Check now
                          </Button>
                        )}
                      </span>
                    ) : null}
                    </div>
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </ScrollX>
      {health.freshness_total > rows.length ? <p className="mt-2 text-xs text-muted-foreground">Showing {rows.length} of {health.freshness_total}.</p> : null}
    </>
  );
}

const CELL_CLS: Record<string, string> = {
  ready: "bg-success/60",
  running: "bg-primary/60",
  queued: "bg-primary/30",
  failed: "bg-destructive/70",
  missing: "border border-dashed border-destructive bg-transparent",
  waiting_asset: "bg-highlight/40",
};
const CELL_WORD: Record<string, string> = { ready: "ready", running: "running", queued: "queued", failed: "failed", missing: "missing", waiting_asset: "waiting for data" };

/** Why a pipeline is failing: its latest run (inside the 7 days) did not finish well. Plain text, one line. */
function LastRunFailed({ ws, projectId, f }: { ws: string; projectId: string; f: NonNullable<PartitionRowWithLastRun["last_run_failed"]> }) {
  const timedOut = f.status === "timed_out";
  return (
    <div className="min-w-0 text-sm" data-testid="last-run-failed" data-status={f.status}>
      <p>
        <span className="font-medium text-destructive">{timedOut ? "Latest run timed out" : "Latest run failed"}</span>{" "}
        <RelativeTime iso={f.finished_at} className="text-muted-foreground" />
        {" · "}
        <Link className="underline" to={runPath(ws, projectId, f.run_id)}>Open the run</Link>
      </p>
      {f.error_short ? <p className="truncate text-xs text-muted-foreground" title={f.error_short}>{f.error_short}</p> : null}
    </div>
  );
}

export function PartitionsRegion({ ws, projectId, rows }: { ws: string; projectId: string; rows: PartitionRowWithLastRun[] }) {
  if (rows.length === 0) return <p className="text-sm text-muted-foreground" data-testid="partitions-empty">No pipeline has partitions in this environment.</p>;
  return (
    <ScrollX>
      <ul className="space-y-3" data-testid="partition-grid">
        {rows.map((r) => (
          <li key={r.pipeline} className="flex items-center gap-3">
            <span className="w-36 shrink-0 truncate text-sm font-medium">{r.pipeline}</span>
            <ul className="flex gap-1">
              {r.cells.map((c) => (
                <li
                  key={c.key}
                  title={`${c.key}: ${CELL_WORD[c.status] ?? c.status}`}
                  aria-label={`${r.pipeline} ${c.key}: ${CELL_WORD[c.status] ?? c.status}`}
                  data-status={c.status}
                  className={`flex h-7 w-9 items-center justify-center rounded text-xs tabular-nums ${CELL_CLS[c.status] ?? "bg-muted"}`}
                >
                  {c.key.slice(-2)}
                </li>
              ))}
            </ul>
            {r.last_run_failed ? <LastRunFailed ws={ws} projectId={projectId} f={r.last_run_failed} /> : null}
          </li>
        ))}
      </ul>
    </ScrollX>
  );
}

export function SlowestRegion({ rows }: { rows: DbtSlowModel[] }) {
  if (rows.length === 0) return <p className="text-sm text-muted-foreground" data-testid="slowest-empty">No model was built on this day.</p>;
  return (
    <ScrollX>
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Model</TableHead>
            <TableHead className="text-right">Build time</TableHead>
            <TableHead className="text-right">14-day median</TableHead>
            <TableHead className="text-right">Change</TableHead>
            <TableHead>14 days</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {rows.map((m) => (
            <TableRow key={m.unique_id} data-testid={`slow-${m.unique_id}`}>
              <TableCell className="text-sm font-medium">{m.name}</TableCell>
              <TableCell className="text-right text-sm tabular-nums">{secondsText(m.duration_s)}</TableCell>
              <TableCell className="text-right text-sm tabular-nums">{secondsText(m.median_14d_s)}</TableCell>
              <TableCell className={`text-right text-sm tabular-nums ${(m.change_pct ?? 0) > 50 ? "font-medium text-destructive" : ""}`}>{changeText(m.change_pct)}</TableCell>
              <TableCell>
                <Spark values={m.trend} label={`${m.name} build time, last 14 days`} />
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </ScrollX>
  );
}

export { countText };
