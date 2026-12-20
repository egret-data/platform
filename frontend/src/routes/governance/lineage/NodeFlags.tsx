import { ShieldAlert, ShieldCheck, TriangleAlert } from "lucide-react";
import { StatusBadge } from "@/components/ui/status-badge";
import { Badge } from "@/components/ui/badge";
import type { GraphNode } from "@/routes/governance/lineage/lineageGraph";

/**
 * What the classification overlay says about one object (spec L3): the view's
 * security mode and, for a DEFINER view, whether its owner is cleared for every
 * classification the tables it reads carry (`ViewLineageInfo`). Only an object
 * the reader expanded has these facts; any other says it was not read, and a
 * table says nothing, because it has no security mode.
 */
export function NodeFlags({ node }: { node: GraphNode }) {
  if (!node.loaded) return <span className="text-xs text-muted-foreground">Not expanded</span>;
  const flags = [];
  const v = node.view;
  if (v) {
    const mode = v.securityMode === "unknown" ? "Security mode unknown" : v.securityMode.toUpperCase();
    flags.push(
      <Badge key="mode" variant="outline">
        {mode}
      </Badge>,
    );
    if (v.securityMode === "definer") {
      if (v.ownerCleared === true) {
        flags.push(<StatusBadge key="c" tone="success" icon={ShieldCheck}>Owner cleared</StatusBadge>);
      } else if (v.ownerCleared === false) {
        flags.push(<StatusBadge key="c" tone="destructive" icon={ShieldAlert}>Owner not cleared</StatusBadge>);
      } else {
        flags.push(<StatusBadge key="c" tone="neutral">Owner clearance not known</StatusBadge>);
      }
    }
  }
  if (node.incomplete !== null) {
    flags.push(<StatusBadge key="i" tone="highlight" icon={TriangleAlert}>May be incomplete</StatusBadge>);
  }
  if (flags.length === 0) return null;
  return <span className="flex flex-wrap gap-1">{flags}</span>;
}
