import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { ObjectHeader, SheetCell, SheetObject, SheetSnapshot } from "@/api/generated/model";
import type { ApplyOpsResponse, CellOp } from "../../../grid/sheet/types";
import { FUNCTIONS } from "../../../formula/fixtures";
import { planPaste } from "../../../grid/clipboard/pasteParse";
import { SheetTabPane, type SheetTabPaneProps } from "../../../grid/sheet/SheetTabPane";
import type { SheetCellSource } from "../../../grid/sheet/SheetCellSource";
import type { SheetOps } from "../../../grid/sheet/useSheetOps";
import { applied, failedView, gone, header, na, num, PENDING, PIVOT, placedCells, snap, view } from "./pivotFixtures";

const api = vi.hoisted(() => ({ open: vi.fn(), read: vi.fn(), run: vi.fn(), post: vi.fn() }));
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsOpenTab: api.open, sheetsReadCells: api.read, sheetsRunPivots: api.run }));
vi.mock("@/api/client", async load => ({ ...(await load<object>()), apiFetch: api.post }));

const READ_ONLY = "Pivot table (read-only)";
interface Opened { session?: string; cells?: SheetCell[]; headers?: ObjectHeader[]; pending?: boolean; sheet?: Partial<SheetSnapshot> }
const opened = ({ session = "s1", cells = placedCells(), headers = [header()], pending = false, sheet = {} }: Opened = {}) => ({ status: 200, data: { session, warnings: [], sheet: snap(cells, sheet), objects: headers, ...(pending ? { pivots_pending: true } : {}) } });
const ran = ({ cells = placedCells(), headers = [header()], pending = false, sheet = {} }: Opened = {}) => ({ status: 200, data: { sheet: snap(cells, sheet), objects: headers, ...(pending ? { pivots_pending: true } : {}) } });
const WAITING: Opened = { cells: [na(1, 1), na(9, 0, "=C3*3")], headers: [header(PENDING)], pending: true };

let rev = 3;
let ops: SheetOps | null = null;
let source: SheetCellSource | null = null;
let sent: CellOp[][] = [];
/** The answers `POST …/cells` gives, in order; a plain one when none is left. */
let replies: (Partial<ApplyOpsResponse> | Error)[] = [];
/** Runs held back: each `pivots/run` waits for the test. */
let runs: { answer: (r: unknown) => void; refuse: (e: unknown) => void; body: { session: string; pivots: string[] }; signal: AbortSignal }[] = [];

