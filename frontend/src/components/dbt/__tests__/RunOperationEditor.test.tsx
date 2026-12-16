import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { parse } from "yaml";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const DEV = ["dbt:read", "dbt:develop", "dbt:cr:read", "pipeline:run_operation"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const FILE = (params: string) => `name: daily_sales\nsteps:\n  - id: maintenance\n    type: dbt.run_operation\n    params:\n${params}`;
const POLICY = (run_operations: string[]) => ({ source: "egret_yml", source_sha: null, loaded_at: null, effective: { version: 1, run_operations }, floor: {}, errors: [], overridden_by_floor: [] });

function setup(permissions: string[] = DEV, yaml?: string, tweak?: (s: FakeDbtServer) => void, search = "") {
  server = new FakeDbtServer({ permissions });
  if (yaml) server.pipelines.setYaml(yaml);
  tweak?.(server);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/pipelines/daily_sales/edit${search}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const validations = () => server.calls.filter((c) => c.method === "POST" && c.path.endsWith("/pipelines/validate"));
const lastSpec = () => (validations().at(-1)?.body as { spec?: { steps: { id: string; type: string; params?: Record<string, unknown> }[] } } | undefined)?.spec;
const open = async (params: string) => {
  setup(DEV, FILE(params), (s) => { s.rg.policy = POLICY(["iceberg_maintenance", "vacuum_logs"]); });
  await userEvent.click(await within(await screen.findByTestId("step-list", undefined, LONG)).findByText("maintenance"));
  return screen.findByTestId("run-operation-fields", undefined, LONG);
};
/** The YAML of the Code tab, parsed. */
async function codeParams() {
  await userEvent.click(screen.getByRole("tab", { name: "Code" }));
  const box = (await screen.findByLabelText("Pipeline YAML")) as HTMLTextAreaElement;
  await waitFor(() => expect(box.value).toContain("dbt.run_operation"), LONG);
  return { text: box.value, step: (parse(box.value) as { steps: { params: Record<string, unknown> }[] }).steps.at(-1)! };
}

describe("dbt run-operation: the step in the editor", () => {
  it("adds a run-operation step with a macro box and args, and no Select or Exclude", async () => {
    setup(DEV, undefined, (s) => { s.rg.policy = POLICY(["iceberg_maintenance"]); });
    await screen.findByTestId("step-list", undefined, LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "Add step" }));
    await userEvent.click(await screen.findByRole("option", { name: "dbt run-operation" }));
    expect(await screen.findByTestId("run-operation-fields")).toBeTruthy();
    expect(screen.queryByLabelText("Select")).toBeNull();
    expect(screen.queryByLabelText("Exclude")).toBeNull();
    expect(screen.queryByTestId("selector-matches")).toBeNull();
    expect(within(screen.getByTestId("step-list")).getByText("no macro yet")).toBeTruthy();
    // The server says what is missing, in its own words.
    expect((await screen.findByTestId("macro-error", undefined, LONG)).textContent).toBe("macro is required");
  });

  it("types a macro and one arg of each type: the step and the YAML come out right", async () => {
    setup(DEV, undefined, (s) => { s.rg.policy = POLICY(["iceberg_maintenance"]); });
    await screen.findByTestId("step-list", undefined, LONG);
    await userEvent.click(screen.getByRole("combobox", { name: "Add step" }));
    await userEvent.click(await screen.findByRole("option", { name: "dbt run-operation" }));
    fireEvent.change(await screen.findByLabelText("Macro"), { target: { value: "iceberg_maintenance" } });
    const add = async (name: string, kind: string, value: string) => {
      await userEvent.click(screen.getByRole("button", { name: "Add arg" }));
      const n = screen.getAllByLabelText(/^Arg .* name$/).at(-1)!;
      fireEvent.change(n, { target: { value: name } });
      if (kind !== "Text") {
        await userEvent.click(screen.getByRole("combobox", { name: `Arg ${name} type` }));
        await userEvent.click(await screen.findByRole("option", { name: kind }));
      }
      if (kind === "Boolean") {
        await userEvent.click(screen.getByRole("combobox", { name: `Arg ${name} value` }));
        await userEvent.click(await screen.findByRole("option", { name: value }));
      } else fireEvent.change(screen.getByLabelText(`Arg ${name} value`), { target: { value } });
    };
    await add("retention_days", "Integer", "7");
    await add("tables", "List", "orders\ncustomers");
    await add("dry_run", "Boolean", "true");
    await add("day", "Text", "{{ partition }}");
    await waitFor(() => expect(lastSpec()?.steps.at(-1)?.params).toEqual({ macro: "iceberg_maintenance", args: { retention_days: 7, tables: ["orders", "customers"], dry_run: true, day: "{{ partition }}" } }), LONG);
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("Valid"), LONG);
    expect(within(screen.getByTestId("step-list")).getByText("macro iceberg_maintenance")).toBeTruthy();
    const { text, step } = await codeParams();
    expect(step).toMatchObject({ id: "run_operation", type: "dbt.run_operation", params: { macro: "iceberg_maintenance", args: { retention_days: 7, tables: ["orders", "customers"], dry_run: true, day: "{{ partition }}" } } });
    expect(Object.keys(step.params)).toEqual(["macro", "args"]);
    expect(text.slice(text.indexOf("id: run_operation"))).not.toMatch(/select|exclude/);
  });

  it("draws the args of a file as typed rows, and a change in Code shows in the form", async () => {
    await open("      macro: iceberg_maintenance\n      args: {retention_days: 7, tables: [orders, customers], dry_run: false, day: '{{ partition }}'}\n");
    expect((screen.getByLabelText("Macro") as HTMLInputElement).value).toBe("iceberg_maintenance");
    expect((screen.getByLabelText("Arg retention_days value") as HTMLInputElement).value).toBe("7");
    expect((screen.getByLabelText("Arg tables value") as HTMLTextAreaElement).value).toBe("orders\ncustomers");
    expect(screen.getByRole("combobox", { name: "Arg dry_run value" }).textContent).toBe("false");
    expect((screen.getByLabelText("Arg day value") as HTMLInputElement).value).toBe("{{ partition }}");
    expect(screen.queryByTestId("macro-not-allowed")).toBeNull();
    await userEvent.click(screen.getByRole("tab", { name: "Code" }));
    const box = (await screen.findByLabelText("Pipeline YAML")) as HTMLTextAreaElement;
    await waitFor(() => expect(box.value).toContain("retention_days"), LONG);
    fireEvent.change(box, { target: { value: FILE("      macro: vacuum_logs\n      args: {keep: 3}\n") } });
    await userEvent.click(screen.getByRole("tab", { name: "Design" }));
    await waitFor(() => expect((screen.getByLabelText("Macro") as HTMLInputElement).value).toBe("vacuum_logs"), LONG);
    expect(screen.queryByLabelText("Arg tables value")).toBeNull();
    expect((screen.getByLabelText("Arg keep value") as HTMLInputElement).value).toBe("3");
  });

  it("removing the last arg leaves no empty args in the YAML", async () => {
    await open("      macro: vacuum_logs\n      args: {keep: 3}\n");
    await userEvent.click(screen.getByRole("button", { name: "Remove arg keep" }));
    expect(screen.getByText("No args. The macro runs with its defaults.")).toBeTruthy();
    const { step } = await codeParams();
    expect(step.params).toEqual({ macro: "vacuum_logs" });
  });

  it("an arg with no name yet is not in the step", async () => {
    await open("      macro: vacuum_logs\n");
    await userEvent.click(screen.getByRole("button", { name: "Add arg" }));
    fireEvent.change(screen.getByLabelText("Arg 1 value"), { target: { value: "x" } });
    expect((await screen.findByTestId("arg-error")).textContent).toBe("an args name must be letters, digits and _");
    const { step } = await codeParams();
    expect(step.params).toEqual({ macro: "vacuum_logs" });
  });

  it("keeps the arg values in min-width-0 controls inside the panel", async () => {
    await open("      macro: iceberg_maintenance\n      args: {retention_days: 7, tables: [orders, customers], day: '{{ partition }}'}\n");
    const rows = screen.getAllByTestId("arg-row");
    expect(rows.every((row) => row.className.includes("min-w-0"))).toBe(true);
    const value = screen.getByLabelText("Arg tables value") as HTMLTextAreaElement;
    expect(value.className).toContain("min-w-0");
    expect(value.className).toContain("w-full");
    expect(rows[0].querySelector("div.flex")?.className).toContain("min-w-0");
  });

  it("a type change keeps what still fits", async () => {
    await open("      macro: vacuum_logs\n      args: {n: 5}\n");
    await userEvent.click(screen.getByRole("combobox", { name: "Arg n type" }));
    await userEvent.click(await screen.findByRole("option", { name: "Text" }));
    expect((screen.getByLabelText("Arg n value") as HTMLInputElement).value).toBe("5");
    await userEvent.click(screen.getByRole("combobox", { name: "Arg n type" }));
    await userEvent.click(await screen.findByRole("option", { name: "Boolean" }));
    expect(screen.getByRole("combobox", { name: "Arg n value" }).textContent).toBe("false");
  });
});

