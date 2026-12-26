import { describe, expect, it } from "vitest";
import { boxOf, makeAxis } from "../geometry";
import { dragPlace, placeOps, rangeOfPlace, type Grip, type Place } from "../objectMove";

const rows = makeAxis(100, 21, new Map([[10, 63]]));
const cols = makeAxis(26, 120, new Map([[0, 40], [5, 300]]));
/** B3, five rows and three columns: rows 2 to 8, columns 1 to 3. */
const AT: Place = { anchor: { r: 2, c: 1 }, size: { rows: 5, cols: 3 } };
const drag = (grip: Grip, dx: number, dy: number, from = AT) => dragPlace(grip, from, boxOf(rangeOfPlace(from), rows, cols), dx, dy, rows, cols);

describe("a drag goes in whole cells", () => {
  it("to the nearest line, with columns and rows of different sizes", () => {
    expect(drag("move", 59, 10).anchor).toEqual({ r: 2, c: 1 });
    expect(drag("move", 61, 11).anchor).toEqual({ r: 3, c: 2 });
    // column 5 is 300 wide: less than half of it is not yet the next one
    expect(drag("move", 4 * 120 + 149, 0).anchor.c).toBe(5);
    expect(drag("move", 4 * 120 + 151, 0).anchor.c).toBe(6);
  });
  it("a move keeps the size, a resize keeps the corner it hangs from, and an edge changes one side only", () => {
    expect(drag("move", 240, 42)).toEqual({ anchor: { r: 4, c: 3 }, size: AT.size });
    expect(drag("right", 120, 200)).toEqual({ anchor: AT.anchor, size: { rows: 5, cols: 4 } });
    expect(drag("bottom", 200, 21)).toEqual({ anchor: AT.anchor, size: { rows: 6, cols: 3 } });
    expect(drag("corner", 120, 21)).toEqual({ anchor: AT.anchor, size: { rows: 6, cols: 4 } });
  });
  it("stays inside the sheet, whole", () => {
    expect(drag("move", -9999, -9999).anchor).toEqual({ r: 0, c: 0 });
    expect(drag("move", 99_999, 99_999).anchor).toEqual({ r: 93, c: 23 });
    expect(drag("corner", 99_999, 99_999).size).toEqual({ rows: 96, cols: 25 });
  });
  it("one row and one column are the least, 500 the most", () => {
    expect(drag("corner", -9999, -9999).size).toEqual({ rows: 1, cols: 1 });
    const tall = makeAxis(100_000, 21, new Map());
    const wide = makeAxis(702, 120, new Map());
    expect(dragPlace("corner", AT, boxOf(rangeOfPlace(AT), tall, wide), 1e7, 1e7, tall, wide).size).toEqual({ rows: 500, cols: 500 });
  });
});

describe("the ops", () => {
  it("none when nothing changed, one for a move or a resize", () => {
    expect(placeOps("o1", AT, structuredClone(AT))).toEqual([]);
    expect(placeOps("o1", AT, { ...AT, anchor: { r: 0, c: 0 } })).toEqual([{ op: "object_move", id: "o1", anchor: { r: 0, c: 0 } }]);
    expect(placeOps("o1", AT, { ...AT, size: { rows: 5, cols: 4 } })).toEqual([{ op: "object_resize", id: "o1", size: { rows: 5, cols: 4 } }]);
  });
  it("both: a table that shrinks does so first, one that grows moves first", () => {
    const kinds = (size: Place["size"]) => placeOps("o1", AT, { anchor: { r: 9, c: 9 }, size }).map(o => o.op);
    expect(kinds({ rows: 2, cols: 3 })).toEqual(["object_resize", "object_move"]);
    expect(kinds({ rows: 9, cols: 3 })).toEqual(["object_move", "object_resize"]);
  });
});
