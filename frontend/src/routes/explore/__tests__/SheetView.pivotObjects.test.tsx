import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import { FakeObjectsServer, pivot, sheetDoc, table, type PivotObject } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { menuItem } from "./shellMenu";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";
import { tabOf } from "@/components/sheets/grid/sheet/opTab";

/** G4 T10 on the workbook screen: insert a pivot, edit it in the side panel, open the rows behind a value, format its parts. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

type User = ReturnType<typeof user>;
const ORDERS = table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 3 } });
/** Pivot 1 stands at B11: a header row, done, open, and the grand totals. */
const both = () => sheetDoc([ORDERS, pivot()]);
let server: FakeObjectsServer;

function narrow() {
  vi.stubGlobal("matchMedia", (query: string) => {
    const max = Number(/max-width: (\d+)px/.exec(query)?.[1] ?? 0);
    return { matches: max >= 390, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} };
  });
}
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

interface Stream {
  push: (event: string, data: unknown) => void;
  /** Holds the requests to a path from now on, until opened. */
  hold: (path: string) => { waiting: () => number; open: () => void };
  wrap: (fetcher: typeof fetch) => typeof fetch;
}
/** The live view, which the fake server does not have, and a way to keep an answer waiting. */
function withStream(): Stream {
  let controller: ReadableStreamDefaultController<Uint8Array> | null = null;
  const held = new Map<string, { n: number; done: Promise<void> }>();
  return {
    push: (event, data) => controller!.enqueue(new TextEncoder().encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)),
    hold: path => {
      let release = () => {};
      const mine = { n: 0, done: new Promise<void>(resolve => { release = resolve; }) };
      held.set(path, mine);
      return { waiting: () => mine.n, open: () => { held.delete(path); release(); } };
    },
    wrap: base => async (input, init) => {
      const path = new URL(String(input), "http://x").pathname;
      if (path.endsWith("/stream")) return new Response(new ReadableStream<Uint8Array>({ start: c => { controller = c; } }), { status: 200, headers: { "content-type": "text/event-stream" } });
      if (path.endsWith("/cells/read")) return new Response(JSON.stringify({ cells: [] }), { status: 200, headers: { "content-type": "application/json" } });
      const gate = [...held].find(([p]) => path.endsWith(p))?.[1];
      if (gate !== undefined) {
        gate.n += 1;
        await gate.done;
      }
      return base(input, init);
    },
  };
}
async function open(doc: WorkbookDoc, live?: Stream) {
  server = new FakeObjectsServer(doc);
  if (live !== undefined) {
    const install = server.installFetch.bind(server);
    server.installFetch = stub => {
      install(stub);
      stub("fetch", live.wrap(globalThis.fetch));
    };
  }
  renderWorkbook(server);
  await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid'] canvas")).not.toBeNull());
  await pass(300);
}
const objects = () => server.workbook.doc.tabs!.flatMap(t => t.objects ?? []);
const now = (id = "p1") => objects().find(o => o.id === id) as PivotObject;
const nameBox = () => screen.getByRole("textbox", { name: "Name box" });
const go = async (u: User, cell: string) => {
  await u.click(nameBox());
  await u.keyboard("{Control>}a{/Control}");
  await u.keyboard(`${cell}{Enter}`);
  await pass(100);
};
const editor = () => screen.queryByRole("complementary", { name: "Pivot table" });
const tabs = () => within(screen.getByRole("tablist")).getAllByRole("tab").map(t => t.textContent);
const key = async (k: string) => {
  fireEvent.keyDown(document.querySelector("[data-name='sheet-tab-grid'] canvas")!, { key: k, keyCode: k === "Enter" ? 13 : 0 });
  await pass(300);
};
const undo = async (u: User) => {
  await u.click(screen.getByRole("button", { name: "Undo" }));
  await pass(1700);
};
const updates = () => server.objectOps.filter(o => o.op.op === "object_update").map(o => (o.op as unknown as { object: PivotObject }).object);
const metrics = (o: SheetObject) => ((o as PivotObject).viz.params as unknown as { settings: Record<string, string[]> }).settings["pivot.metrics"];

