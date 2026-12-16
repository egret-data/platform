import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/lib/monacoYaml", () => ({ configureFlowYaml: vi.fn() }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() }));
vi.mock("sonner", () => ({ toast }));
// These tests cover the editing code, which is switched off for legacy workflows (R1.5 PR8): turn it on.

import FlowDetail from "@/routes/workflows/FlowDetail";
import { LAYOUT_KEY_PREFIX } from "@/components/workflows/panels/usePersistedLayout";
import type { Layout } from "@/components/workflows/panels/layout";
import { serveFiles, type FilesRequest, type FilesWorld } from "@/components/workflows/namespaces/files/__tests__/fakeFilesServer";
import { FakeWorkflowServer, FLOW_ID, WS } from "./fakeWorkflowServer";
import { resetMonacoStub } from "./monacoStub";


/**
 * THE FLOW EDITOR'S FILES (W7d spec §4.3, "In the flow editor"): the Files
 * tab, and one `file:<path>` tab per open namespace file, through the real
 * flow page, its real frame and Task 6's real explorer. The flow routes and
 * the namespace file routes are both served from memory.
 */
const NS = "company.team";
const LAYOUT_KEY = `${LAYOUT_KEY_PREFIX}${FLOW_ID}`;
const LONG = { timeout: 3000 };

const FILES: FilesWorld["files"] = {
  "/scripts/b.py": "b = 2\n",
  "/a.py": "a = 1\n",
  "/README.md": "# Team\n",
};

let server: FakeWorkflowServer;
let requests: FilesRequest[] = [];
/** Every request, `METHOD url`, flow and file routes alike, in the order sent. */
let fetched: string[] = [];
/** While set, every file upload waits for it. */
let uploadGate: Promise<void> | null = null;

beforeEach(() => {
  resetMonacoStub();
  for (const f of Object.values(toast)) f.mockReset();
  localStorage.clear();
});
afterEach(() => vi.unstubAllGlobals());

function storeLayout(layout: Layout) {
  localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout));
}

/** Code on the left; Files and the given file tabs on the right, the last one selected. */
function layoutWith(...fileTabs: string[]): Layout {
  return {
    panels: [
      { id: "p1", size: 60, tabs: ["code"], active: "code" },
      { id: "p2", size: 40, tabs: ["files", ...fileTabs], active: fileTabs.at(-1) ?? "files" },
    ],
  };
}

