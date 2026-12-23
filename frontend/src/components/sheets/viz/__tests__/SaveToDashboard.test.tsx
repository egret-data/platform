import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ApiError } from "@/api/client";
import { SaveToDashboard } from "../SaveToDashboard";

const perms = { held: ["dashboard:manage"] as string[] };
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p?: string | readonly string[]) =>
    p === undefined || (typeof p === "string" ? perms.held.includes(p) : p.some(x => perms.held.includes(x))),
}));

type Row = { id: string; name: string; description: string; can_manage?: boolean };
const list = { rows: [] as Row[], error: null as unknown, isLoading: false };
vi.mock("@/api/dashboards", () => ({
  useDashboards: () => ({ data: list.isLoading ? undefined : list.rows, error: list.error, isLoading: list.isLoading }),
}));

const addCard = vi.fn<(...a: unknown[]) => Promise<unknown>>();
vi.mock("@/api/generated/dashboards/dashboards", () => ({
  dashboardsDbAddSheetChartCard: (...a: unknown[]) => addCard(...a),
  getDashboardsDbGetQueryKey: (ws: string, id: string) => [`/api/ws/${ws}/dashboards/${id}`],
}));
const onDashboards = vi.fn<(...a: unknown[]) => Promise<unknown>>();
vi.mock("@/api/generated/sheets/sheets", () => ({
  sheetsListWorkbookDashboards: (...a: unknown[]) => onDashboards(...a),
  getSheetsListWorkbookDashboardsQueryKey: (ws: string, id: string) => [`/api/v1/ws/${ws}/sheets/${id}/dashboards`],
}));

const ops: Row = { id: "d1", name: "Sales overview", description: "", can_manage: true };
const board: Row = { id: "d2", name: "Board pack", description: "", can_manage: true };
const readOnly: Row = { id: "d3", name: "Exec summary", description: "", can_manage: false };

