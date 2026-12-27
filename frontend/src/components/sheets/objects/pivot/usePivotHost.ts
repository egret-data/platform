import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { ApiError } from "@/api/client";
import { sheetsDrillViz } from "@/api/generated/sheets/sheets";
import type { CellRange, ObjectHeader, SheetObject, SheetTab, VizDrillResponse } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { tableTab, type TableObject } from "../../doc/objects";
import type { SheetCellSource } from "../../grid/sheet/SheetCellSource";
import { isMovedOn } from "../../grid/sheet/readRetry";
import { isSessionExpired } from "../../grid/sheet/sheetOpsErrors";
import type { CellStyle } from "../../grid/sheet/types";
import type { SheetGridApi } from "../../shell/gridApi";
import { metricTitle } from "../../viz/fields";
import { partHint, partStyle, pivotCellAt, withPartStyle, type PivotCell, type PivotObject } from "./pivotParts";
import { within } from "./pivotPlaces";

export const OPENING_ROWS = "Opening the rows behind this value…";
const CHANGED = "The data changed since this pivot was calculated. Try again once it is calculated anew.";
const OLD_SCREEN = "This sheet changed after this pivot was drawn, so the rows were not opened. It is being read again: then try once more.";
const NOT_OPENED = "The rows behind this value could not be opened. Try again.";
const WAIT = "Wait until this pivot is calculated";
const NOTHING_SHOWN = "This pivot shows no values to format";

/** Opening the rows behind a value adds a sheet: `why` says why that cannot be done here, or null. */
export interface PivotDrill {
  why: string | null;
  onDrilled: (tab: SheetTab) => void;
  /** The workbook revision of the cells on screen: another person's change may have moved what stands at a place. */
  rev: () => number | null;
  /** The screen is behind the workbook: reads both again. */
  onOld: () => void;
}

export interface PivotHostOptions {
  ws: string;
  workbookId: string;
  source: SheetCellSource;
  objects: readonly SheetObject[];
  headers: readonly ObjectHeader[];
  /** The object selected over the cells: while there is one, no cell of a pivot is. */
  selectedId: string | null;
  session: () => string | null;
  /** The session ended: opens the sheet again. */
  reopen: () => Promise<void> | void;
  drill?: PivotDrill;
  /** The pivots are being calculated: what is on screen is of before. */
  calculating: () => boolean;
  /** One change of a pivot, sent by the screen, which says a refusal. */
  onChange?: (id: string, fn: (pivot: PivotObject) => PivotObject) => void;
  onApi?: (api: SheetGridApi | null) => void;
  onRange?: (range: CellRange | null) => void;
}

/**
 * The pivots of a sheet for the screen around its grid: which one the selection is in, and what the format buttons then change. Like
 * `useExtractHost` it listens to the grid on the way to the screen. `open` is what Enter or a double click on a value does.
 */
