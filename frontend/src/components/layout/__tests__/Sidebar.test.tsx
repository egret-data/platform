/**
 * Sidebar zone tests
 *
 * Verifies the workspace sidebar renders the IA zones (Explore / Data API /
 * Manage) with their items at the right
 * `/explore/:ws/...` hrefs, and the Control Plane group at `/control-plane/...`.
 *
 * Sidebar requires:
 *   - MemoryRouter (uses useLocation + useParams)
 *   - TooltipProvider (renders Radix Tooltip in collapsed mode)
 *   - QueryClientProvider (useWorkspaceFeatures reads useMyWorkspaces)
 *   - collapsed: boolean + onToggle: () => void props
 */
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { Sidebar, pipelinesSection } from "@/components/layout/Sidebar";
import { TooltipProvider } from "@/components/ui/tooltip";
import { AuthContext } from "@/auth/useAuth";
import type { Me } from "@/api/hooks";

// Default to a platform_admin `me` so existing assertions (which expect every
// item to render) keep passing without threading permissions through every
// call site; tests that care about permission filtering pass their own `me`.
const ADMIN_ME: Me = { user_id: "1", email: "admin@example.com", platform_roles: ["platform_admin"], permissions: [] };

/**
 * `/me/workspaces` never resolves synchronously in these tests, so
 * `useWorkspaceFeatures` sees it as "still loading" (`data === undefined`) and
 * returns every feature key — matching the pre-entitlements behaviour the
 * existing assertions below assume. Tests that care about feature filtering
 * pass their own `fetchImpl` and `await waitFor(...)` for it to resolve.
 */
function renderSidebar(
  initialPath: string,
  me: Me | null = ADMIN_ME,
  fetchImpl: (input: RequestInfo | URL) => Promise<Response> = () => new Promise(() => {}),
) {
  vi.spyOn(globalThis, "fetch").mockImplementation(fetchImpl);
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  // Mount Sidebar under routes that expose the :workspace param (mirroring the
  // app), so its `base` resolves to /explore/:ws or /control-plane.
  const sidebar = <Sidebar collapsed={false} onToggle={vi.fn()} />;
  return render(
    <QueryClientProvider client={qc}>
      <AuthContext.Provider value={{ me, isLoading: false }}>
        <TooltipProvider>
          <MemoryRouter initialEntries={[initialPath]}>
            <Routes>
              <Route path="/explore/:workspace/*" element={sidebar} />
              <Route path="/pipelines/:workspace/*" element={sidebar} />
              <Route path="*" element={sidebar} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  localStorage.clear(); // groups default to expanded
});

afterEach(() => vi.restoreAllMocks());

