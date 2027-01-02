import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { SchedulePicker, TimezoneSelect } from "@/components/schedule/SchedulePicker";
import { toCron, type StructuredSchedule } from "@/lib/cronSchedule";
import { FieldIssue } from "./FieldIssue";
import { invalidProps } from "./fieldProps";
import { nextStartText, zoneTime } from "./jobForm";
import { TEXTS } from "./jobTexts";

/** "When": the shared picker or a cron expression, the zone on one line, and the next start the server computed. */
export function WhenField({ sched, rawCron, crontab, timezone, zoneOpen, cronIssue, zoneIssue, nextStart, clockChanges, onSched, onRawCron, onCrontab, onTimezone, onZoneOpen, onLeave }: {
  sched: StructuredSchedule;
  rawCron: boolean;
  crontab: string;
  timezone: string;
  zoneOpen: boolean;
  cronIssue: string | undefined;
  zoneIssue: string | undefined;
  nextStart: string | undefined;
  clockChanges: boolean;
  onSched: (s: StructuredSchedule) => void;
  onRawCron: (raw: boolean) => void;
  onCrontab: (c: string) => void;
  onTimezone: (zone: string) => void;
  onZoneOpen: () => void;
  onLeave: () => void;
}) {
  const next = nextStart ? nextStartText(nextStart, timezone) : null;
  return (
    <div
      className="space-y-1.5"
      onBlur={(e) => { if (e.target.id === "job-sched-cron" || !e.currentTarget.contains(e.relatedTarget)) onLeave(); }}
    >
      <Label htmlFor={rawCron ? "job-sched-cron" : "job-sched-period"}>When</Label>
      <SchedulePicker
        sched={sched}
        onSched={onSched}
        crontab={crontab}
        onCrontab={onCrontab}
        rawCron={rawCron}
        onRawCron={onRawCron}
        timezone={timezone}
        idPrefix="job-sched"
      />
      {!rawCron && (
        <Button
          type="button"
          variant="link"
          size="sm"
          className="h-auto p-0"
          onClick={() => { onCrontab(toCron(sched)); onRawCron(true); }}
        >
          Write a cron expression
        </Button>
      )}
      <FieldIssue id="job-cron-issue" message={cronIssue} />
      {zoneOpen ? (
        <div className="space-y-1.5">
          <Label htmlFor="job-timezone">Time zone</Label>
          <TimezoneSelect id="job-timezone" value={timezone} onChange={onTimezone} {...invalidProps("job-timezone", zoneIssue)} />
        </div>
      ) : (
        <p className="text-sm text-muted-foreground">
          {zoneTime(timezone)} ·{" "}
          <Button type="button" variant="link" size="sm" className="h-auto p-0" aria-label="Change time zone" onClick={onZoneOpen}>
            Change
          </Button>
        </p>
      )}
      <FieldIssue id="job-timezone-issue" message={zoneIssue} />
      <div className="space-y-1 text-sm text-muted-foreground">
        {next && <p>{next}</p>}
        {clockChanges && <p>{TEXTS.clockChanges}</p>}
        <p>{TEXTS.environments}</p>
      </div>
    </div>
  );
}
