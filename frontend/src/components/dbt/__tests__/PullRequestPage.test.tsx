import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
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
const REVIEWER = [...AUTHOR, "dbt:review"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function Search() {
  return <output data-testid="search">{useLocation().search}</output>;
}

function setup(tab: string, permissions: string[], tweak?: (s: FakeDbtServer) => void, n = 13) {
  server = new FakeDbtServer({ permissions: [...permissions] });
  server.seedChangeRequests();
  server.seedReviewGate();
  tweak?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/changes/${PROJECT}/${n}${tab ? `?tab=${tab}` : ""}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
          <Search />
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const selected = () => screen.getByRole("tab", { selected: true }).textContent;
const calls = (method: string, end: RegExp) => server.calls.filter((c) => c.method === method && end.test(c.path));
const said = (id: string, user: string, body: string, at = "2026-12-09T08:00:00Z") => ({
  id,
  kind: "comment",
  at,
  actor: { id: user, display_name: user === "u1" ? "Linh Tran" : "Minh Pham" },
  comment: { body_md: body, edited_at: null, deleted: false, can_edit: false, can_delete: false },
});
const box = () => screen.findByRole("textbox", { name: "Comment" }, LONG);
const commit = (i: number) => ({ sha: `${i}`.padStart(40, "a"), message_first_line: `Change number ${i}`, author_name: "Minh Pham", author_login: i === 1 ? "minhpham" : null, committed_at: "2026-12-08T08:00:00Z" });

describe("tabs of a pull request", () => {
  it("are Conversation, Commits, Checks, Files changed, then Impact and Plan", async () => {
    setup("", READ);
    await screen.findByTestId("gate-bar", undefined, LONG);
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["Conversation", "Commits", "Checks", "Files changed", "Impact", "Plan"]);
  });

  it.each([
    ["overview", "Conversation"],
    ["reviews", "Conversation"],
    ["nothing-like-this", "Conversation"],
    ["files", "Files changed"],
    ["checks", "Checks"],
    ["impact", "Impact"],
    ["plan", "Plan"],
  ])("opens the old link ?tab=%s on %s", async (tab, name) => {
    setup(tab, READ);
    // A tab gets its count once its data is loaded, before or after this looks.
    const withCount = new RegExp(`^${name}( \\d+)?$`);
    await screen.findByRole("tab", { name: withCount }, LONG);
    expect(selected()).toMatch(withCount);
  });

  it("moves between tabs with the arrow keys and keeps the tab in the URL", async () => {
    const user = userEvent.setup();
    setup("", READ);
    (await screen.findByRole("tab", { name: /^Conversation( \d+)?$/ }, LONG)).focus();
    await user.keyboard("{ArrowRight}");
    await waitFor(() => expect(selected()).toMatch(/^Commits( \d+)?$/));
    expect(screen.getByTestId("search").textContent).toBe("?tab=commits");
    await user.keyboard("{ArrowLeft}");
    await waitFor(() => expect(screen.getByTestId("search").textContent).toBe(""));
  });
});

describe("conversation", () => {
  it("shows a review the host sent again as one card, at its newest entry", async () => {
    const review = { id: "rv9", verdict: "approve", state: "active", reviewer: { user: null, host_login: "minhpham" }, head_sha: "a".repeat(40), body: "Looks right.", dismiss_reason: null, submitted_at: "2026-12-09T09:00:00Z" };
    setup("", READ, (s) => {
      s.addCrEvent(13, { id: "first", kind: "review_submitted", at: "2026-12-09T09:00:00Z", review });
      s.addCrEvent(13, { id: "again", kind: "review_submitted", at: "2026-12-09T10:00:00Z", review });
    });
    await screen.findByTestId("cr-timeline", undefined, LONG);
    expect(screen.getAllByTestId("review-rv9")).toHaveLength(1);
  });

  it("leaves issue events out without dbt:plan:read even if the answer carries them", async () => {
    setup("", READ, (s) => {
      s.addCrEvent(13, { id: "link", kind: "issue_linked", data: { issue: { number: 7, key: "EG-7", title: "Daily revenue", state: "open" } } });
      s.addCrEvent(13, { id: "push", kind: "head_updated" });
      // The server does not send these to such a reader; the page does not rely on that alone.
      Object.assign(s, { crTimeline: (n: number) => s.crEvents.get(n) ?? [] });
    });
    await screen.findByTestId("cr-timeline", undefined, LONG);
    expect(screen.queryByText(/Daily revenue/)).toBeNull();
  });

  it("puts the timeline above the merge box and the merge box above the comment box", async () => {
    setup("", REVIEWER);
    const bar = await screen.findByTestId("gate-bar", undefined, LONG);
    const composer = await box();
    const heading = screen.getByRole("region", { name: "Timeline" });
    const after = (a: Node, b: Node) => Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);
    expect(after(heading, bar)).toBe(true);
    expect(after(bar, composer)).toBe(true);
    expect(screen.getByText("Comments stay in Egret.")).toBeTruthy();
  });

  it("says the state in a short line that jumps to the merge box", async () => {
    const user = userEvent.setup();
    setup("files", REVIEWER);
    const line = await screen.findByTestId("merge-line", undefined, LONG);
    expect(line.textContent).toContain("Ask a reviewer for 1 more approval");
    await user.click(line);
    await waitFor(() => expect(selected()).toBe("Conversation"));
    await waitFor(() => expect(document.activeElement?.id).toBe("merge-box"));
    expect(within(document.getElementById("merge-box")!).getByTestId("gate-bar")).toBeTruthy();
  });

  it("shows comments and reviews in the timeline, oldest first", async () => {
    setup("", READ, (s) => {
      s.addCrEvent(13, said("a", "u2", "First words", "2026-12-09T07:00:00Z"));
      s.addCrEvent(13, {
        id: "b",
        kind: "review_submitted",
        at: "2026-12-09T07:30:00Z",
        review: { id: "rv9", verdict: "request_changes", state: "stale", reviewer: { user: null, host_login: "octo" }, head_sha: "abcdef0123", body: "Rename it", dismiss_reason: null, submitted_at: "2026-12-09T07:30:00Z" },
      });
    });
    const list = await screen.findByTestId("cr-timeline", undefined, LONG);
    const text = list.textContent ?? "";
    expect(text.indexOf("First words")).toBeGreaterThanOrEqual(0);
    expect(text.indexOf("Rename it")).toBeGreaterThan(text.indexOf("First words"));
    const review = within(list).getByTestId("review-rv9");
    expect(review.textContent).toContain("@octo");
    expect(review.textContent).toContain("Out of date");
  });

  it("loads the older entries on demand and keeps one order", async () => {
    const user = userEvent.setup();
    setup("", READ, (s) => {
      s.crPageSize = 2;
      for (const [id, body] of [["a", "oldest"], ["b", "middle one"], ["c", "newer"], ["d", "newest"]]) s.addCrEvent(13, said(id, "u2", `The ${body}`));
    });
    const list = await screen.findByTestId("cr-timeline", undefined, LONG);
    expect(list.textContent).not.toContain("The oldest");
    await user.click(screen.getByRole("button", { name: "Show older entries" }));
    await waitFor(() => expect(list.textContent).toContain("The oldest"), LONG);
    const text = list.textContent!;
    expect(["The oldest", "The middle one", "The newer", "The newest"].map((t) => text.indexOf(t))).toEqual([...["The oldest", "The middle one", "The newer", "The newest"].map((t) => text.indexOf(t))].sort((a, b) => a - b));
  });
});