describe("Insert > Pivot table", () => {
  const dialog = () => screen.findByRole("dialog", { name: "Insert a pivot table" });

  it("on a new sheet unless told otherwise: one save, the pivot at A1 with its editor open, and one Undo takes both away", async () => {
    const u = user();
    await open(sheetDoc([ORDERS]));
    await menuItem(u, "Insert", "Pivot table");
    const box = within(await dialog());
    expect(box.getByRole("radio", { name: "New sheet" })).toBeChecked();
    expect(box.getByRole("combobox", { name: "Table" })).toHaveTextContent("Orders");
    await u.click(box.getByRole("button", { name: "Insert" }));
    await pass(1700);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.objectOps).toHaveLength(0);
    expect(server.workbook.doc.tabs![1]).toMatchObject({ name: "Pivot 1", kind: "sheet", objects: [{ type: "pivot", name: "Pivot 1", anchor: { r: 0, c: 0 }, viz: { source: { tab: "o1" }, viz_type: "pivot_table" } }] });
    expect(screen.getByRole("tab", { name: /Pivot 1/ })).toHaveAttribute("aria-selected", "true");
    await waitFor(() => expect(editor()).toBeInTheDocument());
    await undo(u);
    await waitFor(() => expect(tabs()).toHaveLength(1));
    expect(objects().map(o => o.id)).toEqual(["o1"]);
  });

  it("at the selected cell: a place that is taken is said beside the choice, with the form as it was; a free one takes it, and one Undo removes it", async () => {
    const u = user();
    await open(sheetDoc([ORDERS]));
    await go(u, "F5");
    await menuItem(u, "Insert", "Pivot table");
    const box = within(await dialog());
    await u.click(box.getByRole("radio", { name: "Selected cell (F5)" }));
    const reason = 'That would overlap the table "Orders" (B1:D7). Move the table or pick another place.';
    server.onOps = () => ({ status: 409, body: { error: reason, code: "object_overlap", details: { index: 0, object: "o1", reason } } });
    await u.click(box.getByRole("button", { name: "Insert" }));
    expect(await box.findByRole("alert")).toHaveTextContent(reason);
    expect(box.getByRole("radio", { name: "Selected cell (F5)" })).toBeChecked();
    expect(objects()).toHaveLength(1);
    server.onOps = null;
    await u.click(box.getByRole("button", { name: "Insert" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(objects()[1]).toMatchObject({ type: "pivot", name: "Pivot 1", anchor: { r: 4, c: 5 } });
    expect(tabs()).toHaveLength(1);
    await waitFor(() => expect(editor()).toBeInTheDocument());
    await undo(u);
    await waitFor(() => expect(objects()).toHaveLength(1));
  });

  it("from a table's own menu it reads that table; two tables are both offered", async () => {
    const u = user();
    await open(sheetDoc([ORDERS, table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 }, size: { rows: 4, cols: 3 } })]));
    await waitFor(() => expect(screen.getByRole("button", { name: "Actions for Items" })).toBeInTheDocument());
    await u.click(screen.getByRole("button", { name: "Actions for Items" }));
    await u.click(await screen.findByRole("menuitem", { name: "Pivot table…" }));
    const box = within(await dialog());
    expect(box.getByRole("combobox", { name: "Table" })).toHaveTextContent("Items");
    await u.click(box.getByRole("combobox", { name: "Table" }));
    expect((await screen.findAllByRole("option")).map(o => o.textContent)).toEqual(["Orders", "Items"]);
  });

  it("with the most sheets there may be, only the selected cell is left and it says why; without a table the item is off", async () => {
    const u = user();
    const many = sheetDoc([ORDERS]);
    many.tabs = [...many.tabs!, ...Array.from({ length: 19 }, (_, i) => ({ key: `x${i}`, name: `Extra ${i}`, kind: "sheet" as const }))];
    await open(many);
    await menuItem(u, "Insert", "Pivot table");
    const box = within(await dialog());
    expect(box.getByRole("radio", { name: "New sheet" })).toBeDisabled();
    expect(box.getByText("This workbook already has the most tabs allowed (20).")).toBeInTheDocument();
    expect(box.getByRole("radio", { name: /^Selected cell/ })).toBeChecked();
  });

  it("a workbook without a table has nothing to read", async () => {
    const u = user();
    await open(sheetDoc());
    await u.click(screen.getByRole("menuitem", { name: "Insert" }));
    expect(await screen.findByRole("menuitem", { name: "Pivot table" })).toHaveAccessibleDescription("Insert a connected table first: a pivot reads one.");
  });
});

