import { expect, test, type Page } from "@playwright/test";
import { Book, RIGHTS_ENABLED, box, browserOf, forbiddenIn, goTo, pivot, record, rowsOf, select, sheet, showTab, signIn, sum, table, valueAt, type Person } from "./sheetsRightsReal";
import type { Json } from "./sheetsS2Real";

/**
 * Two browsers on the charts of one workbook: `sheets_all` makes, moves and changes them, a person with a mask or a row filter watches.
 * Searched for the seeded values: every answer, the live stream, the page with its tooltips and "Show data", and every text painted on
 * a canvas. Opt-in: `just sheets-e2e-start`, then `just sheets-e2e-test`.
 */
test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED, "opt-in: just sheets-e2e-test");
test.setTimeout(240_000);

const chart = (id: string, name: string, r: number, c: number, source: Json, x: string, y: string, viz_type = "bar"): Json => ({
  type: "chart", id, name, anchor: { r, c }, px: { w: 480, h: 252 },
  viz: {
    source, viz_type, filters: [],
    params: { version: 2, spec: { metrics: [y], dimensions: [x], columns: [], filters: [], orderby: [], row_limit: 10_000, rollup_groups: [], temporal_units: {} }, settings: { "cartesian.xAxis": x, "cartesian.yMetrics": [y] } },
  },
});
const frame = (page: Page, id: string) => box(page, id).locator('[data-name="chart-object"]');
const drawing = (page: Page, id: string) => box(page, id).getByRole("img", { name: /chart of/i }).first();

/** Keeps every text the page paints on a canvas. Call before the page opens anything. */
async function painted(page: Page): Promise<() => Promise<string>> {
  await page.addInitScript(() => {
    const seen = new Set<string>();
    (window as unknown as { __painted: Set<string> }).__painted = seen;
    for (const name of ["fillText", "strokeText"] as const) {
      const own = CanvasRenderingContext2D.prototype[name];
      CanvasRenderingContext2D.prototype[name] = function (this: CanvasRenderingContext2D, ...args: Parameters<typeof own>) {
        seen.add(String(args[0]));
        return own.apply(this, args);
      };
    }
  });
  return () => page.evaluate(() => [...(window as unknown as { __painted: Set<string> }).__painted].join("\n"));
}

/** What "Show data" lists, row by row, once `ready` holds; the text of the whole dialog is searched too. */
async function data(page: Page, who: Person, id: string, ready: (rows: string[][]) => boolean = rows => rows.length > 0): Promise<string[][]> {
  let rows: string[][] = [];
  await expect(async () => {
    // Left open by a try before the rows were there.
    if (await page.getByRole("menu").isVisible()) await page.keyboard.press("Escape");
    await box(page, id).getByRole("button", { name: /^Actions for/ }).click({ timeout: 2_000 });
    await page.getByRole("menuitem", { name: "Show data" }).click({ timeout: 2_000 });
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible({ timeout: 2_000 });
    rows = await dialog.getByRole("row").evaluateAll(all => all.slice(1).map(row => [...row.querySelectorAll("td")].map(cell => cell.textContent ?? "")));
    if (who !== "all") expect(forbiddenIn(who, (await dialog.textContent()) ?? "")).toEqual([]);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    expect(ready(rows), JSON.stringify(rows).slice(0, 300)).toBe(true);
  }).toPass({ timeout: 60_000, intervals: [500, 1000] });
  return rows;
}
/** Goes over the drawing with the mouse and gives every text its tooltips had. */
async function tooltips(page: Page, id: string): Promise<string> {
  const b = (await drawing(page, id).boundingBox())!;
  const texts = new Set<string>();
  for (let x = 0.12; x < 1; x += 0.08) {
    await page.mouse.move(b.x + b.width * x, b.y + b.height * 0.6);
    await page.waitForTimeout(60);
    for (const text of await page.evaluate(() => [...document.querySelectorAll<HTMLElement>("div")].filter(e => e.style.pointerEvents === "none" && e.style.position === "absolute" && e.style.visibility !== "hidden").map(e => e.innerText))) texts.add(text);
  }
  await page.mouse.move(2, 2);
  return [...texts].join("\n");
}
const number = (text: string | undefined) => Number((text ?? "").replace(/,/g, ""));

