import { lazy, Suspense } from "react";
import { useQuery } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { dbtCatalogLineage } from "@/api/generated/dbt/dbt";
import type { DbtCatalogLineage, DbtCatalogNode } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { NODE_HEALTH_VIEW } from "@/routes/dbt/observability/obsModel";

const LineageGraph = lazy(() => import("@/components/dbt/studio/LineageGraph"));

/** The `2+node+2` neighbourhood from the release's manifest, with the health of each node beside the graph. */
export default function LineageTab({ ws, projectId, envId, node, onOpen }: { ws: string; projectId: string; envId: string | undefined; node: DbtCatalogNode; onOpen: (uniqueId: string) => void }) {
  const q = useQuery({
    queryKey: ["dbt", ws, projectId, "catalog-lineage", envId ?? "default", node.unique_id],
    retry: false,
    queryFn: async (): Promise<DbtCatalogLineage> => {
      const r = await dbtCatalogLineage(ws, projectId, { env: envId ?? "", node: node.unique_id, up: 2, down: 2 });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the lineage.");
      return r.data;
    },
  });
  if (q.isLoading) return <Skeleton className="h-64 w-full" />;
  if (q.isError || !q.data) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{errorText(q.error, "Could not load the lineage.")}</AlertDescription>
      </Alert>
    );
  }
  const { lineage, health } = q.data;
  return (
    <div className="space-y-3">
      {lineage.stale ? (
        <Alert>
          <AlertDescription>The lineage comes from an older manifest than the release this environment runs.</AlertDescription>
        </Alert>
      ) : null}
      <div className="relative h-80 overflow-hidden rounded-lg border bg-card" data-testid="lineage-graph">
        <Suspense fallback={<Skeleton className="h-full w-full" />}>
          <LineageGraph data={lineage} focusId={node.unique_id} onOpen={(n) => n.unique_id !== node.unique_id && onOpen(n.unique_id)} />
        </Suspense>
      </div>
      <ul className="flex flex-wrap gap-2 text-sm" aria-label="Health of the neighbours">
        {lineage.nodes.map((n) => {
          const v = NODE_HEALTH_VIEW[health[n.unique_id] ?? "unknown"];
          return (
            <li key={n.unique_id} className="flex items-center gap-2 rounded-md border px-2 py-1" data-testid={`lineage-${n.unique_id}`}>
              <span className="font-mono text-xs">{n.name}</span>
              <StatusBadge tone={v.tone}>{v.label}</StatusBadge>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
