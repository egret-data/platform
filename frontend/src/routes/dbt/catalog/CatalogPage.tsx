import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useInfiniteQuery } from "@tanstack/react-query";
import { Library } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { dbtListCatalog } from "@/api/generated/dbt/dbt";
import type { DbtCatalogPage, DbtListCatalogParams, DbtNodeHealth, DbtResourceType } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { ProjectPicker } from "@/routes/dbt/deploy/useProjectScope";
import { EnvPicker, useEnvScope } from "@/routes/dbt/observability/useEnvScope";
import { FRESHNESS_VIEW, NODE_HEALTH_VIEW, catalogPath, countText, secondsText } from "@/routes/dbt/observability/obsModel";
import { Spark } from "@/routes/dbt/observability/Spark";

const ANY = "__any";
const TYPES: DbtResourceType[] = ["model", "source", "seed", "snapshot"];
const STATUSES: DbtNodeHealth[] = ["failing", "tests_failing", "tests_warn", "late", "ok", "unknown", "not_run"];
const LAYERS = ["staging", "intermediate", "marts"];

function useFilter() {
  const [params, setParams] = useSearchParams();
  const set = (key: string, value: string | null) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (value) next.set(key, value);
        else next.delete(key);
        return next;
      },
      { replace: true },
    );
  const clear = (keys: string[]) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        keys.forEach((k) => next.delete(k));
        return next;
      },
      { replace: true },
    );
  return { params, set, clear };
}

