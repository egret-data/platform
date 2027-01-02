import type {
  DbtChangeRequestDto,
  DbtChangeRequestStatus,
  DbtCheckStatus,
  DbtCiRunDto,
  DbtCiSchemaState,
  DbtCiState,
  DbtCrEvent,
} from "@/api/generated/model";
import type { StatusTone } from "@/components/ui/status-badge";

export const CR_STATUS_LABEL: Record<DbtChangeRequestStatus, string> = {
  open: "Open",
  merged: "Merged",
  closed: "Closed",
};

export const CR_STATUS_TONE: Record<DbtChangeRequestStatus, StatusTone> = {
  open: "primary",
  merged: "success",
  closed: "inactive",
};

export const CR_STATUSES = Object.keys(CR_STATUS_LABEL) as DbtChangeRequestStatus[];

export const CI_STATE_LABEL: Record<DbtCiState, string> = {
  none: "No CI run",
  queued: "CI queued",
  running: "CI running",
  passed: "CI passed",
  failed: "CI failed",
  errored: "CI could not run",
  cancelled: "CI cancelled",
  stale: "CI out of date",
};

export const CI_STATE_TONE: Record<DbtCiState, StatusTone> = {
  none: "neutral",
  queued: "neutral",
  running: "primary",
  passed: "success",
  failed: "destructive",
  errored: "destructive",
  cancelled: "inactive",
  stale: "highlight",
};

export const CHECK_STATUS_LABEL: Record<DbtCheckStatus, string> = {
  queued: "Queued",
  running: "Running",
  passed: "Passed",
  failed: "Failed",
  skipped: "Skipped",
  errored: "Could not run",
  cancelled: "Cancelled",
};

export const CHECK_STATUS_TONE: Record<DbtCheckStatus, StatusTone> = {
  queued: "neutral",
  running: "primary",
  passed: "success",
  failed: "destructive",
  skipped: "inactive",
  errored: "destructive",
  cancelled: "inactive",
};

/** The five built-in checks, in the order CI runs them, with what each one answers. */
export const CHECK_ORDER = ["parse", "lint", "impact", "slim-build", "tests"] as const;

export const CHECK_TITLE: Record<string, string> = {
  parse: "Parse",
  lint: "Lint",
  impact: "Impact",
  "slim-build": "Slim build",
  tests: "Tests",
  "dags-load": "DAGs load",
  "data-diff": "Data diff",
};

export const SCHEMA_STATE_LABEL: Record<DbtCiSchemaState, string> = {
  none: "Not created yet",
  active: "Active",
  dropped: "Dropped",
  drop_failed: "Could not be dropped",
};

export const SCHEMA_STATE_TONE: Record<DbtCiSchemaState, StatusTone> = {
  none: "neutral",
  active: "success",
  dropped: "inactive",
  drop_failed: "destructive",
};

/** A CI run still in flight: the page keeps polling while one is. */
export const isCiActive = (s: DbtCiState | DbtCiRunDto["status"] | undefined) => s === "queued" || s === "running";

/** Checks in the fixed order; a check the run did not report is shown as queued, never left out. */
export function orderedChecks(run: Pick<DbtCiRunDto, "checks"> | undefined) {
  const byName = new Map((run?.checks ?? []).map((c) => [c.name, c]));
  const known = CHECK_ORDER.map((name) => byName.get(name) ?? { name, status: "queued" as DbtCheckStatus });
  // Only a run that has it: `CHECK_ORDER` would show it as queued for every project without DAGs.
  const dags = byName.get("dags-load");
  if (dags) known.splice(CHECK_ORDER.indexOf("impact") + 1, 0, dags);
  const extra = (run?.checks ?? []).filter((c) => c !== dags && !(CHECK_ORDER as readonly string[]).includes(c.name));
  return [...known, ...extra];
}

/** `CR #12`, the name used in lists, chips and the inbox. */
export const crLabel = (n: number) => `#${n}`;

/** The CR page of one project, as a path inside the app. */
export const crPath = (ws: string, projectId: string, n: number) => `/pipelines/${ws}/changes/${projectId}/${n}`;

/** The changes list of one project. */
export const changesPath = (ws: string, projectId?: string) =>
  `/pipelines/${ws}/changes${projectId ? `?project=${projectId}` : ""}`;

/** What the viewer may do, from the server's own answer; the client never recomputes it. */
export function crActions(cr: Pick<DbtChangeRequestDto, "viewer_can" | "status">) {
  return {
    edit: cr.viewer_can.edit,
    close: cr.viewer_can.close && cr.status === "open",
    reopen: cr.viewer_can.reopen && cr.status === "closed",
    rerun: cr.viewer_can.rerun_ci && cr.status === "open",
    preview: cr.viewer_can.preview,
  };
}

/** Whether the schema section has something to say: CI never ran and none was created. */
export const hasSchema = (cr: Pick<DbtChangeRequestDto, "schema">) => cr.schema.state !== "none" || !!cr.schema.name;

/** One line per timeline event kind (contract §8); an unknown kind is humanized, not hidden. */
const EVENT_TEXT: Record<string, string> = {
  opened: "Opened",
  edited: "Edited the title or description",
  draft_changed: "Changed between draft and ready for review",
  head_updated: "New commit pushed",
  ci_queued: "CI queued",
  ci_started: "CI started",
  ci_passed: "CI passed",
  ci_failed: "CI failed",
  ci_errored: "CI could not run",
  ci_cancelled: "CI cancelled",
  ci_superseded: "CI replaced by a newer run",
  status_publish_failed: "Could not post the CI result to the Git host",
  merged: "Merged",
  closed: "Closed",
  reopened: "Reopened",
  sync_conflict: "Egret and the Git host disagreed; the host's version was kept",
  schema_dropped: "CI schema dropped",
  webhook_ignored_fork: "A pull request from a fork was ignored",
  issue_linked: "Linked an issue that may be closed by this pull request",
  issue_unlinked: "Unlinked an issue that may be closed by this pull request",
};

export function eventText(e: Pick<DbtCrEvent, "kind" | "data">): string {
  const base = EVENT_TEXT[e.kind];
  const data = (e.data ?? {}) as Record<string, unknown>;
  const sha = typeof data.sha === "string" ? data.sha.slice(0, 7) : null;
  if (base) return (e.kind === "head_updated" || e.kind === "merged") && sha ? `${base} (${sha})` : base;
  const words = e.kind.replace(/_/g, " ").trim();
  return words ? words.charAt(0).toUpperCase() + words.slice(1) : "Event";
}

/** Branch and CI of a change request in one sentence, for the chip tooltip and the inbox. */
export function crSummary(cr: Pick<DbtChangeRequestDto, "number" | "status" | "ci">): string {
  const ci = cr.status === "open" ? ` · ${CI_STATE_LABEL[cr.ci.state]}` : "";
  return `${crLabel(cr.number)} ${CR_STATUS_LABEL[cr.status].toLowerCase()}${ci}`;
}

/** A host link is only followed when it is an http(s) address. */
export function safeHostUrl(url: string | null | undefined): string | null {
  if (!url) return null;
  try {
    const u = new URL(url);
    return u.protocol === "https:" || u.protocol === "http:" ? u.toString() : null;
  } catch {
    return null;
  }
}
