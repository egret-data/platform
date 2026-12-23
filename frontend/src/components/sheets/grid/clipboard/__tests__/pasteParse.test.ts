// @vitest-environment node
import fs from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { CellOp, CellRange } from "../../sheet/types";
import { forgetCopy, originAttrs, readOrigin, rememberCopy, trustOrigin, withOrigin, type EgretOrigin } from "../egretAttrs";
import { serializeClipboard } from "../excelHtml";
import { cellInput, pasteNoticeText, pasteProblemText, planPaste, type PasteContext } from "../pasteParse";
import type { ClipboardCell } from "../tsv";
import { FIXTURES, FIXTURE_DIR } from "./clipboardFixtures";

const at = (r: number, c: number, r1 = r, c1 = c): CellRange => ({ r0: r, c0: c, r1, c1 });

const ctx = (over: Partial<PasteContext> = {}): PasteContext => ({
  target: { ws: "acme", workbook: "wb1" },
  tab: "plan",
  selection: at(2, 1),
  valuesOnly: false,
  cut: null,
  ...over,
});

const sheetOrigin = (over: Partial<EgretOrigin> = {}): EgretOrigin => ({
  ws: "acme",
  workbook: "wb1",
  tab: "plan",
  kind: "sheet",
  range: at(0, 0, 1, 1),
  inputs: [["=A5+1", "x"], ["2", "=SUM(A1:A2)"]],
  ...over,
});

const tableHtml = (origin: EgretOrigin | null) =>
  `<table${origin === null ? "" : ` ${originAttrs(origin)}`}><tr><td x:num="1">1</td><td>x</td></tr><tr><td x:num="2">2</td><td x:num="3">3</td></tr></table>`;

function opsOf(plan: ReturnType<typeof planPaste>): CellOp[] {
  if (plan.kind !== "ops") throw new Error(`expected ops, got ${plan.kind}`);
  return plan.ops;
}

function setRange(plan: ReturnType<typeof planPaste>) {
  const op = opsOf(plan)[0];
  if (op?.op !== "set_range") throw new Error(`expected set_range, got ${op?.op}`);
  return op;
}

afterEach(() => forgetCopy());

describe("Egret origin marks", () => {
  it("round-trips the origin, inputs included, through the table attributes", () => {
    const origin = sheetOrigin({ inputs: [['=IF(A1="a&b","<x>",1)', "Hà Nội"], ["\t", "line\nbreak"]] });
    expect(readOrigin(tableHtml(origin))).toEqual(origin);
  });

  it("drops a malformed range or kind", () => {
    expect(readOrigin(tableHtml(null))).toBeNull();
    expect(readOrigin('<table data-egret-ws="acme" data-egret-workbook="wb1" data-egret-tab="t" data-egret-kind="sheet" data-egret-range="3,0,1,0">')).toBeNull();
    expect(readOrigin('<table data-egret-ws="acme" data-egret-workbook="wb1" data-egret-tab="t" data-egret-kind="evil" data-egret-range="0,0,0,0">')).toBeNull();
  });

  it("trusts a sheet origin only inside the same workspace and workbook", () => {
    const target = { ws: "acme", workbook: "wb1" };
    expect(trustOrigin(sheetOrigin(), target)).toBe("internal");
    expect(trustOrigin(sheetOrigin({ workbook: "wb2" }), target)).toBe("foreign");
    expect(trustOrigin(sheetOrigin({ ws: "other" }), target)).toBe("foreign");
    expect(trustOrigin(sheetOrigin({ kind: "data" }), target)).toBe("data_tab");
    expect(trustOrigin(sheetOrigin({ kind: "data", ws: "other" }), target)).toBe("foreign");
    expect(trustOrigin(null, target)).toBe("foreign");
  });
});