beforeEach(() => {
  rev = 3;
  ops = null;
  source = null;
  sent = [];
  replies = [];
  runs = [];
  window.sessionStorage.clear();
  api.open.mockReset().mockResolvedValue(opened());
  api.read.mockReset().mockResolvedValue({ data: { cells: [] } });
  api.run.mockReset().mockImplementation((_ws, _id, _tab, body, options) => new Promise((answer, refuse) => {
    options?.signal?.addEventListener("abort", () => refuse(new DOMException("aborted", "AbortError")));
    runs.push({ answer, refuse, body, signal: options?.signal });
  }));
  api.post.mockReset().mockImplementation(async (_path: string, init: { body: string }) => {
    sent.push((JSON.parse(init.body) as { ops: CellOp[] }).ops);
    const next = replies.shift() ?? {};
    if (next instanceof Error) throw next;
    rev += 1;
    return { json: async () => applied(rev, next) };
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
  // A real viewport: objects near it mount, and a press lands on the cell it is aimed at.
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
});
afterEach(async () => {
  await act(async () => void (await new Promise(r => setTimeout(r, 20))));
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});

const settle = (ms = 30) => act(async () => void (await new Promise(r => setTimeout(r, ms))));
const canvas = () => document.querySelector("canvas[data-testid='data-grid-canvas']") as HTMLElement;
const box = (id = "p1") => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`);
const pill = () => document.querySelector<HTMLElement>("[data-name='pivot-status']");
const notice = () => document.querySelector<HTMLElement>("[data-name='pivot-notice']");
const press = (key: string, more: object = {}) => fireEvent.keyDown(canvas(), { key, keyCode: key.length === 1 ? key.toUpperCase().charCodeAt(0) : key === "Enter" ? 13 : key === "Delete" ? 46 : key === "F2" ? 113 : 0, ...more });
const editor = () => screen.queryByRole("textbox", { name: "Formula" });

/** A press on a cell, `dx` pixels from its left edge. */
const click = (r: number, c: number, dx = 60) => act(async () => {
  const at = { clientX: 46 + c * 120 + dx, clientY: 24 + r * 21 + 10, button: 0, bubbles: true };
  for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) fireEvent(canvas(), new MouseEvent(type, at));
  await new Promise(r => setTimeout(r, 60));
});

const element = (more: Partial<SheetTabPaneProps> = {}) => (
  <MemoryRouter>
    <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={{ row: 2, col: 2 }} objects={[PIVOT] as SheetObject[]} workbookPivots currentRev={() => rev} onRev={r => { rev = r; }} onOps={o => { ops = o; }} onSource={s => { source = s; }} {...more} />
  </MemoryRouter>
);
async function mount(open: Opened = {}, more: Partial<SheetTabPaneProps> = {}) {
  api.open.mockResolvedValueOnce(opened(open));
  const utils = render(element(more));
  await vi.waitFor(() => expect(canvas()).not.toBeNull());
  await settle();
  return utils;
}
const land = async (i: number, reply: Opened = {}) => {
  await act(async () => runs[i]!.answer(ran(reply)));
  await settle();
};
const submit = async (list: CellOp[], reply?: Partial<ApplyOpsResponse>) => {
  if (reply !== undefined) replies.push(reply);
  await act(async () => void (await ops!.submit(list)));
  await settle();
};
const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });

describe("pivots of a sheet: open → pending → placed", () => {
  it("shows the sheet at once with Calculating… at the anchor, asks once for every pending pivot, then draws the answer", async () => {
    await mount(WAITING);
    expect(box()).toHaveTextContent("Calculating…");
    expect(pill()).toHaveTextContent(/calculating/i);
    expect(pill()).toHaveTextContent("#N/A");
    expect(runs.map(r => r.body)).toEqual([{ session: "s1", pivots: [] }]);
    await land(0, { cells: [...placedCells(), num(9, 0, "333", "=C3*3")] });
    expect(source!.display(2, 2)).toBe("111");
    expect(source!.display(9, 0)).toBe("333");
    expect(pill()).toBeNull();
    expect(box()?.textContent ?? "").not.toContain("Calculating");
    expect(runs).toHaveLength(1);
  });

  it("nothing pending: nothing is asked", async () => {
    await mount();
    expect(runs).toHaveLength(0);
    expect(pill()).toBeNull();
  });

  it("a pivot on another sheet that a formula here reads is asked for too, and the sheet says why it shows #N/A", async () => {
    await mount({ cells: [na(9, 0, "=Sheet2!C3")], headers: [], pending: true }, { objects: [] });
    expect(runs.map(r => r.body.pivots)).toEqual([[]]);
    expect(pill()).toHaveTextContent("#N/A");
    await land(0, { cells: [num(9, 0, "5", "=Sheet2!C3")], headers: [] });
    expect(pill()).toBeNull();
  });

  it("a second pending reply during the call starts no second one; the answer of before that edit is dropped and asked again", async () => {
    await mount(WAITING);
    await submit([set(20, 0, "x")], { pivots_pending: true, headers: [header(PENDING)], changed: [{ r: 20, c: 0, i: "x", v: { t: "s", v: "x" }, f: null, s: 0 }] });
    expect(runs).toHaveLength(1);
    await land(0, { cells: placedCells("999") });
    // the first answer was of the sheet without the edit: it must not take "x" off the screen
    expect(source!.display(20, 0)).toBe("x");
    expect(source!.display(2, 2)).not.toBe("999");
    expect(runs).toHaveLength(2);
    await land(1, { cells: [...placedCells("111"), { r: 20, c: 0, i: "x", v: { t: "s", v: "x" }, f: null, s: 0 }] });
    expect(source!.display(2, 2)).toBe("111");
    expect(source!.display(20, 0)).toBe("x");
    expect(runs).toHaveLength(2);
  });

  it("a pivot that stays pending after the call is not asked for again by itself: the screen says so, and Calculate again asks once more", async () => {
    await mount(WAITING);
    await land(0, WAITING);
    await settle(100);
    expect(runs).toHaveLength(1);
    expect(pill()).toHaveTextContent("not calculated yet");
    expect(box()).toHaveTextContent("Not calculated yet");
    await userEvent.click(within(pill()!).getByRole("button", { name: "Calculate again" }));
    expect(runs).toHaveLength(2);
    await land(1);
    expect(pill()).toBeNull();
  });

  it("a call that fails says so and offers Retry, never in the engine's words", async () => {
    await mount(WAITING);
    await act(async () => runs[0]!.refuse(new ApiError(503, "SELECT * FROM secret.orders WHERE 1=1", "engine_error")));
    await settle();
    expect(pill()).toHaveTextContent("#N/A");
    expect(document.body.textContent).not.toContain("secret.orders");
    await userEvent.click(within(pill()!).getByRole("button", { name: "Calculate again" }));
    expect(runs).toHaveLength(2);
  });

  it("an expired session opens the sheet again and calculates with the new one; a second in a row stops", async () => {
    await mount(WAITING);
    api.open.mockResolvedValueOnce(opened({ ...WAITING, session: "s2" }));
    await act(async () => runs[0]!.refuse(new ApiError(410, "expired", "session_expired")));
    await settle();
    expect(runs.map(r => r.body.session)).toEqual(["s1", "s2"]);
    await act(async () => runs[1]!.refuse(new ApiError(410, "expired", "session_expired")));
    await settle(100);
    expect(api.open).toHaveBeenCalledTimes(2);
    expect(runs).toHaveLength(2);
    expect(within(pill()!).getByRole("button", { name: "Calculate again" })).toBeInTheDocument();
  });

  it("leaving the sheet during the call cancels it", async () => {
    const { unmount } = await mount(WAITING);
    expect(runs[0]!.signal.aborted).toBe(false);
    unmount();
    expect(runs[0]!.signal.aborted).toBe(true);
  });

  it("the page rendered again asks for nothing", async () => {
    const { rerender } = await mount(WAITING);
    for (let i = 0; i < 5; i++) rerender(element({ tabNames: [`n${i}`] }));
    await settle();
    expect(runs).toHaveLength(1);
  });

  it("more than 50,000 cells: the rows past the answer are read by region", async () => {
    await mount({ ...WAITING, sheet: { rows: 5000 } });
    api.read.mockClear();
    await land(0, { sheet: { rows: 5000, truncated: true } });
    expect(api.read).toHaveBeenCalled();
    expect(api.read.mock.calls[0]![3]).toMatchObject({ session: "s1", range: { r0: 3 } });
  });

  it("the source is refreshed: the sheet is opened again and calculated with the new session, nothing of before stays", async () => {
    await mount();
    let answer!: (r: unknown) => void;
    api.open.mockReturnValueOnce(new Promise(res => { answer = res; }));
    act(() => void ops!.reopen());
    await settle();
    await act(async () => answer(opened({ ...WAITING, session: "s2" })));
    await settle();
    expect(source!.display(2, 2)).toBe("");
    expect(runs.map(r => r.body)).toEqual([{ session: "s2", pivots: [] }]);
  });
});

describe("pivots of a sheet: edits", () => {
  const PENDING_REPLY: Partial<ApplyOpsResponse> = { pivots_pending: true, headers: [header(PENDING)], changed: [na(1, 1), gone(1, 2), gone(2, 1), gone(2, 2), gone(3, 1), gone(3, 2)] };

  it("a pivot that an edit leaves pending keeps its cells, dimmed, until the run ends", async () => {
    await mount();
    await submit([set(20, 0, "x")], PENDING_REPLY);
    expect(source!.display(2, 2)).toBe("111");
    expect(box()!.querySelector("[data-name='pivot-dim']")).not.toBeNull();
    await land(0, { cells: placedCells("999") });
    expect(source!.display(2, 2)).toBe("999");
    expect(box()?.querySelector("[data-name='pivot-dim']") ?? null).toBeNull();
  });

  it.each([
    ["blocked", failedView("blocked", "This pivot needs B2:C4, but B3 is not empty. Clear those cells or move the pivot."), "This pivot needs B2:C4, but B3 is not empty."],
    ["error", failedView("error", "This pivot could not be calculated. Try again later.", "engine_error"), "This pivot could not be calculated."],
    ["source_forbidden", failedView("error", "You do not have read access to iceberg.sales.orders", "source_forbidden"), "You do not have access to iceberg.sales.orders"],
  ])("they go at once when the run ends in %s", async (_name, failed, sentence) => {
    await mount();
    await submit([set(20, 0, "x")], PENDING_REPLY);
    await land(0, { cells: [na(1, 1)], headers: [header(failed)] });
    expect(source!.display(2, 2)).toBe("");
    expect(source!.display(1, 1)).toBe("#N/A");
    expect(box()).toHaveTextContent(sentence);
  });

  it("they go too when the call itself fails", async () => {
    await mount();
    await submit([set(20, 0, "x")], PENDING_REPLY);
    await act(async () => runs[0]!.refuse(new ApiError(500, "boom")));
    await settle();
    expect(source!.display(2, 2)).toBe("");
  });

  it("undo while pending: the call goes on alone, its older answer is dropped, one more follows", async () => {
    await mount();
    await submit([set(20, 0, "x")], { ...PENDING_REPLY, inverse: [set(20, 0, "")] });
    expect(runs).toHaveLength(1);
    replies.push(PENDING_REPLY);
    await act(async () => void (await ops!.undo()));
    await settle();
    expect(runs).toHaveLength(1);
    await land(0, { cells: placedCells("999") });
    expect(source!.display(2, 2)).toBe("111");
    await land(1, { cells: placedCells("444") });
    expect(source!.display(2, 2)).toBe("444");
    expect(runs).toHaveLength(2);
  });

  it("the other editor changed something: the sheet is calculated again with this viewer's own session, once", async () => {
    await mount();
    api.read.mockResolvedValue({ data: { cells: [na(1, 1)] } });
    await act(async () => void (await source!.refreshVisible()));
    await settle();
    expect(runs.map(r => r.body)).toEqual([{ session: "s1", pivots: [] }]);
    await land(0, { cells: placedCells("888") });
    expect(source!.display(2, 2)).toBe("888");
    expect(runs).toHaveLength(1);
  });

  it("another change heard during that call: its answer is shown, then one more call brings the latest", async () => {
    await mount();
    await act(async () => void (await source!.refreshVisible()));
    await act(async () => void (await source!.refreshVisible()));
    await settle();
    expect(runs).toHaveLength(1);
    await land(0, { cells: placedCells("888") });
    expect(source!.display(2, 2)).toBe("888");
    expect(runs).toHaveLength(2);
    await land(1, { cells: placedCells("889") });
    expect(source!.display(2, 2)).toBe("889");
    expect(runs).toHaveLength(2);
  });

  it("a workbook without pivots asks for none when others edit", async () => {
    await mount({ cells: [], headers: [] }, { objects: [], workbookPivots: false });
    await act(async () => void (await source!.refreshVisible()));
    await settle();
    expect(runs).toHaveLength(0);
  });

  it("a copy from a pivot that the admin does not allow: the server's own sentence", async () => {
    await mount();
    const sentence = "Your admin does not allow pasting data-tab values into sheet tabs; use SUMIFS or XLOOKUP instead";
    replies.push(new ApiError(403, sentence, "paste_blocked"));
    await act(async () => void (await ops!.submit([{ op: "copy", src: { tab: "t1", range: { r0: 1, c0: 1, r1: 3, c1: 2 } }, dst: { r0: 20, c0: 0, r1: 22, c1: 1 }, mode: "all" }])));
    await settle();
    expect(document.querySelector("[data-name='sheet-paste-blocked']")).toHaveTextContent(sentence);
  });
});

describe("pivots of a sheet: cells that cannot be edited", () => {
  it("the formula bar says what the cell is and offers no box to type in", async () => {
    await mount();
    expect(document.querySelector("[data-name='sheet-formula-bar']")).toHaveTextContent(READ_ONLY);
    expect(screen.queryByRole("textbox", { name: "Formula bar" })).toBeNull();
  });

  it.each([
    ["a letter", () => press("a")],
    ["=", () => press("=")],
    ["Backspace", () => press("Backspace")],
    ["F2", () => press("F2")],
    ["Enter", () => press("Enter")],
    ["Delete", () => press("Delete")],
    ["Ctrl+D", () => press("d", { ctrlKey: true })],
  ])("%s changes nothing and says why", async (_name, act_) => {
    await mount();
    act_();
    await settle();
    expect(editor()).toBeNull();
    expect(sent).toEqual([]);
    expect(notice()).toHaveTextContent(READ_ONLY);
    expect(notice()).toHaveAttribute("aria-live", "polite");
  });

  const paste = async (text: string) => {
    canvas().focus();
    const event = Object.assign(new Event("paste", { bubbles: true, cancelable: true }), { clipboardData: { getData: (t: string) => (t === "text/plain" ? text : "") } });
    act(() => void window.dispatchEvent(event));
    await settle();
  };

  it("a paste whose cells would reach into it changes nothing and says why; beside it, it goes", async () => {
    await mount({}, { initialCell: { row: 0, col: 1 } });
    await paste("a\nb");
    expect(sent).toEqual([]);
    expect(notice()).toHaveTextContent(READ_ONLY);
    await paste("a");
    expect(sent).toHaveLength(1);
    expect(notice()).not.toHaveTextContent(READ_ONLY);
  });

  it("a reader is not told about keys that never did anything", async () => {
    await mount({}, { canWrite: false });
    press("a");
    await settle();
    expect(editor()).toBeNull();
    expect(notice()?.textContent ?? "").toBe("");
  });

  it("cells next to it are typed in as ever", async () => {
    await mount({}, { initialCell: { row: 4, col: 2 } });
    press("a");
    await userEvent.type(editor()!, "b{Enter}");
    await settle();
    expect(sent).toEqual([[set(4, 2, "ab")]]);
  });

  it("the anchor of a blocked pivot can be cleared (what blocks it may sit there), but not typed in", async () => {
    await mount({ cells: [], headers: [header(failedView("blocked", "This pivot needs B2:C4, but B2 is not empty. Clear those cells or move the pivot."))] }, { initialCell: { row: 1, col: 1 } });
    press("Delete");
    await settle();
    expect(sent).toHaveLength(1);
    press("a");
    expect(editor()).toBeNull();
  });

  it("a press on a pivot cell while a formula waits for a reference puts its address in, and a second press replaces it", async () => {
    await mount({}, { initialCell: { row: 6, col: 0 } });
    press("=");
    const input = editor()! as HTMLTextAreaElement;
    await click(2, 2);
    expect(input).toHaveValue("=C3");
    expect(input).toHaveFocus();
    await click(3, 2);
    expect(input).toHaveValue("=C4");
    expect(notice()?.textContent ?? "").toBe("");
    await userEvent.type(input, "*2{Enter}");
    await settle();
    expect(sent).toEqual([[set(6, 0, "=C4*2")]]);
  });
});

describe("a formula that waits for a reference", () => {
  it("a drag over cells gives the range from the cell first pressed, not from the one being edited", async () => {
    await mount({}, { initialCell: { row: 9, col: 1 } });
    press("=");
    const at = (r: number, c: number) => ({ clientX: 46 + c * 120 + 60, clientY: 24 + r * 21 + 10, button: 0, buttons: 1, bubbles: true });
    await act(async () => {
      for (const type of ["pointerdown", "mousedown"]) fireEvent(canvas(), new MouseEvent(type, at(2, 2)));
      await new Promise(r => setTimeout(r, 60));
    });
    await act(async () => {
      for (const type of ["pointermove", "mousemove"]) fireEvent(canvas(), new MouseEvent(type, at(3, 2)));
      await new Promise(r => setTimeout(r, 60));
      for (const type of ["pointerup", "mouseup"]) fireEvent(canvas(), new MouseEvent(type, at(3, 2)));
      await new Promise(r => setTimeout(r, 60));
    });
    expect(editor()).toHaveValue("=C3:C4");
  });
});

describe("pivots of a sheet: states", () => {
  it.each([
    ["empty", failedView("empty", null), "Add a field to Rows and one to Values to see the pivot."],
    ["blocked", failedView("blocked", "This pivot needs B2:C4, but B3 is not empty. Clear those cells or move the pivot."), "This pivot needs B2:C4, but B3 is not empty. Clear those cells or move the pivot."],
    ["too_many_cells", failedView("too_many_cells", "Too many cells; add a filter"), "Too many cells; add a filter"],
    ["error", failedView("error", "This pivot took more than 60 seconds. Add a filter or remove a field.", "viz_timeout"), "This pivot took more than 60 seconds. Add a filter or remove a field."],
  ])("%s", async (_name, failed, sentence) => {
    await mount({ cells: [], headers: [header(failed)] });
    expect(box()).toHaveTextContent(sentence);
  });

  it("the message can be put away to see the cells under it, and brought back", async () => {
    await mount({ cells: [], headers: [header(failedView("too_many_cells", "Too many cells; add a filter"))] });
    await userEvent.click(within(box()!).getByRole("button", { name: "Hide message" }));
    expect(box()).not.toHaveTextContent("Too many cells");
    await userEvent.click(within(box()!).getByRole("button", { name: "Show why the pivot is not shown" }));
    expect(box()).toHaveTextContent("Too many cells");
  });

  it("an error offers to calculate that pivot again; a source without access does not", async () => {
    const { unmount } = await mount({ cells: [], headers: [header(failedView("error", "This pivot could not be calculated. Try again later.", "engine_error"))] });
    await userEvent.click(within(box()!).getByRole("button", { name: "Calculate again" }));
    expect(runs.map(r => r.body.pivots)).toEqual([["p1"]]);
    unmount();
    await mount({ cells: [], headers: [header(failedView("error", "You do not have read access to orders", "source_forbidden"))] });
    expect(within(box()!).getByRole("link", { name: "Access requests" })).toBeInTheDocument();
    expect(within(box()!).queryByRole("button", { name: "Calculate again" })).toBeNull();
  });

  it("masked fields and warnings are said behind the pivot's note", async () => {
    await mount({ headers: [header(view({ masked_fields: ["salary"], warnings: ["Dates are grouped by month."] }))] });
    await userEvent.click(within(box()!).getByRole("button", { name: "Notes on this pivot" }));
    expect(screen.getByText("salary is masked for you, so totals use the masked values.")).toBeInTheDocument();
    expect(screen.getByText("Dates are grouped by month.")).toBeInTheDocument();
  });
});

describe("pivots of a sheet: groups", () => {
  const GROUPS = view({ toggles: [{ r: 1, c: 0, collapsed: false }, { r: 2, c: 0, collapsed: true }] });
  const toggle = (r: number): CellOp => ({ op: "pivot_toggle", id: "p1", at: { r, c: 0 } }) as CellOp;

  it("Enter on a group label opens or closes it; on a value it does not", async () => {
    await mount({ headers: [header(GROUPS)] }, { initialCell: { row: 2, col: 1 } });
    press("Enter");
    await settle();
    expect(sent).toEqual([[toggle(1)]]);
    expect(notice()?.textContent ?? "").toBe("");
  });

  it("a second press before the answer is not sent: its place is one of the picture before", async () => {
    await mount({ headers: [header(GROUPS)] }, { initialCell: { row: 2, col: 1 } });
    let answer!: (r: unknown) => void;
    api.post.mockImplementationOnce((_p: string, init: { body: string }) => { sent.push(JSON.parse(init.body).ops); return new Promise(res => { answer = res; }); });
    press("Enter");
    await settle();
    press("Enter");
    await settle();
    await act(async () => answer({ json: async () => applied(4, { headers: [header(GROUPS)] }) }));
    await settle();
    expect(sent).toHaveLength(1);
  });

  it("a click on the mark of a label does it, a click on the text only selects", async () => {
    await mount({ headers: [header(GROUPS)] }, { initialCell: { row: 6, col: 0 } });
    await click(2, 1, 60);
    expect(sent).toEqual([]);
    await click(2, 1, 8);
    expect(sent).toEqual([[toggle(1)]]);
    // a cell without a mark has nothing there
    await click(1, 1, 8);
    expect(sent).toHaveLength(1);
  });

  it("a reader can not, by key or by press", async () => {
    await mount({ headers: [header(GROUPS)] }, { canWrite: false, initialCell: { row: 2, col: 1 } });
    press("Enter");
    await click(3, 1, 8);
    await settle();
    expect(sent).toEqual([]);
  });

  it("the screen reader reads the values of the pivot's cells, which nobody typed", async () => {
    await mount({ headers: [header(GROUPS)] });
    await vi.waitFor(() => expect([...canvas().querySelectorAll('[role="gridcell"]')].map(c => c.textContent)).toEqual(expect.arrayContaining(["Region", "▾ North", "111", "▸ South", "222"])));
  });

  it("the screen reader hears whether the group is open", async () => {
    await mount({ headers: [header(GROUPS)] }, { initialCell: { row: 3, col: 1 } });
    await settle(200);
    expect(document.querySelector("[data-name='active-cell-live']")).toHaveTextContent("South, group closed");
  });
});

describe("pivots of a sheet: what a viewer may no longer see", () => {
  const SECRET = "987654321";
  const copy = async () => {
    canvas().focus();
    const data: Record<string, string> = {};
    const event = Object.assign(new Event("copy", { bubbles: true, cancelable: true }), { clipboardData: { setData: (t: string, v: string) => { data[t] = v; } } });
    act(() => void window.dispatchEvent(event));
    await settle();
    return data;
  };

  it("access to the workbook ends during the call: no cell stays on the page", async () => {
    await mount({ cells: placedCells(SECRET) });
    await submit([set(20, 0, "x")], { pivots_pending: true, headers: [header(PENDING)] });
    await act(async () => runs[0]!.refuse(new ApiError(403, "forbidden")));
    await settle();
    expect(canvas()).toBeNull();
    expect(document.body.innerHTML).not.toContain(SECRET);
    expect(screen.getByRole("alert")).toHaveTextContent("You no longer have access to this sheet.");
  });

  it("access ends at a re-open: no cell stays, hidden or not", async () => {
    await mount({ cells: placedCells(SECRET) });
    api.open.mockRejectedValueOnce(new ApiError(403, "forbidden"));
    act(() => void ops!.reopen());
    await settle();
    expect(canvas()).toBeNull();
    expect(document.body.innerHTML).not.toContain(SECRET);
  });

  it("a copy keeps no value in the page, and a text-only paste of it is still the server's copy with today's access", async () => {
    await mount({ cells: placedCells(SECRET) });
    const data = await copy();
    expect(data["text/plain"]).toBe(SECRET);
    const { copyMemory } = await import("../../../grid/clipboard/egretAttrs");
    expect(JSON.stringify(copyMemory())).not.toContain(SECRET);
    const plan = planPaste({ text: SECRET }, { target: { ws: "ws", workbook: "wb1" }, tab: "t1", selection: { r0: 30, c0: 0, r1: 30, c1: 0 }, valuesOnly: true, cut: null });
    expect(plan).toMatchObject({ kind: "ops", ops: [{ op: "copy", src: { tab: "t1" }, mode: "values" }] });
  });

  it("the kept draft of a copy that did not go out holds no value of the pivot", async () => {
    await mount({ cells: placedCells(SECRET) });
    await copy();
    replies.push(new ApiError(500, "boom"));
    const plan = planPaste({ text: SECRET }, { target: { ws: "ws", workbook: "wb1" }, tab: "t1", selection: { r0: 30, c0: 0, r1: 30, c1: 0 }, valuesOnly: false, cut: null });
    await act(async () => void (await ops!.submit(plan.kind === "ops" ? plan.ops : [])));
    await settle();
    expect(window.sessionStorage.length).toBeGreaterThan(0);
    expect(JSON.stringify({ ...window.sessionStorage })).not.toContain(SECRET);
  });
});