describe("what arrives while somebody reads", () => {
  const send = async (user: ReturnType<typeof userEvent.setup>, text: string) => {
    await user.type(await box(), text);
    await user.keyboard("{Control>}{Enter}{/Control}");
  };

  it("keeps the older entries that are open when a new event arrives", async () => {
    const user = userEvent.setup();
    setup("", AUTHOR, (s) => {
      s.crPageSize = 2;
      ["oldest", "middle one", "newer", "newer still", "almost newest", "newest"].forEach((body, i) => s.addCrEvent(13, said(`c${i}`, "u2", `The ${body}`, `2026-12-09T0${i}:00:00Z`)));
    });
    const list = await screen.findByTestId("cr-timeline", undefined, LONG);
    const open = () => screen.queryByRole("button", { name: "Show older entries" });
    await screen.findByRole("button", { name: "Show older entries" }, LONG);
    for (let button = open(); button; button = open()) {
      const before = list.textContent!.length;
      await user.click(button);
      await waitFor(() => expect(list.textContent!.length).toBeGreaterThan(before), LONG);
    }
    expect(list.textContent).toContain("The oldest");
    await send(user, "Just now");
    await waitFor(() => expect(list.textContent).toContain("Just now"), LONG);
    for (const text of ["The oldest", "The middle one", "The newer", "The newest"]) await waitFor(() => expect(list.textContent).toContain(text), LONG);
  });

  it("keeps the commit on screen after a push, and reviews that one until Reload", async () => {
    const user = userEvent.setup();
    setup("", [...AUTHOR, "dbt:review"]);
    await screen.findByTestId("review-form", undefined, LONG);
    const cr = server.changeRequests.find((c) => c.number === 13)!;
    const before = cr.head_sha;
    cr.head_sha = "f".repeat(40);
    await send(user, "Pushed under me");
    await screen.findByTestId("new-commits", undefined, LONG);
    expect(screen.getByTestId("new-commits").textContent).toContain("New commits were pushed. Reload to review them.");

    await user.click(within(screen.getByTestId("review-form")).getByRole("button", { name: "Approve" }));
    expect((await within(screen.getByTestId("review-form")).findByRole("alert", undefined, LONG)).textContent).toContain("The branch has new commits since you opened the page.");
    expect(calls("POST", /\/change-requests\/13\/reviews$/)[0].body).toMatchObject({ head_sha: before });

    await user.click(screen.getByRole("tab", { name: /^Files changed/ }));
    expect(await screen.findByTestId("new-commits", undefined, LONG)).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Reload" }));
    await waitFor(() => expect(screen.queryByTestId("new-commits")).toBeNull(), LONG);
    await user.click(screen.getByRole("button", { name: "Review changes" }));
    expect(screen.getByTestId("review-form").textContent).toContain("Applies to commit fffffff");
  });

  it.each(["the file list", "a diff"])("offers Reload when %s finds a push the page does not know of", async (where) => {
    const user = userEvent.setup();
    setup("", REVIEWER);
    await screen.findByTestId("review-form", undefined, LONG);
    const push = () => server.rg.hostAhead.set(13, "f".repeat(40));
    if (where === "the file list") push();
    await user.click(screen.getByRole("tab", { name: /^Files changed/ }));
    if (where === "a diff") {
      const rows = within(await screen.findByRole("list", { name: "Changed files" }, LONG));
      push();
      await user.click(rows.getAllByRole("button")[0]);
    }
    await screen.findByTestId("new-commits", undefined, LONG);
    expect(screen.queryByText(/Could not load/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "Reload" }));
    await waitFor(() => expect(screen.queryByTestId("new-commits")).toBeNull(), LONG);
    await screen.findByRole("list", { name: "Changed files" }, LONG);
  });
});

