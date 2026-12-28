import { expect, test, type Page } from "@playwright/test";
import { Book, COLUMNS, RIGHTS_ENABLED, address, box, browserOf, goTo, rowCount, rowsOf, sheet, sheetGrid, signIn, table, type Person, type Staff } from "./sheetsRightsReal";
import type { Api, Json } from "./sheetsS2Real";

/**
 * Conditional formatting on the stack of `deploy/sheets-e2e`: a rule on a masked column gives no colour, in a table and in cells, and the
 * ends of a colour scale come from the rows and values of the person who looks. The workbook is `sheets_all`'s own, so each of its rules
 * has a colour to give them. Opt-in: `just sheets-e2e-start`, then `just sheets-e2e-test`.
 */
test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED, "opt-in: just sheets-e2e-test");
test.setTimeout(120_000);

const RED = "#f8696b";
const GREEN = "#63be7b";
const BLUE = "#c9daf8"; // the rule on a column nobody has masked
const WHITE = "#ffffff";

// The rows that hold the smallest and the largest salary, of all rows and of the north's, and two rows with `status = 'left'`.
const bySalary = (rows: Staff[]) => [...rows].sort((a, b) => a.salary - b.salary || a.id - b.id);
const ALL = bySalary(rowsOf("all"));
const NORTH = bySalary(rowsOf("north"));
const IDS = [...new Set([ALL[0]!.id, ALL.at(-1)!.id, NORTH[0]!.id, NORTH.at(-1)!.id, 5, 20])].sort((a, b) => a - b);

/** The rows of `IDS` this person has, and which of them end their scale. */
function viewOf(who: Person) {
  const rows = rowsOf(who).filter(s => IDS.includes(s.id));
  const ordered = bySalary(rows);
  return { rows, low: rows.indexOf(ordered[0]!), high: rows.indexOf(ordered.at(-1)!) };
}

const scale = { kind: "scale", min: { kind: "min", color: RED }, max: { kind: "max", color: GREEN } };
const over0 = { kind: "number", op: "gt", a: "0" };
const rule = (at: number, id: string, target: Json, when: Json, style?: Json, object?: string): Json => ({
  op: "cond_insert", at, ...(object ? { object } : {}), rule: { id, target, when, ...(style ? { style } : {}) },
});
const columns = (of: string) => ({ kind: "columns", columns: [of] });
const cellsAt = (c: number) => ({ kind: "cells", ranges: [{ r0: 0, c0: c, r1: IDS.length - 1, c1: c }] });
const masked = (...rules: string[]) => rules.map(r => ({ rule: r, reason: "masked" }));
const inOrder = (skipped: Json[]) => [...skipped].sort((a, b) => a.rule.localeCompare(b.rule));
/** `[row, column] -> fill` of a colour answer. */
const fillsOf = (cond: Json) => new Map<string, string>(cond.cells.map(([r, c, s]: number[]) => [address(r!, c!), cond.styles[s!].fill]));

/** The colour the screen has at each point. */
async function colourAt(page: Page, points: { x: number; y: number }[]): Promise<string[]> {
  const png = (await page.screenshot()).toString("base64");
  return page.evaluate(
    async ([data, at]) => {
      const image = await createImageBitmap(new Blob([Uint8Array.from(atob(data), c => c.charCodeAt(0))], { type: "image/png" }));
      const canvas = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
      canvas.drawImage(image, 0, 0);
      return at.map(p => `#${[...canvas.getImageData(p.x, p.y, 1, 1).data.slice(0, 3)].map(v => v.toString(16).padStart(2, "0")).join("")}`);
    },
    [png, points] as const,
  );
}

let owner: Api;
const made: Book[] = [];
const make = async (name: string, tabs: Json[]) => {
  made.push(await Book.make(owner, name, tabs));
  return made.at(-1)!;
};
test.beforeEach(async () => {
  owner = await signIn("all");
});
test.afterEach(async () => {
  for (const book of made.splice(0)) await owner.trash(book.id);
  await owner.dispose();
});

