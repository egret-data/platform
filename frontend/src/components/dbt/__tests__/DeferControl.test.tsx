import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import StudioPage from "@/routes/dbt/StudioPage";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
let server: FakeDbtServer;

beforeEach(() => {
  localStorage.clear();
  toast.success.mockReset();
  toast.error.mockReset();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const DEV = ["dbt:read", "dbt:develop"];
const stamp = "2026-12-01T00:00:00Z";
const env = (over: Record<string, unknown> = {}) => ({
  id: "env1", project_id: PROJECT, name: "prod", kind: "deployment", deployment_type: "production", git_ref: null,
  target_catalog: "analytics", target_schema: "marts", dbt_version: "1.9.4", env_vars: {}, run_as: null, job_count: 1,
  state: { run_id: "run00001abcdef", at: stamp }, created_by: "u1", created_at: stamp, updated_at: stamp, ...over,
});

function renderStudio(permissions: string[], seed?: () => void) {
  server = new FakeDbtServer({ permissions });
  seed?.();
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: 0 }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/studio`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/:projectId/studio" element={<StudioPage />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const button = () => screen.findByRole("button", { name: "Defer to" }, LONG) as Promise<HTMLButtonElement>;
// The Studio can remount after its session loads: read the button fresh each time, never keep a node.
const now = () => screen.getByRole("button", { name: "Defer to" }) as HTMLButtonElement;
const pick = async (name: string) => {
  // The panel group swallows the pointer-down under jsdom (as for the editor fields): open the menu by keyboard.
  now().focus();
  await userEvent.keyboard("{Enter}");
  await userEvent.click(await screen.findByRole("menuitemradio", { name }, LONG));
};
const posts = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/session/defer"));

describe("Studio: Defer to", () => {
  it("defers to production and back to none", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => server.environments.push(env()));
    const b = await button();
    await waitFor(() => expect(b.disabled).toBe(false), LONG);
    expect(b.textContent).toContain("Defer to: none");

    await pick("prod (production)");
    await waitFor(() => expect(now().textContent).toContain("Defer to: prod"), LONG);
    expect(posts()[0]!.body).toEqual({ environment: "env1" });

    await pick("None");
    await waitFor(() => expect(now().textContent).toContain("Defer to: none"), LONG);
    expect(posts()[1]!.body).toEqual({ environment: null });
  });

  it("is disabled, with the reason, until production has a successful run", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => server.environments.push(env({ state: null })));
    const b = await button();
    await waitFor(() => expect(b.title).toMatch(/no successful production run/), LONG);
    expect(b.disabled).toBe(true);
  });

  it("is disabled when the project has no production environment", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => server.environments.push(env({ deployment_type: "staging" })));
    const b = await button();
    await waitFor(() => expect(b.title).toMatch(/no production environment/), LONG);
    expect(b.disabled).toBe(true);
  });

  it("is not shown without dbt:environment:read", async () => {
    renderStudio(DEV, () => server.environments.push(env()));
    await screen.findByRole("button", { name: "Preview" }, LONG);
    expect(screen.queryByRole("button", { name: "Defer to" })).toBeNull();
  });

  it("still says what the session defers to when the user cannot list environments", async () => {
    renderStudio(DEV, () => {
      server.deferred = { environment: "env1", state_run_id: "run00001abcdef", state_at: stamp };
    });
    const b = await button();
    expect(b.textContent).toContain("Defer to: on");
  });

  it("names the environment by its id, never by a name that happens to equal it", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => {
      server.environments.push(env());
      server.deferred = { environment: "env1", state_run_id: "run00001abcdef", state_at: stamp };
    });
    const b = await button();
    await waitFor(() => expect(now().textContent).toContain("Defer to: prod"), LONG);
    expect(b.textContent).not.toContain("env1");
  });

  it("does not take an environment's name for its id", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => {
      server.environments.push(env());
      server.deferred = { environment: "prod", state_run_id: "run00001abcdef", state_at: stamp };
    });
    await button();
    await waitFor(() => expect(now().title).toMatch(/run00001/), LONG);
    expect(now().textContent).toContain("Defer to: on");
  });

  it("a 501 is 'not available yet', not an error toast", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => {
      server.environments.push(env());
      server.failNext.set("POST /session/defer", { status: 501, body: { error: "not implemented", code: "not_implemented" } });
    });
    const b = await button();
    await waitFor(() => expect(b.disabled).toBe(false), LONG);
    await pick("prod (production)");
    await waitFor(() => expect(now().textContent).toContain("not available yet"), LONG);
    expect(toast.error).not.toHaveBeenCalled();
    expect(now().disabled).toBe(true);
  });

  it("a 503 dbt_not_configured locks the control and says why in words", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => {
      server.environments.push(env());
      server.failNext.set("POST /session/defer", { status: 503, body: { error: "dbt is not configured", code: "dbt_not_configured" } });
    });
    const b = await button();
    await waitFor(() => expect(b.disabled).toBe(false), LONG);
    await pick("prod (production)");
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(expect.stringMatching(/not switched on for this server/)), LONG);
    expect(toast.error.mock.calls[0]![0]).not.toMatch(/dbt_not_configured/);
    await waitFor(() => expect(now().textContent).toContain("not available yet"), LONG);
    expect(now().disabled).toBe(true);
  });

  it("explains no_deferral_state when the server refuses", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => {
      server.environments.push(env());
      server.failNext.set("POST /session/defer", { status: 409, body: { error: "x", code: "no_deferral_state" } });
    });
    const b = await button();
    await waitFor(() => expect(b.disabled).toBe(false), LONG);
    await pick("prod (production)");
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(expect.stringMatching(/no successful production run/)), LONG);
    expect(b.textContent).toContain("Defer to: none");
  });

  it("shows which environment a command deferred to, by name", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => {
      server.environments.push(env());
      server.deferred = { environment: "env1", state_run_id: "run00001abcdef", state_at: stamp };
    });
    const bar = await screen.findByLabelText("dbt command", undefined, LONG);
    bar.focus();
    await userEvent.type(bar, "dbt build", { skipClick: true });
    await userEvent.click(screen.getByRole("button", { name: "Run" }));
    const tag = await screen.findByTestId("dbt-invocation-deferred", undefined, { timeout: 9000 });
    await waitFor(() => expect(tag.textContent).toBe("deferred to prod"), LONG);
  }, 20000);

  it("shows no deferral tag for a command that did not defer", async () => {
    renderStudio([...DEV, "dbt:environment:read"], () => server.environments.push(env()));
    const bar = await screen.findByLabelText("dbt command", undefined, LONG);
    bar.focus();
    await userEvent.type(bar, "dbt build", { skipClick: true });
    await userEvent.click(screen.getByRole("button", { name: "Run" }));
    await screen.findByRole("log", { name: "Command log" }, { timeout: 9000 });
    expect(screen.queryByTestId("dbt-invocation-deferred")).toBeNull();
  }, 20000);
});