describe("comments", () => {
  it.each([
    ["only read", READ],
    ["only review", [...READ, "dbt:review"]],
  ])("has no comment box for who may %s", async (_, permissions) => {
    setup("", permissions);
    await screen.findByTestId("gate-bar", undefined, LONG);
    expect(screen.queryByRole("textbox", { name: "Comment" })).toBeNull();
  });

  it("sends with Ctrl+Enter, shows the comment and leaves the gate as it was", async () => {
    const user = userEvent.setup();
    setup("", AUTHOR);
    const before = (await screen.findByTestId("gate-headline", undefined, LONG)).textContent;
    await user.type(await box(), "Looks fine to me");
    await user.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(screen.getByTestId("cr-timeline").textContent).toContain("Looks fine to me"), LONG);
    expect(calls("POST", /\/change-requests\/13\/comments$/).map((c) => c.body)).toEqual([{ body_md: "Looks fine to me" }]);
    expect(((await box()) as HTMLTextAreaElement).value).toBe("");
    expect(screen.getByTestId("gate-headline").textContent).toBe(before);
  });

  it("keeps the typed text and says why when the server refuses", async () => {
    const user = userEvent.setup();
    setup("", AUTHOR);
    const field = (await box()) as HTMLTextAreaElement;
    server.permissions.splice(server.permissions.indexOf("dbt:cr:create"), 1);
    await user.type(field, "Keep me");
    await user.click(screen.getByRole("button", { name: "Comment" }));
    expect(await screen.findByRole("alert", undefined, LONG)).toBeTruthy();
    expect(field.value).toBe("Keep me");
  });

  it("offers Edit and Delete only on what this viewer may change", async () => {
    setup("", AUTHOR, (s) => {
      s.addCrEvent(13, said("mine", "u1", "Mine"));
      s.addCrEvent(13, said("theirs", "u2", "Theirs"));
    });
    const list = await screen.findByTestId("cr-timeline", undefined, LONG);
    const item = (text: string) => within(within(list).getByText(text).closest("li") as HTMLElement);
    expect(item("Mine").getByRole("button", { name: "Edit comment" })).toBeTruthy();
    expect(item("Mine").getByRole("button", { name: "Delete comment" })).toBeTruthy();
    expect(item("Theirs").queryByRole("button", { name: "Edit comment" })).toBeNull();
    expect(item("Theirs").queryByRole("button", { name: "Delete comment" })).toBeNull();
  });

  it("lets a manager delete someone else's comment, not edit it", async () => {
    setup("", [...AUTHOR, "dbt:manage"], (s) => s.addCrEvent(13, said("theirs", "u2", "Theirs")));
    const list = await screen.findByTestId("cr-timeline", undefined, LONG);
    const item = within(within(list).getByText("Theirs").closest("li") as HTMLElement);
    expect(item.getByRole("button", { name: "Delete comment" })).toBeTruthy();
    expect(item.queryByRole("button", { name: "Edit comment" })).toBeNull();
  });

  it("is still offered after merging", async () => {
    setup("", AUTHOR, (s) => { s.changeRequests.find((c) => c.number === 13)!.status = "merged"; });
    expect(await box()).toBeTruthy();
  });
});

