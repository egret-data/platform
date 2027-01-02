import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

vi.mock("@/components/monaco/MonacoEditor", () => import("../../../__tests__/monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() } }));

import { aTry, type FakeTry } from "./fakeTry";
import { LONG, renderStudio } from "./studio";

vi.setConfig({ testTimeout: 30000 });

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function openTab() {
  // The resize handles of the Studio take every pointer in jsdom (all boxes are at 0,0), so no userEvent here.
  fireEvent.mouseDown(await screen.findByRole("tab", { name: "Try run" }, LONG));
  return screen.findByRole("tabpanel", { name: "Try run" });
}
const show = async (setup: (fake: FakeTry) => void) => {
  const fake = renderStudio(setup);
  return { fake, panel: await openTab() };
};

describe("the Try run tab", () => {
  it("offers to read again when the first read of the tries fails", async () => {
    let broken = true;
    const { panel } = await show((f) => {
      f.tries = [aTry({ branch: "feat/other" })];
      const handle = f.handle.bind(f);
      f.handle = ((...args: Parameters<typeof handle>) =>
        broken && String(args[1]).includes("/tries?") ? { status: 403, body: { error: "not allowed here", code: "forbidden" } } : handle(...args)) as typeof f.handle;
    });
    const again = await within(panel).findByRole("button", { name: "Try again" }, LONG);
    broken = false;
    fireEvent.click(again);
    await waitFor(() => expect(within(panel).queryByRole("alert")).toBeNull(), LONG);
  });

  it("is not there without a try environment", async () => {
    renderStudio((f) => (f.tryEnvironment = null));
    await screen.findByRole("tab", { name: "Results" }, LONG);
    await screen.findByRole("tree", { name: "Project files" }, LONG);
    expect(screen.queryByRole("tab", { name: "Try run" })).toBeNull();
  });

  it("says that no try of this branch exists", async () => {
    const { panel, fake } = await show((f) => (f.tries = [aTry({ branch: "feat/other" })]));
    expect(await within(panel).findByText("No try of this branch yet.", undefined, LONG)).toBeInTheDocument();
    expect(fake.tryReads[0]).toBe("env-staging");
  });

  it("shows a colleague's running try with its lines and tasks", async () => {
    const { panel } = await show((f) => (f.tries = [aTry()]));
    expect(await within(panel).findByRole("heading", { name: "Trying a41c9e2 on staging" }, LONG)).toBeInTheDocument();
    expect(panel).toHaveTextContent("Started by Linh Tran");
    const lines = within(panel).getByRole("list", { name: "Progress of the try" });
    const titles = ["DAG files load", "Airflow loaded the branch", "Run the DAG once: 3 of 6 tasks done", "Put release r7 back"];
    within(lines).getAllByRole("listitem").forEach((li, i) => expect(li).toHaveTextContent(titles[i]!));
    expect(lines).toHaveTextContent("11s");
    const table = within(panel).getByRole("table", { name: "Tasks of daily_sales" });
    expect(within(table).getByRole("row", { name: /wait_for_orders/ })).toHaveTextContent("Done6s");
    expect(within(table).getByRole("row", { name: /fct_sales\.run/ })).toHaveTextContent("Running");
    expect(within(table).getByRole("row", { name: /send_report/ })).toHaveTextContent("Not started");
    expect(panel).not.toHaveTextContent("Staging is back");
  });

  it("reads again while the try runs and stops once it is done", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { panel, fake } = await show((f) => (f.tries = [aTry()]));
    await within(panel).findByRole("heading", { name: /Trying/ }, LONG);
    fake.tries = [aTry({ state: "done", outcome: "passed", viewer_can: { stop: false } })];
    await vi.advanceTimersByTimeAsync(5_100);
    expect(await within(panel).findByText("The run passed. Staging is back on r7.", undefined, LONG)).toBeInTheDocument();
    expect(within(panel).getByRole("heading", { name: "Tried a41c9e2 on staging" })).toBeInTheDocument();
    const reads = fake.tryReads.length;
    await vi.advanceTimersByTimeAsync(16_000);
    expect(fake.tryReads.length).toBe(reads);
  });

  it("asks before it stops, then shows Stopping without the button", async () => {
    const { panel, fake } = await show((f) => (f.tries = [aTry()]));
    await userEvent.click(await within(panel).findByRole("button", { name: "Stop and put r7 back" }, LONG));
    const ask = await screen.findByRole("alertdialog");
    expect(fake.posts).toHaveLength(0);
    await userEvent.click(within(ask).getByRole("button", { name: "Stop and put r7 back" }));
    await waitFor(() => expect(fake.posts.map((p) => p.path)).toEqual(["/tries/try-1/stop"]));
    expect(await within(panel).findByText("Stopping…")).toBeInTheDocument();
    expect(within(panel).queryByRole("button", { name: /Stop and/ })).toBeNull();
  });

  it("names the button after clearing without a release, and offers none without the right", async () => {
    const { panel } = await show((f) => (f.tries = [aTry({ release_before: null })]));
    expect(await within(panel).findByRole("button", { name: "Stop and clear staging" }, LONG)).toBeInTheDocument();
    cleanup();
    const other = await show((f) => (f.tries = [aTry({ viewer_can: { stop: false } })]));
    await within(other.panel).findByRole("heading", { name: /Trying/ }, LONG);
    expect(within(other.panel).queryByRole("button", { name: /Stop and/ })).toBeNull();
  });

  it("takes the question away when the try ends while it is open", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { panel, fake } = await show((f) => (f.tries = [aTry()]));
    await userEvent.click(await within(panel).findByRole("button", { name: "Stop and put r7 back" }, LONG));
    await screen.findByRole("alertdialog");
    fake.tries = [aTry({ state: "done", outcome: "passed", viewer_can: { stop: false } })];
    await vi.advanceTimersByTimeAsync(5_100);
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(fake.posts).toHaveLength(0);
  });

  it("shows the server's refusal of a stop", async () => {
    const { panel } = await show((f) => {
      f.tries = [aTry()];
      f.refuse = { status: 409, body: { code: "airflow_not_ready", error: "the try is already over" } };
    });
    await userEvent.click(await within(panel).findByRole("button", { name: "Stop and put r7 back" }, LONG));
    await userEvent.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Stop and put r7 back" }));
    expect(await within(panel).findByRole("alert")).toHaveTextContent("The try is already over.");
  });

  it("lists 300 tasks", async () => {
    const tasks = Array.from({ length: 300 }, (_, i) => ({ task_id: `task_${i}`, state: "queued" as const }));
    const { panel } = await show((f) => (f.tries = [aTry({ tasks })]));
    const table = await within(panel).findByRole("table", undefined, LONG);
    expect(within(table).getAllByRole("row")).toHaveLength(301);
  });
});
