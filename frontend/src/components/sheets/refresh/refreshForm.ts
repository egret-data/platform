import { ApiError } from "@/api/client";
import type { RefreshMode, RefreshPolicy, RefreshPolicyUpdate, RefreshSchedule, Weekday } from "@/api/generated/model";
import { localTimezone } from "@/lib/cronSchedule";

/** What the dialog edits. The hour and weekday keep a value while the cadence does not use them, so switching back finds them. */
export interface RefreshForm {
  mode: RefreshMode;
  /** `false` pauses the schedule. */
  enabled: boolean;
  schedule: RefreshSchedule & { hour: number; weekday: Weekday };
}

export function formFromPolicy(policy: RefreshPolicy): RefreshForm {
  const s = policy.schedule;
  return {
    mode: policy.mode,
    enabled: policy.enabled,
    schedule: {
      cadence: s?.cadence ?? "daily",
      minute: s?.minute ?? 0,
      hour: s?.hour ?? 8,
      weekday: s?.weekday ?? "mon",
      timezone: s?.timezone ?? localTimezone(),
    },
  };
}

/** The PUT body: a schedule only in `scheduled` mode, holding only the fields its cadence reads. */
export function updateFromForm({ mode, enabled, schedule }: RefreshForm): RefreshPolicyUpdate {
  if (mode !== "scheduled") return { mode, schedule: null, enabled: true };
  const { cadence, minute, hour, weekday, timezone } = schedule;
  return {
    mode,
    schedule: { cadence, minute, hour: cadence === "hourly" ? null : hour, weekday: cadence === "weekly" ? weekday : null, timezone },
    enabled,
  };
}

export function isDirty(form: RefreshForm, policy: RefreshPolicy): boolean {
  return JSON.stringify(updateFromForm(form)) !== JSON.stringify(updateFromForm(formFromPolicy(policy)));
}

export type RefreshField = "cadence" | "weekday" | "hour" | "minute" | "timezone";

const FIELD_OF: Record<string, RefreshField> = {
  "schedule.cadence": "cadence",
  "schedule.weekday": "weekday",
  "schedule.hour": "hour",
  "schedule.minute": "minute",
  "schedule.timezone": "timezone",
};

/** The control a 400 `invalid_input` names, or null when it names none of them. */
export function refusedField(error: unknown): RefreshField | null {
  if (!(error instanceof ApiError) || error.status !== 400) return null;
  const field = (error.body as { details?: { field?: unknown } | null } | undefined)?.details?.field;
  return typeof field === "string" ? (FIELD_OF[field] ?? null) : null;
}

/** A 403 that takes away writing altogether, not one about the schedule alone (`not_owner`, `schedules_blocked`). */
export function losesWrite(error: unknown): boolean {
  return error instanceof ApiError && error.status === 403 && error.code !== "not_owner" && error.code !== "schedules_blocked";
}
