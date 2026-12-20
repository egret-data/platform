import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  MemoryRouter,
  Route,
  Routes,
  useSearchParams,
} from "react-router-dom";
import { beforeEach, describe, expect, test, vi } from "vitest";

import ControlPlaneEngines from "@/routes/control-plane/ControlPlaneEngines";
import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { AuthContext } from "@/auth/useAuth";
import type { Me } from "@/api/hooks";

/** Stub for the create route: echoes the `?type=` so navigation can be asserted. */
function CreateStub() {
  const [sp] = useSearchParams();
  return <div>CREATE:{sp.get("type")}</div>;
}

vi.mock("@/api/controlPlane");

const ENGINE: api.Engine = {
  id: "e1",
  name: "analytics-trino",
  type: "trino",
  namespace: "engines",
  status: "running",
  spec: {
    coordinatorReplicas: 1,
    workerReplicas: 2,
    cpuMin: "1",
    cpuMax: "2",
    memory: "4Gi",
    imageVersion: "latest",
  },
};

const ADMIN_ME: Me = { user_id: "a", email: "a@x", platform_roles: ["platform_admin"], permissions: [] };
const STEWARD_ME: Me = { user_id: "d", email: "dg@x", platform_roles: ["data_steward"], permissions: ["engine:read"] };

function renderPage(me = ADMIN_ME) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <AuthContext.Provider value={{ me, isLoading: false }}>
      <QueryClientProvider client={qc}>
        <MemoryRouter>
          <ControlPlaneEngines />
        </MemoryRouter>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