describe("Sidebar – workspace zones", () => {
  test("renders the three zone headings", () => {
    renderSidebar("/explore/eng/sql-lab");
    expect(screen.getByText("Explore")).toBeInTheDocument();
    expect(screen.getByText("Data API")).toBeInTheDocument();
    expect(screen.getByText("Manage")).toBeInTheDocument();
    // Automate and Data Engineering each held exactly one placeholder item
    // (Workflows, Pipelines). Both were removed in W0, and Workflows came back
    // in W7a as its own group (tested below), not under either old heading.
    expect(screen.queryByText("Automate")).not.toBeInTheDocument();
    expect(screen.queryByText("Data Engineering")).not.toBeInTheDocument();
    expect(screen.queryByText("Data Governance")).not.toBeInTheDocument();
  });

  test("renders representative items from each zone", () => {
    renderSidebar("/explore/eng/sql-lab");
    for (const label of [
      "SQL Lab",
      "Endpoints",
      "Clients",
      "Activity",
      "Workspace settings",
    ]) {
      expect(screen.getByRole("link", { name: label })).toBeInTheDocument();
    }
    // Data API is a sidebar GROUP now (Endpoints/Clients/Activity), not an
    // item with its own link — there is no "Data API" link to find.
    expect(screen.queryByRole("link", { name: "Data API" })).not.toBeInTheDocument();
    // Engine connections moved into Workspace settings → Connections, so they're
    // no longer a top-level Manage item; the Manage entry is Workspace settings.
    expect(screen.queryByRole("link", { name: "Databases" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Engines" })).not.toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Workspace settings" })).toHaveAttribute(
      "href",
      "/explore/eng/settings",
    );
    // There is no Workflows group, and Pipelines is not an Explore group any more: it is its own app.
    expect(screen.queryByRole("link", { name: "Workflows" })).not.toBeInTheDocument();
    for (const label of ["Pipelines", "Pull requests", "Deploy", "Runs", "Develop", "Designs"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
  });

  /**
   * The <div> holding a group's heading toggle and its items. Asserted
   * structurally rather than by mere presence: "Alerts & Reports is somewhere
   * in the sidebar" was already true before the move, so only containment
   * inside the right group can tell the two states apart.
   */
  const groupOf = (heading: string) =>
    screen.getByRole("button", { name: new RegExp(`^${heading}$`, "i") }).parentElement;

  test("Alerts & Reports is an Explore module", () => {
    renderSidebar("/explore/eng/sql-lab");
    const link = screen.getByRole("link", { name: "Alerts & Reports" });
    expect(groupOf("Explore")).toContainElement(link);
    // Automate no longer exists as a group at all (W0 removed its only item).
    expect(screen.queryByText("Automate")).not.toBeInTheDocument();
    expect(link).toHaveAttribute("href", "/explore/eng/alerts");
    // The old Automate entry is gone, label and all.
    expect(screen.queryByRole("link", { name: "Alerts" })).not.toBeInTheDocument();
  });

  test("dropped items are gone", () => {
    renderSidebar("/explore/eng/sql-lab");
    for (const label of ["Code IDE", "Query Audit", "Data Quality"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
  });

  test("Policies moved out of Explore's Data Governance group", () => {
    renderSidebar("/explore/eng/sql-lab");
    expect(screen.queryByRole("link", { name: "Policies" })).not.toBeInTheDocument();
  });

  test("items link to /explore/:ws/<slug>", () => {
    renderSidebar("/explore/eng/sql-lab");
    expect(screen.getByRole("link", { name: "Endpoints" })).toHaveAttribute(
      "href",
      "/explore/eng/data-api/endpoints",
    );
    expect(screen.getByRole("link", { name: "Clients" })).toHaveAttribute(
      "href",
      "/explore/eng/data-api/clients",
    );
    expect(screen.getByRole("link", { name: "Activity" })).toHaveAttribute(
      "href",
      "/explore/eng/data-api/activity",
    );
    // Data Lineage is not a workspace item (it lives in the Governance app).
    expect(screen.queryByRole("link", { name: "Data Lineage" })).not.toBeInTheDocument();
  });

  test("a group heading collapses/expands its items", async () => {
    const user = userEvent.setup();
    renderSidebar("/explore/eng/sql-lab");
    // 'Data API' starts expanded → its three items are visible.
    expect(screen.getByRole("link", { name: "Endpoints" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^Data API$/i }));
    expect(screen.queryByRole("link", { name: "Endpoints" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Clients" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Activity" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^Data API$/i }));
    expect(screen.getByRole("link", { name: "Endpoints" })).toBeInTheDocument();
  });

  test("Data API sits right after Explore and before Manage", () => {
    renderSidebar("/explore/eng/sql-lab");
    const dataApiHeading = screen.getByRole("button", { name: /^Data API$/i });
    const exploreHeading = screen.getByText("Explore");
    const manageHeading = screen.getByRole("button", { name: /^Manage$/i });
    expect(
      exploreHeading.compareDocumentPosition(dataApiHeading) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      dataApiHeading.compareDocumentPosition(manageHeading) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  // The whole Data API group is gated on the `data_api` workspace
  // entitlement — every item in it carries `feature: "data_api"`, so with the
  // feature off the group filters down to zero items and the heading itself
  // (per the generic group-drop rule tested elsewhere in this file) is
  // dropped too, not just its items.
  test("hides the entire Data API group when the workspace lacks the entitlement", async () => {
    const wsResponse = (features: string[]) =>
      Promise.resolve(
        new Response(
          JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features }]),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
      );
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () =>
      wsResponse(["sql_lab", "datasets", "charts", "dashboards", "apps"]),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: "Endpoints" })).not.toBeInTheDocument());
    expect(screen.queryByRole("link", { name: "Clients" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Activity" })).not.toBeInTheDocument();
    expect(screen.queryByText("Data API")).not.toBeInTheDocument();
    // Unaffected groups still render.
    expect(screen.getByRole("link", { name: "SQL Lab" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Workspace settings" })).toBeInTheDocument();
  });
});

// KI-231: an entry the reader cannot open is left out, on the server's word.
// `/me/workspaces` → `permissions` is the PDP's answer for each page-gating
// permission; a viewer holds none of them.
describe("Sidebar – workspace permissions", () => {
  const ALL = ["sql_lab", "datasets", "charts", "dashboards", "apps", "alerts", "data_api", "workflows"];
  const VIEWER: Me = { user_id: "2", email: "viewer@example.com", platform_roles: [], permissions: [] };
  const workspaces = (body: unknown) => () =>
    Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));
  const GATED = ["Endpoints", "Clients", "Activity"];

  test("a viewer holding no page permission sees no Data API entry", async () => {
    renderSidebar(
      "/explore/eng/datasets",
      VIEWER,
      workspaces([{ id: "1", slug: "eng", name: "Engineering", features: ALL, permissions: [] }]),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: "Endpoints" })).not.toBeInTheDocument());
    for (const label of GATED) expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    expect(screen.queryByText("Data API")).not.toBeInTheDocument();
    expect(screen.queryByText("Workflows")).not.toBeInTheDocument();
    // What a viewer can open stays.
    expect(screen.getByRole("link", { name: "Datasets" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Workspace settings" })).toHaveAttribute("href", "/explore/eng/settings");
  });

  test("each entry follows its own permission", async () => {
    renderSidebar(
      "/explore/eng/datasets",
      VIEWER,
      workspaces([
        { id: "1", slug: "eng", name: "Engineering", features: ALL, permissions: ["data_api_endpoint:read"] },
      ]),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: "Clients" })).not.toBeInTheDocument());
    expect(screen.getByRole("link", { name: "Endpoints" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Activity" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Flows" })).not.toBeInTheDocument();
  });

  test("the permissions of THIS workspace decide, not another's", async () => {
    renderSidebar(
      "/explore/eng/datasets",
      VIEWER,
      workspaces([
        { id: "0", slug: "ops", name: "Ops", features: ALL, permissions: ["workflow:read"] },
        { id: "1", slug: "eng", name: "Engineering", features: ALL, permissions: [] },
      ]),
    );
    await waitFor(() => expect(screen.queryByRole("link", { name: "Flows" })).not.toBeInTheDocument());
  });

  test("a server that sends no permissions hides nothing", async () => {
    renderSidebar(
      "/explore/eng/datasets",
      VIEWER,
      workspaces([{ id: "1", slug: "eng", name: "Engineering", features: ALL }]),
    );
    await waitFor(() => expect(screen.getByRole("link", { name: "Datasets" })).toBeInTheDocument());
    for (const label of GATED) expect(screen.getByRole("link", { name: label })).toBeInTheDocument();
  });

  test("a workspace the reader is not a member of gets no sidebar (its refusal page)", async () => {
    renderSidebar(
      "/explore/other/datasets",
      VIEWER,
      workspaces([{ id: "1", slug: "eng", name: "Engineering", features: ALL, permissions: [] }]),
    );
    await waitFor(() => expect(screen.queryByTestId("app-sidebar")).not.toBeInTheDocument());
  });
});

// KI-181: a workspace reached only through a shared app opens Apps and nothing else.
describe("Sidebar – share-only workspace", () => {
  const ALL = ["sql_lab", "datasets", "charts", "dashboards", "apps", "alerts", "data_api", "workflows"];
  const GUEST: Me = { user_id: "3", email: "guest@example.com", platform_roles: [], permissions: [] };
  const workspaces = (body: unknown) => () =>
    Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));

  test("shows Apps only: no other module, Data API, Workflows or Workspace settings", async () => {
    renderSidebar(
      "/explore/partner/apps",
      GUEST,
      workspaces([{ id: "1", slug: "partner", name: "Partner", features: ALL, permissions: [], access: "shared" }]),
    );
    // Until the list loads every module shows (optimistic), so wait for the restriction to land.
    await waitFor(() => expect(screen.queryByRole("link", { name: "Datasets" })).not.toBeInTheDocument());
    expect(screen.getByRole("link", { name: "Apps" })).toHaveAttribute("href", "/explore/partner/apps");
    for (const label of ["Datasets", "Dashboards", "Charts", "SQL Lab", "Endpoints", "Workspace settings"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
    expect(screen.queryByText("Data API")).not.toBeInTheDocument();
    expect(screen.queryByText("Workflows")).not.toBeInTheDocument();
  });

  test("a member of the same shape keeps the full nav", async () => {
    renderSidebar(
      "/explore/eng/apps",
      GUEST,
      workspaces([{ id: "1", slug: "eng", name: "Eng", features: ALL, permissions: [], access: "member" }]),
    );
    expect(await screen.findByRole("link", { name: "Datasets" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Apps" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Workspace settings" })).toBeInTheDocument();
  });
});

describe("Sidebar – Infrastructure group", () => {
  test("renders the Infrastructure items (Workspaces, Engines, Catalogs, Storage, Secrets)", () => {
    renderSidebar("/control-plane/workspaces");
    expect(screen.getByText("Infrastructure")).toBeInTheDocument();

    expect(screen.getByRole("link", { name: "Workspaces" })).toHaveAttribute(
      "href",
      "/control-plane/workspaces",
    );
    expect(screen.getByRole("link", { name: "Engines" })).toHaveAttribute(
      "href",
      "/control-plane/engines",
    );
    // SP3c-2 (Task 8): the Warehouses entry is gone — its five tabs moved onto
    // CatalogDetail in SP3c-1, and `/control-plane/warehouses/:id` survives
    // only as an unlisted compatibility redirect. Catalogs takes its path
    // from `slug("Catalogs")`, no explicit `to`.
    expect(screen.getByRole("link", { name: "Catalogs" })).toHaveAttribute(
      "href",
      "/control-plane/catalogs",
    );
    expect(screen.queryByRole("link", { name: "Warehouses" })).not.toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Storage" })).toHaveAttribute(
      "href",
      "/control-plane/storage",
    );
    expect(screen.getByRole("link", { name: "Secrets" })).toHaveAttribute(
      "href",
      "/control-plane/secrets",
    );
    // Dropped from the Control Plane.
    for (const gone of ["Resources", "Monitoring", "Platform Policies"]) {
      expect(screen.queryByRole("link", { name: gone })).not.toBeInTheDocument();
    }
  });

  test("Catalogs sits between Engines and Storage", () => {
    renderSidebar("/control-plane/workspaces");
    const engines = screen.getByRole("link", { name: "Engines" });
    const catalogs = screen.getByRole("link", { name: "Catalogs" });
    const storage = screen.getByRole("link", { name: "Storage" });
    expect(engines.compareDocumentPosition(catalogs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(catalogs.compareDocumentPosition(storage) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  // The other half of SP3c D3's lock-out guard: `catalog_registry:read` must
  // both admit the user to Control Plane (see appAccess.test.ts) and unlock a
  // section once they are in — a user admitted to an app with an empty sidebar
  // is locked out just as effectively.
  test("a catalog_registry:read-only user sees Catalogs, no other Infrastructure item", () => {
    renderSidebar("/control-plane/catalogs", {
      user_id: "9",
      email: "catalogs@example.com",
      platform_roles: [],
      permissions: ["catalog_registry:read"],
    });
    expect(screen.getByRole("link", { name: "Catalogs" })).toHaveAttribute(
      "href",
      "/control-plane/catalogs",
    );
    for (const gone of ["Warehouses", "Engines", "Storage", "Secrets", "Workspaces"]) {
      expect(screen.queryByRole("link", { name: gone })).not.toBeInTheDocument();
    }
  });
});

/**
 * The `Access` heading belongs to `CONTROL_PLANE_GROUPS`, and `groups` is a
 * hard either/or on the app (`appForPath`) — permission groups OR Explore
 * groups, never both. So on an Explore route there is no `Access` heading at all, for anyone,
 * admin included.
 *
 * This is asserted because its ABSENCE was load-bearing and nobody had written
 * it down. Every existing `Access` assertion in this file renders
 * `/control-plane/...`; nothing said what an Explore route shows. A Data API
 * doc comment and a `ui-conventions` §3.9 bullet were both written on the
 * belief that a reader on `/explore/:ws/data-api/clients/new` could see an
 * `Access` sidebar group and confuse it with an endpoint's Access TAB. They
 * cannot — the tab needs disambiguating from nothing, it needs a PATH, which
 * is a different argument for the same wording. Both were corrected against
 * this test.
 */
describe("Sidebar – no Access heading on an Explore route", () => {
  test("an Explore route renders the Explore groups and no control-plane Access group", () => {
    renderSidebar("/explore/eng/data-api/clients");

    // The positive half first: this really is the Explore sidebar, so an empty
    // render cannot satisfy the negative below.
    expect(screen.getByText("Data API")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Clients" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Endpoints" })).toBeInTheDocument();

    // By identity over the whole rendered sidebar, not `queryByText("Access")`
    // — an exact-text query would miss a heading spelled "Access control" and
    // report the absence this comment depends on.
    expect(screen.queryByText(/access/i)).not.toBeInTheDocument();
  });
});

describe("Sidebar – Identity + Access groups", () => {
  test("renders Users, Groups, Roles, Permissions at their /control-plane routes", () => {
    renderSidebar("/control-plane/workspaces");
    // The old flat "Access control" group is split into a mental-model IA.
    expect(screen.getByText("Identity")).toBeInTheDocument();
    expect(screen.getByText("Access")).toBeInTheDocument();

    expect(screen.getByRole("link", { name: "Users" })).toHaveAttribute(
      "href",
      "/control-plane/users",
    );
    expect(screen.getByRole("link", { name: "Access overview" })).toHaveAttribute(
      "href",
      "/control-plane/access-overview",
    );
    expect(screen.getByRole("link", { name: "Access Explorer" })).toHaveAttribute(
      "href",
      "/control-plane/access-explorer",
    );
    expect(screen.getByRole("link", { name: "Groups" })).toHaveAttribute(
      "href",
      "/control-plane/groups",
    );
    expect(screen.getByRole("link", { name: "Roles" })).toHaveAttribute(
      "href",
      "/control-plane/roles",
    );
    expect(screen.getByRole("link", { name: "Permissions" })).toHaveAttribute(
      "href",
      "/control-plane/permissions",
    );
  });

  test("Overview leads the Control Plane, ahead of the Identity group", () => {
    renderSidebar("/control-plane/workspaces");
    const overview = screen.getByRole("link", { name: "Access overview" });
    const users = screen.getByRole("link", { name: "Users" });
    // Overview is its own top zone and must precede the Identity group's Users.
    expect(overview.compareDocumentPosition(users) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });
});

describe("Sidebar – Control Plane System group", () => {
  test("Audit log sits under System and the governance items are gone from the Control Plane", () => {
    renderSidebar("/control-plane/workspaces");
    const auditLog = screen.getByRole("link", { name: "Audit log" });
    // Audit log has no `perm` → platform_admin-only, slugified to `audit-log`.
    expect(auditLog).toHaveAttribute("href", "/control-plane/audit-log");
    expect(screen.getByRole("button", { name: /^System$/i }).parentElement).toContainElement(auditLog);

    // The link above proves this is the Control Plane sidebar, so these absences mean something.
    for (const moved of ["Policies", "Classifications", "Data Lineage"]) {
      expect(screen.queryByRole("link", { name: moved })).not.toBeInTheDocument();
    }
    expect(screen.queryByText(/data governance/i)).not.toBeInTheDocument();
  });
});

describe("Sidebar – Governance app", () => {
  const groupOf = (heading: string) =>
    screen.getByRole("button", { name: new RegExp(`^${heading}$`, "i") }).parentElement;

  // KI-225: one group, not a group per page. Each page used to sit alone in a
  // group of its own name, with its own chevron, and the first heading
  // ("Governance overview") wrapped in the 224px rail.
  test("one Governance group holds every item, at /governance routes; no one-item group", () => {
    renderSidebar("/governance/engines");
    const headings = within(screen.getByTestId("app-sidebar"))
      .getAllByRole("button", { expanded: true })
      .map((b) => b.textContent);
    expect(headings).toEqual(["Governance"]);
    const group = groupOf("Governance")!;
    expect(within(group).getAllByRole("link")).toHaveLength(7);
    expect(within(group).getByRole("link", { name: "Engine & policy" })).toHaveAttribute("href", "/governance/engines");
    expect(within(group).getByRole("link", { name: "Classifications" })).toHaveAttribute("href", "/governance/classifications");
    expect(within(group).getByRole("link", { name: "Data Lineage" })).toHaveAttribute("href", "/governance/data-lineage");
    expect(screen.queryByRole("link", { name: "Policies" })).not.toBeInTheDocument();
  });

  // #4a EP3: "Engine & policy" is the last item.
  test("Engine & policy is the last item and links to /governance/engines", () => {
    renderSidebar("/governance");
    const links = within(screen.getByTestId("app-sidebar")).getAllByRole("link");
    expect(links[links.length - 1]).toHaveTextContent("Engine & policy");
    expect(links[links.length - 1]).toHaveAttribute("href", "/governance/engines");
  });

  test("Engine & policy shows for a user holding only policy:read, and not for tag:read alone", () => {
    renderSidebar("/governance", { user_id: "10", email: "p@example.com", platform_roles: [], permissions: ["policy:read"] });
    expect(screen.getByRole("link", { name: "Engine & policy" })).toHaveAttribute("href", "/governance/engines");
    cleanup();
    renderSidebar("/governance", { user_id: "11", email: "t@example.com", platform_roles: [], permissions: ["tag:read"] });
    expect(screen.queryByRole("link", { name: "Engine & policy" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Engine & policy$/i })).not.toBeInTheDocument();
  });

  test("Engine & policy is the current page on an engine page", () => {
    renderSidebar("/governance/engines/e1?tab=plugin");
    expect(screen.getByRole("link", { name: "Engine & policy" })).toHaveAttribute("aria-current", "page");
  });

  // #2 P8: Data permissions, Mask & filter rules and Explain access are gone.
  // #3 O11: the Overview goes first.
  test("Overview comes first, then Data, People & groups and the existing items (#3 O11, #2 P2, P8)", () => {
    renderSidebar("/governance/data");
    const labels = within(screen.getByTestId("app-sidebar"))
      .getAllByRole("link")
      .map((a) => a.textContent);
    expect(labels).toEqual([
      "Overview",
      "Data",
      "People & groups",
      "Service accounts",
      "Classifications",
      "Data Lineage",
      "Engine & policy",
    ]);
    expect(screen.getByRole("link", { name: "Data" })).toHaveAttribute("href", "/governance/data");
    expect(screen.getByRole("link", { name: "People & groups" })).toHaveAttribute("href", "/governance/people");
  });

  test("Overview is the first item and links to the index", () => {
    renderSidebar("/governance");
    const links = within(screen.getByTestId("app-sidebar")).getAllByRole("link");
    expect(links[0]).toHaveTextContent("Overview");
    expect(links[0]).toHaveAttribute("href", "/governance");
  });

  test("Overview is the current page on /governance and not on /governance/data", () => {
    renderSidebar("/governance");
    expect(screen.getByRole("link", { name: "Overview" })).toHaveAttribute("aria-current", "page");
    cleanup();
    renderSidebar("/governance/data");
    expect(screen.getByRole("link", { name: "Overview" })).not.toHaveAttribute("aria-current");
    expect(screen.getByRole("link", { name: "Data" })).toHaveAttribute("aria-current", "page");
  });

  test.each([["policy:read"], ["tag:read"]])("Overview shows for a user holding only %s", (perm) => {
    renderSidebar("/governance", { user_id: "9", email: "o@example.com", platform_roles: [], permissions: [perm] });
    expect(screen.getByRole("link", { name: "Overview" })).toHaveAttribute("href", "/governance");
  });

  test("no group heading of one app equals a heading of another (collapsed state is one key)", () => {
    const headingsAt = (path: string) => {
      renderSidebar(path);
      const hs = within(screen.getByTestId("app-sidebar"))
        .getAllByRole("button", { expanded: true })
        .map((b) => b.textContent ?? "");
      cleanup();
      return hs;
    };
    const governance = headingsAt("/governance");
    const controlPlane = headingsAt("/control-plane/workspaces");
    const explore = headingsAt("/explore/ws1/sql");
    const pipelines = headingsAt("/pipelines/eng");
    expect(governance).toEqual(["Governance"]);
    expect(controlPlane).toContain("Overview");
    expect(pipelines[0]).toBe("Plan");
    for (const [a, b] of [
      [governance, controlPlane],
      [governance, explore],
      [controlPlane, explore],
      [pipelines, governance],
      [pipelines, controlPlane],
      [pipelines, explore],
    ]) {
      expect(a.filter((h) => b.includes(h))).toEqual([]);
    }
  });

  test("People & groups is gated policy:read: a tag:read steward does not see it", () => {
    renderSidebar("/governance/data", { user_id: "7", email: "t@example.com", platform_roles: [], permissions: ["tag:read"] });
    expect(screen.queryByRole("link", { name: "People & groups" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^People & groups$/i })).not.toBeInTheDocument();
  });

  test("People & groups shows for a user holding only policy:read", () => {
    renderSidebar("/governance/data", { user_id: "8", email: "p@example.com", platform_roles: [], permissions: ["policy:read"] });
    expect(screen.getByRole("link", { name: "People & groups" })).toHaveAttribute("href", "/governance/people");
  });

  test.each([["policy:read"], ["tag:read"]])("Data shows for a user holding only %s", (perm) => {
    renderSidebar("/governance/data", { user_id: "6", email: "one@example.com", platform_roles: [], permissions: [perm] });
    expect(screen.getByRole("link", { name: "Data" })).toHaveAttribute("href", "/governance/data");
  });

  test.each([["policy:read"], ["tag:read"]])("Data Lineage shows for a user holding only %s", (perm) => {
    renderSidebar("/governance/data", { user_id: "6", email: "one@example.com", platform_roles: [], permissions: [perm] });
    expect(screen.getByRole("link", { name: "Data Lineage" })).toHaveAttribute("href", "/governance/data-lineage");
  });

  test("Data Lineage is hidden from a user holding neither governance read permission", () => {
    renderSidebar("/governance/data", { user_id: "7", email: "none@example.com", platform_roles: [], permissions: ["user:read"] });
    expect(screen.queryByRole("link", { name: "Data Lineage" })).not.toBeInTheDocument();
  });

  test("Data Lineage shows for a platform admin", () => {
    renderSidebar("/governance/data", { user_id: "8", email: "admin@example.com", platform_roles: ["platform_admin"], permissions: [] });
    expect(screen.getByRole("link", { name: "Data Lineage" })).toBeInTheDocument();
  });

  test("renders neither Control Plane nor Explore items", () => {
    renderSidebar("/governance/classifications");
    expect(screen.getByRole("link", { name: "Classifications" })).toBeInTheDocument();
    for (const label of ["Engines", "Users", "Audit log", "Workspaces", "SQL Lab", "Workspace settings"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
  });

  test("a tag-only user sees Data and Classifications and nothing else", () => {
    renderSidebar("/governance/classifications", {
      user_id: "4",
      email: "tags@example.com",
      platform_roles: [],
      permissions: ["tag:read"],
    });
    expect(screen.getByRole("link", { name: "Classifications" })).toHaveAttribute(
      "href",
      "/governance/classifications",
    );
    expect(screen.getByRole("link", { name: "Data" })).toHaveAttribute("href", "/governance/data");
    expect(screen.queryByRole("link", { name: "Engine & policy" })).not.toBeInTheDocument();
    // Data Lineage shares Data's gate (`policy:read` or `tag:read`).
    expect(screen.getByRole("link", { name: "Data Lineage" })).toHaveAttribute("href", "/governance/data-lineage");
    // Groups left with no visible items are dropped, heading included.
    expect(screen.queryByRole("button", { name: /^Engine & policy$/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Lineage$/i })).not.toBeInTheDocument();
  });

  test("a policy-only user sees Engine & policy and not Classifications", () => {
    renderSidebar("/governance/engines", {
      user_id: "5",
      email: "policies@example.com",
      platform_roles: [],
      permissions: ["policy:read"],
    });
    expect(screen.getByRole("link", { name: "Engine & policy" })).toHaveAttribute("href", "/governance/engines");
    expect(screen.queryByRole("link", { name: "Classifications" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Classification$/i })).not.toBeInTheDocument();
  });
});

describe("Sidebar – permission-based filtering", () => {
  test("a scoped (non platform_admin) user with only engine:read sees Engines and nothing gated elsewhere", () => {
    renderSidebar("/control-plane/engines", {
      user_id: "2",
      email: "scoped@example.com",
      platform_roles: [],
      permissions: ["engine:read"],
    });

    expect(screen.getByRole("link", { name: "Engines" })).toBeInTheDocument();
    for (const label of ["Users", "Roles", "Workspaces", "Secrets", "Audit log"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }

    // Groups with no visible items are dropped entirely, heading included.
    expect(screen.queryByText("Identity")).not.toBeInTheDocument();
    expect(screen.queryByText("Access")).not.toBeInTheDocument();
    // System holds only the admin-only Audit log.
    expect(screen.queryByText("System")).not.toBeInTheDocument();
    expect(screen.getByText("Infrastructure")).toBeInTheDocument();
  });

  test("a platform_admin sees every Control Plane item regardless of permissions", () => {
    renderSidebar("/control-plane/workspaces", {
      user_id: "3",
      email: "admin2@example.com",
      platform_roles: ["platform_admin"],
      permissions: [],
    });

    for (const label of [
      "Access overview",
      "Users",
      "Groups",
      "Roles",
      "Access Explorer",
      "Permissions",
      "Workspaces",
      "Engines",
      "Storage",
      "Secrets",
      "Audit log",
    ]) {
      expect(screen.getByRole("link", { name: label })).toBeInTheDocument();
    }
  });
});

describe("Sidebar – no Workflows group (P4.4)", () => {
  const wsResponse = (features: string[]) =>
    Promise.resolve(
      new Response(
        JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features }]),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );

  test("the old engine screens are not in the sidebar, even with the workflows entitlement", async () => {
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () => wsResponse(["sql_lab", "workflows", "dbt"]));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Datasets" })).not.toBeInTheDocument());
    for (const name of ["Flows", "Executions", "Namespaces", "Triggers"]) {
      expect(screen.queryByRole("link", { name: name })).not.toBeInTheDocument();
    }
    expect(screen.queryByRole("button", { name: /^Workflows$/i })).not.toBeInTheDocument();
  });

  test("Pipelines needs the dbt entitlement, not workflows", async () => {
    renderSidebar("/pipelines/eng", ADMIN_ME, () => wsResponse(["sql_lab", "workflows"]));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Runs" })).not.toBeInTheDocument());
    expect(screen.queryByRole("link", { name: "Pipelines" })).not.toBeInTheDocument();
  });

  test("Explore never shows the Pipelines items, even with dbt", async () => {
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () => wsResponse(["sql_lab", "dbt"]));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Datasets" })).not.toBeInTheDocument());
    expect(screen.queryByRole("link", { name: "Pipelines" })).not.toBeInTheDocument();
  });

  test("Pipelines shows with dbt and links to the list", async () => {
    renderSidebar("/pipelines/eng", ADMIN_ME, () => wsResponse(["dbt"]));
    await waitFor(() => expect(screen.getByRole("link", { name: "Pipelines" })).toHaveAttribute("href", "/pipelines/eng"));
  });
});

describe("Sidebar – workspace feature entitlements", () => {
  const wsResponse = (features: string[]) =>
    Promise.resolve(
      new Response(
        JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features }]),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );

  test("while /me/workspaces is still loading, every Explore item shows (no flash)", () => {
    // fetchImpl never resolves — the query stays pending for the whole test.
    renderSidebar("/explore/eng/sql-lab");
    for (const label of [
      "SQL Lab",
      "Datasets",
      "Charts",
      "Dashboards",
      "Apps",
      "Alerts & Reports",
    ]) {
      expect(screen.getByRole("link", { name: label })).toBeInTheDocument();
    }
  });

  test("hides Alerts & Reports when the workspace lacks the alerts entitlement", async () => {
    // The failure mode this pins: a frontend-only move leaves `alerts` out of
    // the BACKEND feature catalog, so `/me/workspaces` never lists the key and
    // the item is filtered out of a workspace that should have it.
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () =>
      wsResponse(["sql_lab", "datasets", "charts", "dashboards", "apps"]),
    );
    await waitFor(() =>
      expect(screen.queryByRole("link", { name: "Alerts & Reports" })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("link", { name: "Apps" })).toBeInTheDocument();
  });

  test("shows Alerts & Reports when the workspace has the alerts entitlement", async () => {
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () => wsResponse(["alerts"]));
    // Wait on SQL Lab DISAPPEARING, not on Alerts appearing: the optimistic
    // loading state returns every key, so "Alerts is present" is already true
    // before the fetch resolves and would pass without proving anything.
    await waitFor(() =>
      expect(screen.queryByRole("link", { name: "SQL Lab" })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("link", { name: "Alerts & Reports" })).toBeInTheDocument();
  });

  test("hides a disabled item once the workspace's features load", async () => {
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () => wsResponse(["sql_lab", "datasets", "charts", "dashboards"]));
    await waitFor(() =>
      expect(screen.queryByRole("link", { name: "Apps" })).not.toBeInTheDocument(),
    );
    for (const label of ["SQL Lab", "Datasets", "Charts", "Dashboards"]) {
      expect(screen.getByRole("link", { name: label })).toBeInTheDocument();
    }
  });

  test("drops the Explore group entirely when every module is disabled", async () => {
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () => wsResponse([]));
    await waitFor(() => expect(screen.queryByText("Explore")).not.toBeInTheDocument());
    for (const label of [
      "SQL Lab",
      "Datasets",
      "Charts",
      "Dashboards",
      "Apps",
      "Alerts & Reports",
    ]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
    // Unaffected groups (no `feature` on their items) still render.
    expect(screen.getByText("Manage")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Workspace settings" })).toBeInTheDocument();
  });

  test("applies even to a platform_admin — entitlements have no bypass", async () => {
    renderSidebar("/explore/eng/sql-lab", ADMIN_ME, () => wsResponse(["sql_lab"]));
    await waitFor(() =>
      expect(screen.queryByRole("link", { name: "Apps" })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("link", { name: "SQL Lab" })).toBeInTheDocument();
  });
});

describe("Sidebar – Pipelines app", () => {
  const LABELS = ["Home", "Develop", "Pull requests", "Deploy", "Pipelines", "Runs", "Health", "Assets & catalog", "Connections", "Settings"];
  const current = () => LABELS.filter((l) => screen.getByRole("link", { name: l }).className.split(" ").includes("bg-accent"));

  it("has three groups in the flow order, each item under /pipelines/:ws", () => {
    renderSidebar("/pipelines/eng");
    const headings = screen.getAllByRole("button", { expanded: true }).map((b) => b.textContent);
    expect(headings.filter((h) => ["Build", "Operate", "Setup"].includes(h ?? ""))).toEqual(["Build", "Operate", "Setup"]);
    expect(headings[0]).toBe("Plan");
    expect(headings.indexOf("Pipelines")).toBeGreaterThan(0);
    expect(headings.indexOf("Build")).toBeGreaterThan(headings.indexOf("Pipelines"));
    const hrefs = LABELS.map((l) => screen.getByRole("link", { name: l }).getAttribute("href"));
    expect(hrefs).toEqual([
      "/pipelines/eng/home",
      "/pipelines/eng/projects",
      "/pipelines/eng/changes",
      "/pipelines/eng/deploy",
      "/pipelines/eng",
      "/pipelines/eng/runs",
      "/pipelines/eng/health",
      "/pipelines/eng/catalog",
      "/pipelines/eng/connections",
      "/pipelines/eng/settings",
    ]);
    // Order in the DOM: Plan (Pull requests), then Home, Build (Develop, Deploy), Operate, Setup.
    const text = screen.getByTestId("app-sidebar").textContent ?? "";
    expect(text.indexOf("Pull requests")).toBeLessThan(text.indexOf("Home"));
    expect(text.indexOf("Home")).toBeLessThan(text.indexOf("Develop"));
    expect(text.indexOf("Develop")).toBeLessThan(text.indexOf("Deploy"));
    expect(text.indexOf("Deploy")).toBeLessThan(text.indexOf("Operate"));
    expect(text.indexOf("Operate")).toBeLessThan(text.indexOf("Setup"));
  });

  const groupOf = (heading: string) =>
    screen.getByRole("button", { name: new RegExp(`^${heading}$`, "i") }).parentElement!;

  const planningFetch =
    (options: { plan?: number; ws?: { features: string[]; permissions: string[] } } = {}) =>
    (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/me/workspaces") && options.ws) {
        return Promise.resolve(
          new Response(
            JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", ...options.ws }]),
            { status: 200, headers: { "content-type": "application/json" } },
          ),
        );
      }
      if (url.includes("/dbt/plan/issues")) {
        const status = options.plan ?? 200;
        return Promise.resolve(
          new Response(
            JSON.stringify(
              status === 200
                ? { items: [], open: 0, closed: 0, next_cursor: null }
                : { error: "not implemented", code: "not_implemented" },
            ),
            { status, headers: { "content-type": "application/json" } },
          ),
        );
      }
      return new Promise<Response>(() => {});
    };

  it("leads with Plan: Issues, Pull requests, Projects and Milestones; Build keeps no Pull requests", async () => {
    renderSidebar("/pipelines/eng", ADMIN_ME, planningFetch());
    const plan = groupOf("Plan");
    for (const [label, href] of [
      ["Issues", "/pipelines/eng/issues"],
      ["Pull requests", "/pipelines/eng/changes"],
      ["Projects", "/pipelines/eng/board"],
      ["Milestones", "/pipelines/eng/milestones"],
    ] as const) {
      await waitFor(() =>
        expect(within(plan).getByRole("link", { name: label })).toHaveAttribute("href", href),
      );
    }
    const order = ["Issues", "Pull requests", "Projects", "Milestones"].map((label) =>
      plan.textContent!.indexOf(label),
    );
    expect([...order].sort((a, b) => a - b)).toEqual(order);
    const build = groupOf("Build");
    expect(within(build).queryByRole("link", { name: "Pull requests" })).not.toBeInTheDocument();
    expect(within(build).getByRole("link", { name: "Develop" })).toBeInTheDocument();
  });

  it("without dbt:plan:read only Pull requests is left in Plan", async () => {
    renderSidebar(
      "/pipelines/eng",
      ADMIN_ME,
      planningFetch({ ws: { features: ["dbt"], permissions: ["dbt:read", "dbt:cr:read"] } }),
    );
    await waitFor(() =>
      expect(screen.getByRole("link", { name: "Pull requests" })).toHaveAttribute("href", "/pipelines/eng/changes"),
    );
    const plan = groupOf("Plan");
    expect(within(plan).getByRole("link", { name: "Pull requests" })).toBeInTheDocument();
    for (const label of ["Issues", "Projects", "Milestones"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
  });

  it.each([501, 404, 503])("shows only Pull requests in Plan when the planning API answers %i", async (status) => {
    renderSidebar("/pipelines/eng", ADMIN_ME, planningFetch({ plan: status }));
    await new Promise((r) => setTimeout(r, 30));
    const plan = groupOf("Plan");
    expect(within(plan).getByRole("link", { name: "Pull requests" })).toBeInTheDocument();
    for (const label of ["Issues", "Projects", "Milestones"]) {
      expect(screen.queryByRole("link", { name: label })).not.toBeInTheDocument();
    }
  });

  it("without dbt:cr:read Pull requests is left out; with no plan permission either the group is gone", async () => {
    renderSidebar(
      "/pipelines/eng",
      ADMIN_ME,
      planningFetch({ ws: { features: ["dbt"], permissions: ["dbt:read", "dbt:plan:read"] } }),
    );
    await waitFor(() =>
      expect(screen.getByRole("link", { name: "Issues" })).toHaveAttribute("href", "/pipelines/eng/issues"),
    );
    expect(screen.queryByRole("link", { name: "Pull requests" })).not.toBeInTheDocument();
    expect(within(groupOf("Plan")).getByRole("link", { name: "Projects" })).toBeInTheDocument();
    expect(within(groupOf("Plan")).getByRole("link", { name: "Milestones" })).toBeInTheDocument();
    cleanup();
    renderSidebar(
      "/pipelines/eng",
      ADMIN_ME,
      planningFetch({ plan: 501, ws: { features: ["dbt"], permissions: ["dbt:read", "dbt:plan:read"] } }),
    );
    await new Promise((r) => setTimeout(r, 30));
    expect(screen.queryByRole("button", { name: /^Plan$/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Pull requests" })).not.toBeInTheDocument();
  });

  it("lights Plan items on their own pages", async () => {
    renderSidebar("/pipelines/eng/issues/EG-9", ADMIN_ME, planningFetch());
    await waitFor(() =>
      expect(screen.getByRole("link", { name: "Issues" })).toHaveAttribute("href", "/pipelines/eng/issues"),
    );
    expect(screen.getByRole("link", { name: "Issues" }).className.split(" ")).toContain("bg-accent");
    expect(screen.getByRole("link", { name: "Pull requests" }).className.split(" ")).not.toContain("bg-accent");
    cleanup();
    renderSidebar("/pipelines/eng/board", ADMIN_ME, planningFetch());
    await waitFor(() =>
      expect(screen.getByRole("link", { name: "Projects" })).toHaveAttribute("href", "/pipelines/eng/board"),
    );
    expect(screen.getByRole("link", { name: "Projects" }).className.split(" ")).toContain("bg-accent");
    expect(screen.getByRole("link", { name: "Issues" }).className.split(" ")).not.toContain("bg-accent");
  });

  it("lists Designs disabled with its reason, never a link", () => {
    renderSidebar("/pipelines/eng");
    const designs = screen.getByText("Designs").closest("[aria-disabled]");
    expect(designs).toHaveAttribute("aria-disabled", "true");
  });

  const designsFetch = (status: number) => (input: RequestInfo | URL) =>
    String(input).includes("/dbt/designs")
      ? Promise.resolve(new Response(JSON.stringify({ items: [], next_cursor: null, counts: {} }), { status, headers: { "Content-Type": "application/json" } }))
      : new Promise<Response>(() => {});

  it("turns Designs into a link to /designs once the Designs API answers", async () => {
    renderSidebar("/pipelines/eng", ADMIN_ME, designsFetch(200));
    await waitFor(() => expect(screen.getByText("Designs").closest("a")).toHaveAttribute("href", "/pipelines/eng/designs"));
    expect(screen.getByText("Designs").closest("[aria-disabled]")).toBeNull();
  });

  it.each([404, 503])("keeps Designs disabled when the Designs API answers %i", async (status) => {
    renderSidebar("/pipelines/eng", ADMIN_ME, designsFetch(status));
    await new Promise((r) => setTimeout(r, 30));
    expect(screen.getByText("Designs").closest("a")).toBeNull();
    expect(screen.getByText("Designs").closest("[aria-disabled]")).toHaveAttribute("aria-disabled", "true");
  });

  it("lights Designs on /designs and on a design page", () => {
    expect(pipelinesSection("/pipelines/eng/designs", "/pipelines/eng")).toBe("designs");
    expect(pipelinesSection("/pipelines/eng/designs/p1/orders", "/pipelines/eng")).toBe("designs");
  });

  it.each([
    ["/pipelines/eng", ["Pipelines"]],
    ["/pipelines/eng/home", ["Home"]],
    ["/pipelines/eng/projects", ["Develop"]],
    ["/pipelines/eng/projects/p1/studio", ["Develop"]],
    ["/pipelines/eng/deploy", ["Deploy"]],
    ["/pipelines/eng/changes", ["Pull requests"]],
    ["/pipelines/eng/changes/p1/12", ["Pull requests"]],
    ["/pipelines/eng/deploy/p1/deployments/d1", ["Deploy"]],
    ["/pipelines/eng/runs", ["Runs"]],
    ["/pipelines/eng/runs/p1/r1", ["Runs"]],
    ["/pipelines/eng/health", ["Health"]],
    ["/pipelines/eng/catalog/p1/model.shop.orders", ["Assets & catalog"]],
    ["/pipelines/eng/connections", ["Connections"]],
    ["/pipelines/eng/settings", ["Settings"]],
    ["/pipelines/eng/p1/nightly", ["Pipelines"]],
    ["/pipelines/eng/p1/nightly/edit", ["Pipelines"]],
    ["/pipelines/eng/backfills/p1/b1", ["Pipelines"]],
  ])("%s lights %j", (path, expected) => {
    renderSidebar(path);
    expect(current()).toEqual(expected);
  });

  it("matches the section from the path alone", () => {
    const base = "/pipelines/eng";
    expect(pipelinesSection(`${base}/runs/p1/r1`, base)).toBe("runs");
    expect(pipelinesSection(`${base}/projects/p1`, base)).toBe("develop");
    expect(pipelinesSection(`${base}/p1/nightly`, base)).toBe("pipelines");
    expect(pipelinesSection(`${base}/issues`, base)).toBe("issues");
    expect(pipelinesSection(`${base}/issues/EG-9`, base)).toBe("issues");
    expect(pipelinesSection(`${base}/board`, base)).toBe("board");
    expect(pipelinesSection(`${base}/milestones`, base)).toBe("milestones");
    expect(pipelinesSection(`${base}/changes`, base)).toBe("changes");
    expect(pipelinesSection(`${base}/changes/p1/12`, base)).toBe("changes");
    expect(pipelinesSection("/explore/eng/datasets", base)).toBeNull();
    expect(pipelinesSection("/pipelines/engineering", base)).toBeNull();
  });

  it("lights nothing on a path no route serves", () => {
    const base = "/pipelines/eng";
    expect(pipelinesSection(`${base}/p1/nightly/nope`, base)).toBeNull();
    expect(pipelinesSection(`${base}/p1`, base)).toBeNull();
    renderSidebar("/pipelines/eng/p1");
    expect(current()).toEqual([]);
  });
});

describe("Sidebar – Pipelines Connections follows the databases list permission", () => {
  const ME: Me = { user_id: "2", email: "m@example.com", platform_roles: [], permissions: [] };
  const ws = (permissions: string[]) => () =>
    Promise.resolve(
      new Response(JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features: ["dbt"], permissions }]), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

  it.each([
    ["a viewer (dataset:read)", ["dbt:read", "dataset:read"]],
    ["an editor (query:run)", ["dbt:read", "query:run"]],
    ["both keys", ["dbt:read", "dataset:read", "query:run"]],
  ])("shows Connections for %s", async (_n, perms) => {
    renderSidebar("/pipelines/eng", ME, ws(perms));
    expect(await screen.findByRole("link", { name: "Connections" })).toHaveAttribute("href", "/pipelines/eng/connections");
  });

  it("hides Connections, and only it, with neither key", async () => {
    renderSidebar("/pipelines/eng", ME, ws(["dbt:read"]));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Connections" })).not.toBeInTheDocument());
    expect(screen.getByRole("link", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Assets & catalog" })).toBeInTheDocument();
  });
});

describe("Sidebar – Legacy workflows (R1.5 PR8)", () => {
  const VIEWER: Me = { user_id: "2", email: "viewer@example.com", platform_roles: [], permissions: [] };
  const serve = (features: string[], permissions: string[]) => () =>
    Promise.resolve(
      new Response(JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features, permissions }]), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

  test("Pipelines stays the main entry and Legacy workflows sits in its own last group", async () => {
    renderSidebar("/pipelines/eng", VIEWER, serve(["dbt", "workflows"], ["dbt:read", "dbt:run:read", "workflow:manage"]));
    const legacy = await screen.findByRole("link", { name: "Legacy workflows" });
    expect(legacy).toHaveAttribute("href", "/pipelines/eng/legacy-workflows");
    expect(screen.getByRole("link", { name: "Pipelines" })).toHaveAttribute("href", "/pipelines/eng");
    const text = screen.getByTestId("app-sidebar").textContent ?? "";
    expect(text.indexOf("Legacy")).toBeGreaterThan(text.indexOf("Setup"));
    expect(text.indexOf("Operate")).toBeLessThan(text.indexOf("Legacy"));
  });

  test("it needs the workflows entitlement", async () => {
    renderSidebar("/pipelines/eng", VIEWER, serve(["dbt"], ["dbt:read", "workflow:manage"]));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Legacy workflows" })).not.toBeInTheDocument());
    expect(screen.getByRole("link", { name: "Pipelines" })).toBeInTheDocument();
    expect(screen.queryByText("Legacy")).not.toBeInTheDocument();
  });

  test("it needs workflow:manage, as the page does", async () => {
    renderSidebar("/pipelines/eng", VIEWER, serve(["dbt", "workflows"], ["dbt:read", "workflow:read"]));
    await waitFor(() => expect(screen.queryByRole("link", { name: "Legacy workflows" })).not.toBeInTheDocument());
    expect(screen.getByRole("link", { name: "Pipelines" })).toBeInTheDocument();
  });

  test("Explore has no entry for it", async () => {
    renderSidebar("/explore/eng/sql-lab", VIEWER, serve(["sql_lab", "dbt", "workflows"], ["workflow:manage", "dbt:read"]));
    await screen.findByRole("link", { name: "Workspace settings" });
    expect(screen.queryByRole("link", { name: "Legacy workflows" })).not.toBeInTheDocument();
  });
});

describe("Sidebar – Sheets entry", () => {
  const ME_ADMIN_SHEETS = (features: string[], permissions: string[]) => async (input: RequestInfo | URL) => {
    const url = String(input);
    if (url.includes("/me/workspaces")) {
      return new Response(JSON.stringify([{ slug: "eng", name: "Eng", features, permissions }]), { status: 200, headers: { "content-type": "application/json" } });
    }
    return new Promise<Response>(() => {});
  };

  test("shows Sheets after Dashboards, linking to the list, for a reader with the feature on", async () => {
    renderSidebar("/explore/eng/sheets", ADMIN_ME, ME_ADMIN_SHEETS(["dashboards", "sheets"], ["sheet:read"]));
    const link = await screen.findByRole("link", { name: "Sheets" });
    expect(link).toHaveAttribute("href", "/explore/eng/sheets");
    const labels = screen.getAllByRole("link").map((a) => a.textContent);
    expect(labels.indexOf("Dashboards")).toBeGreaterThanOrEqual(0);
    expect(labels.indexOf("Sheets")).toBe(labels.indexOf("Dashboards") + 1);
  });

  test("hides Sheets without sheet:read", async () => {
    renderSidebar("/explore/eng/dashboards", ADMIN_ME, ME_ADMIN_SHEETS(["dashboards", "sheets"], ["dashboard:read"]));
    await screen.findByRole("link", { name: "Dashboards" });
    await waitFor(() => expect(screen.queryByRole("link", { name: "Sheets" })).not.toBeInTheDocument());
  });

  test("hides Sheets when the workspace has the feature off", async () => {
    renderSidebar("/explore/eng/dashboards", ADMIN_ME, ME_ADMIN_SHEETS(["dashboards"], ["sheet:read"]));
    await screen.findByRole("link", { name: "Dashboards" });
    await waitFor(() => expect(screen.queryByRole("link", { name: "Sheets" })).not.toBeInTheDocument());
  });
});

describe("Sidebar – open pull requests badge", () => {
  test("asks for the open requests of the workspace and shows their number", async () => {
    const asked: URL[] = [];
    renderSidebar("/pipelines/eng/home", ADMIN_ME, (input) => {
      const url = new URL(input instanceof Request ? input.url : String(input), "http://egret.test");
      if (url.pathname !== "/api/ws/eng/dbt/change-requests") return new Promise(() => {});
      asked.push(url);
      return Promise.resolve(
        new Response(JSON.stringify({ items: [], next_cursor: null, open: 3, closed: 4 }), { headers: { "content-type": "application/json" } }),
      );
    });
    expect(await screen.findByTestId("sidebar-changes-count")).toHaveTextContent("3 open");
    expect(asked[0].searchParams.get("q")).toBe("is:open");
    expect(asked[0].searchParams.get("limit")).toBe("1");
  });
});
