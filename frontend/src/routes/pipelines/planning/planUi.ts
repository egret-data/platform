import type {
  DbtPlanningCloseReason,
  DbtPlanningDelivery,
  DbtPlanningIssueType,
  DbtPlanningPullRef,
  DbtPlanningPullState,
  DbtPlanningStatus,
} from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { pipelinesPath } from "@/lib/pipelinesRoutes";

export const STATUS_LABEL: Record<DbtPlanningStatus, string> = {
  todo: "Todo",
  in_progress: "In progress",
  in_review: "In review",
  done: "Done",
};

/** The public status names of the search grammar (spec 9.3). */
export const STATUS_SEARCH: Record<DbtPlanningStatus, string> = {
  todo: "todo",
  in_progress: "in-progress",
  in_review: "in-review",
  done: "done",
};

const DELIVERY_TEXT: Record<DbtPlanningDelivery, (revertedBy: number | null) => string | null> = {
  production: () => "Live in production",
  staging: () => "In staging",
  reverted: (by) => (by === null ? "Reverted" : `Reverted by #${by}`),
  merged: () => null,
  pending: () => null,
};

/** Where a merged change is running, in words; null when there is nothing to say. */
export function deliveryText(pr: Pick<DbtPlanningPullRef, "delivery" | "reverted_by">): string | null {
  // A newer server may answer a value this build does not know.
  if (!pr.delivery || !Object.hasOwn(DELIVERY_TEXT, pr.delivery)) return null;
  return DELIVERY_TEXT[pr.delivery](pr.reverted_by);
}

/** The icon's name; `delivery` is the words of `deliveryText`, and only a merged one has any. */
export function pullRequestName(state: DbtPlanningPullState, delivery?: string | null): string {
  const name = state.charAt(0).toUpperCase() + state.slice(1);
  if (state !== "merged" || !delivery) return name;
  return `${name}, ${delivery.charAt(0).toLowerCase()}${delivery.slice(1)}`;
}

/** A label name or milestone title with a comma or a double quote breaks the search grammar. */
export function invalidNameReason(kind: "label" | "milestone", value: string): string | null {
  if (!/[,"]/.test(value)) return null;
  return kind === "label"
    ? "A label name cannot contain a comma or a double quote."
    : "A milestone title cannot contain a comma or a double quote.";
}

/** The sentence under a search box for a refused `q` (spec 9.3), or null for any other error. */
export function planSearchError(error: unknown): string | null {
  if (errorCodeOf(error) !== "plan_search_invalid") return null;
  const body = (error as { body?: unknown }).body;
  const details = body && typeof body === "object" ? (body as { details?: unknown }).details : undefined;
  const term = details && typeof details === "object" ? (details as { term?: unknown }).term : undefined;
  return typeof term === "string" && term
    ? `"${term}" is not a valid search filter. Pick a value from a filter menu.`
    : "That is not a valid search filter. Pick a value from a filter menu.";
}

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

export interface StaleCurrent {
  title: string;
  description: string;
  version: number;
}

function errorCodeOf(error: unknown): string | undefined {
  if (!error || typeof error !== "object") return undefined;
  const code = (error as { code?: unknown }).code;
  return typeof code === "string" ? code : undefined;
}

/** `details.current` of a 409 `plan_issue_stale`, when the server sent it. */
export function staleCurrent(error: unknown): StaleCurrent | null {
  if (errorCodeOf(error) !== "plan_issue_stale") return null;
  const body = (error as { body?: unknown }).body;
  if (!body || typeof body !== "object") return null;
  const details = (body as { details?: unknown }).details;
  if (!details || typeof details !== "object") return null;
  const current = (details as { current?: unknown }).current;
  if (!current || typeof current !== "object") return null;
  const c = current as Record<string, unknown>;
  const version = typeof c.version === "number" ? c.version : typeof c.text_version === "number" ? c.text_version : null;
  if (typeof c.title !== "string" || typeof c.description !== "string" || version === null) return null;
  return { title: c.title, description: c.description, version };
}

const PLAN_ERROR_TEXT: Record<string, string> = {
  plan_parent_cycle: "That parent would make a cycle: this issue is already above it.",
  plan_depth_limit: "Sub-issues can be at most 8 levels deep.",
  plan_children_limit: "An issue can have at most 100 sub-issues.",
  plan_parent_not_found: "That parent issue no longer exists.",
  plan_label_not_found: "That label no longer exists.",
  plan_milestone_not_found: "That milestone no longer exists.",
  plan_label_exists: "A label with that name already exists.",
  plan_link_from_description: "Linked by the description. Edit it to remove the link.",
  plan_milestone_exists: "A milestone with that title already exists.",
  plan_person_not_allowed: "That person cannot be assigned to issues in this workspace.",
  plan_limit_reached: "The workspace has reached a limit. Remove something before trying again.",
  plan_too_many: "Too many items were sent. Try again with fewer.",
};

/** A refused planning write in plain words; the server's message when it has one. */
export function planErrorMessage(error: unknown, fallback = "Could not save the change. Try again."): string {
  const server = errorText(error, "");
  if (server) return server;
  const code = errorCodeOf(error);
  if (code && PLAN_ERROR_TEXT[code]) return PLAN_ERROR_TEXT[code];
  if (code === "plan_text_too_long") {
    const body = (error as { body?: unknown }).body;
    const details = (body as { details?: { field?: unknown; max?: unknown } } | undefined)?.details;
    if (details && typeof details.max === "number") {
      const field = typeof details.field === "string" ? details.field : "text";
      return `That ${field} is too long (at most ${details.max} characters).`;
    }
  }
  return fallback;
}

/** A person's name, or the server's plain word for a deleted account. */
export function personName(person: { display_name?: string } | null | undefined): string {
  return person?.display_name?.trim() || "Deleted user";
}

export function labelName(label: { name?: string } | null | undefined): string {
  return label?.name?.trim() || "Deleted label";
}

export function milestoneTitle(milestone: { title?: string } | null | undefined): string {
  return milestone?.title?.trim() || "Deleted milestone";
}
