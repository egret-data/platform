import { useRef } from "react";

/** How narrow and how wide a column can be dragged, at 100 % (Glide's own defaults). */
export const MIN_DRAG_WIDTH = 50;
export const MAX_DRAG_WIDTH = 500;

interface Drag {
  index: number;
  from: number;
  at: number | null;
  ended: boolean;
  /** The press before this one was a drag that moved; a click right after it must not fit. */
  afterDrag: boolean;
}
const moved = (d: Drag) => d.at !== null && d.at !== d.from;

/**
 * Sorts out Glide's resize calls. A press on a column edge always ends in `onColumnResizeEnd`, moved or not, with Glide's
 * smallest width when it did not move. A double-click is two such presses and then one more `onColumnResize`, with no
 * end of its own: that one asks for the width that fits. With several columns selected Glide repeats the calls for each.
 * A click within Glide's double-click window after a drag is not a fit: the dragged width stays.
 */
export function useColumnDrag() {
  const drag = useRef<Drag | null>(null);
  return {
    start(index: number, width: number) {
      const before = drag.current;
      drag.current = { index, from: width, at: null, ended: false, afterDrag: before !== null && before.ended && moved(before) };
    },
    /** "drag" while one is under way, "fit" for a double-click's last call; "nothing" after a drag, as Glide also takes two quick drags for a double-click. */
    move(index: number, width: number): "drag" | "fit" | "nothing" {
      const d = drag.current;
      if (d === null) return "fit";
      if (d.ended) return moved(d) || d.afterDrag ? "nothing" : "fit";
      if (index === d.index) d.at = width;
      return "drag";
    },
    end(): "save" | "nothing" {
      const d = drag.current;
      if (d === null) return "nothing";
      d.ended = true;
      return moved(d) ? "save" : "nothing";
    },
  };
}
