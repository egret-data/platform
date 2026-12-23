import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/api/hooks", () => ({
  useMyWorkspaces: () => ({
    data: [{
      id: "w1", slug: "eng", name: "Eng", features: ["datasets", "charts"],
      permissions: ["dataset:read", "chart:read", "dataset:manage", "chart:manage", "query:run"],
    }],
  }),
}));
vi.mock("@/auth/useAuth", () => ({ useAuth: () => ({ me: { platform_roles: [], permissions: [] } }) }));

// A physical dataset: the edit form has no SQL editor, only Name and Description.
const detail = {
  id: "ds1", name: "Orders", description: "", database_id: "db1", kind: "physical", catalog: "c",
  schema: "s", table: "orders", sql: null, updated_at: "2026-10-21T00:00:00Z",
  columns: [], metrics: [],
  certified: false, certified_by: "", certification_details: "", deleted_at: null,
};

vi.mock("@/api/datasets", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/datasets")>()),
  useDataset: () => ({ data: detail, isLoading: false, isError: false }),
  useRefreshDataset: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useUpdateDataset: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useSetDatasetCertification: () => ({ mutateAsync: vi.fn(), isPending: false }),
  useDatasetUsage: () => ({ data: { charts: [], dashboards: [] }, isLoading: false, isError: false }),
  useDatasetMutations: () => Object.fromEntries(
    ["addColumn", "updateColumn", "deleteColumn", "addMetric", "updateMetric", "deleteMetric"]
      .map((k) => [k, { mutateAsync: vi.fn(), isPending: false }]),
  ),
}));

import DatasetDetail from "../DatasetDetail";

let confirmSpy: ReturnType<typeof vi.spyOn>;
beforeEach(() => {
  vi.clearAllMocks();
  confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);
});
afterEach(() => confirmSpy.mockRestore());

function renderAt() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/datasets/ds1"]}>
          <Routes><Route path="/explore/:workspace/datasets/:id" element={<DatasetDetail />} /></Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

async function editName(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getAllByRole("button", { name: "Edit" })[0]);
  const name = screen.getByLabelText("Name");
  await user.clear(name);
  await user.type(name, "Orders v2");
}

describe("DatasetDetail: Cancel with unsaved edits asks in an in-app dialog (#1275)", () => {
  it("leaves a clean form at once, without a dialog", async () => {
    const user = userEvent.setup();
    renderAt();
    await user.click(screen.getAllByRole("button", { name: "Edit" })[0]);
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(screen.queryByLabelText("Name")).toBeNull();
    expect(confirmSpy).not.toHaveBeenCalled();
  });

  it("keeps the form and its edits when the dialog is cancelled", async () => {
    const user = userEvent.setup();
    renderAt();
    await editName(user);
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByText("Discard unsaved changes?")).toBeInTheDocument();
    expect(screen.getByLabelText("Name")).toHaveValue("Orders v2");
    await user.click(within(dialog).getByRole("button", { name: "Keep editing" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(screen.getByLabelText("Name")).toHaveValue("Orders v2");
    expect(confirmSpy).not.toHaveBeenCalled();
  });

  it("closes the form only after Discard is confirmed", async () => {
    const user = userEvent.setup();
    renderAt();
    await editName(user);
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    const dialog = await screen.findByRole("alertdialog");
    await user.click(within(dialog).getByRole("button", { name: "Discard changes" }));
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(screen.queryByLabelText("Name")).toBeNull();
    expect(screen.getByRole("heading", { level: 1, name: "Orders" })).toBeInTheDocument();
    expect(confirmSpy).not.toHaveBeenCalled();
  });
});
