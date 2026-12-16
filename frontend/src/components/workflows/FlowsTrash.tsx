import { LEGACY_READONLY_REASON } from "@/components/workflows/legacy";
import { useId } from "react";
import { ArchiveRestore, Trash2 } from "lucide-react";
import { useWorkflowListFlows } from "@/api/generated/workflow/workflow";
import type { FlowListItemDto } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { ListStates } from "@/components/explore/ListStates";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { SummaryStrip } from "@/components/explore/SummaryStrip";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { workflowsKeys } from "@/routes/workflows/queryKeys";

const nameOf = (f: Pick<FlowListItemDto, "namespace" | "flow_id">) => `${f.namespace}.${f.flow_id}`;

/**
 * The flows in the trash (KI-119): `GET …/flows?trashed=true`, newest first. Legacy workflows are
 * read-only (R1.5 PR8), so Restore and Delete permanently stay disabled with the reason.
 * A flat table (FE-PAGE-4): the trash has no namespace tree to group by.
 */
export function FlowsTrash({ ws }: { ws: string }) {
  const params = { trashed: true };
  const reasonId = useId();
  const query = useWorkflowListFlows(ws, params, { query: { queryKey: workflowsKeys.flows(ws, params) } });
  const flows: FlowListItemDto[] | undefined = query.data?.status === 200 ? query.data.data : undefined;

  return (
    <ListStates
      isLoading={query.isLoading}
      isError={query.isError}
      error={query.error}
      errorText="The trash could not be loaded. Reload the page to try again."
      hasData={!!flows && flows.length > 0}
      skeletonCols={4}
      empty={<p className="text-sm text-muted-foreground">The trash is empty. A deleted flow stays here until it is restored or deleted permanently.</p>}
    >
      <div className="mb-3" data-testid="flows-trash-summary">
        <SummaryStrip items={[{ label: "flows in the trash", singular: "flow in the trash", value: flows?.length ?? 0 }]} />
      </div>
      <p id={reasonId} className="sr-only">
        {LEGACY_READONLY_REASON}
      </p>
      <Table data-testid="flows-trash">
        <TableHeader>
          <TableRow>
            <TableHead>Flow</TableHead>
            <TableHead>Version</TableHead>
            <TableHead>Deleted</TableHead>
            <TableHead>
              <span className="sr-only">Actions</span>
            </TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {(flows ?? []).map((f) => (
            <TableRow key={f.id}>
              <TableCell className="font-mono text-xs">{nameOf(f)}</TableCell>
              <TableCell className="tabular-nums text-muted-foreground">{f.latest_version != null ? `v${f.latest_version}` : "Draft"}</TableCell>
              <TableCell className="text-muted-foreground">{f.deleted_at ? <RelativeTime iso={f.deleted_at} /> : "—"}</TableCell>
              <TableCell className="text-right">
                <span className="inline-flex gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    aria-label={`Restore ${nameOf(f)}`}
                    disabled
                    title={LEGACY_READONLY_REASON}
                    aria-describedby={reasonId}
                  >
                    <ArchiveRestore aria-hidden />
                    Restore
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    aria-label={`Delete ${nameOf(f)} permanently`}
                    disabled
                    title={LEGACY_READONLY_REASON}
                    aria-describedby={reasonId}
                  >
                    <Trash2 aria-hidden />
                    Delete permanently
                  </Button>
                </span>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </ListStates>
  );
}
