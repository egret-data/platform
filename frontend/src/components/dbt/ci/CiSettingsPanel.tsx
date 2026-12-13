import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { Plus, Trash2 } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { getDbtGetCiSettingsQueryKey, useDbtGetCiSettings, useDbtListEnvironments, useDbtPutCiSettings } from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { Forbidden } from "@/routes/Forbidden";
import { DEFER_DEFAULT, MAX_CONCURRENT, NONE, STALE_DAYS, hasProblem, problemsOf, sameForm, toForm, toSettings, type CiForm } from "@/components/dbt/ci/ciSettingsModel";

const envLabel = (e: DbtEnvironmentDto) => `${e.name} (${e.deployment_type})`;

/**
 * The project's CI settings (`GET/PUT .../ci-settings`): where CI runs, which environment's release is the baseline,
 * what to do without one, build variables, and the limits. A new project has no CI environment, and until one is
 * chosen no check runs. Changing them needs `dbt:policy:manage`; others read the values and are told why they cannot edit.
 */
export function CiSettingsPanel({ ws, projectId }: { ws: string; projectId: string }) {
  const can = useWorkspacePermission();
  const canEdit = can("dbt:policy:manage");
  const qc = useQueryClient();
  const q = useDbtGetCiSettings(ws, projectId, { query: { retry: false } });
  const envQ = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: can("dbt:environment:read") } });
  const save = useDbtPutCiSettings();
  const saved = q.data?.status === 200 ? q.data.data : undefined;
  const envs = useMemo(() => (envQ.data?.status === 200 ? envQ.data.data : []), [envQ.data]);
  // `edits` holds the person's unsaved changes; without any, the form follows what the server last said.
  const [edits, setEdits] = useState<CiForm | null>(null);
  const [error, setError] = useState<string | null>(null);
  const form = edits ?? (saved ? toForm(saved) : null);

  if (q.isLoading) return <div className="mt-4" aria-busy="true" data-testid="ci-loading"><ListSkeleton rows={6} cols={2} /></div>;
  if (q.isError || !saved || !form) {
    if (dbtErrorKind(q.error) === "forbidden") return <div className="mt-4"><Forbidden level="section" reason="You need the dbt:cr:read permission to see the CI settings." /></div>;
    return (
      <Alert variant="destructive" className="mt-4" data-testid="ci-error">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load the CI settings.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>Try again</Button>
        </AlertDescription>
      </Alert>
    );
  }

  const edit = (patch: Partial<CiForm>) => {
    setError(null);
    setEdits({ ...form, ...patch });
  };
  const setVar = (i: number, patch: Partial<CiForm["vars"][number]>) => edit({ vars: form.vars.map((r, j) => (j === i ? { ...r, ...patch } : r)) });
  const problems = problemsOf(form);
  const dirty = !sameForm(form, toForm(saved));
  const unset = saved.environment_id == null;
  const noEnvs = !envQ.isLoading && envs.length === 0;
  const readOnlyWhy = canEdit ? null : "You can see these settings. Changing them needs the dbt:policy:manage permission.";
  const lock = !canEdit || save.isPending;

  // The saved environment may not be listed (no permission to list): keep it selectable so the form still shows it.
  const optionFor = (id: string | null | undefined): DbtEnvironmentDto[] => (id && !envs.some((e) => e.id === id) ? [{ id, name: `${id.slice(0, 8)}…`, deployment_type: "staging" } as DbtEnvironmentDto] : []);

  async function onSave() {
    if (!form || hasProblem(problems)) return;
    setError(null);
    try {
      const r = await save.mutateAsync({ workspace: ws, id: projectId, data: toSettings(form) });
      if (r.status !== 200) throw r;
      await qc.invalidateQueries({ queryKey: getDbtGetCiSettingsQueryKey(ws, projectId) });
      await qc.invalidateQueries({ predicate: (query) => JSON.stringify(query.queryKey).includes("/change-requests") });
      setEdits(null);
      toast.success("CI settings saved");
    } catch (e) {
      setError(dbtErrorMessage(e, "Could not save the CI settings."));
    }
  }

  const select = (id: string, value: string, onChange: (v: string) => void, children: React.ReactNode, invalid = false) => (
    <Select value={value} onValueChange={onChange} disabled={lock}>
      <SelectTrigger id={id} className="w-full max-w-sm" aria-invalid={invalid || undefined}><SelectValue /></SelectTrigger>
      <SelectContent>{children}</SelectContent>
    </Select>
  );

  return (
    <section className="mt-4 max-w-2xl space-y-6" aria-label="CI settings" data-testid="ci-settings">
      <p className="text-sm text-muted-foreground">
        CI builds each change request in its own schema and runs the checks. It needs an environment to run in; its engine, catalog and run-as principal decide what CI can reach.
      </p>
      {unset ? (
        <Alert data-testid="ci-unset">
          <AlertDescription>
            <span className="font-medium">CI does not run yet.</span> This project has no CI environment: a new commit starts nothing, and Re-run checks is refused until you choose one below.
          </AlertDescription>
        </Alert>
      ) : null}
      {readOnlyWhy ? <p className="text-sm text-muted-foreground" data-testid="ci-readonly">{readOnlyWhy}</p> : null}
      {noEnvs ? (
        <Alert data-testid="ci-no-envs">
          <AlertDescription>
            {can("dbt:environment:read") ? (
              <>This project has no environments yet. Create one in <Link className="underline" to="?tab=environments">Environments</Link> first; CI runs in one of them.</>
            ) : (
              "You cannot list this project's environments, so you can only see the saved choice."
            )}
          </AlertDescription>
        </Alert>
      ) : null}

      <form className="space-y-6" onSubmit={(e) => { e.preventDefault(); void onSave(); }} noValidate>
        <div className="space-y-1.5">
          <Label htmlFor="ci-env">CI environment</Label>
          {select("ci-env", form.environment, (v) => edit({ environment: v }), <>
            <SelectItem value={NONE}>Not chosen (CI does not run)</SelectItem>
            {[...envs, ...optionFor(saved.environment_id)].map((e) => <SelectItem key={e.id} value={e.id}>{envLabel(e)}</SelectItem>)}
          </>)}
          <p className="text-xs text-muted-foreground">Where CI runs. Its environment variables are passed to the checks; it needs a run-as principal.</p>
        </div>

        <div className="space-y-1.5">
          <Label htmlFor="ci-defer">Defer environment</Label>
          {select("ci-defer", form.defer, (v) => edit({ defer: v }), <>
            <SelectItem value={DEFER_DEFAULT}>Production (default)</SelectItem>
            {[...envs, ...optionFor(saved.defer_environment_id)].map((e) => <SelectItem key={e.id} value={e.id}>{envLabel(e)}</SelectItem>)}
          </>)}
          <p className="text-xs text-muted-foreground">Models that did not change are read from this environment's active release. Leave it on Production unless you have a reason.</p>
        </div>

        <fieldset className="space-y-2">
          <legend className="text-sm font-medium">When the defer environment has no release</legend>
          <RadioGroup value={form.noBaseline} onValueChange={(v) => edit({ noBaseline: v as CiForm["noBaseline"] })} disabled={lock} aria-label="When the defer environment has no release">
            <div className="flex items-start gap-2">
              <RadioGroupItem id="ci-nb-skip" value="skip" className="mt-0.5" />
              <Label htmlFor="ci-nb-skip" className="font-normal">Skip the Slim build and say why. Safe for large projects.</Label>
            </div>
            <div className="flex items-start gap-2">
              <RadioGroupItem id="ci-nb-full" value="full" className="mt-0.5" />
              <Label htmlFor="ci-nb-full" className="font-normal">Build everything. Can be slow and costly on a large project.</Label>
            </div>
          </RadioGroup>
        </fieldset>

        <fieldset className="space-y-2">
          <legend className="text-sm font-medium">Build variables</legend>
          <p className="text-xs text-muted-foreground">Given to dbt as --vars on every CI run, for example a limit on how much data a build reads. Incremental models start from an empty CI schema, so a limit keeps the first build short.</p>
          {form.vars.length === 0 ? <p className="text-sm text-muted-foreground" data-testid="ci-vars-empty">No variables.</p> : null}
          {form.vars.map((r, i) => (
            <div key={i} className="flex items-center gap-2">
              <Input aria-label={`Variable ${i + 1} name`} className="font-mono" placeholder="name" value={r.name} disabled={lock} onChange={(e) => setVar(i, { name: e.target.value })} />
              <Input aria-label={`Variable ${i + 1} value`} placeholder="value" value={r.value} disabled={lock} onChange={(e) => setVar(i, { value: e.target.value })} />
              <Button type="button" variant="ghost" size="icon" aria-label={`Remove variable ${i + 1}`} disabled={lock} onClick={() => edit({ vars: form.vars.filter((_, j) => j !== i) })}>
                <Trash2 className="h-4 w-4" aria-hidden />
              </Button>
            </div>
          ))}
          {problems.vars ? <p role="alert" className="text-xs text-destructive">{problems.vars}</p> : null}
          <Button type="button" variant="outline" size="sm" disabled={lock} onClick={() => edit({ vars: [...form.vars, { name: "", value: "" }] })}>
            <Plus className="mr-1 h-4 w-4" aria-hidden /> Variable
          </Button>
        </fieldset>

        <div className="grid gap-4 sm:grid-cols-2">
          <div className="space-y-1.5">
            <Label htmlFor="ci-max">Concurrent runs</Label>
            <Input id="ci-max" inputMode="numeric" value={form.maxConcurrent} disabled={lock} aria-invalid={!!problems.maxConcurrent} aria-describedby="ci-max-help" onChange={(e) => edit({ maxConcurrent: e.target.value })} />
            <p id="ci-max-help" className={`text-xs ${problems.maxConcurrent ? "text-destructive" : "text-muted-foreground"}`}>{problems.maxConcurrent ?? `Per project, ${MAX_CONCURRENT.min} to ${MAX_CONCURRENT.max}. Others wait in the queue.`}</p>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="ci-stale">Idle days</Label>
            <Input id="ci-stale" inputMode="numeric" value={form.staleDays} disabled={lock} aria-invalid={!!problems.staleDays} aria-describedby="ci-stale-help" onChange={(e) => edit({ staleDays: e.target.value })} />
            <p id="ci-stale-help" className={`text-xs ${problems.staleDays ? "text-destructive" : "text-muted-foreground"}`}>{problems.staleDays ?? `A change request idle this long (${STALE_DAYS.min} to ${STALE_DAYS.max}) loses its CI schema.`}</p>
          </div>
        </div>

        {error ? <Alert variant="destructive" role="alert" data-testid="ci-save-error"><AlertDescription>{error}</AlertDescription></Alert> : null}
        {canEdit ? (
          <div className="flex gap-2">
            <Button type="submit" disabled={!dirty || hasProblem(problems) || save.isPending}>{save.isPending ? "Saving…" : "Save"}</Button>
            <Button type="button" variant="ghost" disabled={!dirty || save.isPending} onClick={() => { setEdits(null); setError(null); }}>Discard changes</Button>
          </div>
        ) : null}
      </form>
    </section>
  );
}
