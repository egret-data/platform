import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";

import { useAirflowDeleteInstance } from "@/api/generated/airflow/airflow";
import type { AirflowInstanceDetail } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { errorText } from "@/lib/errorText";
import { invalidateAirflow } from "./airflowQueries";

export function DeleteInstanceDialog({ detail, onClose }: { detail: AirflowInstanceDetail; onClose: () => void }) {
  const { instance, environments } = detail;
  const qc = useQueryClient();
  const remove = useAirflowDeleteInstance();
  const [deleteData, setDeleteData] = useState(false);
  const [typed, setTyped] = useState("");
  const [clusterGone, setClusterGone] = useState(false);
  const [failure, setFailure] = useState<string>();
  const confirmed = !deleteData || typed === instance.name;
  const namespaceGone = instance.phase === "blocked" && instance.reason === "namespace";

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!confirmed || remove.isPending) return;
    setFailure(undefined);
    try {
      await remove.mutateAsync({
        id: instance.id,
        data: {
          confirm_name: deleteData ? typed : instance.name,
          delete_data: deleteData,
          ...(namespaceGone && clusterGone ? { cluster_already_removed: true } : {}),
        },
      });
      invalidateAirflow(qc, instance.id);
      onClose();
    } catch (err) {
      setFailure(errorText(err, "Could not delete the instance."));
      invalidateAirflow(qc, instance.id);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle className="break-all">Delete {instance.name}?</DialogTitle>
          <DialogDescription>
            Running tasks get 10 minutes to end. Then Airflow and everything Egret made for it in the cluster is removed.
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={submit} className="grid gap-4">
          {environments.length > 0 ? (
            <p className="text-sm">
              These environments no longer have an Airflow:{" "}
              <b className="break-words">{environments.map((e) => `${e.project_name} / ${e.environment_name}`).join(", ")}</b>.
            </p>
          ) : null}
          <div className="flex gap-2 rounded-md border p-3">
            <Checkbox id="airflow-delete-data" checked={deleteData} onCheckedChange={(v) => setDeleteData(v === true)} className="mt-0.5" />
            <div>
              <Label htmlFor="airflow-delete-data">Also delete run history and logs</Label>
              <p className="text-sm text-muted-foreground">{deleteData ? "This cannot be undone." : "Without this they are kept."}</p>
            </div>
          </div>
          {deleteData ? (
            <div className="grid gap-1.5">
              <Label htmlFor="airflow-confirm" className="break-all">
                Type {instance.name} to confirm
              </Label>
              <Input id="airflow-confirm" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} />
            </div>
          ) : null}
          {namespaceGone ? (
            <div className="flex gap-2">
              <Checkbox id="airflow-cluster-gone" checked={clusterGone} onCheckedChange={(v) => setClusterGone(v === true)} className="mt-0.5" />
              <Label htmlFor="airflow-cluster-gone">The cluster objects are already removed</Label>
            </div>
          ) : null}
          {failure ? (
            <Alert variant="destructive">
              <AlertDescription>{failure}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" variant="destructive" disabled={!confirmed || remove.isPending}>
              Delete instance
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
