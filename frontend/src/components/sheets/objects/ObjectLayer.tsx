import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type SyntheticEvent } from "react";
import type { Anchor, PivotExtent, SheetObject } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { footprintOf } from "../doc/objects";
import type { CellOp } from "../grid/sheet/types";
import { boxOf, type Axis, type Box } from "./geometry";
import { ChartHandles } from "./chart/ChartHandles";
import type { ChartPlace } from "./chart/chartPlace";
import { ObjectHandles } from "./ObjectHandles";
import { useHostScroll } from "./useHostScroll";

export interface ObjectLayerProps {
  objects: readonly SheetObject[];
  /** The size of each pivot's output for this viewer, by object id; one cell without it. */
  extents?: ReadonlyMap<string, PivotExtent>;
  rows: Axis;
  cols: Axis;
  frozenCols: number;
  /** Width of the host's row numbers, and height of its header. */
  marker: number;
  header: number;
  /** The host grid's scrolling element; null until the grid has made it. */
  scroller: HTMLElement | null;
  /** `box` is in sheet pixels; `visible` is false while the object is mounted but off screen. */
  renderObject: (o: SheetObject, box: Box, s: { selected: boolean; visible: boolean }) => ReactNode;
  selectedId: string | null;
  onSelect: (id: string | null) => void;
  /** Asked first with each event of a press on a table or a chart; true when it was taken (a formula being typed points at it): nothing is selected. */
  onPress?: (event: SyntheticEvent, id: string) => boolean;
  /** Given where a table or a chart may be moved and resized: takes each change on release, as one request. */
  onDrop?: (ops: CellOp[], type: "table" | "chart") => Promise<unknown>;
  /** The viewer's zoom. The axes, the marker and the header are already drawn sizes; only a chart's own pixels are scaled here. */
  zoom?: number;
  /** On a phone: no chart is wider than the view. */
  fit?: boolean;
  /** Tells a screen reader where a chart went. */
  onSay?: (text: string) => void;
  /** The chart that had the focus is gone, and the focus with it: it began on this cell. */
  onLost?: (anchor: Anchor) => void;
}

/** Tables and charts take every pointer event. A pivot's cells belong to the host grid, so only its border is its own. */
const CAPTURE: Record<SheetObject["type"], "all" | "border"> = { table: "all", chart: "all", pivot: "border" };

const EDGES = {
  top: "inset-x-0 top-0 h-1 cursor-move",
  right: "inset-y-0 right-0 w-1 cursor-move",
  bottom: "inset-x-0 bottom-0 h-1 cursor-move",
  left: "inset-y-0 left-0 w-1 cursor-move",
} as const;

/** A wheel step in lines, in pixels. */
const WHEEL_LINE = 20;

interface Placed {
  object: SheetObject;
  box: Box;
  /** Anchored in the frozen columns: it does not scroll sideways. */
  pinned: boolean;
  /** Of a pinned table or pivot, how much of its width lies past the frozen columns. */
  loose: number;
}

const shownKey = (shown: ReadonlyMap<string, boolean>) => JSON.stringify([...shown]);

function canScroll(el: Element, dx: number, dy: number): boolean {
  const { overflowX, overflowY } = getComputedStyle(el);
  const room = (overflow: string, delta: number, at: number, view: number, all: number) => delta !== 0 && /auto|scroll/.test(overflow) && (delta < 0 ? at > 0 : at + view < all - 1);
  return room(overflowY, dy, el.scrollTop, el.clientHeight, el.scrollHeight) || room(overflowX, dx, el.scrollLeft, el.clientWidth, el.scrollWidth);
}

/**
 * The objects of a sheet, laid over the host grid's canvas and moved with its scroll position. Each object sits in a pane that
 * starts after the row numbers, the header and the frozen columns, so it goes under them. An object anchored in the frozen
 * columns stays put sideways; when it reaches past them it is cut where its last cell has scrolled to, and covers no other cell.
 */
