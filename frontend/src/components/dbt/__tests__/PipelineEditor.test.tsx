import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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
import { stepRows, removeStep, uniqueStepId, setStep } from "@/routes/dbt/pipelines/editorModel";
import { DAILY_SALES } from "./fakePipelines";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read"];
const DEV = ["dbt:read", "dbt:develop"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function setup(permissions: string[] = DEV, tweak?: (s: FakeDbtServer) => void, name = "daily_sales") {
  server = new FakeDbtServer({ permissions });
  tweak?.(server);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/pipelines/${name}/edit`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const validations = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/pipelines/validate"));

describe("Pipeline editor", () => {
  it("opens the steps and the one you pick, and says Valid", async () => {
    setup();
    expect(await screen.findByText("daily_sales", { selector: "h1" }, LONG)).toBeTruthy();
    const list = screen.getByTestId("step-list");
    expect(within(list).getAllByRole("button")).toHaveLength(5);
    await userEvent.click(within(list).getByText("build_marts"));
    expect((screen.getByLabelText("Select") as HTMLInputElement).value).toBe("tag:marts+");
    await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("Matches 4 models"), LONG);
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("Valid"), LONG);
  });

  it("names a problem under the step and in the list, and clicking it opens the step", async () => {
    setup();
    await screen.findByTestId("step-list", undefined, LONG);
    const list = screen.getByTestId("step-list");
    await userEvent.click(within(list).getByText("wait_raw_orders"));
    fireEvent.change(screen.getByLabelText("Asset"), { target: { value: "" } });
    const problems = await screen.findByTestId("problems", undefined, LONG);
    expect(problems.textContent).toContain("Choose the asset to wait for.");
    expect(screen.getByTestId("validation").textContent).toBe("1 problem");
    await userEvent.click(within(list).getByText("build_staging"));
    await userEvent.click(within(problems).getByText("Choose the asset to wait for."));
    expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe("wait_raw_orders");
  });

  it("adds a step with a free name and removes one without leaving a ghost in 'after'", async () => {
    setup();
    await screen.findByTestId("step-list", undefined, LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "Add step" }));
    await userEvent.click(await screen.findByRole("option", { name: "dbt build" }));
    const list = screen.getByTestId("step-list");
    expect(within(list).getAllByRole("button")).toHaveLength(6);
    expect(within(list).getByText("build", { selector: "span" })).toBeTruthy();
    await userEvent.click(within(list).getByText("build_staging"));
    await userEvent.click(screen.getByRole("button", { name: "Remove step" }));
    expect(within(list).queryByText("build_staging")).toBeNull();
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("Valid"), LONG);
  });

  it("Code: shows the YAML, a syntax error keeps you there, a fixed one goes back to Design", async () => {
    setup();
    await screen.findByTestId("step-list", undefined, LONG);
    await userEvent.click(screen.getByRole("tab", { name: "Code" }));
    const box = (await screen.findByLabelText("Pipeline YAML")) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toContain("name: daily_sales"), LONG);
    fireEvent.change(box, { target: { value: "name: [oops" } });
    await waitFor(() => expect(screen.getByTestId("problems").textContent).toContain("Line"), LONG);
    await userEvent.click(screen.getByRole("tab", { name: "Design" }));
    expect((await screen.findByRole("alert", undefined, LONG)).textContent).toContain("syntax error");
    fireEvent.change(box, { target: { value: "name: daily_sales\nsteps:\n  - id: only\n    type: dbt.build\n" } });
    await userEvent.click(screen.getByRole("tab", { name: "Design" }));
    await waitFor(() => expect(within(screen.getByTestId("step-list")).getAllByRole("button")).toHaveLength(1), LONG);
  });

  it("a file with comments locks the form and points to Code", async () => {
    setup(DEV, (s) => s.pipelines.setYaml("# keep me\nname: daily_sales\nsteps:\n  - id: a\n    type: dbt.build\n"));
    expect((await screen.findByTestId("pipeline-comments", undefined, LONG)).textContent).toContain("Change it in Code");
    expect(screen.queryByRole("button", { name: "Remove step" })).toBeNull();
    expect((screen.getByLabelText("Select") as HTMLInputElement).disabled).toBe(true);
  });

  it("without dbt:develop it is read-only and never calls validate", async () => {
    setup(READ);
    expect((await screen.findByTestId("pipeline-readonly", undefined, LONG)).textContent).toContain("dbt:develop");
    expect(screen.queryByTestId("validation")).toBeNull();
    expect(screen.queryByRole("combobox", { name: "Add step" })).toBeNull();
    expect(validations()).toHaveLength(0);
  });

  it("says so when the server does not have pipelines yet (501)", async () => {
    setup(DEV, (s) => s.failAlways.set("GET /pipelines/daily_sales", { status: 501, body: { error: "not implemented", code: "not_implemented" } }));
    expect((await screen.findByTestId("pipeline-error", undefined, LONG)).textContent).toContain("not available on this server yet");
  });

  it("a pipeline that does not exist says so", async () => {
    setup(DEV, undefined, "nope");
    expect((await screen.findByTestId("pipeline-error", undefined, LONG)).textContent).toContain("does not exist");
  });
});

describe("editorModel", () => {
  it("groups steps that wait for the same steps into one row", () => {
    const s = [
      { id: "a", type: "dbt.build" }, { id: "b", type: "dbt.build", after: ["a"] }, { id: "c", type: "dbt.test", after: ["a"] }, { id: "d", type: "notify", after: ["b", "c"] },
    ] as never;
    expect(stepRows(s)).toEqual([[0], [1, 2], [3]]);
  });
  it("renaming a step keeps the steps that wait for it pointing at it", () => {
    const next = setStep(DAILY_SALES as never, 1, { id: "stage" });
    expect(next.steps[2].after).toEqual(["stage"]);
  });
  it("removing a step drops it from every 'after'", () => {
    expect(removeStep(DAILY_SALES as never, 1).steps[1].after).toEqual([]);
  });
  it("picks a free id", () => {
    expect(uniqueStepId("dbt.build", [{ id: "build", type: "dbt.build" }, { id: "build_2", type: "dbt.build" }] as never)).toBe("build_3");
  });
});
