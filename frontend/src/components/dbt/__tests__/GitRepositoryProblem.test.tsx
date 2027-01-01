// The repository under the stored name is not the one the project is connected to: the Git
// connection tab says so, and a refused action shows the server's own sentence.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { GitConnectionTab } from "@/routes/dbt/deploy/GitConnectionTab";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });

// The server's sentence for a project with pull requests (`REPOSITORY_CHANGED`), longer than what an unknown error may show.
const SENTENCE =
  "The repository under this name is not the one this project is connected to: it was deleted and made again, or another repository took the name. Nothing is written from it or to it. Create a new dbt project for this repository.";
// And for a project without any (`REPOSITORY_CHANGED_EMPTY`), which connecting again recovers.
const EMPTY_SENTENCE =
  "The repository under this name is not the one this project is connected to: it was deleted and made again, or another repository took the name. Nothing is written from it or to it. Connect the Git host again to use this repository.";
// An uncoded 409, as `egret_core::Error::Conflict` answers it.
const REFUSED = { status: 409, body: { error: `conflict: ${SENTENCE}` } };

const AUTHOR = ["dbt:read", "dbt:cr:read", "dbt:cr:create"];
const MERGER = [...AUTHOR, "dbt:review", "dbt:merge"];
const MANAGER = ["dbt:read", "dbt:manage"];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

interface Opts {
  permissions: string[];
  problem?: string;
  refuse?: RegExp;
  /** Answers the connection read without dbt:manage, which the real server refuses. */
  openRead?: boolean;
  tweak?: (s: FakeDbtServer) => void;
}

function mount(path: string, { permissions, problem, refuse, openRead, tweak }: Opts, ui?: React.ReactNode) {
  server = new FakeDbtServer({ permissions: [...permissions] });
  server.seedChangeRequests();
  server.seedReviewGate();
  server.rg.ownerGroup.add("u1");
  tweak?.(server);
  if (problem) server.gitHost = { ...server.gitHost!, problem };
  const handle = server.handle.bind(server);
  server.handle = (method, url, body) => {
    if (openRead && method === "GET" && url.endsWith("/git-host")) return { status: 200, body: server.gitHost };
    const reply = handle(method, url, body);
    if (refuse && method !== "GET" && refuse.test(new URL(url, "http://x").pathname)) return REFUSED;
    return reply;
  };
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[path]}>
          {ui ?? (
            <Routes>
              <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
            </Routes>
          )}
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const gitTab = (opts: Opts) => mount(`/explore/${WS}/dbt/${PROJECT}?tab=git`, opts);
const pullRequest = (opts: Opts) => mount(`/explore/${WS}/dbt/changes/${PROJECT}/13`, opts);
const puts = () => server.calls.filter((c) => c.method === "PUT" && c.path.endsWith("/git-host"));

describe("Git connection of a repository made again", () => {
  it.each([
    ["with pull requests", SENTENCE],
    ["without pull requests", EMPTY_SENTENCE],
  ])("warns at the top with the server's sentence and what Egret stopped doing, %s", async (_, sentence) => {
    gitTab({ permissions: MANAGER, problem: sentence });
    const warning = await screen.findByTestId("git-problem", undefined, LONG);
    expect(warning).toHaveAttribute("role", "alert");
    expect(warning).toHaveTextContent(sentence);
    expect(warning).toHaveTextContent("webhooks are answered ignored");
    expect(warning).toHaveTextContent("Push in Studio and reloading the policy are refused");
    expect(warning).toHaveTextContent("goes away when the original repository answers under this name again");
    expect(screen.getByTestId("git-connection").firstElementChild).toBe(warning);
  });

  it("lets a manager connect again with the secret in use when the sentence says so", async () => {
    gitTab({ permissions: MANAGER, problem: EMPTY_SENTENCE });
    const again = await screen.findByRole("button", { name: "Connect again" }, LONG);
    expect(screen.queryByText(/This is the secret in use/)).toBeNull();
    await userEvent.click(again);
    await waitFor(() => expect(puts()).toHaveLength(1), LONG);
    expect(puts()[0].body).toMatchObject({ token_secret_id: "sec1" });
  });

  // With pull requests the way out is a new dbt project; the tab must not offer to connect again.
  it("offers no reconnection where the sentence asks for a new project", async () => {
    gitTab({ permissions: MANAGER, problem: SENTENCE });
    expect(await screen.findByRole("button", { name: "Save" }, LONG)).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Connect again" })).toBeNull();
    expect(screen.getByTestId("git-problem")).not.toHaveTextContent(/[Cc]onnect(ing)? .{0,20}again/);
  });

  it("looks as before without a problem", async () => {
    gitTab({ permissions: MANAGER });
    expect(await screen.findByRole("button", { name: "Save" }, LONG)).toBeDisabled();
    expect(screen.getByText(/This is the secret in use/)).toBeTruthy();
    expect(screen.queryByTestId("git-problem")).toBeNull();
    expect(screen.queryByRole("button", { name: "Connect again" })).toBeNull();
  });

  // The tab itself needs dbt:manage; the component must not offer the button to anyone else.
  it.each([
    ["with a problem", SENTENCE],
    ["without a problem", undefined],
  ])("offers no button to a person who may not change it, %s", async (_, problem) => {
    const tab = <Route path="/explore/:workspace/git" element={<GitConnectionTab ws={WS} projectId={PROJECT} />} />;
    mount(`/explore/${WS}/git`, { permissions: ["dbt:read"], problem, openRead: true }, <Routes>{tab}</Routes>);
    await screen.findByText("Repository", undefined, LONG);
    expect(screen.queryByTestId("git-problem") !== null).toBe(problem !== undefined);
    expect(screen.queryByRole("button", { name: /Connect|Save/ })).toBeNull();
  });
});