for (const who of ["masked", "north"] as const) {
  test(`sheets_all makes, moves and changes charts while sheets_${who} watches`, async ({ browser }) => {
    const masked = who === "masked";
    const mine = rowsOf(who);
    const all = await signIn("all");
    const book = await Book.make(all, `charts ${who}`, [
      sheet("c", "Charts", [
        chart("pay", "Pay", 0, 0, { tab: "staff" }, "region", "sum:salary"),
        chart("most", "Highest pay", 0, 5, { tab: "staff" }, "status", "max:salary"),
        chart("who", "Addresses", 13, 0, { tab: "staff" }, "email", "count:*"),
        chart("over", "Over a pivot", 13, 5, { pivot: "paid" }, "region", "sum:salary"),
      ]),
      sheet("s1", "Staff", [table("staff", "Staff")]),
      sheet("n", "Notes"),
      sheet("p", "Pivots", [pivot("paid", "Paid", { r: 0, c: 0 }, "sum:salary")]),
    ]);
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, who)]);
    const [edits, seen] = await Promise.all([record(a.page), record(b.page)]);
    const [paintedForAll, paintedForWatcher] = await Promise.all([painted(a.page), painted(b.page)]);
    await goTo(a.page, book);
    await expect(drawing(a.page, "pay")).toBeVisible({ timeout: 60_000 });
    await goTo(b.page, book);
    await expect(b.page.locator('[data-name="chart-object"]')).toHaveCount(4, { timeout: 60_000 });

    // What each of them reads in the same four charts.
    const regions = [...new Set(mine.map(s => s.region))];
    const pay = await data(b.page, who, "pay");
    expect(pay.map(r => r[0]).sort()).toEqual([...regions].sort());
    for (const [region, value] of pay) {
      if (masked) expect(value).toBe("");
      else expect(number(value)).toBeCloseTo(sum(mine.filter(s => s.region === region).map(s => s.salary)), 1);
    }
    for (const [status, value] of await data(b.page, who, "most")) {
      if (masked) expect(value).toBe("");
      else expect(number(value)).toBeCloseTo(Math.max(...mine.filter(s => s.status === status).map(s => s.salary)), 1);
    }
    const addresses = await data(b.page, who, "who");
    if (masked) expect(new Set(addresses.map(r => r[0]))).toEqual(new Set(["XXXXXXXXXXXXXXXXXXX.com"]));
    else expect(addresses.every(r => Number(/mark-(\d+)/.exec(r[0]!)![1]) % 4 === 0)).toBe(true);
    expect((await data(b.page, who, "over")).map(r => (masked ? r[1] : r[0]))).toEqual(masked ? ["", "", "", ""] : ["north"]);
    expect((await data(a.page, "all", "pay")).length).toBe(4);

    // Moved and sized with the keyboard; the watcher's follows, and nobody's cursor is in the way.
    const name = a.page.getByRole("textbox", { name: "Name box" });
    const go = async (to: string) => {
      await name.fill(to);
      await name.press("Enter");
    };
    const offset = async () => {
      const [o, of] = [(await box(b.page, "pay").boundingBox())!, (await b.page.locator('[data-name="sheet-tab-grid"] .dvn-scroller').first().boundingBox())!];
      return [Math.round(o.x - of.x), Math.round(o.y - of.y), Math.round(o.width)];
    };
    const [x, y, w] = await offset();
    await go("Pay");
    await expect(frame(a.page, "pay")).toBeFocused();
    for (const k of ["ArrowDown", "ArrowDown", "ArrowRight", "Shift+ArrowLeft"]) await a.page.keyboard.press(k);
    await expect.poll(offset, { timeout: 30_000 }).toEqual([x! + 120, y! + 42, w! - 120]);

    // Another type, another name.
    await a.page.keyboard.press("Enter");
    const pane = a.page.getByRole("complementary", { name: "Chart" });
    await pane.getByRole("textbox", { name: "Title" }).fill("Pay by region");
    await expect(box(b.page, "pay")).toContainText("Pay by region", { timeout: 30_000 });
    await pane.getByRole("button", { name: /^Chart type/ }).click();
    await a.page.getByRole("option", { name: /^Line/ }).click();
    await expect(b.page.getByRole("group", { name: /^Pay by region, line chart/ })).toBeVisible({ timeout: 30_000 });
    await data(b.page, who, "pay");

    // A new one, copied from one that shows addresses.
    await go("Addresses");
    await expect(frame(a.page, "who")).toBeFocused();
    await a.page.keyboard.press("ControlOrMeta+d");
    await expect(b.page.locator('[data-name="chart-object"]')).toHaveCount(5, { timeout: 30_000 });

    // Under the others.
    await a.page.keyboard.press("Shift+F10");
    await a.page.getByRole("menuitem", { name: "Send to back" }).click();
    await expect.poll(() => b.page.locator('[data-object-type="chart"]').evaluateAll(all => all.map(e => e.getAttribute("data-object-id"))[0]), { timeout: 30_000 }).toBe("who");

    // Cells with the pay of all, worked out for each: a chart over them on a sheet that the watcher has open, and the cells not.
    await showTab(a.page, "Notes");
    await expect(a.page.getByText("Saved", { exact: true })).toBeVisible();
    await a.page.waitForTimeout(1500);
    for (const [at, input] of [["A1", "What"], ["B1", "Amount"], ["A2", "Total"], ["B2", "=SUM(Staff[salary])"], ["A3", "Typed"], ["B3", "5"]]) {
      await select(a.page, at!);
      await expect(name).not.toBeFocused();
      await a.page.keyboard.type(input!);
      await a.page.keyboard.press("Enter");
    }
    await expect.poll(() => valueAt(a.page, "B3"), { timeout: 30_000 }).toBe("5");
    await expect.poll(() => valueAt(a.page, "B2"), { timeout: 30_000 }).not.toBe("");
    // Selected with the keys, so Insert > Chart reads A1:B3.
    await go("A1:B3");
    await a.page.getByRole("menuitem", { name: "Insert", exact: true }).click();
    await a.page.getByRole("menuitem", { name: "Chart", exact: true }).click();
    const made = a.page.locator('[data-object-type="chart"]');
    await expect(made).toHaveCount(1, { timeout: 30_000 });
    const id = (await made.getAttribute("data-object-id"))!;
    await pane.getByRole("combobox").filter({ hasText: "Pick a dimension…" }).click();
    await a.page.getByRole("option", { name: "What" }).click();
    await pane.getByRole("button", { name: "add y-axis" }).click();
    await a.page.getByText("Sum of Amount", { exact: true }).first().click();
    await a.page.keyboard.press("Escape");
    await expect(drawing(a.page, id)).toBeVisible({ timeout: 30_000 });
    await box(a.page, id).getByRole("button", { name: /^Actions for/ }).click();
    await a.page.getByRole("menuitem", { name: "Move to own sheet" }).click();
    await expect(a.page.locator('[data-name="chart-sheet"]')).toBeVisible({ timeout: 30_000 });
    // It goes to its new sheet with the writer; the watcher stays where they are.
    await expect(b.page.getByRole("tab", { name: "Chart 1" })).toBeVisible({ timeout: 30_000 });
    await expect(b.page.getByRole("tab", { name: "Charts", exact: true })).toHaveAttribute("aria-selected", "true");
    await b.page.getByRole("tab", { name: "Chart 1" }).click();
    await expect(b.page.locator('[data-name="chart-sheet"]')).toBeVisible({ timeout: 30_000 });
    // The total is empty for the masked person, and the pay of the north for the other.
    const total = masked ? null : sum(mine.map(s => s.salary));
    const typed = (rows: string[][]) => number(rows.find(r => r[0] === "Typed")?.[1]);
    if (total !== null) expect(number((await data(b.page, who, id)).find(r => r[0] === "Total")?.[1])).toBeCloseTo(total, 1);
    await showTab(a.page, "Notes");
    await select(a.page, "B3");
    // It was the selected cell already: the grid takes the keys a moment after the name box.
    await expect(name).not.toBeFocused();
    await a.page.keyboard.type("77");
    await a.page.keyboard.press("Enter");
    expect((await data(b.page, who, id, rows => typed(rows) === 77)).find(r => r[0] === "Total")?.[1] === "").toBe(masked);

    // The tooltips, in the drawings each has.
    await showTab(b.page, "Charts");
    let hovered = "";
    for (const at of ["pay", "most", "over"]) {
      await expect(drawing(b.page, at)).toBeVisible({ timeout: 30_000 });
      hovered += await tooltips(b.page, at);
    }
    if (!masked) expect(hovered).toContain("north");
    expect(forbiddenIn(who, hovered)).toEqual([]);

    // The search finds what it should in the writer's browser, and the stream did say that things changed.
    expect((await edits.leaks(who)).length).toBeGreaterThan(0);
    expect(forbiddenIn(who, JSON.stringify(edits.answers)).length).toBeGreaterThan(3);
    expect(forbiddenIn(who, await paintedForAll()).length, "what the writer's canvases hold").toBeGreaterThan(0);
    expect(seen.stream.join("")).toMatch(/event: ?rev/);
    expect((await paintedForWatcher()).length).toBeGreaterThan(50);
    expect(forbiddenIn(who, await paintedForWatcher())).toEqual([]);
    expect(await seen.leaks(who)).toEqual([]);

    await Promise.all([a.context.close(), b.context.close()]);
    await all.trash(book.id);
    await all.dispose();
  });
}