function FilterSelect({ id, label, value, options, onChange }: { id: string; label: string; value: string | null; options: readonly { value: string; label: string }[]; onChange: (v: string | null) => void }) {
  return (
    <div className="flex items-center gap-2">
      <Label htmlFor={id} className="text-sm text-muted-foreground">
        {label}
      </Label>
      <Select value={value ?? ANY} onValueChange={(v) => onChange(v === ANY ? null : v)}>
        <SelectTrigger id={id} className="w-36">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={ANY}>Any</SelectItem>
          {options.map((o) => (
            <SelectItem key={o.value} value={o.value}>
              {o.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

/** Catalog (`dbt/catalog`): every model, source, seed and snapshot of the release an environment runs, with how it is doing. */
export default function CatalogPage() {
  const ws = useParams().workspace!;
  const { projects, project, setProject, env, environments, setEnv, envLoading, isLoading: projectsLoading, isError: projectsError, error: projectsErr } = useEnvScope(ws);
  const { params, set, clear } = useFilter();
  const q = params.get("q") ?? "";
  const [text, setText] = useState(q);
  const type = TYPES.find((t) => t === params.get("type")) ?? null;
  const status = STATUSES.find((s) => s === params.get("status")) ?? null;
  const owner = params.get("owner");
  const layer = params.get("layer");

  const list = useInfiniteQuery({
    queryKey: ["dbt", ws, project?.id, "catalog", env?.id ?? "default", { q, type, status, owner, layer }],
    enabled: !!project && !envLoading,
    retry: false,
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (p: DbtCatalogPage) => p.next_cursor ?? undefined,
    queryFn: async ({ pageParam }): Promise<DbtCatalogPage> => {
      const p: DbtListCatalogParams = { env: env?.id ?? "", limit: 50 };
      if (q) p.q = q;
      if (type) p.type = [type];
      if (status) p.status = [status];
      if (owner) p.owner = owner;
      if (layer) p.layer = layer;
      if (pageParam) p.cursor = pageParam;
      const r = await dbtListCatalog(ws, project!.id, p);
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the catalog.");
      return r.data;
    },
  });
  const items = list.data?.pages.flatMap((p) => p.items) ?? [];
  const noRelease = list.data && !list.data.pages[0]?.release_id;
  const filtered = !!(q || type || status || owner || layer);
  const owners = [...new Set(items.map((i) => i.owner).filter((o): o is string => !!o))].sort();

  if (projectsError && isForbidden(projectsErr)) return <Forbidden reason={refusalReason(projectsErr, "You need the dbt:read permission to see the catalog.")} />;
  if (list.isError && isForbidden(list.error)) return <Forbidden reason={refusalReason(list.error, "You need the dbt:read permission to see the catalog.")} />;
  const notImplemented = dbtErrorKind(list.error) === "not_implemented";

  return (
    <ListPageShell
      title="Catalog"
      description="Every model, source, seed and snapshot a release runs, and how each one is doing."
      toolbar={
        <div className="flex flex-wrap items-center gap-3">
          <ProjectPicker projects={projects} value={project?.id} onChange={setProject} />
          <EnvPicker environments={environments} value={env?.id} onChange={setEnv} />
        </div>
      }
    >
      <form
        className="mb-4 flex flex-wrap items-center gap-3"
        role="search"
        onSubmit={(e) => {
          e.preventDefault();
          set("q", text.trim() || null);
        }}
      >
        <Input aria-label="Search the catalog" placeholder="Search by name or owner" className="w-64" value={text} onChange={(e) => setText(e.target.value)} onBlur={() => set("q", text.trim() || null)} />
        <FilterSelect id="cat-type" label="Type" value={type} options={TYPES.map((t) => ({ value: t, label: t }))} onChange={(v) => set("type", v)} />
        <FilterSelect id="cat-status" label="Status" value={status} options={STATUSES.map((s) => ({ value: s, label: NODE_HEALTH_VIEW[s].label }))} onChange={(v) => set("status", v)} />
        <FilterSelect id="cat-layer" label="Layer" value={layer} options={LAYERS.map((l) => ({ value: l, label: l }))} onChange={(v) => set("layer", v)} />
        {owners.length > 0 || owner ? <FilterSelect id="cat-owner" label="Owner" value={owner} options={(owner && !owners.includes(owner) ? [...owners, owner] : owners).map((o) => ({ value: o, label: o }))} onChange={(v) => set("owner", v)} /> : null}
        {filtered ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              setText("");
              clear(["q", "type", "status", "owner", "layer"]);
            }}
          >
            Clear filters
          </Button>
        ) : null}
      </form>

      {projectsLoading || envLoading || list.isLoading ? (
        <div className="space-y-2" data-testid="catalog-loading">
          {Array.from({ length: 6 }, (_, i) => (
            <Skeleton key={i} className="h-10 w-full" />
          ))}
        </div>
      ) : projectsError ? (
        <Alert variant="destructive">
          <AlertDescription>{(projectsErr as unknown as Error | null)?.message || "Could not load projects."}</AlertDescription>
        </Alert>
      ) : !project ? (
        <EmptyState icon={Library} variant="dashed" title="No dbt project yet" description="The catalog lists what a project's releases run." action={<Button asChild><Link to={`/pipelines/${ws}/projects/new`}>Create a project</Link></Button>} />
      ) : list.isError ? (
        <Alert variant="destructive" data-testid="catalog-error">
          <AlertDescription className="flex items-center justify-between gap-3">
            <span>{notImplemented ? "The catalog is not available on this server yet." : (list.error as unknown as Error).message || "Could not load the catalog."}</span>
            <Button size="sm" variant="outline" onClick={() => void list.refetch()}>
              Retry
            </Button>
          </AlertDescription>
        </Alert>
      ) : noRelease ? (
        <EmptyState icon={Library} variant="dashed" title={`No release in ${list.data?.pages[0]?.env.name ?? "this environment"} yet`} description="The catalog appears after a release is deployed to the environment." action={<Button asChild><Link to={`/pipelines/${ws}/deploy`}>Open Deploy</Link></Button>} />
      ) : items.length === 0 ? (
        <EmptyState icon={Library} variant="dashed" title={filtered ? "Nothing matches these filters" : "This release has no nodes"} description={filtered ? "Change or clear a filter." : "Add a model to the project and deploy it."} />
      ) : (
        <>
          <ScrollX>
            <Table data-testid="catalog-table">
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead>Owner</TableHead>
                  <TableHead>Materialization</TableHead>
                  <TableHead>Last build</TableHead>
                  <TableHead>Tests</TableHead>
                  <TableHead>Freshness</TableHead>
                  <TableHead>Build time, 7 days</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {items.map((n) => {
                  const h = NODE_HEALTH_VIEW[n.health];
                  const f = FRESHNESS_VIEW[n.freshness];
                  return (
                    <TableRow key={n.unique_id} data-testid={`node-${n.unique_id}`}>
                      <TableCell className="whitespace-normal">
                        <Link to={catalogPath(ws, project.id, n.unique_id, { env: env?.id })} className="text-sm font-medium hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                          {n.name}
                        </Link>
                        <p className="text-xs text-muted-foreground">
                          {n.resource_type}
                          {n.has_contract ? " · contract" : ""}
                        </p>
                      </TableCell>
                      <TableCell>
                        <StatusBadge tone={h.tone}>{h.label}</StatusBadge>
                      </TableCell>
                      <TableCell className="text-sm">{n.owner ?? "—"}</TableCell>
                      <TableCell className="text-sm">{n.materialized ?? "—"}</TableCell>
                      <TableCell className="whitespace-normal text-sm">
                        {n.last_build ? (
                          <>
                            <RelativeTime iso={n.last_build.at} />
                            <p className="text-xs text-muted-foreground">
                              {secondsText(n.last_build.duration_s)}
                              {n.last_build.rows !== null && n.last_build.rows !== undefined ? ` · ${countText(n.last_build.rows)} rows` : ""}
                            </p>
                          </>
                        ) : (
                          <span className="text-muted-foreground">Never built</span>
                        )}
                      </TableCell>
                      <TableCell className="text-sm tabular-nums">
                        {n.tests.total === 0 ? "—" : n.tests.failing > 0 ? `${n.tests.failing} failing of ${n.tests.total}` : n.tests.warn > 0 ? `${n.tests.warn} warn of ${n.tests.total}` : `${n.tests.total} pass`}
                      </TableCell>
                      <TableCell>
                        <StatusBadge tone={f.tone}>{f.label}</StatusBadge>
                      </TableCell>
                      <TableCell>
                        <Spark values={n.trend_7d} label={`${n.name} build time, last 7 days`} />
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </ScrollX>
          {list.hasNextPage ? (
            <div className="mt-4 flex justify-center">
              <Button variant="outline" disabled={list.isFetchingNextPage} onClick={() => void list.fetchNextPage()}>
                Load more
              </Button>
            </div>
          ) : null}
        </>
      )}
    </ListPageShell>
  );
}
