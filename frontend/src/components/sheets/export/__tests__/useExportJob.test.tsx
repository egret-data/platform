import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { ExportJob } from "@/api/generated/model";
import { ExportToast } from "../ExportToast";
import { useExportJobs, type ExportTarget } from "../useExportJob";

const api = vi.hoisted(() => ({
  sheetsStartExport: vi.fn(),
  sheetsGetExport: vi.fn(),
  sheetsCancelExport: vi.fn(),
}));
vi.mock("@/api/generated/sheets/sheets", async orig => ({ ...(await orig<object>()), ...api }));

const job = (over: Partial<ExportJob> = {}): ExportJob => ({
  id: "j1",
  state: "queued",
  format: "xlsx",
  rows_written: 0,
  truncated: false,
  file_name: "Sales - Orders.xlsx",
  bytes: null,
  error: null,
  created_at: "2026-12-24T00:00:00Z",
  expires_at: "2026-12-24T01:00:00Z",
  ...over,
});
const reply = (data: unknown, status = 200) => ({ status, data, headers: new Headers() });

const TARGET: ExportTarget = { tab: "t1", format: "xlsx", scope: "tab", selection: null, session: "s9" };

let download: ReturnType<typeof vi.fn<(url: string, fileName: string) => void>>;

function Host() {
  const jobs = useExportJobs("acme", "wb1", { download });
  return (
    <>
      <button type="button" onClick={() => jobs.start(TARGET)}>
        Start export
      </button>
      <ExportToast entries={jobs.entries} onCancel={jobs.cancel} onDismiss={jobs.dismiss} />
    </>
  );
}

/** Starts one export of TARGET, the way a menu item would. */
const start = () => screen.getByRole("button", { name: "Start export" }).click();

