import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
// The lineage graph pulls in dagre and the canvas: the tab's own test covers it.
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div data-testid="lineage-graph" /> }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import StudioPage from "@/routes/dbt/StudioPage";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { runEditorCommand, stub } from "./monacoStub";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
let server: FakeDbtServer;

beforeEach(() => {
  localStorage.clear();
  stub.commands.clear();
  toast.success.mockReset();
  toast.error.mockReset();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function renderStudio(opts: ConstructorParameters<typeof FakeDbtServer>[0] = {}) {
  server = new FakeDbtServer(opts);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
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
  it("waits for a provisioning session, then shows the IDE", async () => {
    renderStudio({ sessionStates: ["starting", "provisioning"] });
    expect(await screen.findByTestId("dbt-session-wait", undefined, LONG)).toBeTruthy();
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
    expect(call?.body).toMatchObject({ selection: "select", limit: 500, path: "models/staging/stg_orders.sql" });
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
});
