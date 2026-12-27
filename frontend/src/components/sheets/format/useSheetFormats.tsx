import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { sheetsFormatView } from "@/api/generated/sheets/sheets";
import type { CellRange, CondRule, ObjectHeader } from "@/api/generated/model";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import type { LeaseGate } from "../collab/gate";
import { columnTitle, viewColumns } from "../doc/docOps";
import { tableTab, type TableObject } from "../doc/objects";
import { NARROW_WHY } from "../extract/extractActions";
import type { SheetCellSource } from "../grid/sheet/SheetCellSource";
import { isSessionExpired } from "../grid/sheet/sheetOpsErrors";
import type { ApplyOpsResponse } from "../grid/sheet/types";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import type { SheetGridApi } from "../shell/gridApi";
import type { TableTold } from "../objects/TableObject";
import { READ_ONLY_WHY } from "../shell/menuModel";
import { bandFill } from "./banding";
import type { FormatLayers } from "./condPaint";
import { useCondDraft } from "./condDrafts";
import type { Place } from "./condModel";
import { useFormatView } from "./useFormatView";

const BandingDialog = lazy(() => import("./BandingDialog").then(m => ({ default: m.BandingDialog })));
const CondPanel = lazy(() => import("./CondPanel").then(m => ({ default: m.CondPanel })));

/** Merged areas whose first cell is asked for by itself; more than fit a screen that way are left without a rule's colour. */
const MAX_ANCHORS = 20;
const NO_RULES: readonly CondRule[] = [];

export interface SheetFormatsOptions {
  ws: string;
  workbookId: string;
  tab: string;
  source: SheetCellSource;
  /** The open now on screen; a new object is a new session. */
  opened: { session: string | null; headers: readonly ObjectHeader[] };
  /** The workbook's revision now: a document save moves it and no value. */
  rev: number;
  tables: readonly TableObject[];
  selectedId: string | null;
  change: SheetOps["change"];
  reopen: () => Promise<void> | void;
  gate?: LeaseGate;
  canWrite: boolean;
  narrow: boolean;
  /** The element of the side panel, while it shows the rules. */
  host: HTMLElement | null;
  onApi?: (api: SheetGridApi | null) => void;
}

/** The cells on screen that `area` leaves out: frozen columns it has scrolled past, and the first cell of a merged area it cuts. */
export function besideArea(area: CellRange, frozenCols: number, merges: readonly CellRange[]): CellRange[] {
  const out: CellRange[] = [];
  if (frozenCols > 0 && area.c0 > 0) out.push({ r0: area.r0, c0: 0, r1: area.r1, c1: Math.min(frozenCols, area.c0) - 1 });
  let anchors = 0;
  for (const m of merges) {
    if (m.r0 > area.r1 || m.r1 < area.r0 || m.c0 > area.c1 || m.c1 < area.c0 || (m.r0 >= area.r0 && m.c0 >= area.c0)) continue;
    if (++anchors > MAX_ANCHORS) break;
    out.push({ r0: m.r0, c0: m.c0, r1: m.r0, c1: m.c0 });
  }
  return out;
}

/** What a reply says of the tables' rules. It leaves out the rules of a table it did not check the viewer's access for: that is not "none". */
export function rulesInReply(reply: Pick<ApplyOpsResponse, "objects" | "inverse">, tab: string): Map<string, readonly CondRule[]> {
  const named = new Set(reply.inverse.flatMap(op => ("object" in op && typeof op.object === "string" && op.op.startsWith("cond_") ? [op.object] : [])));
  const out = new Map<string, readonly CondRule[]>();
  for (const o of reply.objects?.find(t => t.tab === tab)?.objects ?? []) {
    if (o.type !== "table") continue;
    const rules = o.cond_formats ?? NO_RULES;
    if (rules.length > 0 || named.has(o.id)) out.set(o.id, rules);
  }
  return out;
}