export function ObjectLayer({ objects, extents, rows, cols, frozenCols, marker, header, scroller, renderObject, selectedId, onSelect, onPress, onDrop, zoom = 1, fit = false, onSay, onLost }: ObjectLayerProps) {
  const root = useRef<HTMLDivElement | null>(null);
  const nodes = useRef(new Map<string, HTMLElement>());
  const frozenWidth = cols.offset(frozenCols);
  /** The charts that were let go and whose change is on its way: each stays where it was dropped, and goes back if that is refused. */
  const [held, setHeld] = useState<ReadonlyMap<string, ChartPlace>>(() => new Map());
  const hold = (id: string, place: ChartPlace | null) =>
    setHeld(was => {
      const next = new Map(was);
      if (place === null) next.delete(id);
      else next.set(id, place);
      return next;
    });
  /** The width of the view beside the row numbers; only read when charts are fitted to it. */
  const [room, setRoom] = useState(Infinity);
  const placed = useMemo((): Placed[] => {
    // Charts float over cells and tables, so they come last; the sort keeps the list's order within each group.
    const ordered = [...objects].sort((a, b) => Number(a.type === "chart") - Number(b.type === "chart"));
    return ordered.map(listed => {
      const object = listed.type === "chart" ? { ...listed, ...held.get(listed.id) } : listed;
      const range = footprintOf(object, extents?.get(object.id));
      const { r, c } = object.anchor;
      const box = range === null || object.type === "chart" ? { x: cols.offset(c), y: rows.offset(r), w: object.type === "chart" ? Math.min(room, Math.round(object.px.w * zoom)) : 0, h: object.type === "chart" ? Math.round(object.px.h * zoom) : 0 } : boxOf(range, rows, cols);
      const pinned = (range?.c0 ?? c) < frozenCols;
      return { object, box, pinned, loose: pinned && range !== null ? Math.max(0, box.x + box.w - frozenWidth) : 0 };
    });
  }, [objects, extents, held, rows, cols, frozenCols, frozenWidth, zoom, room]);

  /** Mounted objects, each with whether it is on screen. State changes only when one comes near, goes away or crosses the edge. */
  const [shown, setShown] = useState<ReadonlyMap<string, boolean>>(() => new Map());
  const shownNow = useRef(shown);

  const place = useCallback(() => {
    if (scroller === null) return;
    const { scrollLeft, scrollTop, clientWidth, clientHeight } = scroller;
    setRoom(fit ? Math.max(1, clientWidth - marker) : Infinity);
    const height = clientHeight - header;
    const next = new Map<string, boolean>();
    for (const { object, box, pinned, loose } of placed) {
      const width = clientWidth - marker - (pinned ? 0 : frozenWidth);
      const x = pinned ? box.x : box.x - frozenWidth - scrollLeft;
      const y = box.y - scrollTop;
      const cut = Math.min(loose, scrollLeft);
      const node = nodes.current.get(object.id);
      // Mounted within one view of the screen, and let go only past two: a small scroll back and forth opens nothing again.
      const views = node === undefined ? 1 : 2;
      const near = x < (views + 1) * width && x + box.w > -views * width && y < (views + 1) * height && y + box.h > -views * height;
      // Unmounting what holds the focus would drop the person out of it.
      if (near || (node !== undefined && node.contains(document.activeElement))) {
        next.set(object.id, x < width && x + box.w - cut > 0 && y < height && y + box.h > 0);
      }
      if (node === undefined) continue;
      node.style.transform = `translate3d(${x}px, ${y}px, 0)`;
      const clip = cut > 0 ? `inset(0 ${cut}px 0 0)` : "";
      if (node.style.clipPath !== clip) node.style.clipPath = clip;
    }
    if (shownKey(next) === shownKey(shownNow.current)) return;
    shownNow.current = next;
    setShown(next);
  }, [scroller, placed, header, marker, frozenWidth, fit]);

  const ask = useHostScroll(scroller, place);
  // In the commit itself: a resized row or a new object is in place before the browser paints.
  useLayoutEffect(place, [place, shown]);

  const selected = useRef({ selectedId, onSelect });
  useEffect(() => {
    selected.current = { selectedId, onSelect };
  });
  useEffect(() => {
    if (scroller === null) return;
    const onPress = () => {
      if (selected.current.selectedId !== null) selected.current.onSelect(null);
    };
    scroller.addEventListener("pointerdown", onPress);
    // An object lies over the scroller, not in it: the wheel would scroll the page behind. Not passive, so it can be stopped.
    const layer = root.current;
    const onWheel = (event: WheelEvent) => {
      if (event.defaultPrevented || event.ctrlKey) return;
      const unit = event.deltaMode === 1 ? WHEEL_LINE : event.deltaMode === 2 ? scroller.clientHeight : 1;
      const dx = event.deltaX * unit;
      const dy = event.deltaY * unit;
      for (let el = event.target instanceof Element ? event.target : null; el !== null && el !== layer; el = el.parentElement) if (canScroll(el, dx, dy)) return;
      event.preventDefault();
      scroller.scrollBy(dx, dy);
    };
    // Nor does a finger on a chart reach the scroller. A table scrolls its own rows.
    let finger: { x: number; y: number } | null = null;
    const onTouch = (event: TouchEvent) => {
      const at = event.touches.length === 1 ? { x: event.touches[0]!.clientX, y: event.touches[0]!.clientY } : null;
      const from = finger;
      finger = at;
      if (event.type === "touchstart" || at === null || from === null || !(event.target instanceof Element) || event.target.closest("[data-object-type='chart']") === null) return;
      const [dx, dy] = [from.x - at.x, from.y - at.y];
      for (let el: Element | null = event.target; el !== null && el !== layer; el = el.parentElement) if (canScroll(el, dx, dy)) return;
      event.preventDefault();
      scroller.scrollBy(dx, dy);
    };
    layer?.addEventListener("wheel", onWheel, { passive: false });
    layer?.addEventListener("touchstart", onTouch, { passive: true });
    layer?.addEventListener("touchmove", onTouch, { passive: false });
    return () => {
      scroller.removeEventListener("pointerdown", onPress);
      layer?.removeEventListener("wheel", onWheel);
      layer?.removeEventListener("touchstart", onTouch);
      layer?.removeEventListener("touchmove", onTouch);
    };
  }, [scroller]);

  /** The chart that has the focus, or had it when it went away. */
  const inside = useRef<{ id: string; anchor: Anchor } | null>(null);
  useLayoutEffect(() => {
    const was = inside.current;
    if (was === null) return;
    const still = objects.find(o => o.id === was.id);
    if (still !== undefined) {
      inside.current = { id: still.id, anchor: still.anchor };
      return;
    }
    inside.current = null;
    if (document.activeElement === null || document.activeElement === document.body) onLost?.(was.anchor);
  }, [objects, onLost]);

  // The host's scroll bars stay usable: the panes end before them.
  const bars = scroller === null ? { right: 0, bottom: 0 } : { right: Math.max(0, scroller.offsetWidth - scroller.clientWidth), bottom: Math.max(0, scroller.offsetHeight - scroller.clientHeight) };

  // `overflow-clip`, not hidden: what takes the focus in an object that reaches past the edge would scroll a hidden pane, and the
  // object with it off its cells.
  return (
    <div ref={root} data-name="object-layer" className="pointer-events-none absolute inset-0 z-[5] overflow-clip" onBlur={ask} onFocusCapture={event => {
      const id = event.target.closest<HTMLElement>("[data-object-type='chart']")?.dataset.objectId;
      const object = objects.find(o => o.id === id);
      inside.current = object === undefined ? null : { id: object.id, anchor: object.anchor };
    }}>
      {scroller !== null &&
        placed.map(({ object, box, pinned }) => {
          const visible = shown.get(object.id);
          if (visible === undefined) return null;
          const all = CAPTURE[object.type] === "all";
          const ask = all && onPress !== undefined ? (event: SyntheticEvent) => void onPress(event, object.id) : undefined;
          return (
            <div key={object.id} data-pinned={pinned} className="absolute overflow-clip" style={{ left: marker + (pinned ? 0 : frozenWidth), top: header, ...bars }}>
              <div
                ref={node => {
                  if (node === null) nodes.current.delete(object.id);
                  else nodes.current.set(object.id, node);
                }}
                // A chart's own frame takes the focus and is the group.
                role={object.type === "chart" ? undefined : "group"}
                aria-label={object.type === "chart" ? undefined : object.name}
                data-object-id={object.id}
                data-object-type={object.type}
                className={cn("absolute top-0 left-0", all && "pointer-events-auto")}
                style={{ width: box.w, height: box.h }}
                onPointerDownCapture={
                  all
                    ? event => {
                        if (onPress?.(event, object.id) !== true) onSelect(object.id);
                      }
                    : undefined
                }
                onMouseDownCapture={ask}
                onPointerUpCapture={ask}
                onMouseUpCapture={ask}
                onClickCapture={ask}
              >
                {renderObject(object, box, { selected: object.id === selectedId, visible })}
                {onDrop !== undefined && object.type === "table" && object.fill_sheet !== true && (
                  <ObjectHandles selected={object.id === selectedId} object={object} box={box} rows={rows} cols={cols} scroller={scroller} marker={marker} header={header} frozenWidth={frozenWidth} onCommit={ops => onDrop(ops, "table")} />
                )}
                {onDrop !== undefined && object.type === "chart" && object.fill_sheet !== true && (
                  <ChartHandles selected={object.id === selectedId} chart={object} box={box} rows={rows} cols={cols} scroller={scroller} marker={marker} header={header} frozenWidth={frozenWidth} zoom={zoom} onSay={onSay} onHold={place => hold(object.id, place)} onCommit={ops => onDrop(ops, "chart")} />
                )}
                {!all && Object.entries(EDGES).map(([edge, place]) => <div key={edge} aria-hidden data-edge={edge} className={cn("pointer-events-auto absolute", place)} onPointerDown={() => onSelect(object.id)} />)}
              </div>
            </div>
          );
        })}
    </div>
  );
}
