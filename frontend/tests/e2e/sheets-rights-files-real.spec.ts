import { readFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import {
  Book, COLUMNS, FX, PEOPLE, RIGHTS_ENABLED, SHEETS, address, box, browserOf, emailOf, forbiddenIn, goTo, menu, readCsv, readXlsx, record, rowCount, rowsOf, salaryOf, select, sheet, sheetCells, showTab, shown, signIn, sum, table, unzip, type Person, type Staff,
} from "./sheetsRightsReal";
import type { Api, Json } from "./sheetsS2Real";

/**
 * How values leave a connected table: rows copied into cells, files, comments on rows. Each of the four people of `deploy/sheets-e2e`,
 * real server and Trino. Opt-in: `just sheets-e2e-start`, then `just sheets-e2e-test`.
 */
test.describe.configure({ mode: "parallel" });
test.skip(!RIGHTS_ENABLED, "opt-in: just sheets-e2e-test");
test.setTimeout(120_000);

const EXPORTERS = PEOPLE.filter(p => p !== "noexport");
const few = (id: string, name: string, upTo: number) => table(id, name, { filters: [{ column: "id", op: "le", values: [String(upTo)] }] });
/** A row of the table as plain texts, without the date. */
const line = (who: Person, s: Staff) => [String(s.id), s.region, emailOf(who, s), String(salaryOf(who, s) ?? ""), String(s.hours), s.status];

const people = {} as Record<Person, Api>;
const made: Book[] = [];
test.beforeEach(async () => {
  await Promise.all(PEOPLE.map(async who => void (people[who] = await signIn(who))));
});
test.afterEach(async () => {
  for (const book of made.splice(0)) await book.api.trash(book.id);
  await Promise.all(PEOPLE.map(who => people[who].dispose()));
});
const make = async (who: Person, name: string, tabs: Json[]) => {
  made.push(await Book.make(people[who], `${name} ${who}`, tabs));
  return made.at(-1)!;
};

async function extract(book: Book, link: string | null, at = { r: 0, c: 9 }): Promise<{ status: number; body: Json; preview: Json }> {
  const { session } = await book.open("few");
  const asked = await book.call("POST", "/tabs/x/extract/preview", { object: "few", source_session: session, mode: link === null ? "extract" : "update", at: link === null ? at : null, header: true, extract_id: link });
  if (asked.status !== 200) return { status: asked.status, body: asked.body, preview: null };
  const reviewed = { source_session: session, review: asked.body.review, skip_columns: asked.body.masked, accept_unknown: asked.body.unknown };
  const done = await book.api.ops(book.id, "x", null, [link === null ? { op: "extract", object: "few", at, header: true, link: true, ...reviewed } : { op: "extract_update", id: link, ...reviewed }]);
  return { status: done.status, body: done.body, preview: asked.body };
}
/** The block at J1, header first. */
async function block(book: Book): Promise<string[][]> {
  const cells = await book.cells("x");
  return Array.from({ length: 9 }, (_, r) => Array.from({ length: 6 }, (_, c) => String(cells.get(address(r, 9 + c))?.v ?? ""))).filter(row => row.some(cell => cell !== ""));
}

for (const who of EXPORTERS) {
  test(`sheets_${who} extracts rows to cells: only the rows and columns they see, and says which are left out`, async ({ browser }) => {
    const book = await make(who, "extract", [sheet("x", "Extract", [few("few", "Few", 8)])]);
    const { context, page } = await browserOf(browser, who);
    const seen = await record(page);
    await goTo(page, book);
    const mine = rowsOf(who).filter(s => s.id <= 8);
    await expect(rowCount(page, "few")).toHaveText(`${mine.length} rows`, { timeout: 60_000 });
    await page.getByRole("button", { name: "Actions for Few" }).click();
    await page.getByRole("menuitem", { name: "Extract to cells…" }).click();
    const dialog = page.getByRole("dialog", { name: "Extract Few to cells" });
    await dialog.getByRole("textbox", { name: "First cell" }).fill("J1");
    await dialog.getByRole("checkbox", { name: "Keep a link so I can update it" }).click();
    await expect(dialog.getByRole("status")).toHaveText(`${mine.length} rows and ${who === "masked" ? 5 : 7} columns. Rows you cannot see are not included.`);
    await expect(dialog.getByText("Left out because they are masked for you: email, salary.")).toHaveCount(who === "masked" ? 1 : 0);
    await dialog.getByRole("button", { name: "Extract", exact: true }).click();
    await expect(dialog).toBeHidden({ timeout: 30_000 });
    const keep = (row: string[]) => (who === "masked" ? [row[0]!, row[1]!, row[4]!, row[5]!] : row);
    await expect.poll(async () => (await block(book)).map(row => row.slice(0, keep(row).length))).toEqual([keep([...COLUMNS.slice(0, 6)]), ...mine.map(s => keep(line(who, s)))]);
    expect(await seen.leaks(who)).toEqual([]);
    await context.close();
  });
}

test("a linked extract made by sheets_all and updated by each person holds what that person sees", async () => {
  const book = await make("all", "update", [sheet("x", "Extract", [few("few", "Few", 8)])]);
  const first = await extract(book, null);
  expect(first.status, JSON.stringify(first.body)).toBe(200);
  const link = (await book.open("x")).sheet.extracts[0].id as string;
  const head = [...COLUMNS.slice(0, 6)] as string[];
  const holds = (who: Person) => [head, ...rowsOf(who).filter(s => s.id <= 8).map(s => (who === "masked" ? line(who, s).map((cell, i) => (i === 2 || i === 3 ? "" : cell)) : line(who, s)))];
  expect(await block(book)).toEqual(holds("all"));
  for (const who of ["masked", "north", "all"] as const) {
    const done = await extract(book.as(people[who]), link);
    expect(done.status, `${who}: ${JSON.stringify(done.body)}`).toBe(200);
    expect(done.preview.blank).toEqual(who === "masked" ? ["email", "salary"] : []);
    // The columns keep their places; a masked one keeps its name or not, but no value.
    const now = await block(book);
    expect(now.slice(1), who).toEqual(holds(who).slice(1));
  }
  const refused = await extract(book.as(people.noexport), link);
  expect([refused.status, refused.body.code]).toEqual([403, "extract_forbidden"]);
  expect((await block(book)).slice(1)).toEqual(holds("all").slice(1));
});

test("sheets_noexport: extract, update and every download are refused, on the screen and by the server", async ({ browser }) => {
  const book = await make("noexport", "refused", [sheet("x", "Extract", [few("few", "Few", 8)])]);
  const { context, page } = await browserOf(browser, "noexport");
  await goTo(page, book);
  await expect(rowCount(page, "few")).toHaveText("8 rows", { timeout: 60_000 });
  await page.getByRole("button", { name: "Actions for Few" }).click();
  for (const name of ["Extract to cells…", "Explode table…"]) {
    await expect(page.getByRole("menuitem", { name })).toHaveAttribute("aria-disabled", "true");
    await expect(page.getByRole("menuitem", { name })).toHaveAccessibleDescription(/^You can edit this workbook but not copy its data into cells/);
  }
  await page.keyboard.press("Escape");
  await page.getByRole("tab", { name: "Extract" }).click({ button: "right" });
  await expect(page.getByRole("menuitem", { name: "Rename" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: /^Download/ })).toHaveCount(0);
  await context.close();

  const preview = await extract(book, null);
  expect([preview.status, preview.body.code]).toEqual([403, "extract_forbidden"]);
  // Without asking first, as a script would.
  const { session } = await book.open("few");
  const forced = await book.api.ops(book.id, "x", null, [{ op: "extract", object: "few", at: { r: 0, c: 9 }, header: true, link: true, source_session: session, review: "none", skip_columns: [], accept_unknown: [] }]);
  expect([forced.status, forced.body.code]).toEqual([403, "extract_forbidden"]);
  for (const key of ["x", "few"]) {
    for (const format of ["csv", "xlsx"]) {
      const reply = await book.call("POST", `/tabs/${key}/export`, { format, scope: "tab", session: null });
      expect([reply.status, reply.body.code], `${key} ${format}`).toEqual([403, "export_forbidden"]);
    }
  }
  expect((await book.open("x")).sheet.cells).toEqual([]);
});

for (const who of EXPORTERS) {
  test.describe(`files of sheets_${who}`, () => {
    // One after another: a person has two downloads at a time.
    test.describe.configure({ mode: "default" });
    test(`sheets_${who} downloads a sheet as CSV and as Excel: what the screen shows`, async ({ browser }) => {
      // A copy of the stack's workbook: a sheet that one person opens is the one the others start on.
      const copy = await people[who].call("POST", `${SHEETS}/${FX.workbook_id}/duplicate`, { name: `rights files ${who}` });
      expect(copy.status, JSON.stringify(copy.body)).toBe(201);
      const book = new Book(people[who], copy.body.id);
      made.push(book);
      const { context, page } = await browserOf(browser, who);
      await goTo(page, book);
      await expect(page.getByRole("tab", { name: "Pivots" })).toBeVisible({ timeout: 60_000 });
      for (const [tab, corner] of [["Pivots", "A20"], ["Cells", "H20"], ["Extract", "P1"]] as const) {
        await showTab(page, tab);
        await select(page, corner);
        let screen = new Map<string, string>();
        await expect
          .poll(async () => {
            const before = screen;
            screen = await sheetCells(page);
            return screen.size > 0 && screen.size === before.size && ![...screen.values()].includes("#N/A");
          }, { timeout: 60_000, intervals: [700] })
          .toBe(true);
        const get = async (item: string) => {
          const file = page.waitForEvent("download", { timeout: 45_000 });
          await (await menu(page, "File", item)).click();
          return readFileSync(await (await file).path());
        };
        const csv = await get("Export tab as CSV");
        const xlsx = await get("Export tab as Excel (.xlsx)");
        // The first line of a CSV of a sheet is the column letters.
        const inCsv = new Map(readCsv(csv).slice(1).flatMap((row, r) => row.map((cell, c): [string, string] => [address(r, c), cell])).filter(([, cell]) => cell !== ""));
        const inXlsx = readXlsx(xlsx);
        const same = (a: string | undefined, b: string) => a === b || (a !== undefined && a !== "" && Number(a) === Number(b.replace(/,/g, "")));
        for (const [at, text] of screen) {
          // The date column of an extract is a formatted number: the file holds the number.
          if (tab === "Extract" && at.startsWith("P") && at !== "P1") continue;
          expect.soft(same(inCsv.get(at), text), `${tab} ${at}: "${text}" on screen, "${inCsv.get(at)}" in the CSV`).toBe(true);
          expect.soft(same(inXlsx.get(at), text), `${tab} ${at}: "${text}" on screen, "${inXlsx.get(at)}" in the Excel file`).toBe(true);
        }
        // A table longer than its place runs on in the CSV; in the Excel file its other rows are on a worksheet of their own.
        const own = (cells: Iterable<[string, string]>) => [...cells].filter(([at, v]) => v !== "" && (tab !== "Extract" || at >= "J")).map(([at]) => at).sort();
        expect(own(inCsv), `${tab}: the two files hold the same cells`).toEqual(own(inXlsx));
        if (tab !== "Extract") {
          // The extract is plain cells that its author chose to show; everything else is under this person's rights.
          expect(forbiddenIn(who, csv.toString("utf8"))).toEqual([]);
          for (const [part, text] of unzip(xlsx)) expect(forbiddenIn(who, text), `${tab} ${part}`).toEqual([]);
        }
      }
      await context.close();
    });

    test(`sheets_${who} exports the connected table itself: every row they see, no other`, async ({ browser }) => {
      const book = await make(who, "table file", [sheet("s1", "Staff", [table("staff", "Staff")]), sheet("x", "Few", [few("few", "Few", 200)])]);
      const mine = rowsOf(who);
      const { job, file } = await book.download("staff", "csv");
      const rows = readCsv(file);
      expect(rows[0]).toEqual([...COLUMNS]);
      expect([job.rows_written, job.truncated, rows.length - 1]).toEqual([mine.length, false, mine.length]);
      const wrong = rows.slice(1).findIndex((row, i) => row.slice(0, 6).join("\t") !== line(who, mine[i]!).join("\t"));
      expect(wrong === -1 ? null : { file: rows[wrong + 1], table: line(who, mine[wrong]!) }).toBeNull();

      const styled = (await book.download("few", "xlsx")).file;
      const cells = readXlsx(styled);
      const some = mine.filter(s => s.id <= 200);
      const inFile = some.map((_, i) => Array.from({ length: 6 }, (_, c) => cells.get(address(i + 1, c)) ?? ""));
      expect(inFile).toEqual(some.map(s => line(who, s)));
      expect([...cells.keys()].filter(at => at.startsWith("A"))).toHaveLength(some.length + 1);
      for (const [part, text] of unzip(styled)) expect(forbiddenIn(who, text), part).toEqual([]);

      // The rows of the file are the ones on the screen.
      const { context, page } = await browserOf(browser, who);
      await goTo(page, book);
      await expect.poll(async () => (await shown(box(page))).slice(0, 8), { timeout: 60_000 }).toEqual(rows.slice(1, 9));
      await context.close();
    });

    test(`sheets_${who} exports the sheet tables are on: every row they see, no other`, async () => {
      // Staff is longer than its place and nothing stands below it; Few fits; the formulas read both.
      const book = await make(who, "sheet file", [sheet("x", "Report", [table("staff", "Staff", { anchor: { r: 3, c: 0 } }), { ...few("few", "Few", 8), anchor: { r: 3, c: 9 } }])]);
      await book.ops("x", { op: "set", r: 0, c: 0, input: "=SUM(Staff[hours])" }, { op: "set", r: 0, c: 1, input: "=SUM(Staff[salary])" }, { op: "set", r: 0, c: 2, input: "=COUNTA(Few[id])" });
      const mine = rowsOf(who);
      const some = mine.filter(s => s.id <= 8);
      const wrongRow = (rows: string[][]) => {
        const at = rows.findIndex((row, i) => row.slice(0, 6).join("\t") !== line(who, mine[i]!).join("\t"));
        return at === -1 ? null : { file: rows[at], table: line(who, mine[at]!) };
      };
      const rowsIn = (cells: Map<string, string>, r0: number, c0: number, n: number) => Array.from({ length: n }, (_, r) => Array.from({ length: 6 }, (_, c) => cells.get(address(r0 + r, c0 + c)) ?? ""));
      // A formula counts every row of the source this person may read, not those the table's own filter leaves. Over a masked column it has no number.
      const totals = [sum(mine.map(s => s.hours)), who === "masked" ? NaN : sum(mine.map(s => s.salary)), mine.length];
      const counted = 1 + mine.length + some.length;

      const csv = await book.download("x", "csv");
      const [, ...lines] = readCsv(csv.file);
      expect(lines[0]!.slice(0, 3).map(Number)).toEqual(totals);
      expect([lines[3]![0], lines[3]![9]]).toEqual(["Staff", "Few"]);
      expect(lines[4]!.slice(0, 7)).toEqual([...COLUMNS]);
      const staffRows = lines.slice(5).map(row => row.slice(0, 7));
      expect(staffRows).toHaveLength(mine.length);
      expect(wrongRow(staffRows)).toBeNull();
      expect(lines.slice(5, 5 + some.length).map(row => row.slice(9, 15))).toEqual(some.map(s => line(who, s)));
      expect(lines.slice(5 + some.length).every(row => row.slice(7).every(cell => cell === ""))).toBe(true);
      expect([csv.job.rows_written, csv.job.truncated, csv.job.warnings ?? []]).toEqual([counted, false, []]);
      // The same numbers from the rows of the file.
      expect(sum(staffRows.map(row => Number(row[4])))).toBe(totals[0]);
      expect(sum(staffRows.map(row => Number(row[3])))).toBe(who === "masked" ? 0 : totals[1]);

      const xlsx = await book.download("x", "xlsx");
      const front = readXlsx(xlsx.file);
      expect(["A1", "B1", "C1"].map(at => Number(front.get(at)))).toEqual(totals);
      expect(front.get("A4")).toBe(`Staff: first 12 of ${mine.length.toLocaleString("en-US")} rows. All rows are on the sheet "Staff".`);
      expect(front.get("J4")).toBe("Few");
      expect(rowsIn(front, 5, 0, 12)).toEqual(mine.slice(0, 12).map(s => line(who, s)));
      expect(rowsIn(front, 5, 9, some.length)).toEqual(some.map(s => line(who, s)));
      const all = readXlsx(xlsx.file, 2);
      expect(COLUMNS.map((_, c) => all.get(address(0, c)))).toEqual([...COLUMNS]);
      expect(wrongRow(rowsIn(all, 1, 0, mine.length))).toBeNull();
      expect(all.get(address(mine.length + 1, 0))).toBeUndefined();
      expect([xlsx.job.rows_written, xlsx.job.truncated, xlsx.job.warnings ?? []]).toEqual([counted, false, []]);

      expect(forbiddenIn(who, csv.file.toString("utf8"))).toEqual([]);
      for (const [part, text] of unzip(xlsx.file)) expect(forbiddenIn(who, text), part).toEqual([]);
    });

    test(`sheets_${who} exports a sheet whose table has cells below it: its first rows, and a word about the rest`, async () => {
      const book = await make(who, "first rows", [sheet("x", "Report", [table("staff", "Staff")])]);
      await book.ops("x", { op: "set", r: 20, c: 0, input: "below" });
      const mine = rowsOf(who).slice(0, 12);
      const csv = await book.download("x", "csv");
      const [, ...lines] = readCsv(csv.file);
      expect(lines[0]![0]).toBe("Staff: first 12 rows");
      expect(lines.slice(2, 14).map(row => row.slice(0, 6))).toEqual(mine.map(s => line(who, s)));
      expect([lines.length, lines[20]![0]]).toEqual([21, "below"]);
      expect((csv.job.warnings ?? []).map((w: Json) => [w.code, w.count])).toEqual([["table_rows_not_exported", 12]]);
      expect(JSON.stringify(csv.job.warnings)).not.toMatch(/60,?000|15,?000/);
      const xlsx = await book.download("x", "xlsx");
      expect(readXlsx(xlsx.file).get("A21")).toBe("below");
      expect(xlsx.job.warnings ?? []).toEqual([]);
      expect(forbiddenIn(who, csv.file.toString("utf8"))).toEqual([]);
    });
  });
}

test("comments on cells and rows, and who is told of a mention", async () => {
  const book = await make("all", "comments", [sheet("s1", "Staff", [table("staff", "Staff")]), sheet("c", "Notes")]);
  await book.ok("PUT", "/tables/staff/row-key", { columns: ["id"] });
  const refused = await book.as(people.masked).call("PUT", "/tables/staff/row-key", { columns: ["email"] });
  expect([refused.status, refused.body.code]).toEqual([400, "invalid_input"]);
  const sessions = Object.fromEntries(await Promise.all(PEOPLE.map(async who => [who, (await book.as(people[who]).open("staff")).session]))) as Record<Person, string>;
  const rowOf = (who: Person, key: string) => ({ kind: "table_row", object: "staff", session: sessions[who], key: [key], column: null });
  const say = async (who: Person, anchor: Json, body: string, mentions: string[] = []) => book.as(people[who]).call("POST", "/comments", { rev: await book.rev(), anchor, body, mentions });
  const ids = Object.fromEntries((await book.ok("GET", "/mention-candidates?q=sheets")).people.map((p: Json) => [p.name.replace("sheets_", ""), p.id])) as Record<Person, string>;
  // The older specs may have people of their own on this stack.
  expect(Object.keys(ids)).toEqual(expect.arrayContaining([...PEOPLE]));

  const cell = await say("masked", { kind: "cell", tab: "c", r: 1, c: 1 }, "on a cell");
  const four = await say("north", rowOf("north", "4"), "on row 4");
  const five = await say("all", rowOf("all", "5"), `@[${ids.masked}] and @[${ids.north}], on row 5`, [ids.masked, ids.north]);
  expect([cell.status, four.status, five.status], JSON.stringify([cell.body, four.body, five.body])).toEqual([201, 201, 201]);
  const none = await say("north", rowOf("north", "5"), "a row they do not see");
  expect([none.status, none.body.code]).toEqual([404, "row_not_found"]);

  for (const who of PEOPLE) {
    const theirs = book.as(people[who]);
    const seesFive = who !== "north";
    const [cells, rows, thread, reply, mentions] = [
      await theirs.ok("GET", "/comments"),
      await theirs.ok("GET", `/comments/rows?object=staff&session=${sessions[who]}`),
      await theirs.call("GET", `/comments/${five.body.id}`),
      await theirs.call("POST", `/comments/${five.body.id}/replies`, { body: `${who} was here`, mentions: [] }),
      (await people[who].call("GET", `/api/v1/ws/${FX.workspace}/sheets/mentions`)).body.mentions.filter((m: Json) => m.workbook.id === book.id),
    ];
    expect(cells.threads.map((t: Json) => t.comments[0].body), who).toEqual(["on a cell"]);
    expect(rows.threads.map((t: Json) => t.anchor.key.values[0]).sort(), who).toEqual(seesFive ? ["4", "5"] : ["4"]);
    expect(rows.open_count, who).toBe(seesFive ? 2 : 1);
    expect([thread.status, reply.status], who).toEqual(seesFive ? [200, 201] : [404, 404]);
    if (!seesFive) expect(thread.body).toEqual({ error: "This comment was deleted, or you cannot see its row.", code: "comment_gone" });
    // A mention on a row that is hidden from someone does not tell them of it.
    expect(mentions.map((m: Json) => m.thread), who).toEqual(who === "masked" ? [five.body.id] : []);
    const answers = JSON.stringify([cells, rows, thread.body, reply.body, mentions]);
    expect(forbiddenIn(who, answers), who).toEqual([]);
    if (!seesFive) expect(answers).not.toContain("on row 5");
  }
  const offered = await book.ok("POST", "/mention-candidates", { q: "sheets", anchor: rowOf("all", "5") });
  expect(offered.people.map((p: Json) => p.name)).not.toContain("sheets_north");
});

for (const who of PEOPLE) {
  test(`sheets_${who} comments on a row and mentions someone on the screen`, async ({ browser }) => {
    const book = await make(who, "comment", [sheet("s1", "Staff", [table("staff", "Staff")])]);
    await book.ok("PUT", "/tables/staff/row-key", { columns: ["id"] });
    const { context, page } = await browserOf(browser, who);
    const seen = await record(page);
    await goTo(page, book);
    await expect(rowCount(page)).toContainText("rows", { timeout: 60_000 });
    const first = rowsOf(who)[0]!;
    await expect.poll(async () => (await shown(box(page)))[0]?.[0]).toBe(String(first.id));
    const b = (await box(page).boundingBox())!;
    await page.mouse.click(b.x + 60, b.y + 52);
    // The menu is there once the comments of the rows are read, which comes after the rows.
    const onRow = page.getByRole("menuitem", { name: "Comment on this row" });
    await expect(async () => {
      await page.mouse.click(b.x + 60, b.y + 52, { button: "right" });
      await expect(onRow).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 30_000 });
    await onRow.click();
    const text = page.getByRole("textbox", { name: `Comment on Staff, id ${first.id}` });
    await text.pressSequentially("Look at this @sheets_");
    const other = who === "all" ? "sheets_masked" : "sheets_all";
    const offered = page.getByRole("option");
    await expect(offered.filter({ hasText: other })).toBeVisible();
    // Row 1 is in the east: sheets_north cannot be told of it.
    await expect(offered.filter({ hasText: "sheets_north" })).toHaveCount(first.region === "north" ? 1 : 0);
    await offered.filter({ hasText: other }).click();
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    await expect(page.locator("[data-thread-id]", { hasText: "Look at this" })).toContainText(other);
    // The thread is drawn before the server has stored who is named in it.
    const told = async () => (await people[other === "sheets_all" ? "all" : "masked"].call("GET", `/api/v1/ws/${FX.workspace}/sheets/mentions`)).body.mentions.filter((m: Json) => m.workbook.id === book.id);
    await expect.poll(async () => (await told()).length, { timeout: 30_000 }).toBe(1);
    expect(await seen.leaks(who)).toEqual([]);
    await context.close();
  });
}
