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
  send: (ops: CellOp[]) => void;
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
    optionsRef.current.send([op]);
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

  /** Ctrl+D / Ctrl+R; true when the key was used. */
  const onKey = useCallback(
    (event: { key: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean }) => {
      if (!optionsRef.current.canWrite || !(event.ctrlKey || event.metaKey) || event.shiftKey || event.altKey) return false;
      const key = event.key.toLowerCase();
      if (key === "d") {
        run(fillDownKey(optionsRef.current.range()));
        return true;
      }
      if (key === "r") {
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
