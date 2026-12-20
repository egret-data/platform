import type { BrowseKind, ObjectLineage, ViewLineageInfo } from "@/api/generated/model";

/**
 * The lineage page's graph model. egret answers one hop per object (the views
 * that read it, and for a view the tables it reads), so a multi-hop graph is
 * the union of those answers for every object the reader has expanded. Nothing
 * here guesses past what was read: an object that was not read has no
 * readers, no overlay and says so.
 */

/** Hops from the starting object past which a node cannot be expanded. */
export const MAX_DEPTH = 3;
/** Objects whose lineage one page will read (the starting object included). */
export const MAX_LOADED = 20;

export interface NodeRef {
  catalog: string;
  schema: string;
  name: string;
}

export type NodeKind = BrowseKind | "unknown";

export interface GraphNode {
  key: string;
  ref: NodeRef;
  kind: NodeKind;
  isRoot: boolean;
  /** Whether egret was asked for this object's own lineage. */
  loaded: boolean;
  /** Hops from the starting object, either direction. */
  depth: number;
  /** Why the readers of this object may be missing some; `null` when complete or not read. */
  incomplete: string | null;
  /** The view facts (security mode, DEFINER owner clearance); `null` for a table or an unread object. */
  view: ViewLineageInfo | null;
}

export interface GraphEdge {
  /** The object read. */
  from: string;
  /** The view that reads it. */
  to: string;
}

export interface LineageGraph {
  nodes: GraphNode[];
  edges: GraphEdge[];
}

/** `catalog.schema.name`: stable, and the key of a node in every map and test id. */
export function nodeKey(r: NodeRef): string {
  return `${r.catalog}.${r.schema}.${r.name}`;
}

export function buildGraph(root: NodeRef, loaded: ReadonlyMap<string, ObjectLineage>): LineageGraph {
  const nodes = new Map<string, GraphNode>();
  const edges = new Map<string, GraphEdge>();
  const rootKey = nodeKey(root);

  const touch = (ref: NodeRef, kind: NodeKind = "unknown"): GraphNode => {
    const key = nodeKey(ref);
    let n = nodes.get(key);
    if (!n) {
      n = { key, ref, kind, isRoot: key === rootKey, loaded: false, depth: 0, incomplete: null, view: null };
      nodes.set(key, n);
    } else if (n.kind === "unknown") n.kind = kind;
    return n;
  };
  const link = (from: string, to: string) => edges.set(`${from}->${to}`, { from, to });

  const rootNode = touch(root);
  // An answer is applied once its object is on the graph (the root, or named by an answer already applied), so names are never re-parsed from a key.
  const pending = new Map(loaded);
  for (let progress = true; progress && pending.size > 0; ) {
    progress = false;
    for (const [key, data] of pending) {
      const self = nodes.get(key);
      if (!self) continue;
      pending.delete(key);
      progress = true;
      self.loaded = true;
      self.incomplete = data.readersIncomplete?.detail ?? null;
      self.view = data.view ?? null;
      if (data.view && self.kind === "unknown") self.kind = "view";
      for (const r of data.readers) {
        const reader = touch({ catalog: r.catalog, schema: r.schema, name: r.name }, r.kind);
        link(self.key, reader.key);
      }
      if (data.view?.lineageState === "computed") {
        for (const b of data.view.bases) {
          const base = touch({ catalog: b.catalog, schema: b.schema, name: b.table });
          link(base.key, self.key);
        }
      }
    }
  }
  rootNode.depth = 0;

  // Hops from the root, either direction (breadth first).
  const adj = new Map<string, string[]>();
  for (const e of edges.values()) {
    adj.set(e.from, [...(adj.get(e.from) ?? []), e.to]);
    adj.set(e.to, [...(adj.get(e.to) ?? []), e.from]);
  }
  const seen = new Set([rootKey]);
  let frontier = [rootKey];
  let depth = 0;
  while (frontier.length > 0) {
    depth += 1;
    const next: string[] = [];
    for (const k of frontier) {
      for (const m of adj.get(k) ?? []) {
        if (seen.has(m)) continue;
        seen.add(m);
        nodes.get(m)!.depth = depth;
        next.push(m);
      }
    }
    frontier = next;
  }
  return { nodes: [...nodes.values()], edges: [...edges.values()] };
}

export interface Downstream {
  node: GraphNode;
  hops: number;
}

/** Everything that reads `key`, directly or through other readers, nearest first. Cycles are cut. */
export function downstreamOf(graph: LineageGraph, key: string): Downstream[] {
  const byKey = new Map(graph.nodes.map((n) => [n.key, n]));
  const out: Downstream[] = [];
  const seen = new Set([key]);
  let frontier = [key];
  let hops = 0;
  while (frontier.length > 0) {
    hops += 1;
    const next: string[] = [];
    for (const k of frontier) {
      for (const e of graph.edges) {
        if (e.from !== k || seen.has(e.to)) continue;
        seen.add(e.to);
        next.push(e.to);
        out.push({ node: byKey.get(e.to)!, hops });
      }
    }
    frontier = next;
  }
  return out;
}

export type Expandable = { ok: true } | { ok: false; reason: string };

/**
 * `used` is how many objects the page has read or is reading (the starting
 * object included); it defaults to the loaded nodes of the graph.
 */
export function canExpand(
  node: GraphNode,
  graph: LineageGraph,
  knownCatalogs: ReadonlySet<string>,
  used: number = graph.nodes.filter((n) => n.loaded).length,
): Expandable {
  if (node.loaded) return { ok: false, reason: "Already expanded" };
  if (!knownCatalogs.has(node.ref.catalog)) {
    return { ok: false, reason: "This catalog is not in the registry, so egret cannot read its lineage" };
  }
  if (node.depth >= MAX_DEPTH) {
    return { ok: false, reason: `Depth limit reached (${MAX_DEPTH} hops from the starting object)` };
  }
  if (used >= MAX_LOADED) {
    return { ok: false, reason: `Read limit reached (${MAX_LOADED} objects on one page)` };
  }
  return { ok: true };
}
