import type { Expandable, GraphNode } from "@/routes/governance/lineage/lineageGraph";

/** What the graph and the list both do with a node, so they cannot drift apart. */
export interface NodeActions {
  selectedKey: string;
  /** Keys of objects whose read is in flight. */
  reading: ReadonlySet<string>;
  expandable: (node: GraphNode) => Expandable;
  onSelect: (node: GraphNode) => void;
  onExpand: (node: GraphNode) => void;
}
