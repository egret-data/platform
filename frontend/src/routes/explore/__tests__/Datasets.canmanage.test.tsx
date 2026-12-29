import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { toast } from "sonner";

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
const folderRemoveMock = vi.fn().mockResolvedValue(undefined);
let folders: { id: string; name: string }[] = [];

const perms = vi.hoisted(() => ({ list: undefined as string[] | undefined }));
vi.mock("@/api/hooks", () => ({
  useMyWorkspaces: () => ({
    data: [{
      id: "w1", slug: "eng", name: "Eng", features: ["datasets"],
      ...(perms.list ? { permissions: perms.list } : {}),
    }],
  }),
}));

const row = {
  id: "d1", name: "Orders", description: "", database_id: "db1", kind: "virtual",
  catalog: null, schema: null, table: null, column_count: 3, updated_at: "2026-06-21T00:00:00Z",
  folder_id: null, bookmarked: false, certified: false,
};
vi.mock("@/api/datasets", async (orig) => ({
  ...(await orig<typeof import("@/api/datasets")>()),
  useDatasetUsage: () => ({ data: { charts: [], dashboards: [] }, isPending: false, isError: false }),
  useDatasetsUsage: () => ({ byId: {}, isPending: false, isError: false }),
  useDuplicateDataset: () => ({ mutate: vi.fn(), isPending: false }),
  useDatasets: () => ({ data: [row], isLoading: false, isError: false }),
  useDataset: () => ({ data: undefined }),
  useDeleteDataset: () => ({ mutateAsync: vi.fn() }),
  useDatasetListMutations: () => ({
    trash: { mutateAsync: vi.fn() },
    restore: { mutateAsync: vi.fn() },
    addBookmark: { mutateAsync: vi.fn() },
    removeBookmark: { mutateAsync: vi.fn() },
  }),
  useRefreshDataset: () => ({ isPending: false, mutateAsync: vi.fn() }),
}));
vi.mock("@/api/sqllab", () => ({ useDatabases: () => ({ data: [] }) }));
vi.mock("@/api/folders", () => ({
  useFolders: () => ({ data: folders }),
  useSetFolder: () => ({ mutateAsync: vi.fn() }),
  useFolderMutations: () => ({
    create: { mutateAsync: vi.fn() },
    rename: { mutateAsync: vi.fn() },
    remove: { mutateAsync: folderRemoveMock },
  }),
}));
vi.mock("@/components/dataset/CreateDatasetDialog", () => ({ CreateDatasetDialog: () => null }));

import Datasets from "../Datasets";

const VIEWER = ["dataset:read", "chart:read"];
const EDITOR = ["dataset:read", "chart:read", "dataset:manage", "chart:manage", "query:run"];

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  perms.list = VIEWER;
  folders = [];
});

function renderList() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/datasets"]}>
          <Routes><Route path="/explore/:workspace/datasets" element={<Datasets />} /></Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("KI-381: Datasets list write controls follow dataset:manage", () => {
  it("withholds Create, New folder and Bulk select from a Viewer", () => {
    renderList();
    expect(screen.getByText("Orders")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Create" })).toBeNull();
    expect(screen.queryByRole("button", { name: "New folder" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Bulk select" })).toBeNull();
    // KI-441: the trashed list is dataset:manage-only, so a Viewer must not get the switch.
    expect(screen.queryByRole("button", { name: "Trash" })).toBeNull();
  });

  it("keeps Open in the row menu for a Viewer and drops the mutations", async () => {
    const user = userEvent.setup();
    renderList();
    await user.click(screen.getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Open" })).toBeInTheDocument();
    for (const gone of ["Edit", "Refresh", "Duplicate", "Move to Trash"]) {
      expect(screen.queryByRole("menuitem", { name: gone })).toBeNull();
    }
  });

  it("offers the controls to an Editor", async () => {
    const user = userEvent.setup();
    perms.list = EDITOR;
    renderList();
    expect(screen.getByRole("button", { name: "Create" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New folder" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Bulk select" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Trash" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Edit" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Move to Trash" })).toBeInTheDocument();
  });

  it("offers the controls when the server sends no permissions field", () => {
    perms.list = undefined;
    renderList();
    expect(screen.getByRole("button", { name: "Create" })).toBeInTheDocument();
  });

  it("shows the server's sentence when a folder delete is refused", async () => {
    const refusal = "You need write access to this folder.";
    perms.list = EDITOR;
    folders = [{ id: "f1", name: "F1" }];
    folderRemoveMock.mockRejectedValueOnce(Object.assign(new Error(refusal), { status: 403 }));
    const user = userEvent.setup();
    renderList();
    await user.click(screen.getByRole("button", { name: "Folder F1 actions" }));
    await user.click(await screen.findByRole("menuitem", { name: "Delete" }));
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(refusal));
  });
});
