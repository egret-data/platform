import { useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import { LayoutList, Network } from "lucide-react";
import { useControlPlaneGovernanceListCatalogs } from "@/api/generated/control-plane-governance/control-plane-governance";
import type { GovernanceCatalog } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { PageContainer } from "@/components/layout/PageContainer";
import { PageTitle } from "@/components/layout/PageTitle";
import { Button } from "@/components/ui/button";
import { Forbidden, isForbidden } from "@/routes/Forbidden";
import { TabError } from "@/routes/governance/tabParts";
import { GraphView } from "@/routes/governance/lineage/GraphView";
import { ImpactList, SelectedObject } from "@/routes/governance/lineage/ImpactList";
import { ObjectList } from "@/routes/governance/lineage/ObjectList";
import { ObjectPicker, type Picked } from "@/routes/governance/lineage/ObjectPicker";
import {
  buildGraph,
  canExpand,
  nodeKey,
  type GraphNode,
  type NodeRef,
} from "@/routes/governance/lineage/lineageGraph";
import type { NodeActions } from "@/routes/governance/lineage/nodeActions";
import { useLineageWalk } from "@/routes/governance/lineage/useLineageWalk";

/**
 * Governance → Data Lineage. Pick a table, view or materialized view; the page
 * reads its lineage (`GET /governance/lineage/{catalog}`: what reads it, and for
 * a view what it reads) and lets the reader expand any object in the graph by
 * reading that object's lineage in turn. Everything is the URL's: the starting
 * object (`catalog`, `schema`, `table`), the selection (`selCatalog`,
 * `selSchema`, `selTable`) and the view (`view=list`).
 *
 * Gate: `policy:read` or `tag:read`, as Governance Data (`App.tsx`).
 */
export default function LineagePage() {
  const [params, setParams] = useSearchParams();
  const catalogsQ = useControlPlaneGovernanceListCatalogs({ query: { retry: false } });

  const picked: Picked = {
    catalog: params.get("catalog") ?? undefined,
    schema: params.get("schema") ?? undefined,
    table: params.get("table") ?? undefined,
  };
  const setPicked = (next: Picked) => {
    const p = new URLSearchParams();
    for (const [k, v] of Object.entries(next)) if (v) p.set(k, v);
    if (params.get("view")) p.set("view", params.get("view")!);
    setParams(p);
  };

  let body;
  if (catalogsQ.isError) {
    body = isForbidden(catalogsQ.error) ? (
      <Forbidden reason="Data Lineage needs the policy:read or tag:read permission." />
    ) : (
      <TabError
        what="catalogs"
        detail={catalogsQ.error instanceof ApiError ? catalogsQ.error.message : undefined}
        onRetry={() => void catalogsQ.refetch()}
      />
    );
    if (isForbidden(catalogsQ.error)) return body;
  } else if (catalogsQ.data?.status !== 200) {
    body = (
      <div data-testid="lineage-loading">
        <ListSkeleton cols={3} rows={4} />
      </div>
    );
  } else {
    body = <Loaded catalogs={catalogsQ.data.data} picked={picked} setPicked={setPicked} />;
  }

  return (
    <PageContainer className="space-y-4">
      <div className="space-y-1">
        <PageTitle>Data Lineage</PageTitle>
        <p className="text-sm text-muted-foreground">
          Which views read a table, and which tables a view reads, across the catalogs egret governs. Expand an object to follow
          the lineage one more hop.
        </p>
        <p className="text-sm text-muted-foreground">
          Column-level lineage and consumers beyond views (datasets, charts, dashboards, Data API endpoints and pipelines) are not
          covered yet.
        </p>
      </div>
      {body}
    </PageContainer>
  );
}

function Loaded({
  catalogs,
  picked,
  setPicked,
}: {
  catalogs: GovernanceCatalog[];
  picked: Picked;
  setPicked: (p: Picked) => void;
}) {
  const ids = useMemo(() => new Map(catalogs.map((c) => [c.name, c.id])), [catalogs]);
  const complete = picked.catalog && picked.schema && picked.table;
  let result;
  if (!complete) {
    result = (
      <EmptyState
        variant="dashed"
        icon={Network}
        title="Pick an object to see its lineage"
        description="Choose a catalog, a schema and a table, view or materialized view."
      />
    );
  } else if (!ids.has(picked.catalog!)) {
    result = (
      <EmptyState
        variant="dashed"
        icon={Network}
        title={`The catalog "${picked.catalog}" is not in the registry`}
        description="Pick one of the listed catalogs."
      />
    );
  } else {
    const root = { catalog: picked.catalog!, schema: picked.schema!, name: picked.table! };
    result = <Walk key={nodeKey(root)} root={root} ids={ids} />;
  }
  return (
    <>
      <ObjectPicker catalogs={catalogs} value={picked} onChange={setPicked} />
      {result}
    </>
  );
}

function Walk({ root, ids }: { root: NodeRef; ids: ReadonlyMap<string, string> }) {
  const [params, setParams] = useSearchParams();
  const walk = useLineageWalk(root, ids);
  const graph = useMemo(() => buildGraph(root, walk.loaded), [root, walk.loaded]);
  const known = useMemo(() => new Set(ids.keys()), [ids]);
  const rootRead = walk.reads[0];
  const view = params.get("view") === "list" ? "list" : "graph";

  const setParam = (changes: Record<string, string | null>) => {
    const p = new URLSearchParams(params);
    for (const [k, v] of Object.entries(changes)) {
      if (v === null) p.delete(k);
      else p.set(k, v);
    }
    setParams(p, { replace: true });
  };

  const rootKey = nodeKey(root);
  const wanted = params.get("selTable")
    ? `${params.get("selCatalog")}.${params.get("selSchema")}.${params.get("selTable")}`
    : rootKey;
  // A selection the graph does not hold (a stale link) falls back to the starting object.
  const selected = graph.nodes.find((n) => n.key === wanted) ?? graph.nodes[0];

  if (rootRead.read.state === "error") {
    if (isForbidden(rootRead.read.error)) return <Forbidden reason="Data Lineage needs the policy:read or tag:read permission." />;
    const detail = rootRead.read.error instanceof ApiError ? rootRead.read.error.message : undefined;
    return <TabError what="lineage" detail={detail} onRetry={rootRead.refetch} />;
  }
  if (rootRead.read.state === "loading") {
    return (
      <div data-testid="lineage-loading">
        <ListSkeleton cols={3} rows={4} />
      </div>
    );
  }

  const reading = new Set(walk.reads.filter((r) => r.read.state === "loading").map((r) => nodeKey(r.ref)));
  const failed = walk.reads.slice(1).filter((r) => r.read.state === "error");
  const actions: NodeActions = {
    selectedKey: selected.key,
    reading,
    expandable: (n) => canExpand(n, graph, known, walk.used),
    onSelect: (n: GraphNode) =>
      n.isRoot
        ? setParam({ selCatalog: null, selSchema: null, selTable: null })
        : setParam({ selCatalog: n.ref.catalog, selSchema: n.ref.schema, selTable: n.ref.name }),
    onExpand: (n) => {
      const again = walk.reads.find((r) => nodeKey(r.ref) === n.key);
      if (again) {
        if (again.read.state !== "loading") again.refetch();
      }
      else walk.expand(n.ref);
    },
  };

  const alone = graph.nodes.length === 1;
  return (
    <div className="space-y-4">
      {failed.map((f) => (
        <TabError key={nodeKey(f.ref)} what={`lineage of ${f.ref.name}`} onRetry={f.refetch} />
      ))}
      {alone ? (
        <p className="text-sm text-muted-foreground">
          {graph.nodes[0].incomplete !== null
            ? "No reader is known, and the list may be incomplete."
            : "No view or materialized view reads this object, and egret has no recorded lineage for it."}
        </p>
      ) : (
        <>
          <div className="flex items-center gap-2" role="group" aria-label="Lineage view">
            <Button
              type="button"
              size="sm"
              variant={view === "graph" ? "default" : "outline"}
              aria-pressed={view === "graph"}
              onClick={() => setParam({ view: null })}
            >
              <Network aria-hidden />
              Graph
            </Button>
            <Button
              type="button"
              size="sm"
              variant={view === "list" ? "default" : "outline"}
              aria-pressed={view === "list"}
              onClick={() => setParam({ view: "list" })}
            >
              <LayoutList aria-hidden />
              List
            </Button>
          </div>
          {view === "graph" ? <GraphView graph={graph} actions={actions} /> : <ObjectList graph={graph} actions={actions} />}
        </>
      )}
      <div className="grid gap-4 lg:grid-cols-2">
        <SelectedObject node={selected} linkable={known.has(selected.ref.catalog)} />
        <ImpactList graph={graph} selected={selected} />
      </div>
    </div>
  );
}