describe("paste parse order", () => {
  it("an Egret copy of this workbook becomes a copy op with the source range (refs shift on the server)", () => {
    const plan = planPaste({ html: tableHtml(sheetOrigin()), text: "1\tx\r\n2\t3" }, ctx());
    expect(opsOf(plan)).toEqual([{ op: "copy", src: { tab: "plan", range: at(0, 0, 1, 1) }, dst: at(2, 1, 3, 2), mode: "all" }]);
  });

  it("Egret attrs from another workspace fall back to the copied values", () => {
    const plan = planPaste({ html: tableHtml(sheetOrigin({ ws: "evil" })), text: "" }, ctx());
    const op = setRange(plan);
    expect(op).toMatchObject({ r: 2, c: 1, inputs: [["1", "x"], ["2", "3"]] });
    expect(op.from_data_tab).toBeUndefined();
  });

  it("Egret attrs from another workbook of the workspace fall back to values too", () => {
    expect(setRange(planPaste({ html: tableHtml(sheetOrigin({ workbook: "wb9" })) }, ctx())).inputs).toEqual([["1", "x"], ["2", "3"]]);
  });

  it("Excel x:num and mso-number-format come before the text", () => {
    const html = `<table><tr><td x:num="0.125" style="mso-number-format:'0\\.0%'">12.5%</td><td x:num="45658" style="mso-number-format:'yyyy\\-mm\\-dd'">2025-01-01</td></tr></table>`;
    const plan = planPaste({ html, text: "12.5%\t2025-01-01" }, ctx());
    const ops = opsOf(plan);
    expect(ops[0]).toMatchObject({ op: "set_range", inputs: [["0.125", "2025-01-01"]] });
    expect(ops.slice(1)).toEqual([
      { op: "format", range: at(2, 1), style: { num_fmt: "0.0%" } },
      { op: "format", range: at(2, 2), style: { num_fmt: "yyyy-mm-dd" } },
    ]);
  });

  it("Google data-sheets-value and data-sheets-numberformat come before the text", () => {
    const html = `<google-sheets-html-origin><table><tr><td data-sheets-value='{"1":3,"3":1234.5}' data-sheets-numberformat='{"1":2,"2":"#,##0.00"}'>1,234.50</td></tr></table></google-sheets-html-origin>`;
    const ops = opsOf(planPaste({ html, text: "1,234.50" }, ctx()));
    expect(ops).toEqual([
      { op: "set_range", r: 2, c: 1, inputs: [["1234.5"]] },
      { op: "format", range: at(2, 1), style: { num_fmt: "#,##0.00" } },
    ]);
  });

  it("plain TSV is the last resort", () => {
    expect(setRange(planPaste({ text: "a\t1\r\nb\t2" }, ctx())).inputs).toEqual([["a", "1"], ["b", "2"]]);
  });

  it("keeps Vietnamese text, leading zeros and formula-looking text as text", () => {
    const plan = planPaste({ text: "Hà Nội\tThành phố Hồ Chí Minh\r\n'007\t=HYPERLINK(\"x\")" }, ctx());
    expect(setRange(plan).inputs).toEqual([["Hà Nội", "Thành phố Hồ Chí Minh"], ["'007", "'=HYPERLINK(\"x\")"]]);
  });

  it.each(FIXTURES.map(f => [f.file, f] as const))("%s pastes its numbers, dates and text intact", (_file, fixture) => {
    const raw = fs.readFileSync(path.join(FIXTURE_DIR, fixture.file), "utf8");
    const payload = fixture.file.endsWith(".tsv") ? { text: raw } : { html: raw };
    const plan = planPaste(payload, ctx({ selection: at(0, 0) }));
    const expected = fixture.expected.cells.map(row => row.map(cellInput));
    expect(setRange(plan).inputs).toEqual(expected);
  });
});

describe("cell inputs", () => {
  const c = (value: ClipboardCell["value"], display = ""): ClipboardCell => ({ value, display });
  it("writes numbers, booleans, dates and errors as the server reads them", () => {
    expect(cellInput(c({ t: "n", v: "-1.5e3" }))).toBe("-1.5e3");
    expect(cellInput(c({ t: "b", v: true }))).toBe("TRUE");
    expect(cellInput(c({ t: "d", v: "2026-12-22" }))).toBe("2026-12-22");
    expect(cellInput(c({ t: "e", v: "#N/A" }))).toBe("#N/A");
    expect(cellInput(c({ t: "null" }))).toBe("");
  });
  it("marks text the server would read as something else", () => {
    for (const text of ["=1+1", "+84", "-", "@me", "'q", "123", "2026-01-01", "TRUE", "#N/A", "\tx", "12%"]) {
      expect(cellInput(c({ t: "s", v: text }))).toBe(`'${text}`);
    }
    expect(cellInput(c({ t: "s", v: "Đà Nẵng" }))).toBe("Đà Nẵng");
  });
});

