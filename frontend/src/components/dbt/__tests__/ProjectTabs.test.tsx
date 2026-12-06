import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import { activeProjectTab, visibleProjectTabs } from "@/routes/dbt/projectTabs";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function renderAt(search: string, permissions: string[]) {
  server = new FakeDbtServer({ permissions });
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}${search}`]}>
          <Where />
          <Routes>
            <Route
              path="/explore/:workspace/dbt/*"
              element={
                <RequireFeature feature="dbt">
                  <DbtRoutes />
                </RequireFeature>
              }
            />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const has = (...p: string[]) => (perm: string | undefined) => !!perm && p.includes(perm);
const ids = (can: (p: string | undefined) => boolean) => visibleProjectTabs(can).map((t) => t.id);

describe("project tab visibility", () => {
  it("shows Overview alone without a P3 permission", () => {
    expect(ids(has("dbt:read", "dbt:manage", "dbt:develop"))).toEqual(["overview"]);
  });
  it("opens Environments for dbt:environment:manage alone", () => {
    expect(ids(has("dbt:environment:manage"))).toEqual(["overview", "environments"]);
  });
  it("opens Environments, Jobs and Runs for dbt:job:read", () => {
    expect(ids(has("dbt:job:read"))).toEqual(["overview", "environments", "jobs", "runs"]);
  });
  it("falls back to Overview for a missing, unknown or hidden ?tab=", () => {
    const visible = visibleProjectTabs(has("dbt:environment:manage"));
    expect(activeProjectTab(null, visible)).toBe("overview");
    expect(activeProjectTab("nope", visible)).toBe("overview");
    expect(activeProjectTab("jobs", visible)).toBe("overview");
    expect(activeProjectTab("environments", visible)).toBe("environments");
  });
});

describe("project page tabs", () => {
  it("has no tab strip without a P3 permission, and ignores ?tab=jobs", async () => {
    renderAt("?tab=jobs", ["dbt:read", "dbt:manage"]);
    expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.queryByText("No jobs yet.")).toBeNull();
  });

  it("with dbt:job:read lists the four tabs, opens one into ?tab=, and the Back state is the URL", async () => {
    renderAt("", ["dbt:read", "dbt:job:read"]);
    await screen.findByText("Repository", undefined, LONG);
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Overview", "Environments", "Jobs", "Runs"]);
    await userEvent.click(screen.getByRole("tab", { name: "Jobs" }));
    expect(screen.getByText("No jobs yet.")).toBeTruthy();
    expect(screen.getByTestId("where").textContent).toBe(`/explore/${WS}/dbt/${PROJECT}?tab=jobs`);
    await userEvent.click(screen.getByRole("tab", { name: "Overview" }));
    expect(screen.getByTestId("where").textContent).toBe(`/explore/${WS}/dbt/${PROJECT}`);
  });

  it("opens the tab named by ?tab= on load", async () => {
    renderAt("?tab=runs", ["dbt:read", "dbt:job:read"]);
    expect(await screen.findByText("No runs yet.", undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("tab", { name: "Runs" }).getAttribute("data-state")).toBe("active");
  });

  it("with only dbt:environment:manage shows Overview and Environments", async () => {
    renderAt("", ["dbt:read", "dbt:environment:manage"]);
    await screen.findByText("Repository", undefined, LONG);
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Overview", "Environments"]);
  });
});
