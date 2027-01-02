import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
// The lineage graph pulls in dagre and the canvas: the tab's own test covers it.
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div data-testid="lineage-graph" /> }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import StudioPage from "@/routes/dbt/StudioPage";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { runEditorCommand, stub } from "./monacoStub";

const LONG = { timeout: 6000 };
const REPLACED =
  "The repository under this name is not the one this project is connected to: it was deleted and made again, or another repository took the name. Nothing is written from it or to it. Create a new dbt project for this repository.";
vi.setConfig({ testTimeout: 20000 });
let server: FakeDbtServer;

beforeEach(() => {
  localStorage.clear();
  stub.commands.clear();
  toast.success.mockReset();
  toast.error.mockReset();
  toast.info.mockReset();
  stub.mouseDown = null;
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

/** `staleTime` as in the app (`api/queryClient.ts`): reads younger than that are served from cache on remount. */
function renderStudio(opts: ConstructorParameters<typeof FakeDbtServer>[0] = {}, staleTime = 0) {
  server = new FakeDbtServer(opts);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/studio`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/:projectId/studio" element={<StudioPage />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

/** Expand each folder on the way (the tree opens only its top level), then open the file. */
const openFile = async (path: string) => {
  const tree = await screen.findByRole("tree", { name: "Project files" }, LONG);
  const parts = path.split("/");
  for (const [i, part] of parts.entries()) {
    const item = await within(tree).findByText(part, undefined, LONG);
    const row = item.closest('[role="treeitem"]');
    if (i < parts.length - 1 && row?.getAttribute("aria-expanded") === "true") continue;
    await userEvent.click(item);
  }
};
// The panel group swallows the pointer-down that would focus the field under jsdom: focus it by hand.
const typeIn = async (el: HTMLElement, text: string) => {
  el.focus();
  await userEvent.type(el, text, { skipClick: true });
};
const editor = (path: string) => screen.findByRole("textbox", { name: `Editor dbt:///${path}` }, LONG);

describe("dbt Studio", () => {
  /** Class-level only: jsdom applies no Tailwind CSS, so this checks the class names, not the computed margin. */
  it("cancels the main padding with a negative margin only from sm up (phones keep p-2)", async () => {
    const { container } = renderStudio();
    await screen.findByTestId("dbt-status-branch", undefined, LONG);
    const root = container.querySelector<HTMLElement>('[class~="min-h-[32rem]"]')!;
    const tokens = root.className.split(/\s+/);
    expect(tokens).not.toContain("-m-6");
    expect(tokens).not.toContain("h-[calc(100%+3rem)]");
    expect(tokens).toContain("p-2");
    expect(tokens).toContain("sm:-m-6");
    expect(tokens).toContain("sm:h-[calc(100%+3rem)]");
  });

  it("shows an error instead of checking the session forever when the project cannot be loaded", async () => {
    server = new FakeDbtServer();
    server.failAlways.set("GET ", { status: 500, body: { error: "database unavailable" } });
    server.installFetch((name, value) => vi.stubGlobal(name, value));
    const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
    render(
      <QueryClientProvider client={client}>
        <TooltipProvider>
          <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/studio`]}>
            <Routes>
              <Route path="/explore/:workspace/dbt/:projectId/studio" element={<StudioPage />} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </QueryClientProvider>,
    );
    expect(await screen.findByRole("heading", { name: "Could not load this project" }, LONG)).toBeTruthy();
    expect(screen.getByText(SERVER_ERROR_TEXT)).toBeTruthy();
    expect(screen.queryByText("database unavailable")).toBeNull();
    expect(screen.queryByText("Checking your session…")).toBeNull();
    expect(server.calls.filter((c) => c.path.includes("/session"))).toHaveLength(0);
  });

  it("shows the current branch and the protected flag in the status bar", async () => {
    renderStudio();
    const branch = await screen.findByTestId("dbt-status-branch", undefined, LONG);
    expect(within(branch).getByText("main")).toBeTruthy();
    expect(within(branch).getByText("protected")).toBeTruthy();
  });

  it("stacks the explorer above the editor at phone width and keeps the status bar on one line (KI-439)", async () => {
    vi.stubGlobal("matchMedia", (q: string) => ({
      matches: /max-width:\s*639px/.test(q),
      media: q,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }));
    renderStudio();
    const studio = await screen.findByTestId("dbt-studio", undefined, LONG);
    const outer = studio.querySelector<HTMLElement>("[data-group]")!;
    expect(outer.style.flexDirection).toBe("column");
    const status = screen.getByTestId("dbt-status-bar");
    expect(status.className).not.toMatch(/\bflex-wrap\b/);
    expect(status.className).toMatch(/\boverflow-x-auto\b/);
    expect(status.className).toMatch(/\bwhitespace-nowrap\b/);
  });

  it("keeps the explorer beside the editor at desktop width", async () => {
    renderStudio();
    const studio = await screen.findByTestId("dbt-studio", undefined, LONG);
    const outer = studio.querySelector<HTMLElement>("[data-group]")!;
    expect(outer.style.flexDirection).toBe("row");
  });

  it("shows the dbt version the session reports, not the one the project is configured for", async () => {
    renderStudio();
    const v = await screen.findByTestId("dbt-status-version", undefined, LONG);
    expect(v.textContent).toBe("dbt 1.9.4");
  });

  it("shows a dash while the session has not reported a dbt version", async () => {
    renderStudio({ runtimeDbtVersion: null });
    const v = await screen.findByTestId("dbt-status-version", undefined, LONG);
    expect(v.textContent).toBe("dbt —");
  });

  it("does not flag an unprotected branch", async () => {
    renderStudio({ defaultBranch: "main" });
    server.branch = "feature/x";
    const branch = await screen.findByTestId("dbt-status-branch", undefined, LONG);
    expect(within(branch).getByText("feature/x")).toBeTruthy();
    expect(within(branch).queryByText("protected")).toBeNull();
  });

  it("waits for a provisioning session, then shows the IDE", async () => {
    // The session is asked for again every 1.5 s until it is ready: move the clock over the two polls.
    vi.useFakeTimers({ shouldAdvanceTime: true });
    renderStudio({ sessionStates: ["starting", "provisioning"] });
    expect(await screen.findByTestId("dbt-session-wait", undefined, LONG)).toBeTruthy();
    await act(() => vi.advanceTimersByTimeAsync(3500));
    expect(await screen.findByTestId("dbt-studio", undefined, { timeout: 9000 })).toBeTruthy();
  }, 15000);

  it("lists the files and opens one into an editor with its text", async () => {
    renderStudio();
    await openFile("models/staging/stg_orders.sql");
    const box = (await editor("models/staging/stg_orders.sql")) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toContain("source('raw', 'orders')"), LONG);
  });

  it("saves with the sha it opened and clears the unsaved mark", async () => {
    renderStudio();
    await openFile("models/staging/stg_orders.sql");
    const box = await editor("models/staging/stg_orders.sql");
    await waitFor(() => expect((box as HTMLTextAreaElement).value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: "select 1" } });
    expect(await screen.findByLabelText("Unsaved changes")).toBeTruthy();
    runEditorCommand("save");
    await waitFor(() => expect(server.files.get("models/staging/stg_orders.sql")).toBe("select 1"), LONG);
    const put = server.calls.find((c) => c.method === "PUT");
    expect((put?.body as { base_sha256: string }).base_sha256).toMatch(/^sha/);
    await waitFor(() => expect(screen.queryByLabelText("Unsaved changes")).toBeNull(), LONG);
  });

  it("shows the conflict dialog on 409 file_changed and keeps the unsaved text", async () => {
    renderStudio();
    await openFile("models/staging/stg_orders.sql");
    const box = await editor("models/staging/stg_orders.sql");
    await waitFor(() => expect((box as HTMLTextAreaElement).value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: "select mine" } });
    server.editBehind("models/staging/stg_orders.sql", "select theirs");
    runEditorCommand("save");
    expect(await screen.findByText(/changed on the server/, undefined, LONG)).toBeTruthy();
    expect(server.files.get("models/staging/stg_orders.sql")).toBe("select theirs");
    expect((box as HTMLTextAreaElement).value).toBe("select mine");
  });

  it("offers a new branch when committing on the protected branch (422 protected_branch)", async () => {
    renderStudio();
    await openFile("README.md");
    const box = await editor("README.md");
    await waitFor(() => expect((box as HTMLTextAreaElement).value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: "# changed" } });
    runEditorCommand("save");
    await waitFor(() => expect(server.files.get("README.md")).toBe("# changed"), LONG);
    // On a protected branch the primary action is "Create branch", not a commit.
    const git = await screen.findByRole("region", { name: "Git" });
    await waitFor(() => expect(within(git).getByRole("button", { name: /Create branch/ })).toBeTruthy(), LONG);
    expect(server.calls.some((c) => c.path.endsWith("/git/commit"))).toBe(false);
  });

  it("shows the preview rows and sends the selection, not the whole file", async () => {
    renderStudio();
    await openFile("models/staging/stg_orders.sql");
    const box = (await editor("models/staging/stg_orders.sql")) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).not.toBe(""), LONG);
    box.setSelectionRange(0, 6);
    await userEvent.click(screen.getByRole("button", { name: /Preview/ }));
    expect(await screen.findByText("Customer 1", undefined, LONG)).toBeTruthy();
    const call = server.calls.find((c) => c.path.endsWith("/session/preview"));
    expect(call?.body).toMatchObject({ selection: "select", limit: 500 });
    expect(call?.body).not.toHaveProperty("path");
  });

  describe("Build upstream", () => {
    const previewStaging = async () => {
      await openFile("models/staging/stg_orders.sql");
      const box = (await editor("models/staging/stg_orders.sql")) as HTMLTextAreaElement;
      await waitFor(() => expect(box.value).not.toBe(""), LONG);
      await userEvent.click(screen.getByRole("button", { name: /Preview/ }));
    };

    it("explains the refusal, lists the missing models, builds them and previews again by itself", async () => {
      renderStudio({ upstreamMissing: ["stg_orders", "raw_orders"] });
      await previewStaging();
      const panel = await screen.findByTestId("upstream-not-built", undefined, LONG);
      expect(within(panel).getByText("stg_orders")).toBeTruthy();
      expect(within(panel).getByText("raw_orders")).toBeTruthy();
      expect(panel).toHaveTextContent("dbt build --select +stg_orders +raw_orders");
      await userEvent.click(within(panel).getByRole("button", { name: "Build upstream" }));
      expect(await screen.findByTestId("upstream-progress", undefined, LONG)).toHaveTextContent("Building 2 models");
      expect(server.calls.find((c) => c.path.endsWith("/session/build-upstream"))?.body).toEqual({ models: ["stg_orders", "raw_orders"] });
      expect(await screen.findByText("Customer 1", undefined, LONG)).toBeTruthy();
      expect(screen.queryByTestId("upstream-not-built")).toBeNull();
      expect(server.calls.filter((c) => c.path.endsWith("/session/preview"))).toHaveLength(2);
    });

    it("says in plain words that the build failed and lets the user try again", async () => {
      renderStudio({ upstreamMissing: ["stg_orders"], upstreamBuildFails: true });
      await previewStaging();
      await userEvent.click(await screen.findByRole("button", { name: "Build upstream" }, LONG));
      const alert = await screen.findByTestId("upstream-failed", undefined, LONG);
      expect(alert).toHaveTextContent("The build failed: stopped: the engine token expired.");
      expect(alert).toHaveTextContent("stopped: the engine token expired");
      expect(screen.getByRole("button", { name: "Build upstream again" })).toBeEnabled();
    });
  });

  it("Preview and Compile send the editor's text as `sql` and no `path` (the server wants exactly one)", async () => {
    renderStudio();
    await openFile("models/staging/stg_orders.sql");
    const box = (await editor("models/staging/stg_orders.sql")) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: "select 1 -- unsaved" } });
    await userEvent.click(screen.getByRole("button", { name: /Preview/ }));
    expect(await screen.findByText("Customer 1", undefined, LONG)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: /Compile/ }));
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/compile"))).toBe(true), LONG);
    for (const suffix of ["/session/preview", "/session/compile"]) {
      const body = server.calls.find((c) => c.path.endsWith(suffix))?.body as Record<string, unknown>;
      expect(body.sql).toBe("select 1 -- unsaved");
      expect([body.sql != null, body.path != null].filter(Boolean)).toHaveLength(1);
      expect(body.path ?? null).toBeNull();
    }
    expect(toast.error).not.toHaveBeenCalled();
  });

  it("Cmd/Ctrl-Enter outside the editor previews, Cmd/Ctrl-S saves", async () => {
    renderStudio();
    await openFile("models/staging/stg_orders.sql");
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/file"))).toBe(true), LONG);
    fireEvent.keyDown(window, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/preview"))).toBe(true), LONG);
    fireEvent.keyDown(window, { key: "Enter", ctrlKey: true, shiftKey: true });
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/compile"))).toBe(true), LONG);
  });

  it("runs a command typed in the command bar with its --select", async () => {
    renderStudio();
    const bar = await screen.findByLabelText("dbt command", undefined, LONG);
    await typeIn(bar, "dbt build --select orders+");
    await userEvent.click(screen.getByRole("button", { name: "Run" }));
    await waitFor(() => {
      const c = server.calls.find((x) => x.method === "POST" && x.path.endsWith("/session/invocations"));
      expect(c?.body).toMatchObject({ command: "build", select: "orders+" });
    }, LONG);
    expect((await screen.findAllByText(/dbt build --select orders\+/, undefined, LONG)).length).toBeGreaterThan(0);
  });

  it("rejects a command the bar cannot parse without calling the server", async () => {
    renderStudio();
    const bar = await screen.findByLabelText("dbt command", undefined, LONG);
    await typeIn(bar, "dbt frobnicate");
    await userEvent.click(screen.getByRole("button", { name: "Run" }));
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(server.calls.some((c) => c.method === "POST" && c.path.endsWith("/session/invocations"))).toBe(false);
  });

  it("falls back to the wait screen when a call answers 409 session_not_ready", async () => {
    renderStudio();
    await screen.findByTestId("dbt-studio", undefined, LONG);
    // The session leaves `ready` under the user: every session route now answers 409.
    server.sessionStates = ["provisioning"];
    await openFile("README.md");
    expect(await screen.findByTestId("dbt-session-wait", undefined, LONG)).toBeTruthy();
    expect(screen.queryByTestId("dbt-studio")).toBeNull();
  });

  /** Type into the open file's editor stub without saving. */
  const editFile = async (path: string, text: string) => {
    await openFile(path);
    const box = (await editor(path)) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: text } });
    return box;
  };

  describe("protected branch on commit (422)", () => {
    it("opens the create-branch dialog when the server refuses the commit", async () => {
      // The status still says "not protected", so the primary button commits; the server answers 422.
      renderStudio({ statusHidesProtection: true });
      await editFile("README.md", "# changed");
      runEditorCommand("save");
      await waitFor(() => expect(server.files.get("README.md")).toBe("# changed"), LONG);
      const git = await screen.findByRole("region", { name: "Git" });
      await userEvent.click(await within(git).findByRole("button", { name: "Commit and sync" }, LONG));
      const message = await screen.findByLabelText("Commit message", undefined, LONG);
      await typeIn(message, "update readme");
      await userEvent.click(screen.getByRole("button", { name: "Commit and sync", hidden: false }));
      await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/git/commit"))).toBe(true), LONG);
      expect(await screen.findByText(/is protected, so changes cannot be committed to it/, undefined, LONG)).toBeTruthy();
      expect(screen.getByLabelText("Branch name")).toBeTruthy();
      expect(server.committed.get("README.md")).not.toBe("# changed");
    });
  });

  describe("commit and sync when the push fails", () => {
    const commitOnFeature = async (pushError: string) => {
      renderStudio({ branch: "feat/x", pushError });
      await editFile("README.md", "# changed");
      runEditorCommand("save");
      await waitFor(() => expect(server.files.get("README.md")).toBe("# changed"), LONG);
      const git = await screen.findByRole("region", { name: "Git" });
      await userEvent.click(await within(git).findByRole("button", { name: "Commit and sync" }, LONG));
      await typeIn(await screen.findByLabelText("Commit message", undefined, LONG), "update readme");
      await userEvent.click(screen.getByRole("button", { name: "Commit and sync", hidden: false }));
    };

    it("explains the failure, links to the credential screen and keeps the raw stderr behind Details", async () => {
      await commitOnFeature("fatal: could not read Username for 'https://github.com': terminal prompts disabled");
      expect(await screen.findByText(/Your changes are committed, but pushing them/, undefined, LONG)).toBeTruthy();
      const link = screen.getByRole("link", { name: /attach a git credential/i });
      expect(link.getAttribute("href")).toMatch(/\/dbt\/.+\/settings$/);
      expect(screen.getByText(/could not read Username/).closest("details")).toBeTruthy();
    });

    it("keeps the count of the changed files while the dialog stays open after the commit", async () => {
      await commitOnFeature("fatal: Authentication failed");
      await screen.findByText(/Your changes are committed, but pushing them/, undefined, LONG);
      expect(screen.queryByText(/Commits 0 changed files/)).toBeNull();
      expect(screen.getByText(/Your changes are committed. Push them to the remote./)).toBeTruthy();
    });

    it("retries only the push, without a second commit", async () => {
      await commitOnFeature("fatal: Authentication failed");
      await screen.findByText(/Your changes are committed, but pushing them/, undefined, LONG);
      server.pushError = null;
      await userEvent.click(screen.getByRole("button", { name: "Try push again" }));
      await waitFor(() => expect(screen.queryByLabelText("Commit message")).toBeNull(), LONG);
      expect(server.calls.filter((c) => c.path.endsWith("/git/commit"))).toHaveLength(1);
      expect(server.calls.filter((c) => c.path.endsWith("/git/push"))).toHaveLength(2);
    });

    // The server asks the Git host before it writes, so a push can be refused for a reason that is not the credential.
    it.each([
      [409, { error: `conflict: ${REPLACED}` }, REPLACED],
      [502, { error: "the git host cannot be reached", code: "git_host_unreachable" }, /Egret could not reach the Git host/],
      [422, { error: "the git host rejected the token or it lacks permissions", code: "git_host_unauthorized" }, /The Git host refused the token/],
    ])("says why the server refused the push with %i", async (status, body, shown) => {
      const handle = FakeDbtServer.prototype.handle;
      vi.spyOn(FakeDbtServer.prototype, "handle").mockImplementation(function (this: FakeDbtServer, method, url, sent) {
        return url.endsWith("/git/push") ? { status, body } : handle.call(this, method, url, sent);
      });
      await commitOnFeature("unused");
      expect(await screen.findByText(shown, undefined, LONG)).toBeTruthy();
      expect(screen.queryByText(/This usually means the project has no git credential|Details from git/)).toBeNull();
      // A link to attach a credential would not help where the repository was replaced.
      if (status === 409) expect(screen.queryByRole("link", { name: /attach a git credential/i })).toBeNull();
    });
  });

  describe("file explorer (UX gaps)", () => {
    it("creates a file at a sub-path, folders included, and refuses .. and absolute paths", async () => {
      renderStudio();
      await screen.findByTestId("dbt-studio", undefined, LONG);
      await userEvent.click(await screen.findByRole("button", { name: "New file" }, LONG));
      const dlg = await screen.findByRole("dialog");
      const name = within(dlg).getByLabelText("Name");
      const create = within(dlg).getByRole("button", { name: "Create" }) as HTMLButtonElement;
      await typeIn(name, "../x.sql");
      expect(create.disabled).toBe(true);
      await userEvent.clear(name);
      await typeIn(name, "/etc/x.sql");
      expect(create.disabled).toBe(true);
      await userEvent.clear(name);
      await typeIn(name, "models/staging/x.sql");
      expect(create.disabled).toBe(false);
      await userEvent.click(create);
      await waitFor(() => expect(server.files.has("models/staging/x.sql")).toBe(true), LONG);
    });

    it("hides target/ and logs/ until the toggle shows them, dimmed", async () => {
      renderStudio({ extraFiles: { "target/manifest.json": "{}", "logs/dbt.log": "x" } });
      const tree = await screen.findByRole("tree", { name: "Project files" }, LONG);
      await within(tree).findByText("models", undefined, LONG);
      expect(within(tree).queryByText("target")).toBeNull();
      expect(within(tree).queryByText("logs")).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Show target and logs" }));
      const row = (await within(tree).findByText("target")).closest('[role="treeitem"]')!;
      expect(row.className).toMatch(/opacity-50/);
      expect(within(tree).getByText("logs")).toBeTruthy();
      await userEvent.click(screen.getByRole("button", { name: "Hide target and logs" }));
      expect(within(tree).queryByText("target")).toBeNull();
    });

    it("shows no toggle when the project has no target/ or logs/", async () => {
      renderStudio();
      await screen.findByRole("tree", { name: "Project files" }, LONG);
      expect(screen.queryByRole("button", { name: /target and logs/ })).toBeNull();
    });
  });

  describe("save conflict (409 file_changed)", () => {
    const path = "models/staging/stg_orders.sql";
    const conflict = async () => {
      const box = await editFile(path, "select mine");
      server.editBehind(path, "select theirs");
      runEditorCommand("save");
      await screen.findByText(/changed on the server/, undefined, LONG);
      return box;
    };

    it("Keep mine saves again without a base hash and overwrites theirs", async () => {
      renderStudio();
      await conflict();
      await userEvent.click(screen.getByRole("button", { name: "Keep mine" }));
      await waitFor(() => expect(server.files.get(path)).toBe("select mine"), LONG);
      const puts = server.calls.filter((c) => c.method === "PUT");
      expect(puts).toHaveLength(2);
      expect((puts[0].body as { base_sha256: string | null }).base_sha256).toMatch(/^sha/);
      expect((puts[1].body as { base_sha256: string | null }).base_sha256).toBeNull();
      await waitFor(() => expect(screen.queryByLabelText("Unsaved changes")).toBeNull(), LONG);
    });

    it("Load theirs discards my edits and drops the stored buffer", async () => {
      renderStudio();
      const box = await conflict();
      expect(Object.keys(localStorage).some((k) => k.startsWith("egret:dbt:buffer:"))).toBe(true);
      await userEvent.click(screen.getByRole("button", { name: "Load theirs" }));
      await waitFor(() => expect(box.value).toBe("select theirs"), LONG);
      expect(server.files.get(path)).toBe("select theirs");
      expect(screen.queryByLabelText("Unsaved changes")).toBeNull();
      expect(Object.keys(localStorage).some((k) => k.startsWith("egret:dbt:buffer:"))).toBe(false);
      expect(server.calls.filter((c) => c.method === "PUT")).toHaveLength(1);
    });
  });

  describe("unsaved buffers", () => {
    it("come back when the file is closed and opened again", async () => {
      renderStudio();
      await editFile("README.md", "# draft");
      await userEvent.click(screen.getByRole("button", { name: "Close README.md" }));
      await waitFor(() => expect(screen.queryByRole("textbox", { name: "Editor dbt:///README.md" })).toBeNull(), LONG);
      await openFile("README.md");
      const box = (await editor("README.md")) as HTMLTextAreaElement;
      await waitFor(() => expect(box.value).toBe("# draft"), LONG);
      expect(await screen.findByLabelText("Unsaved changes")).toBeTruthy();
      expect(server.files.get("README.md")).toBe("# Shop\n\nA sample dbt project.\n");
    });

    it("come back after a reload of the page", async () => {
      renderStudio();
      await editFile("README.md", "# draft");
      cleanup();
      renderStudio();
      await openFile("README.md");
      const box = (await editor("README.md")) as HTMLTextAreaElement;
      await waitFor(() => expect(box.value).toBe("# draft"), LONG);
    });

    it("are not shown to the next user of the same browser", async () => {
      renderStudio({ userId: "u1" });
      await editFile("README.md", "# private draft");
      cleanup();
      renderStudio({ userId: "u2" });
      await openFile("README.md");
      const box = (await editor("README.md")) as HTMLTextAreaElement;
      await waitFor(() => expect(box.value).toContain("A sample dbt project"), LONG);
      expect(screen.queryByLabelText("Unsaved changes")).toBeNull();
    });

    it("survive a save that fails with 409 session_not_ready", async () => {
      renderStudio();
      await editFile("README.md", "# draft");
      server.sessionStates = ["provisioning"];
      runEditorCommand("save");
      expect(await screen.findByTestId("dbt-session-wait", undefined, LONG)).toBeTruthy();
      expect(toast.error).not.toHaveBeenCalled();
      const stored = Object.entries(localStorage).filter(([k]) => k.startsWith("egret:dbt:buffer:"));
      expect(stored).toHaveLength(1);
      expect(JSON.parse(stored[0][1]).text).toBe("# draft");
    });
  });

  describe("command log stream", () => {
    const run = async () => {
      const bar = await screen.findByLabelText("dbt command", undefined, LONG);
      await typeIn(bar, "dbt build");
      await userEvent.click(screen.getByRole("button", { name: "Run" }));
      await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/invocations") && c.method === "POST")).toBe(true), LONG);
    };
    const logCalls = () => server.calls.filter((c) => c.path.endsWith("/logs")).length;

    // The 2.5 s window these tests watch is the clock's, not the test's: move it instead of sleeping through it.
    // `shouldAdvanceTime` keeps `waitFor` and user events moving meanwhile.
    const fakeClock = () => vi.useFakeTimers({ shouldAdvanceTime: true });
    afterEach(() => vi.useRealTimers());
    const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

    it("does not retry a 404", async () => {
      renderStudio();
      server.failAlways.set("GET /session/invocations/inv1/logs", { status: 404, body: { error: "gone", code: "not_found" } });
      fakeClock();
      await run();
      await waitFor(() => expect(logCalls()).toBe(1), LONG);
      await later(2500);
      expect(logCalls()).toBe(1);
    });

    it("does not retry a 403", async () => {
      renderStudio();
      server.failAlways.set("GET /session/invocations/inv1/logs", { status: 403, body: { error: "no", code: "forbidden" } });
      fakeClock();
      await run();
      await waitFor(() => expect(logCalls()).toBe(1), LONG);
      await later(2500);
      expect(logCalls()).toBe(1);
    });

    it("backs off between retries of a server error instead of hammering it", async () => {
      renderStudio();
      server.failAlways.set("GET /session/invocations/inv1/logs", { status: 500, body: { error: "boom" } });
      const at: number[] = [];
      const serve = globalThis.fetch;
      vi.stubGlobal("fetch", (input: string, init?: RequestInit) => {
        if (String(input).includes("/logs")) at.push(Date.now());
        return serve(input, init);
      });
      fakeClock();
      await run();
      await waitFor(() => expect(at).toHaveLength(1), LONG);
      // 2 s, then 4 s: each pause is twice the one before.
      await later(6500);
      expect(at).toHaveLength(3);
      const [first, second] = [at[1]! - at[0]!, at[2]! - at[1]!];
      expect(first).toBeGreaterThanOrEqual(2000);
      expect(first).toBeLessThan(3000);
      expect(second).toBeGreaterThanOrEqual(4000);
      expect(second).toBeLessThan(5000);
    });

    it("hands a 409 session_not_ready to the session (wait screen)", async () => {
      renderStudio();
      await run();
      server.failAlways.set("GET /session/invocations/inv1/logs", { status: 409, body: { error: "not ready", code: "session_not_ready" } });
      server.sessionStates = ["provisioning"];
      expect(await screen.findByTestId("dbt-session-wait", undefined, { timeout: 9000 })).toBeTruthy();
    });
  });

  it("starts from a clean slate when the branch changes", async () => {
    renderStudio();
    server.branches.add("feature/x"); // before the branch list is first read
    await openFile("README.md");
    await editor("README.md");
    const git = await screen.findByRole("region", { name: "Git" });
    await userEvent.click(within(git).getByRole("combobox", { name: "Branch" }));
    const option = await screen.findByRole("option", { name: "feature/x" });
    // Radix selects on pointer-up, which jsdom does not synthesise: use the keyboard.
    option.focus();
    await userEvent.keyboard("{Enter}");
    await waitFor(() => expect(server.branch).toBe("feature/x"), LONG);
    await waitFor(() => expect(screen.queryByRole("textbox", { name: "Editor dbt:///README.md" })).toBeNull(), LONG);
    expect(screen.getByText(/Open a file from the explorer/)).toBeTruthy();
  });
});

describe("dbt Studio: go to definition and previews", () => {
  /** Open `path`, replace its text, put the caret just after `marker`'s first character. */
  async function typeAndPlaceCaret(path: string, text: string, marker: string) {
    await openFile(path);
    const box = (await editor(path)) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: text } });
    await waitFor(() => expect(box.value).toBe(text), LONG);
    const at = text.indexOf(marker) + 1;
    box.setSelectionRange(at, at);
  }

  it("F12 on a source opens the file of its node", async () => {
    renderStudio();
    await typeAndPlaceCaret("models/staging/stg_customers.sql", "select * from {{ source('raw', 'orders') }}", "orders");
    // The index arrives with the session: wait for the call.
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 100));
    runEditorCommand("definition");
    expect(await editor("models/schema.yml")).toBeTruthy();
  });

  it("F12 on a ref resolves a package-relative path to the repository file", async () => {
    renderStudio();
    await typeAndPlaceCaret("models/staging/stg_customers.sql", "select * from {{ ref('stg_orders') }}", "stg_orders");
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 100));
    runEditorCommand("definition");
    expect(await editor("models/staging/stg_orders.sql")).toBeTruthy();
  });

  it("Ctrl/Cmd+click does the same, a plain click does not", async () => {
    renderStudio();
    await typeAndPlaceCaret("models/staging/stg_customers.sql", "select * from {{ ref('stg_orders') }}", "stg_orders");
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 100));
    const position = { lineNumber: 1, column: "select * from {{ ref('stg_".length + 1 };
    const preventDefault = vi.fn();
    stub.mouseDown?.({ event: { ctrlKey: false, metaKey: false, preventDefault }, target: { position } });
    expect(screen.queryByRole("textbox", { name: "Editor dbt:///models/staging/stg_orders.sql" })).toBeNull();
    stub.mouseDown?.({ event: { ctrlKey: false, metaKey: true, preventDefault }, target: { position } });
    expect(await editor("models/staging/stg_orders.sql")).toBeTruthy();
    expect(preventDefault).toHaveBeenCalled();
  });

  it("says so, lightly, when the node has no file", async () => {
    renderStudio();
    await typeAndPlaceCaret("models/staging/stg_customers.sql", "select * from {{ source('raw', 'customers') }}", "customers");
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 100));
    runEditorCommand("definition");
    await waitFor(() => expect(toast.info).toHaveBeenCalledWith("source('raw', 'customers') has no file in this repository to open."), LONG);
    expect(toast.error).not.toHaveBeenCalled();
  });

  it("stays quiet about a 409 on the index: no error toast, go-to-definition explains itself", async () => {
    renderStudio();
    server.failAlways.set("GET /session/manifest/index", { status: 409, body: { error: "not ready", code: "session_not_ready" } });
    await typeAndPlaceCaret("models/staging/stg_customers.sql", "select * from {{ ref('stg_orders') }}", "stg_orders");
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/session/manifest/index"))).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 100));
    runEditorCommand("definition");
    await waitFor(() => expect(toast.info).toHaveBeenCalledWith(expect.stringContaining("manifest")), LONG);
    expect(toast.error).not.toHaveBeenCalled();
    expect(screen.getByTestId("dbt-studio")).toBeTruthy();
  });

  it("re-reads the index after a .yml is saved, not after a .sql", async () => {
    renderStudio();
    const reads = () => server.calls.filter((c) => c.method === "GET" && c.path.endsWith("/session/manifest/index")).length;
    await openFile("models/schema.yml");
    const yml = (await editor("models/schema.yml")) as HTMLTextAreaElement;
    await waitFor(() => expect(yml.value).not.toBe(""), LONG);
    await waitFor(() => expect(reads()).toBeGreaterThan(0), LONG);
    const before = reads();
    fireEvent.change(yml, { target: { value: yml.value + "# x\n" } });
    runEditorCommand("save");
    await waitFor(() => expect(reads()).toBeGreaterThan(before), LONG);
  });

  it("shows a seed's CSV as a table, with a Source tab for the text", async () => {
    renderStudio();
    await openFile("seeds/countries.csv");
    const table = await screen.findByRole("table", { name: "CSV preview" }, LONG);
    expect(within(table).getByText("Vietnam")).toBeTruthy();
    expect(within(table).getByRole("columnheader", { name: "code" })).toBeTruthy();
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Source" })); // Radix tabs activate on mousedown
    const box = (await editor("seeds/countries.csv")) as HTMLTextAreaElement;
    expect(box.value).toContain("Singapore");
  });

  it("renders a markdown file in a Preview tab and keeps the Source tab", async () => {
    renderStudio();
    await openFile("README.md");
    await editor("README.md");
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Preview" })); // Radix tabs activate on mousedown
    expect(await screen.findByRole("heading", { name: "Shop" }, LONG)).toBeTruthy();
    expect(screen.queryByRole("textbox", { name: "Editor dbt:///README.md" })).toBeNull();
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Source" })); // Radix tabs activate on mousedown
    expect(await editor("README.md")).toBeTruthy();
  });

  describe("a command that ended in error", () => {
    it("shows the reason in one line, under the status, and keeps the log", async () => {
      renderStudio();
      const bar = await screen.findByLabelText("dbt command", undefined, LONG);
      await typeIn(bar, "dbt build --select fail");
      await userEvent.click(screen.getByRole("button", { name: "Run" }));
      const reason = await screen.findByTestId("dbt-invocation-error", undefined, { timeout: 9000 });
      expect(reason.textContent).toBe("stopped: the engine token expired");
      expect(await screen.findByRole("log", { name: "Command log" })).toBeTruthy();
    }, 15000);

    it("lets the reason in the command list wrap, with the full text as a tooltip", async () => {
      renderStudio();
      const bar = await screen.findByLabelText("dbt command", undefined, LONG);
      await typeIn(bar, "dbt build --select fail");
      await userEvent.click(screen.getByRole("button", { name: "Run" }));
      const row = await screen.findByTestId("dbt-invocation-error-row", undefined, { timeout: 9000 });
      expect(row.className).not.toMatch(/\btruncate\b/);
      expect(row.className).toMatch(/line-clamp-3/);
      expect(row.getAttribute("title")).toBe("stopped: the engine token expired");
    }, 15000);

    it("shows nothing extra for a run that succeeded", async () => {
      renderStudio();
      const bar = await screen.findByLabelText("dbt command", undefined, LONG);
      await typeIn(bar, "dbt build --select orders+");
      await userEvent.click(screen.getByRole("button", { name: "Run" }));
      await screen.findByText(/3 ok/, undefined, { timeout: 9000 });
      expect(screen.queryByTestId("dbt-invocation-error")).toBeNull();
    }, 15000);
  });

  describe("a session that fails once the repository is read", () => {
    it("subdirectory_not_found: says what is wrong and links to the project settings", async () => {
      renderStudio({});
      server.openFailure = { status: 422, code: "subdirectory_not_found", message: "the project subdirectory is not in the repository" };
      expect(await screen.findByTestId("dbt-session-failed", undefined, { timeout: 9000 })).toBeTruthy();
      expect(screen.getByRole("heading", { name: "The project folder is not in the repository" })).toBeTruthy();
      expect(screen.getByText(/Correct the Subdirectory in the project settings/)).toBeTruthy();
      const link = screen.getByRole("link", { name: "Open project settings" });
      expect(link.getAttribute("href")).toBe(`/explore/${WS}/dbt/${PROJECT}/settings`);
    }, 15000);

    it("subdirectory_not_found without dbt:manage: no link, asks for someone who can", async () => {
      renderStudio({ permissions: ["dbt:read", "dbt:develop"] });
      server.openFailure = { status: 422, code: "subdirectory_not_found", message: "the project subdirectory is not in the repository" };
      expect(await screen.findByTestId("dbt-session-failed", undefined, { timeout: 9000 })).toBeTruthy();
      expect(screen.queryByRole("link", { name: "Open project settings" })).toBeNull();
      expect(screen.getByText(/dbt:manage permission/)).toBeTruthy();
    }, 15000);

    it("default_branch_not_found: names the branch setting and links to the project settings", async () => {
      renderStudio({});
      server.openFailure = { status: 422, code: "default_branch_not_found", message: "the default branch is not in the repository" };
      expect(await screen.findByTestId("dbt-session-failed", undefined, { timeout: 9000 })).toBeTruthy();
      expect(screen.getByRole("heading", { name: "The default branch is not in the repository" })).toBeTruthy();
      expect(screen.getByText(/Correct the Default branch in the project settings/)).toBeTruthy();
      expect(screen.getByRole("link", { name: "Open project settings" }).getAttribute("href")).toBe(`/explore/${WS}/dbt/${PROJECT}/settings`);
    }, 15000);

    it("default_branch_not_found without dbt:manage: no link, asks for someone who can", async () => {
      renderStudio({ permissions: ["dbt:read", "dbt:develop"] });
      server.openFailure = { status: 422, code: "default_branch_not_found", message: "the default branch is not in the repository" };
      expect(await screen.findByTestId("dbt-session-failed", undefined, { timeout: 9000 })).toBeTruthy();
      expect(screen.queryByRole("link", { name: "Open project settings" })).toBeNull();
      expect(screen.getByText(/dbt:manage permission to change the Default branch/)).toBeTruthy();
    }, 15000);
  });

  describe("a failed session with another reason", () => {
    it("shows the backend's detailed error in a monospace block, and Try again", async () => {
      const detail = "clone failed:\nfatal: repository 'https://example.com/x.git/' not found";
      renderStudio({ sessionStates: ["failed"], sessionError: detail });
      expect(await screen.findByTestId("dbt-session-failed", undefined, { timeout: 9000 })).toBeTruthy();
      const pre = screen.getByTestId("dbt-session-failed-detail");
      expect(pre.tagName).toBe("PRE");
      expect(pre.textContent).toContain("repository 'https://example.com/x.git/' not found");
      expect(screen.getByRole("button", { name: "Try again" })).toBeTruthy();
    }, 15000);

    it("keeps a short message when the backend gave no detail", async () => {
      renderStudio({ sessionStates: ["failed"], sessionError: "" });
      expect(await screen.findByTestId("dbt-session-failed", undefined, { timeout: 9000 })).toBeTruthy();
      expect(screen.getByTestId("dbt-session-failed-detail").textContent).toBe("No reason was reported.");
    }, 15000);
  });

  describe("the session warning", () => {
    const PENDING = "default_branch_pending: the default branch is now main but the working copy is on feat and a.sql, b.sql would be lost or overwritten (+2 more)";

    it("default_branch_pending: a banner that does not block the Studio, with the detail and a restart", async () => {
      renderStudio({ warning: PENDING });
      const banner = await screen.findByTestId("dbt-session-warning", undefined, { timeout: 9000 });
      expect(banner.textContent).toMatch(/still on the old branch/);
      expect(screen.getByTestId("dbt-session-warning-detail").textContent).toContain("a.sql, b.sql");
      expect(screen.getByTestId("dbt-studio")).toBeTruthy();
      expect(screen.getByRole("button", { name: "Restart session" })).toBeTruthy();
    }, 15000);

    it("an unknown code is shown as the server wrote it", async () => {
      renderStudio({ warning: "something_new: look at this" });
      const detail = await screen.findByTestId("dbt-session-warning-detail", undefined, { timeout: 9000 });
      expect(detail.textContent).toBe("something_new: look at this");
    }, 15000);

    it("no warning: no banner", async () => {
      renderStudio({});
      await screen.findByTestId("dbt-studio", undefined, { timeout: 9000 });
      expect(screen.queryByTestId("dbt-session-warning")).toBeNull();
    }, 15000);
  });
});


describe("dbt Studio: Lint, Format and Fix", () => {
  const PATH = "models/staging/stg_customers.sql";
  const DIRTY = "select id,  \n  name from t\n";

  /** Open the model and replace its text with SQL that has a lint problem or two. */
  async function openDirty() {
    await openFile(PATH);
    const box = (await editor(PATH)) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: DIRTY } });
    await waitFor(() => expect(box.value).toBe(DIRTY), LONG);
    return box;
  }
  const button = (name: string) => screen.findByRole("button", { name: new RegExp(`^${name}`) }, LONG) as Promise<HTMLButtonElement>;
  const calls = (part: string) => server.calls.filter((c) => c.path.includes(part));

  it("Format replaces the text with the formatter's, sends the unsaved text, and does not save", async () => {
    renderStudio();
    const box = await openDirty();
    await userEvent.click(await button("Format"));
    await waitFor(() => expect(box.value).toBe("SELECT id,\n  name FROM t\n"), LONG);
    expect(calls("/session/format")[0]?.body).toMatchObject({ path: PATH, sql: DIRTY });
    expect(calls("/session/file").filter((c) => c.method === "PUT")).toHaveLength(0);
    expect(toast.success).toHaveBeenCalled();
  });

  it("Format says so, quietly, when nothing changes", async () => {
    renderStudio();
    await openFile(PATH);
    const box = (await editor(PATH)) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).not.toBe(""), LONG);
    fireEvent.change(box, { target: { value: "SELECT 1\n" } });
    await userEvent.click(await button("Format"));
    await waitFor(() => expect(toast.info).toHaveBeenCalledWith("Already formatted."), LONG);
    expect(box.value).toBe("SELECT 1\n");
  });

  it("Shift-Alt-F in the editor and anywhere else formats", async () => {
    renderStudio();
    const box = await openDirty();
    runEditorCommand("format");
    await waitFor(() => expect(box.value).toBe("SELECT id,\n  name FROM t\n"), LONG);
    fireEvent.change(box, { target: { value: DIRTY } });
    await waitFor(() => expect(box.value).toBe(DIRTY), LONG);
    fireEvent.keyDown(window, { key: "ƒ", code: "KeyF", shiftKey: true, altKey: true });
    await waitFor(() => expect(calls("/session/format")).toHaveLength(2), LONG);
  });

  it("Lint sets markers at the 1-based positions and lists them under Problems; a row jumps there", async () => {
    renderStudio();
    await openDirty();
    await userEvent.click(await button("Lint"));
    const list = await screen.findByRole("list", { name: "Problems" }, LONG);
    const rows = within(list).getAllByRole("button");
    expect(rows.map((r) => r.textContent)).toEqual([
      "CP01Keywords must be consistently upper case.1:1",
      "LT01Unnecessary trailing whitespace.1:11",
      expect.stringContaining("CP01"),
    ]);
    expect(calls("/session/lint")[0]?.body).toMatchObject({ path: PATH, sql: DIRTY });
    expect(calls("/session/lint")[0]?.body).not.toHaveProperty("fix", true);
    const markers = stub.markers.get(`dbt:///${PATH}`) as { code: string; startLineNumber: number; startColumn: number }[];
    expect(markers.map((m) => [m.code, m.startLineNumber, m.startColumn])).toEqual([
      ["CP01", 1, 1],
      ["LT01", 1, 11],
      ["CP01", 2, 8],
    ]);
    await userEvent.click(rows[1]!);
    expect(stub.position).toEqual({ lineNumber: 1, column: 11 });
  });

  it("flags the list as out of date once the text is edited, and clears the markers", async () => {
    renderStudio();
    const box = await openDirty();
    await userEvent.click(await button("Lint"));
    await screen.findByRole("list", { name: "Problems" }, LONG);
    fireEvent.change(box, { target: { value: DIRTY + "-- more\n" } });
    expect(await screen.findByText(/You edited this file after linting/, undefined, LONG)).toBeTruthy();
    await waitFor(() => expect(stub.markers.get(`dbt:///${PATH}`)).toEqual([]), LONG);
  });

  it("Fix calls with fix: true and applies fixed_sql to the editor", async () => {
    renderStudio();
    const box = await openDirty();
    await userEvent.click(await button("Fix"));
    await waitFor(() => expect(box.value).toBe("SELECT id,\n  name FROM t\n"), LONG);
    expect(calls("/session/lint")[0]?.body).toMatchObject({ path: PATH, sql: DIRTY, fix: true });
    expect(await screen.findByText(/Fixes applied/, undefined, LONG)).toBeTruthy();
  });

  it("does nothing until asked: typing never lints, and Lint on save is off by default", async () => {
    renderStudio();
    const box = await openDirty();
    runEditorCommand("save");
    await waitFor(() => expect(calls("/session/file").some((c) => c.method === "PUT")).toBe(true), LONG);
    await new Promise((r) => setTimeout(r, 200));
    expect(calls("/session/lint")).toHaveLength(0);
    expect((screen.getByRole("checkbox", { name: "Lint on save" }) as HTMLElement).getAttribute("aria-checked")).toBe("false");
    expect(box.value).toBe(DIRTY);
  });

  it("Lint on save lints the saved text once the save succeeded", async () => {
    renderStudio();
    await openDirty();
    await userEvent.click(await screen.findByRole("checkbox", { name: "Lint on save" }, LONG));
    runEditorCommand("save");
    await waitFor(() => expect(calls("/session/lint")).toHaveLength(1), LONG);
    expect(calls("/session/lint")[0]?.body).toMatchObject({ sql: DIRTY });
  });

  it("is disabled for a file that is not .sql", async () => {
    renderStudio();
    await openFile("models/schema.yml");
    await editor("models/schema.yml");
    for (const name of ["Format", "Lint", "Fix"]) expect((await button(name)).disabled).toBe(true);
  });

  it("501 says the server does not support it yet, in the Problems tab (Lint) or a toast (Format)", async () => {
    renderStudio({ lintMode: "501" });
    await openDirty();
    await userEvent.click(await button("Lint"));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toBe("Lint is not supported on this server yet.");
    await userEvent.click(await button("Format"));
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith("Format is not supported on this server yet."), LONG);
  });

  it("409 session_busy says the session is busy; the text is left alone", async () => {
    renderStudio({ lintMode: "409" });
    const box = await openDirty();
    await userEvent.click(await button("Format"));
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith(expect.stringContaining("busy with another command")), LONG);
    expect(box.value).toBe(DIRTY);
  });

  it("400 shows the server's own sentence", async () => {
    renderStudio({ lintMode: "400" });
    await openDirty();
    await userEvent.click(await button("Fix"));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toContain("Line 2: the SQL could not be parsed");
  });

  describe("restart", () => {
    it("shows the new session's branch and files without a reload", async () => {
      renderStudio({}, 30000);
      const branch = await screen.findByTestId("dbt-status-branch", undefined, LONG);
      expect(within(branch).getByText("main")).toBeTruthy();
      await screen.findByRole("tree", { name: "Project files" }, LONG);
      // The session goes stopped -> starting -> ready: the Studio unmounts and mounts again on the cache.
      server.sessionStates = ["stopped", "starting"];
      server.afterRestart = { branch: "cody/sandbox", files: { "restarted_only.sql": "select 1" } };
      await userEvent.click(await screen.findByRole("button", { name: "Session menu" }));
      await userEvent.click(await screen.findByRole("menuitem", { name: "Restart session" }));
      await waitFor(() => expect(within(screen.getByTestId("dbt-status-branch")).getByText("cody/sandbox")).toBeTruthy(), LONG);
      const tree = await screen.findByRole("tree", { name: "Project files" }, LONG);
      expect(await within(tree).findByText("restarted_only.sql", undefined, LONG)).toBeTruthy();
    }, 30000);
  });
});
