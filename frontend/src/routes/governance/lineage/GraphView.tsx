import { useMemo } from "react";
import { KIND_ICON } from "@/routes/governance/data/CatalogTree";
import { cn } from "@/lib/utils";
import { ExpandButton } from "@/routes/governance/lineage/ExpandButton";
import { NodeFlags } from "@/routes/governance/lineage/NodeFlags";
import { layoutGraph, NODE_H, NODE_W } from "@/routes/governance/lineage/lineageLayout";
import type { LineageGraph } from "@/routes/governance/lineage/lineageGraph";
import type { NodeActions } from "@/routes/governance/lineage/nodeActions";

/**
 * The graph: what is read on the left, what reads it on the right. Plain
 * HTML cards over an SVG of edges, so every card's Select and Expand are real
 * buttons in the tab order. The list view shows the same graph without the
 * layout.
 */
export function GraphView({ graph, actions }: { graph: LineageGraph; actions: NodeActions }) {
  const laid = useMemo(() => layoutGraph(graph), [graph]);
  const at = new Map(laid.nodes.map((p) => [p.key, p]));
  return (
    <div data-testid="lineage-graph" className="max-h-[40rem] overflow-auto rounded-md border bg-card">
      <div className="relative" style={{ width: laid.width, height: laid.height }}>
        <svg aria-hidden className="absolute inset-0" width={laid.width} height={laid.height}>
          {graph.edges.map((e) => {
            const a = at.get(e.from);
            const b = at.get(e.to);
            if (!a || !b) return null;
            const x1 = a.x + NODE_W;
            const y1 = a.y + NODE_H / 2;
            const x2 = b.x;
            const y2 = b.y + NODE_H / 2;
            const mid = (x1 + x2) / 2;
            return (
              <path
                key={`${e.from}->${e.to}`}
                d={`M${x1},${y1} C${mid},${y1} ${mid},${y2} ${x2},${y2}`}
                fill="none"
                stroke="var(--muted-foreground)"
                strokeWidth={1.5}
              />
            );
          })}
        </svg>
        {graph.nodes.map((n) => {
          const p = at.get(n.key)!;
          const Icon = n.kind === "unknown" ? null : KIND_ICON[n.kind].icon;
          const selected = n.key === actions.selectedKey;
          return (
            <div
              key={n.key}
              data-testid={`lineage-node-${n.key}`}
              style={{ left: p.x, top: p.y, width: NODE_W, height: NODE_H }}
              className={cn(
                "absolute flex flex-col justify-between gap-1 rounded-md border bg-background p-2 text-sm",
                selected ? "border-2 border-primary" : "border-border",
              )}
            >
              <button
                type="button"
                aria-label={`Select ${n.ref.name}`}
                aria-pressed={selected}
                title={`${n.ref.catalog}.${n.ref.schema}.${n.ref.name}`}
                onClick={() => actions.onSelect(n)}
                className="flex min-w-0 flex-col items-start rounded-sm text-left focus-visible:outline-2 focus-visible:outline-ring"
              >
                <span className="flex w-full min-w-0 items-center gap-1 font-medium">
                  {Icon ? <Icon aria-hidden className="size-4 shrink-0 text-muted-foreground" /> : null}
                  <span className="truncate">{n.ref.name}</span>
                </span>
                <span className="w-full truncate text-xs text-muted-foreground">
                  {n.ref.catalog}.{n.ref.schema}
                  {n.isRoot ? " · Starting object" : ""}
                </span>
              </button>
              <NodeFlags node={n} />
              <ExpandButton node={n} actions={actions} />
            </div>
          );
        })}
      </div>
    </div>
  );
}
