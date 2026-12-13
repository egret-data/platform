import { useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Skeleton } from "@/components/ui/skeleton";
import { dbtCreateBackfill, dbtPlanBackfill } from "@/api/generated/dbt/dbt";
import type { DbtBackfillDto, DbtBackfillMode, DbtBackfillPlan, DbtBackfillPlanRequest } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { PartitionGrid, type GridCell } from "./PartitionGrid";
import { addDays, daysBetween, errCode, estimateText, pipelineErrorText, rangeProblem } from "./pipelineModel";

type Props = {
  ws: string; projectId: string; name: string; env: string; envName: string; production: boolean;
  open: boolean; onOpenChange: (open: boolean) => void;
  start: string; today: string; initialFrom?: string; selector: string;
};
type Step = "range" | "plan" | "confirm";

const ACTION_CLASS = { build: "bg-primary/20 border-primary/40", skip: "bg-background border-border", blocked: "bg-highlight/20 border-highlight/50" } as const;
const ACTION_LABEL = { build: "Will build", skip: "Skipped, already built", blocked: "Blocked, input not ready" } as const;
const ACTION_MARK = { build: "▶", skip: "=", blocked: "?" } as const;

/**
 * Backfill wizard (UX §1.2, §2.2 screen 5): Range, Dry run, Confirm. Preview has no side effect; Run
 * backfill sends the token the preview returned. Any change in step 1 throws the preview away.
 */
type DayRun = { first: string; last: string; count: number; reason: string | null; asset: string | null; partition: string | null };

/** Consecutive days with the same action and the same reason as one line, so a year-long range is a few lines. */
function dayRuns(parts: DbtBackfillPlan["partitions"], action: "blocked" | "skip"): DayRun[] {
  const out: DayRun[] = [];
  // Days are ISO dates, so a string sort is a date sort; the merge below needs them in order.
  for (const q of [...parts].sort((x, y) => (x.key < y.key ? -1 : x.key > y.key ? 1 : 0))) {
    if (q.action !== action) continue;
    const asset = q.blocked_by?.asset ?? null;
    const prev = out[out.length - 1];
    if (prev && prev.reason === (q.reason ?? null) && prev.asset === asset && addDays(prev.last, 1) === q.key) {
      prev.last = q.key;
      prev.count += 1;
    } else {
      out.push({ first: q.key, last: q.key, count: 1, reason: q.reason ?? null, asset, partition: q.blocked_by?.partition ?? null });
    }
  }
  return out;
}

function blockedWhy(g: DayRun): string {
  if (!g.asset) return "an input is not ready.";
  return g.count === 1 ? `${g.asset} for ${g.partition} is not ready.` : `${g.asset} is not ready for these days.`;
}

