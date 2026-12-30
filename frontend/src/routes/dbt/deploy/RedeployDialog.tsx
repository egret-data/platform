import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { getDbtListDeploymentsQueryKey, getDbtListEnvironmentsQueryKey, useDbtCreateRedeploy } from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";

/** Runs the environment's current release again through write-audit-publish, after one confirmation. */
export function RedeployDialog({
  ws,
  projectId,
  env,
  releaseText,
  onClose,
}: {
  ws: string;
  projectId: string;
  env: DbtEnvironmentDto;
  releaseText: string;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const create = useDbtCreateRedeploy();
  const [note, setNote] = useState("");
  const [error, setError] = useState<string | null>(null);
  const adopts = !env.wap.adopted;

  async function onConfirm() {
    setError(null);
    try {
      const res = await create.mutateAsync({
        workspace: ws,
        id: projectId,
        env: env.id,
        data: { note: note.trim() || null, ...(adopts ? { confirm_adopt: true } : {}) },
      });
      await Promise.all([
        qc.invalidateQueries({ queryKey: getDbtListDeploymentsQueryKey(ws, projectId) }),
        qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) }),
      ]);
      toast.success(`Running ${releaseText} again through the audit`);
      onClose();
      if (res.status === 201) navigate(`${projectId}/deployments/${res.data.id}`);
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not run the release again."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>Run {releaseText} again?</DialogTitle>
          <DialogDescription>
            The current tables of snapshots and incremental models are copied into a new schema first, so their history and rows are kept and this is
            cheaper than a full rebuild (models set to full_refresh start again). The other models are built again. What readers see stays as it is
            until the audit passes. Approval and access rules apply as for a deployment.
          </DialogDescription>
        </DialogHeader>
        {adopts ? (
          <p className="text-sm text-muted-foreground">
            The first run in {env.target_schema} also moves its existing tables into the release schema and puts views in their place.
          </p>
        ) : null}
        <div className="space-y-1">
          <Label htmlFor="redeploy-note" className="text-xs text-muted-foreground">
            Note (optional)
          </Label>
          <Input id="redeploy-note" value={note} onChange={(e) => setNote(e.target.value)} placeholder={`Run ${releaseText} again`} />
        </div>
        {error ? (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        ) : null}
        <DialogFooter>
          <Button type="button" variant="ghost" onClick={onClose}>
            Cancel
          </Button>
          <Button type="button" disabled={create.isPending} onClick={() => void onConfirm()}>
            {create.isPending ? "Requesting…" : "Run again"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