describe("dbt run-operation: the macro and the allowlist", () => {
  it("offers the macros of egret.yml and warns, without blocking, about one that is not there", async () => {
    await open("      macro: iceberg_maintenance\n");
    const box = screen.getByLabelText("Macro");
    expect(Array.from(document.querySelectorAll("#f-macro-options option")).map((o) => (o as HTMLOptionElement).value)).toEqual(["iceberg_maintenance", "vacuum_logs"]);
    fireEvent.change(box, { target: { value: "drop_everything" } });
    const warning = screen.getByTestId("macro-not-allowed");
    expect(warning.textContent).toBe("macro is not listed in run_operations of egret.yml");
    expect(warning.getAttribute("role")).toBe("status");
    expect(warning.className).toContain("text-highlight");
    expect(warning.className).toContain("bg-highlight/10");
    // The server says the same with its code; the line is there once.
    await waitFor(() => expect(screen.getAllByText("macro is not listed in run_operations of egret.yml")).toHaveLength(1), LONG);
    await waitFor(() => expect(lastSpec()?.steps[0].params?.macro).toBe("drop_everything"), LONG);
  });

  it("says nothing about the allowlist when the policy cannot be read", async () => {
    setup(["dbt:read", "dbt:develop", "pipeline:run_operation"], FILE("      macro: anything_goes\n"));
    await userEvent.click(await within(await screen.findByTestId("step-list", undefined, LONG)).findByText("maintenance"));
    await screen.findByTestId("run-operation-fields");
    await waitFor(() => expect(server.calls.some((c) => c.path.endsWith("/policy"))).toBe(true), LONG);
    expect(screen.queryByTestId("macro-not-allowed")).toBeNull();
    expect(document.getElementById("f-macro-options")).toBeNull();
  });

  it("warns about every macro when egret.yml declares no run_operations", async () => {
    setup(DEV, FILE("      macro: iceberg_maintenance\n"), (s) => {
      s.rg.policy = { source: "egret_yml", source_sha: null, loaded_at: null, effective: { version: 1 }, floor: {}, errors: [], overridden_by_floor: [] };
    });
    await userEvent.click(await within(await screen.findByTestId("step-list", undefined, LONG)).findByText("maintenance"));
    const warning = await screen.findByTestId("macro-not-allowed", undefined, LONG);
    expect(warning.textContent).toBe("macro is not listed in run_operations of egret.yml");
    expect(warning.getAttribute("role")).toBe("status");
    expect(warning.className).toContain("text-highlight");
    expect(document.getElementById("f-macro-options")).toBeNull();
    await waitFor(() => expect(lastSpec()?.steps[0].params?.macro).toBe("iceberg_maintenance"), LONG);
  });

  it("warns about every macro when run_operations is an empty list", async () => {
    setup(DEV, FILE("      macro: vacuum_logs\n"), (s) => { s.rg.policy = POLICY([]); });
    await userEvent.click(await within(await screen.findByTestId("step-list", undefined, LONG)).findByText("maintenance"));
    expect((await screen.findByTestId("macro-not-allowed", undefined, LONG)).textContent).toBe("macro is not listed in run_operations of egret.yml");
    expect(document.getElementById("f-macro-options")).toBeNull();
  });

  it("shows the server's words for a macro with a package prefix, uppercase, a dash or a template", async () => {
    await open("      macro: iceberg_maintenance\n");
    const plain = "macro must be a plain macro name: lowercase letters, digits and _ (no package prefix)";
    for (const m of ["pkg.iceberg_maintenance", "Iceberg", "a-b", "{{ x }}", "a b"]) {
      fireEvent.change(screen.getByLabelText("Macro"), { target: { value: m } });
      await waitFor(() => expect(screen.getAllByTestId("macro-error").map((e) => e.textContent)).toEqual([plain]), LONG);
      expect(screen.getByLabelText("Macro").getAttribute("aria-invalid")).toBe("true");
      expect(screen.queryByTestId("macro-not-allowed")).toBeNull();
    }
    fireEvent.change(screen.getByLabelText("Macro"), { target: { value: "" } });
    await waitFor(() => expect(screen.getAllByTestId("macro-error").map((e) => e.textContent)).toEqual(["macro is required"]), LONG);
  });
});