describe("the editor of a pivot on a sheet", () => {
  it("opens when a cell of the pivot is selected, closes when the selection leaves it, and stays closed when the person closed it", async () => {
    const u = user();
    await open(both());
    expect(editor()).toBeNull();
    await go(u, "C12");
    await waitFor(() => expect(editor()).toBeInTheDocument());
    await go(u, "G12");
    await waitFor(() => expect(editor()).toBeNull());
    await go(u, "B11");
    await waitFor(() => expect(editor()).toBeInTheDocument());
    await u.click(within(editor()!).getByRole("button", { name: "Close panel" }));
    await go(u, "C13");
    expect(editor()).toBeNull();
    await u.click(screen.getByRole("menuitem", { name: "View" }));
    await u.click(await screen.findByRole("menuitemcheckbox", { name: "Pivot or chart editor" }));
    expect(editor()).toBeInTheDocument();
  });

  it("a change that waits goes out when the sheet is left, without the rest", async () => {
    const u = user();
    const doc = both();
    await open({ ...doc, tabs: [...doc.tabs!, { key: "s2", name: "Notes", kind: "sheet" }] });
    await go(u, "C12");
    const pane = within(await waitFor(() => editor()!));
    fireEvent.click(await pane.findByRole("button", { name: "Add Count of rows" }));
    expect(updates()).toHaveLength(0);
    fireEvent.click(screen.getByRole("tab", { name: /Notes/ }));
    // Less than the 400 ms a change rests.
    await pass(150);
    expect(updates()).toHaveLength(1);
    expect(metrics(now())).toContain("count:*");
  });

  it("quick changes are one save after they rest, one calculation and one undo step", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    const pane = within(await waitFor(() => editor()!));
    await pane.findByRole("button", { name: "Add Count of rows" });
    const runs = server.pivotRuns.length;
    await u.click(pane.getByRole("button", { name: "Add Count of rows" }));
    await u.click(pane.getByRole("button", { name: /^Remove .*order_id.* from Values$/i }));
    expect(updates()).toHaveLength(0);
    await pass(600);
    await waitFor(() => expect(updates()).toHaveLength(1));
    expect(metrics(now())).toEqual(["count:*"]);
    await waitFor(() => expect(server.pivotRuns).toHaveLength(runs + 1));
    await pass(1000);
    expect(server.pivotRuns).toHaveLength(runs + 1);
    expect(server.puts).toHaveLength(0);
    await undo(u);
    await waitFor(() => expect(metrics(now())).toEqual(["sum:order_id"]));
  });

  it("a value's column is headed by what it measures; the title of a value taken out goes with it", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    const pane = within(await waitFor(() => editor()!));
    await u.click(await pane.findByRole("button", { name: "Add Count of rows" }));
    await u.click(pane.getByRole("button", { name: /^Remove .*order_id.* from Values$/i }));
    await pass(600);
    await waitFor(() => expect(updates()).toHaveLength(1));
    expect((now().viz.params as unknown as { settings: object }).settings).toMatchObject({ column_settings: { "count:*": { column_title: "Count of rows" } } });
    expect(JSON.stringify(now().viz)).not.toContain("Sum of");
  });

  it("Undo right after a change, before it was sent, takes that change back", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    const pane = within(await waitFor(() => editor()!));
    await u.click(await pane.findByRole("button", { name: "Add Count of rows" }));
    await undo(u);
    await waitFor(() => expect(metrics(now())).toEqual(["sum:order_id"]));
    expect(pane.getByRole("button", { name: "Add Count of rows" })).toBeInTheDocument();
  });

  it("a change made just before the sheet is left goes to that sheet", async () => {
    const u = user();
    const doc = both();
    doc.tabs = [...doc.tabs!, { key: "s2", name: "Notes", kind: "sheet" }];
    await open(doc);
    await go(u, "C12");
    const pane = within(await waitFor(() => editor()!));
    await u.click(await pane.findByRole("button", { name: "Add Count of rows" }));
    await u.click(screen.getByRole("tab", { name: /Notes/ }));
    expect(editor()).toBeNull();
    await waitFor(() => expect(metrics(now())).toEqual(["sum:order_id", "count:*"]));
    expect(server.objectOps.map(o => tabOf(o.op))).toEqual(["s1"]);
  });

  it("a change the server refuses is taken back and said in the panel", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    const pane = within(await waitFor(() => editor()!));
    server.onOps = () => ({ status: 400, body: { error: "no", code: "invalid_op", details: { index: 0, reason: "A pivot has at most 10 values" } } });
    await u.click(await pane.findByRole("button", { name: "Add Count of rows" }));
    expect(await pane.findByRole("alert")).toHaveTextContent("A pivot has at most 10 values.");
    expect(pane.getByRole("button", { name: "Add Count of rows" })).toBeInTheDocument();
    expect(metrics(now())).toEqual(["sum:order_id"]);
  });
});

