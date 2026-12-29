import { render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { usePlanningAvailable } from "@/api/planning";
import { issuePage } from "@/routes/pipelines/planning/__tests__/planData";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as string[],
  reply: (_path: string): unknown => undefined,
}));

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
}));

vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string) => {
    h.calls.push(path);
    const r = h.reply(path);
    if (r instanceof Error) throw r;
    return r;
  }),
}));

function Probe({ ws = "acme", enabled = true }: { ws?: string; enabled?: boolean }) {
  const ok = usePlanningAvailable(ws, enabled);
  return <output>{String(ok)}</output>;
}

function renderProbe(props: { ws?: string; enabled?: boolean } = {}) {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <Probe {...props} />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:plan:read"]);
  h.calls = [];
  h.reply = () => issuePage([], 0, 0);
});

describe("usePlanningAvailable", () => {
  it("is true when the workspace can read plans and the tiny list answers", async () => {
    renderProbe();
    expect(await screen.findByText("true")).toBeInTheDocument();
    expect(h.calls[0]).toContain("/ws/acme/dbt/plan/issues");
    expect(h.calls[0]).toContain("limit=1");
  });

  it.each([
    [501, "not_implemented"],
    [404, "not_found"],
    [503, "service_unavailable"],
    [403, "forbidden"],
  ])("is false when the API answers %s", async (status, code) => {
    h.reply = () => new ApiError(status, "no", code);
    renderProbe();
    expect(await screen.findByText("false")).toBeInTheDocument();
  });

  it("is false without dbt:plan:read, and makes no call", async () => {
    h.perms = new Set(["dbt:read"]);
    renderProbe();
    expect(await screen.findByText("false")).toBeInTheDocument();
    expect(h.calls).toEqual([]);
  });

  it("is false and makes no call when disabled", async () => {
    renderProbe({ enabled: false });
    expect(await screen.findByText("false")).toBeInTheDocument();
    expect(h.calls).toEqual([]);
  });
});
