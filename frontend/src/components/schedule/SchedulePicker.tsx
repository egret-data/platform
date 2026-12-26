import { memo } from "react";
import { WEEKDAYS, fromCron, timezones, type StructuredSchedule } from "@/lib/cronSchedule";
import { humanizeCrontab } from "@/lib/humanizeCron";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

/**
 * The shared schedule controls: the structured picker (`Repeat`/`Every`/`On`/
 * `On day`/`At`) or, once `rawCron` is on, a plain cron-expression field, plus
 * the Timezone picker and the one-line preview. Alerts and dbt jobs both use
 * them; the caller owns the state and the surrounding layout.
 */

/**
 * The Timezone picker, memoised: it lists every IANA zone (about 400 items),
 * and a `ui/select` renders its items on every render even while closed, so
 * without `memo` each keystroke anywhere in the editor re-rendered all of them.
 */
export const TimezoneSelect = memo(function TimezoneSelect({
  id,
  value,
  onChange,
  disabled,
  ...aria
}: {
  id: string;
  value: string;
  onChange: (zone: string) => void;
  disabled?: boolean;
  "aria-invalid"?: boolean;
  "aria-describedby"?: string;
}) {
  const zones = timezones();
  return (
    <Select value={value} disabled={disabled} onValueChange={onChange}>
      <SelectTrigger id={id} className="w-full" {...aria}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {/* A stored zone the browser does not list (an older egret, or a
            newer IANA name) must stay selectable, or opening the editor
            would silently move the schedule to another timezone. */}
        {!zones.includes(value) && <SelectItem value={value}>{value}</SelectItem>}
        {zones.map((z) => (
          <SelectItem key={z} value={z}>{z}</SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
});

/**
 * "Runs every day at 09:00 (`0 9 * * *`) in UTC." — the editor's preview of a
 * schedule, through the same formatter as the list and the page header
 * (KI-038), with the expression beside the words so the two can be compared.
 * An expression the formatter does not describe is shown once, as itself.
 */
export function SchedulePreview({ crontab, timezone }: { crontab: string; timezone: string }) {
  const words = humanizeCrontab(crontab);
  const described = words !== crontab.trim();
  return (
    <>
      Runs{" "}
      {described ? (
        <>
          {words.charAt(0).toLowerCase() + words.slice(1)} (<code>{crontab}</code>)
        </>
      ) : (
        <code>{crontab}</code>
      )}{" "}
      in {timezone}.
    </>
  );
}

/**
 * The fixed item lists of the schedule picker, built once. A `ui/select`
 * renders its items on every render even while closed; elements that are the
 * same object from one render to the next are skipped, so a keystroke in a
 * text field does not re-render every hour and minute.
 */
const EVERY_MINUTES_ITEMS = [1, 2, 5, 10, 15, 20, 30].map((n) => (
  <SelectItem key={n} value={String(n)}>{n} minutes</SelectItem>
));
const EVERY_HOURS_ITEMS = [1, 2, 3, 4, 6, 8, 12].map((n) => (
  <SelectItem key={n} value={String(n)}>{n === 1 ? "hour" : `${n} hours`}</SelectItem>
));
const WEEKDAY_ITEMS = WEEKDAYS.map((d, i) => <SelectItem key={d} value={String(i)}>{d}</SelectItem>);
const DAY_ITEMS = Array.from({ length: 28 }, (_, i) => i + 1).map((d) => (
  <SelectItem key={d} value={String(d)}>{d}</SelectItem>
));
const HOUR_ITEMS = Array.from({ length: 24 }, (_, h) => h).map((h) => (
  <SelectItem key={h} value={String(h)}>{String(h).padStart(2, "0")}</SelectItem>
));
const MINUTE_ITEMS = [0, 5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55].map((m) => (
  <SelectItem key={m} value={String(m)}>{String(m).padStart(2, "0")}</SelectItem>
));

/** What a form row around {@link SchedulePicker} should be called, by mode. */
export function scheduleRowProps(rawCron: boolean, idPrefix = "sched") {
  return rawCron
    ? {
        label: "Cron expression",
        htmlFor: `${idPrefix}-cron`,
        details: "Five fields, as in crontab: minute hour day-of-month month day-of-week.",
      }
    : {
        label: "Repeat",
        htmlFor: `${idPrefix}-period`,
        details: "How often this runs, and the day or time of day it runs on.",
      };
}

export interface SchedulePickerProps {
  sched: StructuredSchedule;
  onSched: (s: StructuredSchedule) => void;
  crontab: string;
  onCrontab: (c: string) => void;
  /** An expression outside the picker's vocabulary forces this on; it is not a preference. */
  rawCron: boolean;
  onRawCron: (raw: boolean) => void;
  timezone: string;
  /** Prefix of the control ids, so two pickers on one page do not clash. */
  idPrefix?: string;
}

/**
 * The control itself, without a label or row: render it inside whatever row
 * the page uses (see {@link scheduleRowProps}). Memoised: pass stable setters.
 */
export const SchedulePicker = memo(function SchedulePicker({
  sched,
  onSched,
  crontab,
  onCrontab,
  rawCron,
  onRawCron,
  timezone,
  idPrefix = "sched",
}: SchedulePickerProps) {
  return rawCron ? (
        <div className="space-y-1.5">
          <Input
            id={`${idPrefix}-cron`}
            value={crontab}
            onChange={(e) => onCrontab(e.target.value)}
            placeholder="0 9 * * *"
          />
          {humanizeCrontab(crontab) !== crontab.trim() && (
            <p className="text-xs text-muted-foreground">
              <SchedulePreview crontab={crontab} timezone={timezone} />
            </p>
          )}
          <div>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-7 px-2 text-xs"
              onClick={() => {
                const parsed = fromCron(crontab);
                if (parsed) onSched(parsed);
                onRawCron(false);
              }}
            >
              Use the simple picker
            </Button>
            {fromCron(crontab) === null && (
              <span className="ml-1 text-xs text-muted-foreground">
                (this expression can&apos;t be shown in the picker — switching will
                change it)
              </span>
            )}
          </div>
        </div>
  ) : (
        <div className="flex flex-wrap items-end gap-2">
          <div className="flex flex-col gap-1.5">
            <Select
              value={sched.period}
              onValueChange={(v) =>
                onSched({
                  ...sched,
                  period: v as StructuredSchedule["period"],
                })
              }
            >
              <SelectTrigger id={`${idPrefix}-period`}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="minutes">Every N minutes</SelectItem>
                <SelectItem value="hourly">Hourly</SelectItem>
                <SelectItem value="daily">Daily</SelectItem>
                <SelectItem value="weekly">Weekly</SelectItem>
                <SelectItem value="monthly">Monthly</SelectItem>
              </SelectContent>
            </Select>
          </div>

          {/* Two mutually exclusive fields share htmlFor={`${idPrefix}-every`} —
              `period` can never be both "minutes" and "hourly" at once,
              so only one of these two ever mounts. Both keep the id and
              both keep their own branch unchanged from the file. */}
          {sched.period === "minutes" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${idPrefix}-every`}>Every</Label>
              <Select
                value={String(sched.every)}
                onValueChange={(v) => onSched({ ...sched, every: Number(v) })}
              >
                <SelectTrigger id={`${idPrefix}-every`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {EVERY_MINUTES_ITEMS}
                </SelectContent>
              </Select>
            </div>
          )}

          {sched.period === "hourly" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${idPrefix}-every`}>Every</Label>
              <Select
                value={String(sched.every)}
                onValueChange={(v) => onSched({ ...sched, every: Number(v) })}
              >
                <SelectTrigger id={`${idPrefix}-every`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {EVERY_HOURS_ITEMS}
                </SelectContent>
              </Select>
            </div>
          )}

          {sched.period === "weekly" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${idPrefix}-weekday`}>On</Label>
              <Select
                value={String(sched.weekday)}
                onValueChange={(v) => onSched({ ...sched, weekday: Number(v) })}
              >
                <SelectTrigger id={`${idPrefix}-weekday`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {WEEKDAY_ITEMS}
                </SelectContent>
              </Select>
            </div>
          )}

          {sched.period === "monthly" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${idPrefix}-day`}>On day</Label>
              <Select
                value={String(sched.day)}
                onValueChange={(v) => onSched({ ...sched, day: Number(v) })}
              >
                <SelectTrigger id={`${idPrefix}-day`}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {DAY_ITEMS}
                </SelectContent>
              </Select>
            </div>
          )}

          {sched.period !== "minutes" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${idPrefix}-time`}>At</Label>
              <div className="flex items-center gap-1">
                {sched.period !== "hourly" && (
                  <>
                    <Select
                      value={String(sched.hour)}
                      onValueChange={(v) => onSched({ ...sched, hour: Number(v) })}
                    >
                      <SelectTrigger id={`${idPrefix}-time`} aria-label="Hour">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {HOUR_ITEMS}
                      </SelectContent>
                    </Select>
                    <span className="text-sm text-muted-foreground">:</span>
                  </>
                )}
                <Select
                  value={String(sched.minute)}
                  onValueChange={(v) => onSched({ ...sched, minute: Number(v) })}
                >
                  <SelectTrigger aria-label="Minute">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {MINUTE_ITEMS}
                  </SelectContent>
                </Select>
              </div>
            </div>
          )}
        </div>
  );
});