export function usePivotHost({ ws, workbookId, source, objects, headers, selectedId, session, reopen, drill, calculating, onChange, onApi, onRange }: PivotHostOptions): {
  onApi: (api: SheetGridApi | null) => void;
  onRange: (range: CellRange | null) => void;
  open: (r: number, c: number) => string | Promise<string | null> | false;
} {
  const grid = useRef<SheetGridApi | null>(null);
  const [at, setAt] = useState<{ range: CellRange; r: number; c: number } | null>(null);
  const pivots = useMemo(() => new Map(objects.filter((o): o is PivotObject => o.type === "pivot").map(o => [o.id, o] as const)), [objects]);

  const cellAt = useCallback(
    (r: number, c: number): { id: string; cell: PivotCell | null } | null => {
      const place = source.pivotAt(r, c);
      const pivot = place === undefined ? undefined : pivots.get(place.id);
      return place === undefined || pivot === undefined ? null : { id: place.id, cell: pivotCellAt(place, pivot, r, c, (row, col) => source.display(row, col)) };
    },
    [pivots, source],
  );
  // Text, so that a load of cells elsewhere draws nothing again.
  const look = useCallback(() => {
    if (at === null || selectedId !== null) return "";
    const place = source.pivotList().find(p => within(at.range, p.range));
    const found = place === undefined ? null : cellAt(at.r, at.c);
    return found === null ? "" : JSON.stringify({ ...found, waits: place!.held || place!.view.state === "pending" });
  }, [at, cellAt, selectedId, source]);
  const subscribe = useCallback((notify: () => void) => source.subscribe(notify), [source]);
  const key = useSyncExternalStore(subscribe, look);
  const on = useMemo(() => (key === "" ? null : (JSON.parse(key) as { id: string; cell: PivotCell | null; waits: boolean })), [key]);
  // A pivot that got smaller under the selection is still the one being edited, until the selection moves.
  const [last, setLast] = useState<{ id: string; at: typeof at } | null>(null);
  if (on !== null && (last?.id !== on.id || last.at !== at)) setLast({ id: on.id, at });
  const id = on?.id ?? (last !== null && last.at === at && selectedId === null && pivots.has(last.id) ? last.id : null);

  const styles = id === null ? undefined : pivots.get(id)?.styles;
  const reads = id === null ? undefined : pivots.get(id)?.viz.source;
  const table = reads !== undefined && "tab" in reads ? objects.find((o): o is TableObject => o.type === "table" && o.id === reads.tab) : undefined;
  const metric = on?.cell?.metric ?? null;
  const label = useMemo(() => (metric === null ? "" : metricTitle(metric, headers.find(h => h.id === table?.id)?.columns ?? [], table === undefined ? undefined : tableTab(table))), [headers, metric, table]);
  // The screen's own functions are new on each of its renders; what is handed up must not be.
  const changeNow = useRef(onChange);
  useEffect(() => {
    changeNow.current = onChange;
  });
  const extend = useCallback(
    (api: SheetGridApi): SheetGridApi => {
      if (id === null) return { ...api, pivot: null };
      if (on === null) return { ...api, pivot: { id, part: null } };
      const { cell } = on;
      if (cell === null) return { ...api, pivot: { id, part: { hint: null, why: on.waits ? WAIT : NOTHING_SHOWN } } };
      const change = (patch: Parameters<typeof withPartStyle>[2]) => {
        changeNow.current?.(id, p => ({ ...p, styles: withPartStyle(p.styles ?? [], cell, patch) }));
        api.focus();
      };
      return {
        ...api,
        pivot: { id, part: { hint: partHint(cell, label), why: null } },
        style: { ...api.style, ...(partStyle(styles ?? [], cell) as Partial<CellStyle>) },
        format: change,
        clear: what => (what === "formats" ? change(null) : api.clear(what)),
      };
    },
    [id, label, on, styles],
  );
  const extendNow = useRef(extend);
  useEffect(() => {
    extendNow.current = extend;
    if (grid.current !== null) onApi?.(extend(grid.current));
  }, [extend, onApi]);
  const passApi = useCallback(
    (next: SheetGridApi | null) => {
      grid.current = next;
      onApi?.(next === null ? null : extendNow.current(next));
    },
    [onApi],
  );
  const passRange = useCallback(
    (range: CellRange | null) => {
      const cell = grid.current?.activeCell?.();
      setAt(range === null ? null : { range, r: cell?.r ?? range.r0, c: cell?.c ?? range.c0 });
      onRange?.(range);
    },
    [onRange],
  );

  const now = useRef({ drill, session, reopen, calculating });
  const here = useRef(true);
  useEffect(() => {
    now.current = { drill, session, reopen, calculating };
  });
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const asking = useRef(false);
  const open = useCallback(
    (r: number, c: number) => {
      const found = cellAt(r, c);
      const own = now.current;
      if (found?.cell?.value !== true || own.drill === undefined) return false;
      if (own.drill.why !== null) return own.drill.why;
      if (own.calculating()) return WAIT;
      const session = own.session();
      if (session === null || asking.current) return OPENING_ROWS;
      asking.current = true;
      return sheetsDrillViz(ws, workbookId, found.id, { session, at: found.cell.at, rev: own.drill.rev() })
        .then(
          reply => {
            // Whoever went to another sheet meanwhile is not taken away from it.
            if (here.current) now.current.drill?.onDrilled((reply.data as VizDrillResponse).tab);
            return null;
          },
          (error: unknown) => {
            if (isSessionExpired(error)) {
              void now.current.reopen();
              return CHANGED;
            }
            if (isMovedOn(error)) {
              now.current.drill?.onOld();
              return OLD_SCREEN;
            }
            return error instanceof ApiError && (error.status === 403 || error.code === "pivot_unavailable") ? errorText(error, NOT_OPENED) : NOT_OPENED;
          },
        )
        .finally(() => {
          asking.current = false;
        });
    },
    [cellAt, workbookId, ws],
  );
  return { onApi: passApi, onRange: passRange, open };
}
