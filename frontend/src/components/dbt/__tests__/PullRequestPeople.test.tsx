import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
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

const READ = ["dbt:read", "dbt:cr:read"];
const AUTHOR = [...READ, "dbt:cr:create"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function setup(permissions: string[], tweak?: (s: FakeDbtServer) => void, n = 13) {
  server = new FakeDbtServer({ permissions: [...permissions] });
  server.seedChangeRequests();
  server.seedReviewGate();
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/changes/${PROJECT}/${n}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const sent = (method: string, end: RegExp) => server.calls.filter((c) => c.method === method && end.test(c.path)).map((c) => c.body as Record<string, unknown>);
const cr13 = (s: FakeDbtServer) => (s as unknown as { changeRequests: Record<string, any>[] }).changeRequests.find((c) => c.number === 13)!;
const rg = (s: FakeDbtServer) => (s as unknown as { rg: { asked: Map<number, string[]>; askReply: unknown } }).rg;
const panel = () => screen.findByRole("region", { name: "Reviewers" }, LONG);
const gear = () => screen.findByRole("button", { name: "Ask for a review" }, LONG);

describe("asking for a review", () => {
  it("has no gear without the permission", async () => {
    setup(READ, (s) => rg(s).asked.set(13, ["u3"]));
    expect(await within(await panel()).findByText("Mai Le", undefined, LONG)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Ask for a review" })).toBeNull();
  });

  it("opens the ask menu from the merge box's Request a review", async () => {
    const user = userEvent.setup();
    setup(AUTHOR, (s) => {
      s.userId = cr13(s).author.user.id;
    });
    const box = await screen.findByRole("region", { name: "Merge status" }, LONG);
    const fixes = await within(box).findAllByRole("button", { name: "Request a review" }, LONG);
    await gear();
    await user.click(fixes[0]);
    expect(await screen.findByRole("searchbox", { name: "Search people" }, LONG)).toBeTruthy();
  });

  it("searches, ticks a person, and shows them waiting", async () => {
    const user = userEvent.setup();
    setup(AUTHOR);
    await user.click(await gear());
    await user.type(await screen.findByRole("searchbox", { name: "Search people" }), "mai");
    const tick = await screen.findByRole("checkbox", { name: "Mai Le" }, LONG);
    await waitFor(() => expect(screen.queryByRole("checkbox", { name: "Linh Tran" })).toBeNull(), LONG);
    await user.click(tick);
    await waitFor(() => expect(sent("PUT", /reviewers$/)).toEqual([{ user_ids: ["u3"] }]), LONG);
    await waitFor(() => expect(screen.getByRole("checkbox", { name: "Mai Le" }).getAttribute("aria-checked")).toBe("true"), LONG);
    await user.keyboard("{Escape}");
    const list = within(await panel()).getByTestId("reviewer-list");
    const row = within(list).getByText("Mai Le").closest("li") as HTMLElement;
    expect(within(row).getByRole("img", { name: "Awaiting review" })).toBeTruthy();
  });

  it("takes a request back, and keeps the others", async () => {
    const user = userEvent.setup();
    setup(AUTHOR, (s) => rg(s).asked.set(13, ["u3", "u1"]));
    await user.click(await gear());
    await user.click(await screen.findByRole("checkbox", { name: "Mai Le" }, LONG));
    await waitFor(() => expect(sent("PUT", /reviewers$/)).toEqual([{ user_ids: ["u1"] }]), LONG);
  });

  it("says why when the server refuses", async () => {
    const user = userEvent.setup();
    setup(AUTHOR, (s) => {
      rg(s).askReply = { status: 422, body: { error: "this person cannot be asked to review", code: "plan_person_not_allowed" } };
    });
    await user.click(await gear());
    await user.click(await screen.findByRole("checkbox", { name: "Mai Le" }, LONG));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toContain("cannot be asked to review");
  });

  it("names the person in the timeline entries", async () => {
    setup(READ, (s) => {
      const who = { reviewer: { id: "u3", display_name: "Mai Le" } };
      s.addCrEvent(13, { id: "a", kind: "review_requested", actor: { id: "u1", display_name: "Linh Tran" }, data: who });
      s.addCrEvent(13, { id: "b", kind: "review_request_removed", actor: { id: "u1", display_name: "Linh Tran" }, data: who });
    });
    const timeline = await screen.findByTestId("cr-timeline", undefined, LONG);
    expect(timeline.textContent).toContain("requested a review from Mai Le");
    expect(timeline.textContent).toContain("removed the review request for Mai Le");
  });
});

describe("a draft", () => {
  const draft = (s: FakeDbtServer) => Object.assign(cr13(s), { draft: true });

  it("can be marked ready for review from the merge box", async () => {
    const user = userEvent.setup();
    setup(AUTHOR, draft);
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    await user.click(await within(bar).findByRole("button", { name: "Ready for review" }, LONG));
    await waitFor(() => expect(sent("PATCH", /change-requests\/13$/)).toEqual([{ draft: false }]), LONG);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Ready for review" })).toBeNull(), LONG);
  });

  it("offers it only to who may edit", async () => {
    setup(READ, draft);
    await screen.findByTestId("gate-bar", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Ready for review" })).toBeNull();
  });

  it("says when GitHub refuses", async () => {
    const user = userEvent.setup();
    setup(AUTHOR, (s) => {
      draft(s);
      s.crEditReply = { status: 502, body: { error: "the Git host refused the change", code: "git_host_error" } };
    });
    await user.click(await screen.findByRole("button", { name: "Ready for review" }, LONG));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toBeTruthy();
    expect(screen.getByRole("button", { name: "Ready for review" })).toBeTruthy();
  });
});

describe("editing the title and description", () => {
  const start = async (user: ReturnType<typeof userEvent.setup>) => {
    await user.click(await screen.findByRole("button", { name: "Edit title" }, LONG));
    return screen.findByRole("textbox", { name: "Title" });
  };

  it("saves the title in place with the text it was edited from", async () => {
    const user = userEvent.setup();
    setup(AUTHOR);
    const input = await start(user);
    await user.clear(input);
    await user.type(input, "Better title");
    await user.click(screen.getByRole("button", { name: "Save title" }));
    await waitFor(() => expect(sent("PATCH", /change-requests\/13$/)).toEqual([{ title: "Better title", expected_title: "Add revenue_by_region mart" }]), LONG);
    await waitFor(() => expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("Better title"), LONG);
  });

  it("has no Edit for who may not", async () => {
    setup(READ);
    await screen.findByTestId("gate-bar", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Edit title" })).toBeNull();
  });

  it("keeps the draft when someone else changed it, and a second Save replaces their text", async () => {
    const user = userEvent.setup();
    setup(AUTHOR);
    const input = await start(user);
    await user.clear(input);
    await user.type(input, "Mine");
    cr13(server).title = "Theirs";
    await user.click(screen.getByRole("button", { name: "Save title" }));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toContain("Theirs");
    expect((screen.getByRole("textbox", { name: "Title" }) as HTMLInputElement).value).toBe("Mine");
    await user.click(screen.getByRole("button", { name: "Save title" }));
    await waitFor(() => expect(cr13(server).title).toBe("Mine"), LONG);
  });

  it("sends the description it was edited from", async () => {
    const user = userEvent.setup();
    setup(AUTHOR);
    await user.click(await screen.findByRole("button", { name: "Edit description" }, LONG));
    const box = await screen.findByRole("textbox", { name: "Edit description" });
    await user.clear(box);
    await user.type(box, "New text");
    cr13(server).description = "Theirs";
    const card = box.closest("[data-name]") as HTMLElement;
    await user.click(within(card).getByRole("button", { name: "Save" }));
    expect((await within(card).findByRole("alert", undefined, LONG)).textContent).toContain("changed since you opened it");
    expect(sent("PATCH", /change-requests\/13$/)[0]).toEqual({ description: "New text", expected_description: "Revenue by region for the finance dashboard." });
    await user.click(within(card).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(cr13(server).description).toBe("New text"), LONG);
  });
});
