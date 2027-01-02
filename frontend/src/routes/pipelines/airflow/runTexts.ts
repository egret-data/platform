import dayjs from "dayjs";
import type { ApiError } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { timeAgo } from "@/lib/relativeTime";
import type { AirflowFailure, AirflowSourceState } from "./airflowRunTypes";

export const clock = (iso: string) => dayjs(iso).format("HH:mm");
export const dayTime = (iso: string) => dayjs(iso).format("MMM D, HH:mm");

/** An age. The browser's clock may be behind the server's: nothing that happened is "in 5 minutes". */
export const ago = (iso: string) => (dayjs(iso).isAfter(dayjs()) ? "a few seconds ago" : timeAgo(iso));

/** What is to come; a time that has passed is due. */
export const until = (iso: string) => (dayjs(iso).isAfter(dayjs()) ? dayjs(iso).fromNow() : "due now");

/** Whether this Airflow can start anything on its own: a planned time is a promise only then. */
export const runsSchedules = (s: AirflowSourceState) => !["stopped", "blocked", "deleted", "unmapped"].includes(s);

export function duration(s: number | null | undefined): string {
  if (s === null || s === undefined) return "—";
  const total = Math.round(s);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  if (h > 0) return `${h}h ${m}m`;
  return m > 0 ? `${m}m ${total % 60}s` : `${total}s`;
}

const REASONS = new Map<string, string>([
  ["query_time_limit", "The query ran longer than its time limit."],
  ["out_of_memory", "The task used more memory than it may."],
  ["evicted", "The cluster removed the task's pod."],
  ["pod_lost", "The task's pod was lost."],
  ["execution_timeout", "The task ran longer than its own time limit."],
  ["table_not_found", "A table or column was not found."],
  ["permission_denied", "The environment's account may not do this."],
  ["release_unavailable", "The files of the release were not available."],
]);

export const NO_MESSAGE = "The task failed without a message. Open the log.";

export function failureTitle(f: AirflowFailure): string {
  if (f.reason === "stopped") return f.stopped_by ? `Stopped by ${f.stopped_by.display_name}` : "Stopped";
  const name = f.display_name ?? f.task?.task_id;
  if (!name) return "The run failed";
  return f.tries !== null && f.tries > 1 ? `${name} failed after ${f.tries} tries` : `${name} failed`;
}

/** The sentence under the title; `null` when the title or the message says it all. */
export function reasonSentence(f: AirflowFailure): string | null {
  if (f.reason === "stopped") return null;
  const known = f.reason ? REASONS.get(f.reason) : undefined;
  return known ?? (f.message ? null : NO_MESSAGE);
}

export function blockedSentence({ count, names }: AirflowFailure["did_not_run"]): string | null {
  if (count <= 0) return null;
  const shownNames = names.slice(0, 5);
  const more = count - shownNames.length;
  const list =
    more > 0
      ? `${shownNames.join(", ")} and ${more} more`
      : shownNames.length > 1
        ? `${shownNames.slice(0, -1).join(", ")} and ${shownNames[shownNames.length - 1]}`
        : shownNames.join("");
  return `It blocks ${count} ${count === 1 ? "task" : "tasks"}: ${list} did not run.`;
}

export const NOT_DONE = "Airflow did not do it. Try again.";

/** What a refused request carries beside its sentence: every field optional, all of it a server's word. */
export function detailsOf(e: ApiError): {
  run?: string | null; since?: string | null; by?: string | null; started_by?: string | null;
  release?: { id: string; label: string } | null;
} {
  const body = e.body as { details?: unknown } | null | undefined;
  return body?.details && typeof body.details === "object" ? (body.details as ReturnType<typeof detailsOf>) : {};
}

/** The server's sentence, and who holds the instance since when, so a second person sees the first. */
export function refusalSentence(e: ApiError): string {
  const { by, since } = detailsOf(e);
  const sentence = errorText(e);
  return by && since ? `${sentence} By ${by} since ${clock(since)}.` : sentence;
}
