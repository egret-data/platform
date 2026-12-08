import { useState, type FormEvent } from "react";
import { useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { getDbtListDeploymentsQueryKey, getDbtListEnvironmentsQueryKey, useDbtCreateDeployment } from "@/api/generated/dbt/dbt";
import type { DbtDeploymentDto, DbtDeploymentKind, DbtEnvironmentDto, DbtReleaseDto } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { releaseLabel, statusLabel, waitingDeployments } from "@/routes/dbt/deploy/deployStatus";

/**
 * Deploy a release to an environment (`kind: promote`), or put an earlier one back (`rollback`).
 * What the policy requires is only known to the server, so the dialog says what the environment
 * is set to and shows the server's refusal in words (`deploy_in_progress`, `freeze_window`, …).
 */
export function DeployReleaseDialog({
  ws,
  projectId,
  kind,
  releases,
  environments,
  initialEnv,
  initialRelease,
  deployments = [],
  onClose,
}: {
  ws: string;
  projectId: string;
  kind: DbtDeploymentKind;
  releases: readonly DbtReleaseDto[];
  environments: readonly DbtEnvironmentDto[];
  initialEnv?: string;
  initialRelease?: string;
  /** Recent deployments, newest first: a rollback cancels the ones of this environment that still wait. */
  deployments?: readonly DbtDeploymentDto[];
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const create = useDbtCreateDeployment();
  const [envId, setEnvId] = useState(initialEnv ?? "");
  const [releaseId, setReleaseId] = useState(initialRelease ?? "");
  const [note, setNote] = useState("");
  const [error, setError] = useState<string | null>(null);

  const env = environments.find((e) => e.id === envId);
  const rollback = kind === "rollback";
  const needs = env?.promotion_policy.required_approvals ?? 0;
  const pinned = env?.release_id ?? null;
  const choices = releases.filter((r) => r.id !== pinned);
  const ready = envId !== "" && releaseId !== "";
  const waiting = rollback ? waitingDeployments(deployments, envId) : [];

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    try {
      const res = await create.mutateAsync({
        workspace: ws,
        id: projectId,
        env: envId,
        data: { release_id: releaseId, kind, note: note.trim() || null },
      });
      await Promise.all([
        qc.invalidateQueries({ queryKey: getDbtListDeploymentsQueryKey(ws, projectId) }),
        qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) }),
      ]);
      toast.success(rollback ? "Rollback requested" : "Deployment requested");
      onClose();
      if (res.status === 201) navigate(`${projectId}/deployments/${res.data.id}`);
    } catch (err) {
      setError(dbtErrorMessage(err, rollback ? "Could not start the rollback." : "Could not start the deployment."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{rollback ? "Roll back" : "Deploy release"}</DialogTitle>
          <DialogDescription>
            {rollback
              ? "Put an earlier release back in this environment. A rollback is allowed during a freeze window."
              : "The environment's jobs run on the release you pick, not on the branch head."}
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={onSubmit} className="space-y-4" noValidate>
          <div className="space-y-1.5">
            <Label htmlFor="deploy-env">Environment</Label>
            <Select value={envId} onValueChange={(v) => v && setEnvId(v)} disabled={initialEnv !== undefined}>
              <SelectTrigger id="deploy-env" className="w-full">
                <SelectValue placeholder="Choose an environment" />
              </SelectTrigger>
              <SelectContent>
                {environments.map((x) => (
                  <SelectItem key={x.id} value={x.id}>
                    {x.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="deploy-release">Release</Label>
            <Select value={releaseId} onValueChange={(v) => v && setReleaseId(v)}>
              <SelectTrigger id="deploy-release" className="w-full">
                <SelectValue placeholder="Choose a release" />
              </SelectTrigger>
              <SelectContent>
                {choices.map((r) => (
                  <SelectItem key={r.id} value={r.id}>
                    {r.label} ({r.sha.slice(0, 7)})
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="deploy-note">Note (optional)</Label>
            <Input id="deploy-note" className="focus-visible:ring-2 focus-visible:ring-ring" value={note} onChange={(e) => setNote(e.target.value)} maxLength={500} />
          </div>
          {env && !rollback && needs > 0 ? (
            <p className="text-sm text-muted-foreground">
              {env.name} needs {needs} {needs === 1 ? "approval" : "approvals"} before the release goes live.
            </p>
          ) : null}
          {waiting.length > 0 ? (
            <Alert role="note">
              <AlertDescription>
                Rolling back cancels the {waiting.length === 1 ? "deployment" : `${waiting.length} deployments`} still waiting for {env?.name ?? "this environment"}:{" "}
                {waiting.map((d) => `${releaseLabel(releases, d.release_id)} (${statusLabel(d.status).toLowerCase()})`).join(", ")}. They will not go live.
              </AlertDescription>
            </Alert>
          ) : null}
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={!ready || create.isPending}>
              {create.isPending ? "Requesting…" : rollback ? "Roll back" : "Deploy"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
