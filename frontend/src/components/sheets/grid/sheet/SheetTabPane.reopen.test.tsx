import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetTabPane } from "./SheetTabPane";
import type { CellOp, SheetSnapshot } from "./types";
import type { SheetOps } from "./useSheetOps";

/** A tab that is opened again (after a grant, a Reload, an expired session) while the person types: nothing typed may be lost. */
const api = vi.hoisted(() => ({ open: vi.fn(), read: vi.fn(), post: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsOpenTab: api.open, sheetsReadCells: api.read }));
vi.mock("@/api/client", async load => ({ ...(await load<object>()), apiFetch: api.post }));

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
const cell = (r: number, c: number, text: string) => ({ r, c, i: text, v: { t: "s" as const, v: text }, f: text, s: 0 });
const reply = (session: string, cells: SheetSnapshot["cells"] = []) => ({ status: 200, data: { session, sheet: { ...snapshot, cells } } });

let rev = 3;
let layoutRev = 1;
let ops: SheetOps | null = null;
let sent: { session: string; ops: CellOp[] }[] = [];

beforeEach(() => {
  rev = 3;
  layoutRev = 1;
  ops = null;
  sent = [];
  window.sessionStorage.clear();
  api.open.mockReset().mockResolvedValueOnce(reply("s1"));
  api.read.mockReset().mockResolvedValue({ data: { cells: [] } });
  api.post.mockReset().mockImplementation(async (_path: string, init: { body: string }) => {
    const body = JSON.parse(init.body) as { session: string; ops: CellOp[] };
    sent.push(body);
    rev += 1;
    const changed = body.ops.flatMap(op => (op.op === "set" ? [cell(op.r, op.c, op.input)] : []));
    return { json: async () => ({ rev, version: rev, changed, styles: [], inverse: [], rows: 100, cols: 26, reload: false }) };
  });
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
afterEach(() => vi.unstubAllGlobals());

const settle = () => act(async () => void (await new Promise(r => setTimeout(r, 30))));
const grid = () => document.querySelector("canvas[data-testid='data-grid-canvas']") as HTMLElement;
const editor = () => screen.queryByRole("textbox", { name: "Formula" }) as HTMLTextAreaElement | null;
const key = (el: Element, k: string, more: object = {}) => fireEvent.keyDown(el, { key: k, keyCode: k.length === 1 ? k.toUpperCase().charCodeAt(0) : k === "Enter" ? 13 : k === "Tab" ? 9 : 0, ...more });
/** Types the rest of a word into the open editor. */
const typeOn = (text: string) => fireEvent.change(editor()!, { target: { value: text } });

/** Mounts the pane, then asks for a re-open whose answer the test holds back; `land` lets it in. */
async function reopening(cell0 = { row: 1, col: 1 }, before?: () => void) {
  render(
    <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={cell0} currentRev={() => rev} layoutRev={() => layoutRev} onRev={r => { rev = r; }} onOps={o => { ops = o; }} />,
  );
  await vi.waitFor(() => expect(grid()).not.toBeNull());
  before?.();
  let answer!: (r: unknown) => void;
  let refuse!: (e: unknown) => void;
  api.open.mockReturnValueOnce(new Promise((res, rej) => { answer = res; refuse = rej; }));
  act(() => ops!.reload());
  await settle();
  expect(api.open).toHaveBeenCalledTimes(2);
  return {
    land: async (cells: SheetSnapshot["cells"] = []) => {
      await act(async () => answer(reply("s2", cells)));
      await settle();
    },
    fail: async (error: unknown) => {
      await act(async () => refuse(error));
      await settle();
    },
  };
}

describe("SheetTabPane: typing while the tab is opened again", () => {
  it("the first key opens the editor and the draft goes on over the re-open: same text, same caret, still focused", async () => {
    const open = await reopening();
    key(grid(), "f");
    typeOn("fro");
    editor()!.setSelectionRange(1, 1);
    fireEvent.select(editor()!);
    await open.land([cell(4, 4, "theirs")]);
    expect(editor()?.value).toBe("fro");
    expect(editor()?.selectionStart).toBe(1);
    expect(document.activeElement).toBe(editor());
    typeOn("from B");
    key(editor()!, "Enter");
    await settle();
    expect(sent).toEqual([{ session: "s2", ops: [{ op: "set", r: 1, c: 1, input: "from B" }] }]);
  });

  it("a draft opened before the re-open starts is kept", async () => {
    const open = await reopening(undefined, () => {
      key(grid(), "d");
      typeOn("draft");
    });
    expect(editor()?.value).toBe("draft");
    await open.land();
    expect(editor()?.value).toBe("draft");
  });

  it("a whole word with Enter, then another with Tab: both wait for the new session and are sent once, in order; the cursor is where the keys left it", async () => {
    const open = await reopening();
    key(grid(), "o");
    typeOn("one");
    key(editor()!, "Enter");
    key(grid(), "t");
    typeOn("two");
    key(editor()!, "Tab");
    await settle();
    expect(sent, "nothing goes out on the old session").toEqual([]);
    await open.land([cell(9, 0, "theirs")]);
    expect(sent.map(s => [s.session, s.ops])).toEqual([
      ["s2", [{ op: "set", r: 1, c: 1, input: "one" }]],
      ["s2", [{ op: "set", r: 2, c: 1, input: "two" }]],
    ]);
    expect((screen.getByRole("textbox", { name: "Name box" }) as HTMLInputElement).value).toBe("C3");
  });

  it("a paste in the window is sent after it", async () => {
    const open = await reopening();
    grid().focus();
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.assign(event, { clipboardData: { getData: (t: string) => (t === "text/plain" ? "a\tb" : "") } });
    act(() => void window.dispatchEvent(event));
    await open.land();
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ session: "s2", ops: [{ op: "set_range", r: 1, c: 1, inputs: [["a", "b"]] }] });
  });

  it("a fill (Ctrl+D) in the window is sent after it", async () => {
    const open = await reopening({ row: 2, col: 1 });
    key(grid(), "d", { ctrlKey: true });
    await open.land();
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ session: "s2", ops: [{ op: "fill" }] });
  });

  it("text typed in the formula bar is kept, also when the cell under it changed", async () => {
    const open = await reopening();
    const bar = screen.getByRole("textbox", { name: "Formula bar" }) as HTMLTextAreaElement;
    fireEvent.change(bar, { target: { value: "in the bar" } });
    await open.land([cell(1, 1, "theirs")]);
    const after = screen.getByRole("textbox", { name: "Formula bar" }) as HTMLTextAreaElement;
    expect(after.value).toBe("in the bar");
    key(after, "Enter");
    await settle();
    expect(sent).toEqual([{ session: "s2", ops: [{ op: "set", r: 1, c: 1, input: "in the bar" }] }]);
  });

  it("the open fails: the draft and the typed cells wait behind the message, and Retry brings them back", async () => {
    const open = await reopening();
    key(grid(), "o");
    typeOn("one");
    key(editor()!, "Enter");
    key(grid(), "d");
    typeOn("draft");
    await open.fail(new ApiError(500, "boom"));
    expect(screen.getByText("Failed to open this sheet tab.")).toBeInTheDocument();
    expect(sent).toEqual([]);
    api.open.mockResolvedValueOnce(reply("s3"));
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await settle();
    expect(screen.queryByText("Failed to open this sheet tab.")).toBeNull();
    expect(editor()?.value).toBe("draft");
    expect(sent).toEqual([{ session: "s3", ops: [{ op: "set", r: 1, c: 1, input: "one" }] }]);
  });
});

