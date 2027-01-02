/**
 * The pure part of the form of a scheduled dbt job: what it holds, what may be sent, which issue belongs to which
 * field, and the sentences built from numbers and dates. The server decides what is valid.
 */
import { DEFAULT_SCHEDULE, toCron, type StructuredSchedule } from "@/lib/cronSchedule";
import type { DbtJobIssue, DbtJobTell, DbtJobTellOptions, DbtJobValues } from "./jobTypes";

export type TellChoice =
  | { kind: "me" }
  | { kind: "person"; userId: string; name: string }
  | { kind: "slack"; channel: string }
  | { kind: "nobody" };

export interface JobFormState {
  name: string;
  select: string;
  exclude: string;
  allModels: boolean;
  sched: StructuredSchedule;
  rawCron: boolean;
  crontab: string;
  timezone: string;
  retries: number;
  tests: boolean;
  tell: TellChoice;
}

const START_SCHEDULE: StructuredSchedule = { ...DEFAULT_SCHEDULE, period: "daily", hour: 6 };

export function startState(timezone: string): JobFormState {
  return {
    name: "",
    select: "",
    exclude: "",
    allModels: false,
    sched: START_SCHEDULE,
    rawCron: false,
    crontab: toCron(START_SCHEDULE),
    timezone,
    retries: 2,
    tests: true,
    tell: { kind: "me" },
  };
}

const oneLine = (s: string) => s.trim().replace(/\s+/g, " ");

export function jobValues(s: JobFormState): DbtJobValues {
  return {
    name: s.name.trim(),
    all_models: s.allModels,
    select: s.allModels ? "" : oneLine(s.select),
    exclude: oneLine(s.exclude),
    cron: s.rawCron ? s.crontab.trim() : toCron(s.sched),
    timezone: s.timezone,
    retries: s.retries,
    tests: s.tests,
  };
}

export const isTouched = (s: JobFormState, start: JobFormState) => JSON.stringify(s) !== JSON.stringify(start);

/** What `tell` to send; `undefined` (left out: nobody) when it is nobody, or not allowed. */
export function tellToSend(choice: TellChoice, options: DbtJobTellOptions): DbtJobTell | undefined {
  if (!options.allowed) return undefined;
  switch (choice.kind) {
    case "me":
      return options.people[0] ? { kind: "person", user_id: options.people[0].id } : undefined;
    case "person":
      return { kind: "person", user_id: choice.userId };
    case "slack":
      return options.slack ? { kind: "slack", channel: choice.channel.trim() } : undefined;
    default:
      return undefined;
  }
}

const FIELDS = ["name", "select", "exclude", "cron", "timezone", "retries"] as const;
export type JobField = (typeof FIELDS)[number];
export type FieldIssues = Partial<Record<JobField, DbtJobIssue>> & { other: DbtJobIssue[] };

export function fieldIssues(issues: readonly DbtJobIssue[]): FieldIssues {
  const by: FieldIssues = { other: [] };
  for (const issue of issues) {
    const field = FIELDS.find((f) => f === issue.field);
    if (!field) by.other.push(issue);
    else by[field] ??= issue;
  }
  return by;
}

export const firstField = (by: FieldIssues): JobField | undefined => FIELDS.find((f) => by[f]);

/** The server's messages come without a capital and without a full stop. */
export function sentence(message: string): string {
  const s = message.trim();
  const capital = s.charAt(0).toUpperCase() + s.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

const SHOWN_MODELS = 3;

export function countText(preview: { count: number; models: readonly { name: string }[] }): string {
  if (preview.count === 0) return "No model matches.";
  const names = preview.models.slice(0, SHOWN_MODELS).map((m) => m.name);
  const more = preview.count - names.length;
  return `${preview.count} ${preview.count === 1 ? "model" : "models"}: ${names.join(", ")}${more > 0 ? ` and ${more} more` : ""}`;
}

/** "Next: Monday, Jan 4, 07:00, …" in the job's zone; null when the browser does not know the zone or the date. */
export function nextStartText(iso: string, timeZone: string): string | null {
  try {
    const at = new Date(iso);
    const day = new Intl.DateTimeFormat("en-US", { timeZone, weekday: "long", month: "short", day: "numeric" }).format(at);
    const time = new Intl.DateTimeFormat("en-US", { timeZone, hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).format(at);
    return `Next: ${day}, ${time}, if it is deployed by then`;
  } catch {
    return null;
  }
}

export const zoneTime = (zone: string) => `${zone.split("/").pop()!.replace(/_/g, " ")} time`;
