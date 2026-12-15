import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { engineRunDto } from "./fakePipelineRuns";
import { FIXED_NOW } from "./fakeWorkspaceRuns";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const DEV = ["dbt:read", "dbt:develop"];
const MANAGE = ["dbt:read", "dbt:run:read", "pipeline:manage", "dbt:job:run", "pipeline:backfill"];
let server: FakeDbtServer;

beforeEach(() => { localStorage.clear(); vi.useFakeTimers({ toFake: ["Date"] }); vi.setSystemTime(FIXED_NOW); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.useRealTimers(); });

function Where() {
  const l = useLocation();
  return <output data-testid="where">{l.pathname + l.search}</output>;
}

function setup(path: string, permissions: string[], tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.wsRuns.seed();
  server.seedPipelineRuns();
  tweak?.(server);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Where />
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const EDIT = `${PROJECT}/pipelines/daily_sales/edit`;
const validations = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/pipelines/validate"));
const lastSpec = () => (validations().at(-1)!.body as { spec: { steps: { id: string; type: string; params: Record<string, unknown> }[] } }).spec;
const user = () => userEvent.setup({ advanceTimers: () => {} });
async function openPicker() {
  await screen.findByTestId("step-list", undefined, LONG);
  await user().click(screen.getByRole("combobox", { name: "Add step" }));
}

describe("Type picker", () => {
  it("groups the types by kind and lists a switched-off type with its reason, not selectable", async () => {
    setup(EDIT, DEV);
    await openPicker();
    const listbox = await screen.findByRole("listbox");
    for (const g of ["dbt", "SQL", "HTTP", "Wait", "Script", "Notify", "Asset"]) expect(within(listbox).getAllByText(g).length).toBeGreaterThan(0);
    expect([...listbox.querySelectorAll("[data-slot=select-label]")].map((e) => e.textContent)).toEqual(["dbt", "SQL", "HTTP", "Wait", "Script", "Notify", "Asset"]);
    const sql = within(listbox).getByRole("option", { name: /SQL query/ });
    expect(sql.getAttribute("aria-disabled")).toBe("true");
    expect(sql.textContent).toContain("Not available on this server yet");
    expect(within(listbox).getByRole("option", { name: "dbt build" }).getAttribute("aria-disabled")).toBeNull();
    // 8 old types plus the 6 new ones are all there.
    expect(within(listbox).getAllByRole("option")).toHaveLength(14);
  });

  it("adds a SQL step with the time limit already at its default and a form drawn from the schema", async () => {
    setup(EDIT, DEV, (s) => { s.pipelines.engineKinds = true; });
    await openPicker();
    await user().click(await screen.findByRole("option", { name: /SQL query/ }));
    expect((await screen.findByLabelText(/Time limit/) as HTMLInputElement).value).toBe("300");
    expect(screen.getByTestId("timeout_s-hint").textContent).toContain("at most 3600 (1 h)");
    expect(screen.getByLabelText("Connection")).toBeTruthy();
    expect(screen.getByLabelText("SQL").tagName).toBe("TEXTAREA");
    expect(screen.getByLabelText("Catalog")).toBeTruthy();
    await waitFor(() => expect(lastSpec().steps.at(-1)).toMatchObject({ id: "sql_query", type: "sql.query", params: { timeout_s: 300 } }), LONG);
    // The step list names the kind.
    expect(within(screen.getByTestId("step-list")).getByText("sql_query").closest("button")!.querySelector("[data-kind=sql]")).toBeTruthy();
  });

  it("draws the form of a wait.http step: headers, status codes and a JSON path, no box for json_equals", async () => {
    setup(EDIT, DEV, (s) => { s.pipelines.engineKinds = true; });
    await openPicker();
    await user().click(await screen.findByRole("option", { name: /Wait for HTTP/ }));
    expect((await screen.findByLabelText(/Time limit/) as HTMLInputElement).value).toBe("3600");
    expect(screen.getByLabelText(/^Headers/).tagName).toBe("TEXTAREA");
    expect(screen.getByLabelText(/Json path/)).toBeTruthy();
    expect(screen.queryByLabelText(/Json equals/i)).toBeNull();
  });

  it("blocks a time limit above the maximum and keeps the last good value", async () => {
    setup(EDIT, DEV, (s) => { s.pipelines.engineKinds = true; });
    await openPicker();
    await user().click(await screen.findByRole("option", { name: /HTTP request/ }));
    const box = (await screen.findByLabelText(/Time limit/)) as HTMLInputElement;
    expect(box.value).toBe("60");
    fireEvent.change(box, { target: { value: "601" } });
    expect(screen.getByTestId("timeout_s-error").textContent).toBe("At most 600 seconds (10 min).");
    fireEvent.change(box, { target: { value: "120" } });
    await waitFor(() => expect(screen.getByTestId("timeout_s-hint")).toBeTruthy());
    await waitFor(() => expect(lastSpec().steps.at(-1)!.params.timeout_s).toBe(120), LONG);
    fireEvent.change(box, { target: { value: "9999" } });
    expect(screen.getByTestId("timeout_s-error")).toBeTruthy();
    expect(lastSpec().steps.at(-1)!.params.timeout_s).toBe(120);
  });

  it("writes lists, maps and codes into the step as the right shapes", async () => {
    setup(EDIT, DEV, (s) => { s.pipelines.engineKinds = true; });
    await openPicker();
    await user().click(await screen.findByRole("option", { name: /HTTP request/ }));
    fireEvent.change(await screen.findByLabelText("URL"), { target: { value: "https://example.com/hook" } });
    fireEvent.change(screen.getByLabelText(/Headers/), { target: { value: "Accept: application/json\nX-Id: 7" } });
    fireEvent.change(screen.getByLabelText(/Accepted status codes/), { target: { value: "200, 204" } });
    await waitFor(() => expect(lastSpec().steps.at(-1)!.params).toMatchObject({ url: "https://example.com/hook", headers: { Accept: "application/json", "X-Id": "7" }, expect: [200, 204], timeout_s: 60 }), LONG);
    fireEvent.change(screen.getByLabelText(/Accepted status codes/), { target: { value: "20x" } });
    expect(screen.getByText(/whole numbers separated by commas/)).toBeTruthy();
  });
});

describe("Problems of the new kinds", () => {
  const FILE = "name: daily_sales\nsteps:\n  - id: count\n    type: sql.query\n    params:\n      connection: wh\n      sql: select 1\n  - id: ping\n    type: http.request\n    params:\n      method: GET\n      url: https://example.com\n      timeout_s: 9000\n";
  it("names the missing and the too large time limit at the field, and the type that cannot run", async () => {
    setup(EDIT, DEV, (s) => s.pipelines.setYaml(FILE));
    await screen.findByTestId("step-list", undefined, LONG);
    await waitFor(() => expect(screen.getByTestId("problems")).toBeTruthy(), LONG);
    // The first step: no timeout_s, and the type is not supported on this server.
    expect((await screen.findByTestId("timeout_s-error", undefined, LONG)).textContent).toBe("Set a time limit in seconds.");
    expect(screen.getByTestId("type-error").textContent).toContain("cannot run on this server yet");
    // The list in the problems card has no backticks or raw codes.
    const problems = screen.getByTestId("problems").textContent!;
    expect(problems).not.toMatch(/`|timeout_required|kind_not_supported/);
    // The second step: 9000 is above the maximum of an HTTP step.
    await user().click(within(screen.getByTestId("step-list")).getByText("ping"));
    expect((await screen.findByTestId("timeout_s-error")).textContent).toContain("outside what this kind of step allows");
  });

  it("shows a template that does not render at its own field", async () => {
    const BAD = "name: daily_sales\nsteps:\n  - id: ping\n    type: http.request\n    params:\n      method: GET\n      url: https://example.com/{{ ds\n      timeout_s: 30\n";
    setup(EDIT, DEV, (s) => { s.pipelines.engineKinds = true; s.pipelines.setYaml(BAD); });
    await screen.findByTestId("step-list", undefined, LONG);
    const msg = (await screen.findByTestId("url-error", undefined, LONG)).textContent!;
    expect(msg).toContain("template that is not closed");
    expect(msg).not.toContain("`");
  });

  it("lists the variables a step's text params can use, and the partition variable", async () => {
    const OK = "name: daily_sales\npartition:\n  kind: daily\n  timezone: UTC\n  start: 2025-01-01\nsteps:\n  - id: ping\n    type: http.request\n    params:\n      method: GET\n      url: https://example.com\n      timeout_s: 30\n";
    setup(EDIT, DEV, (s) => { s.pipelines.engineKinds = true; s.pipelines.setYaml(OK); });
    await screen.findByTestId("step-list", undefined, LONG);
    const help = await screen.findByTestId("template-help");
    for (const v of ["{{ ds }}", "{{ partition }}", "{{ logical_date }}", "{{ data_interval_start }}", "{{ data_interval_end }}", "{{ params.<name> }}", "{{ outputs.<step>.<key> }}"]) expect(help.textContent).toContain(v);
    expect(screen.getByLabelText("Triggers and partition").textContent).toContain("var('egret_partition')");
    // On an http.request step the help says a variable in the url is for the path and the query only.
    const http = (await screen.findByTestId("template-help-http")).textContent;
    expect(http).toContain("path and the query only");
    expect(http).toContain("only a secret is allowed");
  });

  it("lists an old type as before when the server has no step-types route data", async () => {
    setup(EDIT, DEV, (s) => s.failAlways.set("GET /pipelines/step-types", { status: 501, body: { error: "not implemented", code: "not_implemented" } }));
    await openPicker();
    expect(within(await screen.findByRole("listbox")).getAllByRole("option")).toHaveLength(8);
  });
});

describe("Run detail", () => {
  it("shows the kind of each step and the attempts of a step that was tried again", async () => {
    setup(`${PROJECT}/runs/r-engine`, ["dbt:read", "dbt:run:read"], (s) => s.runs.unshift(engineRunDto() as never));
    const list = await screen.findByRole("region", { name: "Steps" }, LONG);
    await waitFor(() => expect(within(list).getAllByTestId("step-kind").map((e) => e.getAttribute("data-kind"))).toEqual(["sql", "http", "wait"]));
    const attempts = within(list).getAllByTestId("step-attempts");
    expect(attempts).toHaveLength(1);
    expect(attempts[0].textContent).toBe("Attempt 3");
  });
});

describe("engine_runtime_required (409)", () => {
  it("says so in words on Run now, not the raw code", async () => {
    setup(`${PROJECT}/pipelines/daily_sales`, MANAGE, (s) => { s.backfills.engineRuntimeOff = true; });
    await user().click(await screen.findByTestId("run-now", undefined, LONG));
    const day = (await screen.findByLabelText("Day to run")) as HTMLInputElement;
    await waitFor(() => expect(day.value).not.toBe(""), LONG);
    await user().click(screen.getByTestId("run-now-start"));
    const msg = (await screen.findByTestId("run-now-error", undefined, LONG)).textContent!;
    expect(msg).toContain("Workflows engine");
    expect(msg).not.toContain("engine_runtime_required");
  });

  it("says so in words on a rerun", async () => {
    setup(`${PROJECT}/runs/r-failed`, MANAGE, (s) => { s.engineRuntimeOff = true; });
    await user().click(await screen.findByRole("button", { name: "Rerun from start" }, LONG));
    await waitFor(() => expect(screen.getByTestId("run-failed").textContent).toContain("Workflows engine"), LONG);
  });
});
