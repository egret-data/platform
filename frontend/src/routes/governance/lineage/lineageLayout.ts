import { graphlib, layout } from "@dagrejs/dagre";
import type { LineageGraph } from "@/routes/governance/lineage/lineageGraph";

/** A node card's size. Taller than the dbt Studio card (`components/dbt/studio/lineageLayout.ts`): it carries the overlay badges and Expand. */
export const NODE_W = 224;
export const NODE_H = 104;

export interface Placed {
  key: string;
  x: number;
  y: number;
}

/**
 * Left-to-right layers, as the dbt Studio graph does it: what is read sits left of what reads it.
 * `size` is the box that holds every card.
 */
export function layoutGraph(graph: LineageGraph): { nodes: Placed[]; width: number; height: number } {
  const g = new graphlib.Graph();
  g.setGraph({ rankdir: "LR", nodesep: 16, ranksep: 64, marginx: 8, marginy: 8 });
  g.setDefaultEdgeLabel(() => ({}));
  for (const n of graph.nodes) g.setNode(n.key, { width: NODE_W, height: NODE_H });
  for (const e of graph.edges) if (e.from !== e.to) g.setEdge(e.from, e.to);
  layout(g);
  const nodes = graph.nodes.map((n) => {
    const p = g.node(n.key);
    return { key: n.key, x: p.x - NODE_W / 2, y: p.y - NODE_H / 2 };
  });
  const info = g.graph();
  return { nodes, width: Math.ceil(info.width ?? NODE_W), height: Math.ceil(info.height ?? NODE_H) };
}
