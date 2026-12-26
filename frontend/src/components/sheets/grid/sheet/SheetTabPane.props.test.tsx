import { render, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { SheetTabGridProps } from "./SheetTabGrid";
import type { SheetSnapshot } from "./types";

const snapshot: SheetSnapshot = { rows: 10, cols: 5, cells: [], styles: [], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false };
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsOpenTab: async () => ({ status: 200, data: { session: "s1", sheet: snapshot } }), sheetsReadCells: vi.fn() }));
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
});