describe("selection and size", () => {
  it("one cell pasted into a larger selection fills all of it", () => {
    const plan = planPaste({ text: "7" }, ctx({ selection: at(0, 0, 2, 1) }));
    expect(setRange(plan)).toMatchObject({ r: 0, c: 0, inputs: [["7", "7"], ["7", "7"], ["7", "7"]] });
  });

  it("an internal one-cell copy into a larger selection is one copy op over the selection", () => {
    const origin = sheetOrigin({ range: at(0, 0), inputs: [["=A9"]] });
    expect(opsOf(planPaste({ html: tableHtml(origin) }, ctx({ selection: at(4, 4, 9, 5) })))).toEqual([
      { op: "copy", src: { tab: "plan", range: at(0, 0) }, dst: at(4, 4, 9, 5), mode: "all" },
    ]);
  });

  it("a selection that is not a multiple of the copy takes the copy's size", () => {
    expect(setRange(planPaste({ text: "1\t2" }, ctx({ selection: at(0, 0, 0, 2) }))).inputs).toEqual([["1", "2"]]);
  });

  it("Ctrl+Shift+V pastes values only: copy mode values inside Egret, no formats from outside", () => {
    expect(opsOf(planPaste({ html: tableHtml(sheetOrigin()) }, ctx({ valuesOnly: true })))[0]).toMatchObject({ op: "copy", mode: "values" });
    const html = `<table><tr><td x:num="0.5" style="mso-number-format:'0%'">50%</td></tr></table>`;
    expect(opsOf(planPaste({ html }, ctx({ valuesOnly: true })))).toEqual([{ op: "set_range", r: 2, c: 1, inputs: [["0.5"]] }]);
  });

  it("Ctrl+Shift+V with only the text flavour still finds this page's copy", () => {
    const origin = sheetOrigin();
    rememberCopy("1\tx\r\n2\t3", origin);
    expect(opsOf(planPaste({ text: "1\tx\r\n2\t3" }, ctx({ valuesOnly: true })))[0]).toMatchObject({ op: "copy", mode: "values" });
    expect(opsOf(planPaste({ text: "something else" }, ctx({ valuesOnly: true })))[0]).toMatchObject({ op: "set_range" });
  });

  it("over 100,000 cells: a plain message and nothing to send", () => {
    const row = Array.from({ length: 1_001 }, () => "1").join("\t");
    const text = Array.from({ length: 100 }, () => row).join("\n");
    const plan = planPaste({ text }, ctx());
    expect(plan.kind).toBe("too_large");
    expect(pasteNoticeText(plan)).toMatch(/100,000 cells/);
    const big = planPaste({ text: "1" }, ctx({ selection: at(0, 0, 999, 100) }));
    expect(big).toMatchObject({ kind: "too_large", cells: 101_000 });
    const internal = planPaste({ html: tableHtml(sheetOrigin({ range: at(0, 0), inputs: [["1"]] })) }, ctx({ selection: at(0, 0, 999, 100) }));
    expect(internal.kind).toBe("too_large");
  });

  it("an empty clipboard sends nothing", () => {
    expect(planPaste({}, ctx()).kind).toBe("empty");
  });
});

describe("cut", () => {
  it("a paste of the cut range sends move to the active cell", () => {
    const origin = sheetOrigin();
    const plan = planPaste({ html: tableHtml(origin) }, ctx({ cut: { tab: "plan", range: origin.range } }));
    expect(plan).toMatchObject({ kind: "ops", usedCut: true });
    expect(opsOf(plan)).toEqual([{ op: "move", src: { tab: "plan", range: at(0, 0, 1, 1) }, dst: { r: 2, c: 1 } }]);
  });

  it("a clipboard that is not the cut range pastes normally", () => {
    const plan = planPaste({ html: tableHtml(sheetOrigin()) }, ctx({ cut: { tab: "plan", range: at(5, 5) } }));
    expect(plan).toMatchObject({ kind: "ops", usedCut: false });
    expect(opsOf(plan)[0]?.op).toBe("copy");
  });
});

describe("paste from a data tab (decision O2)", () => {
  const dataOrigin: EgretOrigin = { ws: "acme", workbook: "wb1", tab: "orders", kind: "data", range: at(0, 0, 1, 1) };

  it("sends the values with from_data_tab naming the data tab and asks for the notice", () => {
    const html = withOrigin(serializeClipboard({ cells: [[{ value: { t: "s", v: "EU" }, display: "EU" }, { value: { t: "n", v: "12" }, display: "12" }]] }).html, dataOrigin);
    const plan = planPaste({ html }, ctx());
    expect(plan).toMatchObject({ kind: "ops", fromDataTab: "orders" });
    expect(setRange(plan)).toEqual({ op: "set_range", r: 2, c: 1, inputs: [["EU", "12"]], from_data_tab: "orders" });
  });

  it("a data tab of another workspace is a plain external paste", () => {
    const html = withOrigin(serializeClipboard({ cells: [[{ value: { t: "n", v: "12" }, display: "12" }]] }).html, { ...dataOrigin, ws: "other" });
    const plan = planPaste({ html }, ctx());
    expect(plan).toMatchObject({ kind: "ops", fromDataTab: null });
    expect(setRange(plan).from_data_tab).toBeUndefined();
  });

  it("a one-cell data-tab value into a larger selection still carries from_data_tab", () => {
    rememberCopy("12", { ...dataOrigin, range: at(0, 0) });
    expect(setRange(planPaste({ text: "12" }, ctx({ selection: at(0, 0, 1, 0) })))).toEqual({
      op: "set_range", r: 0, c: 0, inputs: [["12"], ["12"]], from_data_tab: "orders",
    });
  });

  it("says the notice and the admin refusal in plain words", () => {
    expect(pasteProblemText("paste_blocked")).toMatch(/admin has turned off pasting values from data tabs/);
    expect(pasteProblemText("version_conflict")).toBeNull();
  });
});
