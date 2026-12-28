import { describe, expect, it, vi } from "vitest";
import type { SheetCell } from "@/api/generated/model";
import { SheetCellSource } from "../../../grid/sheet/SheetCellSource";
import { applied, failedView, gone, header, na, num, PENDING, PIVOT, placedCells, snap, text, view } from "./pivotFixtures";

const make = (cells: SheetCell[] = placedCells(), headers = [header()], readCells?: ConstructorParameters<typeof SheetCellSource>[1]["readCells"]) => new SheetCellSource(snap(cells), { tab: "t1", headers, readCells });
/** What the server lists as changed when the pivot is no longer calculated: the anchor is #N/A, the rest is empty. */
const emptied = [na(1, 1), gone(1, 2), gone(2, 1), gone(2, 2), gone(3, 1), gone(3, 2)];

describe("SheetCellSource: pivot cells of one viewer", () => {
  it("knows which cells belong to a pivot", () => {
    const s = make();
    expect(s.pivotAt(1, 1)?.id).toBe("p1");
    expect(s.pivotAt(3, 2)?.id).toBe("p1");
    expect(s.pivotAt(0, 1)).toBeUndefined();
    expect(s.pivotAt(4, 1)).toBeUndefined();
    expect(s.pivotAt(3, 3)).toBeUndefined();
  });

  it("a server that knows no pivots gives none", () => {
    expect(make([], [{ ...header(), pivot: undefined }]).pivotAt(1, 1)).toBeUndefined();
  });

  it("an edit that leaves it pending keeps the old cells and their size; a cell outside follows the reply", () => {
    const s = make([...placedCells(), num(9, 0, "333", "=C3*3")]);
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: [...emptied, na(9, 0, "=C3*3")] }));
    expect(s.display(1, 1)).toBe("Region");
    expect(s.display(2, 2)).toBe("111");
    expect(s.display(9, 0)).toBe("#N/A");
    expect(s.pivotAt(3, 2)).toMatchObject({ id: "p1", held: true, range: { r0: 1, c0: 1, r1: 3, c1: 2 }, view: { state: "pending" } });
  });

  it("kept cells count in the selection's figures and in the edges of the data, as they show", () => {
    const s = make();
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: emptied }));
    expect(s.selectionStats({ r0: 1, c0: 2, r1: 3, c1: 2 })).toMatchObject({ count: 3, numeric: 2, sum: "333" });
    expect(s.selectionStats({ r0: 0, c0: 0, r1: 99, c1: 25 })).toMatchObject({ count: 6, sum: "333" });
    expect(s.edgeGrid().last).toEqual({ row: 3, col: 2 });
    expect(s.loadedTexts(1).map(t => t.text).sort()).toEqual(["North", "Region", "South"]);
  });

  it("rows inserted above move the kept cells with the anchor", () => {
    const s = make();
    s.merge(applied(4, { headers: [header(PENDING, { r: 3, c: 1 })], pivots_pending: true, changed: [gone(1, 1), gone(1, 2), gone(2, 1), gone(2, 2), gone(3, 2), na(3, 1)] }));
    expect(s.display(1, 1)).toBe("");
    expect(s.display(3, 1)).toBe("Region");
    expect(s.display(4, 2)).toBe("111");
    // a second pending reply moves them on, it does not take the empty cells for the old ones
    s.merge(applied(5, { headers: [header(PENDING, { r: 4, c: 1 })], pivots_pending: true }));
    expect(s.display(5, 2)).toBe("111");
  });

  it.each([
    ["error", failedView("error", "This pivot could not be calculated. Try again later.", "engine_error")],
    ["source_forbidden", failedView("error", "You do not have read access to orders", "source_forbidden")],
    ["blocked", failedView("blocked", "This pivot needs B2:C4, but B3 is not empty. Clear those cells or move the pivot.")],
    ["too_many_cells", failedView("too_many_cells", "Too many cells; add a filter")],
    ["empty", failedView("empty", null)],
  ])("the old cells go at once on %s, and what the server said meanwhile is what shows", (_name, failed) => {
    const s = make();
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: emptied }));
    s.merge(applied(5, { headers: [header(failed)] }));
    expect([...Array(3).keys()].flatMap(r => [s.display(1 + r, 1), s.display(1 + r, 2)])).toEqual(["#N/A", "", "", "", "", ""]);
    expect(s.pivotAt(2, 2)).toBeUndefined();
    expect(s.pivotAt(1, 1)?.view.state).toBe(failed.state);
  });

  it("a deleted pivot lets its cells go, although the reply has no headers then", () => {
    const s = make();
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: emptied }));
    s.merge(applied(5, { objects: [{ tab: "t1", objects: [] }], changed: [gone(1, 1)] }));
    expect(s.display(2, 2)).toBe("");
    expect(s.pivotAt(1, 1)).toBeUndefined();
  });

  it("a session opened again keeps nothing of the one before", () => {
    const s = make();
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: emptied }));
    s.replace(snap([na(1, 1)]), [header(PENDING)]);
    expect(s.display(2, 2)).toBe("");
    expect(s.display(1, 1)).toBe("#N/A");
    expect(s.pivotAt(2, 2)).toBeUndefined();
  });

  it("a read of the session before that lands after the new open changes nothing", async () => {
    let answer!: (cells: SheetCell[]) => void;
    const readCells = vi.fn(() => new Promise<SheetCell[]>(res => { answer = res; }));
    const s = new SheetCellSource(snap([], { truncated: true }), { tab: "t1", headers: [header()], readCells });
    const read = s.ensure(0, 50);
    s.replace(snap([na(1, 1)]), [header(PENDING)]);
    answer(placedCells());
    await read;
    expect(s.display(2, 2)).toBe("");
  });

  it("the live view's read of the session before is dropped the same way", async () => {
    let answer!: (cells: SheetCell[]) => void;
    const readCells = vi.fn(() => new Promise<SheetCell[]>(res => { answer = res; }));
    const s = make(placedCells(), [header()], readCells);
    await s.ensure(0, 50);
    const read = s.refreshVisible();
    s.replace(snap([na(1, 1)]), [header(PENDING)]);
    answer(placedCells());
    await read;
    expect(s.display(2, 2)).toBe("");
  });

  it("the sheet after a run takes the place of everything but what is typed and not answered yet", () => {
    const s = make([na(1, 1)], [header(PENDING)]);
    s.setPending([{ r: 9, c: 9, input: "typed" }]);
    s.placeRun(snap(placedCells("777")), [header()]);
    expect(s.display(2, 2)).toBe("777");
    expect(s.display(9, 9)).toBe("typed");
    expect(s.pivotAt(3, 2)?.held).toBe(false);
  });

  it("group labels are found by their place in the pivot, and stay drawn while it is dimmed", () => {
    const s = make(placedCells(), [header(view({ toggles: [{ r: 1, c: 0, collapsed: false }, { r: 2, c: 0, collapsed: true }] }))]);
    expect(s.toggleAt(2, 1)).toEqual({ id: "p1", at: { r: 1, c: 0 }, collapsed: false });
    expect(s.toggleAt(3, 1)).toMatchObject({ collapsed: true });
    expect(s.toggleAt(1, 1)).toBeUndefined();
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: emptied }));
    expect(s.toggleAt(3, 1)).toMatchObject({ collapsed: true });
  });

  it("a column is fitted to its group labels with their mark, which is drawn before them", () => {
    const s = make(placedCells(), [header(view({ toggles: [{ r: 1, c: 0, collapsed: false }] }))]);
    expect(s.loadedTexts(1).map(t => t.text).sort()).toEqual(["Region", "South", "▸ North"]);
  });

  it("text typed next to it, and a label with the style of its own, stay as they were", () => {
    const s = new SheetCellSource(snap([{ ...text(1, 1, "Region"), s: 7 }], { styles: [{ id: 7, num_fmt: null, b: true, i: false, u: false, h: null }] }), { tab: "t1", headers: [header()] });
    s.merge(applied(4, { headers: [header(PENDING)], pivots_pending: true, changed: emptied, styles: [{ id: 7, num_fmt: null, b: false, i: true, u: false, h: null }] }));
    expect(s.style(1, 1)).toMatchObject({ b: true });
    expect(PIVOT.anchor).toEqual({ r: 1, c: 1 });
  });
});
