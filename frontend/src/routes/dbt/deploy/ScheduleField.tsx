import { useEffect, useState } from "react";
import { Label } from "@/components/ui/label";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { DEFAULT_SCHEDULE, fromCron, toCron, type StructuredSchedule } from "@/lib/cronSchedule";
import { SchedulePicker, SchedulePreview, TimezoneSelect, scheduleRowProps } from "@/components/schedule/SchedulePicker";
import { useDbtValidateSchedule } from "@/api/generated/dbt/dbt";
import type { DbtValidateScheduleResponse } from "@/api/generated/model";

export interface ScheduleValue {
  cron: string;
  timezone: string;
}

/**
 * The cron + timezone of a job: the shared picker, a one-line description, and
 * the server's verdict with the next five start times (`validate-schedule`).
 * `onValid` reports the current schedule, or null while the server refuses it.
 */
export function ScheduleField({
  ws,
  projectId,
  initial,
  onValid,
}: {
  ws: string;
  projectId: string;
  initial: ScheduleValue;
  onValid: (v: ScheduleValue | null) => void;
}) {
  const parsed = fromCron(initial.cron);
  const [sched, setSched] = useState<StructuredSchedule>(parsed ?? DEFAULT_SCHEDULE);
  const [rawCron, setRawCron] = useState(parsed === null);
  const [crontab, setCrontab] = useState(initial.cron);
  const [timezone, setTimezone] = useState(initial.timezone);
  /** The server's answer for one `cron|timezone`; an answer for an older edit is ignored. */
  const [result, setResult] = useState<{ key: string; answer: DbtValidateScheduleResponse | "failed" } | null>(null);
  const validate = useDbtValidateSchedule();
  const cron = (rawCron ? crontab : toCron(sched)).trim();
  const { mutateAsync } = validate;
  const key = `${cron}|${timezone}`;
  const answer = result?.key === key ? result.answer : null;
  const failed = answer === "failed";
  const verdict = answer === "failed" ? null : answer;

  useEffect(() => {
    onValid(null);
    const t = setTimeout(() => {
      mutateAsync({ workspace: ws, id: projectId, data: { cron, timezone } })
        .then((r) => {
          if (r.status !== 200) return;
          setResult({ key, answer: r.data });
          onValid(r.data.valid ? { cron, timezone } : null);
        })
        .catch(() => setResult({ key, answer: "failed" }));
    }, 400);
    return () => clearTimeout(t);
    // onValid is a setter owned by the form; a new identity must not restart the check.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cron, timezone, key, ws, projectId, mutateAsync]);

  const row = scheduleRowProps(rawCron, "job-sched");
  return (
    <div className="space-y-3">
      <div className="space-y-1.5">
        <Label htmlFor={row.htmlFor}>{row.label}</Label>
        <SchedulePicker
          sched={sched}
          onSched={setSched}
          crontab={crontab}
          onCrontab={setCrontab}
          rawCron={rawCron}
          onRawCron={setRawCron}
          timezone={timezone}
          idPrefix="job-sched"
        />
        <p className="text-xs text-muted-foreground">{row.details}</p>
      </div>
      {!rawCron ? (
        <div className="space-y-1.5">
          <Label htmlFor="job-sched-tz">Timezone</Label>
          <TimezoneSelect id="job-sched-tz" value={timezone} onChange={setTimezone} />
        </div>
      ) : (
        <div className="space-y-1.5">
          <Label htmlFor="job-sched-tz-raw">Timezone</Label>
          <Input id="job-sched-tz-raw" value={timezone} onChange={(e) => setTimezone(e.target.value)} />
        </div>
      )}
      <div aria-live="polite" className="text-sm">
        {failed ? (
          <p className="text-destructive">Could not check the schedule. Check your connection and edit it again.</p>
        ) : verdict === null ? (
          <p className="text-muted-foreground">Checking the schedule…</p>
        ) : verdict.valid ? (
          <>
            <p className="text-muted-foreground">
              <SchedulePreview crontab={cron} timezone={timezone} />
            </p>
            <p className="mt-1 text-xs text-muted-foreground">Next runs:</p>
            <ul className="text-xs">
              {verdict.next_fire_times.map((t) => (
                <li key={t}>{formatFire(t, timezone)}</li>
              ))}
            </ul>
          </>
        ) : (
          <p className="text-destructive">{verdict.error || "This schedule is not valid."}</p>
        )}
      </div>
      {!rawCron ? (
        <Button
          type="button"
          variant="link"
          size="sm"
          className="h-auto p-0"
          onClick={() => {
            setCrontab(toCron(sched));
            setRawCron(true);
          }}
        >
          Write the cron expression instead
        </Button>
      ) : null}
      {rawCron && fromCron(crontab) !== null ? (
        <Button type="button" variant="link" size="sm" className="h-auto p-0" onClick={() => setRawCron(false)}>
          Use the picker
        </Button>
      ) : null}
    </div>
  );
}

function formatFire(iso: string, timezone: string): string {
  try {
    return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short", timeZone: timezone }).format(new Date(iso));
  } catch {
    return iso;
  }
}
