import { graphlib, layout } from "@dagrejs/dagre";
import type { DbtLineageDto } from "@/api/generated/model";

export const NODE_W = 190;
export const NODE_H = 44;

export interface PlacedNode {
  id: string;
  x: number;
  y: number;
}

/**
 * Left-to-right layers for the lineage graph. Edges that name a node the
 * response does not hold are dropped rather than invented as boxes: the
 * server cut the graph at `2+model+2`, and a dangling edge is that cut.
 */
export function layoutLineage(data: Pick<DbtLineageDto, "nodes" | "edges">): { nodes: PlacedNode[]; edges: { id: string; source: string; target: string }[] } {
  const g = new graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 18, ranksep: 56, marginx: 8, marginy: 8 });
  g.setDefaultEdgeLabel(() => ({}));
  const ids = new Set(data.nodes.map((n) => n.unique_id));
  for (const n of data.nodes) g.setNode(n.unique_id, { width: NODE_W, height: NODE_H });
  const edges = data.edges.filter((e) => ids.has(e.from) && ids.has(e.to) && e.from !== e.to);
  for (const e of edges) g.setEdge(e.from, e.to);
  layout(g);
  return {
    nodes: data.nodes.map((n) => {
      const p = g.node(n.unique_id);
      return { id: n.unique_id, x: p.x - NODE_W / 2, y: p.y - NODE_H / 2 };
    }),
    edges: edges.map((e) => ({ id: `${e.from}->${e.to}`, source: e.from, target: e.to })),
  };
}