describe("a refused action on the pull request page says why", () => {
  it("close", async () => {
    pullRequest({ permissions: AUTHOR, refuse: /\/close$/ });
    await userEvent.click(await screen.findByRole("button", { name: "Close pull request" }, LONG));
    const dialog = await screen.findByRole("alertdialog", { name: "Close #13?" }, LONG);
    await userEvent.click(within(dialog).getByRole("button", { name: "Close pull request" }));
    await waitFor(() => expect(screen.getAllByRole("alert").map((a) => a.textContent)).toContain(SENTENCE), LONG);
  });

  it("merge", async () => {
    pullRequest({ permissions: MERGER, refuse: /\/merge$/ });
    const form = await screen.findByTestId("review-form", undefined, LONG);
    await userEvent.click(within(form).getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(screen.getByTestId("gate-headline").textContent).toBe("Ready to merge"), LONG);
    await userEvent.click(await screen.findByTestId("merge-open", undefined, LONG));
    await userEvent.click(screen.getByTestId("merge-confirm"));
    await waitFor(() => expect(within(screen.getByRole("dialog")).getByRole("alert")).toHaveTextContent(SENTENCE), LONG);
  });

  it("edit the title", async () => {
    pullRequest({ permissions: AUTHOR, refuse: /\/change-requests\/13$/ });
    await userEvent.click(await screen.findByRole("button", { name: "Edit title" }, LONG));
    const input = await screen.findByRole("textbox", { name: "Title" });
    await userEvent.type(input, " again{Enter}");
    expect(await screen.findByText(SENTENCE, undefined, LONG)).toBeTruthy();
  });

  it("edit the description", async () => {
    pullRequest({ permissions: AUTHOR, refuse: /\/change-requests\/13$/ });
    await userEvent.click(await screen.findByRole("button", { name: "Edit description" }, LONG));
    const box = await screen.findByRole("textbox", { name: "Edit description" });
    await userEvent.type(box, " again");
    const card = box.closest("[data-name]") as HTMLElement;
    await userEvent.click(within(card).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(within(card).getByRole("alert")).toHaveTextContent(SENTENCE), LONG);
  });

  it("create", async () => {
    mount(`/explore/${WS}/dbt/changes`, { permissions: AUTHOR, refuse: /\/change-requests$/, tweak: (s) => s.remoteBranches.add("feature/new-thing") });
    await userEvent.click(await screen.findByRole("button", { name: "New pull request" }, LONG));
    const dialog = within(await screen.findByRole("dialog"));
    await userEvent.click(await dialog.findByRole("button", { name: "feature/new-thing" }, LONG));
    await userEvent.click(dialog.getByRole("button", { name: "Create pull request" }));
    await waitFor(() => expect(dialog.getByRole("alert")).toHaveTextContent(SENTENCE), LONG);
  });

  it("reopen", async () => {
    const closed = (s: FakeDbtServer) => {
      const all = (s as unknown as { changeRequests: { number: number; status: string }[] }).changeRequests;
      all.find((c) => c.number === 13)!.status = "closed";
    };
    pullRequest({ permissions: AUTHOR, refuse: /\/reopen$/, tweak: closed });
    await userEvent.click(await screen.findByRole("button", { name: "Reopen" }, LONG));
    await waitFor(() => expect(screen.getAllByRole("alert").map((a) => a.textContent)).toContain(SENTENCE), LONG);
  });
});