describe("ControlPlaneEngines", () => {
  beforeEach(() => {
    vi.mocked(api.listEngines).mockResolvedValue([ENGINE]);
    // `getEngine`'s return type intersects Engine (status: string) with a live
    // EngineStatus, so a plain literal can't satisfy it — cast for the mock.
    vi.mocked(api.getEngine).mockResolvedValue({
      ...ENGINE,
      status: { phase: "running", message: null, pods: [] },
    } as unknown as Awaited<ReturnType<typeof api.getEngine>>);
    vi.mocked(api.listWarehouses).mockResolvedValue([]);
  });

  // Port-8080 hardening A4: an engine applied before the hardening is flagged.
  test("flags an engine that needs a re-apply, and only that one", async () => {
    vi.mocked(api.listEngines).mockResolvedValue([
      { ...ENGINE, securityReapplyNeeded: true },
      { ...ENGINE, id: "e2", name: "current-trino", securityReapplyNeeded: false },
    ]);
    renderPage();
    await screen.findByText("analytics-trino");
    const badges = screen.getAllByText("Re-apply needed");
    expect(badges).toHaveLength(1);
    expect(badges[0]).toHaveAttribute(
      "title",
      "This engine still accepts unauthenticated requests on port 8080. Re-apply it to turn on authentication.",
    );
    const flaggedRow = screen.getByText("analytics-trino").closest("tr")!;
    expect(within(flaggedRow).getByText("Re-apply needed")).toBeInTheDocument();
    const currentRow = screen.getByText("current-trino").closest("tr")!;
    expect(within(currentRow).queryByText("Re-apply needed")).not.toBeInTheDocument();
  });

  test("flags StarRocks engines that are not governed or need a security upgrade, and only those", async () => {
    const SR = { ...ENGINE, type: "starrocks" };
    vi.mocked(api.listEngines).mockResolvedValue([
      { ...SR, id: "s1", name: "loose-sr", notGoverned: true },
      { ...SR, id: "s2", name: "legacy-sr", securityUpgradeNeeded: true, securityUpgradeReasons: ["noRootPassword"] },
      { ...SR, id: "s3", name: "current-sr", notGoverned: false, securityUpgradeNeeded: false },
      { ...SR, id: "s4", name: "remote-sr", origin: "external", notGoverned: true },
    ]);
    const user = userEvent.setup();
    renderPage();
    await user.click(await screen.findByRole("tab", { name: "StarRocks" }));
    const row = async (name: string) => (await screen.findByText(name)).closest("tr")!;

    const loose = within(await row("loose-sr"));
    expect(loose.getByText("Not governed")).toHaveAttribute(
      "title",
      "Not governed: this engine is bound to no enforcement point, so egret's grants, masks and row filters do not reach it. Bind it to a StarRocks enforcement point in its settings.",
    );
    expect(loose.queryByText("Security upgrade needed")).not.toBeInTheDocument();

    const legacy = within(await row("legacy-sr"));
    expect(legacy.getByText("Security upgrade needed")).toBeInTheDocument();
    expect(legacy.queryByText("Not governed")).not.toBeInTheDocument();

    const current = within(await row("current-sr"));
    expect(current.queryByText("Not governed")).not.toBeInTheDocument();
    expect(current.queryByText("Security upgrade needed")).not.toBeInTheDocument();

    expect(within(await row("remote-sr")).getByText("Not governed")).toBeInTheDocument();
  });

  test("renders the engine list", async () => {
    renderPage();
    expect(screen.getByText("Engines")).toBeInTheDocument();
    expect(await screen.findByText("analytics-trino")).toBeInTheDocument();
  });

  // KI-227: no tab for an engine type Egret cannot provision, and no promise of
  // a "later phase".
  test("offers the Trino and StarRocks tabs only, and no later-phase promise", async () => {
    renderPage();
    await screen.findByText("analytics-trino");
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Trino", "StarRocks"]);
    expect(screen.queryByText(/RisingWave/)).not.toBeInTheDocument();
    expect(screen.queryByText(/later phase/i)).not.toBeInTheDocument();
  });

  test("an engine of another type still gets a tab, so it is never unlisted", async () => {
    vi.mocked(api.listEngines).mockResolvedValue([ENGINE, { ...ENGINE, id: "r1", name: "stream-rw", type: "risingwave" }]);
    const user = userEvent.setup();
    renderPage();
    await screen.findByText("analytics-trino");
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Trino", "StarRocks", "RisingWave"]);
    await user.click(screen.getByRole("tab", { name: "RisingWave" }));
    expect(await screen.findByText("stream-rw")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Add engine/i })).toBeDisabled();
  });

  test("shows a live status badge", async () => {
    renderPage();
    // "running" also appears as a SummaryStrip label, so scope to the engine row.
    const row = (await screen.findByText("analytics-trino")).closest("tr")!;
    expect(within(row).getByText("Running")).toBeInTheDocument();
  });

  /**
   * Whole-branch review, F6. `EnginesTab`'s `EngineHealthBadge` claims to keep
   * this page's variant mapping in step so the two never paint the same word
   * two colours; `phaseVariant` had no `deleting` arm and fell through to
   * `secondary` while the other page painted it `warning`. `deleting` is one of
   * the four `engine_status` values, and this badge falls back to that stored
   * column whenever the live poll has not answered.
   */
  test("a deleting engine is painted like the other in-flight phases, not neutral", async () => {
    vi.mocked(api.listEngines).mockResolvedValue([{ ...ENGINE, status: "deleting" }]);
    // The live poll never answers, so the badge shows the stored value — the
    // exact path the mapping had to cover.
    vi.mocked(api.getEngine).mockRejectedValue(new Error("no live status in this test"));
    renderPage();

    const row = (await screen.findByText("analytics-trino")).closest("tr")!;
    const deleting = within(row).getByText("Deleting");
    // Compared against `provisioning`, the arm it shares, rather than against a
    // literal class string: the point is that the two agree, not what the
    // palette happens to be.
    vi.mocked(api.listEngines).mockResolvedValue([{ ...ENGINE, status: "provisioning" }]);
    cleanup();
    renderPage();
    const row2 = (await screen.findByText("analytics-trino")).closest("tr")!;
    expect(deleting.className).toBe(within(row2).getByText("Provisioning").className);
  });

  // KI-395 residual: the read-only Control Plane role (infra_reader) sees no write control.
  test("infra_reader is not offered Add engine or Register external engine (KI-395 residual)", async () => {
    const infra: Me = {
      user_id: "er",
      email: "er@egret.local",
      platform_roles: [],
      permissions: ["user:read", "engine:read", "catalog_registry:read", "storage:read", "secret:read"],
    };
    renderPage(infra);
    await screen.findByText("analytics-trino");
    expect(screen.queryByRole("button", { name: /Add engine/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Register external engine" })).not.toBeInTheDocument();
  });

  // KI-435: a failed list read hides the zero-content strip and disables the create actions.
  test("a failed list read hides the summary strip and disables Add engine (KI-435)", async () => {
    vi.mocked(api.listEngines).mockRejectedValue(new ApiError(500, "boom"));
    renderPage(ADMIN_ME);
    expect(await screen.findByText(/Failed to load engines/)).toBeInTheDocument();
    expect(screen.queryByText(/not running/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Add engine/i })).toBeDisabled();
    expect(screen.getByRole("link", { name: /Register external engine/i })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
  });

  // KI-395: POST /engines is 403 without engine:create, so a steward is not offered it.
  test("Add engine is offered to a platform admin and to engine:create, not to a data steward", async () => {
    renderPage(ADMIN_ME);
    await screen.findByText("analytics-trino");
    expect(screen.getByRole("button", { name: /Add engine/i })).toBeEnabled();
    cleanup();
    renderPage({ ...STEWARD_ME, platform_roles: [], permissions: ["engine:read", "engine:create"] });
    await screen.findByText("analytics-trino");
    expect(screen.getByRole("button", { name: /Add engine/i })).toBeEnabled();
    cleanup();
    renderPage(STEWARD_ME);
    await screen.findByText("analytics-trino");
    expect(screen.queryByRole("button", { name: /Add engine/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Register external engine" })).not.toBeInTheDocument();
  });

  test("Add engine navigates to the create page with the active engine type", async () => {
    const user = userEvent.setup();
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    render(
      <AuthContext.Provider value={{ me: ADMIN_ME, isLoading: false }}>
        <QueryClientProvider client={qc}>
          <MemoryRouter initialEntries={["/"]}>
            <Routes>
              <Route path="/" element={<ControlPlaneEngines />} />
              <Route path="/control-plane/engines/new" element={<CreateStub />} />
            </Routes>
          </MemoryRouter>
        </QueryClientProvider>
      </AuthContext.Provider>,
    );
    await screen.findByText("analytics-trino");

    // StarRocks tab → Add engine carries ?type=starrocks to the create page.
    await user.click(screen.getByRole("tab", { name: "StarRocks" }));
    await user.click(screen.getByRole("button", { name: /Add engine/i }));
    expect(await screen.findByText("CREATE:starrocks")).toBeInTheDocument();
  });

  describe("external engines", () => {
    const EXTERNAL: api.Engine = {
      ...ENGINE,
      id: "x1",
      name: "legacy-trino",
      namespace: "",
      origin: "external",
      host: "trino.corp.example",
      port: 8080,
      rangerPluginVersion: "2.5.0",
      rangerPluginVersionModelled: true,
    };

    function renderAs(perms: string[]) {
      const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      return render(
        <AuthContext.Provider
          value={{ me: { user_id: "u", email: "u@x", platform_roles: [], permissions: perms }, isLoading: false }}
        >
          <QueryClientProvider client={qc}>
            <MemoryRouter>
              <ControlPlaneEngines />
            </MemoryRouter>
          </QueryClientProvider>
        </AuthContext.Provider>,
      );
    }

    test("an external engine shows the External chip and its address, and is not polled", async () => {
      vi.mocked(api.listEngines).mockResolvedValue([ENGINE, EXTERNAL]);
      renderAs(["engine:read"]);
      const row = (await screen.findByText("legacy-trino")).closest("tr")!;
      expect(within(row).getByText("External")).toBeInTheDocument();
      expect(within(row).getByText("trino.corp.example:8080")).toBeInTheDocument();
      expect(within(row).queryByText("Running")).not.toBeInTheDocument();
      expect(vi.mocked(api.getEngine)).not.toHaveBeenCalledWith("x1");
    });

    test("the summary does not count an external engine as running", async () => {
      vi.mocked(api.listEngines).mockResolvedValue([ENGINE, EXTERNAL]);
      renderAs(["engine:read"]);
      await screen.findByText("legacy-trino");
      // Both rows store status "running"; only the provisioned one means it.
      const figure = (text: string) =>
        screen.getByText((_, el) => el?.tagName === "SPAN" && el.className.includes("inline-flex") && el.textContent?.replace("·", "") === text);
      expect(figure("1running")).toBeInTheDocument();
      expect(figure("0not running")).toBeInTheDocument();
      expect(figure("1external")).toBeInTheDocument();
    });

    test("Register external engine links to the register page only for engine:create", async () => {
      renderAs(["engine:read", "engine:create"]);
      await screen.findByText("analytics-trino");
      expect(screen.getByRole("link", { name: "Register external engine" })).toHaveAttribute(
        "href",
        "/control-plane/engines/register",
      );
      cleanup();
      renderAs(["engine:read"]);
      await screen.findByText("analytics-trino");
      expect(screen.queryByRole("link", { name: "Register external engine" })).not.toBeInTheDocument();
    });
  });
});
