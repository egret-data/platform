import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ServerWindowSource } from "../../grid/source/ServerWindowSource";
import { FakeSheetsServer, TAB, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import type { SheetSelection } from "../selection";
import { StatusBar } from "../StatusBar";
import { TOO_LARGE_TEXT, UNAVAILABLE_TEXT } from "../../sheetErrors";

afterEach(() => vi.unstubAllGlobals());

function setup(selection: SheetSelection | null, rowCount: number | null = 1000, server = new FakeSheetsServer()) {
  server.installFetch(vi.stubGlobal);
  const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: TAB, sleep: async () => {} });
  const onGoToRow = vi.fn();
  const props = {
    rowCount,
    summarize: source.summary.bind(source),
    onGoToRow,
  };
  const utils = render(<StatusBar selection={selection} {...props} />);
  const rerender = (next: SheetSelection | null) => utils.rerender(<StatusBar selection={next} {...props} />);
  return { server, source, onGoToRow, rerender };
}

describe("StatusBar", () => {
  it("says Counting rows while the count is pending and that the count is unavailable when it failed", () => {
    const base = { selection: null, summarize: vi.fn(), onGoToRow: vi.fn() };
    const { rerender } = render(<StatusBar {...base} rowCount={null} />);
    expect(screen.getByText("Counting rows…")).toBeTruthy();
    rerender(<StatusBar {...base} rowCount={null} countUnavailable />);
    expect(screen.getByText("Row count unavailable")).toBeTruthy();
    expect(screen.queryByText("Counting rows…")).toBeNull();
  });

  it("summarises a one-column range with /summary rows {from,to} and shows the decimals as the server sent them", async () => {
    const { server } = setup({ kind: "cells", column: "order_id", from: 10, to: 25 });

    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();
    expect(server.summaries).toHaveLength(1);
    expect(server.summaries[0]).toMatchObject({ column: "order_id", rows: { from: 10, to: 25 } });
    const bar = screen.getByRole("group", { name: "Selection summary" });
    expect(bar.textContent).toContain("Count15");
    expect(bar.textContent).toContain("Avg1234567890123456789.0125");
    expect(bar.textContent).toContain("Min0.10");
    expect(bar.textContent).toContain("Max12345678901234567890.10");
  });

  it("each figure carries its full value as a title, so a clipped Max can be read", async () => {
    setup({ kind: "column", column: "order_id" });
    const max = await screen.findByText("12345678901234567890.10");
    expect(max.closest("[title]")).toHaveAttribute("title", "Max 12345678901234567890.10");
    expect(screen.getByText("98765432109876543210.55").closest("[title]")).toHaveAttribute("title", "Sum 98765432109876543210.55");
  });

  it("a new source with the same column and rows never shows the old source's figures", async () => {
    const selection: SheetSelection = { kind: "cells", column: "order_id", from: 0, to: 5 };
    const first = vi.fn(async () => ({ count: 5, sum: "111.11", avg: null, min: null, max: null }));
    const utils = render(<StatusBar selection={selection} rowCount={1000} summarize={first} onGoToRow={() => {}} />);
    expect(await screen.findByText("111.11")).toBeTruthy();

    // The next session (a sort, a reload) answers later: until then the bar is waiting, not showing the old sum.
    let answer: (value: { count: number; sum: string; avg: null; min: null; max: null }) => void = () => {};
    const second = vi.fn(() => new Promise<{ count: number; sum: string; avg: null; min: null; max: null }>(resolve => { answer = resolve; }));
    utils.rerender(<StatusBar selection={{ ...selection }} rowCount={1000} summarize={second} onGoToRow={() => {}} />);

    expect(screen.queryByText("111.11")).toBeNull();
    expect(screen.getByText("Summarising…")).toBeTruthy();
    await vi.waitFor(() => expect(second).toHaveBeenCalledTimes(1));
    answer({ count: 5, sum: "222.22", avg: null, min: null, max: null });
    expect(await screen.findByText("222.22")).toBeTruthy();
  });

  it("summarises a whole column with rows `all`", async () => {
    const { server } = setup({ kind: "column", column: "order_id" }, 2_000_000);

    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();
    expect(server.summaries.map(s => s.rows)).toEqual(["all"]);
  });

  it("shows only the count for a text column", async () => {
    setup({ kind: "column", column: "status" });

    const bar = await screen.findByRole("group", { name: "Selection summary" });
    await vi.waitFor(() => expect(bar.textContent).toContain("Count1,000"));
    expect(bar.textContent).not.toMatch(/Sum|Avg/);
  });

  it("says a too-large range is too large without asking the server", async () => {
    const { server } = setup({ kind: "cells", column: "order_id", from: 0, to: 100_002 }, 1_000_000);

    expect(await screen.findByText("Selection too large to summarise")).toBeTruthy();
    await new Promise(r => setTimeout(r, 300));
    expect(server.summaries).toHaveLength(0);
  });

  it("shows a clear inline message on 400 unsupported_engine", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = () => ({ status: 400, body: { error: "count, summary and edge support Trino sources only", code: "unsupported_engine" } });
    setup({ kind: "column", column: "order_id" }, 1000, server);

    expect(await screen.findByText("Summaries are available for Trino sources only.")).toBeTruthy();
  });

  it("503 window_build_too_large says to add a filter, not the raw 503", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = () => ({ status: 503, body: { error: "internal error", code: "window_build_too_large" } });
    setup({ kind: "column", column: "order_id" }, 1000, server);

    expect(await screen.findByText(TOO_LARGE_TEXT)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("503 window_build_unavailable offers Retry, which asks again and shows the figures", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = call => (call === 1 ? { status: 503, body: { error: "internal error", code: "window_build_unavailable" } } : null);
    setup({ kind: "column", column: "order_id" }, 1000, server);

    expect(await screen.findByText(UNAVAILABLE_TEXT)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();
    expect(server.summaries).toHaveLength(2);
  });

  it("waits out a 202 then shows the figures", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = call => (call === 1 ? { status: 202, body: { building: true, progress: 0.3 }, headers: { "retry-after": "1" } } : null);
    setup({ kind: "cells", column: "order_id", from: 0, to: 50 }, 1000, server);

    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();
    expect(server.summaries).toHaveLength(2);
  });

  it("re-opens once on 410 and still shows the figures", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = call => (call === 1 ? { status: 410, body: { error: "expired", code: "session_expired" } } : null);
    setup({ kind: "column", column: "order_id" }, 1000, server);

    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();
    expect(server.opens).toBe(2);
  });

  it("shows nothing to summarise for a single cell and a hint for several columns", async () => {
    const { server, rerender } = setup({ kind: "cells", column: "order_id", from: 3, to: 4 });
    expect(screen.queryByText(/Count/)).toBeNull();
    rerender({ kind: "multi" });
    expect(screen.getByText("Select cells in one column to see a summary")).toBeTruthy();
    await new Promise(r => setTimeout(r, 300));
    expect(server.summaries).toHaveLength(0);
  });

  it("Go to row is named plainly and announces its Ctrl+G shortcut", async () => {
    const { onGoToRow } = setup(null);
    const button = screen.getByRole("button", { name: "Go to row" });
    expect(button).toHaveAttribute("aria-keyshortcuts", "Control+G");
    expect(button).toHaveTextContent(/Ctrl\+G/);
    await userEvent.click(button);
    expect(onGoToRow).toHaveBeenCalledTimes(1);
  });

  it("drops a stale reply: only the latest selection's figures show", async () => {
    const server = new FakeSheetsServer();
    server.onSummary = (_call, request) =>
      request.column === "order_id" ? null : { status: 200, body: { count: 7, sum: "1.5", avg: null, min: null, max: null } };
    const { rerender } = setup({ kind: "column", column: "order_id" }, 1000, server);
    rerender({ kind: "cells", column: "paid", from: 0, to: 7 });

    expect(await screen.findByText("1.5")).toBeTruthy();
    await new Promise(r => setTimeout(r, 300));
    expect(screen.queryByText("98765432109876543210.55")).toBeNull();
  });

  it("clears the previous figures while the next selection is being summarised", async () => {
    const server = new FakeSheetsServer();
    let release!: () => void;
    server.delay = (_method, path) =>
      path.endsWith("/summary") && server.summaries.length === 2 ? new Promise<void>(resolve => { release = resolve; }) : null;
    const { rerender } = setup({ kind: "column", column: "order_id" }, 1000, server);
    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();

    rerender({ kind: "cells", column: "order_id", from: 0, to: 5 });

    expect(screen.queryByText("98765432109876543210.55")).toBeNull();
    expect(await screen.findByText("Summarising…")).toBeTruthy();
    await vi.waitFor(() => expect(server.summaries).toHaveLength(2));
    release();
    expect(await screen.findByText("98765432109876543210.55")).toBeTruthy();
    expect(screen.getByRole("group", { name: "Selection summary" }).textContent).toContain("Count5");
  });

  it("shows the row count and opens Go to row", async () => {
    const { onGoToRow } = setup(null, 1_000_000);
    expect(screen.getByText("1,000,000 rows")).toBeTruthy();
    await userEvent.setup().click(screen.getByRole("button", { name: "Go to row" }));
    expect(onGoToRow).toHaveBeenCalledTimes(1);
  });
});