function renderSave() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/eng/sheets/wb1"]}>
        <Routes>
          <Route path="/explore/:workspace/sheets/:id" element={<SaveToDashboard workbookId="wb1" tabKey="t4" tabName="Revenue chart" />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

async function openDialog() {
  await userEvent.click(screen.getByRole("button", { name: "Save to dashboard" }));
  return screen.findByRole("dialog");
}

describe("Save to dashboard", () => {
  beforeEach(() => {
    perms.held = ["dashboard:manage"];
    list.rows = [ops, board, readOnly];
    list.error = null;
    list.isLoading = false;
    addCard.mockReset();
    onDashboards.mockReset();
    onDashboards.mockResolvedValue({ status: 200, data: { items: [] } });
  });

  it("is disabled with the reason when the user may not manage dashboards", () => {
    perms.held = [];
    renderSave();
    const button = screen.getByRole("button", { name: "Save to dashboard" });
    expect(button).toBeDisabled();
    expect(button).toHaveAccessibleDescription("You need permission to edit dashboards to add this chart to one.");
    expect(button).toHaveAttribute("title", "You need permission to edit dashboards to add this chart to one.");
  });

  it("lists only the dashboards the user may manage", async () => {
    renderSave();
    await openDialog();
    expect(screen.getByRole("radio", { name: "Sales overview" })).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Board pack" })).toBeInTheDocument();
    expect(screen.queryByRole("radio", { name: "Exec summary" })).toBeNull();
    expect(screen.queryByText("Exec summary")).toBeNull();
  });

  it("says so when no dashboard can be edited", async () => {
    list.rows = [readOnly];
    renderSave();
    await openDialog();
    expect(screen.getByText("You cannot edit any dashboard. Create one, or ask a dashboard owner for edit access.")).toBeInTheDocument();
    expect(screen.queryByRole("radio")).toBeNull();
    expect(screen.getByRole("button", { name: "Add to dashboard" })).toBeDisabled();
  });

  it("keeps Add disabled with a reason until a dashboard is picked", async () => {
    renderSave();
    await openDialog();
    const add = screen.getByRole("button", { name: "Add to dashboard" });
    expect(add).toBeDisabled();
    expect(add).toHaveAccessibleDescription("Pick a dashboard first.");
  });

  it("posts cards/sheet-chart and links to the dashboard after save", async () => {
    addCard.mockResolvedValue({ status: 200, data: { id: "k9", card_type: "sheet_chart" } });
    renderSave();
    await openDialog();
    await userEvent.click(screen.getByRole("radio", { name: "Sales overview" }));
    await userEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    expect(await screen.findByText(/Added to Sales overview/)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open" })).toHaveAttribute("href", "/explore/eng/dashboards/d1");
    expect(addCard).toHaveBeenCalledTimes(1);
    expect(addCard).toHaveBeenCalledWith("eng", "d1", { workbook_id: "wb1", tab_key: "t4", dashboard_tab_id: null });
  });

  it("a double click on Add posts once", async () => {
    let resolve!: (v: unknown) => void;
    addCard.mockReturnValue(new Promise(r => { resolve = r; }));
    renderSave();
    await openDialog();
    await userEvent.click(screen.getByRole("radio", { name: "Sales overview" }));
    const add = screen.getByRole("button", { name: "Add to dashboard" });
    await userEvent.click(add);
    await userEvent.click(add);
    expect(addCard).toHaveBeenCalledTimes(1);
    resolve({ status: 200, data: { id: "k9" } });
    expect(await screen.findByText(/Added to Sales overview/)).toBeInTheDocument();
  });

  it("marks a dashboard that already has this chart, and saving it again still works", async () => {
    onDashboards.mockResolvedValue({ status: 200, data: { items: [{ dashboard_id: "d1", name: "Sales overview", tab_keys: ["t4"] }, { dashboard_id: "d2", name: "Board pack", tab_keys: ["t9"] }] } });
    addCard.mockResolvedValue({ status: 200, data: { id: "k10" } });
    renderSave();
    await openDialog();
    expect(await screen.findByText("Already has this chart")).toBeInTheDocument();
    expect(screen.getAllByText("Already has this chart")).toHaveLength(1);
    await userEvent.click(screen.getByRole("radio", { name: /Sales overview/ }));
    await userEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    expect(await screen.findByText(/Added to Sales overview/)).toBeInTheDocument();
  });

  it("a network error says so in plain words and keeps the pick", async () => {
    addCard.mockRejectedValue(new TypeError("Failed to fetch"));
    renderSave();
    await openDialog();
    await userEvent.click(screen.getByRole("radio", { name: "Board pack" }));
    await userEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not reach the server. Check your connection and try again.");
    expect(screen.getByRole("radio", { name: "Board pack" })).toBeChecked();
    expect(screen.getByRole("button", { name: "Add to dashboard" })).toBeEnabled();
  });

  it("a 403 from the server shows its sentence", async () => {
    addCard.mockRejectedValue(new ApiError(403, "You cannot edit Board pack.", "forbidden"));
    renderSave();
    await openDialog();
    await userEvent.click(screen.getByRole("radio", { name: "Board pack" }));
    await userEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("You cannot edit Board pack.");
  });

  it("a 500 never shows the raw body", async () => {
    addCard.mockRejectedValue(new ApiError(500, "thread panicked at crates/egret-bi/src/routes.rs:88", "internal"));
    renderSave();
    await openDialog();
    await userEvent.click(screen.getByRole("radio", { name: "Board pack" }));
    await userEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/Something went wrong on the server/);
    expect(alert).not.toHaveTextContent(/panicked/);
  });

  it("the dashboards list failing shows the error, not an empty list", async () => {
    list.rows = [];
    list.error = new TypeError("Failed to fetch");
    renderSave();
    await openDialog();
    expect(screen.getByRole("alert")).toHaveTextContent("Could not reach the server. Check your connection and try again.");
    expect(screen.queryByText(/You cannot edit any dashboard/)).toBeNull();
  });

  it("the workbook-dashboards lookup failing does not block saving", async () => {
    onDashboards.mockRejectedValue(new ApiError(501, "not implemented", "not_implemented"));
    addCard.mockResolvedValue({ status: 200, data: { id: "k9" } });
    renderSave();
    await openDialog();
    await userEvent.click(screen.getByRole("radio", { name: "Sales overview" }));
    await userEvent.click(screen.getByRole("button", { name: "Add to dashboard" }));
    await waitFor(() => expect(addCard).toHaveBeenCalledTimes(1));
    expect(await screen.findByText(/Added to Sales overview/)).toBeInTheDocument();
  });
});
