import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { useMe } from "@/api/hooks";
import { useScheduleMutations } from "@/api/alerts";
import { TimezoneSelect } from "@/components/schedule/SchedulePicker";
import type { DbtAlertKind, DbtAlertScopeKind } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import {
  ALERT_KINDS,
  ALERT_KIND_LABEL,
  CHECK_EVERY,
  QUIET_PERIOD,
  SCOPE_KIND_LABEL,
  buildDbtAlert,
  dbtAlertError,
  savedWarnings,
  defaultDraft,
  draftProblem,
  scopeKindsFor,
  type DbtAlertDraft,
} from "./dbtAlert";

export interface DbtAlertPreset {
  kind: DbtAlertKind;
  /** The node `unique_id` and its short name, when the alert starts from one model. */
  node?: { uniqueId: string; name: string } | null;
  /** Who owns the node; used as the address to send to when it is an email. */
  owner?: string | null;
}

/**
 * "New dbt alert": creates a `dbt_alert` in Alerts & Reports. It looks at open incidents of one kind; this is not the
 * pipeline's `notify.on_failure`, which only fires when that pipeline's own run fails.
 */
export function DbtAlertDialog({ ws, projectId, environmentId, preset, open, onOpenChange }: { ws: string; projectId: string; environmentId: string | undefined; preset: DbtAlertPreset; open: boolean; onOpenChange: (o: boolean) => void }) {
  const me = useMe();
  const navigate = useNavigate();
  const { create } = useScheduleMutations(ws);
  const owner = preset.owner && preset.owner.includes("@") ? preset.owner : "";
  const [draft, setDraft] = useState<DbtAlertDraft>(() => defaultDraft(preset.kind, preset.node?.uniqueId ?? null, owner));
  const [error, setError] = useState<string | null>(null);
  // Untouched, the field shows the owner of the model, else the person; once edited it is exactly what they typed.
  const [edited, setEdited] = useState<string | null>(null);
  const emails = edited ?? (owner || me.data?.email || "");
  const set = (patch: Partial<DbtAlertDraft>) => setDraft((d) => ({ ...d, ...patch }));
  const scopes = scopeKindsFor(draft.kind, !!preset.node);
  const changeKind = (next: DbtAlertKind) => {
    const nextScopes = scopeKindsFor(next, !!preset.node);
    setDraft((d) => {
      const scopeKind = nextScopes.includes(d.scopeKind) ? d.scopeKind : nextScopes[0];
      const scopeValue = scopeKind === "node" ? (preset.node?.uniqueId ?? "") : scopeKind === "project" ? "" : d.scopeKind === scopeKind ? d.scopeValue : "";
      return { ...d, kind: next, scopeKind, scopeValue };
    });
  };
  const scopeKind = scopes.includes(draft.scopeKind) ? draft.scopeKind : scopes[0];
  const view: DbtAlertDraft = { ...draft, scopeKind, scopeValue: scopeKind === "node" ? (preset.node?.uniqueId ?? "") : scopeKind === "project" ? "" : draft.scopeKind === scopeKind ? draft.scopeValue : "", emails };
  const problem = draftProblem(view);

  async function submit() {
    setError(null);
    if (problem) return setError(problem);
    if (!environmentId) return setError("Choose an environment first.");
    try {
      const body = buildDbtAlert(view, { projectId, environmentId, nodeName: preset.node?.name ?? null, timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC" });
      const created = await create.mutateAsync(body);
      onOpenChange(false);
      // The server lists what it softened or ignored (create and update only; absent when empty).
      for (const w of savedWarnings(created)) toast.warning(w);
      toast.success("Alert created", { action: { label: "View in Alerts & Reports", onClick: () => navigate(`/explore/${ws}/alerts`) } });
    } catch (e) {
      const known = dbtAlertError(e);
      if (known) setError(known.text);
      else setError(errorText(e, "Could not create the alert."));
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>New dbt alert</DialogTitle>
          <DialogDescription>Counts open incidents in dbt. This is not the pipeline's on_failure notice: that one only fires when that pipeline's own run fails, and this one also watches tests, freshness and build time.</DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <div className="space-y-1">
            <Label htmlFor="dbt-alert-kind">When</Label>
            <Select value={draft.kind} onValueChange={(v) => changeKind(v as DbtAlertKind)}>
              <SelectTrigger id="dbt-alert-kind">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {ALERT_KINDS.map((k) => (
                  <SelectItem key={k} value={k}>
                    {ALERT_KIND_LABEL[k]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          {draft.kind === "build_time_above" ? (
            <div className="space-y-1">
              <Label htmlFor="dbt-alert-pct">Above this share of the 14-day median (%)</Label>
              <Input id="dbt-alert-pct" inputMode="numeric" className="w-28" value={draft.thresholdPct} onChange={(e) => set({ thresholdPct: e.target.value })} />
            </div>
          ) : null}
          {draft.kind === "deadline_missed" ? (
            <>
              <div className="space-y-1">
                <Label htmlFor="dbt-alert-finish-by">Finish by</Label>
                <Input id="dbt-alert-finish-by" type="time" className="w-36" value={draft.finishBy} onChange={(e) => set({ finishBy: e.target.value })} />
              </div>
              <div className="space-y-1">
                <Label htmlFor="dbt-alert-timezone">Time zone</Label>
                <TimezoneSelect id="dbt-alert-timezone" value={draft.timezone} onChange={(timezone) => set({ timezone })} />
              </div>
            </>
          ) : null}
          <div className="space-y-1">
            <Label htmlFor="dbt-alert-scope">Watch</Label>
            <div className="flex gap-2">
              <Select value={scopeKind} onValueChange={(v) => set({ scopeKind: v as DbtAlertScopeKind, scopeValue: "" })}>
                <SelectTrigger id="dbt-alert-scope" className="w-48 shrink-0">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {scopes.map((s) => (
                    <SelectItem key={s} value={s}>
                      {SCOPE_KIND_LABEL[s]}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {scopeKind === "tag" || scopeKind === "pipeline" ? <Input aria-label={scopeKind === "tag" ? "Tag" : "Pipeline"} value={view.scopeValue} onChange={(e) => set({ scopeValue: e.target.value })} /> : null}
              {scopeKind === "node" ? <span className="self-center truncate font-mono text-sm">{preset.node?.name}</span> : null}
            </div>
          </div>
          <div className="space-y-1">
            <Label htmlFor="dbt-alert-emails">Send to</Label>
            <Input id="dbt-alert-emails" value={emails} placeholder="name@example.com, other@example.com" onChange={(e) => setEdited(e.target.value)} />
            <p className="text-xs text-muted-foreground">{owner ? "The owner of the model is filled in." : "Your address is filled in; separate several with commas."}</p>
          </div>
          <div className="flex flex-wrap gap-4">
            <div className="space-y-1">
              <Label htmlFor="dbt-alert-every">Check every</Label>
              <Select value={draft.checkEvery} onValueChange={(v) => set({ checkEvery: v })}>
                <SelectTrigger id="dbt-alert-every" className="w-36">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {CHECK_EVERY.map((c) => (
                    <SelectItem key={c.value} value={c.value}>
                      {c.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="space-y-1">
              <Label htmlFor="dbt-alert-quiet">Quiet period</Label>
              <Select value={draft.quiet} onValueChange={(v) => set({ quiet: v })}>
                <SelectTrigger id="dbt-alert-quiet" className="w-36">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {QUIET_PERIOD.map((q) => (
                    <SelectItem key={q.value} value={q.value}>
                      {q.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <Checkbox id="dbt-alert-resolved" checked={draft.sendResolved} onCheckedChange={(c) => set({ sendResolved: c === true })} />
            <Label htmlFor="dbt-alert-resolved" className="font-normal">
              Send one message when everything is fine again
            </Label>
          </div>
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
        </div>
        <DialogFooter>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button onClick={() => void submit()} disabled={create.isPending}>
            Create alert
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
