import { act, fireEvent, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TableHandle } from "../TableObject";
import { useEnterTable } from "../useEnterTable";

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });
const pass = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

/** A table that has been put on the sheet; its grid comes once `ready`. */
function Table({ ready, onEntered }: { ready: boolean; onEntered: () => void }) {
  const canvas = useRef<HTMLCanvasElement | null>(null);
  const handle = useRef<TableHandle | null>({ enter: () => undefined, focus: () => canvas.current?.focus(), scrollToRow: () => undefined, view: () => ({ firstRow: 0, lastRow: 0, rows: 1, cols: 1 }), headerAt: () => null });
  useEnterTable({ id: "o1", handle, request: { id: "o1", seq: 1 }, onSelect: () => undefined, onEntered });
  return (
    <>
      <button type="button">outside</button>
      <div data-object-id="o1">
        <div data-name="table-object" tabIndex={-1}>
          <button type="button">inside</button>
          {ready && <canvas ref={canvas} tabIndex={0} data-testid="grid" />}
        </div>
      </div>
    </>
  );
}

describe("going into a table that was just inserted", () => {
  it("the table holds the focus until its grid is there, then the grid has it, once", async () => {
    const onEntered = vi.fn();
    const { rerender } = render(<Table ready={false} onEntered={onEntered} />);
    expect(document.activeElement).toHaveAttribute("data-name", "table-object");
    await pass(3000);
    expect(onEntered).not.toHaveBeenCalled();
    rerender(<Table ready onEntered={onEntered} />);
    await pass(200);
    expect(screen.getByTestId("grid")).toHaveFocus();
    expect(onEntered).toHaveBeenCalledTimes(1);
  });

  it("a key that leaves the table at once is not undone; a dialog that closes and takes the focus is", async () => {
    const { rerender } = render(<Table ready={false} onEntered={() => undefined} />);
    const outside = screen.getByRole("button", { name: "outside" });
    act(() => outside.focus());
    await pass(60);
    expect(document.activeElement).toHaveAttribute("data-name", "table-object");
    fireEvent.keyDown(document.activeElement!, { key: "ArrowUp" });
    act(() => outside.focus());
    rerender(<Table ready onEntered={() => undefined} />);
    await pass(300);
    expect(outside).toHaveFocus();
  });

  it("a text field that takes the focus keeps it at once: what is typed there is not the table's", async () => {
    const onEntered = vi.fn();
    const { rerender } = render(<Table ready={false} onEntered={onEntered} />);
    const field = document.body.appendChild(document.createElement("input"));
    act(() => field.focus());
    await pass(60);
    expect(onEntered).toHaveBeenCalledTimes(1);
    rerender(<Table ready onEntered={onEntered} />);
    await pass(500);
    expect(field).toHaveFocus();
    field.remove();
  });

  it.each(["inside", "outside"])("a press %s the table ends it: the focus stays where the person put it", async where => {
    const onEntered = vi.fn();
    const { rerender } = render(<Table ready={false} onEntered={onEntered} />);
    const button = screen.getByRole("button", { name: where });
    fireEvent.pointerDown(button);
    act(() => button.focus());
    rerender(<Table ready onEntered={onEntered} />);
    await pass(500);
    expect(button).toHaveFocus();
    expect(onEntered).toHaveBeenCalled();
  });
});
