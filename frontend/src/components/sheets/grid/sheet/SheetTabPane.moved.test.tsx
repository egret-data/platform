import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { FUNCTIONS } from "../../formula/fixtures";
import { MOVED_ON_RETRY_MS, SHEET_MOVED_ON_TEXT } from "./readRetry";
import { SheetTabPane } from "./SheetTabPane";
import type { SheetSnapshot } from "./types";

const api = vi.hoisted(() => ({ open: vi.fn(), read: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsOpenTab: api.open, sheetsReadCells: api.read }));

const snapshot: SheetSnapshot = {
  rows: 100,
  cols: 26,
  cells: [],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  merges: [],
  truncated: false,
};
const ok = { status: 200, data: { session: "s1", sheet: snapshot } };
/** A truncated snapshot: the rows it did not carry are read with `cells/read`. */
const truncated = { status: 200, data: { session: "s1", sheet: { ...snapshot, truncated: true } } };
const movedOn = () => new ApiError(409, "version conflict: the workbook changed since it was read", "version_conflict", { code: "version_conflict", details: { current_version: 9 } });

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  api.open.mockReset();
  api.read.mockReset().mockResolvedValue({ data: { cells: [] } });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function pane() {
  return render(
    <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite functions={FUNCTIONS} currentRev={() => 3} onRev={() => {}} />,
  );
}
const wait = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const canvas = (c: HTMLElement) => c.querySelector("canvas[data-testid='data-grid-canvas']");

describe("SheetTabPane: an open that meets a workbook which moved on", () => {
  it("a 409 once is retried quietly: no alert, no button, the grid comes", async () => {
    api.open.mockRejectedValueOnce(movedOn()).mockResolvedValue(ok);
    const { container } = pane();
    await wait(0);
    expect(screen.queryByRole("alert")).toBeNull();
    await wait(MOVED_ON_RETRY_MS[0]! + 50);
    expect(api.open).toHaveBeenCalledTimes(2);
    await vi.waitFor(() => expect(canvas(container)).not.toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("a 409 every time ends in one clear sentence and Try again, which opens it once more", async () => {
    api.open.mockRejectedValue(movedOn());
    const { container } = pane();
    await wait(10_000);
    expect(api.open).toHaveBeenCalledTimes(1 + MOVED_ON_RETRY_MS.length);
    expect(screen.getByRole("alert")).toHaveTextContent(SHEET_MOVED_ON_TEXT);
    expect(screen.queryByRole("alert")).not.toHaveTextContent("version conflict");
    api.open.mockReset().mockResolvedValue(ok);
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await vi.waitFor(() => expect(canvas(container)).not.toBeNull());
    expect(api.open).toHaveBeenCalledTimes(1);
  });

  it("another failure is not retried and keeps the old words and button", async () => {
    api.open.mockRejectedValue(new ApiError(500, "boom"));
    pane();
    await wait(10_000);
    expect(api.open).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alert")).toHaveTextContent("Failed to open this sheet tab.");
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });
});

describe("SheetTabPane: a row read that meets a workbook which moved on", () => {
  it("is retried quietly; if it keeps failing the banner says it in one sentence with Try again, and a typed cell draft stays", async () => {
    api.open.mockResolvedValue(truncated);
    api.read.mockRejectedValue(movedOn());
    const { container } = pane();
    const grid = await vi.waitFor(() => {
      const el = canvas(container);
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    // A cell draft is open while the rows are read.
    fireEvent.keyDown(grid, { key: "d", keyCode: 68 });
    const box = (await screen.findByRole("textbox", { name: "Formula" })) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "draft" } });
    await wait(10_000);
    const alert = screen.getAllByRole("alert").find(a => a.textContent?.includes(SHEET_MOVED_ON_TEXT));
    expect(alert).toBeDefined();
    expect(alert).not.toHaveTextContent("version conflict");
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
    expect((screen.getByRole("textbox", { name: "Formula" }) as HTMLTextAreaElement).value).toBe("draft");
    api.read.mockReset().mockResolvedValue({ data: { cells: [] } });
    await userEvent.setup({ advanceTimers: vi.advanceTimersByTime }).click(screen.getByRole("button", { name: "Try again" }));
    await wait(100);
    expect(screen.queryByText(SHEET_MOVED_ON_TEXT)).toBeNull();
    expect((screen.getByRole("textbox", { name: "Formula" }) as HTMLTextAreaElement).value).toBe("draft");
  });
});
