import { render, waitFor } from "@testing-library/react";
import type { ReactElement } from "react";
import { describe, expect, it, vi } from "vitest";
import type { ObjectHeader, SheetObject } from "@/api/generated/model";
import type { SheetTabGridProps } from "./SheetTabGrid";
import type { SheetSnapshot } from "./types";

const said = vi.hoisted(() => ({ objects: undefined as unknown }));
const snapshot: SheetSnapshot = { rows: 10, cols: 5, cells: [], styles: [], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false };
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsOpenTab: async () => ({ status: 200, data: { session: "s1", sheet: snapshot, objects: said.objects } }), sheetsReadCells: vi.fn() }));
const seen = vi.hoisted(() => ({ props: null as SheetTabGridProps | null }));
vi.mock("./SheetTabGrid", () => ({
  SheetTabGrid: (props: SheetTabGridProps) => {
    seen.props = props;
    return null;
  },
}));

import { SheetTabPane } from "./SheetTabPane";

describe("SheetTabPane hands the screen's settings to the grid", () => {
  it("the zoom, the comment markers and Add comment, also when they change", async () => {
    const marks = { has: () => true, hasRow: () => false, count: 1 };
    const onAddComment = vi.fn();
    const pane = (zoom: number) => <SheetTabPane ws="ws" workbookId="wb1" tab="t1" mode="light" canWrite functions={[]} currentRev={() => 3} onRev={() => {}} zoom={zoom} commentMarks={marks} onAddComment={onAddComment} />;
    const view = render(pane(1.5));
    await waitFor(() => expect(seen.props?.zoom).toBe(1.5));
    expect(seen.props?.commentMarks).toBe(marks);
    expect(seen.props?.onAddComment).toBe(onAddComment);
    view.rerender(pane(2));
    expect(seen.props?.zoom).toBe(2);
  });

  it("the sheet's tables, with what the open said of each; none when the open says nothing", async () => {
    const table: SheetObject = { type: "table", id: "o1", name: "Orders", anchor: { r: 2, c: 1 }, size: { rows: 4, cols: 2 }, source: { type: "sql", database_id: "db1", sql: "SELECT 1" } };
    const header: ObjectHeader = { id: "o1", type: "table", name: "Orders", anchor: { r: 2, c: 1 }, footprint: null, columns: [], data_as_of: null, pinned: false, px: null, fill_sheet: false, viz_type: null, error: "source_forbidden" };
    const pane = (tab: string) => <SheetTabPane ws="ws" workbookId="wb1" tab={tab} mode="light" canWrite functions={[]} currentRev={() => 3} onRev={() => {}} objects={[table]} />;
    const layer = () => (seen.props?.objectLayer?.({} as never, {} as never) as ReactElement<{ objects: SheetObject[]; headers: ObjectHeader[] }> | undefined)?.props;
    said.objects = [header];
    seen.props = null;
    const view = render(pane("t1"));
    await waitFor(() => expect(layer()?.headers).toEqual([header]));
    expect(layer()?.objects).toEqual([table]);
    said.objects = undefined;
    seen.props = null;
    view.rerender(pane("t2"));
    await waitFor(() => expect(layer()?.headers).toEqual([]));
  });
});
