import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { supportsDataDiff, supportsPreview } from "@/components/dbt/engineSupport";
import { FakeDbtServer, PROJECT, WS, capabilitiesFor, type FakeCapabilities } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const ALL = [
  "dbt:read",
  "dbt:develop",
  "dbt:manage",
  "dbt:cr:read",
  "dbt:environment:read",
  "dbt:release:read",
  "dbt:job:read",
  "dbt:run:read",
  "dbt:policy:manage",
];

const TRINO_RANGER: FakeCapabilities = { personal_schema: true, write_audit_publish: true, data_diff: true, preview: true };
const TRINO_NO_RANGER: FakeCapabilities = { personal_schema: false, write_audit_publish: true, data_diff: true, preview: true };

const environment = () => ({
  id: "env1",
  project_id: PROJECT,
  name: "prod",
  kind: "deployment",
  deployment_type: "production",
  git_ref: null,
  target_catalog: "analytics",
  target_schema: "marts",
  dbt_version: "1.9.4",
  env_vars: {},
  run_as: { principal: "svc" },
  job_count: 0,
  state: null,
  release_id: "rel1",
  promotion_policy: { mode: "manual", source_env: null, required_approvals: 0, allow_self_approval: false, wait_minutes: 0, freeze_windows: [] },
});

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function renderAt(path: string, opts: ConstructorParameters<typeof FakeDbtServer>[0], setup?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer(opts);
  setup?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt${path}`]}>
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

const sessionCalls = () => server.calls.filter((c) => c.path.includes("/session"));
const wapSwitch = () => screen.findByRole("switch", { name: /Safe publish/ }, LONG) as Promise<HTMLButtonElement>;

describe("project capabilities drive the screens, not the engine's name", () => {
  it("a Trino project whose profile enforces a personal schema gets the Studio", async () => {
    renderAt(`/${PROJECT}`, { permissions: ALL, engineKind: "trino", projectCapabilities: TRINO_RANGER });
    expect(await screen.findByRole("link", { name: /Open Studio/ }, LONG)).toBeTruthy();
    expect(screen.queryByTestId("studio-unavailable")).toBeNull();
  });

  it("a Trino project without a Ranger profile hides the Studio and says why, and /studio starts no session", async () => {
    renderAt(`/${PROJECT}`, { permissions: ALL, engineKind: "trino", projectCapabilities: TRINO_NO_RANGER });
    expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
    expect(screen.getByTestId("studio-unavailable").textContent).toMatch(/personal schema/);
  });

  it("the /studio URL of a Trino project without Ranger explains the refusal and sends no session request", async () => {
    renderAt(`/${PROJECT}/studio`, { permissions: ALL, engineKind: "trino", projectCapabilities: TRINO_NO_RANGER });
    expect(await screen.findByText(/personal schema/, undefined, LONG)).toBeTruthy();
    await new Promise((r) => setTimeout(r, 300));
    expect(sessionCalls()).toHaveLength(0);
    expect(screen.queryByTestId("dbt-studio")).toBeNull();
  });

  it("a StarRocks project hides the Studio and disables safe publish, each saying why, while CI data diff and preview stay supported", async () => {
    renderAt(`/${PROJECT}`, { permissions: ALL, engineKind: "starrocks" });
    expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
    expect(screen.getByTestId("studio-unavailable")).toBeTruthy();
    expect(screen.getByRole("tab", { name: "CI" })).toBeTruthy();
    // The engine's own fixture, as the server derives it: only the session and safe publish are out.
    const caps = capabilitiesFor("starrocks")!;
    expect(supportsDataDiff(caps)).toBe(true);
    expect(supportsPreview(caps)).toBe(true);
  });

  it("a StarRocks project disables the safe-publish switch with its reason", async () => {
    renderAt(`/${PROJECT}?tab=environments`, { permissions: ALL, engineKind: "starrocks" }, (s) => {
      s.environments.push(environment());
    });
    const sw = await wapSwitch();
    expect(sw.disabled).toBe(true);
    expect(await screen.findByTestId("wap-unavailable-prod", undefined, LONG)).toHaveTextContent(/not available on StarRocks projects/);
  });

  it("a project without capabilities fails closed everywhere and does not crash", async () => {
    renderAt(`/${PROJECT}`, { permissions: ALL, engineKind: null, projectCapabilities: null });
    expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
    expect(screen.getByTestId("studio-unavailable")).toBeTruthy();
  });

  it("a project without capabilities disables safe publish and sends nothing", async () => {
    renderAt(`/${PROJECT}?tab=environments`, { permissions: ALL, engineKind: null, projectCapabilities: null }, (s) => {
      s.environments.push(environment());
    });
    const sw = await wapSwitch();
    expect(sw.disabled).toBe(true);
    expect(await screen.findByTestId("wap-unavailable-prod", undefined, LONG)).toBeTruthy();
    expect(server.calls.filter((c) => c.method === "PUT" && c.path.endsWith("/wap"))).toHaveLength(0);
  });

  it("a project without capabilities hides the Studio behind the URL too", async () => {
    renderAt(`/${PROJECT}/studio`, { permissions: ALL, engineKind: null, projectCapabilities: null });
    expect(await screen.findByText(/personal schema/, undefined, LONG)).toBeTruthy();
    await new Promise((r) => setTimeout(r, 300));
    expect(sessionCalls()).toHaveLength(0);
    expect(screen.queryByTestId("dbt-studio")).toBeNull();
  });

  it("an engine kind the client does not know follows its valid capabilities", async () => {
    renderAt(`/${PROJECT}`, { permissions: ALL, engineKind: "duckdb", projectCapabilities: TRINO_RANGER });
    expect(await screen.findByRole("link", { name: /Open Studio/ }, LONG)).toBeTruthy();
    expect(screen.queryByTestId("studio-unavailable")).toBeNull();
  });
});