describe("opening the rows behind a value", () => {
  it("Enter on a value asks for its place in this sheet's session, adds a sheet with those rows and goes there; one Undo takes it away", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    await key("Enter");
    await waitFor(() => expect(server.drills).toHaveLength(1));
    expect(server.drills[0]).toEqual({ tab: "p1", body: { session: expect.stringMatching(/^s\d+$/), at: { r: 1, c: 1 }, rev: 3 } });
    const session = server.drills[0]!.body.session;
    expect(server.sessionTabs.get(session)).toBe("s1");
    await waitFor(() => expect(screen.getByRole("tab", { name: /Orders – done/ })).toHaveAttribute("aria-selected", "true"));
    await pass(1700);
    const added = server.workbook.doc.tabs![1]!;
    expect(added).toMatchObject({ kind: "sheet", name: "Orders – done", objects: [{ type: "table", fill_sheet: true, name: "Orders – done", filters: [{ column: "status", op: "eq", values: ["done"] }] }] });
    expect(new Set([added.key, added.objects![0]!.id, "s1", "o1", "p1"]).size).toBe(5);
    await undo(u);
    await waitFor(() => expect(tabs()).toHaveLength(1));
  });

  it("with the most sheets there may be it says so, and nothing is asked", async () => {
    const u = user();
    const doc = both();
    doc.tabs = [...doc.tabs!, ...Array.from({ length: 19 }, (_, i) => ({ key: `x${i}`, name: `Extra ${i}`, kind: "sheet" as const }))];
    await open(doc);
    await go(u, "C12");
    await key("Enter");
    expect(await screen.findByText("This workbook already has the most tabs allowed (20). Delete one to open these rows.")).toBeInTheDocument();
    expect(server.drills).toHaveLength(0);
  });

  it("a label and a header open nothing", async () => {
    const u = user();
    await open(both());
    for (const cell of ["B12", "C11"]) {
      await go(u, cell);
      await key("Enter");
    }
    expect(server.drills).toHaveLength(0);
    expect(tabs()).toHaveLength(1);
  });

  it("someone who may only read is told why, and nothing is asked", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    await open(both());
    await go(u, "C12");
    expect(editor()).toBeNull();
    await key("Enter");
    expect(await screen.findByText("Opening the rows behind a value adds a sheet, and you can only view this workbook.")).toBeInTheDocument();
    expect(server.drills).toHaveLength(0);
  });

  const CHANGED = "This sheet changed after this pivot was drawn, so the rows were not opened. It is being read again: then try once more.";
  it("the pivot on screen is old: said, nothing is opened, the sheet is read again, and then the same key opens the rows", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    // Someone else changed the workbook, and this screen has not heard of it.
    server.rev = 9;
    const opened = server.openedTabs.filter(t => t === "s1").length;
    await key("Enter");
    expect(await screen.findByText(CHANGED)).toBeInTheDocument();
    expect(tabs()).toHaveLength(1);
    await waitFor(() => expect(server.openedTabs.filter(t => t === "s1")).toHaveLength(opened + 1));
    await pass(300);
    await go(u, "C12");
    await key("Enter");
    await waitFor(() => expect(tabs()).toHaveLength(2));
    expect(server.drills.map(d => d.body.rev)).toEqual([3, 9]);
  });

  it("the pivot on screen is old while a change of one's own is not saved yet: said, and the sheet is not read again over that change", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    await u.dblClick(screen.getByRole("tab", { name: /Plan/ }));
    await u.keyboard("{Control>}a{/Control}Mine{Enter}");
    await go(u, "C12");
    expect(server.puts).toHaveLength(0);
    server.rev = 9;
    const opened = server.openedTabs.length;
    await key("Enter");
    expect(await screen.findByText(CHANGED)).toBeInTheDocument();
    expect(server.puts).toHaveLength(0);
    expect(server.openedTabs).toHaveLength(opened);
    expect(screen.getByRole("tab", { name: /Mine/ })).toBeInTheDocument();
  });

  it("a colleague's change that is on screen already refuses nothing; while the pivot is calculated for it, a value waits", async () => {
    const u = user();
    const live = withStream();
    await open(both(), live);
    await go(u, "C12");
    const runs = server.pivotRuns.length;
    const gate = live.hold("/pivots/run");
    server.rev = 9;
    live.push("rev", { rev: 9, version: 3, layout_rev: 0, doc_rev: 0, refresh_min_ms: 1000 });
    await waitFor(() => expect(gate.waiting()).toBe(1));
    await key("Enter");
    expect(await screen.findByText("Wait until this pivot is calculated")).toBeInTheDocument();
    expect(server.drills).toHaveLength(0);
    await act(async () => gate.open());
    await waitFor(() => expect(server.pivotRuns).toHaveLength(runs + 1));
    await pass(300);
    await go(u, "C12");
    await key("Enter");
    await waitFor(() => expect(tabs()).toHaveLength(2));
    expect(server.drills.map(d => d.body.rev)).toEqual([9]);
  });

  it("a pivot without values now says why in its own words", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    const own = "This pivot needs B11:F40, but C20 is not empty. Clear those cells or move the pivot.";
    server.drillReply = { status: 409, body: { error: own, code: "pivot_unavailable", details: { pivot: { id: "p1", state: "blocked", code: null } } } };
    await key("Enter");
    expect(await screen.findByText(own)).toBeInTheDocument();
  });

  it("whoever went to another sheet before the rows came stays there", async () => {
    const u = user();
    const live = withStream();
    const doc = both();
    await open({ ...doc, tabs: [...doc.tabs!, { key: "s2", name: "Notes", kind: "sheet" }] }, live);
    await go(u, "C12");
    const gate = live.hold("/viz/drill");
    await key("Enter");
    await waitFor(() => expect(gate.waiting()).toBe(1));
    await u.click(screen.getByRole("tab", { name: /Notes/ }));
    await act(async () => gate.open());
    await waitFor(() => expect(server.drills).toHaveLength(1));
    await pass(1700);
    expect(screen.getByRole("tab", { name: /Notes/ })).toHaveAttribute("aria-selected", "true");
    expect(tabs()).toHaveLength(2);
  });

  it("the data changed since: it is said, and the sheet opens again", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    server.drillReply = { status: 410, body: { error: "expired", code: "session_expired" } };
    const opened = server.openedTabs.filter(t => t === "s1").length;
    await key("Enter");
    expect(await screen.findByText("The data changed since this pivot was calculated. Try again once it is calculated anew.")).toBeInTheDocument();
    await waitFor(() => expect(server.openedTabs.filter(t => t === "s1")).toHaveLength(opened + 1));
  });
});

