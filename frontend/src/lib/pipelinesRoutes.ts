/**
 * URLs of the Pipelines area (`/pipelines/:workspace/...`) and the map from the two URL shapes it
 * replaces (`/explore/:ws/dbt/...` and the never-released `/explore/:ws/pipelines/...`).
 *
 * Pure, no React: `LegacyDbtRedirect` (lazy, outside the dbt chunk) and the workspace switcher both
 * import it, so it must stay free of page code. API paths stay `/dbt/`; only UI routes moved.
 */

export const PIPELINES_BASE = "/pipelines";

/** `/pipelines/acme`, `/pipelines/acme/runs/p1/r1`. `rest` has no leading slash; `""` is the area's index. */
export function pipelinesPath(workspace: string, rest = ""): string {
  const base = `${PIPELINES_BASE}/${workspace}`;
  return rest === "" ? base : `${base}/${rest}`;
}

/** The first segments that name a page of the old `dbt/*` table; they win over a project id, as the router did. */
const STATIC_FIRST = new Set(["new", "home", "health", "catalog", "deploy", "runs", "pipelines", "backfills", "changes", "settings"]);

/**
 * Maps the part of an old URL after the prefix (`rest`, no leading slash, `""` for the index) to the
 * path under `/pipelines/:workspace/`. `null` means nobody ever served that path: the caller shows
 * NotFound instead of redirecting blindly.
 *
 * - `"dbt"`: the old table of `routes/dbt/DbtRoutes.tsx`.
 * - `"pipelines"`: the draft prefix, whose suffixes already are the new ones; only the base changes.
 */
export function mapLegacyDbtPath(rest: string, prefix: "dbt" | "pipelines" = "dbt"): string | null {
  const parts = rest.split("/").filter(Boolean);
  if (prefix === "pipelines") return parts.join("/");
  const n = parts.length;
  const [a, b, c, d] = parts;
  if (n === 0) return "projects";
  if (a !== undefined && STATIC_FIRST.has(a)) {
    switch (a) {
      case "new":
        return n === 1 ? "projects/new" : null;
      case "pipelines":
        return n === 1 ? "" : null;
      case "settings":
        return n === 1 ? "settings/projects" : null;
      case "home":
      case "health":
        return n === 1 ? a : null;
      case "catalog":
        return n === 1 || n === 3 ? parts.join("/") : null;
      case "changes":
        return n === 1 || n === 3 ? parts.join("/") : null;
      case "deploy":
        return n === 1 || (n === 4 && c === "deployments") ? parts.join("/") : null;
      case "runs":
        return n === 1 || n === 3 || (n === 4 && (d === "docs" || d === "results")) ? parts.join("/") : null;
      case "backfills":
        return n === 3 ? parts.join("/") : null;
    }
  }
  // `:projectId` and below.
  if (n === 1) return `projects/${a}`;
  if (b === "runs" && c !== undefined && (n === 3 || (n === 4 && (d === "docs" || d === "results")))) {
    return `runs/${a}/${c}${n === 4 ? `/${d}` : ""}`;
  }
  if (b === "pipelines" && c !== undefined && (n === 3 || (n === 4 && d === "edit"))) {
    return `${a}/${c}${n === 4 ? "/edit" : ""}`;
  }
  if (n === 2 && (b === "docs" || b === "settings" || b === "studio")) return `projects/${a}/${b}`;
  return null;
}

/** The databases list behind Connections answers to either of these (the server's `PERMS_LIST_REDACTED`); any one is enough. */
export const CONNECTIONS_PERMS = ["dataset:read", "query:run"] as const;

/** Pages that exist in every workspace, so a workspace switch keeps them. Anything carrying an id does not. */
const STATIC_PAGES = new Set([
  "home",
  "projects",
  "changes",
  "deploy",
  "runs",
  "health",
  "catalog",
  "connections",
  "designs",
  "issues",
  "board",
  "milestones",
  "settings",
  "settings/projects",
]);

/**
 * Where a workspace switch inside Pipelines goes: the same page when it exists in the new workspace,
 * otherwise the area's index. Query and hash are dropped (they hold ids). `kept` is false when a page
 * was left behind (the caller says so in a toast); the index itself is not "left behind".
 */
export function pipelinesPathAfterSwitch(
  pathname: string,
  newWorkspace: string,
  /** The caller's permissions in the new workspace, when known: a page they cannot open there is left behind. */
  held?: readonly string[],
): { path: string; kept: boolean } {
  const m = /^\/pipelines\/[^/]+(?:\/(.*))?$/.exec(pathname);
  const rest = (m?.[1] ?? "").replace(/\/+$/, "");
  if (rest === "") return { path: pipelinesPath(newWorkspace), kept: true };
  if (rest === "connections" && held && !CONNECTIONS_PERMS.some((p) => held.includes(p))) {
    return { path: pipelinesPath(newWorkspace), kept: false };
  }
  if (STATIC_PAGES.has(rest)) return { path: pipelinesPath(newWorkspace, rest), kept: true };
  return { path: pipelinesPath(newWorkspace), kept: false };
}