/** Lets the pending promise callbacks and the 1 s poll timer run. */
async function tick(ms = 1000) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: false });
  download = vi.fn();
  for (const fn of Object.values(api)) fn.mockReset();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("useExportJobs + ExportToast", () => {
  it("starts the job with the request, polls every second until done, then downloads the file exactly once", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job(), 202));
    api.sheetsGetExport
      .mockResolvedValueOnce(reply(job({ state: "running", rows_written: 10000 })))
      .mockResolvedValueOnce(reply(job({ state: "done", rows_written: 12345, bytes: 2048 })))
      .mockResolvedValue(reply(job({ state: "done", rows_written: 12345, bytes: 2048 })));
    render(<Host />);
    act(() => start());
    await tick(0);
    expect(api.sheetsStartExport).toHaveBeenCalledWith("acme", "wb1", "t1", { format: "xlsx", scope: "tab", selection: null, session: "s9" });
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Exporting Sales - Orders.xlsx");
    expect(api.sheetsGetExport).not.toHaveBeenCalled();
    await tick(999);
    expect(api.sheetsGetExport).not.toHaveBeenCalled();
    await tick(1);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(1);
    expect(api.sheetsGetExport).toHaveBeenCalledWith("acme", "wb1", "j1");
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("10,000 rows");
    await tick();
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(2);
    expect(download).toHaveBeenCalledTimes(1);
    expect(download).toHaveBeenCalledWith("/api/v1/ws/acme/sheets/wb1/exports/j1/file", "Sales - Orders.xlsx");
    // No more polls once done, and later renders never download again (the file is one-time: a second GET is 410).
    await tick(5000);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(2);
    expect(download).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Downloaded Sales - Orders.xlsx");
  });

  it("Cancel sends DELETE, says cancelled and stops polling", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job({ state: "running" }), 202));
    api.sheetsGetExport.mockResolvedValue(reply(job({ state: "running", rows_written: 20000 })));
    api.sheetsCancelExport.mockResolvedValue(reply(undefined, 204));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    const calls = api.sheetsGetExport.mock.calls.length;
    vi.useRealTimers();
    await userEvent.setup().click(screen.getByRole("button", { name: "Cancel export of Sales - Orders.xlsx" }));
    vi.useFakeTimers();
    await tick(0);
    expect(api.sheetsCancelExport).toHaveBeenCalledWith("acme", "wb1", "j1");
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Export cancelled");
    await tick(3000);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(calls);
    expect(download).not.toHaveBeenCalled();
  });

  it("a poll reply that lands after Cancel keeps the line cancelled and polls no more", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job({ state: "running" }), 202));
    let answer: (v: unknown) => void = () => undefined;
    api.sheetsGetExport.mockImplementationOnce(() => new Promise(resolve => (answer = resolve))).mockResolvedValue(reply(job({ state: "running" })));
    api.sheetsCancelExport.mockResolvedValue(reply(undefined, 204));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(1);
    vi.useRealTimers();
    await userEvent.setup().click(screen.getByRole("button", { name: "Cancel export of Sales - Orders.xlsx" }));
    vi.useFakeTimers();
    await act(async () => answer(reply(job({ state: "running", rows_written: 50 }))));
    await tick(0);
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Export cancelled");
    await tick(3000);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(1);
  });

  it("a second export never downloads the first file again", async () => {
    api.sheetsStartExport.mockResolvedValueOnce(reply(job(), 202)).mockResolvedValueOnce(reply(job({ id: "j2", file_name: "Plan.xlsx" }), 202));
    api.sheetsGetExport.mockImplementation((_ws: string, _id: string, id: string) =>
      Promise.resolve(reply(job({ id, state: "done", bytes: 1, file_name: id === "j1" ? "Sales - Orders.xlsx" : "Plan.xlsx" }))),
    );
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(download).toHaveBeenCalledTimes(1);
    act(() => start());
    await tick(0);
    await tick();
    expect(download).toHaveBeenCalledTimes(2);
    expect(download.mock.calls.map(c => c[0])).toEqual(["/api/v1/ws/acme/sheets/wb1/exports/j1/file", "/api/v1/ws/acme/sheets/wb1/exports/j2/file"]);
  });

  it("a poll reply saying done that lands after Cancel neither revives the line nor downloads", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job({ state: "running" }), 202));
    let answer: (v: unknown) => void = () => undefined;
    api.sheetsGetExport.mockImplementationOnce(() => new Promise(resolve => (answer = resolve))).mockResolvedValue(reply(job({ state: "done", bytes: 1 })));
    api.sheetsCancelExport.mockResolvedValue(reply(undefined, 204));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(1);
    vi.useRealTimers();
    await userEvent.setup().click(screen.getByRole("button", { name: "Cancel export of Sales - Orders.xlsx" }));
    vi.useFakeTimers();
    await act(async () => answer(reply(job({ state: "done", rows_written: 12345, bytes: 2048 }))));
    await tick(0);
    const toast = screen.getByRole("region", { name: "Downloads" });
    expect(toast).toHaveTextContent("Export cancelled");
    expect(toast).not.toHaveTextContent("Downloaded");
    await tick(3000);
    expect(download).not.toHaveBeenCalled();
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(1);
  });

  it("a second export started after the first finished polls only the new job and downloads only its file", async () => {
    api.sheetsStartExport.mockResolvedValueOnce(reply(job(), 202)).mockResolvedValueOnce(reply(job({ id: "j2", file_name: "Plan.xlsx" }), 202));
    api.sheetsGetExport.mockImplementation((_ws: string, _id: string, id: string) =>
      Promise.resolve(
        id === "j1"
          ? reply(job({ state: "done", bytes: 1 }))
          : reply(job({ id: "j2", file_name: "Plan.xlsx", state: api.sheetsGetExport.mock.calls.length < 3 ? "running" : "done", bytes: 1 })),
      ),
    );
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(download).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Downloaded Sales - Orders.xlsx");
    act(() => start());
    await tick(0);
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Exporting Plan.xlsx");
    await tick();
    expect(download).toHaveBeenCalledTimes(1);
    await tick();
    expect(download).toHaveBeenCalledTimes(2);
    expect(download.mock.calls[1]).toEqual(["/api/v1/ws/acme/sheets/wb1/exports/j2/file", "Plan.xlsx"]);
    // The finished first job is never read again, and nothing more is read once both are done.
    expect(api.sheetsGetExport.mock.calls.map(c => c[2])).toEqual(["j1", "j2", "j2"]);
    await tick(5000);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(3);
    expect(download).toHaveBeenCalledTimes(2);
    const toast = screen.getByRole("region", { name: "Downloads" });
    expect(toast).toHaveTextContent("Downloaded Sales - Orders.xlsx");
    expect(toast).toHaveTextContent("Downloaded Plan.xlsx");
  });

  it("a truncated export says the rows were capped", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job(), 202));
    api.sheetsGetExport.mockResolvedValue(reply(job({ state: "done", rows_written: 1000, truncated: true, bytes: 10 })));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(screen.getByRole("region", { name: "Downloads" })).toHaveTextContent("Only the first 1,000 rows were exported (workspace limit).");
  });

  it.each([
    [429, "too_many_exports", "You already have 2 downloads in progress. Wait for one to finish."],
    [403, "export_forbidden", "You can open this workbook but not download its data. Ask a workspace admin for export rights."],
  ])("a %i on start shows the server's sentence and polls nothing", async (status, code, sentence) => {
    api.sheetsStartExport.mockRejectedValue(new ApiError(status, sentence, code));
    render(<Host />);
    act(() => start());
    await tick(0);
    expect(screen.getByRole("alert")).toHaveTextContent(sentence);
    await tick(3000);
    expect(api.sheetsGetExport).not.toHaveBeenCalled();
  });

  it("a 410 while polling shows the server's sentence and stops", async () => {
    const gone = "This download has expired or was already used. Export again.";
    api.sheetsStartExport.mockResolvedValue(reply(job(), 202));
    api.sheetsGetExport.mockRejectedValue(new ApiError(410, gone, "export_gone"));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(screen.getByRole("alert")).toHaveTextContent(gone);
    await tick(3000);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(1);
    expect(download).not.toHaveBeenCalled();
  });

  it.each([
    ["export_timeout", "The export took more than 10 minutes. Add a filter or export fewer columns."],
    ["internal", "The export failed. Try again."],
  ])("a failed job with code %s shows the spec sentence, never the raw server text", async (code, sentence) => {
    api.sheetsStartExport.mockResolvedValue(reply(job(), 202));
    api.sheetsGetExport.mockResolvedValue(reply(job({ state: "failed", error: { code, message: "trino: query exceeded 600s at stage 3" } })));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    expect(screen.getByRole("alert")).toHaveTextContent(sentence);
    expect(screen.queryByText(/trino/)).toBeNull();
  });

  it("polling stops when the screen unmounts", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job(), 202));
    api.sheetsGetExport.mockResolvedValue(reply(job({ state: "running" })));
    const view = render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    const calls = api.sheetsGetExport.mock.calls.length;
    view.unmount();
    await tick(5000);
    expect(api.sheetsGetExport).toHaveBeenCalledTimes(calls);
  });

  it("Dismiss removes a finished entry", async () => {
    api.sheetsStartExport.mockResolvedValue(reply(job(), 202));
    api.sheetsGetExport.mockResolvedValue(reply(job({ state: "done", bytes: 1 })));
    render(<Host />);
    act(() => start());
    await tick(0);
    await tick();
    vi.useRealTimers();
    await userEvent.setup().click(screen.getByRole("button", { name: "Dismiss Sales - Orders.xlsx" }));
    expect(screen.queryByRole("region", { name: "Downloads" })).toBeNull();
  });

  it("what the file leaves out stays on screen after the download, two alike as two, until it is dismissed", async () => {
    const rules = "2 conditional formatting rules were left out of the file.";
    const pivot = "The pivot has no result in this file.";
    api.sheetsStartExport.mockResolvedValue(reply(job({ state: "done", warnings: [{ code: "rules_not_exported", message: rules, count: 2 }, { code: "pivot_without_result", message: pivot, count: null }, { code: "pivot_without_result", message: pivot, count: null }] }), 202));
    render(<Host />);
    act(() => start());
    await tick(0);
    expect(download).toHaveBeenCalledOnce();
    await tick(60_000);
    expect(screen.getByText(rules)).toBeInTheDocument();
    expect(screen.getAllByText(pivot)).toHaveLength(2);
    act(() => screen.getByRole("button", { name: "Dismiss Sales - Orders.xlsx" }).click());
    expect(screen.queryByText(rules)).toBeNull();
  });
});
