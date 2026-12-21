import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

import ControlPlaneSecrets from "@/routes/control-plane/ControlPlaneSecrets";
import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { AsUser } from "@/test/asUser";

vi.mock("@/api/controlPlane");

const SECRET: api.Secret = {
  id: "sec-1",
  name: "prod-s3-secret",
  description: "S3 credentials",
  created_at: new Date().toISOString(),
  used_by: 0,
  type: "Opaque",
  keys: ["value"],
  system_managed: false,
};

function renderPage() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AsUser>
        <MemoryRouter>
          <ControlPlaneSecrets />
        </MemoryRouter>
      </AsUser>
    </QueryClientProvider>,
  );
}

describe("ControlPlaneSecrets", () => {
  beforeEach(() => {
    vi.mocked(api.listSecrets).mockResolvedValue([SECRET]);
  });

  test("renders the secrets list", async () => {
    renderPage();
    expect(screen.getByText("Secrets")).toBeInTheDocument();
    expect(await screen.findByText("prod-s3-secret")).toBeInTheDocument();
    expect(screen.getByText("S3 credentials")).toBeInTheDocument();
  });

  // KI-435: a failed list read hides the zero-count strip and disables Add.
  test("a failed list read hides the summary strip and disables Add secret (KI-435)", async () => {
    vi.mocked(api.listSecrets).mockRejectedValue(new ApiError(500, "boom"));
    renderPage();
    expect(await screen.findByText(/Failed to load secrets/)).toBeInTheDocument();
    expect(screen.queryByText(/secrets/, { selector: "span" })).toBeNull();
    expect(screen.getByRole("button", { name: /Add secret/i })).toBeDisabled();
  });

  test("opens the Add dialog", async () => {
    const user = userEvent.setup();
    renderPage();
    await user.click(screen.getByRole("button", { name: /Add secret/i }));
    await waitFor(() =>
      expect(screen.getByRole("heading", { name: /Add secret/i })).toBeInTheDocument(),
    );
  });

  test("a long system secret name has no fixed width cap and keeps the full name in the title (KI-437)", async () => {
    const longName = "engine-ranger-bfbc120e-3f0a-4d2b-9c1e-8e1b36627fb34f10bf2ef549e060d507";
    vi.mocked(api.listSecrets).mockResolvedValue([
      { ...SECRET, id: "sys-long", name: longName, system_managed: true },
    ]);
    renderPage();
    const link = await screen.findByRole("link", { name: longName });
    expect(link).toHaveAttribute("title", longName);
    expect(link.className).toMatch(/\btruncate\b/);
    expect(link.parentElement?.className).toMatch(/\bmin-w-0\b/);
    // No artificial max-w caps the Name column; the fixed table gives it the leftover width.
    expect(link.closest("td")?.className).not.toMatch(/\bmax-w-/);
    // The fixed table layout gives the Name column the leftover width so the long token truncates.
    expect(screen.getByRole("table")).toHaveClass("table-fixed");
  });

  test("hides Type, Description and Created below sm while keeping their values searchable on the detail page", async () => {
    const user = userEvent.setup();
    renderPage();
    await screen.findByText("prod-s3-secret");
    for (const label of ["Type", "Description", "Created"]) {
      expect(screen.getByRole("columnheader", { name: label })).toHaveClass("hidden", "sm:table-cell");
    }
    expect(screen.getByRole("columnheader", { name: "Name" })).not.toHaveClass("hidden");
    expect(screen.getByRole("columnheader", { name: "Used by" })).not.toHaveClass("hidden");

    // The hidden columns still feed the search, and the row links to the detail page that shows them.
    await user.type(screen.getByPlaceholderText("Search secrets…"), "Opaque");
    expect(screen.getByText("prod-s3-secret")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "prod-s3-secret" })).toHaveAttribute(
      "href",
      "/control-plane/secrets/sec-1",
    );
  });

  test("Add secret shows the shared sentence on a 500 and never the raw body", async () => {
    const user = userEvent.setup();
    vi.mocked(api.createSecret).mockRejectedValue(new ApiError(500, '{"error":"pq: boom"}'));
    renderPage();
    await screen.findByText("prod-s3-secret");
    await user.click(screen.getByRole("button", { name: /Add secret/i }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("Name"), "new-secret");
    await user.type(within(dialog).getByLabelText("Value 1"), "s3cr3t");
    await user.click(within(dialog).getByRole("button", { name: "Add secret" }));

    expect(await within(dialog).findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(within(dialog).queryByText(/pq: boom/)).not.toBeInTheDocument();
  });

  test("marks a system secret and does not offer to delete it (KI-207)", async () => {
    vi.mocked(api.listSecrets).mockResolvedValue([
      SECRET,
      {
        ...SECRET,
        id: "sys-1",
        name: "engine-internal-e1-g1",
        description: "Trino internal-communication shared secret",
        system_managed: true,
      },
    ]);
    renderPage();
    await screen.findByText("engine-internal-e1-g1");
    expect(screen.getAllByText("System")).toHaveLength(1);
    const sysDelete = screen.getByRole("button", { name: "Delete engine-internal-e1-g1" });
    expect(sysDelete).toBeDisabled();
    expect(sysDelete).toHaveAttribute("title", expect.stringMatching(/Managed by egret/));
    expect(screen.getByRole("button", { name: "Delete prod-s3-secret" })).toBeEnabled();
  });
});
