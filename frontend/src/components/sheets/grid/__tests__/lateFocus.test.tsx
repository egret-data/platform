import { act, render } from "@testing-library/react";
import { CompactSelection, DataEditor, GridCellKind } from "@glide-grid";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The grid layer under DataEditor: it owns the canvas and the ref whose `focus()` the late focus calls.
const layer = vi.hoisted(() => ({ onMouseDown: undefined as undefined | ((args: unknown) => void) }));
vi.mock("../../../../../vendor/glide-data-grid/src/internal/data-grid-search/data-grid-search", () => ({
  default: (props: { onMouseDown: (args: unknown) => void; onCanvasFocused: () => void; gridRef: { current: unknown }; canvasRef: { current: HTMLCanvasElement | null } }) => {
    layer.onMouseDown = props.onMouseDown;
    return (
      <canvas
        tabIndex={0}
        onFocus={props.onCanvasFocused}
        ref={el => {
          props.canvasRef.current = el;
          props.gridRef.current = el === null ? null : { focus: () => el.focus() };
        }}
      />
    );
  },
}));

let frames: FrameRequestCallback[];
beforeEach(() => {
  frames = [];
  vi.spyOn(window, "requestAnimationFrame").mockImplementation(cb => frames.push(cb));
});
afterEach(async () => {
  // The grid sets its focus state 5 ms later; let that timer fire while the environment still exists.
  await act(async () => void (await new Promise(resolve => setTimeout(resolve, 20))));
  vi.restoreAllMocks();
});
const nextFrame = () => act(() => frames.splice(0).forEach(cb => cb(0)));

function clickCell() {
  const onSelection = vi.fn();
  const { container } = render(
    <>
      <DataEditor
        columns={[{ title: "a", id: "a", width: 100 }]}
        rows={3}
        width={400}
        height={200}
        gridSelection={{ columns: CompactSelection.empty(), rows: CompactSelection.empty() }}
        onGridSelectionChange={onSelection}
        getCellContent={() => ({ kind: GridCellKind.Text, data: "x", displayData: "x", allowOverlay: false })}
      />
      <textarea aria-label="editor" />
    </>,
  );
  const bounds = { x: 0, y: 0, width: 100, height: 34 };
  act(() => layer.onMouseDown!({ kind: "cell", location: [0, 1], bounds, button: 0, buttons: 1, shiftKey: false, ctrlKey: false, metaKey: false, isTouch: false, isEdge: false, isFillHandle: false, isMaybeScrollbar: false, localEventX: 5, localEventY: 5, scrollEdge: [0, 0] }));
  return { canvas: container.querySelector("canvas")!, editor: container.querySelector("textarea")!, onSelection };
}

describe("the grid's focus after a click", () => {
  it("does not take the focus back from an editor that a key opened before that frame", () => {
    const { editor } = clickCell();
    expect(frames.length).toBeGreaterThan(0);
    editor.focus();
    nextFrame();
    expect(document.activeElement).toBe(editor);
  });

  it("has the focus at once, so a key typed before the next frame reaches it", () => {
    const { canvas } = clickCell();
    expect(document.activeElement).toBe(canvas);
    nextFrame();
    expect(document.activeElement).toBe(canvas);
  });

  it("selects the clicked cell only: taking the focus does not select the first cell", () => {
    const { onSelection } = clickCell();
    expect(onSelection.mock.calls.map(c => (c[0] as { current?: { cell: unknown } }).current?.cell)).toEqual([[0, 1]]);
  });

  it("takes the focus from a field that had it before the click", () => {
    const { canvas, editor } = clickCell();
    editor.focus();
    act(() => layer.onMouseDown!({ kind: "cell", location: [0, 2], bounds: { x: 0, y: 34, width: 100, height: 34 }, button: 0, buttons: 1, shiftKey: false, ctrlKey: false, metaKey: false, isTouch: false, isEdge: false, isFillHandle: false, isMaybeScrollbar: false, localEventX: 5, localEventY: 5, scrollEdge: [0, 0] }));
    nextFrame();
    expect(document.activeElement).toBe(canvas);
  });
});
