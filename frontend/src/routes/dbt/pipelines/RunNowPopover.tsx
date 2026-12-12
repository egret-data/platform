import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Play } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { dbtRunPipeline } from "@/api/generated/dbt/dbt";
import type { DbtPipelineInput, DbtRunPipelineRequest } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { errBody, errCode, isDay, pipelineErrorText } from "./pipelineModel";

type Props = {
  ws: string; projectId: string; name: string; env: string; envName: string; production: boolean;
  /** Present when the pipeline is partitioned. */
  partitioned: boolean; start?: string; today?: string; defaultDay: string | null;
  inputs: DbtPipelineInput[]; disabledReason: string | null;
  /** Open on first render: the Pipelines list's Run link. */
  initiallyOpen?: boolean;
};

/**
 * Run now (UX §2.2 screen 4). A pipeline with no partition and no inputs skips the form: one line to confirm.
 * Server refusals show where you are looking: 422 under the field, 409 with a link to the run in progress.
 */
export function RunNowPopover(p: Props) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [open, setOpen] = useState(!!p.initiallyOpen);
  const [day, setDay] = useState<string | null>(null);
  const [full, setFull] = useState(false);
  const [confirm, setConfirm] = useState("");
  const [vars, setVars] = useState<Record<string, string>>({});
  const partition = day ?? p.defaultDay ?? "";
  const simple = !p.partitioned && p.inputs.length === 0;
  const needConfirm = full && p.production;

  const start = useMutation({
    mutationFn: async () => {
      const data: DbtRunPipelineRequest = {
        ...(p.partitioned ? { partition } : {}),
        full_refresh: full,
        ...(needConfirm ? { confirm } : {}),
        ...(p.inputs.length ? { vars: Object.fromEntries(p.inputs.filter((i) => vars[i.name] !== undefined && vars[i.name] !== "").map((i) => [i.name, i.type === "int" ? Number(vars[i.name]) : i.type === "bool" ? vars[i.name] === "true" : vars[i.name]])) } : {}),
      };
      const r = await dbtRunPipeline(p.ws, p.projectId, p.env, p.name, data);
      if (r.status !== 202) throw new ApiError(r.status, "Could not start the run.");
      return r.data;
    },
    onSuccess: (run) => {
      void qc.invalidateQueries({ queryKey: ["dbt", p.ws, "pipelines"] });
      setOpen(false);
      navigate(`/explore/${p.ws}/dbt/runs/${p.projectId}/${run.id}`);
    },
  });

  const err = start.error;
  const code = errCode(err);
  const running = typeof errBody(err).run_id === "string" ? String(errBody(err).run_id) : null;
  const fieldError = code === "partition_invalid" || code === "partition_required" ? pipelineErrorText(err, "") : null;
  const invalidDay = p.partitioned && (!isDay(partition) || (!!p.start && partition < p.start) || (!!p.today && partition > p.today));
  const blocked = start.isPending || invalidDay || (needConfirm && confirm !== p.name);

  if (p.disabledReason) {
    // aria-disabled, not disabled: it stays focusable, so the reason in the title can be read.
    return (
      <Button size="sm" aria-disabled="true" title={p.disabledReason} className="opacity-50" onClick={(e) => e.preventDefault()} data-testid="run-now">
        <Play className="mr-1 h-4 w-4" aria-hidden /> Run now
      </Button>
    );
  }
  const trigger = (
    <Button size="sm" data-testid="run-now">
      <Play className="mr-1 h-4 w-4" aria-hidden /> Run now
    </Button>
  );
  return (
    <Popover open={open} onOpenChange={(o) => { if (!start.isPending) { setOpen(o); if (!o) start.reset(); } }}>
      <PopoverTrigger asChild>{trigger}</PopoverTrigger>
      <PopoverContent align="end" className="w-96 space-y-3" data-testid="run-now-popover">
        <form
          className="space-y-3"
          onSubmit={(e) => { e.preventDefault(); if (!blocked) start.mutate(); }}
        >
          {simple ? (
            <p className="text-sm">Run {p.name} in {p.envName} now?</p>
          ) : (
            <>
              <p className="text-sm font-medium">Run {p.name} in {p.envName}</p>
              {p.partitioned ? (
                <div className="space-y-1">
                  <Label htmlFor="run-day">Day to run</Label>
                  <Input id="run-day" type="date" value={partition} min={p.start} max={p.today} disabled={start.isPending} aria-invalid={!!fieldError || invalidDay} onChange={(e) => setDay(e.target.value)} />
                  <p className="text-xs text-muted-foreground">Starts on the latest day that is missing or failed.</p>
                  {fieldError ? <p className="text-xs text-destructive" role="alert">{fieldError}</p> : null}
                </div>
              ) : null}
              {p.inputs.map((i) => (
                <div key={i.name} className="space-y-1">
                  <Label htmlFor={`var-${i.name}`}>{i.name}</Label>
                  <Input id={`var-${i.name}`} value={vars[i.name] ?? ""} placeholder={i.default == null ? "" : String(i.default)} disabled={start.isPending} onChange={(e) => setVars({ ...vars, [i.name]: e.target.value })} />
                </div>
              ))}
              <div className="flex items-center gap-2">
                <Checkbox id="run-full" checked={full} disabled={start.isPending} onCheckedChange={(v) => setFull(v === true)} />
                <Label htmlFor="run-full" className="font-normal">Full refresh</Label>
              </div>
              {needConfirm ? (
                <div className="space-y-1">
                  <Label htmlFor="run-confirm">Type {p.name} to confirm a full refresh in production</Label>
                  <Input id="run-confirm" value={confirm} autoComplete="off" disabled={start.isPending} onChange={(e) => setConfirm(e.target.value)} />
                </div>
              ) : null}
            </>
          )}
          {err && !fieldError ? (
            <p className="text-sm text-destructive" role="alert" data-testid="run-now-error">
              {pipelineErrorText(err, "Could not start the run.")}{" "}
              {(code === "pipeline_overlap_skipped" || code === "partition_running") && running ? (
                <Link className="underline underline-offset-2" to={`/explore/${p.ws}/dbt/runs/${p.projectId}/${running}`}>Open it</Link>
              ) : null}
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button type="button" variant="outline" size="sm" disabled={start.isPending} onClick={() => setOpen(false)}>Cancel</Button>
            <Button type="submit" size="sm" disabled={blocked} data-testid="run-now-start">{start.isPending ? "Starting…" : "Start"}</Button>
          </div>
        </form>
      </PopoverContent>
    </Popover>
  );
}
