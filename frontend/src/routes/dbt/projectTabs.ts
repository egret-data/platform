/**
 * The sections of a dbt project page (dbt Studio P3). Overview is always there;
 * the deploy sections show only to a user who holds the matching permission, so
 * a workspace without the P3 permissions seeded keeps the single-page layout.
 *
 * Permissions follow the P3 spec §5: `dbt:environment:manage` for Environments,
 * `dbt:job:read` for Jobs and Runs. A job form needs the environment list, so
 * `dbt:job:read` also opens Environments (read only).
 */
export type ProjectTabId = "overview" | "environments" | "jobs" | "runs";

export interface ProjectTab {
  id: ProjectTabId;
  label: string;
  /** Any one of these shows the tab; empty means always. */
  anyOf: readonly string[];
}

export const PROJECT_TABS: readonly ProjectTab[] = [
  { id: "overview", label: "Overview", anyOf: [] },
  { id: "environments", label: "Environments", anyOf: ["dbt:environment:manage", "dbt:job:read"] },
  { id: "jobs", label: "Jobs", anyOf: ["dbt:job:read"] },
  { id: "runs", label: "Runs", anyOf: ["dbt:job:read"] },
];

export function visibleProjectTabs(can: (perm: string | undefined) => boolean): ProjectTab[] {
  return PROJECT_TABS.filter((t) => t.anyOf.length === 0 || t.anyOf.some((p) => can(p)));
}

/** The tab named by `?tab=`; a missing, unknown or hidden name falls back to Overview. */
export function activeProjectTab(param: string | null, visible: readonly ProjectTab[]): ProjectTabId {
  return visible.find((t) => t.id === param)?.id ?? "overview";
}
