import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import { queryClient } from "@/api/queryClient";
import type { Me } from "@/api/hooks";

/**
 * The workflow pages are gone: their old addresses end on the app's ordinary answer for an unknown one.
 * The REAL route table, with every permission and switch a saved bookmark's owner could hold.
 */
const ME: Me = { user_id: "u1", email: "u1@example.com", platform_roles: [], permissions: [] };
const asked: string[] = [];

function openApp(url: string) {
  const json = (body: unknown) =>
    Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));
  asked.length = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => {
      const u = String(input);
      asked.push(u);
      if (u === "/api/auth/me") return json(ME);
      if (u === "/api/me/workspaces") {
        return json([{ id: "1", slug: "eng", name: "Eng", features: ["sql_lab", "dbt", "workflows"], permissions: ["dbt:read", "workflow:read", "workflow:manage"] }]);
      }
      return Promise.reject(new Error("no network in test"));
    }),
  );
  window.history.pushState({}, "", url);
  render(<App />);
}

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
});

const noWorkflowRequest = () => expect(asked.filter((u) => u.includes("/workflows/"))).toEqual([]);

describe("old_workflow_addresses_open_a_working_page", () => {
  it.each([
    "/explore/eng/workflows/executions/x",
    "/explore/eng/settings/advanced/workflow-engine",
    "/explore/eng/settings/pipelines/legacy-workflows/flows",
  ])("%s opens the workspace's first page", async (url) => {
    openApp(url);
    await waitFor(() => expect(window.location.pathname).toBe("/explore/eng/sql-lab"), { timeout: 4000 });
    noWorkflowRequest();
  }, 15_000);

  it("/pipelines/eng/legacy-workflows shows Not found and stays there", async () => {
    openApp("/pipelines/eng/legacy-workflows");
    expect(await screen.findByText(/not found/i, {}, { timeout: 4000 })).toBeInTheDocument();
    expect(window.location.pathname).toBe("/pipelines/eng/legacy-workflows");
    noWorkflowRequest();
  }, 15_000);
});
