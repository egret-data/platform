import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { CellRange, ExportFormat, LinkedBlock, ExtractMode, SheetObject, SheetSnapshot } from "@/api/generated/model";
import { PHONE_VIEWPORT_PX, useIsNarrowViewport } from "@/lib/useIsNarrowViewport";
import { tablesOverCells, type TableObject } from "../doc/objects";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import type { SheetGridApi } from "../shell/gridApi";
import { ExtractDialog } from "./ExtractDialog";
import { linkAt } from "./extractModel";
import { TableMenu } from "./TableMenu";

/** What the Data menu and a table's own menu can do on the open sheet. The answers are read when the menu opens. */
export interface ExtractApi {
  /** The sheet has a connected table. */
  hasTable: () => boolean;
  /** The selected cell is in a block that is linked to a table. */
  onLink: () => boolean;
  /** The screen is too small for the dialog: the workbook is for reading there. */
  narrow: boolean;
  open: (mode: ExtractMode, tableId?: string) => void;
}

export interface ExtractLinks {
  get: () => readonly LinkedBlock[];
  set: (links: readonly LinkedBlock[]) => void;
}

/** The linked blocks of the open sheet: what its open said, then what each reply to a write says. */
export function useExtractLinks(snapshot: SheetSnapshot): ExtractLinks {
  const now = useRef<readonly LinkedBlock[]>(snapshot.extracts ?? []);
  useEffect(() => {
    now.current = snapshot.extracts ?? [];
  }, [snapshot]);
  return useMemo(() => ({ get: () => now.current, set: links => (now.current = links) }), []);
}

interface Asked {
  mode: ExtractMode;
  tableId: string | null;
  link: LinkedBlock | null;
  active: CellRange | null;
}

export interface ExtractHostOptions {
  ws: string;
  workbookId: string;
  tab: string;
  objects: readonly SheetObject[];
  /** The selected object; null while cells are what is selected. */
  selectedId: string | null;
  links: ExtractLinks;
  canWrite: boolean;
  canExport: boolean;
  once: SheetOps["once"];
  /** Opens "Move or resize…" for a table (G3 F8). */
  onMove?: (id: string) => void;
  /** Make a table the whole sheet (G3 F6). */
  onFill?: (id: string) => void;
  /** Opens the side pane of a table (G3 F11). */
  onOptions?: (id: string) => void;
  /** Makes a pivot that reads the table, and deletes it (G4 T10). */
  onPivot?: (id: string) => void;
  onDelete?: (id: string) => void;
  /** Exports the rows of a table to a file. */
  onDownload?: (id: string, format: ExportFormat) => void;
  onApi?: (api: SheetGridApi | null) => void;
  onRange?: (range: CellRange | null) => void;
}

/**
 * Extract, Update extract and Explode on one sheet: adds them to the grid's API for the menu bar, gives each table a menu and holds the
 * dialog. It listens to the grid's selection and API on their way to the screen, so the grid itself knows nothing of it.
 */
export function useExtractHost({ ws, workbookId, tab, objects, selectedId, links, canWrite, canExport, once, onMove, onFill, onOptions, onPivot, onDelete, onDownload, onApi, onRange }: ExtractHostOptions): {
  dialog: ReactNode;
  onApi: (api: SheetGridApi | null) => void;
  onRange: (range: CellRange | null) => void;
  tableMenu: ((table: TableObject) => ReactNode) | undefined;
} {
  const tables = useMemo(() => tablesOverCells(objects), [objects]);
  const [asked, setAsked] = useState<Asked | null>(null);
  const range = useRef<CellRange | null>(null);
  const grid = useRef<SheetGridApi | null>(null);
  const now = useRef({ tables, selectedId });
  useEffect(() => {
    now.current = { tables, selectedId };
  }, [tables, selectedId]);
  const narrow = useIsNarrowViewport(PHONE_VIEWPORT_PX);

  const api = useMemo((): ExtractApi => {
    // With a table selected, the cells selected before are not what the person is on.
    const link = () => (now.current.selectedId === null ? linkAt(links.get(), range.current) : null);
    return {
      hasTable: () => now.current.tables.length > 0,
      onLink: () => link() !== null,
      narrow,
      open: (mode, tableId) => {
        const block = mode === "update" ? link() : null;
        if (mode === "update" ? block === null : now.current.tables.length === 0) return;
        setAsked({ mode, tableId: tableId ?? now.current.selectedId, link: block, active: range.current });
      },
    };
  }, [links, narrow]);
  const passApi = useCallback(
    (next: SheetGridApi | null) => {
      grid.current = next;
      onApi?.(next === null ? null : { ...next, extract: api });
    },
    [api, onApi],
  );
  const passRange = useCallback(
    (next: CellRange | null) => {
      range.current = next;
      onRange?.(next);
    },
    [onRange],
  );
  const close = useCallback(() => setAsked(null), []);
  const focusGrid = useCallback(() => grid.current?.focus(), []);

  const tableMenu = useMemo(() => {
    if (canWrite && !narrow) return (table: TableObject) => <TableMenu name={table.name} canExport={canExport} onPick={mode => api.open(mode, table.id)} onMove={onMove === undefined ? undefined : () => onMove(table.id)} onFill={onFill === undefined ? undefined : () => onFill(table.id)} onOptions={onOptions === undefined ? undefined : () => onOptions(table.id)} onPivot={onPivot === undefined ? undefined : () => onPivot(table.id)} onDelete={onDelete === undefined ? undefined : () => onDelete(table.id)} onDownload={onDownload === undefined ? undefined : format => onDownload(table.id, format)} />;
    // A reader exports too, and a phone: a notice of the sheet's CSV sends people here for all the rows.
    if (canExport && onDownload !== undefined) return (table: TableObject) => <TableMenu name={table.name} canExport onDownload={format => onDownload(table.id, format)} />;
    return undefined;
  }, [canWrite, canExport, narrow, api, onMove, onFill, onOptions, onPivot, onDelete, onDownload]);
  const dialog = asked === null || !canWrite ? null : <ExtractDialog ws={ws} workbookId={workbookId} tab={tab} mode={asked.mode} tables={tables} tableId={tables.some(t => t.id === asked.tableId) ? asked.tableId : null} link={asked.link} active={asked.active} run={once} onClose={close} focusGrid={focusGrid} />;
  return { dialog, onApi: passApi, onRange: passRange, tableMenu };
}
