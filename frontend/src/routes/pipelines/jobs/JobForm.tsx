import { useCallback, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Link, useNavigate } from "react-router-dom";
import { GitPullRequest } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { localTimezone, type StructuredSchedule } from "@/lib/cronSchedule";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { errorText } from "@/lib/errorText";
import { ApiError } from "@/api/client";
import { BuildField } from "./BuildField";
import { FieldIssue } from "./FieldIssue";
import { invalidProps } from "./fieldProps";
import { fieldIssues, firstField, isTouched, jobValues, sentence, startState, tellToSend, type JobField, type JobFormState } from "./jobForm";
import { jobChangePath, pipelinesPath, pullRequestPath } from "./jobPaths";
import { retriesText, TEXTS } from "./jobTexts";
import { dbtCreateJobChange, type DbtJobIssue, type DbtJobOptions } from "./jobTypes";
import { newRequestId } from "./requestId";
import { TellField } from "./TellField";
import { useJobPreview } from "./useJobPreview";
import { WhenField } from "./WhenField";
import { WrittenFile } from "./WrittenFile";

const RETRIES = [0, 1, 2, 3, 4, 5];
const CONTROL: Record<JobField, string[]> = {
  name: ["job-name"],
  select: ["job-select"],
  exclude: ["job-exclude"],
  cron: ["job-sched-cron", "job-sched-period"],
  timezone: ["job-timezone"],
  retries: ["job-retries"],
};

interface Refusal {
  /** The values the server refused; its issues go once one of them changes. */
  values: string;
  issues: DbtJobIssue[];
}
interface Taken {
  name: string;
  projectId: string;
  pullRequest: { number: number; projectId: string } | null;
}

const details = (e: ApiError) => (e.body as { details?: Record<string, unknown> } | undefined)?.details ?? {};

