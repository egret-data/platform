import { useEffect, useRef } from "react";
import { cn } from "@/lib/utils";
import { formatAddress } from "../shell/nameBoxParse";
import { boxOf } from "./geometry";
import type { TableObject } from "../doc/objects";
import type { CellOp } from "../grid/sheet/types";
import { rangeOfPlace, tableDrag, type Grip } from "./objectMove";
import { useObjectDrag, type DragView } from "./useObjectDrag";

/** Half outside the table: its own scroll bars stay free. */
const GRIPS: [Exclude<Grip, "move">, string][] = [
  ["right", "top-0 bottom-1.5 -right-[3px] w-1.5 cursor-ew-resize"],
  ["bottom", "left-0 right-1.5 -bottom-[3px] h-1.5 cursor-ns-resize"],
  ["corner", "-right-1 -bottom-1 size-2.5 cursor-nwse-resize"],
];

/**
 * The grips of a table: its caption moves it, two edges and the corner resize it, and an outline shows the cells it would take. For the
 * pointer only; the keyboard has "Move or resize…" in the table's menu and in the Data menu.
 */
export function ObjectHandles({ selected, object, onCommit, ...view }: DragView & { selected: boolean; object: TableObject; onCommit: (ops: CellOp[]) => Promise<unknown> }) {
  const { start, ghost } = useObjectDrag({ ...view, model: tableDrag(object), onCommit });
  const root = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const table = root.current?.closest<HTMLElement>("[data-object-id]");
    if (table == null) return;
    const onPress = (event: PointerEvent) => {
      if (!(event.target instanceof Element) || event.target.closest("[data-name='table-caption']") === null || event.target.closest("button, a, input") !== null) return;
      start(event, "move");
    };
    table.addEventListener("pointerdown", onPress);
    return () => table.removeEventListener("pointerdown", onPress);
  }, [start]);

  const { box, rows, cols } = view;
  const to = ghost === null ? null : boxOf(rangeOfPlace(ghost), rows, cols);
  return (
    <div ref={root} aria-hidden className="pointer-events-none absolute inset-0 z-10">
      {GRIPS.map(([grip, place]) => (
        <div
          key={grip}
          data-grip={grip}
          className={cn("pointer-events-auto absolute", place, grip === "corner" && (selected ? "rounded-[2px] border border-background bg-primary" : ""))}
          onPointerDown={event => {
            // The table takes the focus, as on a press inside it, and stays mounted while the sheet scrolls it away.
            root.current?.closest("[data-object-id]")?.querySelector<HTMLElement>("[data-name='table-object']")?.focus({ preventScroll: true });
            event.preventDefault();
            start(event.nativeEvent, grip);
          }}
        />
      ))}
      {to !== null && ghost !== null && (
        <div data-name="object-ghost" className="absolute border-2 border-primary bg-primary/10" style={{ left: to.x - box.x, top: to.y - box.y, width: to.w, height: to.h }}>
          <span className="absolute top-1 left-1 rounded bg-primary px-1.5 py-0.5 text-xs whitespace-nowrap text-primary-foreground">
            {`${formatAddress(ghost.anchor.r, ghost.anchor.c)} · ${ghost.size.rows} × ${ghost.size.cols}`}
          </span>
        </div>
      )}
    </div>
  );
}
