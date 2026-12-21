import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { dbtGetCatalogNodeFreshness, dbtGetCatalogNodeHistory, dbtGetCatalogNodeTests } from "@/api/generated/dbt/dbt";
import type { DbtCatalogNode, DbtModelRunStatus, DbtNodeFreshness, DbtNodeHistory, DbtNodeTests } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { FRESHNESS_VIEW, countText, policyText, runPath, secondsText } from "@/routes/dbt/observability/obsModel";
import { Spark } from "@/routes/dbt/observability/Spark";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { FreshnessPolicyDialog } from "./FreshnessPolicyDialog";

type TabProps = { ws: string; projectId: string; envId: string | undefined; node: DbtCatalogNode };

const RUN_TONE: Record<DbtModelRunStatus, { label: string; tone: StatusTone }> = {
  success: { label: "Success", tone: "success" },
  pass: { label: "Pass", tone: "success" },
  warn: { label: "Warn", tone: "highlight" },
  error: { label: "Error", tone: "destructive" },
  fail: { label: "Failed", tone: "destructive" },
  skipped: { label: "Skipped", tone: "inactive" },
};

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div>
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd className="text-sm">{children}</dd>
    </div>
  );
}

function Loading() {
  return <Skeleton className="h-32 w-full" data-testid="tab-loading" />;
}

function Failed({ error, retry }: { error: unknown; retry: () => void }) {
  return (
    <Alert variant="destructive" data-testid="tab-error">
      <AlertDescription className="flex items-center justify-between gap-3">
        <span>{errorText(error, "Could not load this tab.")}</span>
        <Button size="sm" variant="outline" onClick={retry}>
          Retry
        </Button>
      </AlertDescription>
    </Alert>
  );
}