describe("dbt run-operation: args the form refuses", () => {
  it("a nested object stays as it is, is named a problem, and is not rewritten", async () => {
    await open("      macro: vacuum_logs\n      args: {opts: {a: 1}, keep: 3}\n");
    expect(screen.getByTestId("arg-raw").textContent).toBe('{"a":1}');
    expect(screen.getByText("The form cannot draw this value. Change it in Code.")).toBeTruthy();
    expect(screen.getAllByTestId("arg-error").map((e) => e.textContent)).toEqual(["an args value must be a string, an integer, a boolean or a list of those"]);
    await waitFor(() => expect(screen.getByTestId("problems").textContent).toContain("an args value must be a string, an integer, a boolean or a list of those"), LONG);
    fireEvent.change(screen.getByLabelText("Arg keep value"), { target: { value: "4" } });
    const { step } = await codeParams();
    expect(step.params.args).toEqual({ opts: { a: 1 }, keep: 4 });
  });

  it("a float, null and list in a list are refused the same way", async () => {
    await open("      macro: vacuum_logs\n      args: {a: 1.5, b: null, c: [[x]]}\n");
    expect(screen.getAllByTestId("arg-raw")).toHaveLength(3);
    expect(screen.getAllByTestId("arg-error")).toHaveLength(3);
  });

  it("args that are a list, not an object, say so and hide the editor", async () => {
    await open("      macro: vacuum_logs\n      args: [1, 2]\n");
    expect(screen.getAllByTestId("args-error").map((e) => e.textContent)).toContain("args must be an object");
    expect(screen.queryByRole("button", { name: "Add arg" })).toBeNull();
  });

  it("braces, secret(), a bad integer and a name used twice are named on the row, and the step is still sent", async () => {
    await open("      macro: vacuum_logs\n      args: {a: 'x'}\n");
    fireEvent.change(screen.getByLabelText("Arg a value"), { target: { value: "{x}" } });
    expect((await screen.findByTestId("arg-error")).textContent).toBe("an args value cannot hold { or }");
    fireEvent.change(screen.getByLabelText("Arg a value"), { target: { value: "{{ secret('K') }}" } });
    await waitFor(() => expect(screen.getByTestId("arg-error").textContent).toBe("secret() cannot be used in a run_operation"), LONG);
    fireEvent.change(screen.getByLabelText("Arg a value"), { target: { value: "ok" } });
    await waitFor(() => expect(screen.queryByTestId("arg-error")).toBeNull(), LONG);
    await userEvent.click(screen.getByRole("button", { name: "Add arg" }));
    fireEvent.change(screen.getAllByLabelText(/^Arg .* name$/).at(-1)!, { target: { value: "a" } });
    await waitFor(() => expect(screen.getAllByTestId("arg-error").map((e) => e.textContent)).toEqual(["Two args are called a. Give each its own name.", "Two args are called a. Give each its own name."]), LONG);
  });

  it("the Add arg button stops at 32 and says why", async () => {
    const many = Array.from({ length: 32 }, (_, i) => `k${i}: 1`).join(", ");
    await open(`      macro: vacuum_logs\n      args: {${many}}\n`);
    expect((screen.getByRole("button", { name: "Add arg" }) as HTMLButtonElement).disabled).toBe(true);
  });
});

