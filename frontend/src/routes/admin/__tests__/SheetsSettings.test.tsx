import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { TooltipProvider } from "@/components/ui/tooltip";
import SheetsSettings from "../SheetsSettings";

const h = vi.hoisted(() => ({
  calls: [] as { method: string; path: string; body?: unknown }[],
  reply: (_path: string, _init?: RequestInit): unknown => undefined,
  /** Workspace permissions the page sees; `undefined` is the hook's optimistic "not known yet". */
  perms: undefined as string[] | undefined,
  /** The frontend switch the switch-on commit flips; off until then. */
  coeditAvailable: true,
}));
vi.mock("../coeditFlag", () => ({
  get COEDIT_AVAILABLE() {
    return h.coeditAvailable;
  },
}));
vi.mock("@/hooks/useWorkspaceFeatures", async (orig) => ({
  ...(await orig<typeof import("@/hooks/useWorkspaceFeatures")>()),
  useWorkspacePermission: () => (perm: string | readonly string[] | undefined) =>
    perm === undefined || h.perms === undefined || (typeof perm === "string" ? h.perms.includes(perm) : perm.some((p) => h.perms!.includes(p))),
}));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
    h.calls.push({ method: init?.method ?? "GET", path, body });
    const r = h.reply(path, init);
    if (r instanceof Error) throw r;
    return r;
  }),
}));

const SETTINGS = {
  max_tabs: 20, window_max_rows: 500, copy_max_cells: 100000, max_cells: 200000, max_calc_columns: 50,
  max_sheet_rows: 100000, viz_max_rows: 10000, paste_from_data: "allow",
  import_max_mb: 100, export_max_rows: 1000000, refresh_schedules: "allow",
};
const SCHEDULE = { cadence: "daily", minute: 15, hour: 8, weekday: null, timezone: "Asia/Bangkok" };
const ITEM = {
  workbook_id: "w1", workbook_name: "Revenue by region", owner_id: "u1", owner_name: "Lan Pham", schedule: SCHEDULE,
  enabled: true, next_run_at: "2026-12-24T01:15:00Z",
  status: { state: "ok", at: "2026-12-23T01:00:00Z", via: "schedule", tabs: [] },
};

function reply(items: unknown[] = [ITEM]) {
  h.reply = (path, init) => {
    const method = init?.method ?? "GET";
    if (path.includes("/sheets/schedules")) return { items };
    if (path.includes("/sheets/settings")) return method === "PUT" ? SETTINGS : SETTINGS;
    if (method === "PUT" && path.includes("/refresh")) return {};
    return undefined;
  };
}

function renderPage() {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/ws/eng/admin/sheets"]}>
          <Routes>
            <Route path="/ws/:workspace/admin/sheets" element={<SheetsSettings />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  h.calls = [];
  h.perms = undefined;
  h.coeditAvailable = true;
  reply();
});

