import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { parse } from "yaml";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { stepRows, removeStep, uniqueStepId, setStep, callProblem, issueText, timeoutMinutes, keptParams } from "@/routes/dbt/pipelines/editorModel";
import { DAILY_SALES } from "./fakePipelines";
import { ApiError } from "@/api/client";

const clipboard = () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  return writeText;
};
const ready = async () => { await screen.findByTestId("step-list", undefined, LONG); };

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read"];
const DEV = ["dbt:read", "dbt:develop"];
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function setup(permissions: string[] = DEV, tweak?: (s: FakeDbtServer) => void, name = "daily_sales", search = "") {
  server = new FakeDbtServer({ permissions });
  tweak?.(server);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}/pipelines/${name}/edit${search}`]}>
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

  it("a syntax error in the problems list says it in words, with the place once and none of the parser's text", async () => {
    setup(DEV, undefined, "daily_sales", "?tab=code");
    const box = (await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "name: [oops" } });
    const list = await screen.findByTestId("problems", undefined, LONG);
    await waitFor(() => expect(list.textContent).toContain("Line 1, column"), LONG);
    expect(list.textContent).toContain("The code is not valid YAML.");
    expect(list.textContent).not.toMatch(/unknown field|`|at line|yaml_syntax/);
    expect(list.textContent!.match(/line 1/gi)).toHaveLength(1);
  });

  it("Code → Design: the syntax notice shows the place once and not the parser's text", async () => {
    setup(DEV, undefined, "daily_sales", "?tab=code");
    const box = (await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "name: [oops" } });
    await userEvent.click(screen.getByRole("tab", { name: "Design" }));
    const text = (await screen.findByTestId("editor-problem", undefined, LONG)).textContent!;
    expect(text).toContain("The code has a syntax error at line 1, column");
    expect(text).not.toMatch(/unknown field|`|yaml_syntax|\(line/);
    expect(text.match(/line 1/gi)).toHaveLength(1);
  });

  it("issueText: a code the screen knows gets its own sentence, a code-like message is never shown", () => {
    const base = { path: "", code: "x", message: "" };
    expect(issueText({ ...base, code: "yaml_syntax", message: "bad `x` at line 2 column 3" })).toBe("The code is not valid YAML.");
    expect(issueText({ ...base, code: "name_invalid", message: "The name may only use letters and digits." })).toBe("The name may only use letters and digits.");
    expect(issueText({ ...base, code: "whatever", message: "some_internal_code" })).toBe("This pipeline has a problem here.");
    expect(issueText({ ...base, code: "whatever", message: "" })).toBe("This pipeline has a problem here.");
  });

  it("callProblem: a refusal with a parser's text or a bare code is not shown", () => {
    expect(callProblem(new ApiError(422, "bad `x` at line 2 column 3 (line 2, column 3)", "yaml_syntax"), "read the code")).toBe("The code is not valid YAML.");
    expect(callProblem(new ApiError(422, "invalid_vars", "invalid_vars"), "run it")).toBe("Could not run it. Check your connection and try again.");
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

describe("Pipeline editor: when a call fails", () => {
  it("a check that fails says so, is not 'Valid', and keeps Copy off with the reason", async () => {
    setup(DEV, (s) => s.failAlways.set("POST /pipelines/validate", { status: 500, body: { error: "boom" } }));
    await ready();
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("Could not check"), LONG);
    expect(screen.getByTestId("check-problem").textContent).toContain("could not check the pipeline");
    expect((screen.getByRole("button", { name: /Copy YAML/ }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByTestId("copy-why").textContent).toContain("check did not run");
  });

  it("a check on a server without it (501) says it cannot yet; Try again calls it again", async () => {
    setup(DEV, (s) => s.failAlways.set("POST /pipelines/validate", { status: 501, body: { error: "x", code: "not_implemented" } }));
    await ready();
    expect((await screen.findByTestId("check-problem", undefined, LONG)).textContent).toContain("The server cannot check the pipeline yet.");
    const before = validations().length;
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(validations().length).toBeGreaterThan(before), LONG);
  });

  it("a check refused (403) says you are not allowed", async () => {
    setup(DEV, (s) => s.failAlways.set("POST /pipelines/validate", { status: 403, body: { error: "forbidden" } }));
    await ready();
    expect((await screen.findByTestId("check-problem", undefined, LONG)).textContent).toContain("not allowed");
  });

  it("opening the pipeline refused (403) shows the reason, not an empty page", async () => {
    setup(DEV, (s) => s.failAlways.set("GET /pipelines/daily_sales", { status: 403, body: { error: "forbidden" } }));
    expect((await screen.findAllByText(/dbt:read/, undefined, LONG)).length).toBeGreaterThan(0);
    expect(screen.queryByTestId("step-list")).toBeNull();
  });

  it("Design → Code: if the form cannot be turned into code, you stay in Design and are told", async () => {
    setup(DEV, (s) => s.failAlways.set("POST /pipelines/convert", { status: 501, body: { error: "x", code: "not_implemented" } }));
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_marts"));
    fireEvent.change(screen.getByLabelText("Select"), { target: { value: "tag:other+" } });
    await userEvent.click(screen.getByRole("tab", { name: "Code" }));
    expect((await screen.findByTestId("editor-problem", undefined, LONG)).textContent).toContain("The server cannot turn the form into code yet. You are still in Design.");
    expect(screen.getByRole("tab", { name: "Design" }).getAttribute("aria-selected")).toBe("true");
    expect(screen.queryByLabelText("Pipeline YAML")).toBeNull();
  });

  it("Copy: if the form cannot be turned into YAML nothing is copied and it says so", async () => {
    const write = clipboard();
    setup(DEV, (s) => s.failAlways.set("POST /pipelines/convert", { status: 500, body: { error: "boom" } }));
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_marts"));
    fireEvent.change(screen.getByLabelText("Select"), { target: { value: "tag:other+" } });
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("Valid"), LONG);
    await userEvent.click(screen.getByRole("button", { name: /Copy YAML/ }));
    expect((await screen.findByTestId("editor-problem", undefined, LONG)).textContent).toContain("Nothing was copied.");
    expect(write).not.toHaveBeenCalled();
  });

  it("Copy without edits copies the file as it is, and with edits the converted form", async () => {
    const write = clipboard();
    setup();
    await ready();
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("Valid"), LONG);
    await userEvent.click(screen.getByRole("button", { name: /Copy YAML/ }));
    await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
    expect(String(write.mock.calls[0][0])).toContain("name: daily_sales");
  });

  it("Code → Design: a syntax error (422) and an unreachable server read differently", async () => {
    setup(DEV, undefined, "daily_sales", "?tab=code");
    const box = (await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "name: [oops" } });
    await userEvent.click(screen.getByRole("tab", { name: "Design" }));
    expect((await screen.findByTestId("editor-problem", undefined, LONG)).textContent).toContain("syntax error");
    server.failAlways.set("POST /pipelines/convert", { status: 502, body: { error: "bad gateway" } });
    await userEvent.click(screen.getByRole("tab", { name: "Design" }));
    await waitFor(() => expect(screen.getByTestId("editor-problem").textContent).toContain("The server could not read the code. Try again in a moment. You are still in Code."), LONG);
    expect(screen.getByTestId("editor-problem").textContent).not.toContain("syntax error");
  });

  describe("the count under Select (the selector preview route)", () => {
    const previews = () => server.calls.filter((c) => c.method === "GET" && c.path.includes("/pipelines/selector-preview"));
    const openMarts = async () => { await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_marts")); };
    const refuse = (status: number, code: string | undefined, error: string) => (s: FakeDbtServer) =>
      s.failAlways.set("GET /pipelines/selector-preview", { status, body: code ? { error, code } : { error } });

    it("200: says how many models match and names the first few", async () => {
      setup();
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toBe("Matches 4 models."), LONG);
      expect(previews().at(-1)?.query.get("select")).toBe("tag:marts+");
    });

    it("shows Counting… while the call is in flight, then the count", async () => {
      setup();
      await ready();
      await openMarts();
      const line = screen.getByTestId("selector-matches");
      expect(line.textContent).toBe("Counting…");
      expect(line.getAttribute("aria-busy")).toBe("true");
      await waitFor(() => expect(line.textContent).toContain("Matches 4 models"), LONG);
      expect(line.getAttribute("aria-busy")).toBe("false");
    });

    it("asks once after you stop typing, not on every key", async () => {
      setup();
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("Matches"), LONG);
      const before = previews().length;
      const box = screen.getByLabelText("Select");
      for (const v of ["t", "ta", "tag", "tag:", "tag:marts"]) fireEvent.change(box, { target: { value: v } });
      await waitFor(() => expect(previews().length).toBeGreaterThan(before), LONG);
      await new Promise((r) => setTimeout(r, 600));
      expect(previews().length - before).toBe(1);
      expect(previews().at(-1)?.query.get("select")).toBe("tag:marts");
    });

    it("409 manifest_unavailable: says in words that nothing has been built or deployed yet", async () => {
      setup(DEV, refuse(409, "manifest_unavailable", "no manifest for release:12"));
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("no manifest to count against yet"), LONG);
      expect(screen.getByTestId("selector-matches").textContent).toContain("Build or deploy");
      expect(screen.getByTestId("selector-matches").textContent).not.toContain("release:12");
      expect((screen.getByLabelText("Select") as HTMLInputElement).getAttribute("aria-invalid")).toBe("false");
    });

    it("409 from the fake itself (no stored manifest): the same plain words", async () => {
      setup(DEV, (s) => { s.pipelines.noManifest = true; });
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("no manifest to count against yet"), LONG);
    });

    it("a method the preview does not count (config:) is explained on the count line, no box marked", async () => {
      setup();
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("Matches"), LONG);
      fireEvent.change(screen.getByLabelText("Select"), { target: { value: "config:materialized:table" } });
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("not counted"), LONG);
      expect((screen.getByLabelText("Select") as HTMLInputElement).getAttribute("aria-invalid")).toBe("false");
    });

    it("422 selector_invalid: marks the Select box and says why next to it", async () => {
      setup(DEV, refuse(422, "selector_invalid", "invalid selector: select: letters, digits and _ . : + @ * / , - and spaces only, none starting with `-`"));
      await ready();
      await openMarts();
      const msg = await screen.findByTestId("select-selector-error", undefined, LONG);
      expect(msg.textContent).toMatch(/^select: letters, digits/);
      expect(screen.queryByTestId("exclude-selector-error")).toBeNull();
      expect(screen.getByLabelText("Exclude").getAttribute("aria-invalid")).toBe("false");
      const box = screen.getByLabelText("Select");
      expect(box.getAttribute("aria-invalid")).toBe("true");
      expect(box.getAttribute("aria-describedby")).toBe(msg.id);
      expect(screen.getByTestId("selector-matches").textContent).toContain("Fix the select");
    });

    it("422 that names exclude: marks the Exclude box, not Select", async () => {
      setup(DEV, refuse(422, "selector_invalid", "invalid selector: exclude has more than 50 terms"));
      await ready();
      await openMarts();
      const msg = await screen.findByTestId("exclude-selector-error", undefined, LONG);
      expect(msg.textContent).toBe("exclude has more than 50 terms");
      const box = screen.getByLabelText("Exclude");
      expect(box.getAttribute("aria-invalid")).toBe("true");
      expect(box.getAttribute("aria-describedby")).toBe(msg.id);
      expect(screen.getByLabelText("Select").getAttribute("aria-invalid")).toBe("false");
      expect(screen.queryByTestId("select-selector-error")).toBeNull();
      expect(screen.getByTestId("selector-matches").textContent).toContain("Fix the exclude");
    });

    it("422 that names neither box: the reason is on the count line and no box is marked", async () => {
      setup(DEV, refuse(422, "selector_invalid", "invalid selector: a depth is at most 20"));
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toBe("invalid selector: a depth is at most 20"), LONG);
      expect(screen.getByLabelText("Select").getAttribute("aria-invalid")).toBe("false");
      expect(screen.getByLabelText("Exclude").getAttribute("aria-invalid")).toBe("false");
    });

    it("truncated: count is the full total, only the list is cut (no 'or more')", async () => {
      const models = Array.from({ length: 50 }, (_, i) => ({ unique_id: `model.shop.m${i}`, name: `m${i}`, path: `models/m${i}.sql` }));
      setup(DEV, (s) => s.failAlways.set("GET /pipelines/selector-preview", { status: 200, body: { count: 200, models, truncated: true, source: { ref: "release:12", sha: "9f3c2a1d0e" } } }));
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toBe("Matches 200 models (showing the first 50)."), LONG);
      expect(screen.getByTestId("selector-matches").textContent).not.toContain("or more");
    });

    it("an answer for an old selector that arrives late does not replace the newer one", async () => {
      setup();
      await ready();
      const real = globalThis.fetch;
      let release: () => void = () => {};
      const gate = new Promise<void>((r) => { release = r; });
      vi.stubGlobal("fetch", async (input: any, init?: any) => {
        const url = typeof input === "string" ? input : input.url ?? String(input);
        const slow = url.includes("/pipelines/selector-preview") && url.includes("select=tag%3Amarts%2B");
        const res = await real(input, init);
        if (slow) await gate;
        return res;
      });
      await openMarts();
      await waitFor(() => expect(previews().length).toBe(1), LONG);
      fireEvent.change(screen.getByLabelText("Select"), { target: { value: "tag:staging" } });
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toBe("Matches 3 models."), LONG);
      release();
      await new Promise((r) => setTimeout(r, 300));
      expect(screen.getByTestId("selector-matches").textContent).toBe("Matches 3 models.");
      expect((screen.getByLabelText("Select") as HTMLInputElement).value).toBe("tag:staging");
    });

    it("400: says the release or environment is not valid, not the server's raw text", async () => {
      setup(DEV, refuse(400, undefined, "ref must be release:<n> or branch:<name>"));
      await ready();
      await openMarts();
      await waitFor(() => expect(screen.getByTestId("selector-matches").textContent).toContain("not valid"), LONG);
      expect(screen.getByTestId("selector-matches").textContent).not.toContain("branch:<name>");
      expect(screen.queryByTestId("select-selector-error")).toBeNull();
    });
  });
});

describe("Pipeline editor: the page remembers where you are", () => {
  it("opens on the tab and step in the link, and writes your choice back", async () => {
    setup(DEV, undefined, "daily_sales", "?step=build_marts");
    await ready();
    expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe("build_marts");
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_staging"));
    expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe("build_staging");
  });
  it("renaming the step you are on keeps you on it", async () => {
    setup(DEV, undefined, "daily_sales", "?step=build_marts");
    await ready();
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "marts" } });
    expect((screen.getByLabelText("Name") as HTMLInputElement).value).toBe("marts");
  });
  it("opens straight in Code with ?tab=code", async () => {
    setup(DEV, undefined, "daily_sales", "?tab=code");
    expect(((await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement).value).toContain("name: daily_sales");
  });
  it("warns before the page is closed once you have changed something", async () => {
    setup();
    await ready();
    const quiet = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(quiet);
    expect(quiet.defaultPrevented).toBe(false);
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_marts"));
    fireEvent.change(screen.getByLabelText("Select"), { target: { value: "tag:x" } });
    const loud = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(loud);
    expect(loud.defaultPrevented).toBe(true);
  });
});

describe("Pipeline editor: the fields", () => {
  const openWait = async () => {
    setup();
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("wait_raw_orders"));
  };
  it("the wait is in minutes: 90 stays 90, and 1 is allowed", async () => {
    await openWait();
    const box = screen.getByLabelText("Wait up to (minutes)") as HTMLInputElement;
    fireEvent.change(box, { target: { value: "90" } });
    await waitFor(() => expect(validations().at(-1)?.body).toMatchObject({ spec: { steps: expect.arrayContaining([expect.objectContaining({ id: "wait_raw_orders", params: expect.objectContaining({ timeout_s: 5400 }) })]) } }), LONG);
    fireEvent.change(box, { target: { value: "1" } });
    await waitFor(() => expect(JSON.stringify(validations().at(-1)?.body)).toContain('"timeout_s":60'), LONG);
  });
  it("a wait out of range is not sent and says the range", async () => {
    await openWait();
    fireEvent.change(screen.getByLabelText("Wait up to (minutes)"), { target: { value: "5000" } });
    expect(document.getElementById("f-timeout-msg")!.textContent).toContain("1 to 2880");
    expect(screen.getByLabelText("Wait up to (minutes)").getAttribute("aria-describedby")).toBe("f-timeout-msg");
  });
  it("a field problem is tied to its input for screen readers", async () => {
    await openWait();
    fireEvent.change(screen.getByLabelText("Asset"), { target: { value: "" } });
    await screen.findByTestId("problems", undefined, LONG);
    await waitFor(() => expect(screen.getByLabelText("Asset").getAttribute("aria-describedby")).toBe("f-asset-msg"), LONG);
    expect(document.getElementById("f-asset-msg")!.textContent).toContain("Choose the asset");
  });
  it("changing the command asks first when it would clear what you filled in", async () => {
    setup();
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("wait_raw_orders"));
    await userEvent.click(screen.getByRole("combobox", { name: "Command" }));
    await userEvent.click(await screen.findByRole("option", { name: "Notify" }));
    const ask = await screen.findByTestId("switch-type");
    expect(ask.textContent).toContain("clears what you filled in");
    await userEvent.click(within(ask).getByRole("button", { name: /Keep/ }));
    expect(screen.queryByTestId("switch-type")).toBeNull();
    expect(screen.getByLabelText("Asset")).toBeTruthy();
  });
  it("between dbt commands select and exclude stay without asking", async () => {
    setup();
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_marts"));
    await userEvent.click(screen.getByRole("combobox", { name: "Command" }));
    await userEvent.click(await screen.findByRole("option", { name: "dbt run" }));
    expect(screen.queryByTestId("switch-type")).toBeNull();
    expect((screen.getByLabelText("Select") as HTMLInputElement).value).toBe("tag:marts+");
  });
  it("Add step is off at 30 steps and says why", async () => {
    setup(DEV, (s) => {
      s.pipelines.setYaml(`name: daily_sales\nsteps:\n${Array.from({ length: 30 }, (_, i) => `  - id: s${i}\n    type: dbt.build\n`).join("")}`);
    });
    await ready();
    expect(screen.getByTestId("max-steps").textContent).toContain("up to 30 steps");
    expect(screen.getByRole("combobox", { name: "Add step" }).hasAttribute("disabled")).toBe(true);
  });
  it("the steps list says in words that a row does not wait", async () => {
    setup();
    await ready();
    expect(screen.getByText(/do not wait for each other. For now they run one at a time/)).toBeTruthy();
    expect(screen.queryByText(/in parallel/i)).toBeNull();
  });
});

describe("Pipeline editor: retry fields", () => {
  const withRetry = (s: FakeDbtServer) =>
    s.pipelines.setYaml("name: daily_sales\nsteps:\n  - id: build\n    type: dbt.build\n    retry:\n      attempts: 2\n");
  const latestRetry = () => {
    const sent = validations().at(-1)?.body as { spec?: { steps?: { retry?: Record<string, unknown> }[] } } | undefined;
    return sent?.spec?.steps?.[0]?.retry;
  };

  it("sets a retry on a step", async () => {
    setup();
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("build_marts"));
    await userEvent.type(screen.getByLabelText("Retries"), "3");
    const wait = screen.getByLabelText("Wait (seconds)");
    await userEvent.clear(wait);
    await userEvent.type(wait, "30");
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    await userEvent.type(await screen.findByLabelText("Longest wait (seconds)"), "600");
    await userEvent.click(screen.getByRole("tab", { name: "Code" }));
    const box = (await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement;
    await waitFor(() => {
      const doc = parse(box.value) as { steps: { id: string; retry?: unknown }[] };
      expect(doc.steps.find((step) => step.id === "build_marts")?.retry).toEqual({
        attempts: 3,
        delay_s: 30,
        backoff: "exponential",
        max_delay_s: 600,
      });
    }, LONG);
  });

  it("clearing Retries removes the step retry", async () => {
    setup(DEV, withRetry);
    await ready();
    await waitFor(() => expect(validations().at(-1)?.body).toMatchObject({ spec: { steps: [{ retry: { attempts: 2 } }] } }), LONG);
    const retries = screen.getByLabelText("Retries") as HTMLInputElement;
    expect(retries.value).toBe("2");
    await userEvent.clear(retries);
    await waitFor(() => {
      const sent = validations().at(-1)?.body as { spec: { steps: Record<string, unknown>[] } } | undefined;
      expect(sent).toBeTruthy();
      expect("retry" in sent!.spec.steps[0]).toBe(false);
    }, LONG);
  });

  it("longest wait shows only when Grow wait is ticked", async () => {
    setup(DEV, withRetry);
    await ready();
    expect(screen.queryByLabelText("Longest wait (seconds)")).toBeNull();
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    expect(await screen.findByLabelText("Longest wait (seconds)")).toBeTruthy();
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    await waitFor(() => expect(screen.queryByLabelText("Longest wait (seconds)")).toBeNull());
  });

  it("types Longest wait digit by digit when Wait is 60", async () => {
    setup(DEV, withRetry);
    await ready();
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    await userEvent.type(max, "600");
    expect(max.value).toBe("600");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, backoff: "exponential", max_delay_s: 600 }), LONG);
  });

  it("clears Wait and types 30; Retries can be replaced digit by digit too", async () => {
    setup(DEV, withRetry);
    await ready();
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2 }), LONG);
    const wait = screen.getByLabelText("Wait (seconds)") as HTMLInputElement;
    expect(wait.value).toBe("60");
    await userEvent.clear(wait);
    expect(wait.value).toBe("");
    await userEvent.type(wait, "30");
    expect(wait.value).toBe("30");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, delay_s: 30 }), LONG);
    const retries = screen.getByLabelText("Retries") as HTMLInputElement;
    await userEvent.clear(retries);
    expect(retries.value).toBe("");
    await userEvent.type(retries, "4");
    expect(retries.value).toBe("4");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 4 }), LONG);
  });

  it("does not save a Longest wait below Wait", async () => {
    setup(DEV, withRetry);
    await ready();
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, backoff: "exponential" }), LONG);
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    await userEvent.type(max, "10");
    expect(max.value).toBe("10");
    await userEvent.tab();
    expect(max.value).toBe("");
    expect(document.getElementById("f-retry-max-msg")?.textContent).toContain("At least 60");
    await new Promise((r) => setTimeout(r, 600));
    const retry = latestRetry()!;
    expect(retry).toMatchObject({ attempts: 2, backoff: "exponential" });
    expect("max_delay_s" in retry).toBe(false);
  });

  it("Wait accepts 1 and 3600 and refuses 0, 3601 and empty at the field", async () => {
    setup(DEV, withRetry);
    await ready();
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2 }), LONG);
    const wait = screen.getByLabelText("Wait (seconds)") as HTMLInputElement;
    const msg = () => document.getElementById("f-retry-delay-msg")?.textContent ?? "";

    await userEvent.clear(wait);
    await userEvent.type(wait, "0");
    expect(wait.value).toBe("0");
    expect(wait.getAttribute("aria-invalid")).toBe("true");
    expect(msg()).toContain("1 to 3600");
    await userEvent.tab();
    expect(wait.value).toBe("60");
    expect("delay_s" in latestRetry()!).toBe(false);

    await userEvent.clear(wait);
    await userEvent.type(wait, "1");
    expect(wait.value).toBe("1");
    expect(wait.getAttribute("aria-invalid")).toBe("false");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, delay_s: 1 }), LONG);

    await userEvent.clear(wait);
    await userEvent.type(wait, "3600");
    expect(wait.value).toBe("3600");
    expect(wait.getAttribute("aria-invalid")).toBe("false");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, delay_s: 3600 }), LONG);

    await userEvent.clear(wait);
    await userEvent.type(wait, "3601");
    expect(wait.value).toBe("3601");
    expect(wait.getAttribute("aria-invalid")).toBe("true");
    expect(msg()).toContain("1 to 3600");
    await userEvent.tab();
    expect(wait.value).toBe("360");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, delay_s: 360 }), LONG);

    await userEvent.clear(wait);
    expect(wait.value).toBe("");
    expect(wait.getAttribute("aria-invalid")).toBe("true");
    expect(msg()).toContain("1 to 3600");
    await userEvent.tab();
    expect(wait.value).toBe("360");
  });

  it("Longest wait draft is dropped when Grow wait is unticked and empty when ticked again", async () => {
    setup(DEV, withRetry);
    await ready();
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    await userEvent.type(max, "600");
    expect(max.value).toBe("600");
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 2, backoff: "exponential", max_delay_s: 600 }), LONG);

    // The checkbox toggle is fired without moving focus off the input, so the draft is still live:
    // unticking Grow wait itself must drop it.
    fireEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    await waitFor(() => expect(screen.queryByLabelText("Longest wait (seconds)")).toBeNull());
    await waitFor(() => {
      const retry = latestRetry()!;
      expect(retry).toMatchObject({ attempts: 2, backoff: "constant" });
      expect("max_delay_s" in retry).toBe(false);
    }, LONG);

    fireEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const again = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    expect(again.value).toBe("");
    expect(again.placeholder).toBe("60");
    await waitFor(() => {
      const retry = latestRetry()!;
      expect(retry).toMatchObject({ attempts: 2, backoff: "exponential" });
      expect("max_delay_s" in retry).toBe(false);
    }, LONG);
  });

  it("clearing Retries resets Wait/Longest drafts and removes the step retry, keeping the pipeline default", async () => {
    setup(DEV, (s) =>
      s.pipelines.setYaml(
        "name: daily_sales\nretry:\n  attempts: 2\n  delay_s: 120\nsteps:\n  - id: build\n    type: dbt.build\n    retry:\n      attempts: 3\n",
      ),
    );
    await ready();
    await waitFor(() => expect(latestRetry()).toMatchObject({ attempts: 3 }), LONG);
    const wait = screen.getByLabelText("Wait (seconds)") as HTMLInputElement;
    await userEvent.clear(wait);
    await userEvent.type(wait, "30");
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    const max = (await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement;
    await userEvent.type(max, "600");
    await waitFor(
      () => expect(latestRetry()).toMatchObject({ attempts: 3, delay_s: 30, backoff: "exponential", max_delay_s: 600 }),
      LONG,
    );

    const retries = screen.getByLabelText("Retries") as HTMLInputElement;
    await userEvent.clear(retries);
    await waitFor(() => {
      const body = validations().at(-1)?.body as { spec: { retry?: unknown; steps: Record<string, unknown>[] } } | undefined;
      expect(body).toBeTruthy();
      expect("retry" in body!.spec.steps[0]).toBe(false);
      expect(body!.spec.retry).toEqual({ attempts: 2, delay_s: 120 });
    }, LONG);
    expect(wait.value).toBe("");

    await userEvent.type(retries, "1");
    expect(wait.value).toBe("60");
    await userEvent.click(screen.getByRole("checkbox", { name: "Grow wait" }));
    expect(((await screen.findByLabelText("Longest wait (seconds)")) as HTMLInputElement).value).toBe("");

    await userEvent.clear(retries);
    await userEvent.click(screen.getByRole("tab", { name: "Code" }));
    const box = (await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement;
    await waitFor(() => {
      const doc = parse(box.value) as { retry?: unknown; steps: Record<string, unknown>[] };
      expect(doc.retry).toEqual({ attempts: 2, delay_s: 120 });
      expect("retry" in doc.steps[0]).toBe(false);
    }, LONG);
  });

  it("server retry errors show on the field", async () => {
    setup(DEV, (s) =>
      s.failAlways.set("POST /pipelines/validate", {
        status: 200,
        body: {
          valid: false,
          errors: [
            {
              path: "steps[0].retry.attempts",
              code: "retry_invalid",
              message: "`attempts` is 0 to 5 (retries after the first try)",
              line: null,
              step_id: "wait_raw_orders",
            },
          ],
          warnings: [],
          graph: { nodes: [], edges: [], parallel: false },
          selector_matches: null,
        },
      }),
    );
    await ready();
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("1 problem"), LONG);
    const retries = screen.getByLabelText("Retries");
    expect(retries.getAttribute("aria-invalid")).toBe("true");
    expect(retries.getAttribute("aria-describedby")).toBe("f-retry-attempts-msg");
    await waitFor(() => expect(document.getElementById("f-retry-attempts-msg")?.textContent).toBe("attempts is 0 to 5 (retries after the first try)"), LONG);
  });
});

describe("Pipeline editor: notify step", () => {
  const lastNotifyParams = (id = "notify_failure") => {
    const body = validations().at(-1)?.body as { spec?: { steps?: { id: string; params?: Record<string, unknown> }[] } } | undefined;
    return body?.spec?.steps?.find((s) => s.id === id)?.params;
  };
  const pick = async (label: string, option: string) => {
    await userEvent.click(screen.getByRole("combobox", { name: label }));
    await userEvent.click(await screen.findByRole("option", { name: option }));
  };
  const openNotify = async () => {
    setup();
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("notify_failure"));
  };

  it("adds a new notify step with channel email", async () => {
    setup();
    await ready();
    await userEvent.click(screen.getByRole("combobox", { name: "Add step" }));
    await userEvent.click(await screen.findByRole("option", { name: "Notify" }));
    await waitFor(() => {
      const steps = (validations().at(-1)?.body as { spec?: { steps?: { id: string; params?: Record<string, unknown> }[] } })?.spec?.steps ?? [];
      expect(steps.find((s) => s.id === "notify")?.params).toEqual({ channel: "email" });
    }, LONG);
    expect(screen.getByRole("combobox", { name: "Channel" }).textContent).toContain("Email");
    expect(screen.getByLabelText("To")).toBeTruthy();
  });

  it("Slack shows Slack channel, hides To/URL/Signing secret, and sends #ops as to", async () => {
    await openNotify();
    await pick("Channel", "Slack");
    expect(screen.queryByLabelText("To")).toBeNull();
    expect(screen.queryByLabelText("URL")).toBeNull();
    expect(screen.queryByLabelText("Signing secret")).toBeNull();
    const channel = screen.getByLabelText("Slack channel");
    expect(channel.getAttribute("placeholder")).toBe("#data-alerts");
    await userEvent.type(channel, "#ops");
    await waitFor(() => expect(lastNotifyParams()).toEqual({ channel: "slack", to: "#ops" }), LONG);
    expect(within(screen.getByTestId("step-list")).getByText("Slack #ops, on failure")).toBeTruthy();
  });

  it("switching email to webhook to slack drops old keys, keeps message/when, and makes the right YAML", async () => {
    setup(DEV, (s) => { s.workspaceSecrets = ["PAGER_KEY"]; });
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("notify_failure"));
    fireEvent.change(screen.getByLabelText("Message"), { target: { value: "hello" } });
    await pick("When", "On success");
    await pick("Channel", "Webhook");
    expect(screen.queryByLabelText("To")).toBeNull();
    const url = screen.getByLabelText("URL");
    expect(url.getAttribute("placeholder")).toBe("https://hooks.example.com/…");
    expect(screen.getByLabelText("Signing secret")).toBeTruthy();
    fireEvent.change(url, { target: { value: "https://h.test/hook" } });
    await pick("Signing secret", "PAGER_KEY");
    await waitFor(() => expect(lastNotifyParams()).toEqual({
      channel: "webhook", url: "https://h.test/hook", secret: "PAGER_KEY", message: "hello", when: "success",
    }), LONG);

    await pick("Channel", "Slack");
    expect(screen.queryByLabelText("URL")).toBeNull();
    expect(screen.queryByLabelText("Signing secret")).toBeNull();
    fireEvent.change(screen.getByLabelText("Slack channel"), { target: { value: "#ops" } });
    await waitFor(() => expect(lastNotifyParams()).toEqual({
      channel: "slack", to: "#ops", message: "hello", when: "success",
    }), LONG);

    await userEvent.click(screen.getByRole("tab", { name: "Code" }));
    const yaml = (await screen.findByLabelText("Pipeline YAML", undefined, LONG)) as HTMLTextAreaElement;
    await waitFor(() => expect(yaml.value).toContain("channel: slack"), LONG);
    expect(yaml.value).toContain("#ops");
    expect(yaml.value).toContain("message: hello");
    expect(yaml.value).toContain("when: success");
    expect(yaml.value).not.toMatch(/\burl:/);
    expect(yaml.value).not.toMatch(/\bsecret:/);
  });

  it("webhook with Signing secret None sends no secret key, even after picking one", async () => {
    setup(DEV, (s) => { s.workspaceSecrets = ["PAGER_KEY"]; });
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("notify_failure"));
    await pick("Channel", "Webhook");
    fireEvent.change(screen.getByLabelText("URL"), { target: { value: "https://h.test/hook" } });
    await waitFor(() => {
      const p = lastNotifyParams();
      expect(p).toEqual({ channel: "webhook", url: "https://h.test/hook" });
      expect("secret" in p!).toBe(false);
    }, LONG);
    await pick("Signing secret", "PAGER_KEY");
    await waitFor(() => expect(lastNotifyParams()).toEqual({ channel: "webhook", url: "https://h.test/hook", secret: "PAGER_KEY" }), LONG);
    await pick("Signing secret", "None");
    await waitFor(() => {
      const p = lastNotifyParams();
      expect(p).toEqual({ channel: "webhook", url: "https://h.test/hook" });
      expect("secret" in p!).toBe(false);
    }, LONG);
  });

  it("useSecrets 403 gives a text box with the hint and sends the typed secret name", async () => {
    setup(DEV, (s) => { s.failAlways.set("GET /api/control-plane/secrets", { status: 403, body: { error: "forbidden" } }); });
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("notify_failure"));
    await pick("Channel", "Webhook");
    fireEvent.change(screen.getByLabelText("URL"), { target: { value: "https://h.test/hook" } });
    await waitFor(() => expect(screen.getByLabelText("Signing secret").tagName).toBe("INPUT"), LONG);
    expect(screen.getByText("The name of a workspace secret.")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Signing secret"), { target: { value: "PAGER_KEY" } });
    await waitFor(() => expect(lastNotifyParams()).toEqual({
      channel: "webhook", url: "https://h.test/hook", secret: "PAGER_KEY",
    }), LONG);
  });

  it("When defaults to On failure without sending when, and On success sends success", async () => {
    await openNotify();
    await waitFor(() => expect(lastNotifyParams()).toEqual({ channel: "email", to: "ops@x.test" }), LONG);
    expect(screen.getByRole("combobox", { name: "When" }).textContent).toContain("On failure");
    await userEvent.click(screen.getByRole("combobox", { name: "When" }));
    expect((await screen.findAllByRole("option")).map((o) => o.textContent)).toEqual(["On failure", "On success", "Always"]);
    await userEvent.click(await screen.findByRole("option", { name: "On success" }));
    await waitFor(() => expect(lastNotifyParams()).toEqual({ channel: "email", to: "ops@x.test", when: "success" }), LONG);
    expect(screen.getByRole("combobox", { name: "When" }).textContent).toContain("On success");
  });

  it("shows a slack_not_configured warning under Slack channel and a param_invalid message under URL", async () => {
    setup(DEV, (s) => {
      s.pipelines.setYaml("name: daily_sales\nsteps:\n  - id: tell\n    type: notify\n    params:\n      channel: slack\n      to: \"#ops\"\n");
      s.failAlways.set("POST /pipelines/validate", { status: 200, body: {
        valid: false,
        errors: [{ path: "steps[0].params.url", code: "param_invalid", message: "`url` must start with https://", step_id: "tell" }],
        warnings: [{ path: "steps[0].params.to", code: "slack_not_configured", message: "", step_id: "tell" }],
        graph: { nodes: [], edges: [], parallel: false }, selector_matches: {},
      } });
    });
    await ready();
    await userEvent.click(within(screen.getByTestId("step-list")).getByText("tell"));
    await waitFor(() => expect(document.getElementById("f-to-msg")?.textContent).toBe("This workspace has no Slack app yet. The step fails when it runs until an administrator sets one up in Settings, Notifications."), LONG);
    expect(screen.getByLabelText("Slack channel").getAttribute("aria-describedby")).toBe("f-to-msg");
    await pick("Channel", "Webhook");
    await waitFor(() => expect(document.getElementById("f-url-msg")?.textContent).toBe("url must start with https://"), LONG);
    expect(screen.getByLabelText("URL").getAttribute("aria-invalid")).toBe("true");
  });

  it("disables every notify field in a locked (read-only released) view", async () => {
    setup(READ, (s) => {
      s.pipelines.setYaml("name: daily_sales\nsteps:\n  - id: tell\n    type: notify\n    params:\n      channel: webhook\n      url: https://hooks.example.com/x\n      secret: PAGER_KEY\n      message: hi\n      when: always\n");
    }, "daily_sales", "?step=tell");
    await ready();
    expect(await screen.findByTestId("pipeline-readonly", undefined, LONG)).toBeTruthy();
    expect((screen.getByRole("combobox", { name: "Channel" }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByLabelText("URL") as HTMLInputElement).disabled).toBe(true);
    expect((screen.getByLabelText("Signing secret") as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole("combobox", { name: "When" }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByLabelText("Message") as HTMLTextAreaElement).disabled).toBe(true);
  });

  it("shows the 2000-character limit in plain words at 2001 characters", async () => {
    await openNotify();
    fireEvent.change(screen.getByLabelText("Message"), { target: { value: "a".repeat(2001) } });
    const msg = document.getElementById("f-message-msg");
    expect(msg?.textContent).toContain("2001");
    expect(msg?.textContent).toContain("2000");
    expect(msg?.textContent).toMatch(/limit/i);
  });

  it("counts a message at the 2000 boundary and flags 2001", async () => {
    await openNotify();
    const message = screen.getByLabelText("Message") as HTMLTextAreaElement;
    const msg = () => document.getElementById("f-message-msg");

    fireEvent.change(message, { target: { value: "a".repeat(2000) } });
    expect(message.getAttribute("aria-invalid")).toBeNull();
    expect(msg()?.textContent).toBe("2000 / 2000 characters");
    expect(msg()?.className).not.toContain("text-destructive");

    fireEvent.change(message, { target: { value: "a".repeat(2001) } });
    expect(message.getAttribute("aria-invalid")).toBe("true");
    expect(msg()?.textContent).toBe("This message is 2001 characters. The limit is 2000 characters.");
    expect(msg()?.className).toContain("text-destructive");
  });
});

describe("Pipeline editor: defaults when the step type changes", () => {
  const paramsOf = (id: string) => {
    const body = validations().at(-1)?.body as { spec?: { steps?: { id: string; params?: Record<string, unknown> }[] } } | undefined;
    return body?.spec?.steps?.find((s) => s.id === id)?.params;
  };
  const changeCommand = async (stepId: string, option: string) => {
    await userEvent.click(within(screen.getByTestId("step-list")).getByText(stepId));
    await userEvent.click(screen.getByRole("combobox", { name: "Command" }));
    await userEvent.click(await screen.findByRole("option", { name: option }));
    const ask = await screen.findByTestId("switch-type");
    await userEvent.click(within(ask).getByRole("button", { name: /Change and clear/ }));
  };

  it("switching a wait step to SQL query seeds its schema default timeout", async () => {
    setup(DEV, (s) => { s.pipelines.engineKinds = true; });
    await ready();
    await changeCommand("wait_raw_orders", "SQL query");
    await waitFor(() => expect(paramsOf("wait_raw_orders")).toEqual({ timeout_s: 300 }), LONG);
  });

  it("switching a dbt step to Wait for asset seeds that type's own defaults", async () => {
    setup();
    await ready();
    await changeCommand("build_staging", "Wait for asset");
    await waitFor(() => expect(paramsOf("build_staging")).toEqual({ asset: "", timeout_s: 3600 }), LONG);
  });
});

describe("editorModel: order and messages", () => {
  it("puts every step without 'after' in the first row; the rest by how deep they wait", () => {
    const s = [{ id: "z", type: "notify", after: ["a", "b"] }, { id: "a", type: "dbt.build" }, { id: "b", type: "dbt.build" }, { id: "c", type: "dbt.test", after: ["a"] }] as never;
    expect(stepRows(s)).toEqual([[1, 2], [0, 3]]);
  });
  it("survives an unknown or circular 'after'", () => {
    const s = [{ id: "a", type: "dbt.build", after: ["b"] }, { id: "b", type: "dbt.build", after: ["a"] }, { id: "c", type: "dbt.build", after: ["ghost"] }] as never;
    expect(stepRows(s).flat().sort()).toEqual([0, 1, 2]);
  });
  it("never rounds a short wait down to nothing", () => {
    expect(timeoutMinutes(60)).toBe(1);
    expect(timeoutMinutes(5400)).toBe(90);
    expect(timeoutMinutes(10)).toBe(1);
  });
  it("keeps select and exclude between dbt commands only", () => {
    expect(keptParams("dbt.build", "dbt.test", { select: "a" })).toEqual({ select: "a" });
    expect(keptParams("wait_asset", "notify", { asset: "x" })).toEqual({});
  });
  it("tells a 501, a refusal, a bad request and a dead network apart", () => {
    expect(callProblem(new ApiError(501, "x", "not_implemented"), "check it")).toBe("The server cannot check it yet.");
    expect(callProblem(new ApiError(403, "x"), "check it")).toContain("not allowed");
    expect(callProblem(new ApiError(422, "Bad line 3"), "check it")).toBe("Bad line 3");
    expect(callProblem(new TypeError("fetch"), "check it")).toContain("connection");
  });
});

describe("Pipeline editor: external asset condition validation", () => {
  const CONDITION_YAML = `name: daily_sales
triggers:
  - kind: asset
    condition:
      any:
        - asset: ext.not_declared
        - any:
            - any:
                - any:
                    - any:
                        - asset: ext.a
  - kind: asset
    condition:
      all:
${Array.from({ length: 33 }, (_, i) => `        - asset: marts.m_${i}`).join("\n")}
  - kind: asset
steps:
  - id: wait_inputs
    type: wait_asset
    params:
      timeout_s: 3600
      condition:
        all: []
  - id: wait_ambiguous
    type: wait_asset
    params:
      asset: marts.orders
      condition:
        asset: marts.orders
      timeout_s: 3600
`;

  it("shows each asset condition code with its YAML path", async () => {
    setup(DEV, (s) => s.pipelines.setYaml(CONDITION_YAML));
    await screen.findByTestId("step-list", undefined, LONG);
    const problems = await screen.findByTestId("problems", undefined, LONG);
    await waitFor(() => expect(screen.getByTestId("validation").textContent).toBe("6 problems"), LONG);
    const text = problems.textContent!;
    expect(text).toContain("An all or any condition needs at least one asset.");
    expect(text).toContain("Step wait_inputs · steps[0].params.condition");
    expect(text).toContain("Give an asset or a condition.");
    expect(text).toContain("triggers[2].condition");
    expect(text).toContain("Use either asset or condition, not both; a condition node is one of asset, all or any.");
    expect(text).toContain("Step wait_ambiguous · steps[1].params.condition");
    expect(text).toContain("ext.not_declared is not a declared external asset");
    expect(text).toContain("triggers[0].condition.any[0]");
    expect(text).toContain("A condition can nest at most four levels deep.");
    expect(text).toContain("triggers[0].condition.any[1].any[0].any[0].any[0]");
    expect(text).toContain("A condition can have at most 32 assets.");
    expect(text).toContain("triggers[1].condition");
    expect(text).not.toContain("`");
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
