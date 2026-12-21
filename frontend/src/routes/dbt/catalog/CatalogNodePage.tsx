import { lazy, Suspense, type ReactNode } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { dbtGetCatalogNode } from "@/api/generated/dbt/dbt";
import type { DbtCatalogNode } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { AlertMeButton } from "@/components/dbt/alerts/AlertMeButton";
import { EnvPicker, useEnvScope } from "@/routes/dbt/observability/useEnvScope";
import { NODE_HEALTH_VIEW, catalogPath } from "@/routes/dbt/observability/obsModel";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { CostTab, FreshnessTab, OverviewTab, RunsTab, TestsTab } from "./NodeTabs";

const LineageTab = lazy(() => import("./LineageTab"));

/** Tabs that read run history: they need `dbt:run:read`, the rest need only `dbt:read`. */
const RUN_READ_TABS: ReadonlySet<string> = new Set(["runs", "tests", "cost"]);

function RunLocked({ ok, children }: { ok: boolean; children: ReactNode }) {
  if (ok) return <>{children}</>;
  return (
    <Alert data-testid="run-read-locked">
      <AlertDescription>You need the dbt:run:read permission to see run history, tests and cost.</AlertDescription>
    </Alert>
  );
}

export const NODE_TABS = ["overview", "runs", "tests", "freshness", "lineage", "cost"] as const;
type NodeTab = (typeof NODE_TABS)[number];
const TAB_LABEL: Record<NodeTab, string> = { overview: "Overview", runs: "Runs", tests: "Tests", freshness: "Freshness", lineage: "Lineage", cost: "Cost" };

/** A node of the catalog (`dbt/catalog/:projectId/:node`): how it is doing, its runs, tests, freshness, lineage and build time. */
export default function CatalogNodePage() {
  const { workspace: ws = "", projectId = "", node: nodeParam = "" } = useParams();
  const node = decodeURIComponent(nodeParam);
  const can = useWorkspacePermission();
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  const { env, environments, setEnv, envLoading } = useEnvScope(ws);
  const tab = NODE_TABS.find((t) => t === params.get("tab")) ?? "overview";
  const setTab = (t: string) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (t === "overview") next.delete("tab");
        else next.set("tab", t);
        return next;
      },
      { replace: true },
    );

  const q = useQuery({
    queryKey: ["dbt", ws, projectId, "catalog-node", env?.id ?? "default", node],
    enabled: !envLoading,
    retry: false,
    queryFn: async (): Promise<DbtCatalogNode> => {
      const r = await dbtGetCatalogNode(ws, projectId, node, { env: env?.id ?? "" });
      if (r.status !== 200) throw new ApiError(r.status, r.status === 404 ? "This node is not in the release this environment runs." : "Could not load the node.");
      return r.data;
    },
  });

  const back = { to: `/pipelines/${ws}/catalog${env ? `?env=${encodeURIComponent(env.id)}` : ""}`, label: "Catalog" };
  if (q.isError && isForbidden(q.error)) return <Forbidden reason={refusalReason(q.error, "You need the dbt:read permission to see the catalog.")} />;

  if (q.isLoading || envLoading) {
    return (
      <PageContainer>
        <DetailHeader back={back} title={node.split(".").pop() ?? node} />
        <Skeleton className="h-40 w-full" data-testid="node-loading" />
      </PageContainer>
    );
  }
  if (q.isError || !q.data) {
    const gone = q.error instanceof ApiError && q.error.status === 404;
    return (
      <PageContainer>
        <DetailHeader back={back} title={node.split(".").pop() ?? node} />
        <Alert variant="destructive" data-testid="node-error">
          <AlertDescription className="flex items-center justify-between gap-3">
            <span>{dbtErrorKind(q.error) === "not_implemented" ? "The catalog is not available on this server yet." : gone ? "This node is not in the release this environment runs." : errorText(q.error, "Could not load the node.")}</span>
            {gone ? null : (
              <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
                Retry
              </Button>
            )}
          </AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const n = q.data;
  const h = NODE_HEALTH_VIEW[n.health];
  const table = n.published_table ? `${n.published_table.catalog}.${n.published_table.schema}.${n.published_table.table}` : null;
  const envId = env?.id;

  return (
    <PageContainer>
      <DetailHeader
        back={back}
        title={n.name}
        titleClassName="min-w-0 break-all font-mono"
        status={<StatusBadge tone={h.tone}>{h.label}</StatusBadge>}
        description={
          <span className="text-xs">
            {n.resource_type}
            {n.materialized ? ` · ${n.materialized}` : ""}
            {n.has_contract ? " · contract" : ""}
            {n.owner ? ` · owner ${n.owner}` : ""}
          </span>
        }
        actions={
          <>
            <EnvPicker environments={environments} value={envId} onChange={setEnv} />
            <AlertMeButton ws={ws} projectId={projectId} envId={envId} preset={{ kind: n.resource_type === "source" ? "freshness_error" : "node_failed", node: { uniqueId: n.unique_id, name: n.name }, owner: n.owner }} ariaLabel={`Alert me about ${n.name}`} />
            {n.resource_type !== "source" ? (
              <Button variant="outline" size="sm" asChild>
                <Link to={`/pipelines/${ws}/projects/${projectId}/studio`}>Open in Studio</Link>
              </Button>
            ) : null}
          </>
        }
        meta={table ? <span className="font-mono text-xs" data-testid="node-table">{table}</span> : null}
      />
      {!n.in_release ? (
        <Alert className="mb-4">
          <AlertDescription>This node is not in the release this environment runs now. What you see is its last known state.</AlertDescription>
        </Alert>
      ) : null}
      <Tabs value={tab} onValueChange={setTab}>
        <TabsList variant="underline" aria-label="Node sections" className="mb-4 min-w-0 flex-wrap">
          {NODE_TABS.map((t) => {
            const locked = RUN_READ_TABS.has(t) && !can("dbt:run:read");
            return (
              <TabsTrigger key={t} value={t} title={locked ? "Needs the dbt:run:read permission" : undefined}>
                {TAB_LABEL[t]}
              </TabsTrigger>
            );
          })}
        </TabsList>
        <TabsContent value="overview">
          <OverviewTab ws={ws} projectId={projectId} envId={envId} node={n} />
        </TabsContent>
        <TabsContent value="runs">
          <RunLocked ok={can("dbt:run:read")}><RunsTab ws={ws} projectId={projectId} envId={envId} node={n} /></RunLocked>
        </TabsContent>
        <TabsContent value="tests">
          <RunLocked ok={can("dbt:run:read")}><TestsTab ws={ws} projectId={projectId} envId={envId} node={n} /></RunLocked>
        </TabsContent>
        <TabsContent value="freshness">
          <FreshnessTab ws={ws} projectId={projectId} envId={envId} node={n} />
        </TabsContent>
        <TabsContent value="lineage">
          <Suspense fallback={<Skeleton className="h-64 w-full" />}>
            <LineageTab ws={ws} projectId={projectId} envId={envId} node={n} onOpen={(id) => navigate(catalogPath(ws, projectId, id, { env: envId, tab: "lineage" }))} />
          </Suspense>
        </TabsContent>
        <TabsContent value="cost">
          <RunLocked ok={can("dbt:run:read")}><CostTab node={n} /></RunLocked>
        </TabsContent>
      </Tabs>
    </PageContainer>
  );
}
