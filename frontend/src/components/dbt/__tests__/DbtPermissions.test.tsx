import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

const READ = ["dbt:read"];
const DEVELOP = ["dbt:read", "dbt:develop"];
const MANAGE = ["dbt:read", "dbt:manage"];
const ALL = ["dbt:read", "dbt:develop", "dbt:manage"];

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

describe("dbt permissions", () => {
  describe("project list", () => {
    it.each([
      ["dbt:read", READ, false],
      ["dbt:develop", DEVELOP, false],
      ["dbt:manage", MANAGE, true],
      ["all three", ALL, true],
    ])("%s: the New project action shows only with dbt:manage", async (_n, permissions, canCreate) => {
      renderAt("", { permissions });
      expect(await screen.findByText("shop", undefined, LONG)).toBeTruthy();
      expect(!!screen.queryByRole("link", { name: /Project/ })).toBe(canCreate);
    });
  });

  describe("project page", () => {
    it("dbt:read sees the details only: no Studio, no Settings, and says why", async () => {
      renderAt(`/${PROJECT}`, { permissions: READ });
      expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
      expect(screen.queryByRole("link", { name: /Settings/ })).toBeNull();
      expect(screen.getByText(/needs the dbt:develop permission/)).toBeTruthy();
    });

    it("dbt:develop opens the Studio but cannot edit the project", async () => {
      renderAt(`/${PROJECT}`, { permissions: DEVELOP });
      expect(await screen.findByRole("link", { name: /Open Studio/ }, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Settings/ })).toBeNull();
    });

    it("dbt:manage edits the project but does not get the Studio", async () => {
      renderAt(`/${PROJECT}`, { permissions: MANAGE });
      expect(await screen.findByRole("link", { name: /Settings/ }, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
    });

    it("all three see both", async () => {
      renderAt(`/${PROJECT}`, { permissions: ALL });
      expect(await screen.findByRole("link", { name: /Settings/ }, LONG)).toBeTruthy();
      expect(screen.getByRole("link", { name: /Open Studio/ })).toBeTruthy();
    });
  });

  describe("settings form", () => {
    it("is refused without dbt:manage", async () => {
      renderAt(`/${PROJECT}/settings`, { permissions: DEVELOP });
      expect(await screen.findByText(/dbt:manage permission/, undefined, LONG)).toBeTruthy();
    });
    it("opens with dbt:manage", async () => {
      renderAt(`/${PROJECT}/settings`, { permissions: MANAGE });
      expect(await screen.findByDisplayValue("shop", undefined, LONG)).toBeTruthy();
    });
  });

  describe("Studio by URL", () => {
    it("dbt:read typing /studio gets Forbidden and no session request is made", async () => {
      renderAt(`/${PROJECT}/studio`, { permissions: READ });
      expect(await screen.findByText(/dbt:develop permission/, undefined, LONG)).toBeTruthy();
      await new Promise((r) => setTimeout(r, 300));
      expect(sessionCalls()).toHaveLength(0);
      expect(screen.queryByTestId("dbt-studio")).toBeNull();
    });

    it("dbt:manage alone is refused as well", async () => {
      renderAt(`/${PROJECT}/studio`, { permissions: MANAGE });
      expect(await screen.findByText(/dbt:develop permission/, undefined, LONG)).toBeTruthy();
      expect(sessionCalls()).toHaveLength(0);
    });

    it("dbt:develop gets the Studio", async () => {
      renderAt(`/${PROJECT}/studio`, { permissions: DEVELOP });
      expect(await screen.findByTestId("dbt-studio", undefined, LONG)).toBeTruthy();
    });

    it("shows Forbidden when the server refuses the session even though the client thought it allowed", async () => {
      // /me/workspaces lists dbt:develop, but the session route answers 403 (a role changed mid-session).
      renderAt(`/${PROJECT}/studio`, { permissions: ALL }, (s) =>
        s.failAlways.set("GET /session", { status: 403, body: { error: "no", code: "forbidden" } }),
      );
      expect(await screen.findByText(/dbt:develop permission/, undefined, LONG)).toBeTruthy();
    });
  });

  describe("StarRocks projects", () => {
    it("hides Open Studio, says why, and keeps Settings and the CI tab", async () => {
      renderAt(`/${PROJECT}`, { permissions: [...ALL, "dbt:cr:read"], engineKind: "starrocks" });
      expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
      expect(screen.getByTestId("studio-unavailable").textContent).toMatch(/personal schema/);
      expect(screen.getByRole("link", { name: /Settings/ })).toBeTruthy();
      expect(screen.getByRole("tab", { name: "CI" })).toBeTruthy();
    });

    it("a read-only user sees no Settings and no Studio", async () => {
      renderAt(`/${PROJECT}`, { permissions: READ, engineKind: "starrocks" });
      expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Settings/ })).toBeNull();
      expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
    });

    it("follows the API capability flags, whatever the engine is called", async () => {
      renderAt(`/${PROJECT}`, {
        permissions: ALL,
        engineKind: "duckdb",
        projectCapabilities: { personal_schema: false, write_audit_publish: true, data_diff: true, preview: true },
      });
      expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
      expect(screen.getByTestId("studio-unavailable")).toBeTruthy();
    });

    it("fails closed when the project carries no capabilities (old server)", async () => {
      renderAt(`/${PROJECT}`, { permissions: DEVELOP, engineKind: null });
      expect(await screen.findByText("Repository", undefined, LONG)).toBeTruthy();
      expect(screen.queryByRole("link", { name: /Open Studio/ })).toBeNull();
      expect(screen.getByTestId("studio-unavailable")).toBeTruthy();
    });

    it("refuses /studio by URL with the personal-schema text and makes no session request", async () => {
      renderAt(`/${PROJECT}/studio`, { permissions: DEVELOP, engineKind: "starrocks" });
      expect(await screen.findByText(/personal schema/, undefined, LONG)).toBeTruthy();
      await new Promise((r) => setTimeout(r, 300));
      expect(sessionCalls()).toHaveLength(0);
      expect(screen.queryByTestId("dbt-studio")).toBeNull();
    });
  });

  describe("feature `dbt` switched off", () => {
    // Until /me/workspaces answers every feature counts as on (no flash of Forbidden); the
    // server's own gate is the real one. Once it has answered, no dbt screen is left.
    const switchedOff = async (path: string) => {
      renderAt(path, { permissions: ALL, features: ["sql_lab"] });
      await waitFor(() => expect(screen.getAllByText(/not available|permission|forbidden|switched off|access/i).length).toBeGreaterThan(0), LONG);
    };

    it("hides the project list", async () => {
      await switchedOff("");
      expect(screen.queryByText("shop")).toBeNull();
    });
    it("hides a project page", async () => {
      await switchedOff(`/${PROJECT}`);
      expect(screen.queryByText("Repository")).toBeNull();
    });
    it("hides the create form", async () => {
      await switchedOff("/new");
      expect(screen.queryByLabelText(/Repository/)).toBeNull();
    });
    it("hides the Studio", async () => {
      await switchedOff(`/${PROJECT}/studio`);
      expect(screen.queryByTestId("dbt-studio")).toBeNull();
    });
  });
});
