import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { DbtChangeRequestDto, DbtCiRunDto, DbtDagCheck, DbtTry } from "@/api/generated/model";
import { ChecksPanel } from "../ChecksPanel";
import { aTry, passedCheck } from "../../studio/try/__tests__/fakeTry";

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const HEAD = "a41c9e2".padEnd(40, "0");
const cr = { number: 12, head_sha: HEAD, status: "open", ci: { run_id: "run-1" }, viewer_can: {} } as unknown as DbtChangeRequestDto;
const run = (dagCheckId: string | null) =>
  ({ id: "run-1", status: "passed", checks: [{ name: "dags-load", status: "passed", summary: "1 DAG file, no errors", dag_check_id: dagCheckId }] }) as unknown as DbtCiRunDto;

function show(opts: { check?: DbtDagCheck | 404; tries?: DbtTry[]; project?: { capabilities: { data_diff: boolean } }; dagCheckId?: string | null } = {}) {
  const calls: string[] = [];
  vi.stubGlobal("fetch", async (input: string) => {
    const url = String(input);
    calls.push(url);
    const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
    if (url.includes("/dag-checks/")) return opts.check === 404 ? json(404, { error: "not found" }) : json(200, opts.check ?? passedCheck());
    if (url.includes("/tries")) return json(200, { items: opts.tries ?? [] });
    if (opts.project && url.endsWith("/projects/p1")) return json(200, opts.project);
    if (url.includes("/log")) return new Response("dbt ls ok", { status: 200, headers: { "content-type": "text/plain" } });
    return json(404, { error: "not found" });
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <ChecksPanel ws="acme" projectId="p1" cr={cr} run={run(opts.dagCheckId === undefined ? "chk-1" : opts.dagCheckId)} />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return calls;
}

const openCheck = async () => {
  await userEvent.click(screen.getByRole("button", { name: "DAGs load" }));
};

describe("the DAGs load check of a pull request", () => {
  it("shows one block per DAG", async () => {
    show();
    await openCheck();
    const block = await screen.findByRole("group", { name: "daily_sales" });
    const value = (term: string) => within(block).getByText(term, { selector: "dt" }).nextElementSibling!.textContent;
    expect(value("File")).toBe("dags/daily_sales.py");
    expect(value("DAG")).toBe("daily_sales");
    expect(value("Tasks")).toBe("3, of them 1 from dbt");
    expect(value("Schedule")).toBe("Every day at 06:00");
    expect(value("Owner")).toBe("Linh Tran");
  });

  it("lists errors and warnings with file and line, as text", async () => {
    show({
      check: passedCheck({
        state: "failed",
        dags: [],
        errors: [{ code: "import_error" as never, file: "dags/a.py", line: 4, message: "<img src=x onerror=alert(1)>" }],
        warnings: [{ code: "slow" as never, file: "dags/b.py", message: "slow import" }],
      }),
    });
    await openCheck();
    expect(await screen.findByText("dags/a.py, line 4")).toBeInTheDocument();
    expect(screen.getByText("<img src=x onerror=alert(1)>")).toBeInTheDocument();
    expect(screen.getByText("dags/b.py")).toBeInTheDocument();
    expect(document.querySelector("img")).toBeNull();
  });

  it("shows 20 blocks until Show all", async () => {
    const one = passedCheck().dags[0]!;
    show({ check: passedCheck({ dags: Array.from({ length: 25 }, (_, i) => ({ ...one, dag_id: `dag_${i}` })) }) });
    await openCheck();
    await screen.findByRole("group", { name: "dag_0" });
    expect(screen.getAllByRole("group")).toHaveLength(20);
    await userEvent.click(screen.getByRole("button", { name: "Show all" }));
    expect(screen.getAllByRole("group")).toHaveLength(25);
  });

  it("says when the details are gone", async () => {
    show({ check: 404 });
    await openCheck();
    expect(await screen.findByText("The details of this check are no longer kept.")).toBeInTheDocument();
  });

  it("shows the log when there is no check id", async () => {
    const calls = show({ dagCheckId: null });
    await openCheck();
    expect(await screen.findByRole("textbox", { name: "DAGs load log" })).toHaveValue("dbt ls ok");
    expect(calls.some((c) => c.includes("/dag-checks/"))).toBe(false);
  });
});

describe("the last try of the head commit", () => {
  it("says who tried it and how it went, with a link to Studio", async () => {
    const calls = show({ tries: [aTry({ state: "done", outcome: "passed" })] });
    const line = await screen.findByTestId("last-try");
    expect(line).toHaveTextContent(/^Tried on staging by Linh Tran, .+: passed/);
    expect(within(line).getByRole("link", { name: "Open Studio" })).toHaveAttribute("href", "/pipelines/acme/projects/p1/studio");
    expect(calls.find((c) => c.includes("/tries"))).toMatch(new RegExp(`commit=${HEAD}&limit=1|limit=1&commit=${HEAD}`));
  });

  it("stands directly below the table of checks, above the data diff", async () => {
    show({ tries: [aTry({ state: "done", outcome: "passed" })], project: { capabilities: { data_diff: true } } });
    const line = await screen.findByTestId("last-try");
    const diff = await screen.findByTestId("data-diff");
    expect(screen.getByTestId("ci-checks").nextElementSibling).toBe(line);
    expect(line.nextElementSibling).toBe(diff);
  });

  it("says nothing without a try", async () => {
    const calls = show();
    await waitFor(() => expect(calls.some((c) => c.includes("/tries"))).toBe(true));
    expect(screen.queryByTestId("last-try")).toBeNull();
  });
});