describe("SheetTabPane: rows or columns moved under what was typed", () => {
  it("a cell committed in the window is listed, never sent to what is another cell now", async () => {
    const open = await reopening();
    key(grid(), "o");
    typeOn("one");
    key(editor()!, "Enter");
    layoutRev = 4;
    rev = 4;
    await open.land();
    expect(sent).toEqual([]);
    const list = screen.getByRole("region", { name: "Unsaved changes" });
    expect(list).toHaveTextContent("B2: one");
    expect(list).toHaveTextContent("Rows, columns, tabs or objects changed since you typed this");
    // what is typed from now on is about the sheet on screen, and goes out
    key(grid(), "n");
    typeOn("new");
    key(editor()!, "Enter");
    await settle();
    expect(sent.map(s => s.ops)).toEqual([[{ op: "set", r: 2, c: 1, input: "new" }]]);
  });

  it("my own document save that moved the layout (a tab added) does not count: what is typed in the window is sent", async () => {
    render(
      <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={{ row: 1, col: 1 }} currentRev={() => rev} layoutRev={() => layoutRev} onRev={() => {}} onOps={o => { ops = o; }} />,
    );
    await vi.waitFor(() => expect(grid()).not.toBeNull());
    rev = 4;
    layoutRev = 4;
    ops!.noteSave();
    expect(ops!.layoutMoved()).toBe(false);
    let answer!: (r: unknown) => void;
    api.open.mockReturnValueOnce(new Promise(res => { answer = res; }));
    act(() => void ops!.reopen());
    key(grid(), "o");
    key(editor()!, "Enter");
    await act(async () => answer(reply("s2")));
    await settle();
    expect(sent.map(s => s.session)).toEqual(["s2"]);
  });

  it("an open draft stays whole in the editor and is listed when it is committed", async () => {
    const open = await reopening();
    key(grid(), "f");
    layoutRev = 4;
    rev = 4;
    await open.land();
    typeOn("four");
    key(editor()!, "Enter");
    await settle();
    expect(sent).toEqual([]);
    expect(screen.getByRole("region", { name: "Unsaved changes" })).toHaveTextContent("B2: four");
  });
});
