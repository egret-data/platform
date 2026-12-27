import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pass, renderWorkbook, stubLayout, unstubLayout, user, type Control } from "@/routes/explore/__tests__/objectsHarness";
import { menuItem } from "@/routes/explore/__tests__/shellMenu";
import type { SheetObject } from "@/api/generated/model";
import { FakeObjectsServer, migrated, sheetDoc, SOURCE, table } from "../../grid/__tests__/fakeObjectsServer";
import { baseDoc, type Reply } from "../../grid/__tests__/fakeSheetsServer";
import { withRules } from "../../format/__tests__/fakeRules";
import { OWNER_ONLY_TEXT } from "../../refresh/refreshText";

/** The side pane of a table, on the workbook screen. */
const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) => p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some(x => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

/** Knows the columns of the source `sales.<table>`, as the catalog browser reads them. */
class WithCatalog extends FakeObjectsServer {
  catalog: Record<string, string[]> = {};
  override handle(method: string, url: string, body?: unknown, headers?: Headers): Reply {
    const at = new URL(url, "http://x");
    if (at.pathname.endsWith("/columns")) {
      const names = this.catalog[at.searchParams.get("table") ?? ""];
      return names === undefined ? { status: 404, body: { error: "no such table", code: "not_found" } } : { status: 200, body: names.map(name => ({ name, type: "varchar" })) };
    }
    return super.handle(method, url, body, headers);
  }
}

let server: WithCatalog;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  stubLayout();
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new WithCatalog(sheetDoc([table({ size: { rows: 4, cols: 5 } }), table({ id: "o2", name: "Items", anchor: { r: 12, c: 1 }, size: { rows: 4, cols: 5 } })]));
  server.describes = true;
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

type User = ReturnType<typeof user>;
const box = (id = "o1") => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`)!;
const canvas = (id = "o1") => box(id)?.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']") ?? null;
const now = (id = "o1") => server.objects.find(o => o.id === id) as Extract<SheetObject, { type: "table" }>;
const pane = () => within(screen.getByRole("complementary", { name: "Table options" }));
const noPane = () => expect(screen.queryByRole("complementary", { name: "Table options" })).not.toBeInTheDocument();
const section = (name: string) => within(pane().getByRole("region", { name }));

async function open(control?: Control) {
  renderWorkbook(server, control);
  await waitFor(() => expect(canvas("o1")).not.toBeNull());
  await pass(100);
}
async function goInto(id: string) {
  fireEvent.pointerDown(box(id).querySelector("[data-name='table-object']")!);
  act(() => canvas(id)!.focus());
  await pass(50);
}
async function openPane(u: User, id = "o1") {
  await goInto(id);
  await menuItem(u, "Data", "Table options…");
  await waitFor(() => expect(pane().getByRole("region", { name: now(id).name })).toBeInTheDocument());
}

describe("the side pane of a table", () => {
  it("opens from the caption's menu too, follows the table that is selected, and gives the focus back when closed", async () => {
    const u = user();
    await open();
    await u.click(screen.getByRole("button", { name: "Actions for Orders" }));
    await u.click(await screen.findByRole("menuitem", { name: "Table options…" }));
    expect(pane().getByRole("region", { name: "Orders" })).toBeInTheDocument();
    expect(section("Source").getByText("iceberg.sales.orders")).toBeInTheDocument();
    await goInto("o2");
    expect(pane().getByRole("region", { name: "Items" })).toBeInTheDocument();
    await u.click(pane().getByRole("button", { name: "Close panel" }));
    noPane();
    expect(document.activeElement).not.toBe(document.body);
  });

  it("with several tables and none selected, says to select one", async () => {
    const u = user();
    await open();
    await u.click(screen.getByRole("menuitem", { name: "Data" }));
    expect(await screen.findByRole("menuitem", { name: /^Table options…/ })).toHaveAccessibleDescription("Select a table first");
  });

  it("renames with one op; a name that is taken is refused at the field, and a refusal of the server too, with what was typed", async () => {
    const u = user();
    await open();
    await openPane(u);
    const field = pane().getByRole("textbox", { name: "Name" });
    await u.clear(field);
    await u.type(field, "items{Enter}");
    expect(await pane().findByRole("alert")).toHaveTextContent("Another tab or table is already called “Items”.");
    expect(field).toHaveAccessibleDescription(/already called/);
    expect(server.objectOps).toHaveLength(0);
    await u.clear(field);
    server.onOps = () => ({ status: 400, body: { error: "no", code: "invalid_op", details: { index: 0, reason: "A formula with that name would be too long" } } });
    await u.type(field, "Sales{Enter}");
    await waitFor(() => expect(pane().getByRole("alert")).toHaveTextContent("A formula with that name would be too long."));
    expect(field).toHaveValue("Sales");
    server.onOps = null;
    server.objectOps = [];
    const before = now();
    await u.click(pane().getByRole("button", { name: "Rename" }));
    await waitFor(() => expect(now().name).toBe("Sales"));
    expect(server.objectOps.map(o => o.op)).toEqual([{ op: "object_update", tab: "s1", object: { ...before, name: "Sales" } }]);
    expect(await screen.findByRole("region", { name: "Sales" })).toBeInTheDocument();
    expect(pane().queryByRole("alert")).not.toBeInTheDocument();
  });

  it("lists the columns, hides and moves them, and takes a filter off: each one op on the newest table", async () => {
    const u = user();
    server.workbook = { ...server.workbook, doc: sheetDoc([table({ size: { rows: 4, cols: 5 }, filters: [{ column: "status", op: "eq", values: ["status-1"] }] })]) };
    await open();
    await openPane(u);
    const columns = section("Columns");
    const names = () => columns.getAllByRole("button", { name: /^Options for / }).map(b => b.textContent);
    expect(names()).toEqual(["order_id", "status", "paid", "day", "created"]);
    await u.click(columns.getByRole("button", { name: "Options for status" }));
    await u.click(columns.getByRole("button", { name: "Move left" }));
    await u.click(columns.getByRole("button", { name: "Hide column" }));
    await waitFor(() => expect(now().columns).toMatchObject([{ id: "status", hidden: true }]));
    expect(now().order).toEqual(["status", "order_id", "paid", "day", "created"]);
    expect(names()[0]).toBe("status");
    await u.click(section("Filters").getByRole("button", { name: "Remove filter on status" }));
    await waitFor(() => expect(now().filters).toEqual([]));
    expect(section("Filters").getByText("No filters. Open a column above to add one.")).toBeInTheDocument();
    expect(server.objectOps.map(o => o.op.op)).toEqual(["object_update", "object_update", "object_update"]);
    expect(server.puts).toHaveLength(0);
  });

  it("changes the source: columns it uses and the new one lacks are listed first, and only a second press sends it", async () => {
    const u = user();
    server.workbook = { ...server.workbook, doc: sheetDoc([table({ size: { rows: 4, cols: 5 }, sort: [{ column: "day", dir: "desc" }] })]) };
    server.catalog = { orders_v2: ["order_id", "status"], orders_v3: ["order_id", "day"] };
    await open();
    await openPane(u);
    await u.click(section("Source").getByRole("button", { name: "Change source…" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Change the table's source" }));
    // As it is now, and no name is asked: the table has one.
    const name = dialog.getByRole("textbox", { name: "Table" });
    expect(name).toHaveValue("orders");
    expect(dialog.queryByRole("textbox", { name: /name/i })).not.toBeInTheDocument();
    await u.type(name, "_v2");
    await u.click(dialog.getByRole("button", { name: "Change source" }));
    expect(await dialog.findByRole("alert")).toHaveTextContent("The new source has no day.");
    expect(server.objectOps).toHaveLength(0);
    // Another source is another question.
    await u.clear(name);
    await u.type(name, "orders_v3");
    expect(dialog.queryByRole("alert")).not.toBeInTheDocument();
    await u.clear(name);
    await u.type(name, "orders_v2");
    const opened = server.openedTabs.filter(t => t === "o1").length;
    await u.click(dialog.getByRole("button", { name: "Change anyway" }));
    await waitFor(() => expect(now().source).toEqual({ ...SOURCE, table: "orders_v2" }));
    expect(now().sort).toEqual([{ column: "day", dir: "desc" }]);
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await waitFor(() => expect(server.openedTabs.filter(t => t === "o1").length).toBe(opened + 1));
    expect(section("Source").getByText("iceberg.sales.orders_v2")).toBeInTheDocument();
  });

  it("a column only a conditional formatting rule colours counts too, also when the rule is added after the sheet was opened", async () => {
    const u = user();
    const rules = withRules(server);
    server.catalog = { orders_v2: ["order_id"] };
    await open();
    await openPane(u);
    await u.click(section("Source").getByRole("button", { name: "Change source…" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Change the table's source" }));
    await u.type(dialog.getByRole("textbox", { name: "Table" }), "_v2");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await u.click(screen.getByRole("menuitem", { name: "Format" }));
    await u.click(await screen.findByRole("menuitemcheckbox", { name: "Conditional formatting" }));
    await u.click(await screen.findByRole("button", { name: "Add rule" }));
    await u.click(screen.getByRole("checkbox", { name: "status" }));
    await u.type(screen.getByRole("textbox", { name: "Value" }), "5");
    await u.click(screen.getByRole("button", { name: "Save rule" }));
    await waitFor(() => expect(rules.tables.get("o1")).toHaveLength(1));

    await openPane(u);
    await u.click(section("Source").getByRole("button", { name: "Change source…" }));
    const again = within(await screen.findByRole("dialog", { name: "Change the table's source" }));
    await u.type(again.getByRole("textbox", { name: "Table" }), "_v2");
    await u.click(again.getByRole("button", { name: "Change source" }));
    expect(await again.findByRole("alert")).toHaveTextContent("The new source has no status.");
  });

  it("a source this person may not read: said in the dialog, the form kept, the table as it was", async () => {
    const u = user();
    server.catalog = { secret: ["order_id"] };
    await open();
    await openPane(u);
    await u.click(section("Source").getByRole("button", { name: "Change source…" }));
    const dialog = within(await screen.findByRole("dialog"));
    const name = dialog.getByRole("textbox", { name: "Table" });
    await u.clear(name);
    await u.type(name, "secret");
    server.onOps = () => ({ status: 403, body: { error: "You cannot read iceberg.sales.secret.", code: "source_forbidden", object: "iceberg.sales.secret" } });
    await u.click(dialog.getByRole("button", { name: "Change source" }));
    expect(await dialog.findByText(/iceberg\.sales\.secret/)).toBeInTheDocument();
    expect(name).toHaveValue("secret");
    expect(now().source).toEqual(SOURCE);
  });

  it("the table is gone (someone else took it out): the pane closes and the sheet has the focus", async () => {
    const u = user();
    await open();
    await openPane(u);
    const field = pane().getByRole("textbox", { name: "Name" });
    await u.clear(field);
    server.workbook = { ...server.workbook, doc: sheetDoc([now("o2")]) };
    server.rev += 1;
    await u.type(field, "Sales{Enter}");
    await waitFor(noPane);
    await waitFor(() => expect(box()).toBeNull());
    await waitFor(() => expect(document.activeElement?.closest("canvas")).not.toBeNull());
    expect(document.activeElement?.closest("[data-object-id]")).toBeNull();
  });

  it("a table that fills its sheet has the same pane, and its new name is the sheet's too", async () => {
    const u = user();
    server.workbook = { ...server.workbook, doc: migrated(baseDoc()) };
    renderWorkbook(server);
    await waitFor(() => expect(document.querySelector("canvas[data-testid='data-grid-canvas']")).not.toBeNull());
    await menuItem(u, "Data", "Table options…");
    await waitFor(() => expect(section("Columns").getByRole("button", { name: "Options for order_id" })).toBeInTheDocument());
    const field = pane().getByRole("textbox", { name: "Name" });
    await u.clear(field);
    await u.type(field, "Sales{Enter}");
    await waitFor(() => expect(now("t1").name).toBe("Sales"));
    expect(await screen.findByRole("tab", { name: /Sales/ })).toBeInTheDocument();
  });

  it("a viewer reads all of it and can change nothing", async () => {
    h.perms = new Set(["sheet:read"]);
    const u = user();
    server.refreshPolicy = { ...server.refreshPolicy, mode: "manual", can_edit_schedule: false };
    server.workbook = { ...server.workbook, doc: sheetDoc([table({ size: { rows: 4, cols: 5 }, filters: [{ column: "status", op: "eq", values: ["status-1"] }] })]) };
    await open();
    await openPane(u);
    expect(pane().getByText("View only: you can read this table's settings but not change them.")).toBeInTheDocument();
    expect(await section("Refresh").findByText("Manually")).toBeInTheDocument();
    expect(section("Filters").getByText("status is status-1")).toBeInTheDocument();
    for (const name of [/^Rename$/, /Change source/, /Remove filter/, /Refresh now/]) expect(pane().queryByRole("button", { name })).not.toBeInTheDocument();
    expect(pane().queryByRole("textbox")).not.toBeInTheDocument();
    await u.click(section("Columns").getByRole("button", { name: "Options for status" }));
    expect(section("Columns").queryByRole("button", { name: /Hide/ })).not.toBeInTheDocument();
  });
});

describe("refresh from the pane", () => {
  const opened = () => server.openedTabs.slice().sort();

  it.each([["held at it", false], ["whose source keeps no snapshots to hold it at", true]])("a new refresh point, tables %s: they and the sheet with the formulas that read them open again, once each", async (_name, unpinnable) => {
    server.unpinnable = unpinnable;
    server.refreshPolicy = { ...server.refreshPolicy, mode: "manual", point_at: "2026-12-25T00:30:00Z" };
    const u = user();
    await open();
    await openPane(u);
    await pass(300);
    server.openedTabs = [];
    await u.click(await section("Refresh").findByRole("button", { name: "Refresh now" }));
    await waitFor(() => expect(section("Refresh").getByRole("status")).toHaveTextContent("Data refreshed."));
    await waitFor(() => expect(opened()).toEqual(["o1", "o2", "s1"]));
    await pass(500);
    expect(opened()).toEqual(["o1", "o2", "s1"]);
    expect(server.refreshRuns).toBe(1);
  });

  it("without a refresh point, Refresh now and Data > Refresh read them again and start no run", async () => {
    const u = user();
    await open();
    await openPane(u);
    await pass(300);
    server.openedTabs = [];
    await u.click(await section("Refresh").findByRole("button", { name: "Refresh now" }));
    await waitFor(() => expect(opened()).toEqual(["o1", "o2", "s1"]));
    server.openedTabs = [];
    await menuItem(u, "Data", "Refresh");
    await waitFor(() => expect(opened()).toEqual(["o1", "o2", "s1"]));
    await pass(500);
    expect(opened()).toHaveLength(3);
    expect(server.refreshRuns).toBe(0);
  });

  it("a failed run names the table by its name; the settings opened from here show a schedule that is not theirs as off, with the reason", async () => {
    const status = { state: "failed" as const, at: "2026-12-26T02:30:00Z", via: "schedule" as const, tabs: [{ key: "o2", code: "source_error", message: "The source did not answer." }] };
    server.refreshPolicy = { ...server.refreshPolicy, mode: "manual", status, can_edit_schedule: false };
    const u = user();
    await open();
    await openPane(u);
    expect(await section("Refresh").findByRole("listitem")).toHaveTextContent("Items: The source did not answer.");
    expect(section("Refresh").getByText(OWNER_ONLY_TEXT)).toBeInTheDocument();
    await u.click(section("Refresh").getByRole("button", { name: "Refresh settings…" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Refresh settings" }));
    expect(await dialog.findByRole("radio", { name: "On a schedule" })).toBeDisabled();
    expect(dialog.getByText(OWNER_ONLY_TEXT)).toBeInTheDocument();
    expect(dialog.getByRole("listitem")).toHaveTextContent("Items: The source did not answer.");
  });
});
