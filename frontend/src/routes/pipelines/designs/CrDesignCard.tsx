import { useState } from "react";
import { Link } from "react-router-dom";
import { PencilRuler } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { useDesigns, useDesignsAvailable, useLinkDesign } from "@/api/designs";
import type { DbtDesignRefDto } from "@/api/designs.contract";
import { errorText } from "@/lib/errorText";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { DesignStateBadge, designErrorText, designPath } from "./designUi";

/**
 * The Design card on a change request's Overview (PR 22). Renders nothing until the server answers the
 * Designs API, so a build ahead of the backend shows no trace of it. The generated CR type has no `design`
 * yet, so the caller passes it from a cast (`(cr as { design?: DbtDesignRefDto | null }).design`).
 */
export function CrDesignCard({ ws, projectId, n, design, pickerOpen, onPickerOpenChange }: {
  ws: string; projectId: string; n: number; design: DbtDesignRefDto | null | undefined;
  /** Controlled picker, so the merge gate's "Link a design" can open it. Uncontrolled when omitted. */
  pickerOpen?: boolean; onPickerOpenChange?: (open: boolean) => void;
}) {
  const available = useDesignsAvailable(ws);
  const can = useWorkspacePermission();
  const link = useLinkDesign(ws, projectId, n);
  const [own, setOwn] = useState(false);
  const picking = pickerOpen ?? own;
  const setPicking = (o: boolean) => (onPickerOpenChange ? onPickerOpenChange(o) : setOwn(o));
  const [unlinking, setUnlinking] = useState(false);
  if (!available) return null;
  const canLink = can("dbt:cr:create");
  const reason = "You need permission to edit this change request to link a design.";
  const done = (msg: string, after?: () => void) => ({
    onSuccess: () => { toast.success(msg); after?.(); },
    onError: (e: unknown) => toast.error(designErrorText(e, errorText(e, "Could not update the link."))),
  });

  return (
    <section aria-labelledby="cr-design" data-testid="cr-design-card" className="space-y-2">
      <h2 id="cr-design" className="text-base font-semibold">Design</h2>
      {design ? (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border p-3">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <Link className="font-medium hover:underline" to={designPath(ws, design.project_id, design.name)}>{design.title}</Link>
              <DesignStateBadge state={design.state} />
            </div>
            <p className="text-sm text-muted-foreground">
              {design.state === "approved"
                ? `Approved as version ${design.approved_revision ?? "?"}${design.approved_by ? ` by ${personName(design.approved_by)}` : ""}.`
                : "Not approved yet. A design gate needs an approved design."}
            </p>
          </div>
          <div className="flex gap-2">
            <Button variant="outline" size="sm" disabled={!canLink} title={!canLink ? reason : undefined} onClick={() => setPicking(true)}>Change</Button>
            <Button variant="outline" size="sm" disabled={!canLink} title={!canLink ? reason : undefined} onClick={() => setUnlinking(true)}>Unlink</Button>
          </div>
        </div>
      ) : (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-dashed p-3">
          <div className="flex items-center gap-2 text-sm text-muted-foreground">
            <PencilRuler aria-hidden="true" className="size-4" />
            <span>No design linked. Link the design this change implements.</span>
          </div>
          <Button size="sm" variant="outline" disabled={!canLink} title={!canLink ? reason : undefined} onClick={() => setPicking(true)}>Link a design</Button>
        </div>
      )}
      {picking ? (
        <Picker ws={ws} projectId={projectId} current={design?.name ?? null} pending={link.isPending} onClose={() => setPicking(false)}
          onPick={(name) => link.mutate(name, done("Design linked.", () => setPicking(false)))} />
      ) : null}
      <ConfirmActionDialog open={unlinking} onOpenChange={setUnlinking} title="Unlink this design?"
        description="The change request stops pointing at the design. The design itself is not changed."
        confirmLabel="Unlink" onConfirm={() => link.mutate(null, done("Design unlinked."))} />
    </section>
  );
}

function Picker({ ws, projectId, current, pending, onClose, onPick }: {
  ws: string; projectId: string; current: string | null; pending: boolean; onClose: () => void; onPick: (name: string) => void;
}) {
  const q = useDesigns(ws, { state: "approved,in_review", limit: 50 }, projectId);
  const items = (q.data?.items ?? []).filter((d) => d.name !== current);
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Link a design</DialogTitle>
          <DialogDescription>Approved designs and designs in review in this project.</DialogDescription>
        </DialogHeader>
        {q.isLoading ? <Skeleton className="h-20 w-full" /> : q.isError ? (
          <p role="alert" className="text-sm text-destructive">{errorText(q.error, "Could not load designs.")}</p>
        ) : items.length === 0 ? (
          <p className="text-sm text-muted-foreground">No approved designs in this project yet. Approve one on the Designs page, then link it here.</p>
        ) : (
          <ul className="max-h-72 space-y-1 overflow-auto">
            {items.map((d) => (
              <li key={d.name}>
                <button type="button" disabled={pending} onClick={() => onPick(d.name)}
                  className="flex w-full items-center justify-between gap-2 rounded-md border px-3 py-2 text-left text-sm hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                  <span className="min-w-0 truncate">{d.title}<span className="ml-2 font-mono text-xs text-muted-foreground">{d.name}</span></span>
                  <DesignStateBadge state={d.state} />
                </button>
              </li>
            ))}
          </ul>
        )}
        <DialogFooter><Button variant="outline" onClick={onClose}>Cancel</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