export function BackfillWizard(p: Props) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [step, setStep] = useState<Step>("range");
  const [from, setFrom] = useState(p.initialFrom ?? addDays(p.today, -6));
  const [to, setTo] = useState(p.today);
  const [mode, setMode] = useState<DbtBackfillMode>("missing");
  const [select, setSelect] = useState("");
  const [parallel, setParallel] = useState("1");
  const [full, setFull] = useState(false);
  const [typed, setTyped] = useState("");
  const [plan, setPlan] = useState<DbtBackfillPlan | null>(null);

  const problem = rangeProblem(from, to, p.start, p.today);
  const par = Number(parallel);
  const parProblem = !Number.isInteger(par) || par < 1 ? "Use a whole number of 1 or more." : null;
  const req = useMemo<DbtBackfillPlanRequest>(
    () => ({ env: p.env, from, to, mode, ...(select.trim() ? { select_override: select.trim() } : {}), full_refresh: full, max_parallel: par }),
    [p.env, from, to, mode, select, full, par],
  );

  const preview = useMutation({
    mutationFn: async () => {
      const r = await dbtPlanBackfill(p.ws, p.projectId, p.name, req);
      if (r.status !== 200) throw new ApiError(r.status, "Could not preview.");
      return r.data;
    },
    onSuccess: (d) => { setPlan(d); setStep("plan"); },
  });
  const create = useMutation({
    mutationFn: async () => {
      const r = await dbtCreateBackfill(p.ws, p.projectId, p.name, { ...req, plan_token: plan!.plan_token, ...(plan!.confirm_required ? { confirm: typed } : {}) });
      const created = (r.status as number) === 201 || (r.status as number) === 202; // 201 from the real server, 202 in the contract before #1096
      if (!created) throw new ApiError(r.status, "Could not start the backfill.");
      return r.data as DbtBackfillDto;
    },
    onSuccess: (b) => {
      void qc.invalidateQueries({ queryKey: ["dbt", p.ws, "backfills"] });
      p.onOpenChange(false);
      navigate(`/explore/${p.ws}/dbt/backfills/${p.projectId}/${b.id}`);
    },
  });

  const busy = preview.isPending || create.isPending;
  const edit = <T,>(set: (v: T) => void) => (v: T) => { set(v); setPlan(null); if (step !== "range") setStep("range"); preview.reset(); create.reset(); };
  const s = plan?.summary;
  const nothing = !!s && s.partitions_build === 0;
  const cells: GridCell[] = (plan?.partitions ?? []).map((q) => ({
    key: q.key, label: ACTION_LABEL[q.action], mark: ACTION_MARK[q.action], className: ACTION_CLASS[q.action],
    detail: q.action === "blocked" && q.blocked_by ? `Waiting for ${q.blocked_by.asset} on ${q.blocked_by.partition}` : undefined,
  }));
  const needTyped = !!plan?.confirm_required;
  const canRun = !!plan && !nothing && !busy && (!needTyped || typed === p.name);
  const stale = errCode(create.error) === "plan_stale" || errCode(create.error) === "plan_expired" || errCode(create.error) === "plan_token_invalid" || errCode(create.error) === "plan_token_used" || errCode(create.error) === "plan_mismatch";

  return (
    <Dialog open={p.open} onOpenChange={(o) => { if (!busy) p.onOpenChange(o); }}>
      <DialogContent className="max-w-3xl" data-testid="backfill-wizard">
        <DialogHeader>
          <DialogTitle>Backfill {p.name} in {p.envName}</DialogTitle>
          <DialogDescription>Step {step === "range" ? 1 : step === "plan" ? 2 : 3} of 3: {step === "range" ? "Range" : step === "plan" ? "Dry run" : "Confirm"}</DialogDescription>
        </DialogHeader>

        {step === "range" ? (
          <form className="space-y-4" onSubmit={(e) => { e.preventDefault(); if (!problem && !parProblem && !busy) preview.mutate(); }}>
            <div className="grid gap-4 sm:grid-cols-2">
              <div className="space-y-1">
                <Label htmlFor="bf-from">From</Label>
                <Input id="bf-from" type="date" value={from} min={p.start} max={p.today} onChange={(e) => edit(setFrom)(e.target.value)} />
              </div>
              <div className="space-y-1">
                <Label htmlFor="bf-to">To</Label>
                <Input id="bf-to" type="date" value={to} min={p.start} max={p.today} onChange={(e) => edit(setTo)(e.target.value)} />
              </div>
            </div>
            {problem ? <p className="text-sm text-destructive" role="alert" data-testid="range-problem">{problem}</p> : null}
            <fieldset className="space-y-2">
              <legend className="text-sm font-medium">Which days</legend>
              <RadioGroup value={mode} onValueChange={(v) => edit(setMode)(v as DbtBackfillMode)}>
                <div className="flex items-center gap-2"><RadioGroupItem id="mode-missing" value="missing" /><Label htmlFor="mode-missing" className="font-normal">Only missing and failed</Label></div>
                <div className="flex items-center gap-2"><RadioGroupItem id="mode-all" value="all" /><Label htmlFor="mode-all" className="font-normal">All in range</Label></div>
              </RadioGroup>
            </fieldset>
            <div className="space-y-1">
              <Label htmlFor="bf-select">Models to build (optional)</Label>
              <Input id="bf-select" value={select} placeholder="e.g. tag:marts+" onChange={(e) => edit(setSelect)(e.target.value)} />
              <p className="text-xs text-muted-foreground">Empty uses the pipeline's own selection{p.selector ? `: ${p.selector}` : ""}.</p>
            </div>
            <div className="grid gap-4 sm:grid-cols-2">
              <div className="space-y-1">
                <Label htmlFor="bf-par">Max parallel</Label>
                <Input id="bf-par" inputMode="numeric" value={parallel} onChange={(e) => edit(setParallel)(e.target.value)} aria-invalid={!!parProblem} />
                {parProblem ? <p className="text-xs text-destructive" role="alert">{parProblem}</p> : <p className="text-xs text-muted-foreground">How many days of this backfill run at the same time (max_parallel).</p>}
              </div>
              <div className="flex items-end gap-2 pb-2">
                <Checkbox id="bf-full" checked={full} onCheckedChange={(v) => edit(setFull)(v === true)} />
                <Label htmlFor="bf-full" className="font-normal">Full refresh</Label>
              </div>
            </div>
            {preview.error ? (
              <Alert variant="destructive"><AlertDescription data-testid="plan-error">{pipelineErrorText(preview.error, "Could not preview this range.")}</AlertDescription></Alert>
            ) : null}
            <div className="flex justify-end gap-2">
              <Button type="button" variant="outline" onClick={() => p.onOpenChange(false)}>Cancel</Button>
              <Button type="submit" disabled={!!problem || !!parProblem || busy} data-testid="backfill-preview">{preview.isPending ? "Calculating…" : "Preview"}</Button>
            </div>
            {preview.isPending ? (
              <div aria-live="polite" className="space-y-2">
                <p className="text-sm text-muted-foreground">Calculating {problem ? "" : daysBetween(from, to)} partitions</p>
                <Skeleton className="h-16 w-full" />
              </div>
            ) : null}
          </form>
        ) : null}

        {step === "plan" && plan && s ? (
          <div className="space-y-4">
            <p className="text-sm" data-testid="plan-summary">
              {s.partitions_total} partitions: {s.partitions_build} to build, {s.partitions_skip} skipped, {s.partitions_blocked} blocked.{" "}
              {s.models_count === 0
                ? "The number of models and the time are not known yet."
                : `${s.model_runs_build} model runs${estimateText(s.estimate_s) ? `, about ${estimateText(s.estimate_s)} at ${s.max_parallel} at a time (from the last runs)` : ", no estimate yet (no earlier runs)"}.`}
            </p>
            {nothing ? <Alert><AlertDescription data-testid="plan-nothing">Nothing to run in this range.</AlertDescription></Alert> : null}
            <PartitionGrid cells={cells} testId="plan-grid" label="Dry run by day" />
            {plan.models.length > 0 && <p className="text-xs text-muted-foreground" data-testid="plan-models">Models: {plan.models.map((m) => m.name).join(", ")}</p>}
            {dayRuns(plan.partitions, "blocked").map((g) => (
              <p key={g.first} className="text-sm" data-testid={`blocked-${g.first}`}>
                {g.count === 1 ? g.first : `${g.first} to ${g.last}`} {g.count === 1 ? "is" : "are"} blocked: {blockedWhy(g)}
              </p>
            ))}
            {dayRuns(plan.partitions, "skip").map((g) => (
              <p key={g.first} className="text-sm text-muted-foreground" data-testid={`skipped-${g.first}`}>
                {g.count === 1 ? g.first : `${g.first} to ${g.last}`} {g.count === 1 ? "is" : "are"} skipped: {g.reason === "asset_not_ready" ? "an input is not ready." : "already built on this release."}
              </p>
            ))}
            <div className="flex justify-between gap-2">
              <Button variant="outline" onClick={() => setStep("range")}>Back</Button>
              <Button disabled={nothing} onClick={() => setStep("confirm")} data-testid="backfill-next">Continue</Button>
            </div>
          </div>
        ) : null}

        {step === "confirm" && plan && s ? (
          <div className="space-y-4">
            <p className="text-sm" data-testid="confirm-summary">
              Build {s.partitions_build} days of {p.name} from {from} to {to} in {p.envName}, {s.max_parallel} at a time{full ? ", with full refresh" : ""}.
            </p>
            {plan.warnings.map((w) => (
              <Alert key={w.code}><AlertDescription data-testid={`warn-${w.code}`}>{w.message}</AlertDescription></Alert>
            ))}
            {plan.needs_approval ? <Alert><AlertDescription data-testid="needs-approval">This backfill waits for an approval before it starts.</AlertDescription></Alert> : null}
            {needTyped ? (
              <div className="space-y-1">
                <Label htmlFor="bf-confirm">Type {p.name} to confirm</Label>
                <Input id="bf-confirm" value={typed} autoComplete="off" onChange={(e) => setTyped(e.target.value)} />
              </div>
            ) : null}
            {create.error ? (
              <Alert variant="destructive">
                <AlertDescription data-testid="create-error">
                  {pipelineErrorText(create.error, "Could not start the backfill.")}{" "}
                  {stale ? <Button variant="link" className="h-auto p-0" onClick={() => { setStep("range"); create.reset(); }}>Back to preview</Button> : null}
                </AlertDescription>
              </Alert>
            ) : null}
            <div className="flex justify-between gap-2">
              <Button variant="outline" disabled={busy} onClick={() => setStep("plan")}>Back</Button>
              <Button disabled={!canRun} onClick={() => create.mutate()} data-testid="backfill-run">{create.isPending ? "Starting…" : plan.needs_approval ? "Request backfill" : "Run backfill"}</Button>
            </div>
          </div>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
