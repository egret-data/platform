import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

vi.mock("@/components/monaco/MonacoEditor", () => import("../../../__tests__/monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() } }));

import { DAG_FILE, options, passedCheck } from "./fakeTry";
import { LONG, openFile, renderStudio } from "./studio";

vi.setConfig({ testTimeout: 30000 });
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const button = () => screen.findByRole("button", { name: "Try on staging…" }, LONG);
const dialog = () => screen.findByRole("dialog", undefined, LONG);
const start = async () => within(await dialog()).findByRole("button", { name: "Start the try" }, LONG);
async function openDialog(setup?: Parameters<typeof renderStudio>[0]) {
  const fake = renderStudio(setup);
  await openFile(DAG_FILE);
  await userEvent.click(await button());
  return fake;
}

describe("Try on staging", () => {
  it("is offered for a DAG file only", async () => {
    renderStudio();
    await openFile(DAG_FILE);
    expect(await button()).toBeInTheDocument();
    await openFile("dags/notes.sql");
    expect(screen.queryByRole("button", { name: "Try on staging…" })).not.toBeInTheDocument();
  });

  it("is not offered without an environment to try on", async () => {
    renderStudio((f) => {
      f.tryEnvironment = null;
    });
    await openFile(DAG_FILE);
    expect(screen.queryByRole("button", { name: /^Try on/ })).not.toBeInTheDocument();
  });

  it("asks to commit and sync first, keeps the typed message, then checks the branch", async () => {
    const fake = await openDialog((f) => {
      f.inner.ahead = 0;
      f.inner.files.set("README.md", "changed");
    });
    const d = await dialog();
    expect(await within(d).findByText("Egret tries the pushed commit. Commit and sync your changes first.", undefined, LONG)).toBeInTheDocument();
    const field = within(d).getByRole("textbox", { name: "Commit message" });
    await userEvent.type(field, "try the report");
    expect(field).toHaveValue("try the report");
    expect(field).toHaveFocus();
    expect(fake.posts).toEqual([]);
    await userEvent.click(within(d).getByRole("button", { name: "Commit and sync" }));
    expect(await start()).toBeEnabled();
    expect(fake.posts).toEqual([{ path: "/dag-checks", body: { branch: "feat/daily-sales" } }]);
  });

  it("offers the push only after a failed push", async () => {
    await openDialog((f) => {
      f.inner.files.set("README.md", "changed");
      f.inner.pushError = "remote rejected";
    });
    const d = await dialog();
    await userEvent.type(await within(d).findByRole("textbox", { name: "Commit message" }, LONG), "x");
    await userEvent.click(within(d).getByRole("button", { name: "Commit and sync" }));
    expect(await within(d).findByRole("button", { name: "Push" }, LONG)).toBeInTheDocument();
    expect(within(d).queryByRole("textbox", { name: "Commit message" })).not.toBeInTheDocument();
    expect(within(d).getByRole("alert")).toHaveTextContent("Something went wrong on the server.");
  });

  it("shows the server's refusal on the protected branch, and checks nothing", async () => {
    const fake = await openDialog((f) => {
      f.inner.branch = "main";
      f.inner.files.set("README.md", "changed");
    });
    const d = await dialog();
    await userEvent.type(await within(d).findByRole("textbox", { name: "Commit message" }, LONG), "x");
    await userEvent.click(within(d).getByRole("button", { name: "Commit and sync" }));
    expect(await within(d).findByRole("alert", undefined, LONG)).toHaveTextContent(/default branch|protected/i);
    expect(fake.posts).toEqual([]);
  });

  it("says when the branch has a newer commit than the checked one", async () => {
    await openDialog((f) => {
      f.behind = 1;
    });
    await start();
    expect(await dialog()).toHaveTextContent("Your branch has a newer commit.");
  });

  it("says what a try does before it starts, and starts one", async () => {
    const fake = await openDialog((f) => {
      f.options = options({ scheduled_jobs: 2, active_runs: ["hourly_events"] });
    });
    await start();
    const d = await dialog();
    expect(d).toHaveTextContent("Try daily_sales on staging");
    expect(d).toHaveTextContent("feat/daily-sales");
    expect(d).toHaveTextContent("a41c9e2");
    expect(d).toHaveTextContent("Release r7");
    expect(d).toHaveTextContent("Staging tables only");
    expect(d).toHaveTextContent("Staging is shared. While you try, it runs your branch instead of r7, and its schedules are paused. Egret puts r7 back when the run ends.");
    expect(d).toHaveTextContent("Staging tables keep what this run writes. Putting r7 back does not undo it.");
    expect(d).toHaveTextContent("Every task really runs. send_report will send its email.");
    expect(d).toHaveTextContent("Its scheduled dbt jobs keep running and may write the same tables.");
    expect(d).toHaveTextContent("In progress now: hourly_events. These runs go on with r7.");
    await waitFor(() => expect(fake.optionReads).toContain("daily_sales"));
    fireEvent.click(await start());
    fireEvent.click(await start());
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument(), LONG);
    expect(fake.posts.filter((p) => p.path.endsWith("/tries"))).toEqual([{ path: "/environments/env-staging/tries", body: { dag_check_id: "chk-1", dag_id: "daily_sales", branch: "feat/daily-sales" } }]);
    // The console turns to the try that was just started.
    expect(screen.getByRole("tab", { name: "Try run" })).toHaveAttribute("aria-selected", "true");
  });

  it("without a release before, says staging is cleared and never names one", async () => {
    await openDialog((f) => {
      f.options = options({ release_now: null });
    });
    await start();
    const d = await dialog();
    expect(d).toHaveTextContent("No release");
    expect(d).toHaveTextContent("Egret clears staging when the run ends.");
    expect(d).toHaveTextContent("Staging tables keep what this run writes. Clearing staging does not undo it.");
    expect(d).not.toHaveTextContent("r7");
  });

  it("shows who holds staging instead of the button, with the way to the release", async () => {
    await openDialog((f) => {
      f.options = options({
        allowed: false,
        refusal: { code: "airflow_try_running", message: "another try is running on this environment", details: { try: { id: "t0", dag_id: "hourly_events", commit: "b".repeat(40), started_by: { id: "u2", display_name: "Minh Pham" }, since: "2027-01-02T03:00:00Z" } } },
      });
    });
    const d = await dialog();
    expect(await within(d).findByText("Another try is running on this environment.", undefined, LONG)).toBeInTheDocument();
    expect(d).toHaveTextContent("Minh Pham is trying hourly_events, started");
    expect(within(d).getByRole("link", { name: "Open the release page" })).toHaveAttribute("href", "/pipelines/acme/deploy/p1/releases/rel-7");
    expect(within(d).queryByRole("button", { name: "Start the try" })).not.toBeInTheDocument();
  });

  it("shows a refusal of the start the same way", async () => {
    await openDialog((f) => {
      f.refuse = { status: 409, body: { code: "airflow_dag_busy", error: "this DAG has a run in progress on this environment" } };
    });
    await userEvent.click(await start());
    const d = await dialog();
    expect(await within(d).findByText("This DAG has a run in progress on this environment.", undefined, LONG)).toBeInTheDocument();
    expect(within(d).queryByRole("button", { name: "Start the try" })).not.toBeInTheDocument();
  });

  it("lists every error of a failed check with file and line, as text", async () => {
    await openDialog((f) => {
      f.checks = [passedCheck({ state: "failed", dags: [], errors: [{ code: "import_error", file: DAG_FILE, line: 14, message: "<img src=x>\u0007 no module" }] })];
    });
    const d = await dialog();
    expect(await within(d).findByText("Staging was not touched.", undefined, LONG)).toBeInTheDocument();
    expect(d).toHaveTextContent("dags/daily_sales.py, line 14");
    expect(d).toHaveTextContent("<img src=x>");
    expect(d.querySelector("img")).toBeNull();
  });

  it("shows why a check could not run, with the log, and checks again", async () => {
    const fake = await openDialog((f) => {
      f.checks = [passedCheck({ state: "errored", reason: "archive_failed", log_tail: "dbt deps: 404", dags: [] })];
    });
    const d = await dialog();
    expect(await within(d).findByText("The files of this commit could not be packed for Airflow.", undefined, LONG)).toBeInTheDocument();
    expect(d).toHaveTextContent("dbt deps: 404");
    fake.checks = [passedCheck()];
    await userEvent.click(within(d).getByRole("button", { name: "Try again" }));
    expect(await start()).toBeEnabled();
    expect(fake.posts.filter((p) => p.path === "/dag-checks")).toHaveLength(2);
  });

  it("offers a choice when the file has two DAGs, and says when it has none", async () => {
    const two = passedCheck();
    two.dags.push({ ...two.dags[0], dag_id: "weekly_sales", tasks: [] });
    const fake = await openDialog((f) => {
      f.checks = [two];
    });
    await start();
    await userEvent.click(within(await dialog()).getByRole("radio", { name: "weekly_sales" }));
    expect(await dialog()).toHaveTextContent("Try weekly_sales on staging");
    await waitFor(() => expect(fake.optionReads).toContain("weekly_sales"));
    cleanup();
    await openDialog((f) => {
      f.checks = [passedCheck({ dags: [] })];
    });
    expect(await within(await dialog()).findByText("This file has no DAG.", undefined, LONG)).toBeInTheDocument();
  });

  it("stops reading the check when the dialog is closed", async () => {
    const fake = await openDialog((f) => {
      f.checks = [passedCheck({ state: "running", dags: [] })];
    });
    expect(await within(await dialog()).findByText("Checking your DAG files…", undefined, LONG)).toBeInTheDocument();
    await waitFor(() => expect(fake.checkReads).toBeGreaterThan(0), LONG);
    await userEvent.click(within(await dialog()).getByRole("button", { name: "Close" }));
    const reads = fake.checkReads;
    await new Promise((r) => setTimeout(r, 2500));
    expect(fake.checkReads).toBe(reads);
  });
});
