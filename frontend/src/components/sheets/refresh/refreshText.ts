import { ApiError } from "@/api/client";
import type { RefreshMode, RefreshPolicy, RefreshState, RefreshTabStatus } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { scheduleText } from "@/routes/admin/SheetsSettingsText";

export const MODES: { mode: RefreshMode; label: string; hint: string }[] = [
  { mode: "on_open", label: "Every time a tab opens", hint: "Each tab reads the latest data when it opens." },
  { mode: "manual", label: "Manually", hint: "Everyone sees the same data until an editor refreshes it." },
  { mode: "scheduled", label: "On a schedule", hint: "Everyone sees the same data, refreshed as the owner at the times you set." },
];
export const STATE_TEXT: Record<RefreshState, string> = { ok: "Succeeded", failed: "Failed", running: "Running", skipped: "Skipped" };

export const REFRESH_RUNNING_TEXT = "A refresh is already running. Try again when it has finished.";
export const OWNER_ONLY_TEXT = "Only the owner of this workbook can change its schedule.";
export const WHOLE_WORKBOOK_TEXT = "Applies to every table in this workbook.";

/** A time on the clock of `zone`, with the zone named; as it came when either is not known here. */
export function inZone(iso: string, zone: string): string {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return iso;
  try {
    const parts = new Intl.DateTimeFormat("en-CA", { timeZone: zone, year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).formatToParts(at);
    const of = (type: string) => parts.find(p => p.type === type)?.value ?? "";
    return `${of("year")}-${of("month")}-${of("day")} ${of("hour")}:${of("minute")} (${zone})`;
  } catch {
    return iso;
  }
}

/** When the workbook's tables get new data, as one phrase: "Daily at 08:00 (Asia/Bangkok)", with "paused" when it is. */
export function whenText(policy: Pick<RefreshPolicy, "mode" | "schedule" | "enabled">): string {
  if (policy.mode !== "scheduled" || policy.schedule === null) return MODES.find(m => m.mode === policy.mode)?.label ?? policy.mode;
  return `${scheduleText(policy.schedule)} (${policy.schedule.timezone})${policy.enabled ? "" : ", paused"}`;
}

/** One table a run could not refresh. The server leaves the reason out for a viewer. */
export function failedText(failed: RefreshTabStatus, tabs: readonly { key: string; name: string }[]): string {
  const name = tabs.find(tab => tab.key === failed.key)?.name ?? failed.key;
  return failed.message === "" ? `${name} could not be refreshed` : `${name}: ${failed.message}`;
}

/** Why Refresh now was refused; a run that failed answers 200 and is not one of these. */
export function runRefusedText(error: unknown): string {
  return error instanceof ApiError && error.status === 409 ? REFRESH_RUNNING_TEXT : errorText(error, "The data was not refreshed. Try again.");
}

/** What a run that did not succeed says; null for one that did. */
export function runResultText(state: RefreshState): string | null {
  if (state === "ok") return null;
  return state === "failed" ? "The refresh failed. The workbook keeps the data it had." : "Nothing was refreshed: this workbook now reads the latest data each time a tab opens.";
}
