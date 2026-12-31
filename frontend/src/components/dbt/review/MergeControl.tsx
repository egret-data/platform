import { invalidatePullRequests } from "@/api/pullRequests";
import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Textarea } from "@/components/ui/textarea";
import { ApiError } from "@/api/client";
import { getDbtGetChangeRequestQueryKey, getDbtGetGateQueryKey, getDbtListChangeRequestsQueryKey, useDbtMergeChangeRequest } from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto, DbtMergeErrorBody, DbtMergeGate, DbtMergeMethod } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { openRequirements, shortSha } from "@/components/dbt/review/reviewStatus";

const METHOD_LABEL: Record<DbtMergeMethod, string> = { squash: "Squash and merge", merge: "Create a merge commit", rebase: "Rebase and merge" };
export const MIN_OVERRIDE_REASON = 10;

/** The gate a 409 `gate_not_satisfied` carries, when the body has one. */
function gateOf(e: unknown): DbtMergeGate | undefined {
  if (!(e instanceof ApiError)) return undefined;
  return (e.body as DbtMergeErrorBody | undefined)?.gate ?? undefined;
}

/**
 * Merge, and the override for holders of `dbt:gate:override`. The button follows the gate the page loaded;
 * if the server's answer differs (a check turned red since), the 409 carries the current gate and this
 * dialog shows what is missing instead of a generic error.
 */
