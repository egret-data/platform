import { cleanup, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import { queryClient } from "@/api/queryClient";
import type { Me } from "@/api/hooks";

/**
 * Workspace settings → Egret Sheets (S4 F6): the REAL route table, so where the route is mounted and behind
 * which guard is what is pinned. `/api/auth/me` and `/api/me/workspaces` answer as the user under test; the
 * Sheets settings and schedules reads answer with empty-ish bodies; every other request rejects.
 */
const TIMEOUT = { timeout: 4000 };
const ME: Me = { user_id: "u1", email: "u1@example.com", platform_roles: [], permissions: [] };
const SETTINGS = {
  max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, max_cells: 200000, max_calc_columns: 50,
  max_sheet_rows: 100000, viz_max_rows: 10000, paste_from_data: "allow",
  import_max_mb: 100, export_max_rows: 1000000, refresh_schedules: "allow",
};

function openApp(url: string, permissions: string[], features = ["sheets"]) {
  const json = (body: unknown) =>
    Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => {
      const u = String(input);
      if (u === "/api/auth/me") return json(ME);
      if (u === "/api/me/workspaces") return json([{ id: "1", slug: "demo", name: "Demo", features, permissions }]);
      if (u.endsWith("/sheets/settings")) return json(SETTINGS);
      if (u.endsWith("/sheets/schedules")) return json({ items: [] });
      return Promise.reject(new Error("no network in test"));
    }),
  );
  window.history.pushState({}, "", url);
  render(<App />);
}

const URL_ = "/explore/demo/settings/sheets";
const navs = () => screen.getAllByRole("navigation", { name: "Workspace settings sections" });

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
});

describe("/explore/:workspace/settings/sheets", () => {
  it("opens the Sheets settings page for a reader who holds sheet:manage, with its nav entry", async () => {
    openApp(URL_, ["sheet:manage", "workspace:manage_members"]);
    expect(await screen.findByLabelText("Largest import (MB)", {}, TIMEOUT)).toBeInTheDocument();
    expect(screen.getByText("No schedules yet")).toBeInTheDocument();
    expect(within(navs()[navs().length - 1]).getByRole("link", { name: "Egret Sheets" })).toHaveAttribute("aria-current", "page");
  }, 15_000);

  it("refuses a reader without sheet:manage inside the shell, and leaves the entry out of the nav", async () => {
    openApp(URL_, ["workspace:manage_members"]);
    expect(await screen.findByText("You don't have access to this section.", {}, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByLabelText("Largest import (MB)")).not.toBeInTheDocument();
    for (const nav of navs()) expect(within(nav).queryByRole("link", { name: "Egret Sheets" })).not.toBeInTheDocument();
  }, 15_000);

  it("refuses a workspace where the sheets module is switched off", async () => {
    openApp(URL_, ["sheet:manage"], ["charts"]);
    expect(await screen.findByText(/switched off|don't have access/i, {}, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByLabelText("Largest import (MB)")).not.toBeInTheDocument();
  }, 15_000);
});