export function OverviewTab({ ws, projectId, node: n }: TabProps) {
  return (
    <div className="space-y-6">
      <dl className="grid grid-cols-2 gap-4 md:grid-cols-4" data-testid="overview-facts">
        <Fact label="Owner">{n.owner ?? "—"}</Fact>
        <Fact label="Layer">{n.layer ?? "—"}</Fact>
        <Fact label="Grain">{n.grain ?? "—"}</Fact>
        <Fact label="Unique key">{n.unique_key?.length ? n.unique_key.join(", ") : "—"}</Fact>
        <Fact label="Partition">{n.partition ?? "—"}</Fact>
        <Fact label="Access">{n.access ?? "—"}</Fact>
        <Fact label="File">
          <span className="break-all font-mono text-xs">{n.original_file_path ?? n.path ?? "—"}</span>
        </Fact>
        <Fact label="Tags">{n.tags.length ? n.tags.join(", ") : "—"}</Fact>
      </dl>
      {n.description ? <p className="max-w-prose text-sm">{n.description}</p> : null}
      <section aria-labelledby="last7" className="rounded-lg border bg-card p-4">
        <h2 id="last7" className="mb-2 text-sm font-semibold">
          Last 7 days
        </h2>
        <dl className="grid grid-cols-2 gap-4 md:grid-cols-4" data-testid="last7">
          <Fact label="Runs">{n.last_7d.runs}</Fact>
          <Fact label="Success">{n.last_7d.success_pct === null || n.last_7d.success_pct === undefined ? "—" : `${Math.round(n.last_7d.success_pct)}%`}</Fact>
          <Fact label="Median build time">{secondsText(n.last_7d.median_duration_s)}</Fact>
          <Fact label="Rows, last build">{countText(n.last_7d.last_rows)}</Fact>
        </dl>
        {n.last_build ? (
          <p className="mt-3 text-sm text-muted-foreground">
            Last build <RelativeTime iso={n.last_build.at} /> ·{" "}
            <Link className="underline" to={runPath(ws, projectId, n.last_build.run_id)}>
              open the run
            </Link>
          </p>
        ) : (
          <p className="mt-3 text-sm text-muted-foreground">This node has not been built in this environment.</p>
        )}
      </section>
      {n.columns.length > 0 ? (
        <section aria-labelledby="cols">
          <h2 id="cols" className="mb-2 text-sm font-semibold">
            Columns
          </h2>
          <ScrollX>
            <Table data-testid="columns-table">
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Type</TableHead>
                  <TableHead>Description</TableHead>
                  <TableHead>Tests</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {n.columns.map((c) => (
                  <TableRow key={c.name}>
                    <TableCell className="font-mono text-xs">{c.name}</TableCell>
                    <TableCell className="text-sm">{c.data_type ?? "—"}</TableCell>
                    <TableCell className="whitespace-normal text-sm">{c.description ?? "—"}</TableCell>
                    <TableCell className="whitespace-normal text-sm">{c.tests.length ? c.tests.join(", ") : "—"}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </ScrollX>
        </section>
      ) : null}
    </div>
  );
}

/** Build time per day as bars, a dot above a day with a failure, and a line where a release was deployed. */
function RunsChart({ history }: { history: DbtNodeHistory }) {
  const pts = history.points;
  const max = Math.max(1, ...pts.map((p) => p.duration_s ?? 0));
  const W = 560;
  const H = 120;
  const slot = W / Math.max(1, pts.length);
  const dayIndex = (iso: string) => pts.findIndex((p) => p.day === iso.slice(0, 10));
  return (
    <svg role="img" aria-label="Build time per day, with the days a release was deployed" viewBox={`0 0 ${W} ${H + 16}`} className="h-40 w-full max-w-2xl" data-testid="runs-chart">
      {pts.map((p, i) => {
        const h = ((p.duration_s ?? 0) / max) * (H - 16);
        return (
          <g key={p.day}>
            <rect x={i * slot + slot * 0.2} y={H - h} width={slot * 0.6} height={h} className={p.failed > 0 ? "fill-destructive" : "fill-primary"} opacity={0.8}>
              <title>{`${p.day}: ${secondsText(p.duration_s)}, ${p.runs} runs, ${p.failed} failed`}</title>
            </rect>
            <text x={i * slot + slot / 2} y={H + 12} textAnchor="middle" className="fill-muted-foreground text-xs">
              {p.day.slice(5)}
            </text>
          </g>
        );
      })}
      {history.releases.map((r) => {
        const i = dayIndex(r.deployed_at);
        if (i < 0) return null;
        return (
          <g key={r.release_id}>
            <line x1={i * slot} x2={i * slot} y1={0} y2={H} className="stroke-muted-foreground" strokeDasharray="3 3" />
            <title>{`Release deployed ${r.deployed_at.slice(0, 10)}`}</title>
          </g>
        );
      })}
    </svg>
  );
}

export function RunsTab({ ws, projectId, envId, node }: TabProps) {
  const q = useInfiniteQuery({
    queryKey: ["dbt", ws, projectId, "catalog-history", envId ?? "default", node.unique_id],
    retry: false,
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (p: DbtNodeHistory) => p.next_cursor ?? undefined,
    queryFn: async ({ pageParam }): Promise<DbtNodeHistory> => {
      const r = await dbtGetCatalogNodeHistory(ws, projectId, node.unique_id, { env: envId ?? "", days: 14, ...(pageParam ? { cursor: pageParam } : {}) });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the run history.");
      return r.data;
    },
  });
  if (q.isLoading) return <Loading />;
  if (q.isError || !q.data) return <Failed error={q.error} retry={() => void q.refetch()} />;
  const first = q.data.pages[0]!;
  const runs = q.data.pages.flatMap((p) => p.runs);
  return (
    <div className="space-y-4">
      <RunsChart history={first} />
      {runs.length === 0 ? (
        <p className="text-sm text-muted-foreground" data-testid="runs-empty">
          This node did not run in the last 14 days.
        </p>
      ) : (
        <ScrollX>
          <Table data-testid="runs-table">
            <TableHeader>
              <TableRow>
                <TableHead>Started</TableHead>
                <TableHead>Result</TableHead>
                <TableHead>Build time</TableHead>
                <TableHead>Rows</TableHead>
                <TableHead>Pipeline</TableHead>
                <TableHead className="text-right">Run</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {runs.map((r) => {
                const v = RUN_TONE[r.status];
                return (
                  <TableRow key={r.run_id} data-testid={`run-${r.run_id}`}>
                    <TableCell className="text-sm">{r.started_at ? <RelativeTime iso={r.started_at} /> : "—"}</TableCell>
                    <TableCell className="whitespace-normal">
                      <StatusBadge tone={v.tone}>{v.label}</StatusBadge>
                      {r.error_short ? <p className="mt-1 break-words text-xs text-muted-foreground">{r.error_short}</p> : null}
                    </TableCell>
                    <TableCell className="text-sm tabular-nums">{secondsText(r.duration_s)}</TableCell>
                    <TableCell className="text-sm tabular-nums">{countText(r.rows)}</TableCell>
                    <TableCell className="text-sm">{r.pipeline ?? "—"}</TableCell>
                    <TableCell className="text-right">
                      <Button size="sm" variant="outline" asChild>
                        <Link to={runPath(ws, projectId, r.run_id)} aria-label={`Open run of ${r.started_at ?? r.run_id}`}>
                          Open run
                        </Link>
                      </Button>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </ScrollX>
      )}
      {q.hasNextPage ? (
        <Button variant="outline" disabled={q.isFetchingNextPage} onClick={() => void q.fetchNextPage()}>
          Load more
        </Button>
      ) : null}
    </div>
  );
}

export function TestsTab({ ws, projectId, envId, node }: TabProps) {
  const q = useQuery({
    queryKey: ["dbt", ws, projectId, "catalog-tests", envId ?? "default", node.unique_id],
    retry: false,
    queryFn: async (): Promise<DbtNodeTests> => {
      const r = await dbtGetCatalogNodeTests(ws, projectId, node.unique_id, { env: envId ?? "" });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the tests.");
      return r.data;
    },
  });
  if (q.isLoading) return <Loading />;
  if (q.isError || !q.data) return <Failed error={q.error} retry={() => void q.refetch()} />;
  if (q.data.items.length === 0) {
    return (
      <p className="text-sm text-muted-foreground" data-testid="tests-empty">
        No test guards this node yet.
      </p>
    );
  }
  return (
    <ScrollX>
      <Table data-testid="tests-table">
        <TableHeader>
          <TableRow>
            <TableHead>Test</TableHead>
            <TableHead>Column</TableHead>
            <TableHead>Severity</TableHead>
            <TableHead>Last result</TableHead>
            <TableHead>History</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {q.data.items.map((t) => {
            const v = t.last ? RUN_TONE[t.last.status] : null;
            return (
              <TableRow key={t.unique_id} data-testid={`test-${t.unique_id}`}>
                <TableCell className="whitespace-normal">
                  <p className="text-sm font-medium">{t.name}</p>
                  <p className="text-xs text-muted-foreground">{t.test_type}</p>
                </TableCell>
                <TableCell className="font-mono text-xs">{t.column_name ?? "—"}</TableCell>
                <TableCell className="text-sm">{t.severity}</TableCell>
                <TableCell className="whitespace-normal">
                  {v && t.last ? (
                    <>
                      <StatusBadge tone={v.tone}>{v.label}</StatusBadge>
                      {t.last.failures ? <p className="mt-1 text-xs text-muted-foreground">{t.last.failures} rows failed</p> : null}
                    </>
                  ) : (
                    <span className="text-sm text-muted-foreground">Not run</span>
                  )}
                </TableCell>
                <TableCell>
                  <span className="flex gap-1" role="img" aria-label={`Last ${t.history.length} results: ${t.history.map((h) => h.status).join(", ")}`}>
                    {t.history.map((h) => (
                      <span key={h.run_id} className={`size-2.5 rounded-full ${h.status === "pass" ? "bg-primary" : h.status === "warn" ? "bg-highlight" : "bg-destructive"}`} />
                    ))}
                  </span>
                </TableCell>
              </TableRow>
            );
          })}
        </TableBody>
      </Table>
    </ScrollX>
  );
}

export function FreshnessTab({ ws, projectId, envId, node }: TabProps) {
  const [open, setOpen] = useState(false);
  const canDevelop = useWorkspacePermission()("dbt:develop");
  const q = useQuery({
    queryKey: ["dbt", ws, projectId, "catalog-freshness", envId ?? "default", node.unique_id],
    retry: false,
    queryFn: async (): Promise<DbtNodeFreshness> => {
      const r = await dbtGetCatalogNodeFreshness(ws, projectId, node.unique_id, { env: envId ?? "", days: 14 });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load freshness.");
      return r.data;
    },
  });
  if (q.isLoading) return <Loading />;
  if (q.isError || !q.data) return <Failed error={q.error} retry={() => void q.refetch()} />;
  const c = q.data.current;
  const v = FRESHNESS_VIEW[c.status];
  // The server writes a freshness rule for a source only, so a model gets no button, just the reason.
  const isSource = node.resource_type === "source";
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-3" data-testid="freshness-current">
        <StatusBadge tone={v.tone}>{v.label}</StatusBadge>
        <span className="text-sm">{policyText(c.policy)}</span>
        {c.last_loaded_at ? (
          <span className="text-sm text-muted-foreground">
            Last data <RelativeTime iso={c.last_loaded_at} />
          </span>
        ) : null}
        {c.policy ? <span className="font-mono text-xs text-muted-foreground">{c.policy.file}{c.policy.line ? `:${c.policy.line}` : ""}</span> : null}
        {isSource ? (
          <span className="ml-auto" title={canDevelop ? undefined : "Needs the dbt:develop permission"}>
            <Button size="sm" variant="outline" disabled={!canDevelop} onClick={() => setOpen(true)}>
              {c.policy ? "Change freshness policy" : "Add freshness policy"}
            </Button>
          </span>
        ) : null}
      </div>
      {c.error ? <p className="text-sm text-destructive">{c.error}</p> : null}
      {q.data.points.length >= 2 ? (
        <div className="space-y-1">
          <p className="text-xs text-muted-foreground">Lag behind the data, last 14 days</p>
          <Spark values={q.data.points.map((p) => p.lag_s ?? null)} label={`${node.name} freshness lag, last 14 days`} width={320} height={48} />
        </div>
      ) : (
        <p className="text-sm text-muted-foreground" data-testid="freshness-empty">
          {c.policy ? "No check has run yet." : isSource ? "No freshness policy is set. The policy is written in the project's YAML; this page only reads it." : `A freshness rule is written for a source, not for a model like ${node.name}. Set it on the source this model reads from.`}
        </p>
      )}
      <FreshnessPolicyDialog ws={ws} projectId={projectId} node={node} open={open} onOpenChange={setOpen} />
    </div>
  );
}

/** Build time is the only cost dbt measures; the page says so rather than showing an engine figure it does not have. */
export function CostTab({ node }: { node: DbtCatalogNode }) {
  return (
    <div className="space-y-3" data-testid="cost-tab">
      <dl className="grid grid-cols-2 gap-4 md:grid-cols-4">
        <Fact label="Median build time, 7 days">{secondsText(node.last_7d.median_duration_s)}</Fact>
        <Fact label="Last build">{secondsText(node.last_build?.duration_s)}</Fact>
      </dl>
      <div>
        <Spark values={node.trend_7d} label={`${node.name} build time, last 7 days`} width={320} height={48} />
      </div>
      <p className="max-w-prose text-sm text-muted-foreground">Build time is measured by dbt. Engine cost (CPU, bytes) is not measured yet.</p>
    </div>
  );
}
