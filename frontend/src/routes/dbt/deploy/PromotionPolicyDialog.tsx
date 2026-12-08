import { useEffect, useState, type FormEvent } from "react";
import { Lock, Plus, Trash2 } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { getDbtListEnvironmentsQueryKey, useDbtUpdatePromotionPolicy, useDbtValidateSchedule } from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto, DbtFreezeWindow, DbtPromotionMode } from "@/api/generated/model";
import { TimezoneSelect } from "@/components/schedule/SchedulePicker";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";

const NONE = "none";
const MAX_APPROVALS = 3;

type Row = { cron: string; duration: string; tz: string };
const toRow = (w: DbtFreezeWindow): Row => ({ cron: w.cron, duration: String(w.duration_minutes), tz: w.tz });

/** The five cron fields, or the reason it is not. A light check: the server owns the real parse. */
export function freezeProblem(r: Row): string | null {
  if (r.cron.trim().split(/\s+/).length !== 5) return "Start: five cron fields, for example 0 18 * * 5.";
  const n = Number(r.duration);
  if (!Number.isInteger(n) || n < 1) return "Length: a whole number of minutes, at least 1.";
  if (r.tz.trim() === "") return "Time zone: choose one from the list.";
  return null;
}

function formatFire(iso: string, timezone: string): string {
  try {
    return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short", timeZone: timezone }).format(new Date(iso));
  } catch {
    return iso;
  }
}

/** "Next freeze: Fri, Dec 11, 6:00 PM", worked out by the server from the cron and the zone, like a job's schedule. */
function NextFreeze({ ws, projectId, cron, tz }: { ws: string; projectId: string; cron: string; tz: string }) {
  const validate = useDbtValidateSchedule();
  const { mutateAsync } = validate;
  const [result, setResult] = useState<{ key: string; text: string; bad: boolean } | null>(null);
  const key = `${cron.trim()}|${tz}`;
  const shown = result?.key === key ? result : null;
  const local = cron.trim().split(/\s+/).length === 5;

  useEffect(() => {
    if (!local) return;
    const t = setTimeout(() => {
      mutateAsync({ workspace: ws, id: projectId, data: { cron: cron.trim(), timezone: tz } })
        .then((r) => {
          if (r.status !== 200) return;
          const first = r.data.next_fire_times[0];
          setResult(
            r.data.valid && first
              ? { key, text: `Next freeze: ${formatFire(first, tz)}`, bad: false }
              : { key, text: r.data.error || "This start time is not valid.", bad: true },
          );
        })
        .catch(() => setResult({ key, text: "Could not work out the next freeze.", bad: true }));
    }, 400);
    return () => clearTimeout(t);
  }, [key, cron, tz, local, ws, projectId, mutateAsync]);

  return (
    <p aria-live="polite" className={`col-span-full text-xs ${shown?.bad ? "text-destructive" : "text-muted-foreground"}`}>
      {!local ? "Next freeze: finish the start time first." : (shown?.text ?? "Next freeze: checking…")}
    </p>
  );
}

/**
 * Edit one environment's promotion policy (`PATCH …/promotion-policy`, `dbt:policy:manage`).
 * Self-approval is shown locked: the server refuses it. A policy looser than the workspace floor
 * comes back as `policy_forbids` and is shown beside the form, nothing is cleared.
 */
