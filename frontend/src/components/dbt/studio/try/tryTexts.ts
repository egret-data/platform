import type { DbtDagCheckReason, DbtDagCheckTask, DbtGitStatusDto, DbtTry, DbtTryLine, DbtTryOutcome, DbtTryTaskState } from "@/api/generated/model";

/** `path` and `folder` both start at the project folder, as Studio's file list does. */
export function isDagFile(path: string | null, folder: string | undefined): boolean {
  const dir = folder?.replace(/\/+$/, "");
  return !!dir && !!path && path.startsWith(`${dir}/`) && path.endsWith(".py");
}

export const dagsOfFile = <D extends { file: string }>(dags: D[], path: string): D[] => dags.filter((d) => d.file === path);

/** Egret tries the pushed commit: anything only on this machine is not part of it. */
export function needsPush(status: Pick<DbtGitStatusDto, "ahead" | "upstream" | "changes">, unsaved: boolean): boolean {
  return unsaved || status.ahead > 0 || !status.upstream || status.changes.length > 0;
}

export const capitalize = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** The product writes its refusals without a capital and a full stop. */
export const sentence = (s: string) => capitalize(/[.!?]$/.test(s.trim()) ? s.trim() : `${s.trim()}.`);

export const shortCommit = (commit: string) => commit.slice(0, 7);

export function sharedText(env: string, release: string | null): string {
  return release
    ? `While you try, it runs your branch instead of ${release}, and its schedules are paused. Egret puts ${release} back when the run ends.`
    : `While you try, it runs your branch, and its schedules are paused. Egret clears ${env} when the run ends.`;
}

const NAMED_TASKS = 5;

/** The tasks with an effect outside the warehouse, mail first. */
export function realTasks(tasks: DbtDagCheckTask[]): string {
  const real = [...tasks.filter((t) => t.kind === "mail"), ...tasks.filter((t) => t.kind === "other")];
  if (real.length === 0) return "";
  const named = real.slice(0, NAMED_TASKS).map((t) => (t.kind === "mail" ? `${t.task_id} will send its email` : `${t.task_id} (${t.operator})`));
  const rest = real.length - named.length;
  return `${named.join(", ")}${rest > 0 ? `, and ${rest} more` : ""}.`;
}

export const CHECK_REASON: Record<DbtDagCheckReason, string> = {
  archive_failed: "The files of this commit could not be packed for Airflow.",
  archive_too_large: "The project is too large for Airflow.",
  check_timeout: "The check took too long and was stopped.",
  check_unavailable: "The check could not run. Try again in a moment.",
  result_too_large: "The check found more than Egret can keep.",
};

export const T = {
  notPushed: "Egret tries the pushed commit. Commit and sync your changes first.",
  notPushedOnly: "Egret tries the pushed commit. Push your commits first.",
  checking: "Checking your DAG files…",
  checkFailed: "The DAG files of this commit could not be checked.",
  noDag: "This file has no DAG.",
  newer: "Your branch has a newer commit.",
  keptTables: (env: string) => `${capitalize(env)} tables keep what this run writes.`,
  jobs: "Its scheduled dbt jobs keep running and may write the same tables.",
} as const;

/** The tab follows the branch, not the person: a colleague's try of it counts too. */
export function newestTry(items: DbtTry[], branch: string): DbtTry | null {
  return items.filter((t) => t.branch === branch).sort((a, b) => b.created_at.localeCompare(a.created_at))[0] ?? null;
}

export function lineTitle(line: Pick<DbtTryLine, "line" | "done" | "total">, release: string | null, env: string): string {
  switch (line.line) {
    case "checking":
      return "DAG files load";
    case "loading":
      return "Airflow loaded the branch";
    case "running":
      return line.total > 0 ? `Run the DAG once: ${line.done} of ${line.total} tasks done` : "Run the DAG once";
    default:
      return release ? `Put release ${release} back` : `Clear ${env}`;
  }
}

const OUTCOME: Record<DbtTryOutcome, (t: DbtTry) => string> = {
  passed: () => "The run passed.",
  run_failed: (t) => {
    const task = t.tasks.find((x) => x.state === "failed");
    return task ? `The run failed in ${task.task_id}.` : "The run failed.";
  },
  not_loaded: () => "Airflow did not load your branch.",
  stopped: (t) => `Stopped by ${t.stopped_by?.display_name ?? "someone"}.`,
  time_limit: () => "The run took longer than 2 hours and was stopped.",
  error: () => "The try could not be finished.",
};

/** How it ended, and where the environment is now; "is back" only once the server says `done`. */
export function endText(t: DbtTry): string | null {
  if (!t.outcome && !t.waiting_for_instance) return null;
  const env = capitalize(t.environment_name);
  const release = t.release_before?.label ?? null;
  const now = t.waiting_for_instance
    ? `${env} is not ${release ? "back" : "cleared"} yet: its Airflow is stopped.`
    : t.state === "done"
      ? `${env} is ${release ? `back on ${release}` : "cleared"}.`
      : release
        ? `Putting ${release} back…`
        : `Clearing ${t.environment_name}…`;
  return t.outcome ? `${OUTCOME[t.outcome](t)} ${now}` : now;
}

export const TASK_WORD: Record<DbtTryTaskState, string> = {
  not_started: "Not started",
  queued: "Queued",
  running: "Running",
  success: "Done",
  failed: "Failed",
  skipped: "Skipped",
  retrying: "Retrying",
  upstream_failed: "Not run: a task before it failed",
};
