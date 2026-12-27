import { useCallback, useEffect, useRef, type RefObject } from "react";
import { fillDownKey, fillDownToData, fillFromHandle, fillRightKey, type FillDataSource } from "./fillHandle";
import type { CellOp, CellRange } from "./types";

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface UseFillHandleOptions {
  canWrite: boolean;
  source: FillDataSource;
  frameRef: RefObject<HTMLElement | null>;
  range: () => CellRange;
  /** False when the grid refused the ops (they reach into a pivot): nothing was filled. */
  send: (ops: CellOp[]) => boolean | void;
  /** After a fill: select its destination. */
  onFilled?: (dst: CellRange) => void;
}

/**
 * The grid side of the fill handle: the drag (Ctrl held at release → series), the double-click that fills down to the
 * neighbour's data, and Ctrl+D / Ctrl+R. Each sends one `fill` op; the grid's own copy-the-pattern edit is cancelled.
 */
export function useFillHandle(options: UseFillHandleOptions) {
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });
  const ctrl = useRef(false);
  const overHandle = useRef(false);

  useEffect(() => {
    const track = (event: KeyboardEvent | PointerEvent | MouseEvent) => {
      ctrl.current = event.ctrlKey || event.metaKey;
    };
    window.addEventListener("keydown", track, true);
    window.addEventListener("keyup", track, true);
    window.addEventListener("pointermove", track, true);
    window.addEventListener("pointerup", track, true);
    return () => {
      window.removeEventListener("keydown", track, true);
      window.removeEventListener("keyup", track, true);
      window.removeEventListener("pointermove", track, true);
      window.removeEventListener("pointerup", track, true);
    };
  }, []);

  const run = useCallback((op: CellOp | null) => {
    if (op === null || op.op !== "fill") return false;
    if (optionsRef.current.send([op]) === false) return true;
    optionsRef.current.onFilled?.(op.dst);
    return true;
  }, []);

  // Double-click on the handle; capture so the grid does not open the cell editor first.
  useEffect(() => {
    const frame = options.frameRef.current;
    if (frame === null) return;
    const onDouble = (event: MouseEvent) => {
      if (!overHandle.current || !optionsRef.current.canWrite) return;
      event.stopPropagation();
      event.preventDefault();
      run(fillDownToData(optionsRef.current.range(), optionsRef.current.source));
    };
    frame.addEventListener("dblclick", onDouble, true);
    return () => frame.removeEventListener("dblclick", onDouble, true);
  }, [options.frameRef, run]);

  const onFillPattern = useCallback(
    (event: { patternSource: Rect; fillDestination: Rect; preventDefault: () => void }) => {
      event.preventDefault();
      if (!optionsRef.current.canWrite) return;
      run(fillFromHandle(event.patternSource, event.fillDestination, ctrl.current));
    },
    [run],
  );

  const onMouseMove = useCallback((args: { kind: string; isFillHandle?: boolean }) => {
    overHandle.current = args.kind === "cell" && args.isFillHandle === true;
  }, []);

  /** The keymap's fill keys (edit.fill-down, edit.fill-right), given the action id a key press matched; true when used. */
  const onKey = useCallback(
    (id: string | null) => {
      if (!optionsRef.current.canWrite) return false;
      if (id === "edit.fill-down") {
        run(fillDownKey(optionsRef.current.range()));
        return true;
      }
      if (id === "edit.fill-right") {
        run(fillRightKey(optionsRef.current.range()));
        return true;
      }
      return false;
    },
    [run],
  );

  /** The grid's cell activation (double-click) landed on the fill handle: it is ours, not an edit. */
  const isOverHandle = useCallback(() => overHandle.current, []);

  return { onFillPattern, onMouseMove, onKey, isOverHandle };
}
