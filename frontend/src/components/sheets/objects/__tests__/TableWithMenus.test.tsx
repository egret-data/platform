import { render } from "@testing-library/react";
import { createRef, useImperativeHandle } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { table } from "../../grid/__tests__/fakeObjectsServer";
import type { TableHandle, TableObjectProps } from "../TableObject";
import { TableWithMenus } from "../TableWithMenus";

const scrollToRow = vi.hoisted(() => vi.fn());
vi.mock("../TableObject", () => ({
  TableObject: ({ handleRef }: TableObjectProps) => {
    useImperativeHandle(handleRef, () => ({ enter: vi.fn(), focus: vi.fn(), scrollToRow, view: () => ({ firstRow: 0, lastRow: 0, rows: 1, cols: 1 }), headerAt: () => null }));
    return null;
  },
}));
beforeEach(() => scrollToRow.mockReset());

describe("where a table stands after a change", () => {
  const view = (doc = table()) => <TableWithMenus handle={handle} ws="w" workbookId="wb" table={doc} header={null} box={{ x: 0, y: 0, w: 300, h: 200 }} captionHeight={21} headerHeight={21} colWidths={[100]} mode="light" canWrite active onChange={async () => true} />;
  const handle = createRef<TableHandle | null>() as { current: TableHandle | null };

  it("a sort or a filter shows the first row; a rename, a hidden column or another place leaves the rows where they are", () => {
    const { rerender } = render(view());
    rerender(view(table({ name: "Sales", anchor: { r: 9, c: 9 }, columns: [{ id: "day", width: 90, hidden: true }] })));
    expect(scrollToRow).not.toHaveBeenCalled();
    rerender(view(table({ sort: [{ column: "day", dir: "asc" }] })));
    expect(scrollToRow.mock.calls).toEqual([[0]]);
    rerender(view(table({ sort: [{ column: "day", dir: "asc" }], filters: [{ column: "day", op: "is_null", values: null }] })));
    expect(scrollToRow).toHaveBeenCalledTimes(2);
  });
});
