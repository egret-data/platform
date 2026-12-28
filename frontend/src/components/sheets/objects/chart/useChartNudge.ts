import { useEffect, useLayoutEffect, useRef, type RefObject } from "react";
import type { CellOp } from "../../grid/sheet/types";
import { formatAddress } from "../../shell/nameBoxParse";
import type { Axis } from "../geometry";
import { isArrow, revealObject, stepChart } from "./chartKeys";
import type { ChartObjectDoc } from "./chartOps";
import { chartDrag, placeOfChart, type ChartPlace } from "./chartPlace";

/** Presses within this time of each other are one save and one undo step. */
export const NUDGE_REST_MS = 400;

export interface ChartNudgeOptions {
  /** Anything inside the chart's box; the keys are heard on the box. */
  inside: RefObject<HTMLElement | null>;
  /** The chart where it is drawn now. */
  chart: ChartObjectDoc;
  rows: Axis;
  cols: Axis;
  zoom: number;
  scroller: HTMLElement | null;
  onCommit: (ops: CellOp[]) => Promise<unknown>;
  /** Draws the chart there until it is told null. */
  onHold: (place: ChartPlace | null) => void;
  say?: (text: string) => void;
}

const MODIFIERS = new Set(["Shift", "Control", "Alt", "Meta"]);
const told = (from: ChartPlace, to: ChartPlace) => (from.px.w !== to.px.w || from.px.h !== to.px.h ? `Resized to ${to.px.w} × ${to.px.h}` : `Moved to ${formatAddress(to.anchor.r, to.anchor.c)}`);

/**
 * The arrows on a selected chart: they move it by a cell, with Shift they size it to the next line. It is drawn there at once and
 * saved when the keys rest; before any other key, and before the focus goes elsewhere, so what comes next finds it saved.
 */
export function useChartNudge(options: ChartNudgeOptions): void {
  const now = useRef(options);
  useLayoutEffect(() => {
    now.current = options;
  });
  const { inside } = options;
  /** Pressed and not sent: where it was before, and where it is. */
  const pending = useRef<{ from: ChartPlace; to: ChartPlace } | null>(null);
  const moved = useRef<{ x: boolean; y: boolean } | null>(null);

  // After the box took its new place: the sheet follows it.
  useLayoutEffect(() => {
    if (moved.current === null) return;
    revealObject(inside.current?.closest("[data-object-id]"), now.current.scroller, moved.current);
    moved.current = null;
  });

  useEffect(() => {
    const box = inside.current?.closest<HTMLElement>("[data-object-id]");
    if (box == null) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let sends = 0;
    let onTheWay = 0;
    const flush = () => {
      clearTimeout(timer);
      const waits = pending.current;
      if (waits === null) return;
      pending.current = null;
      const { chart, zoom, onCommit, onHold } = now.current;
      const ops = chartDrag(chart, zoom).ops(waits.from, waits.to);
      const mine = ++sends;
      // Pressed again meanwhile, it stays where the later press put it.
      const settle = () => {
        onTheWay -= 1;
        if (mine !== sends || pending.current !== null) return;
        // The line that says who is editing came in above the sheet with the first save, and left it less room.
        moved.current ??= { x: false, y: false };
        onHold(null);
      };
      onTheWay += 1;
      if (ops.length === 0) settle();
      else void onCommit(ops).then(settle, settle);
    };
    const onKey = (event: KeyboardEvent) => {
      const { chart, rows, cols, zoom, onHold, say } = now.current;
      const plain = !event.ctrlKey && !event.metaKey && !event.altKey;
      const onFrame = event.target instanceof HTMLElement && event.target.dataset.name === "chart-object";
      const waits = pending.current;
      if (waits !== null && !plain && event.key.toLowerCase() === "z" && !event.shiftKey) {
        // It is undone before it was done: nothing goes to the server, and no earlier step is undone in its place.
        event.preventDefault();
        event.stopPropagation();
        clearTimeout(timer);
        pending.current = null;
        moved.current = { x: false, y: false };
        onHold(onTheWay === 0 ? null : waits.from);
        say?.(told(waits.to, waits.from));
        return;
      }
      if (!onFrame || !plain || !isArrow(event.key)) {
        if (!MODIFIERS.has(event.key)) flush();
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      const from = waits?.to ?? placeOfChart(chart);
      const to = stepChart(event.key, event.shiftKey, from, rows, cols, zoom);
      if (to === null) {
        say?.(!event.shiftKey ? "The chart is at the edge of the sheet." : `The chart cannot be made ${event.key === "ArrowLeft" || event.key === "ArrowUp" ? "smaller" : "larger"}.`);
        return;
      }
      pending.current = { from: waits?.from ?? from, to };
      moved.current = { x: event.shiftKey, y: event.shiftKey };
      onHold(to);
      say?.(told(from, to));
      clearTimeout(timer);
      timer = setTimeout(flush, NUDGE_REST_MS);
    };
    box.addEventListener("keydown", onKey);
    box.addEventListener("focusout", flush);
    box.addEventListener("pointerdown", flush);
    return () => {
      box.removeEventListener("keydown", onKey);
      box.removeEventListener("focusout", flush);
      box.removeEventListener("pointerdown", flush);
      flush();
    };
  }, [inside]);
}
