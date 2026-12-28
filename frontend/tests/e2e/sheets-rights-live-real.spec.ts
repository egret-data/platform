import { expect, test } from "@playwright/test";
import {
  Book, RIGHTS_ENABLED, address, box, browserOf, columnMenu, filterBy, forbiddenIn, goTo, pivot, record, rowCount, rowsOf, select, sheet, sheetCells, showTab, shown, signIn, sum, table, valueAt,
} from "./sheetsRightsReal";

/**
 * Two browsers on one workbook: `sheets_all` edits, a person with a mask or a row filter watches. Nothing that is hidden from the watcher
 * may reach their browser: every API answer, every event of the live stream and the page itself are searched for the seeded values.
 * Opt-in: `just sheets-e2e-start`, then `just sheets-e2e-test`.
 */
test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED, "opt-in: just sheets-e2e-test");
test.setTimeout(180_000);

for (const who of ["masked", "north"] as const) {
  test(`sheets_all edits while sheets_${who} watches`, async ({ browser }) => {
    const all = await signIn("all");
    const scale = { kind: "scale", min: { kind: "min", color: "#f8696b" }, max: { kind: "max", color: "#63be7b" } };
    const book = await Book.make(all, `live ${who}`, [
      sheet("s1", "Staff", [table("staff", "Staff")]),
      sheet("n", "Notes"),
      sheet("p", "Pivots", [pivot("hours", "Hours", { r: 0, c: 0 }, "sum:hours"), pivot("pay", "Pay", { r: 0, c: 3 }, "sum:salary")]),
    ]);
    await book.ops("s1", { op: "cond_insert", at: 0, object: "staff", rule: { id: "pay", target: { kind: "columns", columns: ["salary"] }, when: scale } });
    await book.ok("PUT", "/tables/staff/row-key", { columns: ["id"] });
    const [a, b] = await Promise.all([browserOf(browser, "all"), browserOf(browser, who)]);
    const [edits, seen] = await Promise.all([record(a.page), record(b.page)]);
    await Promise.all([a, b].map(async ({ page }) => {
      await goTo(page, book);
      await expect(rowCount(page)).toContainText("rows", { timeout: 60_000 });
    }));
    const mine = rowsOf(who);
    const masked = who === "masked";
    await expect.poll(async () => (await shown(box(b.page)))[0]?.[0]).toBe(String(mine[0]!.id));

    // A formula over the salaries and one that finds an address: typed by one, calculated for the other under their own rights.
    // Looking at a sheet takes no control, so the watcher may be there first.
    await showTab(b.page, "Notes");
    await showTab(a.page, "Notes");
    const typed = [["A1", "=SUM(Staff[salary])"], ["A2", "=XLOOKUP(5,Staff[id],Staff[email])"], ["A3", "=MAX(Staff[salary])"], ["A4", "typed by all"]] as const;
    for (const [at, input] of typed) {
      await select(a.page, at);
      await a.page.keyboard.type(input);
      await a.page.keyboard.press("Enter");
      await expect.poll(() => valueAt(a.page, at), { timeout: 30_000 }).not.toBe("");
    }
    const own = masked ? ["#VALUE!", "#VALUE!", "#VALUE!"] : [String(sum(mine.map(s => s.salary))), "#N/A", String(Math.max(...mine.map(s => s.salary)))];
    await expect.poll(() => valueAt(b.page, "A4"), { timeout: 60_000 }).toBe("typed by all");
    for (const [i, value] of own.entries()) await expect.poll(() => valueAt(b.page, `A${i + 1}`), { timeout: 30_000 }).toContain(value);
    // Copied inside the workbook the formula goes along, not the writer's value.
    await select(a.page, "A1");
    await a.page.keyboard.press("ControlOrMeta+c");
    await select(a.page, "C1");
    await a.page.keyboard.press("ControlOrMeta+v");
    await expect.poll(() => valueAt(b.page, "C1"), { timeout: 30_000 }).toContain(own[0]);

    // Sorted and filtered by the masked column.
    await Promise.all([showTab(a.page, "Staff"), showTab(b.page, "Staff")]);
    await expect(rowCount(a.page)).toContainText("rows", { timeout: 30_000 });
    await columnMenu(a.page, "salary", "Sort Z → A");
    await expect.poll(async () => Number((await shown(box(a.page)))[0]?.[3]), { timeout: 45_000 }).toBe(99_999.25);
    if (!masked) await expect.poll(async () => Number((await shown(box(b.page)))[0]?.[3]), { timeout: 45_000 }).toBe(Math.max(...mine.map(s => s.salary)));
    await filterBy(a.page, "salary", "is greater than", "65000");
    const left = masked ? 0 : mine.filter(s => s.salary > 65_000).length;
    await expect(rowCount(b.page)).toHaveText(`${left.toLocaleString("en-US")} rows`, { timeout: 60_000 });
    await a.page.getByRole("button", { name: "Undo", exact: true }).click();
    await expect(rowCount(b.page)).toHaveText(`${mine.length.toLocaleString("en-US")} rows`, { timeout: 60_000 });

    // A comment on a row in the east that names the watcher.
    const secret = `about row five ${Date.now().toString(36)}`;
    const { session } = await book.open("staff");
    const people = (await book.ok("GET", `/mention-candidates?q=sheets_${who}`)).people;
    await book.ok("POST", "/comments", { rev: await book.rev(), anchor: { kind: "table_row", object: "staff", session, key: ["5"], column: null }, body: `@[${people[0].id}] ${secret}`, mentions: [people[0].id] });
    await book.ok("POST", "/comments", { rev: await book.rev(), anchor: { kind: "table_row", object: "staff", session, key: ["4"], column: null }, body: "about row four", mentions: [] });
    const heard = () => seen.answers.filter(r => r.url.includes("/comments/rows")).map(r => r.text).join();
    await expect.poll(heard, { timeout: 60_000 }).toContain("about row four");
    if (masked) await expect.poll(heard, { timeout: 30_000 }).toContain(secret);

    // The pivots, which both have not opened yet.
    await showTab(b.page, "Pivots");
    await select(b.page, "A15");
    await expect.poll(async () => (await sheetCells(b.page)).get("A2"), { timeout: 60_000 }).toBe(masked ? "east" : "north");
    const cells = await sheetCells(b.page);
    if (masked) expect([2, 3, 4, 5, 6].map(r => cells.get(address(r - 1, 4)))).toEqual(Array(5).fill(undefined));

    // The search finds what it should in the writer's browser, and the watcher's stream did say that things changed.
    expect((await edits.leaks(who)).length).toBeGreaterThan(0);
    expect(forbiddenIn(who, JSON.stringify(edits.answers)).length).toBeGreaterThan(10);
    expect(seen.stream.join("")).toMatch(/event: ?rev/);
    expect(seen.stream.join("")).toMatch(/event: ?comments/);
    expect(await seen.leaks(who)).toEqual([]);
    if (!masked) expect(JSON.stringify([seen.answers, seen.stream])).not.toContain(secret);

    await Promise.all([a.context.close(), b.context.close()]);
    await all.trash(book.id);
    await all.dispose();
  });
}
