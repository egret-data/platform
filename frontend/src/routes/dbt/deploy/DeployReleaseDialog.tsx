import { useCallback, useState, type FormEvent } from "react";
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
import type { DbtDeployGate, DbtDeploymentDto, DbtDeploymentKind, DbtEnvironmentDto, DbtReleaseDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { DeployGatePanel } from "@/components/dbt/deploy/DeployGatePanel";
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
  // The server refused with 409 wap_adoption_required: the first deployment of a safe-publish environment moves its tables.
  const [adopting, setAdopting] = useState(false);

  const [fromDay, setFromDay] = useState("");
  const [toDay, setToDay] = useState("");
  const [gate, setGate] = useState<DbtDeployGate | undefined>(undefined);
  const onGate = useCallback((g: DbtDeployGate | undefined) => setGate(g), []);

  const env = environments.find((e) => e.id === envId);
  const rollback = kind === "rollback";
  const needs = env?.promotion_policy.required_approvals ?? 0;
  const pinned = env?.release_id ?? null;
  const choices = releases.filter((r) => r.id !== pinned);
  const production = env?.deployment_type === "production";
  // A backfill is a range of days; the server counts its partitions and says in the gate whether it needs an approval.
  const backfill = fromDay !== "" && toDay !== "" && fromDay <= toDay ? { from: fromDay, to: toDay } : null;
  const rangeBackwards = fromDay !== "" && toDay !== "" && fromDay > toDay;
  const rangeHalf = !rollback && production && (fromDay === "") !== (toDay === "");
  const rangeBad = !rollback && production && (rangeBackwards || rangeHalf);
  // `viewer_can` is the environment's access list for this caller; absent (older server) means no restriction is known.
  const allowed = (e: DbtEnvironmentDto | undefined) => (rollback ? e?.viewer_can?.rollback : e?.viewer_can?.request) !== false;
  const noAccess = env !== undefined && !allowed(env);
  // What the deploy gate says about this backfill (the server counts the partitions and owns the rule).
  const backfillReq = backfill && gate ? gate.requirements.find((r) => r.id === "backfill_approval" && r.status !== "skipped") : undefined;
  const backfillNote = backfillReq?.summary ?? null;
  const gateBlocks = gate !== undefined && !gate.viewer.can_request;
  const ready = envId !== "" && releaseId !== "" && !noAccess && !gateBlocks && !rangeBad;
  const waiting = rollback ? waitingDeployments(deployments, envId) : [];

  const releaseNumber = releases.find((r) => r.id === releaseId)?.number;

  async function onSubmit(e?: FormEvent, confirmAdopt = false) {
    e?.preventDefault();
    setError(null);
    try {
      const res = await create.mutateAsync({
        workspace: ws,
        id: projectId,
        env: envId,
        data: { release_id: releaseId, kind, note: note.trim() || null, ...(confirmAdopt ? { confirm_adopt: true } : {}), ...(!rollback && production && backfill ? { backfill } : {}) },
      });
      await Promise.all([
        qc.invalidateQueries({ queryKey: getDbtListDeploymentsQueryKey(ws, projectId) }),
        qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) }),
      ]);
      toast.success(rollback ? "Rollback requested" : "Deployment requested");
      onClose();
      if (res.status === 201) navigate(`${projectId}/deployments/${res.data.id}`);
    } catch (err) {
      if (!confirmAdopt && dbtErrorKind(err) === "wap_adoption_required") {
        setAdopting(true);
        return;
      }
      setAdopting(false);
      setError(dbtErrorMessage(err, rollback ? "Could not start the rollback." : "Could not start the deployment."));
    }
  }

  if (adopting) {
    const schema = env?.target_schema ?? "the schema";
    const physical = releaseNumber !== undefined ? `${schema}__r${releaseNumber}` : `${schema}__r<n>`;
    return (
      <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>Switch {env?.name ?? "this environment"} to safe publish?</DialogTitle>
            <DialogDescription>This deployment is the first one with safe publish on, so it changes how the existing tables are stored. It happens once.</DialogDescription>
          </DialogHeader>
          <ul className="list-disc space-y-2 pl-5 text-sm" data-testid="adopt-consequences">
            <li>
              For about 1 second per model, anyone reading that model gets a &ldquo;table does not exist&rdquo; error while its table is swapped for a view.
            </li>
            <li>
              The existing tables in <span className="font-mono">{schema}</span> are moved into the schema <span className="font-mono">{physical}</span>, and a view takes their place under the same name, so queries keep working.
            </li>
          </ul>
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="button" disabled={create.isPending} onClick={() => void onSubmit(undefined, true)}>
              {create.isPending ? "Moving the tables…" : "Move the tables and deploy"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    );
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{rollback ? "Roll back" : "Deploy release"}</DialogTitle>
          <DialogDescription>
            {rollback
              ? `Put an earlier release back in this environment. A rollback is allowed during a freeze window.${env?.wap?.enabled ? " Safe publish shows that release's older tables again, without the rows added since." : ""}`
              : "The environment's jobs run on the release you pick, not on the branch head."}
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={(e) => void onSubmit(e)} className="space-y-4" noValidate>
          <div className="space-y-1.5">
            <Label htmlFor="deploy-env">Environment</Label>
            <Select value={envId} onValueChange={(v) => v && setEnvId(v)} disabled={initialEnv !== undefined}>
              <SelectTrigger id="deploy-env" className="w-full">
                <SelectValue placeholder="Choose an environment" />
              </SelectTrigger>
              <SelectContent>
                {environments.map((x) => (
                  <SelectItem key={x.id} value={x.id} disabled={!allowed(x)}>
                    {x.name}
                    {!allowed(x) ? " (no access)" : ""}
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
          {noAccess ? (
            <Alert role="note" data-testid="env-no-access">
              <AlertDescription>
                You cannot {rollback ? "roll back" : "deploy to"} {env?.name}: it has an access list and you are not on it for this. Ask someone who manages its access.
              </AlertDescription>
            </Alert>
          ) : null}
          {!rollback && production ? (
            <fieldset className="space-y-1.5">
              <legend className="text-sm font-medium">Backfill days (optional)</legend>
              <div className="flex flex-wrap items-center gap-2">
                <Label htmlFor="deploy-backfill-from" className="sr-only">Backfill from</Label>
                <Input id="deploy-backfill-from" type="date" className="w-40 focus-visible:ring-2 focus-visible:ring-ring" value={fromDay} max={toDay || undefined} onChange={(e) => setFromDay(e.target.value)} />
                <span className="text-sm text-muted-foreground" aria-hidden>to</span>
                <Label htmlFor="deploy-backfill-to" className="sr-only">Backfill to</Label>
                <Input id="deploy-backfill-to" type="date" className="w-40 focus-visible:ring-2 focus-visible:ring-ring" value={toDay} min={fromDay || undefined} onChange={(e) => setToDay(e.target.value)} />
              </div>
              <p className="text-sm text-muted-foreground">Both days are included. Leave both empty for a normal deployment.</p>
              {backfillNote ? <p className="text-sm text-muted-foreground" data-testid="backfill-note">{backfillNote}</p> : null}
              {rangeBackwards || rangeHalf ? (
                <p className="text-sm text-destructive" role="alert" data-testid="backfill-range-error">
                  {rangeBackwards ? "The first day must not be after the last day." : "Fill in both days, or clear both."}
                </p>
              ) : null}
            </fieldset>
          ) : null}
          {ready || gateBlocks ? <DeployGatePanel ws={ws} projectId={projectId} releaseId={releaseId} envId={envId} kind={kind === "rollback" ? "rollback" : "promote"} backfill={rollback || !production ? null : backfill} onGate={onGate} /> : null}
          {env && !rollback && needs > 0 ? (
            <p className="text-sm text-muted-foreground">
              {env.name} needs {needs} {needs === 1 ? "approval" : "approvals"} before the release goes live.
            </p>
          ) : null}
          {waiting.length > 0 ? (
            <Alert role="note">
              <AlertDescription>
                Rolling back {env?.name ?? "this environment"}: {waiting.length} waiting {waiting.length === 1 ? "deployment" : "deployments"} will be cancelled and will not go
                live ({waiting.map((d) => `${releaseLabel(releases, d.release_id)}, ${statusLabel(d.status).toLowerCase()}`).join("; ")}).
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
