import { useCallback, useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { getDbtListJobsQueryKey, useDbtCreateJob, useDbtUpdateJob } from "@/api/generated/dbt/dbt";
import { DbtOverlap, type DbtDeferTo, type DbtEnvironmentDto, type DbtJobDto } from "@/api/generated/model";
import { localTimezone } from "@/lib/cronSchedule";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { buildNotifications, emailsProblem, emailsText } from "@/routes/dbt/deploy/jobNotify";
import { ScheduleField, type ScheduleValue } from "@/routes/dbt/deploy/ScheduleField";
import { MAX_TIMEOUT_MIN, MIN_TIMEOUT_MIN, WAP_JOB_REFUSAL, parseSteps, stepsBuildModels, stepsProblem, timeoutProblem } from "@/routes/dbt/deploy/jobSteps";

const NO_DEFER = "none";
const deferKey = (d: DbtDeferTo | null | undefined) => (d ? `${d.kind}:${d.id}` : NO_DEFER);

/** Create (no `job`) or edit one job. */
export function JobFormDialog({
  ws,
  projectId,
  job,
  environments,
  otherJobs,
  onClose,
}: {
  ws: string;
  projectId: string;
  job: DbtJobDto | null;
  environments: DbtEnvironmentDto[];
  otherJobs: DbtJobDto[];
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const create = useDbtCreateJob();
  const update = useDbtUpdateJob();
  const [name, setName] = useState(job?.name ?? "");
  const [envId, setEnvId] = useState(job?.environment_id ?? "");
  const [stepsText, setStepsText] = useState((job?.steps ?? ["build"]).join("\n"));
  const [docs, setDocs] = useState(job?.generate_docs ?? false);
  const [defer, setDefer] = useState(deferKey(job?.defer_to));
  const [timeoutMin, setTimeoutMin] = useState(String(Math.round((job?.timeout_s ?? 3600) / 60)));
  const [overlap, setOverlap] = useState<DbtOverlap>(job?.on_overlap ?? DbtOverlap.skip);
  const [apiTrigger, setApiTrigger] = useState(job?.api_trigger ?? false);
  const [enabled, setEnabled] = useState(job?.enabled ?? true);
  const [scheduled, setScheduled] = useState(!!job?.schedule);
  const [schedule, setSchedule] = useState<ScheduleValue | null>(job?.schedule ?? null);
  const [mailFail, setMailFail] = useState(emailsText(job?.notifications?.on_failure));
  const [mailOk, setMailOk] = useState(emailsText(job?.notifications?.on_success));
  const [error, setError] = useState<string | null>(null);
  const onValid = useCallback((v: ScheduleValue | null) => setSchedule(v), []);
  const busy = create.isPending || update.isPending;
  const steps = parseSteps(stepsText);
  const stepsBad = stepsText.trim() !== "" ? stepsProblem(steps) : null;
  const selectedEnv = environments.find((e) => e.id === envId);
  const wapStops = enabled && !!selectedEnv?.wap?.enabled && stepsBuildModels(steps);

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    if (!name.trim()) return setError("Name is required.");
    if (!envId) return setError("Choose the environment the job runs in.");
    const sp = stepsProblem(steps);
    if (sp) return setError(sp);
    const minutes = Number(timeoutMin);
    const tp = timeoutProblem(minutes);
    if (tp) return setError(`Timeout: ${tp}`);
    const mp = emailsProblem(mailFail) ?? emailsProblem(mailOk);
    if (mp) return setError(`Notifications: ${mp}`);
    if (scheduled && !schedule) return setError("Fix the schedule first, or turn it off.");
    const deferTo: DbtDeferTo | null =
      defer === NO_DEFER ? null : ({ kind: defer.split(":")[0], id: defer.split(":")[1] } as DbtDeferTo);
    try {
      if (job) {
        await update.mutateAsync({
          workspace: ws,
          id: projectId,
          job: job.id,
          data: {
            name: name.trim(),
            environment_id: envId,
            enabled,
            steps,
            generate_docs: docs,
            defer_to: deferTo,
            clear_defer_to: deferTo === null && job.defer_to ? true : null,
            timeout_s: minutes * 60,
            schedule: scheduled ? schedule : null,
            clear_schedule: !scheduled && job.schedule ? true : null,
            api_trigger: apiTrigger,
            on_overlap: overlap,
            notifications: buildNotifications(job.notifications, mailFail, mailOk),
          },
        });
        toast.success("Job saved");
      } else {
        await create.mutateAsync({
          workspace: ws,
          id: projectId,
          data: {
            name: name.trim(),
            environment_id: envId,
            enabled,
            steps,
            generate_docs: docs,
            defer_to: deferTo,
            timeout_s: minutes * 60,
            schedule: scheduled ? schedule : null,
            api_trigger: apiTrigger,
            on_overlap: overlap,
            notifications: buildNotifications(undefined, mailFail, mailOk),
          },
        });
        toast.success("Job created");
      }
      await qc.invalidateQueries({ queryKey: getDbtListJobsQueryKey(ws, projectId) });
      onClose();
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not save the job."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-h-[90vh] max-w-xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{job ? `Edit ${job.name}` : "New job"}</DialogTitle>
          <DialogDescription>A job runs dbt commands in order, in one environment, on a schedule or on demand.</DialogDescription>
        </DialogHeader>
        <form onSubmit={onSubmit} className="space-y-4" noValidate>
          <div className="space-y-1.5">
            <Label htmlFor="job-name">Name</Label>
            <Input id="job-name" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="job-env">Environment</Label>
            <Select value={envId} onValueChange={setEnvId}>
              <SelectTrigger id="job-env" className="w-full">
                <SelectValue placeholder={environments.length ? "Choose an environment" : "No environments"} />
              </SelectTrigger>
              <SelectContent>
                {environments.map((e) => (
                  <SelectItem key={e.id} value={e.id}>
                    {e.name} ({e.deployment_type})
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="job-steps">Steps</Label>
            <Textarea
              id="job-steps"
              className="font-mono text-sm"
              rows={4}
              value={stepsText}
              onChange={(e) => setStepsText(e.target.value)}
              aria-invalid={!!stepsBad}
            />
            <p className={stepsBad ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
              {stepsBad ?? "One dbt command per line, without the leading dbt: build, run, test, seed, snapshot, source freshness or compile."}
            </p>
            {wapStops ? (
              <Alert>
                <AlertDescription data-testid="job-wap-refusal">{WAP_JOB_REFUSAL}</AlertDescription>
              </Alert>
            ) : null}
          </div>
          <div className="flex items-center justify-between gap-3">
            <Label htmlFor="job-docs">Generate docs after the run</Label>
            <Switch id="job-docs" checked={docs} onCheckedChange={setDocs} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="job-defer">Defer to</Label>
            <Select value={defer} onValueChange={setDefer}>
              <SelectTrigger id="job-defer" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NO_DEFER}>Nothing (build everything it selects)</SelectItem>
                {environments.map((e) => (
                  <SelectItem key={e.id} value={`environment:${e.id}`}>
                    Environment {e.name}
                  </SelectItem>
                ))}
                {otherJobs
                  .filter((j) => j.id !== job?.id)
                  .map((j) => (
                    <SelectItem key={j.id} value={`job:${j.id}`}>
                      Job {j.name}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
            <p className="text-xs text-muted-foreground">
              Models the job does not build are read from the newest successful run of that target (dbt --defer).
            </p>
          </div>
          <div className="flex items-center justify-between gap-3">
            <Label htmlFor="job-scheduled">Run on a schedule</Label>
            <Switch id="job-scheduled" checked={scheduled} onCheckedChange={setScheduled} />
          </div>
          {scheduled ? (
            <ScheduleField
              ws={ws}
              projectId={projectId}
              initial={job?.schedule ?? { cron: "0 6 * * *", timezone: localTimezone() }}
              onValid={onValid}
            />
          ) : null}
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label htmlFor="job-timeout">Timeout (minutes)</Label>
              <Input
                id="job-timeout"
                inputMode="numeric"
                value={timeoutMin}
                onChange={(e) => setTimeoutMin(e.target.value)}
                aria-describedby="job-timeout-help"
              />
              <p id="job-timeout-help" className="text-xs text-muted-foreground">
                {MIN_TIMEOUT_MIN} to {MAX_TIMEOUT_MIN}. A run that takes longer is stopped.
              </p>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="job-overlap">If a run is still going</Label>
              <Select value={overlap} onValueChange={(v) => setOverlap(v as DbtOverlap)}>
                <SelectTrigger id="job-overlap" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={DbtOverlap.skip}>Skip the new run</SelectItem>
                  <SelectItem value={DbtOverlap.queue}>Queue the new run</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>
          <fieldset className="space-y-3 rounded-md border p-3">
            <legend className="px-1 text-sm font-medium">Email notifications</legend>
            <div className="space-y-1.5">
              <Label htmlFor="job-mail-fail">When a run fails</Label>
              <Input id="job-mail-fail" type="text" placeholder="ana@example.com, ops@example.com" value={mailFail} onChange={(e) => setMailFail(e.target.value)} />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="job-mail-ok">When a run succeeds</Label>
              <Input id="job-mail-ok" type="text" placeholder="Leave empty to send nothing" value={mailOk} onChange={(e) => setMailOk(e.target.value)} />
            </div>
            <p className="text-xs text-muted-foreground">Separate addresses with commas.</p>
          </fieldset>
          <div className="flex items-center justify-between gap-3">
            <Label htmlFor="job-api">Allow starting it by API</Label>
            <Switch id="job-api" checked={apiTrigger} onCheckedChange={setApiTrigger} />
          </div>
          <div className="flex items-center justify-between gap-3">
            <Label htmlFor="job-enabled">Enabled</Label>
            <Switch id="job-enabled" checked={enabled} onCheckedChange={setEnabled} />
          </div>
          {error ? (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={busy}>
              {job ? "Save" : "Create"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