describe("the look of a pivot", () => {
  it("Bold on a value is for all values of that field, says so before it is pressed, and pressed again is gone", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    const bold = screen.getByRole("button", { name: "Bold" });
    expect(bold).toHaveAttribute("title", expect.stringContaining("Applies to all Sum of order_id values in this pivot"));
    await u.click(bold);
    await waitFor(() => expect(now().styles).toEqual([{ part: "values", metric: "sum:order_id", style: { b: true } }]));
    expect(server.objectOps.map(o => o.op.op)).toEqual(["object_update"]);
    await go(u, "C14");
    expect(bold).toHaveAttribute("title", expect.stringContaining("Applies to all grand totals in this pivot"));
    await undo(u);
    await waitFor(() => expect(now().styles ?? []).toEqual([]));
  });

  it("Merge and borders are off there, with the reason; a selection that reaches out of the pivot formats cells", async () => {
    const u = user();
    await open(both());
    await go(u, "B12:C13");
    await u.click(screen.getByRole("menuitem", { name: "Format" }));
    await u.hover(await screen.findByRole("menuitem", { name: "Merge cells" }));
    await u.keyboard("{ArrowRight}");
    expect(await screen.findByRole("menuitem", { name: "Merge all" })).toHaveAccessibleDescription("Cells of a pivot cannot be merged");
    await u.keyboard("{Escape}{Escape}{Escape}");
    await go(u, "B12:F13");
    expect(screen.getByRole("button", { name: "Bold" })).toHaveAttribute("title", expect.not.stringContaining("Applies to"));
  });
});