describe("SheetsSettings: limits", () => {
  it("shows the three new fields with their values and helper text", async () => {
    renderPage();
    expect(await screen.findByLabelText("Largest import (MB)")).toHaveValue(100);
    expect(screen.getByLabelText("Most rows in one export")).toHaveValue(1000000);
    expect(screen.getByRole("combobox", { name: "Refresh schedules" })).toHaveTextContent("Allowed");
    expect(screen.getAllByText(/1 to 100 MB.*only be lowered/i).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/1 to 1,000,000 rows.*only be lowered/i).length).toBeGreaterThan(0);
  });

  it("refuses a value above the default and sends nothing", async () => {
    const user = userEvent.setup();
    renderPage();
    const field = await screen.findByLabelText("Largest import (MB)");
    await user.clear(field);
    await user.type(field, "101");
    expect(screen.getByText("Enter a whole number from 1 to 100.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save limits" })).toBeDisabled();
    expect(h.calls.filter((c) => c.method === "PUT")).toEqual([]);
  });

  it("refuses an export cap above 1,000,000 and zero", async () => {
    const user = userEvent.setup();
    renderPage();
    const field = await screen.findByLabelText("Most rows in one export");
    await user.clear(field);
    await user.type(field, "1000001");
    expect(screen.getByText("Enter a whole number from 1 to 1,000,000.")).toBeInTheDocument();
    await user.clear(field);
    await user.type(field, "0");
    expect(screen.getByRole("button", { name: "Save limits" })).toBeDisabled();
  });

  it.each([
    ["Largest import (MB)", "1.5", "Enter a whole number from 1 to 100."],
    ["Most rows in one export", "1000.5", "Enter a whole number from 1 to 1,000,000."],
  ])("refuses a non-integer in %s (%s)", async (label, typed, message) => {
    const user = userEvent.setup();
    renderPage();
    const field = await screen.findByLabelText(label);
    await user.clear(field);
    await user.type(field, typed);
    expect(screen.getByText(message)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save limits" })).toBeDisabled();
  });

  it("saves a lowered value together with the other two fields", async () => {
    const user = userEvent.setup();
    renderPage();
    const field = await screen.findByLabelText("Largest import (MB)");
    await user.clear(field);
    await user.type(field, "25");
    await user.click(screen.getByRole("button", { name: "Save limits" }));
    await waitFor(() => expect(h.calls.find((c) => c.method === "PUT")).toBeDefined());
    const put = h.calls.find((c) => c.method === "PUT")!;
    expect(put.path).toContain("/v1/ws/eng/sheets/settings");
    expect(put.body).toEqual({ import_max_mb: 25, export_max_rows: 1000000, refresh_schedules: "allow" });
  });

  it("blocks new schedules from the picker", async () => {
    const user = userEvent.setup();
    renderPage();
    await user.click(await screen.findByRole("combobox", { name: "Refresh schedules" }));
    await user.click(await screen.findByRole("option", { name: "Blocked" }));
    await user.click(screen.getByRole("button", { name: "Save limits" }));
    await waitFor(() => expect(h.calls.find((c) => c.method === "PUT")?.body).toMatchObject({ refresh_schedules: "block" }));
  });

  it("keeps what was typed and shows the server's words when the save fails", async () => {
    const user = userEvent.setup();
    renderPage();
    const field = await screen.findByLabelText("Largest import (MB)");
    h.reply = (path, init) => {
      if ((init?.method ?? "GET") === "PUT") return new ApiError(403, "Only a workspace admin can change this.", "forbidden");
      return path.includes("/schedules") ? { items: [] } : SETTINGS;
    };
    await user.clear(field);
    await user.type(field, "25");
    await user.click(screen.getByRole("button", { name: "Save limits" }));
    expect(await screen.findByText("Only a workspace admin can change this.")).toBeInTheDocument();
    expect(field).toHaveValue(25);
  });
});

describe("SheetsSettings: who may save", () => {
  it("keeps Save off with the reason for a sheet:manage holder without workspace:manage_members", async () => {
    const user = userEvent.setup();
    h.perms = ["sheet:read", "sheet:write", "sheet:manage"];
    renderPage();
    const field = await screen.findByLabelText("Largest import (MB)");
    await user.clear(field);
    await user.type(field, "25");
    expect(screen.getByRole("button", { name: "Save limits" })).toBeDisabled();
    expect(await screen.findByText("Only a workspace admin can change these limits.")).toBeInTheDocument();
    expect(h.calls.some((c) => c.method === "PUT")).toBe(false);
  });
});

describe("SheetsSettings: edit together (T16)", () => {
  it("says what changes, shows Off by default, and saves On as coedit", async () => {
    const user = userEvent.setup();
    reply();
    renderPage();
    const pick = await screen.findByRole("combobox", { name: "Edit together" });
    expect(pick).toHaveTextContent("Off");
    expect(screen.getAllByText(/one person edits a workbook at a time/i).length).toBeGreaterThan(0);
    await user.click(pick);
    await user.click(await screen.findByRole("option", { name: "On" }));
    await user.click(screen.getByRole("button", { name: "Save limits" }));
    await waitFor(() => expect(h.calls.find((c) => c.method === "PUT")).toBeDefined());
    expect(h.calls.find((c) => c.method === "PUT")!.body).toMatchObject({ coedit: "on" });
  });

  it("shows the server's 'needs document schema 2' words and keeps what was picked", async () => {
    const user = userEvent.setup();
    h.reply = (path, init) => {
      if ((init?.method ?? "GET") === "PUT") {
        return new ApiError(400, "Editing together needs document schema 2 (sheets.doc_schema)", "invalid_input", {
          error: "Editing together needs document schema 2 (sheets.doc_schema)",
          code: "invalid_input",
          details: { field: "coedit" },
        });
      }
      return path.includes("/schedules") ? { items: [] } : { ...SETTINGS, coedit: "off" };
    };
    renderPage();
    await user.click(await screen.findByRole("combobox", { name: "Edit together" }));
    await user.click(await screen.findByRole("option", { name: "On" }));
    await user.click(screen.getByRole("button", { name: "Save limits" }));
    expect(await screen.findByText("Editing together needs document schema 2 (sheets.doc_schema)")).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Edit together" })).toHaveTextContent("On");
  });

  it("shows On when the server has it on", async () => {
    h.reply = (path) => (path.includes("/schedules") ? { items: [] } : { ...SETTINGS, coedit: "on" });
    renderPage();
    expect(await screen.findByRole("combobox", { name: "Edit together" })).toHaveTextContent("On");
  });

  it("hides the row until the switch-on turns it on", async () => {
    h.coeditAvailable = false;
    renderPage();
    await screen.findByLabelText("Largest import (MB)");
    expect(screen.queryByRole("combobox", { name: "Edit together" })).toBeNull();
    expect(screen.queryByText(/edit together/i)).toBeNull();
  });

  it("appears when the switch-on flag is on and the server has it on", async () => {
    h.coeditAvailable = true;
    h.reply = (path) => (path.includes("/schedules") ? { items: [] } : { ...SETTINGS, coedit: "on" });
    renderPage();
    expect(await screen.findByRole("combobox", { name: "Edit together" })).toHaveTextContent("On");
  });
});

