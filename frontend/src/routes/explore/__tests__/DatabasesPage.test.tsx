import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
import { toast } from "sonner";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";

// ── Mock factories ────────────────────────────────────────────────────────────
const secretsMock = vi.hoisted(() => vi.fn());
const databasesMock = vi.fn();
const createMutateAsync = vi.fn();
const createMutation = vi.fn();
const updateMutateAsync = vi.fn();
const updateMutation = vi.fn();
const deleteMutate = vi.fn();
const deleteMutation = vi.fn();
const testMutateAsync = vi.fn();
const testMutation = vi.fn();
const wsEngineViewMock = vi.fn();
const canManageMock = vi.fn(() => true);
vi.mock("@/hooks/useWorkspaceFeatures", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/hooks/useWorkspaceFeatures")>()),
  useWorkspacePermission: () => canManageMock,
}));

vi.mock("@/api/databases", async (importOriginal) => ({
  isFullConnection: (await importOriginal<typeof import("@/api/databases")>()).isFullConnection,
  useDatabases: () => databasesMock(),
  useCreateDatabase: () => createMutation(),
  useUpdateDatabase: () => updateMutation(),
  useDeleteDatabase: () => deleteMutation(),
  useTestDatabase: () => testMutation(),
  useWsEngineView: (ws: string, engineId: string, opts?: { enabled?: boolean }) => wsEngineViewMock(ws, engineId, opts),
}));

// SecretPicker pulls the named-secrets list; stub it so the Select renders.
vi.mock("@/api/secrets", () => ({
  useSecrets: () => secretsMock(),
}));

import DatabasesPage from "@/routes/explore/DatabasesPage";

// Drive the SecretPicker: pick "New secret" via the hidden native <select>,
// then fill the revealed name + value inputs.
async function fillNewSecret(name: string, value: string) {
  const native = Array.from(
    document.querySelectorAll<HTMLSelectElement>("select"),
  ).find((s) => Array.from(s.options).some((o) => o.value === "__new__"));
  if (!native) throw new Error("SecretPicker native select not found");
  fireEvent.change(native, { target: { value: "__new__" } });
  await waitFor(() => screen.getByLabelText(/new secret name/i));
  fireEvent.change(screen.getByLabelText(/new secret name/i), {
    target: { value: name },
  });
  fireEvent.change(screen.getByLabelText(/new secret value/i), {
    target: { value },
  });
}

function selectSecretOption(value: string) {
  const native = Array.from(document.querySelectorAll<HTMLSelectElement>("select"))
    .find((s) => Array.from(s.options).some((o) => o.value === value));
  if (!native) throw new Error(`SecretPicker option ${value} not found`);
  fireEvent.change(native, { target: { value } });
}

