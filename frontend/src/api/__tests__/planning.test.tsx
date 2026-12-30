import { render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { usePlanningAvailable, usePlanningIssues } from "@/api/planning";
import { ISSUES, issuePage } from "@/routes/pipelines/planning/__tests__/planData";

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

function IssuesProbe({ ws, q }: { ws: string; q: string }) {
  const list = usePlanningIssues(ws, q);
  const first = list.data?.pages[0]?.items[0]?.title;
  const text = list.data
    ? `data:${first ?? "empty"}:${list.isPlaceholderData ? "placeholder" : "real"}`
    : `none:${list.isFetching ? "fetching" : "idle"}`;
  return <output>{text}</output>;
}

describe("usePlanningIssues", () => {
  it("keeps previous rows for the same workspace only, and drops them on a workspace change", async () => {
    let releaseBug!: () => void;
    const bugGate = new Promise<void>((resolve) => (releaseBug = resolve));
    h.reply = (path) => {
      const url = new URL(path, "http://x");
      if (url.pathname.endsWith("/ws/other/dbt/plan/issues")) return new Promise(() => {});
      if (url.searchParams.get("q") === "bug") {
        return bugGate.then(() => issuePage([], 0, 0));
      }
      return issuePage(ISSUES, 5, 3);
    };
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });
    const { rerender } = render(
      <QueryClientProvider client={client}>
        <IssuesProbe ws="acme" q="is:open" />
      </QueryClientProvider>,
    );
    expect(await screen.findByText(/^data:/)).toHaveTextContent("data:Nightly import from the bank fails on Mondays:real");

    // Same workspace, a new search: the previous rows stay while the next page loads.
    rerender(
      <QueryClientProvider client={client}>
        <IssuesProbe ws="acme" q="bug" />
      </QueryClientProvider>,
    );
    expect(await screen.findByText(/^data:/)).toHaveTextContent(
      "data:Nightly import from the bank fails on Mondays:placeholder",
    );

    // Another workspace: the old workspace's rows must not stay.
    rerender(
      <QueryClientProvider client={client}>
        <IssuesProbe ws="other" q="is:open" />
      </QueryClientProvider>,
    );
    expect(await screen.findByText("none:fetching")).toBeInTheDocument();
    releaseBug();
  });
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