export function PromotionPolicyDialog({
  ws,
  projectId,
  env,
  environments,
  onClose,
}: {
  ws: string;
  projectId: string;
  env: DbtEnvironmentDto;
  environments: readonly DbtEnvironmentDto[];
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const update = useDbtUpdatePromotionPolicy();
  const p = env.promotion_policy;
  const [mode, setMode] = useState<DbtPromotionMode>(p.mode);
  const [source, setSource] = useState(p.source_env ?? NONE);
  const [approvals, setApprovals] = useState(String(p.required_approvals));
  const [wait, setWait] = useState(String(p.wait_minutes));
  const [windows, setWindows] = useState<Row[]>(p.freeze_windows.map(toRow));
  const [error, setError] = useState<string | null>(null);
  const others = environments.filter((e) => e.id !== env.id);

  const setWindow = (i: number, patch: Partial<Row>) => setWindows((ws0) => ws0.map((w, j) => (j === i ? { ...w, ...patch } : w)));

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    const need = Number(approvals);
    const minutes = Number(wait);
    if (!Number.isInteger(need) || need < 0 || need > MAX_APPROVALS) {
      setError(`Approvals: a whole number from 0 to ${MAX_APPROVALS}.`);
      return;
    }
    if (!Number.isInteger(minutes) || minutes < 0) {
      setError("Wait: a whole number of minutes, 0 or more.");
      return;
    }
    if (mode === "auto" && source === NONE) {
      setError("Automatic promotion needs a source environment.");
      return;
    }
    for (const w of windows) {
      const problem = freezeProblem(w);
      if (problem) {
        setError(problem);
        return;
      }
    }
    try {
      await update.mutateAsync({
        workspace: ws,
        id: projectId,
        env: env.id,
        data: {
          mode,
          source_env: mode === "auto" ? source : null,
          required_approvals: need,
          allow_self_approval: false,
          wait_minutes: minutes,
          freeze_windows: windows.map((w) => ({ cron: w.cron.trim(), duration_minutes: Number(w.duration), tz: w.tz.trim() })),
        },
      });
      await qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) });
      toast.success("Promotion policy saved");
      onClose();
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not save the policy."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-h-[90vh] max-w-xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle>Promotion policy for {env.name}</DialogTitle>
          <DialogDescription>Who must approve a release before it goes live here, and when it may not.</DialogDescription>
        </DialogHeader>
        <form onSubmit={onSubmit} className="space-y-4" noValidate>
          <div className="space-y-1.5">
            <Label htmlFor="pol-mode">Promotion</Label>
            <Select value={mode} onValueChange={(v) => setMode(v as DbtPromotionMode)}>
              <SelectTrigger id="pol-mode" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="manual">Manual: someone deploys a release</SelectItem>
                <SelectItem value="auto">Automatic: follow another environment</SelectItem>
              </SelectContent>
            </Select>
          </div>
          {mode === "auto" ? (
            <div className="space-y-1.5">
              <Label htmlFor="pol-source">Follow</Label>
              <Select value={source} onValueChange={setSource}>
                <SelectTrigger id="pol-source" className="w-full">
                  <SelectValue placeholder="Choose an environment" />
                </SelectTrigger>
                <SelectContent>
                  {others.map((e) => (
                    <SelectItem key={e.id} value={e.id}>
                      {e.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          ) : null}
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="space-y-1.5">
              <Label htmlFor="pol-approvals">Required approvals</Label>
              <Input id="pol-approvals" type="number" min={0} max={MAX_APPROVALS} value={approvals} onChange={(e) => setApprovals(e.target.value)} />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="pol-wait">Wait before deploying (minutes)</Label>
              <Input id="pol-wait" type="number" min={0} value={wait} onChange={(e) => setWait(e.target.value)} />
            </div>
          </div>
          <p className="flex items-start gap-2 text-sm text-muted-foreground">
            <Lock aria-hidden="true" className="mt-0.5 h-4 w-4 shrink-0" />
            You cannot approve your own deployment, and you cannot change that.
          </p>
          <fieldset className="space-y-2">
            <legend className="text-sm font-medium">Freeze windows</legend>
            <p className="text-xs text-muted-foreground">Promotions are refused inside a window. Rollback is still allowed.</p>
            {windows.map((w, i) => (
              <div key={i} className="grid grid-cols-[1fr_6rem_1fr_auto] items-end gap-2">
                <div className="space-y-1">
                  <Label htmlFor={`fw-cron-${i}`} className="text-xs">
                    Start (cron)
                  </Label>
                  <Input id={`fw-cron-${i}`} value={w.cron} onChange={(e) => setWindow(i, { cron: e.target.value })} className="font-mono text-xs" />
                </div>
                <div className="space-y-1">
                  <Label htmlFor={`fw-len-${i}`} className="text-xs">
                    Minutes
                  </Label>
                  <Input id={`fw-len-${i}`} type="number" min={1} value={w.duration} onChange={(e) => setWindow(i, { duration: e.target.value })} />
                </div>
                <div className="space-y-1">
                  <Label htmlFor={`fw-tz-${i}`} className="text-xs">
                    Time zone
                  </Label>
                  <TimezoneSelect id={`fw-tz-${i}`} value={w.tz} onChange={(tz) => setWindow(i, { tz })} />
                </div>
                <Button type="button" variant="ghost" size="icon" aria-label={`Remove freeze window ${i + 1}`} onClick={() => setWindows((x) => x.filter((_, j) => j !== i))}>
                  <Trash2 className="h-4 w-4" />
                </Button>
                <NextFreeze ws={ws} projectId={projectId} cron={w.cron} tz={w.tz} />
              </div>
            ))}
            <Button type="button" variant="outline" size="sm" onClick={() => setWindows((x) => [...x, { cron: "", duration: "60", tz: "UTC" }])}>
              <Plus className="mr-1 h-4 w-4" /> Freeze window
            </Button>
          </fieldset>
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={update.isPending}>
              {update.isPending ? "Saving…" : "Save policy"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
