import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

vi.mock("@/api/controlPlane");

import * as api from "@/api/controlPlane";
import { ApiError } from "@/api/client";
import { ConnectTab } from "@/routes/control-plane/warehouse-tabs/ConnectTab";

/**
 * N-2. The Connect tab built its copy-paste snippets from
 * `storage?.endpoint ?? "http://localhost:9000"`, so a storage list that was
 * still loading, or failed, silently invented an endpoint. A snippet is what
 * someone pastes into a production engine: it must be built from the stored
 * connection or not shown at all.
 */

const WAREHOUSE: api.Warehouse = {
  id: "w1",
  name: "analytics",
  workspaceId: "ws1",
  storageConnId: "st-1",
  lakekeeperWarehouseId: "lw-1",
};

function renderTab(warehouse: api.Warehouse = WAREHOUSE) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <ConnectTab warehouse={warehouse} />
    </QueryClientProvider>,
  );
}

const setup = () => userEvent.setup({ pointerEventsCheck: 0 });

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(api.listStorage).mockResolvedValue([]);
});

describe("ConnectTab — the storage read", () => {
  test("a failed read is a load error, and never invents localhost:9000", async () => {
    vi.mocked(api.listStorage).mockRejectedValue(new ApiError(500, "boom"));
    renderTab();

    expect(
      await screen.findByText(/couldn't load this warehouse's storage connection/i),
    ).toBeInTheDocument();
    expect(screen.queryByText(/localhost:9000/)).toBeNull();
    // No snippets were built from an endpoint nothing read.
    expect(screen.queryByText(/PyIceberg/)).toBeNull();
  });

  test("Retry reads the list again and the snippets carry its real endpoint", async () => {
    vi.mocked(api.listStorage)
      .mockRejectedValueOnce(new ApiError(500, "boom"))
      .mockResolvedValue([
        {
          id: "st-1",
          name: "lake",
          purpose: null,
          provider: "s3",
          endpoint: "http://minio:9000",
          region: "us-east-1",
          bucket: "lake",
          key_prefix: null,
          access_key: "ak",
          path_style: true,
          secret_ref: null,
          created_at: "2026-01-01T00:00:00Z",
        },
      ]);

    const user = setup();
    renderTab();
    await user.click(await screen.findByRole("button", { name: /retry/i }));

    await waitFor(() => expect(api.listStorage).toHaveBeenCalledTimes(2));
    expect((await screen.findAllByText(/minio:9000/)).length).toBeGreaterThan(0);
    expect(screen.queryByText(/localhost:9000/)).toBeNull();
  });

  test("a warehouse that is not provisioned says so and shows no snippets", async () => {
    vi.mocked(api.listStorage).mockResolvedValue([
      {
        id: "st-1",
        name: "lake",
        purpose: null,
        provider: "s3",
        endpoint: "http://minio:9000",
        region: "us-east-1",
        bucket: "lake",
        key_prefix: null,
        access_key: "ak",
        path_style: true,
        secret_ref: null,
        created_at: "2026-01-01T00:00:00Z",
      },
    ]);
    renderTab({ ...WAREHOUSE, lakekeeperWarehouseId: null });

    expect(screen.getByText(/isn't provisioned yet/i)).toBeInTheDocument();
    expect(screen.queryByText(/PyIceberg/)).toBeNull();
  });
});
