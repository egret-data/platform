import { useDbtListChangeRequests, useDbtListProjects } from "@/api/generated/dbt/dbt";
import { forwardRef, useState } from "react";
import { NavLink, type NavLinkProps, useLocation, useParams } from "react-router-dom";
import {
  Activity, HeartPulse, Bot, ChevronDown, ChevronRight, CircleDot, Columns3, Compass, Database, GitPullRequest, Home, Rocket,
  FolderKanban, Gauge, HardDrive, History, KeyRound, Library, ListChecks, type LucideIcon, Milestone,
  PanelLeftClose, PanelLeftOpen, PencilRuler, Plug, ScrollText, Server, Settings, Share2, ShieldCheck,
  Archive, Cable, Table2, Tags, TerminalSquare, UserCog, Users, UsersRound, Workflow,
} from "lucide-react";
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip";
import { useAuth } from "@/auth/useAuth";
import { appForPath, isSharedWorkspace, SHARED_WORKSPACE_FEATURE } from "@/auth/appAccess";
import { useWorkspaceFeatures, useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { useMyWorkspaces } from "@/api/hooks";
import { useDesignsAvailable } from "@/api/designs";
import { usePlanningAvailable } from "@/api/planning";
import { EXPLORE_MODULES } from "@/lib/exploreModules";
import { CONNECTIONS_PERMS } from "@/lib/pipelinesRoutes";

/** `perm` is the fine-grained read permission that unlocks this item in the
 * Control Plane or Governance (a list: any one of them unlocks it); items with
 * no `perm` (e.g. Workspaces, Audit log) are platform_admin-only. `feature` is the workspace entitlement key (e.g.
 * `apps`) that unlocks an Explore item; items with no `feature` are
 * unaffected by entitlements. `wsPerm` is the workspace permission the page's
 * routes require (the server's `PAGE_PERMISSIONS`); an Explore item whose
 * `wsPerm` the reader does not hold in this workspace is left out (KI-231). */
type NavItem = {
  label: string;
  icon: LucideIcon;
  perm?: string | readonly string[];
  feature?: string;
  wsPerm?: string | readonly string[];
  /** The path under the app's base; `""` is the base itself. */
  to?: string;
  /** Active only on its own path, not on the paths below it (an item at the app's base). */
  end?: boolean;
  /** The Pipelines section this item shows (see `pipelinesSection`): active exactly there, whatever the router matches. */
  section?: PipelinesSection;
  /** The backend for this item does not exist yet: it shows, muted and unlinked, with this reason. */
  disabledReason?: string;
  /** `disabledReason` lifts (and `to`/`section` apply) once the server answers the Designs API. */
  liveWhen?: "designs" | "planning";
};
type PipelinesSection = "issues" | "board" | "milestones" | "home" | "develop" | "changes" | "deploy" | "pipelines" | "runs" | "health" | "catalog" | "connections" | "designs" | "settings";

/**
 * Which one Pipelines sidebar item a path belongs to, so a route lights exactly one. Under
 * `<base>` (`/pipelines/:workspace`): the index, the pipeline detail/editor (`:projectId/:name[/edit]`)
 * and backfills are Pipelines; `projects/*` (the project list, a project, its Studio) is Develop; the
 * other static pages own their own path. A path no route serves (the router shows "Not found")
 * lights none.
 */
export function pipelinesSection(pathname: string, base: string): PipelinesSection | null {
  if (pathname !== base && !pathname.startsWith(`${base}/`)) return null;
  const parts = pathname.slice(base.length).split("/").filter(Boolean);
  const [first] = parts;
  if (first === undefined) return "pipelines";
  switch (first) {
    case "issues":
    case "board":
    case "milestones":
    case "home":
    case "changes":
    case "deploy":
    case "runs":
    case "health":
    case "catalog":
    case "connections":
    case "designs":
    case "settings":
      return first;
    case "projects":
      return "develop";
    case "backfills":
      return "pipelines";
    default:
      // `:projectId/:name` and `:projectId/:name/edit`.
      return parts.length === 2 || (parts.length === 3 && parts[2] === "edit") ? "pipelines" : null;
  }
}

/**
 * How many change requests of the first project are open, from the list endpoint (there is no
 * count route). Says nothing while it loads or when the server cannot answer.
 */
function OpenChangesCount({ ws }: { ws: string }) {
  const projects = useDbtListProjects(ws, { query: { retry: false, staleTime: 30_000 } });
  const first = projects.data?.status === 200 ? projects.data.data[0]?.id : undefined;
  const crs = useDbtListChangeRequests(ws, first ?? "", { status: "open", limit: 100 }, { query: { retry: false, enabled: !!first, staleTime: 30_000 } });
  const page = crs.data?.status === 200 ? crs.data.data : undefined;
  if (!page || page.items.length === 0) return null;
  const text = `${page.items.length}${page.next_cursor ? "+" : ""}`;
  return (
    <span data-testid="sidebar-changes-count" className="ml-auto rounded-full bg-muted px-1.5 text-xs tabular-nums text-muted-foreground">
      {text}
      <span className="sr-only"> open</span>
    </span>
  );
}

type NavGroup = { heading: string; items: NavItem[] };

const EXPLORE_GROUPS: NavGroup[] = [
  {
    heading: "Explore",
    // The modules + their order/route come from EXPLORE_MODULES, the
    // single source of truth shared with useDefaultExplorePath — see there.
    items: EXPLORE_MODULES.map((m) => ({ label: m.label, icon: m.icon, feature: m.key, to: m.path, wsPerm: m.wsPerm })),
  },
  {
    heading: "Data API",
    // Its own top-level group, not an item nested under another group's
    // shell: three sibling sections plus a detail route behave like a
    // module, the same reason Charts and Datasets are each their own group
    // rather than items under a shared shell. Every item carries
    // `feature: "data_api"` so the whole group
    // hides when the workspace lacks the entitlement — see
    // docs/en/specs/2026-08-16-data-api-p5-design.md §2.1.
    items: [
      { label: "Endpoints", icon: Plug, to: "data-api/endpoints", feature: "data_api", wsPerm: "data_api_endpoint:read" },
      { label: "Clients", icon: KeyRound, to: "data-api/clients", feature: "data_api", wsPerm: "service_account:read" },
      { label: "Activity", icon: Activity, to: "data-api/activity", feature: "data_api", wsPerm: "data_api_endpoint:read" },
    ],
  },
  {
    heading: "Manage",
    items: [
      // Engine connections live inside Workspace settings → Connections now,
      // so they're reached from there rather than duplicated at top level.
      // `settings`, not a section: its index opens the first section this
      // reader may open (`SettingsIndex`); General is open to every member.
      { label: "Workspace settings", icon: Settings, to: "settings" },
    ],
  },
];

// Pipelines = where data engineers work; its own app (`/pipelines/:workspace`), not an Explore
// module. Plan comes first (issues, pull requests, the board and milestones), then the Pipelines
// overview (Home) and the groups in the order the work flows: Build (Designs -> Develop ->
// Deploy), Operate (what runs), Setup. Headings are distinct from every other app's (the
// collapsed-group key is shared). Gated by the `dbt` entitlement and the page's `dbt:*`
// permission, as the dbt group was. Designs has no page yet: it is listed disabled with its
// reason. The Plan items are hidden until the planning API answers (`usePlanningAvailable`).
const PIPELINES_GROUPS: NavGroup[] = [
  {
    heading: "Plan",
    items: [
      { label: "Issues", icon: CircleDot, to: "issues", section: "issues", feature: "dbt", wsPerm: "dbt:plan:read", liveWhen: "planning" },
      { label: "Pull requests", icon: GitPullRequest, to: "changes", section: "changes", feature: "dbt", wsPerm: "dbt:cr:read" },
      { label: "Projects", icon: Columns3, to: "board", section: "board", feature: "dbt", wsPerm: "dbt:plan:read", liveWhen: "planning" },
      { label: "Milestones", icon: Milestone, to: "milestones", section: "milestones", feature: "dbt", wsPerm: "dbt:plan:read", liveWhen: "planning" },
    ],
  },
  {
    heading: "Pipelines",
    items: [{ label: "Home", icon: Home, to: "home", section: "home", feature: "dbt", wsPerm: "dbt:read" }],
  },
  {
    heading: "Build",
    items: [
      { label: "Designs", icon: PencilRuler, to: "designs", section: "designs", feature: "dbt", wsPerm: "dbt:read", disabledReason: "Designs are not available yet.", liveWhen: "designs" },
      { label: "Develop", icon: TerminalSquare, to: "projects", section: "develop", feature: "dbt", wsPerm: "dbt:read" },
      { label: "Deploy", icon: Rocket, to: "deploy", section: "deploy", feature: "dbt", wsPerm: "dbt:release:read" },
    ],
  },
  {
    heading: "Operate",
    items: [
      { label: "Pipelines", icon: Workflow, to: "", end: true, section: "pipelines", feature: "dbt", wsPerm: "dbt:read" },
      { label: "Runs", icon: History, to: "runs", section: "runs", feature: "dbt", wsPerm: "dbt:run:read" },
      { label: "Health", icon: HeartPulse, to: "health", section: "health", feature: "dbt", wsPerm: "dbt:run:read" },
      { label: "Assets & catalog", icon: Table2, to: "catalog", section: "catalog", feature: "dbt", wsPerm: "dbt:read" },
    ],
  },
  {
    heading: "Setup",
    items: [
      { label: "Connections", icon: Cable, to: "connections", section: "connections", feature: "dbt", wsPerm: CONNECTIONS_PERMS },
      { label: "Settings", icon: Settings, to: "settings", section: "settings", feature: "dbt", wsPerm: "dbt:read" },
    ],
  },
  {
    // Secondary, last: the old workflow engine's flows, kept read-only for what still runs on it (R1.5 PR8).
    // Shown only where the workspace still has the `workflows` entitlement and the reader manages the engine.
    heading: "Legacy",
    items: [{ label: "Legacy workflows", icon: Archive, to: "legacy-workflows", feature: "workflows", wsPerm: "workflow:manage" }],
  },
];

/** Whether `permissions` holds `perm`, or any one of a list. No `perm` is never held. */
function holdsAny(permissions: readonly string[], perm: NavItem["perm"]): boolean {
  if (perm === undefined) return false;
  return typeof perm === "string" ? permissions.includes(perm) : perm.some((p) => permissions.includes(p));
}

// Governance = the data-plane rules a data steward manages (SP2: split out of the
// Control Plane). Headings must stay distinct from every other app's headings —
// collapsed-group state is one localStorage key across all three apps.
const GOVERNANCE_GROUPS: NavGroup[] = [
  // One group (KI-225). It used to be a group per page, each holding one item
  // of the same name with its own chevron, and the first heading wrapped in
  // the 224px rail. "Governance" is distinct from every Explore and Control
  // Plane heading, as the shared collapsed-group key needs.
  {
    heading: "Governance",
    items: [
      // DG redesign #3 (spec O11): the Overview, the Governance index, first.
      // `end`, because its path is the area's base and would match every page
      // under it.
      { label: "Overview", icon: Gauge, perm: ["policy:read", "tag:read"], to: "", end: true },
      // The DG redesign (spec 2026-10-16 Part 1): Data, the catalog tree and
      // its object pages. Either Governance read permission opens it, as its
      // route does (`App.tsx`).
      { label: "Data", icon: Database, perm: ["policy:read", "tag:read"], to: "data" },
      // DG redesign #2: people, groups and roles, directly after Data. Gated
      // `policy:read` only, as its route is (spec P2).
      { label: "People & groups", icon: UsersRound, perm: "policy:read", to: "people" },
      // SA3: service accounts, the non-human principals; gated `user:read`, as its route is.
      { label: "Service accounts", icon: Bot, perm: "user:read", to: "service-accounts" },
      { label: "Classifications", icon: Tags, perm: "tag:read", to: "classifications" },
      // Data Lineage reads the same catalogs as Data, so it has the same gate
      // (`policy:read` or `tag:read`), as its route does (`App.tsx`).
      { label: "Data Lineage", icon: Share2, perm: ["policy:read", "tag:read"], to: "data-lineage" },
      // DG redesign #4a (spec §2, EP3): Engine & policy, last; it replaces
      // "Policies", whose old URLs redirect (`App.tsx`). Gated `policy:read`,
      // as its route is.
      { label: "Engine & policy", icon: ShieldCheck, perm: "policy:read", to: "engines" },
    ],
  },
];

// Control Plane = system administration. Grouped by a mental model, not a feature
// list: Overview (posture hub) → Identity (who) → Access (what they can do/see) →
// Infrastructure (the platform itself) → System (the platform's own records).
const CONTROL_PLANE_GROUPS: NavGroup[] = [
  {
    heading: "Overview",
    items: [{ label: "Access overview", icon: Gauge, perm: "user:read", to: "access-overview" }],
  },
  {
    heading: "Identity",
    items: [
      { label: "Users", icon: Users, perm: "user:read" },
      { label: "Groups", icon: UsersRound, perm: "group:read" },
      { label: "Roles", icon: UserCog, perm: "role:read" },
    ],
  },
  {
    heading: "Access",
    items: [
      { label: "Access Explorer", icon: Compass, perm: "role:read", to: "access-explorer" },
      { label: "Permissions", icon: ListChecks, perm: "role:read" },
    ],
  },
  {
    heading: "Infrastructure",
    items: [
      { label: "Workspaces", icon: FolderKanban },
      { label: "Engines", icon: Server, perm: "engine:read" },
      { label: "Catalogs", icon: Library, perm: "catalog_registry:read" },
      { label: "Storage", icon: HardDrive, perm: "storage:read" },
      { label: "Secrets", icon: KeyRound, perm: "secret:read" },
    ],
  },
  {
    heading: "System",
    // API-layer authorization decisions and admin mutations — a system log, not a
    // data access log, so it stays here and not in Governance.
    items: [{ label: "Audit log", icon: ScrollText }],
  },
];

const slug = (s: string) => s.toLowerCase().replace(/\s+/g, "-");

/** localStorage key holding the headings of collapsed sidebar groups. */
const COLLAPSED_GROUPS_KEY = "egret:sidebar-collapsed-groups";

function loadCollapsedGroups(): Set<string> {
  try {
    const raw = localStorage.getItem(COLLAPSED_GROUPS_KEY);
    return new Set(raw ? (JSON.parse(raw) as string[]) : []);
  } catch {
    return new Set();
  }
}

interface SidebarProps {
  collapsed: boolean;
  /** Absent when the rail is forced (a narrow window): there is nothing to toggle. */
  onToggle?: () => void;
  /** Rendered inside the phone drawer: no frame of its own (the sheet has one) and full width. */
  drawer?: boolean;
}

/** The nav groups this reader sees here. Shared with `AppShell`, which hides the phone menu
 *  button when there is nothing to open (a refusal page: `Sidebar` renders no rail either). */
export function useNavGroups() {
  const pathname = useLocation().pathname;
  const app = appForPath(pathname);
  const { workspace } = useParams();
  const { me } = useAuth();
  const isPlatformAdmin = me?.platform_roles.includes("platform_admin") ?? false;
  const permissions = me?.permissions ?? [];
  const enabledFeatures = useWorkspaceFeatures();
  const holdsInWorkspace = useWorkspacePermission();
  const { data: myWorkspaces } = useMyWorkspaces(true);
  const designsLive = useDesignsAvailable(workspace, app === "pipelines");
  const planningLive = usePlanningAvailable(workspace, app === "pipelines");
  // A workspace the reader is not a member of (the refusal `RequireWorkspace`
  // renders inside the shell) gets no Explore nav: every entry would point
  // into that workspace and be refused again. Known only once the list loads.
  const outsideWorkspace =
    (app === "explore" || app === "pipelines") && myWorkspaces !== undefined && !myWorkspaces.some((w) => w.slug === workspace);

  // A share-only workspace (KI-181) shows Apps alone: the other entries (Workspace settings has no
  // feature key to turn off) would each be refused.
  const sharedOnly = isSharedWorkspace(myWorkspaces?.find((w) => w.slug === workspace));

  // Governance and Control Plane items are permission-gated: platform_admin sees
  // everything, everyone else sees only items whose `perm` they hold. Items with
  // no `perm` are platform_admin-only. Explore items are entitlement-gated: an item
  // with a `feature` only shows when the workspace has it switched on
  // (entitlements apply to everyone, admins included — no bypass). Either way,
  // groups left with no visible items are dropped entirely (heading included).
  const permissionGroups =
    app === "governance" ? GOVERNANCE_GROUPS : app === "control-plane" ? CONTROL_PLANE_GROUPS : null;
  const groups = permissionGroups
    ? permissionGroups.map((group) => ({
        ...group,
        items: group.items.filter(
          (item) => isPlatformAdmin || holdsAny(permissions, item.perm),
        ),
      })).filter((group) => group.items.length > 0)
    : outsideWorkspace
      ? []
      : (app === "pipelines" ? PIPELINES_GROUPS : EXPLORE_GROUPS).map((group) => ({
          ...group,
          items: group.items
            .filter(
              (item) =>
                (!sharedOnly || item.feature === SHARED_WORKSPACE_FEATURE) &&
                (!item.feature || enabledFeatures.includes(item.feature)) &&
                holdsInWorkspace(item.wsPerm) &&
                (item.liveWhen !== "planning" || planningLive),
            )
            .map((item) => (item.liveWhen === "designs" && designsLive ? { ...item, disabledReason: undefined } : item)),
        })).filter((group) => group.items.length > 0);
  return { groups, app, workspace };
}

/**
 * A rail icon's link, as a tooltip trigger. `TooltipTrigger asChild` joins its child's `className`
 * into a string, so a `NavLink` with a `className` function under it lost every class (#1350).
 * `linkClass` is a name the trigger does not touch.
 */
const RailLink = forwardRef<HTMLAnchorElement, Omit<NavLinkProps, "className"> & { linkClass: NavLinkProps["className"] }>(
  ({ linkClass, ...props }, ref) => <NavLink ref={ref} {...props} className={linkClass} />,
);
RailLink.displayName = "RailLink";

export function Sidebar({ collapsed, onToggle, drawer = false }: SidebarProps) {
  const pathname = useLocation().pathname;
  const { groups, app, workspace } = useNavGroups();
  const base =
    app === "governance"
      ? "/governance"
      : app === "control-plane"
        ? "/control-plane"
        : app === "pipelines"
          ? `/pipelines/${workspace ?? ""}`
          : `/explore/${workspace ?? ""}`;

  // Per-group collapse (only meaningful when the sidebar itself is expanded).
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(loadCollapsedGroups);

  const toggleGroup = (heading: string) => {
    setCollapsedGroups((prev) => {
      const next = new Set(prev);
      if (next.has(heading)) next.delete(heading);
      else next.add(heading);
      try {
        localStorage.setItem(COLLAPSED_GROUPS_KEY, JSON.stringify([...next]));
      } catch {
        /* ignore quota / unavailable storage */
      }
      return next;
    });
  };

  // Nothing this reader may open here (a refusal page): no rail at all, rather
  // than an empty column with a Collapse button.
  if (groups.length === 0) return null;

  const linkClass = ({ isActive }: { isActive: boolean }) =>
    `flex items-center gap-3 rounded-md px-3 py-2 text-sm font-medium transition-colors ${
      collapsed ? "justify-center" : ""
    } ${
      isActive
        ? "bg-accent text-accent-foreground"
        : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
    }`;

  const renderItem = ({ label, icon: Icon, to, end, section, disabledReason }: NavItem) => {
    const path = to === "" ? base : `${base}/${to ?? slug(label)}`;
    if (disabledReason) {
      // Not a link: there is nothing behind it yet. Focusable, so the reason reaches the keyboard too.
      return (
        <Tooltip key={label}>
          <TooltipTrigger asChild>
            <span
              role="link"
              aria-disabled="true"
              tabIndex={0}
              className={`flex cursor-not-allowed items-center gap-3 rounded-md px-3 py-2 text-sm font-medium text-muted-foreground/60 ${collapsed ? "justify-center" : ""}`}
            >
              <Icon className="h-4 w-4 shrink-0" />
              {collapsed ? <span className="sr-only">{label}</span> : label}
              {collapsed ? null : <span aria-hidden className="ml-auto rounded border px-1.5 text-xs font-normal">Soon</span>}
            </span>
          </TooltipTrigger>
          <TooltipContent side="right">{label}: {disabledReason}</TooltipContent>
        </Tooltip>
      );
    }
    // A Pipelines item is current exactly on its own section, not wherever the router happens to match.
    const cls = (state: { isActive: boolean }) => linkClass({ isActive: section ? pipelinesSection(pathname, base) === section : state.isActive });
    if (collapsed) {
      return (
        <Tooltip key={label}>
          <TooltipTrigger asChild>
            <RailLink to={path} end={end} linkClass={cls} aria-label={label}>
              <Icon className="h-4 w-4 shrink-0" />
            </RailLink>
          </TooltipTrigger>
          <TooltipContent side="right">{label}</TooltipContent>
        </Tooltip>
      );
    }

    return (
      <NavLink
        key={label}
        to={path}
        end={end}
        className={cls}
      >
        <Icon className="h-4 w-4 shrink-0" />
        {label}
        {section === "changes" && workspace ? <OpenChangesCount ws={workspace} /> : null}
      </NavLink>
    );
  };

  return (
    <nav
      data-testid="app-sidebar"
      data-collapsed={collapsed ? "true" : "false"}
      className={
        drawer
          ? "flex flex-col gap-1"
          : `flex shrink-0 flex-col gap-1 overflow-y-auto border-r border-border bg-card p-3 transition-[width] duration-200 ${
              collapsed ? "w-16" : "w-56"
            }`
      }
    >
      {groups.map(({ heading, items }, groupIndex) => {
        // Icon-rail mode: no headings / no per-group collapse, just separated icons.
        if (collapsed) {
          return (
            <div key={heading} className={groupIndex > 0 ? "mt-2" : undefined}>
              {groupIndex > 0 && <hr className="my-1 border-border" />}
              {items.map(renderItem)}
            </div>
          );
        }

        const groupCollapsed = collapsedGroups.has(heading);
        return (
          <div key={heading} className={groupIndex > 0 ? "mt-2" : undefined}>
            <button
              type="button"
              onClick={() => toggleGroup(heading)}
              aria-expanded={!groupCollapsed}
              className="flex w-full items-center justify-between rounded-md px-3 py-1 text-xs font-medium uppercase tracking-wider text-muted-foreground transition-colors hover:text-foreground"
            >
              {/* `truncate`: a heading is one line in the w-56 rail (KI-225). */}
              <span className="truncate text-left">{heading}</span>
              {groupCollapsed ? (
                <ChevronRight className="h-3.5 w-3.5 shrink-0" />
              ) : (
                <ChevronDown className="h-3.5 w-3.5 shrink-0" />
              )}
            </button>
            {!groupCollapsed && items.map(renderItem)}
          </div>
        );
      })}

      {/* Toggle button pinned to bottom; none when the rail is forced. */}
      {!onToggle ? null : collapsed ? (
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              onClick={onToggle}
              aria-label="Toggle sidebar"
              className="mt-auto flex items-center justify-center rounded-md px-3 py-2 text-sm font-medium text-muted-foreground transition-colors hover:bg-accent/50 hover:text-foreground"
            >
              <PanelLeftOpen className="h-4 w-4 shrink-0" />
            </button>
          </TooltipTrigger>
          <TooltipContent side="right">Expand</TooltipContent>
        </Tooltip>
      ) : (
        <button
          onClick={onToggle}
          aria-label="Toggle sidebar"
          className="mt-auto flex items-center gap-3 rounded-md px-3 py-2 text-sm font-medium text-muted-foreground transition-colors hover:bg-accent/50 hover:text-foreground"
        >
          <PanelLeftClose className="h-4 w-4 shrink-0" />
          <span>Collapse</span>
        </button>
      )}
    </nav>
  );
}