export function JobForm({ ws, projectId, options, children }: {
  ws: string;
  projectId: string;
  options: DbtJobOptions;
  /** The Project field, when there is one to choose. */
  children?: React.ReactNode;
}) {
  const navigate = useNavigate();
  const [start] = useState(() => startState(localTimezone()));
  const [state, setState] = useState<JobFormState>(start);
  const set = useCallback((patch: Partial<JobFormState>) => setState((s) => ({ ...s, ...patch })), []);
  const onSched = useCallback((sched: StructuredSchedule) => set({ sched }), [set]);
  const onCrontab = useCallback((crontab: string) => set({ crontab }), [set]);
  const onRawCron = useCallback((rawCron: boolean) => set({ rawCron }), [set]);

  const values = jobValues(state);
  const valuesKey = JSON.stringify([projectId, values]);
  const preview = useJobPreview(ws, projectId, values);

  const [left, setLeft] = useState<Partial<Record<JobField, boolean>>>({});
  const leave = (field: JobField) => setLeft((l) => (l[field] ? l : { ...l, [field]: true }));
  const [pressed, setPressed] = useState(false);
  const [refusal, setRefusal] = useState<Refusal | null>(null);
  const [taken, setTaken] = useState<Taken | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [moreOpen, setMoreOpen] = useState(false);
  const [zoneOpen, setZoneOpen] = useState(false);
  const [discard, setDiscard] = useState(false);
  const [sending, setSending] = useState(false);
  const inFlight = useRef(false);
  /** One per opened form, kept until the answer to it is known. */
  const requestId = useRef("");

  const issues = refusal?.values === valuesKey ? refusal.issues : preview.preview?.issues ?? [];
  const by = fieldIssues(issues);
  const nameTaken = taken?.name === values.name && taken.projectId === projectId ? taken : null;
  const shown = (field: JobField) => (pressed || left[field] ? by[field]?.message : undefined);
  const nameIssue = nameTaken ? TEXTS.nameExists : shown("name");

  const touched = isTouched(state, start);
  useUnsavedChangesWarning(touched);

  /** Opens what hides the control first, so it is on the screen when it gets the focus. */
  const goToControl = (ids: string[], field?: JobField) => {
    flushSync(() => {
      if (field === "exclude") setMoreOpen(true);
      if (field === "timezone") setZoneOpen(true);
    });
    ids.map((id) => document.getElementById(id)).find(Boolean)?.focus();
  };
  const goToField = (field: JobField) => goToControl(CONTROL[field], field);

  const tell = tellToSend(state.tell, options.tell);
  const tellMissing =
    tell?.kind === "slack" && !tell.channel ? "enter the channel"
    : tell?.kind === "person" && !tell.user_id ? "choose a person"
    : undefined;

  async function create() {
    if (inFlight.current) return;
    setPressed(true);
    setFailure(null);
    const first = firstField(by);
    if (preview.current && first) return goToField(first);
    if (tellMissing) return goToControl([state.tell.kind === "slack" ? "job-channel" : "job-person"]);
    inFlight.current = true;
    setSending(true);
    requestId.current ||= newRequestId();
    const id = requestId.current;
    try {
      await dbtCreateJobChange(ws, projectId, {
        request_id: id,
        action: "create",
        name: values.name,
        values,
        file_sha: null,
        change_request: null,
        ...(tell && { tell }),
      });
      // `inFlight` stays set: the form may still be on the screen for a second click while the route changes.
      navigate(jobChangePath(ws, projectId, id), { replace: true });
    } catch (e) {
      // Only an answer the server meant settles the id; after silence or a 5xx the same one goes again.
      if (e instanceof ApiError && e.status < 500) requestId.current = "";
      inFlight.current = false;
      setSending(false);
      refused(e);
    }
  }

  function refused(e: unknown) {
    if (e instanceof ApiError && e.code === "scheduled_job_exists") {
      const d = details(e) as { change_request?: { number?: number } | null; project?: { id?: string } | null };
      const number = d.change_request?.number;
      setTaken({
        name: values.name,
        projectId,
        pullRequest: typeof number === "number" ? { number, projectId: d.project?.id ?? projectId } : null,
      });
      goToField("name");
      return;
    }
    if (e instanceof ApiError && e.code === "scheduled_job_invalid") {
      const list = (details(e).issues ?? []) as DbtJobIssue[];
      setRefusal({ values: valuesKey, issues: list });
      const first = firstField(fieldIssues(list));
      if (first) goToField(first);
      return;
    }
    const text = errorText(e, "Could not create the pull request.");
    setFailure(e instanceof ApiError ? sentence(text) : text);
  }

  const unavailable = !options.available ? options.refusal?.message : undefined;
  const previewProblem = preview.error ? errorText(preview.error, "Could not write the file.") : undefined;

  return (
    <div className="grid items-start gap-8 lg:grid-cols-2">
      <form
        noValidate
        className="min-w-0 space-y-5"
        onSubmit={(e) => { e.preventDefault(); void create(); }}
      >
        {options.can_write_files === false && <p role="status" className="text-sm text-destructive">{TEXTS.cannotWrite}</p>}
        {options.environments.length === 0 && options.available && <p role="status" className="text-sm text-muted-foreground">{TEXTS.noEnvironment}</p>}
        {children}
        <div className="space-y-1.5">
          <Label htmlFor="job-name">Name</Label>
          <Input
            id="job-name"
            value={state.name}
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => set({ name: e.target.value })}
            onBlur={() => { if (state.name) leave("name"); }}
            {...invalidProps("job-name", nameIssue)}
          />
          <FieldIssue id="job-name-issue" message={nameIssue} />
          {nameTaken?.pullRequest && (
            <Link className="text-sm text-primary underline" to={pullRequestPath(ws, nameTaken.pullRequest.projectId, nameTaken.pullRequest.number)}>
              Pull request #{nameTaken.pullRequest.number}
            </Link>
          )}
        </div>
        <BuildField
          ws={ws}
          projectId={projectId}
          select={state.select}
          exclude={state.exclude}
          allModels={state.allModels}
          issue={shown("select")}
          onSelect={(select) => set({ select })}
          onAllModels={(allModels) => set({ allModels })}
          onLeave={() => { if (state.select) leave("select"); }}
        />
        <WhenField
          sched={state.sched}
          rawCron={state.rawCron}
          crontab={state.crontab}
          timezone={state.timezone}
          zoneOpen={zoneOpen}
          cronIssue={shown("cron")}
          zoneIssue={shown("timezone")}
          nextStart={preview.preview?.next_starts[0]}
          clockChanges={preview.preview?.clock_changes ?? false}
          onSched={onSched}
          onRawCron={onRawCron}
          onCrontab={onCrontab}
          onTimezone={(timezone) => { set({ timezone }); leave("timezone"); }}
          onZoneOpen={() => setZoneOpen(true)}
          onLeave={() => leave("cron")}
        />
        <div className="space-y-1.5">
          <Label htmlFor="job-retries">If it fails</Label>
          <div className="flex flex-col gap-2 sm:flex-row sm:items-start">
            <div className="min-w-0 flex-1 space-y-1.5">
              <Select value={String(state.retries)} onValueChange={(v) => set({ retries: Number(v) })}>
                <SelectTrigger id="job-retries" className="w-full" {...invalidProps("job-retries", shown("retries"))}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {RETRIES.map((n) => <SelectItem key={n} value={String(n)}>{retriesText(n)}</SelectItem>)}
                </SelectContent>
              </Select>
              <FieldIssue id="job-retries-issue" message={shown("retries")} />
            </div>
            <TellField
              ws={ws}
              projectId={projectId}
              options={options.tell}
              choice={state.tell}
              channelIssue={pressed ? tellMissing : undefined}
              onChange={(choice) => set({ tell: choice })}
            />
          </div>
        </div>
        <div className="flex items-center justify-between gap-3">
          <div>
            <Label htmlFor="job-tests">Run the tests</Label>
            <p id="job-tests-when" className="text-sm text-muted-foreground">{state.tests ? "After each model" : "Not at all"}</p>
          </div>
          <Switch id="job-tests" aria-describedby="job-tests-when" checked={state.tests} onCheckedChange={(tests) => set({ tests })} />
        </div>
        <div className="space-y-1.5">
          <Button type="button" variant="link" size="sm" className="h-auto p-0" aria-expanded={moreOpen} onClick={() => setMoreOpen((o) => !o)}>
            More
          </Button>
          {moreOpen && (
            <div className="space-y-1.5">
              <Label htmlFor="job-exclude">Leave out</Label>
              <Input
                id="job-exclude"
                value={state.exclude}
                className="font-mono"
                autoComplete="off"
                spellCheck={false}
                onChange={(e) => set({ exclude: e.target.value })}
                onBlur={() => leave("exclude")}
                {...invalidProps("job-exclude", shown("exclude"))}
              />
            </div>
          )}
          <FieldIssue id="job-exclude-issue" message={shown("exclude")} />
        </div>
        <div aria-live="polite" className="space-y-1 text-sm text-destructive">
          {by.other.map((i) => <p key={`${i.field}-${i.code}`}>{sentence(i.message)}</p>)}
          {failure && <p>{failure}</p>}
          {unavailable && <p>{sentence(unavailable)}</p>}
        </div>
        {!options.pull_requests && <p className="text-sm text-muted-foreground">{TEXTS.noPullRequests}</p>}
        <div className="flex flex-wrap gap-3">
          {options.pull_requests && (
            <Button type="submit" aria-disabled={sending}>
              <GitPullRequest className="h-4 w-4" aria-hidden />
              Create pull request
            </Button>
          )}
          <Button type="button" variant="outline" onClick={() => (touched ? setDiscard(true) : navigate(pipelinesPath(ws)))}>
            Cancel
          </Button>
        </div>
      </form>
      <WrittenFile
        path={preview.preview?.path}
        text={preview.lastText}
        stale={preview.preview !== undefined && !preview.preview.text}
        problem={previewProblem}
      />
      <ConfirmActionDialog
        open={discard}
        onOpenChange={setDiscard}
        title="Discard this job?"
        description="What you typed is not saved."
        confirmLabel="Discard"
        onConfirm={() => navigate(pipelinesPath(ws))}
      />
    </div>
  );
}
