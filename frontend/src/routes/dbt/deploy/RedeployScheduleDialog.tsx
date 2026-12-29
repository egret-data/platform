import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtGetScheduleQueryKey,
  getDbtListReleasesQueryKey,
  useDbtApproveSchedule,
  useDbtGetSchedule,
  useDbtPutSchedule,
  useDbtTakeOver,
} from "@/api/generated/dbt/dbt";
import type { DbtEnvironmentDto, DbtRedeployCadence, DbtRedeployScheduleDto, DbtRedeployScheduleRequest, DbtReleaseDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { releaseLabel } from "@/routes/dbt/deploy/deployStatus";

const CADENCES: { value: DbtRedeployCadence; label: string }[] = [
  { value: "daily", label: "Daily" },
  { value: "weekly", label: "Weekly" },
  { value: "hourly", label: "Hourly" },
];
const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const STATE_LABEL: Record<string, string> = {
  off: "Off",
  scheduled: "Scheduled",
  waiting_approval: "Waiting for approval",
  paused: "Paused",
  running: "Running",
  failed: "Failed",
};

function pad(n: number): string {
  return String(n).padStart(2, "0");
}

export function formatDuration(seconds: number): string {
  if (seconds < 60) return `${seconds}s`;
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return s === 0 ? `${m}m` : `${m}m ${s}s`;
}

/** Cost sentence shown before the schedule is saved. */
export function costSentence(lastBuildSeconds?: number | null): string {
  const base = "Views and tables are built again; snapshots and incremental models add what is new";
  return lastBuildSeconds === null || lastBuildSeconds === undefined
    ? `${base}.`
    : `${base} — the last build took ${formatDuration(lastBuildSeconds)}.`;
}

/** The timing in words, as an approver reads it. */
function timingText(s: DbtRedeployScheduleDto): string {
  if (s.cadence === "hourly") return `every hour at minute ${s.minute} (${s.timezone})`;
  const day = s.cadence === "weekly" ? `every ${WEEKDAYS[s.weekday ?? 0]}` : "daily";
  return `${day} at ${pad(s.hour ?? 0)}:${pad(s.minute)} (${s.timezone})`;
}

function stateLabel(s: DbtRedeployScheduleDto): string {
  if (s.state === "waiting_approval" && s.approval_lapsed) return "Needs approval again";
  return STATE_LABEL[s.state] ?? s.state;
}

/**
 * "Run again on a schedule": the compact section beside Run again on the Deploy page. A dialog
 * so it is keyboard-reachable, stays usable at 390 px and follows the theme's light and dark
 * tokens.
 */
export function RedeployScheduleDialog({
  ws,
  projectId,
  env,
  releases,
  onClose,
}: {
  ws: string;
  projectId: string;
  env: DbtEnvironmentDto;
  releases: readonly DbtReleaseDto[];
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const query = useDbtGetSchedule(ws, projectId, env.id, { query: { retry: false } });
  const save = useDbtPutSchedule();
  const approve = useDbtApproveSchedule();
  const takeOver = useDbtTakeOver();
  const view = query.data?.status === 200 ? query.data.data : undefined;
  const schedule = view?.schedule ?? null;
  const canApprove = env.viewer_can?.approve !== false;
  const defaultTz = (() => {
    try {
      return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
    } catch {
      return "UTC";
    }
  })();

  const [cadence, setCadence] = useState<DbtRedeployCadence>("daily");
  const [hour, setHour] = useState(2);
  const [minute, setMinute] = useState(30);
  const [weekday, setWeekday] = useState(1);
  const [timezone, setTimezone] = useState(defaultTz);
  const [enabled, setEnabled] = useState(true);
  const [error, setError] = useState<string | null>(null);
  /** What the approver was looking at when the server said it had changed. */
  const [refused, setRefused] = useState<DbtRedeployScheduleDto | null>(null);

  useEffect(() => {
    if (!schedule) return;
    setCadence(schedule.cadence);
    setHour(schedule.hour ?? 2);
    setMinute(schedule.minute);
    setWeekday(schedule.weekday ?? 1);
    setTimezone(schedule.timezone);
    setEnabled(schedule.enabled);
  }, [schedule]);

  async function refresh() {
    await qc.invalidateQueries({ queryKey: getDbtGetScheduleQueryKey(ws, projectId, env.id) });
  }

  async function onSave(e: React.FormEvent) {
    e.preventDefault();
    setError(null);
    const body: DbtRedeployScheduleRequest = {
      cadence,
      hour: cadence === "hourly" ? null : hour,
      minute,
      weekday: cadence === "weekly" ? weekday : null,
      timezone: timezone.trim(),
      enabled,
    };
    try {
      const res = await save.mutateAsync({ workspace: ws, id: projectId, env: env.id, data: body });
      await refresh();
      const next = res.status === 200 ? res.data.schedule : null;
      if (next?.state === "waiting_approval" && next.approval_lapsed) {
        toast.success("Schedule saved — needs approval again");
      } else if (next?.state === "waiting_approval") {
        toast.success("Schedule saved — waiting for approval");
      } else {
        toast.success("Schedule saved");
      }
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not save the schedule."));
    }
  }

  async function onApprove() {
    if (!schedule?.release_id) return;
    setError(null);
    // Exactly what is on the screen: the server refuses when either has moved on.
    const { release_id, cadence, hour, minute, weekday, timezone } = schedule;
    try {
      await approve.mutateAsync({ workspace: ws, id: projectId, env: env.id, data: { release_id, cadence, hour, minute, weekday, timezone } });
      setRefused(null);
      await refresh();
      toast.success("Schedule approved");
    } catch (err) {
      if (dbtErrorKind(err) === "schedule_changed") {
        setRefused(schedule);
        await Promise.all([refresh(), qc.invalidateQueries({ queryKey: getDbtListReleasesQueryKey(ws, projectId) })]);
        return;
      }
      setError(dbtErrorMessage(err, "Could not approve the schedule."));
    }
  }

  async function onTakeOver() {
    setError(null);
    try {
      await takeOver.mutateAsync({ workspace: ws, id: projectId, env: env.id });
      await refresh();
      toast.success("You now own this schedule");
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not take over the schedule."));
    }
  }

  const busy = save.isPending || approve.isPending || takeOver.isPending;
  const changes: string[] = [];
  if (refused && schedule) {
    if (refused.release_id !== schedule.release_id) {
      changes.push(`Release: ${releaseLabel(releases, refused.release_id)} → ${releaseLabel(releases, schedule.release_id)}`);
    }
    if (timingText(refused) !== timingText(schedule)) {
      changes.push(`Timing: ${timingText(refused)} → ${timingText(schedule)}`);
    }
  }
  const canTakeOver = !!schedule && (schedule.state === "paused" || schedule.take_over_open) && (canApprove || env.viewer_can?.request !== false);
  const takeOverButton = canTakeOver ? (
    <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => void onTakeOver()} data-testid="redeploy-takeover">
      Take over
    </Button>
  ) : null;

  const timeValue = `${pad(hour)}:${pad(minute)}`;
  const loadError = query.isError ? dbtErrorMessage(query.error, "Could not load the schedule.") : null;

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent
        className="w-[calc(100vw-1.5rem)] max-w-md max-h-[90dvh] overflow-y-auto"
        data-testid="redeploy-schedule-dialog"
      >
        <DialogHeader>
          <DialogTitle className="flex flex-wrap items-center gap-2 text-base">
            Scheduled rerun for {env.name}
            <Badge variant={schedule?.state === "failed" ? "destructive" : "secondary"} data-testid="redeploy-schedule-state">
              {schedule ? stateLabel(schedule) : "No schedule"}
            </Badge>
          </DialogTitle>
          <DialogDescription>
            Run the current release again on a timer, with the same phases and audit as Run again. Nothing else gets a schedule here.
          </DialogDescription>
        </DialogHeader>

        {loadError ? (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{loadError}</AlertDescription>
          </Alert>
        ) : null}

        {schedule?.state === "paused" ? (
          <Alert data-testid="redeploy-paused">
            <AlertTitle>Paused</AlertTitle>
            <AlertDescription className="space-y-2">
              <p data-testid="redeploy-paused-reason">{schedule.paused_reason ?? "The schedule is paused."}</p>
              {takeOverButton}
            </AlertDescription>
          </Alert>
        ) : null}

        {schedule && schedule.state !== "paused" && schedule.take_over_open ? (
          <Alert data-testid="redeploy-owner-lost">
            <AlertTitle>Its owner can no longer deploy here</AlertTitle>
            <AlertDescription className="space-y-2">
              <p>Somebody who may deploy to this environment can take it over. Their own approval of it stops counting.</p>
              {takeOverButton}
            </AlertDescription>
          </Alert>
        ) : null}

        {schedule?.state === "waiting_approval" ? (
          <Alert data-testid="redeploy-approval">
            <AlertTitle>{schedule.approval_lapsed ? "Needs approval again" : "Waiting for approval"}</AlertTitle>
            <AlertDescription className="space-y-2">
              <p>
                {schedule.approval_lapsed
                  ? "The schedule changed, the environment's release changed, or the approval policy got stricter. Runs wait until it is approved again."
                  : "Runs start by themselves once someone who may approve deployments in this environment approves the schedule."}
              </p>
              {changes.length > 0 ? (
                <div role="alert" className="text-destructive" data-testid="redeploy-changed">
                  <p>Not approved: this changed since you opened it. Check it and approve again.</p>
                  {changes.map((c) => (
                    <p key={c}>{c}</p>
                  ))}
                </div>
              ) : null}
              {schedule.release_id ? (
                <p className="text-foreground" data-testid="redeploy-approving">
                  Release {releaseLabel(releases, schedule.release_id)}, {timingText(schedule)}.
                </p>
              ) : null}
              <p className="text-xs">
                {schedule.approvals} of {schedule.required_approvals} approvals
              </p>
              {canApprove ? (
                <Button type="button" size="sm" disabled={busy} onClick={() => void onApprove()} data-testid="redeploy-approve">
                  Approve schedule
                </Button>
              ) : (
                <p className="text-xs">Someone who may approve a deployment to this environment has to approve it.</p>
              )}
            </AlertDescription>
          </Alert>
        ) : null}

        {schedule?.state === "running" ? (
          <div className="space-y-1 text-sm text-muted-foreground" data-testid="redeploy-running">
            <p>A run of this schedule is in progress. Readers keep the previous data until the audit passes.</p>
            {schedule.last_message ? <p data-testid="redeploy-running-note">{schedule.last_message}</p> : null}
          </div>
        ) : null}

        {schedule?.state === "failed" ? (
          <Alert variant={schedule.consecutive_failures >= 3 ? "destructive" : undefined} data-testid="redeploy-failed">
            <AlertTitle>Last run failed</AlertTitle>
            <AlertDescription className="space-y-1">
              <p data-testid="redeploy-last-result">{schedule.last_message ?? "The run failed."}</p>
              <p className="text-xs">The schedule stays on; the next run comes at its time.</p>
              {schedule.consecutive_failures >= 3 ? (
                <p className="text-xs font-medium" data-testid="redeploy-failures">
                  This schedule has failed {schedule.consecutive_failures} times in a row.
                </p>
              ) : null}
            </AlertDescription>
          </Alert>
        ) : null}

        {schedule && schedule.state !== "failed" && schedule.last_run_at ? (
          <p className="text-xs text-muted-foreground" data-testid="redeploy-last-result">
            Last run <RelativeTime iso={schedule.last_run_at} />: {schedule.last_status === "ok" ? "ok" : schedule.last_message ?? schedule.last_status}
          </p>
        ) : null}

        <div className="space-y-3 rounded-md border p-3" data-testid="redeploy-schedule-summary">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
            <span data-testid="redeploy-next-run">
              {schedule?.next_run_at ? (
                <>
                  Next run <RelativeTime iso={schedule.next_run_at} /> ({schedule.timezone})
                </>
              ) : schedule?.state === "waiting_approval" ? (
                "No next run until approved"
              ) : schedule?.state === "paused" ? (
                "Paused until someone takes it over"
              ) : schedule && !schedule.enabled ? (
                "Schedule is off"
              ) : (
                "No next run yet"
              )}
            </span>
            {schedule?.owner_name ? <span>Set by {schedule.owner_name}</span> : null}
          </div>
          <p className="text-sm" data-testid="redeploy-cost">
            {costSentence(view?.last_build_seconds)}
          </p>
        </div>

        <form onSubmit={(e) => void onSave(e)} className="space-y-3" data-testid="redeploy-schedule-form">
          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor="redeploy-cadence" className="text-xs text-muted-foreground">
                Repeat
              </Label>
              <Select value={cadence} onValueChange={(v) => setCadence(v as DbtRedeployCadence)}>
                <SelectTrigger id="redeploy-cadence" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {CADENCES.map((c) => (
                    <SelectItem key={c.value} value={c.value}>
                      {c.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            {cadence === "weekly" ? (
              <div className="space-y-1">
                <Label htmlFor="redeploy-weekday" className="text-xs text-muted-foreground">
                  Weekday
                </Label>
                <Select value={String(weekday)} onValueChange={(v) => setWeekday(Number(v))}>
                  <SelectTrigger id="redeploy-weekday" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {WEEKDAYS.map((name, i) => (
                      <SelectItem key={name} value={String(i)}>
                        {name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            ) : (
              <div className="space-y-1">
                <Label htmlFor="redeploy-time" className="text-xs text-muted-foreground">
                  {cadence === "hourly" ? "Minute of the hour" : "Time"}
                </Label>
                {cadence === "hourly" ? (
                  <Input
                    id="redeploy-time"
                    type="number"
                    min={0}
                    max={59}
                    value={minute}
                    onChange={(e) => setMinute(Math.min(59, Math.max(0, Number(e.target.value))))}
                  />
                ) : (
                  <Input
                    id="redeploy-time"
                    type="time"
                    value={timeValue}
                    onChange={(e) => {
                      const [h, m] = e.target.value.split(":");
                      if (h !== undefined && m !== undefined) {
                        setHour(Number(h));
                        setMinute(Number(m));
                      }
                    }}
                  />
                )}
              </div>
            )}
          </div>
          {cadence === "weekly" && (
            <div className="space-y-1">
              <Label htmlFor="redeploy-weekly-time" className="text-xs text-muted-foreground">
                Time
              </Label>
              <Input
                id="redeploy-weekly-time"
                type="time"
                value={timeValue}
                onChange={(e) => {
                  const [h, m] = e.target.value.split(":");
                  if (h !== undefined && m !== undefined) {
                    setHour(Number(h));
                    setMinute(Number(m));
                  }
                }}
              />
            </div>
          )}
          <div className="space-y-1">
            <Label htmlFor="redeploy-timezone" className="text-xs text-muted-foreground">
              Time zone
            </Label>
            <Input
              id="redeploy-timezone"
              value={timezone}
              onChange={(e) => setTimezone(e.target.value)}
              placeholder="UTC"
              autoComplete="off"
              spellCheck={false}
            />
          </div>
          <div className="flex items-center gap-2">
            <Switch id="redeploy-enabled" checked={enabled} onCheckedChange={setEnabled} />
            <Label htmlFor="redeploy-enabled" className="text-sm">
              On
            </Label>
          </div>
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              Close
            </Button>
            <Button type="submit" disabled={busy || query.isLoading} data-testid="redeploy-save">
              {save.isPending ? "Saving…" : schedule ? "Save schedule" : "Create schedule"}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}
