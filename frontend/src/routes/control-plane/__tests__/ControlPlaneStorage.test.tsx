import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, test, vi } from "vitest";

import ControlPlaneStorage from "@/routes/control-plane/ControlPlaneStorage";
import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { AsUser } from "@/test/asUser";

vi.mock("@/api/controlPlane");

const STORAGE: api.Storage = {
  id: "s1",
  name: "prod-lakehouse",
  purpose: "catalog",
  provider: "s3",
  endpoint: null,
  region: "us-east-1",
  bucket: "my-data-lake",
  key_prefix: null,
  access_key: "AKIA",
  path_style: true,
  secret_ref: "sec-1",
  created_at: new Date().toISOString(),
};

function renderPage() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AsUser>
        <MemoryRouter>
          <ControlPlaneStorage />
        </MemoryRouter>
      </AsUser>
    </QueryClientProvider>,
  );
}

describe("ControlPlaneStorage", () => {
  beforeEach(() => {
    vi.mocked(api.listStorage).mockResolvedValue([STORAGE]);
    vi.mocked(api.listSecrets).mockResolvedValue([]);
  });

  test("renders the storage list", async () => {
    renderPage();
    expect(screen.getByText("Storage")).toBeInTheDocument();
    expect(await screen.findByText("prod-lakehouse")).toBeInTheDocument();
    expect(screen.getByText("my-data-lake")).toBeInTheDocument();
  });

  // KI-435: a failed list read hides the zero-count strip and disables Add.
  test("a failed list read hides the summary strip and disables Add connection (KI-435)", async () => {
    vi.mocked(api.listStorage).mockRejectedValue(new ApiError(500, "boom"));
    renderPage();
    expect(await screen.findByText(/Failed to load storage connections/)).toBeInTheDocument();
    expect(screen.queryByText(/connections/, { selector: "span" })).toBeNull();
    expect(screen.getByRole("button", { name: /Add connection/i })).toBeDisabled();
  });

  test("opens the Add dialog", async () => {
    const user = userEvent.setup();
    renderPage();
    await user.click(screen.getByRole("button", { name: /Add connection/i }));
    await waitFor(() =>
      expect(
        screen.getByRole("heading", { name: /Add storage connection/i }),
      ).toBeInTheDocument(),
    );
  });

  test("Add connection shows the shared sentence on a 500 and never the raw body", async () => {
    const user = userEvent.setup();
    vi.mocked(api.createStorage).mockRejectedValue(new ApiError(500, '{"error":"pq: boom"}'));
    renderPage();
    await screen.findByText("prod-lakehouse");
    await user.click(screen.getByRole("button", { name: /Add connection/i }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Name"), "lake");
    await user.type(within(dialog).getByLabelText("Region"), "us-east-1");
    await user.type(within(dialog).getByLabelText("Bucket"), "bucket");
    await user.type(within(dialog).getByLabelText("Access key"), "AKIA");
    await user.click(within(dialog).getByRole("button", { name: "Add connection" }));

    expect(await within(dialog).findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(within(dialog).queryByText(/pq: boom/)).not.toBeInTheDocument();
  });
});
