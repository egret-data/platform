import { act, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { COLUMNS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { installKeymapScreen, perms, renderScreen, server } from "./keymapHarness";

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.current.has(p) : p.some(x => perms.current.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

// What the canvas is given: the headers, and the text of each cell.
const grids = vi.hoisted(() => ({ last: null as null | Record<string, unknown> }));
vi.mock("@glide-grid", async load => {
  const real = await load<typeof import("@glide-grid")>();
  const { createElement, forwardRef } = await import("react");
  return {
    ...real,
    DataEditor: forwardRef((props: Record<string, unknown>, ref) => {
      grids.last = props;
      return createElement(real.DataEditor as never, { ...props, ref } as never);
    }),
  };
});
const grid = () =>
  grids.last as { columns: { title: string }[]; getCellContent: (at: [number, number]) => { displayData?: string }; onVisibleRegionChanged: (r: object) => void };
const titles = () => grid().columns.map(c => c.title);
const text = (col: number, row: number) => grid().getCellContent([col, row]).displayData;

installKeymapScreen();

/** The session ends on the next window read, and the tab opens again with what `change` left. */
const expireOnce = (change: () => void) => {
  let gone = false;
  server.onWindow = () => {
    if (gone) return null;
    gone = true;
    change();
    return { status: 410, body: { error: "gone", code: "session_expired" } };
  };
};
const opened = async () => {
  const cell = server.cellAt.bind(server);
  // Each row's status is its own, so a value says which row and column it came from.
  server.cellAt = (row, col) => (col === 1 ? { t: "s", v: `status-${row}` } : cell(row, col));
  server.workbook.doc.tabs![0]!.columns = [];
  renderScreen();
  await waitFor(() => expect(text(1, 0)).toBe("status-0"));
  expect(titles()).toEqual(COLUMNS.map(c => c.title));
};
const scrollTo = (y: number) => act(async () => grid().onVisibleRegionChanged({ x: 0, y, width: 3, height: 10 }));

describe("a data tab whose session expired and whose columns changed since", () => {
  it("a column that is gone: every value stands under its own header, rows read before included", async () => {
    await opened();
    const cell = server.cellAt.bind(server);
    expireOnce(() => {
      server.columns = COLUMNS.slice(1);
      server.cellAt = (row, col) => cell(row, col + 1);
    });
    await scrollTo(700);
    await waitFor(() => expect(server.opens).toBe(2));
    await waitFor(() => expect(text(0, 700)).toBe("status-700"));
    expect(titles()).toEqual(COLUMNS.slice(1).map(c => c.title));
    // Back at the top: nothing of the old column order is left in memory.
    expect(text(0, 0) ?? "").not.toMatch(/^\d/);
    await scrollTo(0);
    await waitFor(() => expect(text(0, 0)).toBe("status-0"));
  });

  it("the rows on screen are read again when it was the row count that found the session expired", async () => {
    const real = server.handle.bind(server);
    let expired = false;
    let answer!: () => void;
    server.countReplyDelay = () => new Promise<void>(resolve => (answer = resolve));
    server.handle = (method, path, body, headers) => {
      if (!path.endsWith("/count") || expired) return real(method, path, body, headers);
      expired = true;
      return { status: 410, body: { error: "gone", code: "session_expired" } };
    };
    await opened();
    const cell = server.cellAt;
    server.columns = COLUMNS.slice(1);
    server.cellAt = (row, col) => cell(row, col + 1);
    server.countReplyDelay = null;
    await act(async () => answer());
    await waitFor(() => expect(server.opens).toBe(2));
    // Nobody scrolled: the grid asks for them itself.
    await waitFor(() => expect(text(0, 0)).toBe("status-0"));
  });

  it("a column masked since then gets its mark", async () => {
    await opened();
    expireOnce(() => {
      server.columns = COLUMNS.map(c => ({ ...c, masked: c.id === "status" }));
    });
    await scrollTo(700);
    expect(await screen.findByRole("list", { name: "Masked columns" })).toHaveTextContent("status");
  });

  it.each([
    ["masked", (c: (typeof COLUMNS)[number]) => ({ ...c, masked: true })],
    ["given another type", (c: (typeof COLUMNS)[number]) => ({ ...c, type: "d" as const })],
  ])("a column %s since then: its rows read before go, and are read again", async (_what, change) => {
    await opened();
    expireOnce(() => {
      server.columns = COLUMNS.map(c => (c.id === "status" ? change(c) : c));
      server.cellAt = (row, col) => (col === 1 ? { t: "s", v: `now-${row}` } : { t: "s", v: "x" });
    });
    await scrollTo(700);
    await waitFor(() => expect(text(1, 700)).toBe("now-700"));
    expect(text(1, 0) ?? "").not.toContain("status");
    await scrollTo(0);
    await waitFor(() => expect(text(1, 0)).toBe("now-0"));
  });
});
