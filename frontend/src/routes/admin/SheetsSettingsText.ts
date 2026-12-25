import type { RefreshSchedule, Weekday } from "@/api/generated/model";

/** The defaults, and the ceilings: S4 settings can only tighten (spec §7.5). */
export const IMPORT_MAX_MB = { min: 1, max: 100 } as const;
export const EXPORT_MAX_ROWS = { min: 1, max: 1_000_000 } as const;

const WEEKDAY_NAME: Record<Weekday, string> = {
  mon: "Monday", tue: "Tuesday", wed: "Wednesday", thu: "Thursday", fri: "Friday", sat: "Saturday", sun: "Sunday",
};

const two = (n: number) => String(n).padStart(2, "0");

/**
 * A schedule as one phrase: "Hourly at :15", "Daily at 08:00", "Weekly on Monday at 18:30".
 *
 * The zone is left out on purpose: each caller shows it beside the phrase in its own way. Pure, so the
 * refresh settings dialog and the status bar (F1) can reuse it instead of writing a second wording.
 */
export function scheduleText(schedule: RefreshSchedule): string {
  const clock = `${two(schedule.hour ?? 0)}:${two(schedule.minute)}`;
  switch (schedule.cadence) {
    case "hourly":
      return `Hourly at :${two(schedule.minute)}`;
    case "daily":
      return `Daily at ${clock}`;
    case "weekly":
      return `Weekly on ${schedule.weekday ? WEEKDAY_NAME[schedule.weekday] : "Monday"} at ${clock}`;
  }
}

/** `null` when `raw` is a whole number inside `range`, otherwise the sentence that says what is allowed. */
export function boundError(raw: string, range: { min: number; max: number }): string | null {
  const n = Number(raw);
  if (raw.trim() !== "" && Number.isInteger(n) && n >= range.min && n <= range.max) return null;
  return `Enter a whole number from ${range.min.toLocaleString("en-US")} to ${range.max.toLocaleString("en-US")}.`;
}