function renderFlow({ canManage = true, world = {} }: { canManage?: boolean; world?: Partial<FilesWorld> } = {}) {
  server = new FakeWorkflowServer({ can_manage: canManage });
  ({ requests } = serveFiles({ namespace: NS, files: FILES, ...world }));
  const filesFetch = globalThis.fetch;
  server.install();
  const flowFetch = globalThis.fetch;
  fetched = [];
  uploadGate = null;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const method = (init?.method ?? "GET").toUpperCase();
    fetched.push(`${method} ${String(input)}`);
    if (!String(input).includes("/workflows/namespaces/")) return flowFetch(input, init);
    if (method === "POST" && uploadGate) await uploadGate;
    return filesFetch(input, init);
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`${legacyWorkflowsBase(WS)}/flows/${FLOW_ID}/edit`]}>
          <Routes>
            <Route path={`${legacyWorkflowsBase(":workspace")}/flows/:id/:tab`} element={<FlowDetail />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const strip = (n: number) => screen.getByRole("tablist", { name: `Panel ${n}` });
const tabNames = (n: number) => within(strip(n)).getAllByRole("tab").map((t) => t.getAttribute("aria-label") ?? t.textContent);
const tree = () => screen.findByRole("tree", { name: `Files of ${NS}` });
const row = async (name: string) => within(await tree()).findByRole("treeitem", { name });
const fileBox = (name: string) => screen.findByRole("textbox", { name: `Contents of ${name}` }, LONG);
const flowBox = () => screen.findByRole("textbox", { name: "Flow source" });
const type = (box: HTMLElement, text: string) => fireEvent.change(box, { target: { value: text } });
const panelOf = (tabName: string | RegExp) => screen.getByRole("tabpanel", { name: tabName });


async function openFromPlus(user: ReturnType<typeof userEvent.setup>, panel: number, item: string) {
  screen.getByRole("button", { name: `Reopen a tab in panel ${panel}` }).focus();
  await user.keyboard("{Enter}");
  await user.click(await screen.findByRole("menuitem", { name: item }));
}

describe("the Files tab", () => {
  it("is a tab of the editor that shows the flow's namespace tree", async () => {
    const user = userEvent.setup();
    renderFlow();
    await flowBox();
    await openFromPlus(user, 2, "Files");
    expect(await row("a.py")).toBeInTheDocument();
    expect(await row("scripts")).toBeInTheDocument();
    expect(tabNames(2)).toContain("Files");
  });

  it("opens a file as a tab in the panel holding Code, and focuses that tab when opened again", async () => {
    const user = userEvent.setup();
    renderFlow();
    await flowBox();
    await openFromPlus(user, 2, "Files");
    await user.click(await row("a.py"));
    await waitFor(() => expect(tabNames(1)).toEqual(["Code", "a.py (/a.py)"]));
    expect(within(strip(1)).getByRole("tab", { name: "a.py (/a.py)" })).toHaveAttribute("aria-selected", "true");
    expect(await fileBox("a.py")).toHaveValue("a = 1\n");

    await user.click(within(strip(1)).getByRole("tab", { name: "Code" }));
    await user.click(await row("a.py"));
    expect(tabNames(1)).toEqual(["Code", "a.py (/a.py)"]);
    expect(within(strip(1)).getByRole("tab", { name: "a.py (/a.py)" })).toHaveAttribute("aria-selected", "true");
  });

  it("titles a file tab with the file's name and names it with its path", async () => {
    storeLayout(layoutWith("file:scripts/b.py"));
    renderFlow();
    const tab = await within(await screen.findByRole("tablist", { name: "Panel 2" })).findByRole("tab", { name: "b.py (/scripts/b.py)" });
    expect(tab).toHaveTextContent(/^b\.py$/);
  });

  it("keeps the file's text when another tab is shown and it comes back", async () => {
    const user = userEvent.setup();
    storeLayout(layoutWith("file:a.py", "file:scripts/b.py"));
    renderFlow();
    await fileBox("b.py");
    await user.click(within(strip(2)).getByRole("tab", { name: "a.py (/a.py)" }));
    type(await fileBox("a.py"), "a = 42\n");
    await user.click(within(strip(2)).getByRole("tab", { name: "b.py (/scripts/b.py)" }));
    await fileBox("b.py");
    await user.click(within(strip(2)).getByRole("tab", { name: "a.py (/a.py), unsaved" }));
    expect(await fileBox("a.py")).toHaveValue("a = 42\n");
  });
});

describe("file tabs in the stored layout", () => {
  it("restores a file tab and reads its content again", async () => {
    storeLayout(layoutWith("file:scripts/b.py"));
    renderFlow();
    expect(await fileBox("b.py")).toHaveValue("b = 2\n");
    const stats = requests.filter((r) => r.route === "/stats");
    expect(stats.map((r) => r.query.get("path"))).toContain("/scripts/b.py");
  });

  it("shows a clear state for a file deleted meanwhile, and closes its tab from there", async () => {
    const user = userEvent.setup();
    storeLayout(layoutWith("file:gone.py"));
    renderFlow();
    const panel = await waitFor(() => panelOf("gone.py (/gone.py)"));
    expect(await within(panel).findByText("/gone.py is not in company.team any more", {}, LONG)).toBeInTheDocument();
    await user.click(within(panel).getByRole("button", { name: "Close this tab" }));
    await waitFor(() => expect(within(strip(2)).queryByRole("tab", { name: /gone\.py/ })).toBeNull());
  });

});

describe("a read-only viewer", () => {

  it("sees the Files tree with its writes disabled", async () => {
    const user = userEvent.setup();
    renderFlow({ canManage: false });
    await flowBox();
    await openFromPlus(user, 2, "Files");
    await row("a.py");
    expect(screen.getByRole("button", { name: "New file" })).toBeDisabled();
  });
});
