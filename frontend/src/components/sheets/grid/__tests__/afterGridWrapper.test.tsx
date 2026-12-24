import { render } from "@testing-library/react";
import { DataEditor, GridCellKind } from "@glide-grid";
import { describe, expect, it, vi } from "vitest";

// What DataEditor hands to the grid layer is the callback the renderer finally calls; capture it there.
const seen = vi.hoisted(() => ({ drawCell: undefined as undefined | (((...a: never[]) => unknown) & { afterGrid?: (ctx: unknown) => void }) }));
vi.mock("../../../../../vendor/glide-data-grid/src/internal/data-grid-search/data-grid-search", () => ({
  default: (props: { drawCell?: typeof seen.drawCell }) => {
    seen.drawCell = props.drawCell;
    return null;
  },
}));

describe("DataEditor drawCell wrapper", () => {
  const grid = (drawCell: unknown) => (
      <DataEditor
        columns={[{ title: "a", id: "a", width: 100 }]}
        rows={3}
        width={400}
        height={200}
        getCellContent={() => ({ kind: GridCellKind.Text, data: "x", displayData: "x", allowOverlay: false })}
        drawCell={drawCell as never}
      />
  );
  const mount = (drawCell: unknown) => render(grid(drawCell));

  it("keeps afterGrid on the callback the renderer receives", () => {
    const afterGrid = vi.fn();
    const draw = Object.assign(() => false, { afterGrid });
    mount(draw);
    expect(seen.drawCell).toBeDefined();
    expect(seen.drawCell?.afterGrid).toBe(afterGrid);
  });

  it("hands the renderer the new afterGrid when the grid rerenders with one", () => {
    const first = vi.fn();
    const second = vi.fn();
    const view = mount(Object.assign(() => false, { afterGrid: first }));
    expect(seen.drawCell?.afterGrid).toBe(first);
    view.rerender(grid(Object.assign(() => false, { afterGrid: second })));
    expect(seen.drawCell?.afterGrid).toBe(second);
  });

  it("hands the renderer a new afterGrid when only the afterGrid changes on the same draw function", () => {
    const draw = Object.assign(() => false, { afterGrid: vi.fn() as ((ctx: unknown) => void) | undefined });
    const view = mount(draw);
    const next = vi.fn();
    draw.afterGrid = next;
    view.rerender(grid(draw));
    expect(seen.drawCell?.afterGrid).toBe(next);
  });

  it("shifts the column by the row-marker offset and still passes the draw through", () => {
    const inner = vi.fn(() => true);
    mount(Object.assign(inner, { afterGrid: vi.fn() }));
    const out = (seen.drawCell as unknown as (a: unknown, d: () => void) => unknown)({ col: 3 }, () => undefined);
    expect(out).toBe(true);
    expect((inner.mock.calls[0] as unknown[])[0]).toMatchObject({ col: 3 });
  });
});
