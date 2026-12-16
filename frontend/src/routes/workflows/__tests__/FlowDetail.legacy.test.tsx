import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/lib/monacoYaml", () => ({ configureFlowYaml: vi.fn() }));

import FlowDetail from "@/routes/workflows/FlowDetail";
import { FakeWorkflowServer, FLOW_ID, WS } from "./fakeWorkflowServer";
import { resetMonacoStub } from "./monacoStub";
import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { TRIGGERS_SOURCE, webhookEntry } from "@/components/workflows/triggers/__tests__/triggerFixtures";

/** The flow page as it ships (R1.5 PR8): read-only, whatever the server says the caller may do. */
let server: FakeWorkflowServer;

beforeEach(() => {
  resetMonacoStub();
  localStorage.clear();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function renderAt(tab = "edit") {
  server.install();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`${legacyWorkflowsBase(WS)}/flows/${FLOW_ID}/${tab}`]}>
          <Routes>
            <Route path={`${legacyWorkflowsBase(":workspace")}/flows/:id/:tab`} element={<FlowDetail />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("FlowDetail: legacy workflows are read-only", () => {
  it("shows the source read-only with the legacy banner, and no Save, Create version, Run or Delete, even for a manager", async () => {
    server = new FakeWorkflowServer({ can_manage: true });
    renderAt();
    const box = await screen.findByRole("textbox", { name: "Flow source" });
    expect(box).toHaveAttribute("readonly");
    expect(screen.getByRole("note")).toHaveTextContent("build new jobs as pipelines");
    for (const name of ["Save", "Create version", "Publish", "Run", "Delete"]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    expect(screen.getByRole("tab", { name: "Source" })).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: "Edit" })).not.toBeInTheDocument();
  });

  it("never writes: Ctrl+S sends nothing", async () => {
    server = new FakeWorkflowServer({ can_manage: true });
    renderAt();
    await screen.findByRole("textbox", { name: "Flow source" });
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    await new Promise((r) => setTimeout(r, 300));
    expect(server.callsTo("PUT", `/api/ws/${WS}/workflows/flows/${FLOW_ID}`)).toHaveLength(0);
  });

  it("says a flow with no versions stays that way", async () => {
    server = new FakeWorkflowServer({ can_manage: true });
    renderAt("revisions");
    expect(await screen.findByText(/none are created/)).toBeInTheDocument();
  });

  it("keeps the trigger switches for a manager: the one write left", async () => {
    server = new FakeWorkflowServer({ source: TRIGGERS_SOURCE, can_manage: true });
    server.triggers = { ...server.triggers, triggers: [webhookEntry()] };
    renderAt("triggers");
    expect(await screen.findByRole("switch", { name: "Trigger hook enabled" })).toBeEnabled();
  });

  it("leaves the trigger switches off for someone who cannot manage", async () => {
    server = new FakeWorkflowServer({ source: TRIGGERS_SOURCE, can_manage: false });
    server.triggers = { ...server.triggers, triggers: [webhookEntry()] };
    renderAt("triggers");
    expect(await screen.findByRole("switch", { name: "Trigger hook enabled" })).toBeDisabled();
  });

  it("a legacy edit URL shows the read-only source, never an editor", async () => {
    server = new FakeWorkflowServer({ can_manage: true });
    renderAt("edit");
    const box = await screen.findByRole("textbox", { name: "Flow source" });
    expect(box).toHaveAttribute("readonly");
    for (const name of ["Save", "Save all files", "Create version", "Run", "Delete", "New flow"]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
  });
});
