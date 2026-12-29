import type {
  DbtPlanningCloseReason,
  DbtPlanningIssueType,
  DbtPlanningStatus,
} from "@/api/generated/model";
import { pipelinesPath } from "@/lib/pipelinesRoutes";

export const STATUS_LABEL: Record<DbtPlanningStatus, string> = {
  todo: "Todo",
  in_progress: "In progress",
  in_review: "In review",
  done: "Done",
};

export const TYPE_LABEL: Record<DbtPlanningIssueType, string> = {
  bug: "Bug",
  feature: "Feature",
  task: "Task",
};

export const REASON_LABEL: Record<DbtPlanningCloseReason, string> = {
  completed: "completed",
  not_planned: "not planned",
  duplicate: "duplicate",
};

/** `EG-9` and `eg-9` are issue keys; `9`, `#9`, `EG-09` and an out-of-range number are words. */
export function parseIssueKey(key: string): number | null {
  const match = /^eg-([1-9]\d*)$/i.exec(key);
  if (!match) return null;
  const number = Number(match[1]);
  if (!Number.isSafeInteger(number) || number > 2_147_483_647) return null;
  return number;
}

export const issuesPath = (ws: string): string => pipelinesPath(ws, "issues");

export const issuePath = (ws: string, ref: number | string): string =>
  `${issuesPath(ws)}/${typeof ref === "number" ? `EG-${ref}` : ref}`;

export const boardPath = (ws: string): string => pipelinesPath(ws, "board");

export const milestonesPath = (ws: string): string => pipelinesPath(ws, "milestones");

/** The refusal sentence naming the permission a reader lacks (spec 8, FE-STATE-5). */
export const PLAN_READ_REASON = "You need the dbt:plan:read permission to read issues in this workspace.";
