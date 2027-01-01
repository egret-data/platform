// The reviewer search asks once typing pauses (the server allows 60 searches a minute), keeps a late
// answer of an older word off the screen, and says why the server refused.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

let server: FakeDbtServer;
/** The words searched for, in the order the requests left. */
let asked: string[];
/** Answers held back, by word. */
let held: Map<string, () => void>;

beforeEach(() => {
  localStorage.clear();
  vi.useFakeTimers({ shouldAdvanceTime: true });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function openSearch({ hold = [], refuse }: { hold?: string[]; refuse?: string } = {}) {
  asked = [];
  held = new Map();
  server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:cr:read", "dbt:cr:create"] });
  server.seedChangeRequests();
  server.seedReviewGate();
  server.installFetch((name, value) => {
    const answer = value as (input: string, init?: RequestInit) => Promise<Response>;
    vi.stubGlobal(name, async (input: string, init?: RequestInit) => {
      const url = new URL(input, "http://x");
      if (!url.pathname.endsWith("/reviewers/candidates")) return answer(input, init);
      const q = url.searchParams.get("q") ?? "";
      asked.push(q);
      // The answer of `egret_core::Error::TooManyRequests`.
      if (q === refuse) return new Response(JSON.stringify({ error: "too many requests" }), { status: 429, headers: { "content-type": "application/json" } });
      if (hold.includes(q)) await new Promise<void>((done) => held.set(q, done));
      return answer(input, init);
    });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/changes/${PROJECT}/13`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
  const user = userEvent.setup({ advanceTimers: (ms) => vi.advanceTimersByTime(ms) });
  await user.click(await screen.findByRole("button", { name: "Ask for a review" }, LONG));
  const box = await screen.findByRole("searchbox", { name: "Search people" }, LONG);
  await screen.findByRole("checkbox", { name: "Mai Le" }, LONG);
  return { user, box };
}

const pause = () => act(() => vi.advanceTimersByTimeAsync(250));

describe("reviewer search", () => {
  it("asks once, when typing pauses", async () => {
    const { user, box } = await openSearch();
    await user.type(box, "mai");
    await pause();
    expect(asked).toEqual(["", "mai"]);
  });

  it("drops the late answer of an older word", async () => {
    const { user, box } = await openSearch({ hold: ["li"] });
    await user.type(box, "li");
    await pause();
    await user.clear(box);
    await user.type(box, "mai");
    await pause();
    expect(asked).toEqual(["", "li", "mai"]);
    await act(async () => held.get("li")!());
    await pause();
    expect(screen.getByRole("checkbox", { name: "Mai Le" })).toBeTruthy();
    expect(screen.queryByRole("checkbox", { name: "Linh Tran" })).toBeNull();
  });

  it("says that the server refused, not that nobody was found", async () => {
    const { user, box } = await openSearch({ refuse: "mai" });
    await user.type(box, "mai");
    await pause();
    expect(await screen.findByText("Too many searches in a minute. Wait a moment, then type again.", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("Nobody found.")).toBeNull();
  });
});
