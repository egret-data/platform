import { legacyWorkflowsBase } from "@/lib/legacyWorkflowsRoutes";
import { afterEach, describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ExecutionListItemDto } from "@/api/generated/model";
import { TooltipProvider } from "@/components/ui/tooltip";
import ExecutionsList from "@/routes/workflows/ExecutionsList";


const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

const WS = "eng";
const LIST = `/api/ws/${WS}/workflows/executions`;

function exec(id: string, over: Partial<ExecutionListItemDto> = {}): ExecutionListItemDto {
  return {
    id,
    flow_id: "0a7c1d2e-0000-4000-8000-000000000001",
    namespace: "company",
    flow_key: "hello",
    state: "SUCCESS",
    history: [],
    inputs: {},
    seq: 1,
    execution_trigger: null,
    attempt_number: 1,
    origin_offset_ms: 0,
    started_at: "2026-10-11T10:00:05.000001Z",
    ended_at: "2026-10-11T10:01:10.000001Z",
    created_at: "2026-10-11T10:00:00.000001Z",
    updated_at: "2026-10-11T10:01:10.000001Z",
    ...over,
  };
}

const OK = "aaaaaaaa-0000-4000-8000-000000000001";
const BAD = "bbbbbbbb-0000-4000-8000-000000000002";
const RUN = "cccccccc-0000-4000-8000-000000000003";
const ROWS = [
  exec(OK),
  exec(BAD, { state: "FAILED" }),
  exec(RUN, { state: "RUNNING", started_at: "2026-10-11T10:00:05.000001Z", ended_at: null }),
];

interface Call {
  method: string;
  path: string;
  search: URLSearchParams;
  body: unknown;
}
type Reply = { status: number; body: unknown };

function serve(total = ROWS.length, bulk: (c: Call) => Reply = () => ({ status: 200, body: { count: 1 } }), rows = ROWS) {
  const calls: Call[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: string, init?: RequestInit) => {
      const url = new URL(String(input), "http://x");
      let reply: Reply;
      if (url.pathname === LIST) {
        reply = { status: 200, body: { rows, total, limit: 50, offset: 0, worker_enabled: true } };
      } else if (url.pathname.startsWith(`${LIST}/namespaces`)) {
        reply = { status: 200, body: [] };
      } else if (url.pathname.includes("/by-ids") || url.pathname.includes("/by-query")) {
        const call: Call = {
          method: init?.method ?? "GET",
          path: url.pathname.slice(LIST.length),
          search: url.searchParams,
          body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined,
        };
        calls.push(call);
        reply = bulk(call);
      } else {
        reply = { status: 404, body: { error: `unexpected ${url.pathname}` } };
      }
      return new Response(JSON.stringify(reply.body), { status: reply.status, headers: { "content-type": "application/json" } });
    }),
  );
  return calls;
}

function renderList(at = `${legacyWorkflowsBase(WS)}/executions`) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[at]}>
          <Routes>
            <Route path={`${legacyWorkflowsBase(":workspace")}/executions`} element={<ExecutionsList />} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

const rowBox = (id: string) => screen.getByRole("checkbox", { name: `Select execution ${id.slice(0, 8)}` });
const toolbar = () => screen.getByRole("toolbar", { name: "Bulk actions" });
const action = (name: string) => within(toolbar()).getByRole("button", { name });

afterEach(() => {
  vi.unstubAllGlobals();
  toast.success.mockClear();
  toast.error.mockClear();
});

describe("row selection", () => {
  it("has a checkbox per row and a header checkbox that selects the page, and no toolbar until a row is chosen", async () => {
    serve();
    renderList();
    await screen.findByTestId("executions-table");
    expect(screen.queryByRole("toolbar", { name: "Bulk actions" })).toBeNull();
    const user = userEvent.setup();
    await user.click(rowBox(OK));
    expect(within(toolbar()).getByText("1 selected")).toBeInTheDocument();
    await user.click(screen.getByRole("checkbox", { name: "Select all executions on this page" }));
    expect(within(toolbar()).getByText("3 selected")).toBeInTheDocument();
    await user.click(screen.getByRole("checkbox", { name: "Select all executions on this page" }));
    expect(screen.queryByRole("toolbar", { name: "Bulk actions" })).toBeNull();
  });
});

describe("destructive confirmation and errors", () => {

  it("asks first for Kill", async () => {
    const calls = serve();
    renderList();
    await screen.findByTestId("executions-table");
    const user = userEvent.setup();
    await user.click(rowBox(RUN));
    await user.click(action("Kill"));
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByText(/Kill 1 execution\?/)).toBeInTheDocument();
    expect(calls).toHaveLength(0);
  });

});


describe("refusal overflow and the select-all offer", () => {

  it("offers select-all only while every row of the current page is chosen", async () => {
    serve(120);
    renderList();
    await screen.findByTestId("executions-table");
    const user = userEvent.setup();
    await user.click(rowBox(OK));
    expect(screen.queryByRole("button", { name: /Select all 120 matching/ })).toBeNull();
    await user.click(screen.getByRole("checkbox", { name: "Select all executions on this page" }));
    expect(screen.getByRole("button", { name: "Select all 120 matching this filter" })).toBeInTheDocument();
  });
});
