import { expect, test } from "@playwright/test";
import {
  Book, COLUMNS, FX, PEOPLE, RIGHTS_ENABLED, box, browserOf, columnMenu, emailOf, enterTable, filterBy, goTo, header, pivot, record, rowCount, rowsOf, salaryOf, select, sheet, sheetCells, sheetGrid, shown, signIn, staff,
  sum, table, valueAt, type Staff,
} from "./sheetsRightsReal";
import type { Api, Json } from "./sheetsS2Real";

/**
 * What each of the four people of `deploy/sheets-e2e` sees of a connected table, of a pivot over it and of formulas that read both, on a
 * real server and a Trino that masks columns and filters rows. Opt-in: `just sheets-e2e-start`, then `just sheets-e2e-test`.
 * Every test makes its own workbook and moves it to the trash.
 */
test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED, "opt-in: just sheets-e2e-test");
test.setTimeout(120_000);

const n = (value: number) => value.toLocaleString("en-US");
const byRegion = (rows: Staff[], of: (s: Staff) => number) => [...new Set(rows.map(s => s.region))].sort().map(region => [region, sum(rows.filter(s => s.region === region).map(of))] as const);

for (const who of PEOPLE) {
  const mine = () => rowsOf(who);
  const masked = who === "masked";

  test.describe(`sheets_${who}`, () => {
    let api: Api;
    const made: Book[] = [];
    const make = async (name: string, tabs: Json[]) => {
      made.push(await Book.make(api, `${name} ${who}`, tabs));
      return made.at(-1)!;
    };
    test.beforeEach(async () => {
      api = await signIn(who);
    });
    test.afterEach(async () => {
      for (const book of made.splice(0)) await api.trash(book.id);
      await api.dispose();
    });

    test("the connected table: values, sort and filter by a masked column, the sum of a selection, copy", async ({ browser }) => {
      const book = await make("table", [sheet("s1", "Staff", [table("staff", "Staff")])]);
      const { context, page } = await browserOf(browser, who);
      const seen = await record(page);
      await goTo(page, book);
      await expect(rowCount(page)).toHaveText(`${n(mine().length)} rows`, { timeout: 60_000 });
      const line = (s: Staff) => [String(s.id), s.region, emailOf(who, s), String(salaryOf(who, s) ?? ""), String(s.hours), s.status];
      const screen = async (count = 5) => (await shown(box(page))).slice(0, count).map(r => r.slice(0, 6));
      await expect.poll(screen).toEqual(mine().slice(0, 5).map(line));
      await expect(box(page).locator('[data-name="masked-columns"] li')).toHaveText(masked ? [/^email: /, /^salary: /] : []);

      // Ten salaries, then the whole column: the engine's figures, under this person's mask and filter.
      const figures = page.getByRole("group", { name: "Selection summary" });
      await enterTable(page, COLUMNS.indexOf("salary"));
      for (let i = 0; i < 9; i++) await page.keyboard.press("Shift+ArrowDown");
      const ten = mine().slice(0, 10).map(s => s.salary);
      await expect(figures).toContainText(masked ? "Count0" : `Count10Sum${sum(ten).toFixed(2)}`);
      const at = await header(page, "salary");
      await page.mouse.click(at.x, at.y);
      const all = mine().map(s => s.salary);
      await expect(figures).toContainText(masked ? "Count0" : `Count${n(all.length)}Sum${sum(all).toFixed(2)}`, { timeout: 30_000 });
      if (masked) await expect(figures).not.toContainText(/Sum|Avg|Min|Max/);

      // Copy: what the screen shows, no more.
      await enterTable(page);
      const b = (await box(page).boundingBox())!;
      await page.keyboard.down("Shift");
      await page.mouse.click(b.x + 5 * 120 + 60, b.y + 52 + 2 * 21);
      await page.keyboard.up("Shift");
      await page.keyboard.press("ControlOrMeta+c");
      await expect.poll(() => page.evaluate(() => navigator.clipboard.readText().then(text => text.trimEnd().split(/\r?\n/)))).toEqual(mine().slice(0, 3).map(s => line(s).join("\t")));

      await columnMenu(page, "salary", "Sort Z → A");
      const best = mine().map(s => s.salary).sort((x, y) => y - x);
      if (masked) {
        // Every value is empty for them, so the order cannot be the one of the salaries.
        await expect.poll(async () => (await book.api.workbook(book.id)).doc.tabs[0].objects[0].sort).toEqual([{ column: "salary", dir: "desc" }]);
        await expect.poll(async () => (await screen()).map(r => r[3])).toEqual(["", "", "", "", ""]);
        const top = new Set([...mine()].sort((x, y) => y.salary - x.salary).slice(0, 1000).map(s => String(s.id)));
        expect((await screen(12)).filter(r => top.has(r[0]!)).length).toBeLessThan(6);
      } else await expect.poll(async () => (await screen()).map(r => Number(r[3])), { timeout: 30_000 }).toEqual(best.slice(0, 5));

      await filterBy(page, "salary", "is greater than", "99000");
      await expect(rowCount(page)).toHaveText(`${masked ? 0 : mine().filter(s => s.salary > 99_000).length} rows`, { timeout: 30_000 });
      expect(await seen.leaks(who)).toEqual([]);
      await context.close();
    });

    test("filters on a masked column find nothing by its real values, and counts and sums say nothing of it", async () => {
      const real = staff(8);
      const cases: [string, Json[], (s: Staff) => boolean][] = [
        ["e1", [{ column: "email", op: "eq", values: [real.email] }], s => !masked && s.email === real.email],
        ["e2", [{ column: "email", op: "contains", values: ["000008"] }], s => !masked && s.email.includes("000008")],
        ["e3", [{ column: "salary", op: "between", values: ["53352", "53353"] }], s => !masked && s.salary === 53_352.25],
        ["e4", [{ column: "salary", op: "is_null" }], () => masked],
        ["e5", [{ column: "salary", op: "ne", values: ["53352.25"] }], s => !masked && s.salary !== 53_352.25],
        ["e6", [{ column: "region", op: "eq", values: ["east"] }], s => s.region === "east"],
      ];
      const book = await make("filters", cases.map(([id, filters]) => sheet(`s${id}`, id, [table(id, `Staff ${id}`, { filters })])));
      expect(Object.fromEntries(await Promise.all(cases.map(async ([id]) => [id, await book.count(id)])))).toEqual(Object.fromEntries(cases.map(([id, , keeps]) => [id, mine().filter(keeps).length])));
      const { session } = await book.open("e6");
      const figures = (column: string) => book.ok("POST", "/tabs/e6/summary", { session, column, rows: "all" });
      const east = mine().filter(s => s.region === "east");
      expect(await figures("hours")).toMatchObject({ count: east.length });
      expect(await figures("salary")).toMatchObject(masked || east.length === 0 ? { count: 0, sum: null, avg: null, min: null, max: null } : { count: east.length, sum: sum(east.map(s => s.salary)).toFixed(2) });
      // The smallest and the largest address would be two real ones.
      expect(await figures("email")).toEqual({ count: east.length, sum: null, avg: null, min: null, max: null });
    });

    test("a pivot, and the rows behind one of its values", async ({ browser }) => {
      const book = await make("pivot", [sheet("p", "Pivots", [pivot("hours", "Hours", { r: 0, c: 0 }, "sum:hours"), pivot("pay", "Pay", { r: 0, c: 3 }, "sum:salary")]), sheet("s1", "Staff", [table("staff", "Staff")])]);
      const { context, page } = await browserOf(browser, who);
      const seen = await record(page);
      await goTo(page, book);
      // Off the pivots: the pane of a selected one takes the room of the second.
      await select(page, "A15");
      const hours = byRegion(mine(), s => s.hours);
      const pay = byRegion(mine(), s => s.salary);
      const rows = [...hours.map(([region, h], i) => [region, String(h), region, masked ? "" : pay[i]![1].toFixed(2)]), ["Grand totals", String(sum(hours.map(h => h[1]))), "Grand totals", masked ? "" : sum(pay.map(p => p[1])).toFixed(2)]];
      await expect
        .poll(async () => {
          const at = await sheetCells(page);
          return Array.from({ length: 7 }, (_, i) => ["A", "B", "D", "E"].map(c => at.get(`${c}${i + 2}`) ?? "")).filter(r => r.some(cell => cell !== ""));
        }, { timeout: 60_000 })
        .toEqual(rows);
      await expect(page.getByRole("button", { name: "Notes on this pivot" })).toHaveCount(masked ? 1 : 0);

      const grid = (await sheetGrid(page).locator(".dvn-scroller").first().boundingBox())!;
      await page.mouse.dblclick(grid.x + 46 + 120 + 60, grid.y + 24 + 21 + 10);
      const [region] = hours[0]!;
      const behind = mine().filter(s => s.region === region);
      await expect(page.getByRole("tab", { name: `Staff – ${region}` })).toHaveAttribute("aria-selected", "true", { timeout: 30_000 });
      await expect(page.getByText(`${n(behind.length)} rows`).first()).toBeVisible({ timeout: 60_000 });
      await expect
        .poll(async () => (await shown(page.locator('[data-name="workbook-grid-area"]'))).map(r => r.find(cell => cell === region) ?? r.join()).slice(0, 5))
        .toEqual(Array(5).fill(region));
      expect(await seen.leaks(who)).toEqual([]);
      await context.close();
    });

    test("formulas that point at the table and at a pivot", async ({ browser }) => {
      const book = await make("formulas", [sheet("f", "Sums"), sheet("s1", "Data", [table("staff", "Staff")]), sheet("p", "Pivots", [pivot("hours", "Hours", { r: 0, c: 0 }, "sum:hours"), pivot("pay", "Pay", { r: 0, c: 3 }, "sum:salary")])]);
      const none = (column: string) => ({ t: "e", v: "#VALUE!", m: `The column ${column} is masked for you` });
      const five = mine().find(s => s.id === 5);
      const num = (v: number) => ({ t: "n", v: String(v) });
      const first = byRegion(mine(), s => s.hours)[0]!;
      const cases: [string, Json][] = [
        ["=COUNT(Staff[id])", num(mine().length)],
        ["=SUM(Staff[hours])", num(sum(mine().map(s => s.hours)))],
        ["=SUM(Staff[salary])", masked ? none("salary") : num(sum(mine().map(s => s.salary)))],
        ["=MAX(Staff[salary])", masked ? none("salary") : num(Math.max(...mine().map(s => s.salary)))],
        ['=COUNTIF(Staff[salary],">99000")', masked ? none("salary") : num(mine().filter(s => s.salary > 99_000).length)],
        ["=COUNTA(Staff[email])", masked ? none("email") : num(mine().length)],
        [`=COUNTIF(Staff[email],"${staff(5).email}")`, masked ? none("email") : num(five === undefined ? 0 : 1)],
        ['=SUMIF(Staff[region],"east",Staff[hours])', num(sum(mine().filter(s => s.region === "east").map(s => s.hours)))],
        ["=XLOOKUP(5,Staff[id],Staff[status])", five === undefined ? { t: "e", v: "#N/A" } : { t: "s", v: five.status }],
        ["=XLOOKUP(5,Staff[id],Staff[email])", masked ? none("email") : five === undefined ? { t: "e", v: "#N/A" } : { t: "s", v: five.email }],
        ["=Pivots!A2", { t: "s", v: first[0] }],
        ["=Pivots!B2*2", num(first[1] * 2)],
        ["=SUM(Pivots!E2:E2)", num(masked ? 0 : byRegion(mine(), s => s.salary)[0]![1])],
      ];
      await book.ops("f", { op: "set_range", r: 0, c: 0, inputs: cases.map(([formula]) => [formula]) });
      const cells = await book.cells("f");
      for (const [i, [formula, value]] of cases.entries()) expect.soft(cells.get(`A${i + 1}`), formula).toMatchObject(value);

      const { context, page } = await browserOf(browser, who);
      await goTo(page, book);
      await expect.poll(() => valueAt(page, `A${cases.length}`), { timeout: 60_000 }).toBe(String(cases.at(-1)![1].v));
      for (const [i, [formula, value]] of cases.entries()) expect.soft(await valueAt(page, `A${i + 1}`), `${formula} on the screen`).toContain(String(value.v));
      // And one typed on the screen.
      await select(page, "C1");
      await page.keyboard.type("=AVERAGE(Staff[salary])");
      await page.keyboard.press("Enter");
      const average = sum(mine().map(s => s.salary)) / mine().length;
      await expect.poll(() => valueAt(page, "C1"), { timeout: 30_000 }).toMatch(masked ? /^#VALUE!/ : new RegExp(`^${String(Math.floor(average))}`));
      await context.close();
    });

    test("conditional formatting through the API: a colour or `masked`, nothing more", async () => {
      const shared = new Book(api, FX.workbook_id);
      const { session } = await shared.open("staff");
      const window = await shared.window("staff", session, 0, 50);
      const pay = COLUMNS.indexOf("salary");
      const colours = new Map<number, string>(window.cond.cells.filter((c: number[]) => c[1] === pay).map(([r, , style]: number[]) => [r, window.cond.styles[style!].fill]));
      const pivots = await shared.open("pivots");
      const view = await shared.ok("POST", "/tabs/pivots/cells/format-view", { session: pivots.session, range: { r0: 0, c0: 0, r1: 20, c1: 9 } });

      expect(Object.keys(window.cond).sort()).toEqual(["cells", "skipped", "styles"]);
      expect(Object.keys(view).sort()).toEqual(["cells", "rev", "skipped", "styles"]);
      const skipped = (rule: string) => ({ rule, reason: "masked" });
      expect([...window.cond.skipped].sort((a: Json, b: Json) => a.rule.localeCompare(b.rule))).toEqual(masked ? [skipped("t_high"), skipped("t_scale")] : []);
      expect(view.skipped).toEqual(masked ? [skipped("p_pay")] : []);
      for (const style of [...window.cond.styles, ...view.styles]) expect(Object.keys(style).filter(k => !["fill", "color", "b", "i", "u", "strike"].includes(k)), JSON.stringify(style)).toEqual([]);
      if (masked) return expect(colours.size).toBe(0);
      expect(colours.size).toBe(50);
      expect([...colours].filter(([, fill]) => fill === "#ffc7ce").map(([r]) => mine()[r]!.id)).toEqual(mine().slice(0, 50).filter(s => s.salary > 80_000).map(s => s.id));
    });

    test("one formula that cannot read the table leaves the others alone", async () => {
      const book = await make("refused", [sheet("f", "Sums"), sheet("s1", "Data", [table("staff", "Staff")])]);
      await book.ops("f", { op: "set_range", r: 0, c: 0, inputs: [["=COUNT(Staff[id])"], ["=INDEX(Staff[id],3)"]] });
      const cells = await book.cells("f");
      expect(cells.get("A2")).toMatchObject({ t: "e", v: "#VALUE!", m: expect.stringContaining("INDEX works only as") });
      expect(cells.get("A1")).toEqual({ t: "n", v: String(mine().length) });
    });
  });
}
