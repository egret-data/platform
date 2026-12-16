import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/lib/monacoYaml", () => ({ configureFlowYaml: vi.fn() }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock("sonner", () => ({ toast }));
// These tests cover the editing code, which is switched off for legacy workflows (R1.5 PR8): turn it on.

import FlowDetail from "@/routes/workflows/FlowDetail";
import { VERSION_HELP } from "@/components/workflows/draftState";
import { FakeWorkflowServer, FLOW_ID, flowSource, WS } from "./fakeWorkflowServer";
import { resetMonacoStub } from "./monacoStub";
import { TRIGGERS_SOURCE, webhookEntry } from "@/components/workflows/triggers/__tests__/triggerFixtures";


const FLOW_PATH = `/api/ws/${WS}/workflows/flows/${FLOW_ID}`;

let server: FakeWorkflowServer;

beforeEach(() => {
  resetMonacoStub();
  toast.success.mockReset();
  toast.error.mockReset();
  toast.warning.mockReset();
  localStorage.clear();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

function Where() {
  return <output data-testid="path">{useLocation().pathname}</output>;
}

function renderAt(tab = "edit", id = FLOW_ID) {
  server.install();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      {/* The app's shell provides it (`AppShell.tsx`); the Executions tab's Refresh is a tooltip button. */}
      <TooltipProvider>
      <MemoryRouter initialEntries={[`${legacyWorkflowsBase(WS)}/flows/${id}/${tab}`]}>
        <Routes>
          <Route path={`${legacyWorkflowsBase(":workspace")}/flows/:id/:tab`} element={<FlowDetail />} />
          <Route path={`${legacyWorkflowsBase(":workspace")}/flows`} element={<h1>The flow list</h1>} />
        </Routes>
        <Where />
      </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const editorBox = () => screen.findByRole("textbox", { name: "Flow source" });
const puts = () => server.callsTo("PUT", FLOW_PATH);

/** A flow whose only version, v1, is `live`, and whose saved draft is `draft`. */
function liveFlow(live: string, draft = live) {
  server = new FakeWorkflowServer({ source: live });
  server.publishNow();
  server.flow = { ...server.flow!, source: draft };
}

describe("FlowDetail: the Executions tab", () => {
  it("lists this flow's executions, pinned to the flow, with the tab in the URL", async () => {
    server = new FakeWorkflowServer();
    server.executions = [
      {
        id: "aaaaaaaa-0000-4000-8000-000000000001",
        flow_id: FLOW_ID,
        namespace: "company.team",
        flow_key: "hello",
        state: "SUCCESS",
        history: ["CREATED", "RUNNING", "SUCCESS"],
        inputs: {},
        seq: 1,
        execution_trigger: null,
        attempt_number: 1,
        origin_offset_ms: 0,
        started_at: "2026-10-11T10:00:05.000001Z",
        ended_at: "2026-10-11T10:01:10.000001Z",
        created_at: "2026-10-11T10:00:00.000001Z",
        updated_at: "2026-10-11T10:01:10.000001Z",
      },
    ];
    renderAt();
    await editorBox();
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Executions" }), { button: 0 });
    expect(screen.getByTestId("path")).toHaveTextContent(`/flows/${FLOW_ID}/executions`);
    expect(await screen.findByRole("link", { name: "aaaaaaaa" })).toBeInTheDocument();
    const lists = server.callsTo("GET", `/api/ws/${WS}/workflows/executions`);
    expect(lists.at(-1)!.query!.get("flow_id")).toBe(FLOW_ID);
    expect(lists.at(-1)!.query!.get("root_only")).toBe("true");
    // The flow's own heading is the page's only h1.
    expect(screen.getAllByRole("heading", { level: 1 }).map((h) => h.textContent)).toEqual(["hello"]);
  });
});

describe("FlowDetail: the Triggers tab", () => {
  it("renders at flows/:id/triggers, and is reached from the tab list", async () => {
    server = new FakeWorkflowServer({ source: TRIGGERS_SOURCE });
    server.triggers = { ...server.triggers, triggers: [webhookEntry()] };
    renderAt("triggers");
    expect(await screen.findByRole("switch", { name: "Trigger hook enabled" })).toBeChecked();
    expect(screen.getByRole("tab", { name: "Triggers" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByTestId("path")).toHaveTextContent(`/flows/${FLOW_ID}/triggers`);
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Source" }), { button: 0 });
    await editorBox();
    fireEvent.mouseDown(screen.getByRole("tab", { name: "Triggers" }), { button: 0 });
    expect(screen.getByTestId("path")).toHaveTextContent(`/flows/${FLOW_ID}/triggers`);
    expect(await screen.findByRole("switch", { name: "Trigger hook enabled" })).toBeInTheDocument();
  });

});

describe("FlowDetail: the changes indicator", () => {

  it("is lit on load when the saved draft already differs, and names the version", async () => {
    liveFlow(flowSource("live"), flowSource("draft"));
    renderAt();
    expect(await screen.findByText("Changes since v1")).toBeInTheDocument();
    expect(screen.queryByText("Unsaved changes")).not.toBeInTheDocument();
  });
});

describe("FlowDetail: the header's state and version", () => {
  it("says a flow with no version is a draft only, and what a version is (KI-014, KI-123)", async () => {
    server = new FakeWorkflowServer();
    renderAt();
    await editorBox();
    expect(screen.getByTestId("flow-latest-version")).toHaveTextContent(/^Draft, no version yet$/);
    // Active stays: it says whether the flow runs, and a draft runs (the user's ruling, 2026-10-10).
    expect(screen.getByText("Active")).toBeInTheDocument();
    const help = screen.getByRole("button", { name: "What is a version?" });
    await userEvent.hover(help);
    expect((await screen.findAllByText(VERSION_HELP)).length).toBeGreaterThan(0);
  });

  it("shows the concurrency limit and behavior when the flow has one, and nothing when it has none (package 8b)", async () => {
    server = new FakeWorkflowServer({ concurrency: { limit: 3, behavior: "QUEUE" } });
    renderAt();
    await editorBox();
    expect(screen.getByTestId("flow-concurrency")).toHaveTextContent("Concurrency: limit 3 (QUEUE)");
    cleanup();
    server = new FakeWorkflowServer({ concurrency: null });
    renderAt();
    await editorBox();
    expect(screen.queryByTestId("flow-concurrency")).not.toBeInTheDocument();
  });

  it("shows the latest version number, and Disabled for a disabled flow", async () => {
    server = new FakeWorkflowServer({ state: "disabled", latest_version: 7 });
    renderAt();
    await editorBox();
    expect(screen.getByTestId("flow-latest-version")).toHaveTextContent(/^Version v7$/);
    expect(screen.getByText("Disabled")).toBeInTheDocument();
    expect(screen.queryByText(/^(Live|Draft)$/)).not.toBeInTheDocument();
  });
});

describe("FlowDetail: the changes indicator, without a version", () => {
  it("shows no pill for a flow that has no version", async () => {
    server = new FakeWorkflowServer();
    renderAt();
    await editorBox();
    await waitFor(() => expect(server.callsTo("GET", `${FLOW_PATH}/versions`).length).toBeGreaterThan(0));
    expect(screen.queryByText(/Changes since|Versions unknown/)).not.toBeInTheDocument();
  });

  it("compares with the LATEST version, not the first", async () => {
    server = new FakeWorkflowServer({ source: flowSource("one") });
    server.publishNow();
    server.flow = { ...server.flow!, source: flowSource("two") };
    server.publishNow();
    // The saved draft goes back to v1's text: it equals v1 and differs from v2, the latest.
    server.flow = { ...server.flow!, source: flowSource("one") };
    renderAt();
    expect(await screen.findByText("Changes since v2")).toBeInTheDocument();
    expect(screen.queryByText("Changes since v1")).not.toBeInTheDocument();
  });
});

describe("FlowDetail: a read-only viewer", () => {
  it("sees no Save, Create version, Run or Delete, and the banner saying why", async () => {
    server = new FakeWorkflowServer({ can_manage: false });
    renderAt();
    const box = await editorBox();
    expect(box).toHaveAttribute("readonly");
    expect(screen.getByRole("note")).toHaveTextContent("Read only. Legacy workflows are no longer edited here; build new jobs as pipelines.");
    for (const name of ["Save", "Create version", "Publish", "Run", "Delete"]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    // Ctrl+S does nothing, and the server is never asked to validate.
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    await new Promise((r) => setTimeout(r, 700));
    expect(puts()).toHaveLength(0);
    expect(server.callsTo("POST", `${FLOW_PATH}/validate`)).toHaveLength(0);
  });
});

describe("FlowDetail: routing and states", () => {
  it("says the flow was not found, with a link back to the list", async () => {
    server = new FakeWorkflowServer(null);
    renderAt();
    expect(await screen.findByRole("heading", { level: 1, name: "Flow not found" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Back to flows" })).toHaveAttribute("href", `${legacyWorkflowsBase(WS)}/flows`);
    expect(screen.queryByRole("textbox", { name: "Flow source" })).not.toBeInTheDocument();
  });

  it("shows the forbidden page on a 403, with no retry", async () => {
    server = new FakeWorkflowServer();
    server.getFlowReply = { status: 403, body: { error: "forbidden" } };
    renderAt();
    // The 403 card's heading is the sentence now; the status code stays as its eyebrow.
    expect(await screen.findByRole("heading", { level: 1, name: "You don't have access to this page." })).toBeInTheDocument();
    expect(screen.getByText("403 — Forbidden")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).not.toBeInTheDocument();
    expect(screen.queryByText("Flow not found")).not.toBeInTheDocument();
  });

  it("shows a failed load with its message and a retry, never as not found", async () => {
    server = new FakeWorkflowServer();
    server.getFlowReply = { status: 503, body: { error: "the database is unavailable" } };
    renderAt();
    expect(await screen.findByText(/the database is unavailable/)).toBeInTheDocument();
    expect(screen.queryByText("Flow not found")).not.toBeInTheDocument();
    server.getFlowReply = null;
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await editorBox()).toHaveValue(flowSource("one"));
  });

  it("sends an unknown tab to edit", async () => {
    server = new FakeWorkflowServer();
    renderAt("nonsense");
    await waitFor(() => expect(screen.getByTestId("path")).toHaveTextContent(`/flows/${FLOW_ID}/edit`));
    expect(await editorBox()).toBeInTheDocument();
  });

});
