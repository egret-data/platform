import type { DbtDagCheckReason, DbtDagCheckTask, DbtGitStatusDto } from "@/api/generated/model";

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
