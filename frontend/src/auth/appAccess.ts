import type { Me, WorkspaceSummary } from "@/api/hooks";
import { AIRFLOW_RELEASED } from "@/lib/releasedFeatures";

/**
 * Who may enter each top-level app, and which app a URL belongs to.
 *
 * The single source for `Header` (which entries to show), `Sidebar` (which
 * nav to render) and the area guards in `guards.tsx`. There used to be two
 * copies of the Control Plane list (Header + guards); both missed `tag:read`,
 * so a tag-only user could not reach Classifications at all.
 *
 * Typed `readonly string[]` rather than `as const`: `includes(p)` on a tuple of
 * literals rejects a plain `string` argument.
 */
export const CONTROL_PLANE_PERMS: readonly string[] = [
  "engine:read",
  "airflow:read",
  // D3: `catalog_registry:read` gates the Catalogs section. It joined this
  // list in the SAME change that added the section, alongside `warehouse:read`
  // — the two keys overlapped through SP3c-1 so a user holding either was
  // locked out of nothing. SP3c-2 (this task) re-gated `warehouse_admin` onto
  // `catalog_registry:*` and retired `warehouse:read` (migration 0153), which
  // is why it LEAVES this list here, in the same commit.
  "catalog_registry:read",
  "storage:read",
  "secret:read",
  "user:read",
  "group:read",
  "role:read",
  "workspace:read",
];

/** A workspace the caller reaches only through a share of an app (KI-181): Apps is the one page of it they can open. */
export function isSharedWorkspace(w: Pick<WorkspaceSummary, "access"> | undefined): boolean {
  return w?.access === "shared";
}

/** The one Explore module a shared workspace opens. */
export const SHARED_WORKSPACE_FEATURE = "apps";

/** localStorage key of the last workspace the user was in, in Explore or Pipelines (one key, shared). */
export const LAST_WORKSPACE_KEY = "egret:last-workspace";

/** The remembered workspace slug, or null when storage is missing or blocked (privacy mode, SSR, tests). */
export function readLastWorkspace(): string | null {
  try {
    return globalThis.localStorage?.getItem(LAST_WORKSPACE_KEY) ?? null;
  } catch {
    return null;
  }
}

/** Remember the workspace slug; a missing or blocked storage is not an error. */
export function writeLastWorkspace(slug: string): void {
  try {
    globalThis.localStorage?.setItem(LAST_WORKSPACE_KEY, slug);
  } catch {
    /* storage unavailable: nothing to remember */
  }
}

export const GOVERNANCE_PERMS: readonly string[] = ["policy:read", "tag:read"];

function isAdminOrHoldsAny(me: Me | null | undefined, perms: readonly string[]): boolean {
  if (!me) return false;
  if (me.platform_roles.includes("platform_admin")) return true;
  return me.permissions.some((p) => perms.includes(p));
}

/** platform_admin, or any Control Plane read permission. */
export function canEnterControlPlane(me: Me | null | undefined): boolean {
  // Until Airflow is released, `airflow:read` alone has nothing to open there.
  return isAdminOrHoldsAny(me, CONTROL_PLANE_PERMS.filter((p) => p !== "airflow:read" || AIRFLOW_RELEASED));
}

/** platform_admin, or any Governance read permission. */
export function canEnterGovernance(me: Me | null | undefined): boolean {
  return isAdminOrHoldsAny(me, GOVERNANCE_PERMS);
}

/**
 * A workspace Pipelines can be opened in: it has the `dbt` feature and the caller reads it. Like
 * `useWorkspacePermission`, a server that sends no `permissions` is "unknown, show it": an entry is
 * only hidden on the server's own word. Platform admins get no bypass; entitlements apply to everyone.
 */
export function qualifiesForPipelines(w: Pick<WorkspaceSummary, "features" | "permissions">): boolean {
  return (w.features ?? []).includes("dbt") && (w.permissions === undefined || w.permissions.includes("dbt:read"));
}

/** Some workspace qualifies. `undefined` (still loading) is no: the entry appears once the list is known. */
export function canEnterPipelines(workspaces: readonly WorkspaceSummary[] | undefined): boolean {
  return (workspaces ?? []).some(qualifiesForPipelines);
}

/**
 * The workspace the Pipelines entry opens: the current one if it qualifies, else the last one used
 * (`egret:last-workspace`) if it qualifies, else the first qualifying one by name. `null` when none.
 */
export function pipelinesTargetWorkspace(
  workspaces: readonly WorkspaceSummary[] | undefined,
  current: string | undefined,
  last: string | null,
): string | null {
  const ok = (workspaces ?? []).filter(qualifiesForPipelines);
  for (const slug of [current, last ?? undefined]) {
    if (slug && ok.some((w) => w.slug === slug)) return slug;
  }
  return [...ok].sort((a, b) => a.name.localeCompare(b.name))[0]?.slug ?? null;
}

export type AppArea = "explore" | "governance" | "control-plane" | "pipelines";

/** Segment-exact: `/governance-reports` is not Governance. */
export function appForPath(pathname: string): AppArea {
  if (pathname === "/governance" || pathname.startsWith("/governance/")) return "governance";
  if (pathname === "/pipelines" || pathname.startsWith("/pipelines/")) return "pipelines";
  if (pathname === "/control-plane" || pathname.startsWith("/control-plane/")) return "control-plane";
  return "explore";
}
