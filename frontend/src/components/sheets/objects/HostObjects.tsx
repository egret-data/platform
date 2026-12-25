import { useMemo, type RefObject } from "react";
import { makeAxis } from "./geometry";
import { ObjectLayer, type ObjectLayerProps } from "./ObjectLayer";
import { useHostScroller } from "./useHostScroll";

/**
 * What the host grid hands its object layer. `columns` and `rowHeight` are the very sizes it draws with, zoom included;
 * `defaultRowHeight`, `marker` and `header` are at 100 % and are scaled here, rounded as the grid rounds them.
 */
export interface HostGeometry {
  frame: RefObject<HTMLElement | null>;
  columns: readonly { width: number }[];
  rowCount: number;
  defaultRowHeight: number;
  /** The rows with a height of their own (a new object when one changed), and the height the grid draws for a row. */
  sizedRows: Readonly<Record<string, number>>;
  rowHeight: (row: number) => number;
  frozenCols: number;
  marker: number;
  header: number;
  /** The viewer's zoom (1 is 100 %). */
  zoom?: number;
}

/** `ObjectLayer` over a sheet's grid: the axes from the grid's own sizes, and the grid's scroller once it is there. */
export function HostObjects({ frame, columns, rowCount, defaultRowHeight, sizedRows, rowHeight, marker, header, zoom = 1, ...rest }: HostGeometry & Omit<ObjectLayerProps, "rows" | "cols" | "scroller">) {
  const scroller = useHostScroller(frame);
  const cols = useMemo(() => makeAxis(columns.length, 0, new Map(columns.map((c, i) => [i, c.width]))), [columns]);
  const rows = useMemo(
    () => makeAxis(rowCount, Math.round(defaultRowHeight * zoom), new Map(Object.keys(sizedRows).map(r => [Number(r), rowHeight(Number(r))]))),
    // `rowHeight` is a new function on each render of the grid; what it answers changes only with `sizedRows` and the default.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [rowCount, defaultRowHeight, sizedRows, zoom],
  );
  return <ObjectLayer rows={rows} cols={cols} scroller={scroller} marker={Math.round(marker * zoom)} header={Math.round(header * zoom)} zoom={zoom} {...rest} />;
}