describe("review", () => {
  it("opens the same form from Files changed and keeps what was typed", async () => {
    const user = userEvent.setup();
    setup("files", REVIEWER);
    const open = await screen.findByRole("button", { name: "Review changes" }, LONG);
    expect(open.getAttribute("aria-expanded")).toBe("false");
    await user.click(open);
    await user.type(within(screen.getByTestId("review-form")).getByRole("textbox"), "Half written");
    await user.click(screen.getByRole("tab", { name: "Conversation" }));
    const form = await screen.findByTestId("review-form", undefined, LONG);
    expect((within(form).getByRole("textbox") as HTMLTextAreaElement).value).toBe("Half written");
  });

  it("puts a sent approval in the timeline and updates the merge box", async () => {
    const user = userEvent.setup();
    setup("", REVIEWER, (s) => s.rg.ownerGroup.add("u1"));
    const form = await screen.findByTestId("review-form", undefined, LONG);
    await waitFor(() => expect(within(form).getByRole("button", { name: "Approve" })).toBeTruthy(), LONG);
    await user.click(within(form).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"), LONG);
    await waitFor(() => expect(within(screen.getByTestId("cr-timeline")).getByTestId("review-rv1")).toBeTruthy(), LONG);
  });

  it("has no Review changes button on a merged pull request", async () => {
    setup("files", REVIEWER, (s) => { s.changeRequests.find((c) => c.number === 13)!.status = "merged"; });
    await screen.findByRole("tab", { name: "Files changed" }, LONG);
    await screen.findByTestId("merge-line", undefined, LONG);
    expect(screen.queryByRole("button", { name: "Review changes" })).toBeNull();
  });
});

describe("commits", () => {

  it("lists them oldest first with who and which", async () => {
    setup("commits", READ, (s) => s.crCommits.set(13, [commit(1), commit(2)]));
    const list = await screen.findByRole("list", { name: "Commits" }, LONG);
    const items = within(list).getAllByRole("listitem").map((li) => li.textContent);
    expect(items[0]).toContain("Change number 1");
    expect(items[0]).toContain("@minhpham");
    expect(items[0]).toContain("aaaaaaa");
    expect(items[1]).toContain("Minh Pham");
  });

  it("says when the list was cut at 250", async () => {
    setup("commits", READ, (s) => {
      s.crCommits.set(13, Array.from({ length: 250 }, (_, i) => commit(i + 1)));
      s.crCommitsTruncated = true;
    });
    const list = await screen.findByRole("list", { name: "Commits" }, LONG);
    expect(within(list).getAllByRole("listitem")).toHaveLength(250);
    expect(screen.getByText(/Only the first 250 commits are shown/)).toBeTruthy();
  });

  it("shows the host's error with a way to try again", async () => {
    const user = userEvent.setup();
    setup("commits", READ, (s) => { s.crCommitsReply = { status: 502, body: { error: "GitHub could not be reached.", code: "git_host_unreachable" } }; });
    const retry = await screen.findByRole("button", { name: "Try again" }, LONG);
    server.crCommitsReply = null;
    server.crCommits.set(13, [commit(1)]);
    await user.click(retry);
    expect(await screen.findByText("Change number 1", undefined, LONG)).toBeTruthy();
  });

  it("has an empty state", async () => {
    setup("commits", READ);
    expect(await screen.findByText("This pull request has no commits.", undefined, LONG)).toBeTruthy();
  });
});

describe("the page reads like the issue page", () => {
  it("puts the number behind the title, then the state and who wants to merge what into what", async () => {
    setup("", READ);
    expect(await screen.findByRole("heading", { level: 1, name: "Add revenue_by_region mart #13" }, LONG)).toBeTruthy();
    const state = screen.getByTestId("cr-state");
    expect(state.textContent).toBe("Open");
    expect(state.parentElement!.textContent).toMatch(/wants to merge commits into main from /);
  });

  it("puts the number of commits in that sentence once the Commits tab knows it", async () => {
    const user = userEvent.setup();
    setup("", READ, (s) => { s.crCommits.set(13, [commit(1), commit(2)]); });
    await screen.findByTestId("cr-state", undefined, LONG);
    expect(calls("GET", /\/commits$/)).toHaveLength(0);
    await user.click(screen.getByRole("tab", { name: "Commits" }));
    await screen.findByRole("list", { name: "Commits" }, LONG);
    expect(screen.getByTestId("cr-state").parentElement!.textContent).toContain("wants to merge 2 commits into");
    expect(screen.getByRole("tab", { name: /^Commits/ }).textContent).toBe("Commits 2");
  });

  it("starts the conversation with the description and has no Timeline heading", async () => {
    setup("", READ);
    const timeline = await screen.findByRole("region", { name: "Timeline" }, LONG);
    expect(screen.queryByRole("heading", { name: "Timeline" })).toBeNull();
    const card = screen.getByText("opened", { exact: false, selector: "span" });
    expect(card.compareDocumentPosition(timeline) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("names who did an event, in front of what they did", async () => {
    setup("", READ, (s) => { s.addCrEvent(13, { id: "push", kind: "head_updated", actor: { id: "u2", display_name: "Minh Pham" } }); });
    const timeline = await screen.findByTestId("cr-timeline", undefined, LONG);
    expect(timeline.textContent).toContain("Minh Pham pushed a new commit");
  });

  it("closes from beside Comment, after asking", async () => {
    const user = userEvent.setup();
    setup("", REVIEWER);
    const composer = await box();
    const close = screen.getByRole("button", { name: "Close pull request" });
    expect(composer.compareDocumentPosition(close) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await user.click(close);
    expect(await screen.findByRole("alertdialog", { name: "Close #13?" }, LONG)).toBeTruthy();
    expect(calls("POST", /\/close$/)).toHaveLength(0);
  });
});