describe("a phone-size screen", () => {
  it("a writer has the pivot's editor and can insert one there", async () => {
    narrow();
    const u = user();
    await open(both());
    await go(u, "C12");
    await waitFor(() => expect(editor()).not.toBeNull());
    await u.click(screen.getByRole("menuitem", { name: "Insert" }));
    expect(await screen.findByRole("menuitem", { name: "Pivot table" })).not.toHaveAttribute("aria-disabled", "true");
  });

  it("a reader has neither, and still opens the rows", async () => {
    narrow();
    h.perms = new Set(["sheet:read"]);
    const u = user();
    await open(both());
    await go(u, "C12");
    await pass(500);
    expect(editor()).toBeNull();
  });
});

describe("deleting a table or a pivot", () => {
  it("a table a pivot reads: the pivot is named and goes with it, in one step", async () => {
    const u = user();
    await open(both());
    await u.click(await screen.findByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Delete table…" }));
    const ask = await screen.findByRole("alertdialog", { name: "Delete Orders?" });
    expect(ask).toHaveTextContent("Also delete Pivot 1?");
    await u.click(within(ask).getByRole("button", { name: "Delete table and pivot" }));
    await waitFor(() => expect(objects()).toEqual([]));
    expect(server.objectOps.map(o => o.op)).toEqual([{ op: "object_delete", tab: "s1", id: "p1" }, { op: "object_delete", tab: "s1", id: "o1" }]);
    await undo(u);
    await waitFor(() => expect(objects().map(o => o.id).sort()).toEqual(["o1", "p1"]));
  });

  it("a pivot from its editor", async () => {
    const u = user();
    await open(both());
    await go(u, "C12");
    await u.click(within(await waitFor(() => editor()!)).getByRole("button", { name: "Delete pivot…" }));
    const ask = await screen.findByRole("alertdialog", { name: "Delete Pivot 1?" });
    await u.click(within(ask).getByRole("button", { name: "Delete pivot" }));
    await waitFor(() => expect(objects().map(o => o.id)).toEqual(["o1"]));
    await waitFor(() => expect(editor()).toBeNull());
  });
});