describe("dbt run-operation: who sees it", () => {
  it("hides the command from someone without pipeline:run_operation, and still shows a step already there", async () => {
    setup(["dbt:read", "dbt:develop"], FILE("      macro: vacuum_logs\n"));
    await userEvent.click(await screen.findByRole("combobox", { name: "Add step" }));
    await screen.findByRole("option", { name: "dbt build" });
    expect(screen.queryByRole("option", { name: "dbt run-operation" })).toBeNull();
    await userEvent.keyboard("{Escape}");
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("maintenance"));
    expect((screen.getByLabelText("Macro") as HTMLInputElement).value).toBe("vacuum_logs");
    await userEvent.click(screen.getByRole("combobox", { name: "Command" }));
    expect(await screen.findByRole("option", { name: "dbt run-operation" })).toBeTruthy();
  });

  it("is read-only for someone who cannot develop: no input to change, no add or remove", async () => {
    setup(["dbt:read"], FILE("      macro: vacuum_logs\n      args: {keep: 3, tables: [a], on: true}\n"));
    await userEvent.click(await within(await screen.findByTestId("step-list", undefined, LONG)).findByText("maintenance"));
    await screen.findByTestId("run-operation-fields");
    expect((screen.getByLabelText("Macro") as HTMLInputElement).disabled).toBe(true);
    expect((screen.getByLabelText("Arg keep name") as HTMLInputElement).disabled).toBe(true);
    expect((screen.getByLabelText("Arg keep value") as HTMLInputElement).disabled).toBe(true);
    expect((screen.getByLabelText("Arg tables value") as HTMLTextAreaElement).disabled).toBe(true);
    expect((screen.getByRole("combobox", { name: "Arg on value" }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole("combobox", { name: "Arg keep type" }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "Add arg" })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Remove arg/ })).toBeNull();
    expect(validations()).toHaveLength(0);
  });

  it("is read-only for a file with comments, whatever the permission", async () => {
    setup(DEV, `# keep me\n${FILE("      macro: vacuum_logs\n      args: {keep: 3}\n")}`);
    await userEvent.click(await within(await screen.findByTestId("step-list", undefined, LONG)).findByText("maintenance"));
    expect((await screen.findByLabelText("Macro") as HTMLInputElement).disabled).toBe(true);
    expect(screen.queryByRole("button", { name: "Add arg" })).toBeNull();
  });
});
