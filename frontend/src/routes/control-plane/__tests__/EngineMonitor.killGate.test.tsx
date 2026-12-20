import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, test, vi } from "vitest";

import * as api from "@/api/controlPlane";
import EngineMonitor from "@/routes/control-plane/EngineMonitor";
import { AsUser, READER_ME, WRITER_ME, meWith } from "@/test/asUser";
import type { Me } from "@/api/hooks";

vi.mock("@/api/controlPlane");

/** `POST …/queries/{id}/kill` is `engine:kill` (platform-scoped, so `/auth/me` carries it). */
const query = (id: string, state: string): api.MonitorQuery => ({
  id,
  user: "alice",
  state,
  query: "select 1",
  elapsed: "1s",
  cpu: "0s",
  memory: "1MB",
  progressPercent: 10,
});

function mount(me: Me) {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <AsUser me={me}>
        <MemoryRouter>
          <EngineMonitor engineId="e1" />
        </MemoryRouter>
      </AsUser>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(api.getCluster).mockResolvedValue({ running: 1, queued: 0, blocked: 0, nodes: [] });
  vi.mocked(api.listQueries).mockResolvedValue([query("q-run", "RUNNING"), query("q-done", "FINISHED")]);
});

describe("EngineMonitor kill gate", () => {
  test("a reader sees the queries but no Kill button", async () => {
    mount(READER_ME);
    await screen.findByText("q-run");
    expect(screen.queryByRole("button", { name: /^Kill/ })).not.toBeInTheDocument();
  });

  test("a data_steward (not platform_admin) without engine:kill sees no Kill", async () => {
    mount(meWith(["engine:read", "user:read", "policy:read"], ["data_steward"]));
    await screen.findByText("q-run");
    expect(screen.queryByRole("button", { name: /^Kill/ })).not.toBeInTheDocument();
  });

  test("engine:kill gives Kill on a running query only, and it opens the confirm dialog", async () => {
    const user = userEvent.setup();
    mount(meWith(["engine:read", "engine:kill"]));
    await screen.findByText("q-run");
    const kills = screen.getAllByRole("button", { name: /^Kill/ });
    expect(kills).toHaveLength(1);
    await user.click(kills[0]);
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
  });

  test("platform_admin and a full writer get Kill", async () => {
    mount(WRITER_ME);
    await screen.findByText("q-run");
    expect(screen.getAllByRole("button", { name: /^Kill/ })).toHaveLength(1);
  });
});
