import { useEffect, useRef } from "react";
import { cn } from "@/lib/utils";
import type { CellOp } from "../../grid/sheet/types";
import { formatAddress } from "../../shell/nameBoxParse";
import { useObjectDrag, type DragView } from "../useObjectDrag";
import type { ChartObjectDoc } from "./chartOps";
import { chartDrag, type ChartGrip, type ChartPlace } from "./chartPlace";
import { useChartNudge } from "./useChartNudge";

/** Eight grips, half outside the chart. The sides are there always, the corners' marks once the chart is selected. */
const GRIPS: [Exclude<ChartGrip, "move">, string][] = [
  ["n", "inset-x-1.5 -top-[3px] h-1.5 cursor-ns-resize"],
  ["s", "inset-x-1.5 -bottom-[3px] h-1.5 cursor-ns-resize"],
  ["w", "inset-y-1.5 -left-[3px] w-1.5 cursor-ew-resize"],
  ["e", "inset-y-1.5 -right-[3px] w-1.5 cursor-ew-resize"],
  ["nw", "-top-1 -left-1 size-2.5 cursor-nwse-resize"],
  ["ne", "-top-1 -right-1 size-2.5 cursor-nesw-resize"],
  ["sw", "-bottom-1 -left-1 size-2.5 cursor-nesw-resize"],
  ["se", "-right-1 -bottom-1 size-2.5 cursor-nwse-resize"],
];

/** The press is on a scroll bar of the chart (a table chart has them), which scrolls and does not move the chart. */
function onScrollBar(event: PointerEvent): boolean {
  const el = event.target;
  if (!(el instanceof HTMLElement) || (el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth)) return false;
  const at = el.getBoundingClientRect();
  return event.clientX - at.left > el.clientLeft + el.clientWidth || event.clientY - at.top > el.clientTop + el.clientHeight;
}

/**
 * The grips of a chart: a drag anywhere on it moves it by cells, eight grips resize it by pixels, with an outline of where it would
 * be. On release it is `held` there until the server has answered. The arrow keys do the same by cells (`useChartNudge`).
 */
export function ChartHandles({ chart, selected, zoom, onCommit, onHold, onSay, ...view }: DragView & { chart: ChartObjectDoc; selected: boolean; zoom: number; onCommit: (ops: CellOp[]) => Promise<unknown>; onHold: (place: ChartPlace | null) => void; /** Tells a screen reader where it went. */ onSay?: (text: string) => void }) {
  const root = useRef<HTMLDivElement | null>(null);
  useChartNudge({ inside: root, chart, rows: view.rows, cols: view.cols, zoom, scroller: view.scroller, onCommit, onHold, say: onSay });
  const last = useRef<ChartPlace | null>(null);
  const { start, ghost } = useObjectDrag({
    ...view,
    model: chartDrag(chart, zoom),
    onCommit: ops => {
      onHold(last.current);
      return onCommit(ops).finally(() => onHold(null));
    },
  });
  useEffect(() => {
    last.current = ghost;
  }, [ghost]);
  useEffect(() => {
    const object = root.current?.closest<HTMLElement>("[data-object-id]");
    if (object == null) return;
    const onPress = (event: PointerEvent) => {
      if (!(event.target instanceof Element) || event.target.closest("button, a, input, [data-grip]") !== null || onScrollBar(event)) return;
      start(event, "move");
    };
    object.addEventListener("pointerdown", onPress);
    return () => object.removeEventListener("pointerdown", onPress);
  }, [start]);

  const { box, rows, cols } = view;
  return (
    <div ref={root} aria-hidden className="pointer-events-none absolute inset-0 z-10">
      {GRIPS.map(([grip, place]) => (
        <div
          key={grip}
          data-grip={grip}
          className={cn("pointer-events-auto absolute", place, selected && grip.length === 2 && "rounded-[2px] border border-background bg-primary")}
          onPointerDown={event => {
            // The chart takes the focus, as on a press inside it, and stays mounted while the sheet scrolls it away.
            root.current?.closest("[data-object-id]")?.querySelector<HTMLElement>("[data-name='chart-object']")?.focus({ preventScroll: true });
            event.preventDefault();
            start(event.nativeEvent, grip);
          }}
        />
      ))}
      {ghost !== null && (
        <div
          data-name="object-ghost"
          className="absolute rounded-md border-2 border-primary bg-primary/10"
          style={{ left: cols.offset(ghost.anchor.c) - box.x, top: rows.offset(ghost.anchor.r) - box.y, width: Math.round(ghost.px.w * zoom), height: Math.round(ghost.px.h * zoom) }}
        >
          <span className="absolute top-1 left-1 rounded bg-primary px-1.5 py-0.5 text-xs whitespace-nowrap text-primary-foreground">{`${formatAddress(ghost.anchor.r, ghost.anchor.c)} · ${ghost.px.w} × ${ghost.px.h}`}</span>
        </div>
      )}
    </div>
  );
}
