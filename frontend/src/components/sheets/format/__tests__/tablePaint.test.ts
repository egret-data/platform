import { afterEach, describe, expect, it, vi } from "vitest";
import { GridCellKind, type GridCell } from "@glide-grid";
import { COLUMNS, FakeSheetsServer, WORKBOOK, WS } from "../../grid/__tests__/fakeSheetsServer";
import { ServerWindowSource } from "../../grid/source/ServerWindowSource";
import { drawCondLines, withCond } from "../tablePaint";

const theme = { baseFontStyle: "13px", fontFamily: "Inter", textDark: "#202124" };
const text = (displayData: string, contentAlign: "left" | "right" = "left"): GridCell => ({ kind: GridCellKind.Text, data: displayData, displayData, allowOverlay: false, contentAlign });

describe("a table's cell with what its rules set", () => {
  it("nothing set: the very same cell; a dark fill gets ink that reads on it; a colour of the rule's own wins", () => {
    const cell = text("5");
    expect(withCond(cell, undefined, theme)).toBe(cell);
    expect(withCond(cell, { fill: "#7f1d1d" }, theme).themeOverride).toEqual({ bgCell: "#7f1d1d", textDark: "#ffffff" });
    expect(withCond(cell, { fill: "#7f1d1d", color: "#ffff00", b: true }, theme).themeOverride).toMatchObject({ textDark: "#ffff00", baseFontStyle: "bold 13px" });
  });

  it("underline lies under the text and strikethrough through its middle, on the side the text is on", () => {
    const at = (cond: object, align: "left" | "right" = "left") => {
      const lines: [number, number][] = [];
      const ctx = { measureText: () => ({ width: 30 }), beginPath() {}, moveTo: (x: number, y: number) => lines.push([x, y]), lineTo() {}, stroke() {}, save() {}, restore() {}, strokeStyle: "", lineWidth: 1 };
      drawCondLines(ctx as never, { x: 0, y: 0, width: 100, height: 20 }, text("abc", align), cond, "#000000");
      return lines;
    };
    expect(at({ u: true })).toEqual([[8, 17.5]]);
    expect(at({ strike: true })).toEqual([[8, 10.5]]);
    expect(at({ u: true, strike: true }, "right").map(p => p[0])).toEqual([62, 62]);
    expect(at({ b: true })).toEqual([]);
  });
});

describe("the colours a window brings", () => {
  afterEach(() => vi.unstubAllGlobals());
  const styles = [{ fill: "#ff0000" }];
  async function made(cond: (offset: number) => object | null) {
    const server = new FakeSheetsServer();
    server.columns = COLUMNS;
    const real = server.handle.bind(server);
    server.handle = (m, u, b, h) => {
      const reply = real(m, u, b, h);
      if (!u.endsWith("/window") || reply.status !== 200) return reply;
      const body = reply.body as { offset: number };
      return { ...reply, body: { ...body, cond: cond(body.offset) } };
    };
    server.installFetch(vi.stubGlobal);
    const source = new ServerWindowSource({ ws: WS, workbookId: WORKBOOK, tab: "t1", maxCachedRows: 600 });
    await source.open();
    return { server, source };
  }

  it("count rows from the window's offset; a style that is not listed is none; the skipped rules are the last window's", async () => {
    let skipped: object[] = [{ rule: "cf_1", reason: "masked" }];
    const { source } = await made(() => ({ styles, cells: [[1, 2, 0], [2, 2, 7]], skipped }));
    // Rows below 500 are read as one window; these are a window of their own.
    await source.ensure(700, 50);
    expect([source.condAt(701, 2), source.condAt(702, 2), source.condAt(1, 2)]).toEqual([styles[0], undefined, undefined]);
    const first = source.condSkipped();
    expect(first).toEqual(skipped);
    skipped = [];
    await source.ensure(800, 50);
    expect(source.condSkipped()).toEqual([]);
    source.dispose();
  });

  it("go with their rows: dropped with them, and read again without them when a rule is gone", async () => {
    let on = true;
    const { source } = await made(() => (on ? { styles, cells: [[0, 0, 0]], skipped: [] } : null));
    await source.ensure(0, 50);
    expect(source.condAt(0, 0)).toEqual(styles[0]);
    on = false;
    await source.ensure(600, 300);
    expect(source.peek(0, 0)).toBeUndefined();
    expect(source.condAt(0, 0)).toBeUndefined();
    await source.ensure(0, 50);
    expect(source.peek(0, 0)).toBeDefined();
    expect(source.condAt(0, 0)).toBeUndefined();
    source.dispose();
  });
});