export function MergeControl({ ws, projectId, cr, gate }: { ws: string; projectId: string; cr: DbtChangeRequestDto; gate: DbtMergeGate }) {
  const qc = useQueryClient();
  const merge = useDbtMergeChangeRequest();
  const [open, setOpen] = useState(false);
  const [method, setMethod] = useState<DbtMergeMethod>(gate.methods.default);
  const [reason, setReason] = useState("");
  const [override, setOverride] = useState(false);
  const [refused, setRefused] = useState<DbtMergeGate | null>(null);
  const [error, setError] = useState<string | null>(null);
  const live = refused ?? gate;
  const needsOverride = !gate.can_merge || refused !== null;
  const canOverride = live.viewer.can_override;
  const trimmed = reason.trim();

  const reset = () => {
    setRefused(null);
    setError(null);
    setReason("");
    setOverride(false);
    setMethod(gate.methods.default);
  };
  const changeOpen = (o: boolean) => {
    if (!o) reset();
    setOpen(o);
  };

  // While the dialog is open it stays, even if the refetched gate no longer lets this viewer merge.
  const mayOpen = open || gate.viewer.can_merge || gate.viewer.can_override;
  if (!mayOpen) {
    return (
      <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1" data-testid="merge-disabled">
        <Button size="sm" disabled>
          Merge pull request
        </Button>
        {gate.viewer.why_not_merge ? <p className="min-w-0 text-xs text-muted-foreground">{gate.viewer.why_not_merge}</p> : null}
      </div>
    );
  }

  async function submit() {
    setError(null);
    const useOverride = override && canOverride;
    try {
      const res = await merge.mutateAsync({
        workspace: ws,
        id: projectId,
        n: cr.number,
        data: { method, head_sha: gate.head_sha, ...(useOverride ? { override: { reason: trimmed } } : {}) },
      });
      const done = res.status === 200 ? res.data : undefined;
      toast.success(done?.overridden ? `Merged with an override at ${shortSha(done.merged_sha)}` : `Merged at ${shortSha(done?.merged_sha)}`);
      changeOpen(false);
      await Promise.all([
        qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, cr.number) }),
        qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) }),
        qc.invalidateQueries({ queryKey: getDbtListChangeRequestsQueryKey(ws, projectId) }),
        invalidatePullRequests(qc, ws),
        qc.invalidateQueries({ queryKey: ["planning", ws] }),
      ]);
    } catch (e) {
      const kind = dbtErrorKind(e);
      if (kind === "gate_not_satisfied") {
        setRefused(gateOf(e) ?? gate);
        void qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) });
        return;
      }
      if (kind === "override_disabled" || kind === "self_override") {
        // The page offered an override the server will not take: drop the reason form and re-read what this person may do.
        setOverride(false);
        void qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) });
      }
      if (kind === "merge_head_changed") void qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) });
      setError(dbtErrorMessage(e, "Could not merge."));
    }
  }

  const missing = openRequirements(live);
  const reasonOk = trimmed.length >= MIN_OVERRIDE_REASON;
  const asOverride = override && canOverride;
  const blocked = (needsOverride && !asOverride) || (asOverride && !reasonOk) || merge.isPending;

  return (
    <>
      <Button size="sm" variant={gate.viewer.can_merge ? "default" : "outline"} className={gate.viewer.can_merge ? "bg-success text-success-foreground hover:bg-success/90" : undefined} onClick={() => { setOverride(!gate.viewer.can_merge); setOpen(true); }} data-testid="merge-open">
        {gate.viewer.can_merge ? "Merge pull request" : "Merge with override…"}
      </Button>
      <Dialog open={open} onOpenChange={changeOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>{asOverride ? "Merge with an override" : `Merge #${cr.number}`}</DialogTitle>
            <DialogDescription>
              {cr.head_branch} into {cr.base_branch}, at commit <span className="font-mono">{shortSha(gate.head_sha)}</span>.
            </DialogDescription>
          </DialogHeader>

          {refused ? (
            <Alert variant="destructive" role="alert" data-testid="merge-refused">
              <AlertDescription className="space-y-2">
                <p className="font-medium">The merge rules are no longer met.</p>
                <ul className="list-disc space-y-1 pl-4">
                  {missing.map((r) => (
                    <li key={r.id}>
                      {r.title}: {r.summary}
                    </li>
                  ))}
                </ul>
              </AlertDescription>
            </Alert>
          ) : null}
          {!refused && !gate.can_merge ? (
            <Alert data-testid="override-notice">
              <AlertDescription>
                {missing.length} rule{missing.length === 1 ? " is" : "s are"} not met. An override merges anyway and is recorded in the audit log with your reason.
              </AlertDescription>
            </Alert>
          ) : null}
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}

          {gate.methods.allowed.length > 1 ? (
            <div className="space-y-2">
              <p className="text-sm font-medium">Merge method</p>
              <RadioGroup value={method} onValueChange={(v) => setMethod(v as DbtMergeMethod)} aria-label="Merge method">
                {gate.methods.allowed.map((m) => (
                  <div key={m} className="flex items-center gap-2">
                    <RadioGroupItem id={`method-${m}`} value={m} />
                    <Label htmlFor={`method-${m}`} className="font-normal">
                      {METHOD_LABEL[m]}
                    </Label>
                  </div>
                ))}
              </RadioGroup>
            </div>
          ) : null}

          {needsOverride && canOverride ? (
            <div className="space-y-2">
              {!override ? (
                <Button variant="outline" size="sm" onClick={() => setOverride(true)} data-testid="override-start">
                  Override the rules
                </Button>
              ) : (
                <>
                  <Label htmlFor="override-reason">Why is this safe to merge?</Label>
                  <Textarea id="override-reason" value={reason} onChange={(e) => setReason(e.target.value)} placeholder="For example: hotfix for the finance close, reviewed offline with Mai." aria-describedby="override-hint" />
                  <p id="override-hint" className={`text-xs ${reason.length > 0 && !reasonOk ? "text-destructive" : "text-muted-foreground"}`}>
                    {reasonOk ? "This reason is saved in the audit log." : `At least ${MIN_OVERRIDE_REASON} characters, ${MIN_OVERRIDE_REASON - trimmed.length} more to go.`}
                  </p>
                </>
              )}
            </div>
          ) : null}
          {needsOverride && !canOverride ? <p className="text-sm text-muted-foreground">Only someone with the dbt:gate:override permission can merge past unmet rules.</p> : null}

          <DialogFooter>
            <Button variant="outline" onClick={() => changeOpen(false)}>
              Cancel
            </Button>
            <Button variant={asOverride ? "destructive" : "default"} disabled={blocked} onClick={() => void submit()} data-testid="merge-confirm">
              {merge.isPending ? "Merging…" : asOverride ? "Merge anyway" : "Merge pull request"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
