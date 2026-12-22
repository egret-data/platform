import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { toast } from "sonner";
import { fill } from "@/test/fill";

// ── Mock factories ────────────────────────────────────────────────────────────

const joinableMock = vi.fn();
const mineMock = vi.fn();
const createMutate = vi.fn();
const cancelMutate = vi.fn();

vi.mock("@/api/accessRequests", () => ({
  useJoinable: () => joinableMock(),
  useMyRequests: () => mineMock(),
  useCreateRequest: () => ({ mutate: createMutate, isPending: false }),
  useCancelRequest: () => ({ mutate: cancelMutate, isPending: false }),
}));

vi.mock("sonner", () => ({
  toast: { success: vi.fn(), error: vi.fn() },
}));

import RequestAccessDialog from "@/components/access/RequestAccessDialog";
import { ApiError } from "@/api/client";

// ── Render helper ─────────────────────────────────────────────────────────────

function renderDialog() {
  const qc = new QueryClient();
  return render(
    <QueryClientProvider client={qc}>
      <RequestAccessDialog open onOpenChange={() => {}} />
    </QueryClientProvider>,
  );
}

// ── Fixtures ──────────────────────────────────────────────────────────────────

const salesWs = { id: "ws-1", slug: "sales", name: "Sales" };
const opsWs = { id: "ws-2", slug: "ops", name: "Ops" };

const pendingReq = {
  id: "req-1",
  workspace_id: "ws-3",
  workspace_name: "Eng",
  requester_id: "me-id",
  requester_name: "me@egret.local",
  requested_role: "ws_viewer",
  reason: null,
  status: "pending" as const,
  decided_by: null,
  decided_at: null,
  decision_note: null,
  expires_at: null,
  created_at: "2026-07-01T00:00:00Z",
};

const approvedReq = {
  ...pendingReq,
  id: "req-2",
  workspace_name: "Ops",
  status: "approved" as const,
  decided_by: "admin-id",
  decided_at: "2026-07-02T00:00:00Z",
};

// ── Setup ─────────────────────────────────────────────────────────────────────

let createHandlers: { onError?: (e: unknown) => void; onSuccess?: () => void } | undefined;

beforeEach(() => {
  joinableMock.mockReset();
  mineMock.mockReset();
  createMutate.mockReset();
  cancelMutate.mockReset();
  vi.mocked(toast.error).mockReset();
  vi.mocked(toast.success).mockReset();
  createHandlers = undefined;

  createMutate.mockImplementation((_body, handlers) => {
    createHandlers = handlers;
  });
  joinableMock.mockReturnValue({ data: [salesWs, opsWs], isLoading: false });
  mineMock.mockReturnValue({ data: [], isLoading: false });
});

async function pickWorkspaceAndSubmit(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByLabelText("Workspace"));
  await user.click(await screen.findByRole("option", { name: "Sales" }));
  await user.click(screen.getByRole("button", { name: /submit|request/i }));
}

// ── Tests ─────────────────────────────────────────────────────────────────────

describe("RequestAccessDialog", () => {
  it("renders joinable workspaces + role select + reason, and submits the chosen values", async () => {
    const user = userEvent.setup();
    renderDialog();

    // Workspace select
    await user.click(screen.getByLabelText("Workspace"));
    await user.click(await screen.findByRole("option", { name: "Sales" }));

    // Role select — default is ws_viewer, switch to ws_editor
    await user.click(screen.getByLabelText("Role"));
    await user.click(await screen.findByRole("option", { name: "ws_editor" }));

    // Reason textarea
    await user.type(screen.getByLabelText("Reason"), "Need access for reporting");

    await user.click(screen.getByRole("button", { name: /submit|request/i }));

    await waitFor(() => {
      expect(createMutate).toHaveBeenCalledWith(
        expect.objectContaining({
          workspace_id: "ws-1",
          role: "ws_editor",
          reason: "Need access for reporting",
        }),
        expect.anything(),
      );
    });
  });

  it("disables submit until a workspace is chosen", () => {
    renderDialog();
    expect(screen.getByRole("button", { name: /submit|request/i })).toBeDisabled();
  });

  it("shows a pending request with a working Cancel button, and an approved request with no Cancel button", async () => {
    mineMock.mockReturnValue({ data: [pendingReq, approvedReq], isLoading: false });
    const user = userEvent.setup();
    renderDialog();

    expect(screen.getByText("Eng")).toBeInTheDocument();
    expect(screen.getByText("Ops")).toBeInTheDocument();

    const cancelButtons = screen.getAllByRole("button", { name: /cancel/i });
    expect(cancelButtons).toHaveLength(1);

    await user.click(cancelButtons[0]);
    await waitFor(() => {
      expect(cancelMutate).toHaveBeenCalledWith("req-1", expect.anything());
    });
  });

  it("shows the 'member of every workspace' message when there is nothing joinable", () => {
    joinableMock.mockReturnValue({ data: [], isLoading: false });
    renderDialog();
    expect(screen.getByText(/member of every workspace/i)).toBeInTheDocument();
  });

  it("shows a live character counter for the reason", async () => {
    const user = userEvent.setup();
    renderDialog();

    expect(screen.getByText("0 / 1000")).toBeInTheDocument();
    await user.type(screen.getByLabelText("Reason"), "hello");
    expect(screen.getByText("5 / 1000")).toBeInTheDocument();
  });

  it("caps the reason input at 1000 characters", async () => {
    const user = userEvent.setup();
    renderDialog();

    // Paste instead of typing 1005 keystrokes: each keystroke re-renders the dialog, and under
    // CI load the typing outlived the test timeout and kept typing into the next test's field.
    const reason = screen.getByLabelText("Reason");
    await fill(user, reason, "a".repeat(1005));

    expect(reason).toHaveValue("a".repeat(1000));
    expect(screen.getByText("1000 / 1000")).toBeInTheDocument();

    // A keystroke at the cap is dropped too, not only the pasted overflow.
    await user.type(reason, "b");
    expect(reason).toHaveValue("a".repeat(1000));
  });

  it("shows an inline message when the server rejects the reason as too long", async () => {
    const user = userEvent.setup();
    renderDialog();

    await user.type(screen.getByLabelText("Reason"), "too long");
    await pickWorkspaceAndSubmit(user);
    await waitFor(() => expect(createHandlers?.onError).toBeTruthy());

    act(() => {
      createHandlers!.onError!(
        new ApiError(422, "reason is longer than 1000 characters", "reason_too_long", {
          field: "reason",
          max: 1000,
        }),
      );
    });

    expect(await screen.findByRole("alert")).toHaveTextContent(/1,000 characters or fewer/i);
    expect(toast.error).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Reason")).toHaveValue("too long");
  });

  it("still shows the generic error toast for other errors", async () => {
    const user = userEvent.setup();
    renderDialog();

    await pickWorkspaceAndSubmit(user);
    await waitFor(() => expect(createHandlers?.onError).toBeTruthy());

    act(() => {
      createHandlers!.onError!(new ApiError(422, "role is not allowed", "role_invalid"));
    });

    expect(toast.error).toHaveBeenCalledWith("role is not allowed");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