describe("SheetsSettings: schedules", () => {
  it("lists workbook, owner, cadence text, next run and last status", async () => {
    renderPage();
    const row = (await screen.findByText("Revenue by region")).closest("tr")!;
    expect(within(row).getByText("Lan Pham")).toBeInTheDocument();
    expect(within(row).getByText("Daily at 08:15")).toBeInTheDocument();
    expect(within(row).getByText(/Asia\/Bangkok/)).toBeInTheDocument();
    expect(within(row).getByText(/08:15/, { selector: "time" })).toHaveAttribute("datetime", "2026-12-24T01:15:00Z");
    expect(within(row).getByText("Succeeded")).toBeInTheDocument();
  });

  it("shows a failed last run and a workbook that has not run yet", async () => {
    reply([
      { ...ITEM, status: { ...ITEM.status, state: "failed" } },
      { ...ITEM, workbook_id: "w2", workbook_name: "Churn", status: null, next_run_at: null },
    ]);
    renderPage();
    expect(await screen.findByText("Failed")).toBeInTheDocument();
    const row = screen.getByText("Churn").closest("tr")!;
    expect(within(row).getByText("Not run yet")).toBeInTheDocument();
  });

  it("says so when there are no schedules", async () => {
    reply([]);
    renderPage();
    expect(await screen.findByText("No schedules yet")).toBeInTheDocument();
    expect(screen.getByText(/An owner can schedule a refresh from the workbook's refresh settings/)).toBeInTheDocument();
  });

  it("Pause sends the same schedule with enabled false, and nothing else changed", async () => {
    const user = userEvent.setup();
    renderPage();
    const row = (await screen.findByText("Revenue by region")).closest("tr")!;
    await user.click(within(row).getByRole("button", { name: "Pause Revenue by region" }));
    await waitFor(() => expect(h.calls.find((c) => c.method === "PUT" && c.path.includes("/refresh"))).toBeDefined());
    const put = h.calls.find((c) => c.method === "PUT" && c.path.includes("/refresh"))!;
    expect(put.path).toContain("/v1/ws/eng/sheets/w1/refresh");
    expect(put.body).toEqual({ mode: "scheduled", schedule: SCHEDULE, enabled: false });
  });

  it("a paused schedule shows Paused and offers no Pause", async () => {
    reply([{ ...ITEM, enabled: false, next_run_at: null }]);
    renderPage();
    const row = (await screen.findByText("Revenue by region")).closest("tr")!;
    expect(within(row).getByText("Paused")).toBeInTheDocument();
    expect(within(row).queryByRole("button", { name: /Pause/ })).toBeNull();
  });

  it("shows the section refusal when the server answers 403 for the schedules list", async () => {
    h.reply = (path) => (path.includes("/schedules") ? new ApiError(403, "forbidden", "forbidden") : SETTINGS);
    renderPage();
    expect(await screen.findByText("You don't have access to this section.")).toBeInTheDocument();
    expect(screen.queryByRole("columnheader", { name: "Workbook" })).toBeNull();
  });

  it("shows an error, not the refusal, when the list fails for another reason", async () => {
    h.reply = (path) => (path.includes("/schedules") ? new ApiError(500, "boom", "internal") : SETTINGS);
    renderPage();
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(screen.queryByText("You don't have access to this section.")).toBeNull();
  });
});
