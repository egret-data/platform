import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

let server: FakeDbtServer;

afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.unstubAllGlobals();
});

/** The page of pull request `n`; `over` is what the server answers on top of the seeded one. */
function setup(n: number, over: Record<string, unknown>, tab = "") {
  server = new FakeDbtServer({ permissions: ["dbt:read", "dbt:cr:read", "dbt:cr:create", "dbt:review", "dbt:merge"] });
  server.seedChangeRequests();
  server.seedReviewGate();
  server.rg.ownerGroup.add("u1");
  Object.assign(server.changeRequests.find((c) => c.number === n)!, over);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/changes/${PROJECT}/${n}${tab ? `?tab=${tab}` : ""}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<DbtRoutes />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const head = async () => (await screen.findByTestId("cr-state", undefined, LONG)).closest("header")!;

describe("where a merged pull request is running", () => {
  it.each([
    ["production", "Live in production"],
    ["staging", "In staging"],
  ])("says %s as one line in the head, and the badge stays Merged", async (delivery, text) => {
    setup(10, { delivery });
    const header = await head();
    expect(within(header).getByText(text)).toBeInTheDocument();
    expect(within(header).getByTestId("cr-state")).toHaveTextContent(/^Merged$/);
  });

  it("links the pull request that reverted it, in the same dbt project", async () => {
    setup(10, { delivery: "reverted", reverted_by: 55 });
    const header = await head();
    expect(within(header).getByTestId("cr-delivery")).toHaveTextContent(/^Reverted by #55$/);
    expect(within(header).getByRole("link", { name: "#55" })).toHaveAttribute(
      "href",
      `/pipelines/${WS}/changes/${PROJECT}/55`,
    );
  });

  it("ignores a revert number beside another stage", async () => {
    setup(10, { delivery: "production", reverted_by: 55 });
    const header = await head();
    expect(within(header).getByTestId("cr-delivery")).toHaveTextContent(/^Live in production$/);
  });

  it("says Reverted without a link when the number is not known", async () => {
    setup(10, { delivery: "reverted", reverted_by: null });
    const header = await head();
    expect(within(header).getByTestId("cr-delivery")).toHaveTextContent(/^Reverted$/);
    expect(within(within(header).getByTestId("cr-delivery")).queryByRole("link")).not.toBeInTheDocument();
  });

  it.each([
    ["a merged one in neither environment", 10, { delivery: "merged" }],
    ["one whose releases are not read yet", 10, { delivery: "pending" }],
    ["a merged one without a stage", 10, { delivery: null }],
    ["a value this build does not know", 10, { delivery: "canary" }],
    ["an open one", 13, { delivery: "production" }],
    ["a closed one", 9, { delivery: "production" }],
  ] as const)("has no line for %s", async (_, n, over) => {
    setup(n, over);
    const header = await head();
    expect(within(header).queryByTestId("cr-delivery")).not.toBeInTheDocument();
  });

  it("claims nothing after a merge in the page until the server says it", async () => {
    setup(13, { delivery: null, reverted_by: null }, "reviews");
    await screen.findByTestId("reviews-empty", undefined, LONG);
    await userEvent.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"));
    await userEvent.click(screen.getByTestId("merge-open"));
    await userEvent.click(screen.getByTestId("merge-confirm"));
    await waitFor(() => expect(screen.getByTestId("cr-state")).toHaveTextContent("Merged"), LONG);
    expect(screen.queryByTestId("cr-delivery")).not.toBeInTheDocument();
    expect(screen.queryByText(/Live in production|In staging|Reverted/)).not.toBeInTheDocument();
  });
});
