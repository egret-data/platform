import { KIND_ICON } from "@/routes/governance/data/CatalogTree";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ExpandButton } from "@/routes/governance/lineage/ExpandButton";
import { NodeFlags } from "@/routes/governance/lineage/NodeFlags";
import type { LineageGraph } from "@/routes/governance/lineage/lineageGraph";
import type { NodeActions } from "@/routes/governance/lineage/nodeActions";

/**
 * The same graph as a table: one row per object, its distance from the
 * starting object, who it reads and who reads it. For keyboard and screen
 * reader use, and for a screen too narrow for the graph.
 */
export function ObjectList({ graph, actions }: { graph: LineageGraph; actions: NodeActions }) {
  const names = new Map(graph.nodes.map((n) => [n.key, n.ref.name]));
  const join = (keys: string[]) => (keys.length === 0 ? "None known" : keys.map((k) => names.get(k)).join(", "));
  return (
    <Table aria-label="Objects in the lineage graph">
      <TableHeader>
        <TableRow>
          <TableHead>Object</TableHead>
          <TableHead>Kind</TableHead>
          <TableHead>Hops</TableHead>
          <TableHead>Reads</TableHead>
          <TableHead>Read by</TableHead>
          <TableHead>Flags</TableHead>
          <TableHead>Expand</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {graph.nodes.map((n) => {
          const reads = graph.edges.filter((e) => e.to === n.key).map((e) => e.from);
          const readBy = graph.edges.filter((e) => e.from === n.key).map((e) => e.to);
          return (
            <TableRow key={n.key} data-state={n.key === actions.selectedKey ? "selected" : undefined}>
              <TableCell className="break-all font-medium">
                <Button
                  type="button"
                  variant="link"
                  className="h-auto p-0"
                  aria-label={`Select ${n.ref.name}`}
                  aria-pressed={n.key === actions.selectedKey}
                  onClick={() => actions.onSelect(n)}
                >
                  {n.ref.name}
                </Button>
                <div className="text-xs font-normal text-muted-foreground">
                  {n.ref.catalog}.{n.ref.schema}
                  {n.isRoot ? " · Starting object" : ""}
                </div>
              </TableCell>
              <TableCell>{n.kind === "unknown" ? "Not known" : KIND_ICON[n.kind].label}</TableCell>
              <TableCell className="tabular-nums">{n.depth}</TableCell>
              <TableCell className="break-all">{join(reads)}</TableCell>
              <TableCell className="break-all">{join(readBy)}</TableCell>
              <TableCell>
                <NodeFlags node={n} />
              </TableCell>
              <TableCell>
                <ExpandButton node={n} actions={actions} />
              </TableCell>
            </TableRow>
          );
        })}
      </TableBody>
    </Table>
  );
}