// ── Render helper ─────────────────────────────────────────────────────────────
function renderAt() {
  const qc = new QueryClient();
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/eng/databases"]}>
        <Routes>
          <Route path="/explore/:workspace/databases" element={<DatabasesPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

// ── Fixtures ──────────────────────────────────────────────────────────────────
const mockDb1 = {
  id: "db-1",
  name: "prod-trino",
  engine: "trino",
  host: "trino.corp.local",
  port: 8080,
  options: { user: "svc", catalog: "iceberg", database: "analytics", http_scheme: "https" },
  has_secret: true,
  status: "ok",
};

const mockDb2 = {
  id: "db-2",
  name: "warehouse-sr",
  engine: "starrocks",
  host: "starrocks.corp.local",
  port: 9030,
  options: {},
  has_secret: false,
  status: "error",
};

// ── Setup ─────────────────────────────────────────────────────────────────────
beforeEach(() => {
  secretsMock.mockReset();
  secretsMock.mockReturnValue({
    data: [{ id: "sec-1", name: "existing-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" }],
    isLoading: false,
    isError: false,
    error: null,
  });
  databasesMock.mockReset();
  createMutation.mockReset();
  updateMutation.mockReset();
  deleteMutation.mockReset();
  testMutation.mockReset();
  createMutateAsync.mockReset();
  updateMutateAsync.mockReset();
  deleteMutate.mockReset();
  testMutateAsync.mockReset();
  wsEngineViewMock.mockReset();
  canManageMock.mockReset();
  canManageMock.mockReturnValue(true);

  databasesMock.mockReturnValue({
    data: [mockDb1, mockDb2],
    isLoading: false,
    isError: false,
    error: null,
  });

  // Default: no provisioned engine detail (overridden per-test).
  wsEngineViewMock.mockReturnValue({ data: undefined, isLoading: false });

  createMutation.mockReturnValue({
    mutateAsync: createMutateAsync,
    isPending: false,
    reset: vi.fn(),
  });
  updateMutation.mockReturnValue({
    mutateAsync: updateMutateAsync,
    isPending: false,
    reset: vi.fn(),
  });
  deleteMutation.mockReturnValue({ mutate: deleteMutate, isPending: false });
  testMutation.mockReturnValue({ mutateAsync: testMutateAsync, isPending: false });

  createMutateAsync.mockResolvedValue(mockDb1);
  updateMutateAsync.mockResolvedValue(mockDb1);
  deleteMutate.mockResolvedValue(undefined);
  testMutateAsync.mockResolvedValue({ ok: true });
});

describe("DatabasesPage", () => {
  // ── List rendering ────────────────────────────────────────────────────────

  it("renders databases with name, engine, host:port, status, and secret badges", () => {
    renderAt();

    expect(screen.getByText("prod-trino")).toBeInTheDocument();
    expect(screen.getByText("trino.corp.local:8080")).toBeInTheDocument();
    // engine badges
    expect(screen.getAllByText("trino").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("starrocks")).toBeInTheDocument();
    // status badges (humanized labels; raw "ok"/"error" only survive as SummaryStrip counts)
    expect(screen.getByText("Healthy")).toBeInTheDocument();
    expect(screen.getByText("Error")).toBeInTheDocument();
    // secret badges
    expect(screen.getByText("Configured")).toBeInTheDocument();
    expect(screen.getByText("Not set")).toBeInTheDocument();

    expect(screen.getByText("warehouse-sr")).toBeInTheDocument();
    expect(screen.getByText("starrocks.corp.local:9030")).toBeInTheDocument();
  });

  it("does not render the secret as plaintext anywhere", () => {
    renderAt();
    expect(screen.queryByText(/SUPER_SECRET/i)).not.toBeInTheDocument();
    // The DTO carries no plaintext secret; only the has_secret badge is shown.
    expect(screen.queryByDisplayValue(/SUPER_SECRET/i)).not.toBeInTheDocument();
  });

  it("shows empty state when no databases exist", () => {
    databasesMock.mockReturnValue({
      data: [],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();
    expect(screen.getByText("No connections yet.")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: /Add connection/ }).length).toBeGreaterThan(0);
  });

  it("tells a non-admin to ask an admin, and shows no Add button, on an empty list (KI-243)", () => {
    canManageMock.mockReturnValue(false);
    databasesMock.mockReturnValue({ data: [], isLoading: false, isError: false, error: null });
    renderAt();
    expect(canManageMock).toHaveBeenCalledWith("workspace:manage_members");
    expect(screen.getByText("No connections yet.")).toBeInTheDocument();
    expect(screen.getByText("Ask a workspace admin to add one.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Add connection/ })).not.toBeInTheDocument();
  });

  it("shows skeleton while loading", () => {
    databasesMock.mockReturnValue({
      data: undefined,
      isLoading: true,
      isError: false,
      error: null,
    });
    renderAt();
    expect(screen.queryByText("prod-trino")).not.toBeInTheDocument();
  });

  // ── 403 ───────────────────────────────────────────────────────────────────

  it("shows workspace-admin notice on 403", () => {
    databasesMock.mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: { status: 403 },
    });
    renderAt();

    // The shared refusal (KI-231).
    expect(screen.getByRole("heading", { level: 2, name: "You don't have access to this section." })).toBeInTheDocument();
    expect(screen.getByText("Only a workspace admin can manage connections.")).toBeInTheDocument();
    expect(screen.queryByText("Add connection")).not.toBeInTheDocument();
  });

  // KI-159: a member with query:run or dataset:read now gets 200 with the
  // redacted rows; this management page must not render them as connections.
  it("shows the workspace-admin notice for the redacted non-admin listing", () => {
    databasesMock.mockReturnValue({
      data: [{ id: "db-1", name: "prod-trino", engine: "trino", delegated: false }],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();

    // The shared refusal (KI-231).
    expect(screen.getByRole("heading", { level: 2, name: "You don't have access to this section." })).toBeInTheDocument();
    expect(screen.getByText("Only a workspace admin can manage connections.")).toBeInTheDocument();
    expect(screen.queryByText("prod-trino")).not.toBeInTheDocument();
    expect(screen.queryByText("Add connection")).not.toBeInTheDocument();
  });

  // ── Add dialog ────────────────────────────────────────────────────────────

  it("calls createMutation with engine/host/port/options/secret payload on Add submit", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "new-db" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "db.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });
    fireEvent.change(screen.getByLabelText(/^user$/i), { target: { value: "alice" } });
    fireEvent.change(screen.getByLabelText(/^catalog$/i), { target: { value: "iceberg" } });
    fireEvent.change(screen.getByLabelText(/^schema$/i), { target: { value: "public" } });
    await fillNewSecret("db-secret", "pw123");

    fireEvent.click(screen.getByRole("button", { name: /add connection/i, hidden: false }));

    await waitFor(() => {
      expect(createMutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({
          name: "new-db",
          engine: "trino",
          host: "db.example.com",
          port: 8080,
          new_secret: { name: "db-secret", value: "pw123" },
          options: expect.objectContaining({
            user: "alice",
            catalog: "iceberg",
            database: "public",
          }),
        }),
      );
    });
  });

  it("blocks saving when the chosen secret disappears from the loaded list (create)", async () => {
    secretsMock.mockReturnValue({
      data: [
        { id: "sec-1", name: "existing-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" },
        { id: "sec-2", name: "deleted-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" },
      ],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));
    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));
    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "new-db" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "db.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });

    selectSecretOption("sec-2");
    secretsMock.mockReturnValue({
      data: [{ id: "sec-1", name: "existing-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" }],
      isLoading: false,
      isError: false,
      error: null,
    });
    // Another edit re-renders the dialog, so the picker sees the refreshed list.
    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "new-db-2" } });

    await waitFor(() => {
      expect(screen.getByText(/no longer exists/i)).toBeInTheDocument();
    });
    expect(screen.getByLabelText("Secret")).toHaveTextContent("Select a secret");

    const save = screen.getByRole("button", { name: /add connection/i, hidden: false });
    expect(save).toBeDisabled();
    fireEvent.click(save);
    const form = screen.getByLabelText("Secret").closest("form");
    if (!form) throw new Error("form not found");
    fireEvent.submit(form);
    expect(createMutateAsync).not.toHaveBeenCalled();

    selectSecretOption("sec-1");
    await waitFor(() => expect(save).toBeEnabled());
    fireEvent.click(save);
    await waitFor(() => expect(createMutateAsync).toHaveBeenCalled());
    expect(createMutateAsync.mock.calls[0][0].secret_id).toBe("sec-1");
  });

  it("blocks saving when the chosen secret disappears from the loaded list (edit)", async () => {
    secretsMock.mockReturnValue({
      data: [
        { id: "sec-1", name: "existing-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" },
        { id: "sec-2", name: "deleted-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" },
      ],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();
    fireEvent.click(screen.getAllByRole("button", { name: /^edit/i })[0]);
    await waitFor(() => screen.getByText("Edit connection"));
    selectSecretOption("sec-2");
    secretsMock.mockReturnValue({
      data: [{ id: "sec-1", name: "existing-secret", used_by: 0, created_at: "2025-01-01T00:00:00Z" }],
      isLoading: false,
      isError: false,
      error: null,
    });
    fireEvent.change(screen.getByDisplayValue("trino.corp.local"), { target: { value: "new-host" } });

    await waitFor(() => {
      expect(screen.getByText(/no longer exists/i)).toBeInTheDocument();
    });
    const save = screen.getByRole("button", { name: /save changes/i });
    expect(save).toBeDisabled();
    fireEvent.click(save);
    const form = screen.getByLabelText("Secret").closest("form");
    if (!form) throw new Error("form not found");
    fireEvent.submit(form);
    expect(updateMutateAsync).not.toHaveBeenCalled();

    selectSecretOption("sec-1");
    await waitFor(() => expect(save).toBeEnabled());
    fireEvent.click(save);
    await waitFor(() => expect(updateMutateAsync).toHaveBeenCalled());
    const call = updateMutateAsync.mock.calls[0][0];
    expect(call.id).toBe("db-1");
    expect(call.input.secret_id).toBe("sec-1");
  });

  it("tests a new connection right after it is saved (KI-011)", async () => {
    createMutateAsync.mockResolvedValue({ ...mockDb1, id: "db-new", name: "new-db", status: "unknown" });
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));
    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));
    expect(screen.queryByText(/validates reachability on save/)).not.toBeInTheDocument();

    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "new-db" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "db.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });
    fireEvent.click(screen.getByRole("button", { name: /add connection/i, hidden: false }));

    await waitFor(() => expect(testMutateAsync).toHaveBeenCalledWith("db-new"));
  });

  it("names the section Connections and counts one connection in the singular (KI-007, KI-011)", () => {
    databasesMock.mockReturnValue({ data: [mockDb1], isLoading: false, isError: false, error: null });
    const { container } = renderAt();
    expect(screen.getByRole("heading", { name: "Connections" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Engines" })).not.toBeInTheDocument();
    expect(container.textContent).toContain("1connection·");
    expect(container.textContent).not.toContain("1connections");
  });

  // ── Edit dialog ───────────────────────────────────────────────────────────

  // ── Discard guard (#1275) ──────────────────────────────────────────────────

  async function openAddAndType() {
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));
    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));
    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "draft-db" } });
  }

  it("closes a clean form on Cancel without asking (#1275)", async () => {
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));
    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));
    fireEvent.click(screen.getByRole("button", { name: /^cancel$/i }));
    await waitFor(() => expect(screen.queryByText("Add connection", { selector: "h2" })).toBeNull());
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(confirmSpy).not.toHaveBeenCalled();
    confirmSpy.mockRestore();
  });

  it("keeps the form and its edits when the discard dialog is cancelled (#1275)", async () => {
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);
    renderAt();
    await openAddAndType();
    fireEvent.click(screen.getByRole("button", { name: /^cancel$/i }));
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByText("Discard unsaved changes?")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep editing" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(screen.getByText("Add connection", { selector: "h2" })).toBeInTheDocument();
    expect(screen.getByLabelText(/^name$/i)).toHaveValue("draft-db");
    expect(confirmSpy).not.toHaveBeenCalled();
    confirmSpy.mockRestore();
  });

  it("closes and resets the form only after Discard is confirmed (#1275)", async () => {
    const confirmSpy = vi.spyOn(window, "confirm").mockReturnValue(true);
    renderAt();
    await openAddAndType();
    fireEvent.click(screen.getByRole("button", { name: /^cancel$/i }));
    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Discard changes" }));
    await waitFor(() => expect(screen.queryByText("Add connection", { selector: "h2" })).toBeNull());
    expect(screen.queryByRole("alertdialog")).toBeNull();
    // Reopening starts blank: the discarded draft is gone.
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));
    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));
    expect(screen.getByLabelText(/^name$/i)).toHaveValue("");
    expect(confirmSpy).not.toHaveBeenCalled();
    confirmSpy.mockRestore();
  });

  it("opens the Edit dialog with fields (incl options) prefilled", async () => {
    renderAt();

    const editButtons = screen.getAllByRole("button", { name: /^edit/i });
    fireEvent.click(editButtons[0]);

    await waitFor(() => screen.getByText("Edit connection"));

    expect(screen.getByDisplayValue("prod-trino")).toBeInTheDocument();
    expect(screen.getByDisplayValue("trino.corp.local")).toBeInTheDocument();
    expect(screen.getByDisplayValue("svc")).toBeInTheDocument();
    expect(screen.getByDisplayValue("iceberg")).toBeInTheDocument();
    expect(screen.getByDisplayValue("analytics")).toBeInTheDocument();
    // On edit the SecretPicker defaults to "Keep current secret" — no plaintext
    // secret input is rendered until the user opts to create a new one.
    expect(screen.queryByLabelText(/new secret value/i)).not.toBeInTheDocument();
  });

  it("omits secret fields on edit when the current secret is kept", async () => {
    renderAt();

    const editButtons = screen.getAllByRole("button", { name: /^edit/i });
    fireEvent.click(editButtons[0]);

    await waitFor(() => screen.getByText("Edit connection"));

    const hostInput = screen.getByDisplayValue("trino.corp.local");
    fireEvent.change(hostInput, { target: { value: "new-host" } });

    // Keep current secret (default on edit) → no secret fields in payload.
    fireEvent.click(screen.getByRole("button", { name: /save changes/i }));

    await waitFor(() => {
      const call = updateMutateAsync.mock.calls[0][0];
      expect(call.id).toBe("db-1");
      expect(call.input.host).toBe("new-host");
      expect(call.input.secret_id).toBeUndefined();
      expect(call.input.new_secret).toBeUndefined();
    });
  });

  // ── Test connection ───────────────────────────────────────────────────────

  it("runs Test connection and shows the success outcome", async () => {
    renderAt();

    fireEvent.click(
      screen.getByRole("button", { name: /test connection for prod-trino/i }),
    );

    await waitFor(() => {
      expect(testMutateAsync).toHaveBeenCalledWith("db-1");
    });
    await waitFor(() => {
      expect(screen.getByText("OK")).toBeInTheDocument();
    });
  });

  it("shows the outcome's detail when Test connection fails (KI-001)", async () => {
    // The real `TestOutcome` shape: `detail`, never `message`.
    testMutateAsync.mockResolvedValue({ ok: false, latency_ms: 3, detail: "connection refused" });
    renderAt();

    fireEvent.click(
      screen.getByRole("button", { name: /test connection for prod-trino/i }),
    );

    await waitFor(() => {
      expect(screen.getByText("connection refused")).toBeInTheDocument();
    });
  });

  it("never shows a raw 500 body when Test connection fails", async () => {
    testMutateAsync.mockRejectedValue(new ApiError(500, '{"error":"pq: boom"}'));
    renderAt();

    fireEvent.click(
      screen.getByRole("button", { name: /test connection for prod-trino/i }),
    );

    expect(await screen.findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(screen.queryByText(/pq: boom/)).not.toBeInTheDocument();
  });

  it("shows the shared sentence when saving a connection fails on a 500", async () => {
    updateMutateAsync.mockRejectedValue(new ApiError(500, '{"error":"pq: boom"}'));
    renderAt();

    fireEvent.click(screen.getAllByRole("button", { name: /^edit/i })[0]);
    await waitFor(() => screen.getByText("Edit connection"));
    fireEvent.click(screen.getByRole("button", { name: /save changes/i }));

    expect(await screen.findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(screen.queryByText(/pq: boom/)).not.toBeInTheDocument();
  });

  // ── Delete ────────────────────────────────────────────────────────────────

  it("says a refused delete (403) in plain words", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /delete prod-trino/i }));
    await screen.findByText(/Delete «prod-trino»/);
    fireEvent.change(screen.getByPlaceholderText("delete"), { target: { value: "delete" } });
    fireEvent.click(screen.getByRole("button", { name: /^delete$/i }));
    await waitFor(() => expect(deleteMutate).toHaveBeenCalled());
    const opts = deleteMutate.mock.calls[0][1] as { onError: (e: unknown) => void };
    opts.onError(new ApiError(403, "Forbidden"));
    expect(toast.error).toHaveBeenCalledWith(expect.stringMatching(/permission/));
  });

  it("calls deleteMutation when delete is confirmed", async () => {
    renderAt();

    fireEvent.click(screen.getByRole("button", { name: /delete prod-trino/i }));

    await waitFor(() => {
      expect(screen.getByText(/Delete «prod-trino»/)).toBeInTheDocument();
    });

    const confirmInput = screen.getByPlaceholderText("delete");
    fireEvent.change(confirmInput, { target: { value: "delete" } });

    const confirmBtn = screen.getByRole("button", { name: /^delete$/i });
    fireEvent.click(confirmBtn);

    await waitFor(() => {
      expect(deleteMutate).toHaveBeenCalledWith(
        "db-1",
        expect.objectContaining({
          onSuccess: expect.any(Function),
          onError: expect.any(Function),
        }),
      );
    });
  });

  // ── Impersonate toggle (Trino + StarRocks; #257 de-Trino-gated) ───────────

  it("shows the impersonate toggle when engine is trino in the Add dialog", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    // Default engine is trino — toggle should be present
    expect(
      screen.getByRole("switch", { name: /run queries as the logged-in user/i }),
    ).toBeInTheDocument();
  });

  it("also shows the impersonate toggle when engine is starrocks in the Add dialog", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    // Switch to starrocks
    const nativeSelect = Array.from(
      document.querySelectorAll<HTMLSelectElement>("select"),
    ).find((s) => Array.from(s.options).some((o) => o.value === "starrocks"));
    if (nativeSelect) {
      fireEvent.change(nativeSelect, { target: { value: "starrocks" } });
    }

    // StarRocks now supports impersonation (EXECUTE AS) too — the toggle
    // stays visible, just with StarRocks-specific help text.
    await waitFor(() => {
      expect(
        screen.getByRole("switch", { name: /run queries as the logged-in user/i }),
      ).toBeInTheDocument();
    });
    expect(
      screen.getByText(/requires a starrocks service user/i),
    ).toBeInTheDocument();
  });

  it("toggling the impersonate switch and submitting includes options.impersonate: true in the create payload", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "trino-imp" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "trino.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });

    // Toggle the impersonate switch on
    const impersonateSwitch = screen.getByRole("switch", {
      name: /run queries as the logged-in user/i,
    });
    fireEvent.click(impersonateSwitch);

    fireEvent.click(screen.getByRole("button", { name: /add connection/i, hidden: false }));

    await waitFor(() => {
      expect(createMutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({
          name: "trino-imp",
          engine: "trino",
          options: expect.objectContaining({
            impersonate: true,
          }),
        }),
      );
    });
  });

  it("toggling the impersonate switch and submitting includes options.impersonate: true in the update payload", async () => {
    // mockDb1 is trino with no impersonate set
    renderAt();

    const editButtons = screen.getAllByRole("button", { name: /^edit/i });
    fireEvent.click(editButtons[0]);

    await waitFor(() => screen.getByText("Edit connection"));

    // Toggle impersonate switch on
    const impersonateSwitch = screen.getByRole("switch", {
      name: /run queries as the logged-in user/i,
    });
    fireEvent.click(impersonateSwitch);

    fireEvent.click(screen.getByRole("button", { name: /save changes/i }));

    await waitFor(() => {
      const call = updateMutateAsync.mock.calls[0][0];
      expect(call.input.options).toEqual(
        expect.objectContaining({ impersonate: true }),
      );
    });
  });

  // ── Per-user delegation toggle ────────────────────────────────────────────

  it("renders the Per-user delegation switch in the Add dialog", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    expect(
      screen.getByRole("switch", { name: /per-user delegation/i }),
    ).toBeInTheDocument();
  });

  it("toggling Per-user delegation and submitting includes delegated: true in the create payload", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "trino-deleg" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "trino.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });

    fireEvent.click(screen.getByRole("switch", { name: /per-user delegation/i }));

    fireEvent.click(screen.getByRole("button", { name: /add connection/i, hidden: false }));

    await waitFor(() => {
      expect(createMutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({
          name: "trino-deleg",
          delegated: true,
        }),
      );
    });
  });

  it("toggling Per-user delegation and submitting includes delegated: true in the update payload", async () => {
    renderAt();

    const editButtons = screen.getAllByRole("button", { name: /^edit/i });
    fireEvent.click(editButtons[0]);

    await waitFor(() => screen.getByText("Edit connection"));

    fireEvent.click(screen.getByRole("switch", { name: /per-user delegation/i }));

    fireEvent.click(screen.getByRole("button", { name: /save changes/i }));

    await waitFor(() => {
      const call = updateMutateAsync.mock.calls[0][0];
      expect(call.input.delegated).toBe(true);
    });
  });

  it("defaults delegated to false when the switch is untouched on create", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "no-deleg" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "db.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });

    fireEvent.click(screen.getByRole("button", { name: /add connection/i, hidden: false }));

    await waitFor(() => {
      expect(createMutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ delegated: false }),
      );
    });
  });

  // ── Package 1: `governed` ──────────────────────────────────────────────────

  it("toggling Governed data includes governed: true in the create payload", async () => {
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /add connection/i }));

    await waitFor(() => screen.getByText("Add connection", { selector: "h2" }));

    fireEvent.change(screen.getByLabelText(/^name$/i), { target: { value: "trino-gov" } });
    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "trino.example.com" } });
    fireEvent.change(screen.getByLabelText(/^port$/i), { target: { value: "8080" } });

    fireEvent.click(screen.getByRole("switch", { name: /governed data/i }));
    fireEvent.click(screen.getByRole("button", { name: /add connection/i, hidden: false }));

    await waitFor(() => {
      expect(createMutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ name: "trino-gov", governed: true }),
      );
    });
  });

  /**
   * **The quiet direction, and the reason `governed` is in the form at all.**
   *
   * `PUT …/databases/{id}` replaces the whole row and the field carries
   * `#[serde(default)]`, so a form that did not send `governed` would clear it
   * on any edit — someone changing a port would silently un-gate every Data API
   * endpoint on that connection, with nothing failing and nothing logged.
   *
   * The fixture is a connection that IS governed and the edit touches only the
   * host, which is the shape that catches it. Against a form that dropped the
   * field this asserts `false`, and against one that hard-codes `true` the test
   * above fails instead — neither passes both.
   */
  it("preserves governed through an edit that does not touch it", async () => {
    databasesMock.mockReturnValue({
      data: [{ ...mockDb1, delegated: true, governed: true }],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();

    fireEvent.click(screen.getAllByRole("button", { name: /^edit/i })[0]);
    await waitFor(() => screen.getByText("Edit connection"));

    fireEvent.change(screen.getByLabelText(/^host$/i), { target: { value: "moved.corp.local" } });
    fireEvent.click(screen.getByRole("button", { name: /save changes/i }));

    await waitFor(() => {
      const call = updateMutateAsync.mock.calls[0][0];
      expect(call.input.host).toBe("moved.corp.local");
      expect(call.input.governed).toBe(true);
    });
  });

  // ── F3: provisioned (read-only) vs self-service groups ─────────────────────

  const provisionedDb = {
    id: "db-prov",
    name: "trino-prod",
    engine: "trino",
    host: "trino.prod.svc",
    port: 8080,
    options: {},
    has_secret: false,
    status: "ok",
    delegated: true,
    engine_id: "eng-1",
  };

  it("splits provisioned (read-only) and self-service connections into two sections", () => {
    databasesMock.mockReturnValue({
      data: [provisionedDb, mockDb1],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();

    // Two section headers.
    expect(screen.getByText("Provisioned by egret")).toBeInTheDocument();
    expect(screen.getByText("Your connections")).toBeInTheDocument();

    // Both connections render.
    expect(screen.getByText("trino-prod")).toBeInTheDocument();
    expect(screen.getByText("prod-trino")).toBeInTheDocument();
  });

  it("provisioned card has no Edit/Delete/Test actions; self-service row keeps them", () => {
    databasesMock.mockReturnValue({
      data: [provisionedDb, mockDb1],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();

    // Provisioned engine → read-only, no per-row actions.
    expect(screen.queryByRole("button", { name: /edit trino-prod/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /delete trino-prod/i })).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /test connection for trino-prod/i }),
    ).not.toBeInTheDocument();
    // A read-only indicator is shown.
    expect(screen.getByText(/provisioned by egret · read-only/i)).toBeInTheDocument();

    // Self-service row keeps the full CRUD.
    expect(screen.getByRole("button", { name: /edit prod-trino/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /delete prod-trino/i })).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /test connection for prod-trino/i }),
    ).toBeInTheDocument();
  });

  // KI-424: the engine view is only requested when the card is expanded, so
  // opening Workspace settings -> Connections makes no GET /ws/.../engines/:id.
  it("requests the provisioned engine view only when the card is expanded (KI-424)", () => {
    databasesMock.mockReturnValue({
      data: [provisionedDb],
      isLoading: false,
      isError: false,
      error: null,
    });
    renderAt();
    expect(wsEngineViewMock).toHaveBeenLastCalledWith("eng", "eng-1", { enabled: false });

    fireEvent.click(screen.getByRole("button", { name: /show catalogs for trino-prod/i }));
    expect(wsEngineViewMock).toHaveBeenLastCalledWith("eng", "eng-1", { enabled: true });
  });

  it("shows an error in the expanded card when the engine view fails, not 'No catalogs'", async () => {
    databasesMock.mockReturnValue({
      data: [provisionedDb],
      isLoading: false,
      isError: false,
      error: null,
    });
    wsEngineViewMock.mockReturnValue({ data: undefined, isLoading: false, isError: true });
    renderAt();
    fireEvent.click(screen.getByRole("button", { name: /show catalogs for trino-prod/i }));
    expect(screen.getByText(/Could not load this engine's catalogs/)).toBeInTheDocument();
    expect(screen.queryByText("No catalogs.")).not.toBeInTheDocument();
  });

  it("expands a provisioned card to show catalogs with storage/secret names", async () => {
    databasesMock.mockReturnValue({
      data: [provisionedDb],
      isLoading: false,
      isError: false,
      error: null,
    });
    wsEngineViewMock.mockReturnValue({
      data: {
        name: "trino-prod",
        type: "trino",
        status: "ok",
        catalogs: [
          { name: "iceberg", kind: "iceberg", storage_name: "prod-rustfs", secret_name: "prod-key" },
          { name: "adhoc", kind: "iceberg", storage_name: null, secret_name: null },
        ],
      },
      isLoading: false,
    });
    renderAt();

    fireEvent.click(screen.getByRole("button", { name: /show catalogs for trino-prod/i }));

    await waitFor(() => {
      // "adhoc" is a unique catalog name (kind is "iceberg" on both rows).
      expect(screen.getByText("adhoc")).toBeInTheDocument();
    });
    expect(screen.getByText("prod-rustfs")).toBeInTheDocument();
    expect(screen.getByText("prod-key")).toBeInTheDocument();
    // Unresolvable storage/secret fall back to an em dash.
    expect(screen.getAllByText("—").length).toBeGreaterThanOrEqual(2);
  });

  it("omits the provisioned section entirely when there are no provisioned engines", () => {
    // Only self-service rows (default fixture) → no provisioned header.
    renderAt();
    expect(screen.queryByText("Provisioned by egret")).not.toBeInTheDocument();
    // The self-service Add affordance is always present.
    expect(screen.getByRole("button", { name: /add connection/i })).toBeInTheDocument();
  });
});