/** Conditional formats and alternating colours of one open sheet: the colours for its grid, the rules of its tables, and the panel that edits them. */
export function useSheetFormats({ ws, workbookId, tab, source, opened, rev, tables, selectedId, change, reopen, gate, canWrite, narrow, host, onApi }: SheetFormatsOptions): {
  grid: { layers: FormatLayers | null; onArea: (area: CellRange) => void };
  onRange: (range: CellRange | null) => void;
  onReply: (reply: ApplyOpsResponse) => void;
  rulesOf: (id: string) => readonly CondRule[] | undefined;
  onTold: (id: string, told: TableTold) => void;
  /** Adds the dialog of the alternating colours to the grid's API on its way to the menu bar. */
  onApi: (api: SheetGridApi | null) => void;
  dialog: ReactNode;
  panel: ReactNode;
} {
  const now = useSyncExternalStore(useCallback(notify => source.subscribe(notify), [source]), () => source.formats);
  const [area, setArea] = useState<CellRange | null>(null);
  const onArea = useCallback((next: CellRange) => setArea(before => (before !== null && before.r0 === next.r0 && before.c0 === next.c0 && before.r1 === next.r1 && before.c1 === next.c1 ? before : next)), []);
  const rows = source.rowCount();
  const cols = source.colCount();
  const seen = area === null ? null : { r0: Math.max(0, area.r0), c0: Math.max(0, area.c0), r1: Math.min(rows - 1, area.r1), c1: Math.min(cols - 1, area.c1) };
  const wanted = seen === null || seen.r1 < seen.r0 || seen.c1 < seen.c0 ? null : seen;

  // A session that expired is opened again once; the new one asks by itself.
  const reopened = useRef(false);
  const view = useFormatView({
    post: async (body, signal) => {
      try {
        const reply = await sheetsFormatView(ws, workbookId, tab, body, { signal });
        if (reply.status !== 200) throw new Error(`the format view answered ${reply.status}`);
        reopened.current = false;
        return reply.data;
      } catch (error) {
        if (!signal.aborted && isSessionExpired(error) && !reopened.current) {
          reopened.current = true;
          void reopen();
        }
        throw error;
      }
    },
    session: opened.session,
    rev: Math.max(rev, now.rev ?? 0),
    atLeast: now.rev === null,
    read: now.read,
    layout: now.layout,
    hasRules: now.rules.length > 0,
    area: wanted,
    also: wanted === null ? undefined : besideArea(wanted, source.frozen.columns, source.merges()),
  });
  const { styleAt } = view;
  const { bands } = now;
  const plain = now.rules.length === 0 && bands.length === 0;
  const layers = useMemo((): FormatLayers | null => (plain ? null : { band: (r, c) => bandFill(bands, r, c), cond: styleAt }), [plain, bands, styleAt]);
  const grid = useMemo(() => ({ layers, onArea }), [layers, onArea]);

  // The tables' rules: what the open said, then what the replies to edits say.
  const [edited, setEdited] = useState<{ opened: object; rules: ReadonlyMap<string, readonly CondRule[]> }>({ opened, rules: new Map() });
  if (edited.opened !== opened) setEdited({ opened, rules: new Map() });
  const onReply = useCallback(
    (reply: ApplyOpsResponse) => {
      const said = rulesInReply(reply, tab);
      if (said.size > 0) setEdited(before => ({ ...before, rules: new Map([...before.rules, ...said]) }));
    },
    [tab],
  );
  const rulesOf = useCallback((id: string) => edited.rules.get(id), [edited]);
  const [told, setTold] = useState<ReadonlyMap<string, TableTold>>(new Map());
  const onTold = useCallback((id: string, next: TableTold) => setTold(before => (JSON.stringify(before.get(id)) === JSON.stringify(next) ? before : new Map([...before, [id, next]]))), []);

  const range = useRef<CellRange | null>(null);
  const onRange = useCallback((next: CellRange | null) => {
    range.current = next;
  }, []);
  const gridApi = useRef<SheetGridApi | null>(null);
  const [banding, setBanding] = useState<{ selected: CellRange | null } | null>(null);
  const alternating = useMemo(() => ({ narrow, open: () => setBanding({ selected: range.current }) }), [narrow]);
  const passApi = useCallback(
    (next: SheetGridApi | null) => {
      gridApi.current = next;
      onApi?.(next === null ? null : { ...next, alternating });
    },
    [alternating, onApi],
  );
  const { open: draft, set: setDraft, anyDirty } = useCondDraft(workbookId, tab);
  useUnsavedChangesWarning(anyDirty);

  // The panel follows the selected table until another list is picked in it; a rule being written keeps its own.
  const [picked, setPicked] = useState<{ place: Place; selectedId: string | null } | null>(null);
  const isTable = (id: string | null): id is string => id !== null && tables.some(t => t.id === id);
  const follows: Place = isTable(selectedId) ? { kind: "table", id: selectedId } : { kind: "cells" };
  const asked = draft?.place ?? (picked !== null && picked.selectedId === selectedId ? picked.place : follows);
  const place: Place = asked.kind === "table" && !isTable(asked.id) ? { kind: "cells" } : asked;
  // A table that is gone takes the rule that was being written for it along.
  const orphan = draft !== null && draft.place.kind === "table" && !isTable(draft.place.id);
  useEffect(() => {
    if (orphan) setDraft(null);
  }, [orphan, setDraft]);

  let panel: ReactNode = null;
  if (host !== null) {
    const table = place.kind === "table" ? tables.find(t => t.id === place.id) : undefined;
    const header = table === undefined ? undefined : opened.headers.find(h => h.id === table.id);
    const own = table === undefined ? undefined : told.get(table.id);
    const columns = table === undefined ? [] : own !== undefined && own.columns.length > 0 ? own.columns : viewColumns(tableTab(table), header?.columns ?? []).map(c => ({ id: c.id, title: columnTitle(c) }));
    const blocked = gate?.blocked() === true;
    panel = createPortal(
      <Suspense fallback={<p className="p-3 text-sm text-muted-foreground">Loading rules…</p>}>
        <CondPanel
          places={[{ kind: "cells", name: "Cells of this sheet" }, ...tables.map(t => ({ kind: "table" as const, id: t.id, name: t.name }))]}
          place={place}
          onPlace={next => setPicked({ place: next, selectedId })}
          rules={table === undefined ? now.rules : (edited.rules.get(table.id) ?? header?.cond_formats ?? NO_RULES)}
          skipped={table === undefined ? view.skipped : (own?.skipped ?? [])}
          columns={columns}
          hidden={header?.error === "source_forbidden"}
          readOnly={!canWrite ? READ_ONLY_WHY : blocked ? (gate?.refusal() ?? "Someone else is editing this workbook.") : narrow ? NARROW_WHY : null}
          failed={place.kind === "cells" && view.failed}
          onRetry={view.retry}
          change={change}
          control={() => gate?.refusal() ?? null}
          draft={orphan ? null : draft}
          setDraft={setDraft}
          sheet={{ rows, cols }}
          selected={() => range.current}
        />
      </Suspense>,
      host,
    );
  }
  const dialog =
    banding === null || !canWrite ? null : (
      <Suspense fallback={null}>
        <BandingDialog bands={bands} selected={banding.selected} sheet={{ rows, cols }} change={change} control={() => gate?.refusal() ?? null} onClose={() => setBanding(null)} focusGrid={() => gridApi.current?.focus()} />
      </Suspense>
    );
  return { grid, onRange, onReply, rulesOf, onTold, onApi: passApi, dialog, panel };
}