describe("StatusBar on a sheet tab and with the data-as-of stamp", () => {
  const stats = (over: Partial<{ count: number; numeric: number; sum: string; complete: boolean }> = {}) => ({ count: 3, numeric: 2, sum: "3", complete: true, ...over });
  const group = () => screen.getByRole("group", { name: "Selection summary" });

  it("2×2 of 1, 2, 'x', empty: Sum 3, Avg 1.5, Count 3", () => {
    render(<StatusBar kind="sheet" stats={stats()} />);
    expect(screen.getByTitle("Sum 3")).toBeInTheDocument();
    expect(screen.getByTitle("Avg 1.5")).toBeInTheDocument();
    expect(screen.getByTitle("Count 3")).toBeInTheDocument();
  });

  it("one numeric cell shows only Count 1", () => {
    render(<StatusBar kind="sheet" stats={stats({ count: 1, numeric: 1, sum: "5" })} />);
    expect(screen.getByTitle("Count 1")).toBeInTheDocument();
    expect(screen.queryByTitle(/^Sum/)).toBeNull();
    expect(screen.queryByTitle(/^Avg/)).toBeNull();
  });

  it("an incomplete selection says Count only and never shows a sum", () => {
    render(<StatusBar kind="sheet" stats={stats({ complete: false, count: 4, numeric: 4, sum: "10" })} />);
    expect(group()).toHaveTextContent("Count only");
    expect(screen.getByTitle("Count 4")).toBeInTheDocument();
    expect(screen.queryByTitle(/^Sum/)).toBeNull();
  });

  it("nothing selected or nothing in the cells shows no figures", () => {
    const { rerender } = render(<StatusBar kind="sheet" stats={null} />);
    expect(screen.queryByTitle(/^Count/)).toBeNull();
    rerender(<StatusBar kind="sheet" stats={stats({ count: 0, numeric: 0, sum: "0" })} />);
    expect(screen.queryByTitle(/^Count/)).toBeNull();
  });

  it("groups thousands, shows the sum exactly and rounds only the average to two decimals", () => {
    render(<StatusBar kind="sheet" stats={stats({ count: 2, numeric: 2, sum: "1234.5678" })} />);
    expect(screen.getByTitle("Sum 1,234.5678")).toBeInTheDocument();
    expect(screen.getByTitle("Avg 617.28")).toBeInTheDocument();
  });

  it("a sum of 400 digits is shown in exponent form, so it cannot blow the layout", () => {
    render(<StatusBar kind="sheet" stats={stats({ count: 2, numeric: 2, sum: `1${"0".repeat(400)}` })} />);
    expect(screen.getByTitle("Sum 1e+400")).toBeInTheDocument();
    expect(screen.getByTitle("Avg 5e+399")).toBeInTheDocument();
    expect(group().textContent!.length).toBeLessThan(80);
  });

  it("a 30-digit sum is still written out in full", () => {
    render(<StatusBar kind="sheet" stats={stats({ count: 2, numeric: 2, sum: "123456789012345678901234567890" })} />);
    expect(screen.getByTitle("Sum 123,456,789,012,345,678,901,234,567,890")).toBeInTheDocument();
  });

  it("shows 0.1 + 0.2 as 0.3 and a 20-digit sum with every digit", () => {
    const { rerender } = render(<StatusBar kind="sheet" stats={stats({ sum: "0.3" })} />);
    expect(screen.getByTitle("Sum 0.3")).toBeInTheDocument();
    expect(screen.getByTitle("Avg 0.15")).toBeInTheDocument();
    rerender(<StatusBar kind="sheet" stats={stats({ sum: "12345678901234567890.12" })} />);
    expect(screen.getByTitle("Sum 12,345,678,901,234,567,890.12")).toBeInTheDocument();
    expect(screen.getByTitle("Avg 6,172,839,450,617,283,945.06")).toBeInTheDocument();
  });

  it("a pivot or chart tab shows nothing on the left but still the as-of stamp", () => {
    render(<StatusBar kind="viz" asOf="2026-12-23T09:05:00Z" />);
    expect(screen.queryByRole("group", { name: "Selection summary" })).toBeNull();
    expect(screen.getAllByText(/Data as of 2026-12-23 09:05 UTC/)).toHaveLength(1);
    expect(document.body.textContent?.match(/Data as of/g)).toHaveLength(1);
  });

  it("no as-of stamp when the tab has none", () => {
    render(<StatusBar kind="sheet" stats={null} />);
    expect(screen.queryByText(/Data as of/)).toBeNull();
  });
});
