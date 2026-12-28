import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CellOp } from "../grid/sheet/types";
import type { Axis, Box } from "./geometry";
import type { DragModel } from "./objectMove";

/** Where an object lies in the sheet's view. */
export interface DragView {
  /** The object's box, in sheet pixels. */
  box: Box;
  rows: Axis;
  cols: Axis;
  /** The host grid's scrolling element, and the sizes of its row numbers, header and frozen columns. */
  scroller: HTMLElement | null;
  marker: number;
  header: number;
  frozenWidth: number;
}

export interface ObjectDragOptions<G extends string, P> extends DragView {
  model: DragModel<G, P>;
  /** One change, on release, as one request. The place it would take stays drawn until this settles. */
  onCommit: (ops: CellOp[]) => Promise<unknown>;
}

/** A press that moves less is a click. */
const SLOP = 4;
/** This near the edge of the view the sheet scrolls along, by up to `STEP` pixels a frame. */
const EDGE = 28;
const STEP = 18;

interface Drag<G, P> {
  grip: G;
  from: P;
  box: Box;
  /** Where it was grabbed: in the window, and in the sheet. */
  client: { x: number; y: number };
  sheet: { x: number; y: number };
  last: { x: number; y: number };
  pointerId: number;
  begun: boolean;
}

/** How far to scroll when the pointer is `at` within `[low, high]`: faster the nearer the edge. */
function push(at: number, low: number, high: number): number {
  if (at < low + EDGE) return -Math.ceil((STEP * Math.min(EDGE, low + EDGE - at)) / EDGE);
  if (at > high - EDGE) return Math.ceil((STEP * Math.min(EDGE, at - high + EDGE)) / EDGE);
  return 0;
}

/**
 * Drags an object to other cells, or one of its edges, as its `model` says, and keeps the grabbed point under the pointer. Nothing is
 * sent before the release, and nothing at all when it ends where it began. Escape, a lost pointer, or a change of the sheet under
 * it ends it with no change. A finger scrolls instead.
 */
export function useObjectDrag<G extends string, P>(options: ObjectDragOptions<G, P>): { start: (event: PointerEvent, grip: G) => void; ghost: P | null } {
  const now = useRef(options);
  useLayoutEffect(() => {
    now.current = options;
  });
  const drag = useRef<Drag<G, P> | null>(null);
  const frame = useRef(0);
  const target = useRef<P | null>(null);
  const sending = useRef(false);
  const [ghost, setGhost] = useState<P | null>(null);

  const show = useCallback((place: P | null) => {
    target.current = place;
    setGhost(before => (JSON.stringify(before) === JSON.stringify(place) ? before : place));
  }, []);
  const inSheet = useCallback((x: number, y: number) => {
    const { scroller, marker, header, frozenWidth } = now.current;
    const at = scroller!.getBoundingClientRect();
    const px = x - at.left - marker;
    return { x: px < frozenWidth ? px : px + scroller!.scrollLeft, y: y - at.top - header + scroller!.scrollTop };
  }, []);
  const follow = useCallback(() => {
    const d = drag.current;
    if (d === null || !d.begun) return;
    const at = inSheet(d.last.x, d.last.y);
    show(now.current.model.drag(d.grip, d.from, d.box, at.x - d.sheet.x, at.y - d.sheet.y, now.current.rows, now.current.cols));
  }, [inSheet, show]);

  const listeners = useRef<() => void>(() => undefined);
  const end = useCallback(() => {
    drag.current = null;
    cancelAnimationFrame(frame.current);
    listeners.current();
    listeners.current = () => undefined;
  }, []);
  const cancel = useCallback(() => {
    if (drag.current === null) return;
    end();
    show(null);
  }, [end, show]);

  const start = useCallback(
    (event: PointerEvent, grip: G) => {
      const { model, box, scroller } = now.current;
      if (scroller === null || drag.current !== null || sending.current || event.button !== 0 || event.pointerType === "touch") return;
      const at = { x: event.clientX, y: event.clientY };
      drag.current = { grip, from: model.place, box, client: at, sheet: inSheet(at.x, at.y), last: at, pointerId: event.pointerId, begun: false };

      const scroll = () => {
        const d = drag.current;
        if (d === null) return;
        const { scroller: view, marker, header, frozenWidth } = now.current;
        const r = view!.getBoundingClientRect();
        const along = now.current.model.scrolls(d.grip);
        const dx = !along.x ? 0 : push(d.last.x, r.left + marker + frozenWidth, r.left + view!.clientWidth);
        const dy = !along.y ? 0 : push(d.last.y, r.top + header, r.top + view!.clientHeight);
        if (dx !== 0 || dy !== 0) view!.scrollBy(dx, dy);
        // Also after a turn of the wheel.
        follow();
        frame.current = requestAnimationFrame(scroll);
      };
      const onMove = (e: PointerEvent) => {
        const d = drag.current;
        if (d === null || e.pointerId !== d.pointerId) return;
        // Let go where the page could not hear it.
        if (e.buttons === 0) return cancel();
        d.last = { x: e.clientX, y: e.clientY };
        if (!d.begun) {
          if (Math.hypot(d.last.x - d.client.x, d.last.y - d.client.y) < SLOP) return;
          d.begun = true;
          frame.current = requestAnimationFrame(scroll);
        }
        e.preventDefault();
        follow();
      };
      const onUp = (e: PointerEvent) => {
        const d = drag.current;
        if (d === null || e.pointerId !== d.pointerId) return;
        const to = target.current;
        const ops = d.begun && to !== null ? now.current.model.ops(d.from, to) : [];
        end();
        if (ops.length === 0) return show(null);
        sending.current = true;
        void now.current
          .onCommit(ops)
          .catch(() => undefined)
          .finally(() => {
            sending.current = false;
            show(null);
          });
      };
      // Before the table and the sheet: Escape here only ends the drag.
      const onKey = (e: KeyboardEvent) => {
        if (e.key !== "Escape") return;
        e.preventDefault();
        e.stopPropagation();
        cancel();
      };
      window.addEventListener("pointermove", onMove, true);
      window.addEventListener("pointerup", onUp, true);
      window.addEventListener("pointercancel", cancel, true);
      window.addEventListener("blur", cancel);
      window.addEventListener("keydown", onKey, true);
      listeners.current = () => {
        window.removeEventListener("pointermove", onMove, true);
        window.removeEventListener("pointerup", onUp, true);
        window.removeEventListener("pointercancel", cancel, true);
        window.removeEventListener("blur", cancel);
        window.removeEventListener("keydown", onKey, true);
      };
    },
    [cancel, end, follow, inSheet, show],
  );

  // A reply that moved the table, or put in or took away rows or columns, while it was dragged: the pointer means other cells now.
  const { model, box, rows, cols } = options;
  const under = JSON.stringify([model.key, model.place, box, rows.count, cols.count]);
  const seen = useRef(under);
  useLayoutEffect(() => {
    if (seen.current === under) return;
    seen.current = under;
    cancel();
  }, [under, cancel]);
  useEffect(() => () => end(), [end]);
  return { start, ghost };
}
