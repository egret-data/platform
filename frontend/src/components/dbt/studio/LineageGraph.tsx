import "@xyflow/react/dist/base.css";
import { useMemo } from "react";
import { Background, Controls, Handle, Position, ReactFlow, ReactFlowProvider, type Node, type NodeProps } from "@xyflow/react";
import type { DbtLineageDto, DbtLineageNodeDto } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { layoutLineage, NODE_H, NODE_W } from "./lineageLayout";

type LineageNode = Node<{ node: DbtLineageNodeDto; focus: boolean }>;

function LineageCard({ data }: NodeProps<LineageNode>) {
  const { node, focus } = data;
  return (
    <div
      title={node.path ? `${node.name} — double-click to open ${node.path}` : node.name}
      style={{ width: NODE_W, height: NODE_H }}
      className={cn(
        "flex flex-col justify-center rounded-md border bg-card px-2 text-card-foreground",
        focus ? "border-2 border-primary" : "border-border",
        node.path ? "cursor-pointer" : "opacity-80",
      )}
    >
      <Handle type="target" position={Position.Left} isConnectable={false} className="!size-1 !border-0 !bg-transparent" />
      <Handle type="source" position={Position.Right} isConnectable={false} className="!size-1 !border-0 !bg-transparent" />
      <span className="truncate font-mono text-xs font-medium">{node.name}</span>
      <span className="truncate text-xs text-muted-foreground">
        {node.resource_type}
        {node.materialized ? ` · ${node.materialized}` : ""}
      </span>
    </div>
  );
}

const NODE_TYPES = { model: LineageCard };

/** The `2+model+2` neighbourhood: double-click a node to open its file. */
export default function LineageGraph({
  data,
  focusId,
  onOpen,
}: {
  data: DbtLineageDto;
  focusId: string | null;
  onOpen: (path: string) => void;
}) {
  const laid = useMemo(() => layoutLineage(data), [data]);
  const nodes = useMemo<LineageNode[]>(
    () =>
      laid.nodes.map((p) => {
        const node = data.nodes.find((n) => n.unique_id === p.id)!;
        return {
          id: p.id,
          type: "model",
          position: { x: p.x, y: p.y },
          data: { node, focus: p.id === focusId },
          draggable: false,
          connectable: false,
        };
      }),
    [laid, data.nodes, focusId],
  );
  return (
    <div className="absolute inset-0" data-testid="dbt-lineage" style={{ "--xy-attribution-background-color": "var(--background)" } as React.CSSProperties}>
      <ReactFlowProvider>
        <ReactFlow
          nodes={nodes}
          edges={laid.edges}
          defaultEdgeOptions={{ style: { stroke: "var(--muted-foreground)", strokeWidth: 1.5 } }}
          nodeTypes={NODE_TYPES}
          fitView
          fitViewOptions={{ padding: 0.15, maxZoom: 1 }}
          minZoom={0.2}
          maxZoom={1.5}
          nodesConnectable={false}
          nodesDraggable={false}
          zoomOnDoubleClick={false}
          deleteKeyCode={null}
          onNodeDoubleClick={(_, n) => {
            const path = (n.data as { node: DbtLineageNodeDto }).node.path;
            if (path) onOpen(path);
          }}
          aria-label="Model lineage"
        >
          <Background />
          <Controls showInteractive={false} />
        </ReactFlow>
      </ReactFlowProvider>
    </div>
  );
}
