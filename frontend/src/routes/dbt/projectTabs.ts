/**
 * The sections of a dbt project page (dbt Studio P3). Overview is always there;
 * the deploy sections show only to a user who holds the matching permission, so
 * a workspace without the P3 permissions seeded keeps the single-page layout.
 *
 * Permissions follow the endpoints (P3 spec §5): each tab shows for the read
 * permission of the route it calls, so no tab opens onto a 403.
 */
export type ProjectTabId = "overview" | "assets" | "environments" | "jobs" | "runs" | "policy" | "ci" | "git";

export interface ProjectTab {
  id: ProjectTabId;
  label: string;
  /** Any one of these shows the tab; empty means always. */
  anyOf: readonly string[];
}

export const PROJECT_TABS: readonly ProjectTab[] = [
  { id: "overview", label: "Overview", anyOf: [] },
  { id: "assets", label: "Assets", anyOf: ["dbt:read"] },
  { id: "environments", label: "Environments", anyOf: ["dbt:environment:read"] },
  { id: "jobs", label: "Jobs", anyOf: ["dbt:job:read"] },
  { id: "runs", label: "Runs", anyOf: ["dbt:run:read"] },
  { id: "policy", label: "Policy", anyOf: ["dbt:cr:read"] },
  { id: "ci", label: "CI", anyOf: ["dbt:cr:read"] },
  { id: "git", label: "Git connection", anyOf: ["dbt:manage"] },
];

export function visibleProjectTabs(can: (perm: string | undefined) => boolean): ProjectTab[] {
  return PROJECT_TABS.filter((t) => t.anyOf.length === 0 || t.anyOf.some((p) => can(p)));
}

/** The tab named by `?tab=`; a missing, unknown or hidden name falls back to Overview. */
export function activeProjectTab(param: string | null, visible: readonly ProjectTab[]): ProjectTabId {
  return visible.find((t) => t.id === param)?.id ?? "overview";
}
