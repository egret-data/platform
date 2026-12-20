import { Loader2, Network } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { GraphNode } from "@/routes/governance/lineage/lineageGraph";
import type { NodeActions } from "@/routes/governance/lineage/nodeActions";

/**
 * Expand reads one more hop. When it cannot, it stays in the tab order with
 * `aria-disabled` and the reason beside it (FE-ACTION-4), rather than vanishing.
 * An object already expanded has nothing to expand and shows no button.
 */
export function ExpandButton({ node, actions }: { node: GraphNode; actions: NodeActions }) {
  if (node.loaded) return null;
  const can = actions.expandable(node);
  const busy = actions.reading.has(node.key);
  const blocked = !can.ok || busy;
  return (
    <span className="flex min-w-0 flex-col gap-0.5">
      <Button
        type="button"
        variant="outline"
        size="sm"
        aria-label={`Expand ${node.ref.name}`}
        aria-disabled={blocked}
        aria-describedby={!can.ok ? `${node.key}-why` : undefined}
        className={blocked ? "opacity-60" : undefined}
        onClick={() => {
          if (!blocked) actions.onExpand(node);
        }}
      >
        {busy ? <Loader2 aria-hidden className="animate-spin" /> : <Network aria-hidden />}
        {busy ? "Reading…" : "Expand"}
      </Button>
      {!can.ok ? (
        <span id={`${node.key}-why`} className="text-xs text-muted-foreground">
          {can.reason}
        </span>
      ) : null}
    </span>
  );
}
