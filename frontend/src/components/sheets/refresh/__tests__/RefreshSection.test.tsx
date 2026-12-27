import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RefreshPolicy } from "@/api/generated/model";
import { FakeSheetsServer, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import { RefreshSection } from "../RefreshSection";
import { OWNER_ONLY_TEXT, REFRESH_RUNNING_TEXT, WHOLE_WORKBOOK_TEXT } from "../refreshText";

let server: FakeSheetsServer;
beforeEach(() => {
  server = new FakeSheetsServer();
});
afterEach(() => vi.unstubAllGlobals());

const NAMES = [{ key: "o1", name: "Orders" }, { key: "o2", name: "Items" }];
const DAILY = { cadence: "daily" as const, minute: 0, hour: 8, weekday: null, timezone: "Asia/Bangkok" };
const policy = (over: Partial<RefreshPolicy>) => { server.refreshPolicy = { ...server.refreshPolicy, ...over }; };

function show(canWrite = true) {
  server.installFetch(vi.stubGlobal);
  const on = { onRefreshed: vi.fn(), onReadAgain: vi.fn(), onSettings: vi.fn() };
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <RefreshSection ws={WS} id={WORKBOOK} canWrite={canWrite} tabs={NAMES} {...on} />
    </QueryClientProvider>,
  );
  return on;
}
const button = (name: string) => screen.findByRole("button", { name });

describe("the refresh of a workbook's tables", () => {
  it("on open: says so and that it is for every table; Refresh now reads again, without a run", async () => {
    const on = show();
    expect(await screen.findByText("Every time a tab opens")).toBeInTheDocument();
    expect(screen.getByText(WHOLE_WORKBOOK_TEXT)).toHaveTextContent("Applies to every table in this workbook");
    expect(screen.queryByText("Data as of")).not.toBeInTheDocument();
    await userEvent.click(await button("Refresh now"));
    expect(on.onReadAgain).toHaveBeenCalledTimes(1);
    expect(server.refreshRuns).toBe(0);
  });

  it("scheduled: the schedule and the next run are on the schedule's clock", async () => {
    policy({ mode: "scheduled", schedule: DAILY, point_at: "2026-12-26T01:00:00Z", next_run_at: "2026-12-27T01:00:00Z", status: { state: "ok", at: "2026-12-26T01:01:00Z", via: "schedule", tabs: [] } });
    const on = show();
    expect(await screen.findByText("Daily at 08:00 (Asia/Bangkok)")).toBeInTheDocument();
    expect(screen.getByText("2026-12-27 08:00 (Asia/Bangkok)")).toBeInTheDocument();
    expect(screen.getByText("Succeeded, 2026-12-26 01:01 UTC")).toBeInTheDocument();
    await userEvent.click(await button("Refresh settings…"));
    expect(on.onSettings).toHaveBeenCalledTimes(1);
  });

  it("a paused schedule says so and has no next run", async () => {
    policy({ mode: "scheduled", schedule: DAILY, enabled: false, next_run_at: "2026-12-27T01:00:00Z" });
    show();
    expect(await screen.findByText("Daily at 08:00 (Asia/Bangkok), paused")).toBeInTheDocument();
    expect(screen.queryByText("Next run")).not.toBeInTheDocument();
  });

  it("manual: Refresh now shows that it runs, then the result, and tells the screen once", async () => {
    policy({ mode: "manual", point_at: "2026-12-25T00:30:00Z" });
    let finish = () => {};
    server.delay = (method, path) => (method === "POST" && path.endsWith("/refresh/run") ? new Promise<void>(resolve => { finish = resolve; }) : null);
    const on = show();
    await userEvent.click(await button("Refresh now"));
    const running = await button("Refreshing…");
    expect(running).toHaveAttribute("aria-disabled", "true");
    // It keeps the focus, so Escape still reaches the pane; a second press starts nothing.
    expect(running).toHaveFocus();
    await userEvent.click(running);
    expect(screen.getByRole("status")).toHaveTextContent("Refreshing the data of every table…");
    expect(on.onRefreshed).not.toHaveBeenCalled();
    finish();
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Data refreshed."));
    expect(on.onRefreshed).toHaveBeenCalledTimes(1);
    expect(server.refreshRuns).toBe(1);
    expect(await screen.findByText("2026-12-26 02:30 UTC")).toBeInTheDocument();
    expect(on.onReadAgain).not.toHaveBeenCalled();
  });

  it("a run that failed names each table with its sentence, and nothing is opened again", async () => {
    const status = { state: "failed" as const, at: "2026-12-26T02:30:00Z", via: "run_now" as const, tabs: [{ key: "o2", code: "source_forbidden", message: "You cannot read sales.items." }] };
    policy({ mode: "manual" });
    server.refreshReply.run = { status: 200, body: status };
    const on = show();
    await screen.findByText("Manually");
    policy({ status });
    await userEvent.click(await button("Refresh now"));
    expect(await screen.findByRole("alert")).toHaveTextContent("The refresh failed. The workbook keeps the data it had.");
    expect(screen.getByRole("listitem")).toHaveTextContent("Items: You cannot read sales.items.");
    expect(on.onRefreshed).not.toHaveBeenCalled();
  });

  it("409: a run is on its way already", async () => {
    policy({ mode: "manual" });
    server.refreshReply.run = { status: 409, body: { error: "busy", code: "refresh_running" } };
    const on = show();
    await userEvent.click(await button("Refresh now"));
    expect(await screen.findByRole("alert")).toHaveTextContent(REFRESH_RUNNING_TEXT);
    expect(on.onRefreshed).not.toHaveBeenCalled();
  });

  it("an editor who is not the owner sees the schedule and why it is not theirs, and may still refresh", async () => {
    policy({ mode: "scheduled", schedule: DAILY, can_edit_schedule: false });
    show();
    expect(await screen.findByText("Daily at 08:00 (Asia/Bangkok)")).toBeInTheDocument();
    expect(screen.getByText(OWNER_ONLY_TEXT)).toBeInTheDocument();
    expect(await button("Refresh now")).toBeEnabled();
  });

  it("a viewer sees all of it and cannot run it; what is read on open they may read again", async () => {
    policy({ mode: "manual", point_at: "2026-12-25T00:30:00Z", can_edit_schedule: false });
    show(false);
    expect(await screen.findByText("2026-12-25 00:30 UTC")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Refresh now" })).not.toBeInTheDocument();
    expect(screen.queryByText(OWNER_ONLY_TEXT)).not.toBeInTheDocument();
    expect(await button("Refresh settings…")).toBeEnabled();
  });

  it("could not be loaded: says so, and Retry asks again", async () => {
    server.refreshReply.get = { status: 500, body: { error: "boom", code: "internal" } };
    show();
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    server.refreshReply = {};
    await userEvent.click(await button("Retry"));
    expect(await screen.findByText("Every time a tab opens")).toBeInTheDocument();
  });
});