for (const who of ["all", "masked", "north"] as const) {
  const hidden = who === "masked";

  test(`a table's colours for sheets_${who}: none on a masked column, a scale ends at their own rows`, async ({ browser }) => {
    const book = await make(`table colours ${who}`, [sheet("s1", "Staff", [table("staff", "Staff", { filters: [{ column: "id", op: "in", values: IDS.map(String) }] })])]);
    await book.ops(
      "s1",
      rule(0, "t_scale", columns("salary"), scale, undefined, "staff"),
      rule(1, "t_high", columns("salary"), over0, { b: true }, "staff"),
      rule(2, "t_mail", columns("email"), { kind: "text", op: "contains", value: "@" }, { fill: "#ffc7ce" }, "staff"),
      rule(3, "t_left", columns("status"), { kind: "text", op: "equals", value: "left" }, { fill: BLUE }, "staff"),
    );
    const api = await signIn(who);
    const { rows, low, high } = viewOf(who);
    const salary = COLUMNS.indexOf("salary");
    const email = COLUMNS.indexOf("email");

    const theirs = book.as(api);
    const { cond } = await theirs.window("staff", (await theirs.open("staff")).session);
    const fills = fillsOf(cond);
    const column = (c: number) => rows.map((_, r) => fills.get(address(r, c)) ?? null);
    expect(column(COLUMNS.indexOf("status"))).toEqual(rows.map(s => (s.status === "left" ? BLUE : null)));
    expect(inOrder(cond.skipped)).toEqual(hidden ? masked("t_high", "t_mail", "t_scale") : []);
    if (hidden) {
      // Not a fill and not a style of any kind, the two ends included.
      expect(cond.cells.filter((c: number[]) => c[1] === salary || c[1] === email)).toEqual([]);
    } else {
      expect([column(salary)[low], column(salary)[high]]).toEqual([RED, GREEN]);
      expect(column(salary).filter(fill => fill === RED || fill === GREEN)).toHaveLength(2);
    }

    const { context, page } = await browserOf(browser, who);
    await goTo(page, book);
    await expect(rowCount(page)).toHaveText(`${rows.length} rows`, { timeout: 60_000 });
    const b = (await box(page).boundingBox())!;
    const points = (c: number) => rows.map((_, r) => ({ x: Math.round(b.x + c * 120 + 6), y: Math.round(b.y + 52 + r * 21) }));
    await expect.poll(() => colourAt(page, points(COLUMNS.indexOf("status"))), { timeout: 30_000 }).toEqual(rows.map(s => (s.status === "left" ? BLUE : WHITE)));
    const onScreen = await colourAt(page, points(salary));
    if (hidden) {
      expect(onScreen).toEqual(rows.map(() => WHITE));
      expect(await colourAt(page, points(email))).toEqual(rows.map(() => WHITE));
    } else expect([onScreen[low], onScreen[high]]).toEqual([RED, GREEN]);
    await context.close();
    await api.dispose();
  });

  test(`the colours of cells for sheets_${who}: none over a masked value, a scale ends at what they read`, async ({ browser }) => {
    // Column A is each id, column B the salary of that row, looked up in the table.
    const book = await make(`cell colours ${who}`, [sheet("c", "Cells"), sheet("s1", "Data", [table("staff", "Staff")])]);
    await book.ops("c", { op: "set_range", r: 0, c: 0, inputs: IDS.map((id, i) => [String(id), `=XLOOKUP(A${i + 1},Staff[id],Staff[salary])`]) });
    await book.ops("c", rule(0, "c_scale", cellsAt(1), scale), rule(1, "c_pay", cellsAt(1), over0, { b: true }), rule(2, "c_id", cellsAt(0), over0, { fill: BLUE }));
    const api = await signIn(who);
    // Their own rows decide which lookups find a salary.
    const seen = viewOf(who).rows;
    const [low, high] = [bySalary(seen)[0]!, bySalary(seen).at(-1)!].map(s => IDS.indexOf(s.id)) as [number, number];

    const theirs = book.as(api);
    const { session } = await theirs.open("c");
    const view = await theirs.ok("POST", "/tabs/c/cells/format-view", { session, range: { r0: 0, c0: 0, r1: IDS.length - 1, c1: 1 } });
    const fills = fillsOf(view);
    const column = (c: number) => IDS.map((_, r) => fills.get(address(r, c)) ?? null);
    expect(column(0)).toEqual(IDS.map(() => BLUE));
    expect(inOrder(view.skipped)).toEqual(hidden ? masked("c_pay", "c_scale") : []);
    if (hidden) expect(view.cells.filter((c: number[]) => c[1] === 1)).toEqual([]);
    else {
      expect([column(1)[low], column(1)[high]]).toEqual([RED, GREEN]);
      expect(column(1).filter(fill => fill === RED || fill === GREEN)).toHaveLength(2);
    }

    const { context, page } = await browserOf(browser, who);
    await goTo(page, book);
    const g = (await sheetGrid(page).locator(".dvn-scroller").first().boundingBox())!;
    const points = (c: number) => IDS.map((_, r) => ({ x: Math.round(g.x + 46 + c * 120 + 6), y: Math.round(g.y + 24 + r * 21 + 10) }));
    // A1 is selected and tinted: the rows under it are enough.
    const under = async (c: number) => (await colourAt(page, points(c))).slice(1);
    await expect.poll(() => under(0), { timeout: 60_000 }).toEqual(IDS.slice(1).map(() => BLUE));
    if (hidden) expect(await under(1)).toEqual(IDS.slice(1).map(() => WHITE));
    else {
      await expect.poll(async () => (await colourAt(page, points(1)))[high], { timeout: 30_000 }).toBe(GREEN);
      expect((await colourAt(page, points(1)))[low]).toBe(RED);
    }
    await context.close();
    await api.dispose();
  });
}
