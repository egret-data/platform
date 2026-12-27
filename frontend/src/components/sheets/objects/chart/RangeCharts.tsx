import { useEffect, useMemo, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { CellRange, WorkbookDoc } from "@/api/generated/model";
import type { SheetCellSource } from "../../grid/sheet/SheetCellSource";

/** A chart over cells runs again when they have been left alone for this long. */
export const RANGE_REST_MS = 500;

interface Watched {
  id: string;
  range: CellRange;
}

/** The charts of the workbook, on any sheet, that read cells of sheet `tab`. */
function readers(doc: WorkbookDoc, tab: string): Watched[] {
  return (doc.tabs ?? []).flatMap(t => (t.objects ?? []).flatMap(o => (o.type === "chart" && "range" in o.viz.source && o.viz.source.range.tab === tab ? [{ id: o.id, range: o.viz.source.range.range }] : [])));
}

/** What the server says of each cell of a range; undefined where it has not said yet: not loaded, or typed and not saved. */
function valuesOf(source: SheetCellSource, { r0, c0, r1, c1 }: CellRange): (string | undefined)[] {
  const out: (string | undefined)[] = [];
  for (let r = r0; r <= r1; r++) {
    for (let c = c0; c <= c1; c++) {
      const cell = source.isPending(r, c) ? undefined : source.peek(r, c);
      out.push(cell === undefined ? undefined : JSON.stringify(cell));
    }
  }
  return out;
}

/**
 * Runs the charts that read cells of the open sheet again when a value in their range changed: typed there, or worked out anew by a
 * formula. One on another sheet runs when it is shown next. Cells that are only read in as the person scrolls are no change.
 */
export function RangeCharts({ ws, workbookId, tab, source, doc, settled, idle }: { ws: string; workbookId: string; tab: string; source: SheetCellSource; doc: WorkbookDoc; settled: () => boolean; idle: () => Promise<void> }) {
  const client = useQueryClient();
  const key = JSON.stringify(useMemo(() => readers(doc, tab), [doc, tab]));
  const ops = useRef({ settled, idle });
  useEffect(() => {
    ops.current = { settled, idle };
  });
  useEffect(() => {
    const watched = JSON.parse(key) as Watched[];
    if (watched.length === 0) return;
    const run = (id: string) => void client.invalidateQueries({ queryKey: ["sheetsRunViz", ws, workbookId, id] });
    const seen = new Map(watched.map(w => [w.id, valuesOf(source, w.range)]));
    const look = () => {
      for (const { id, range } of watched) {
        const before = seen.get(id)!;
        const now = valuesOf(source, range);
        if (now.some((v, i) => v !== undefined && before[i] !== undefined && v !== before[i])) run(id);
        seen.set(id, now.map((v, i) => v ?? before[i]));
      }
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = source.subscribe(() => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        timer = undefined;
        look();
      }, RANGE_REST_MS);
    });
    return () => {
      stop();
      clearTimeout(timer);
      if (timer !== undefined) look();
    };
  }, [client, key, source, workbookId, ws]);
  // Left before its last edit was saved: what that edit changes is not seen here any more.
  const last = useRef(key);
  useEffect(() => {
    last.current = key;
  });
  useEffect(
    () => () => {
      const watched = JSON.parse(last.current) as Watched[];
      if (watched.length > 0 && !ops.current.settled()) void ops.current.idle().then(() => watched.forEach(w => void client.invalidateQueries({ queryKey: ["sheetsRunViz", ws, workbookId, w.id] })));
    },
    [client, workbookId, ws],
  );
  return null;
}
