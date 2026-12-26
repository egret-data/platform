import { useMemo } from "react";
import type { ObjectHeader, SheetObject } from "@/api/generated/model";
import type { TableObject as TableObjectDoc } from "../doc/objects";
import type { SheetThemeMode } from "../grid/theme/sheetTheme";
import type { Box } from "./geometry";
import { HostObjects, type HostGeometry } from "./HostObjects";
import { TableObject } from "./TableObject";

export interface SheetTablesProps {
  host: HostGeometry;
  ws: string;
  workbookId: string;
  objects: readonly SheetObject[];
  /** What the sheet's open said of its objects for this viewer. */
  headers: readonly ObjectHeader[];
  mode: SheetThemeMode;
  canWrite: boolean;
  gridlines?: boolean;
  /** The selected object of the sheet; null while its cells are what is selected. */
  selectedId: string | null;
  onSelect: (id: string | null) => void;
}

/**
 * The connected tables of a sheet, over its cells. Pivots and charts (G4, G5) and a table that fills its sheet (F6) are not
 * drawn here yet.
 */
export function SheetTables({ host, ws, workbookId, objects, headers, mode, canWrite, gridlines, selectedId, onSelect }: SheetTablesProps) {
  const tables = useMemo(() => objects.filter((o): o is TableObjectDoc => o.type === "table" && o.fill_sheet !== true), [objects]);
  const described = useMemo(() => new Map(headers.map(h => [h.id, h] as const)), [headers]);
  if (tables.length === 0) return null;
  return (
    <HostObjects
      {...host}
      objects={tables}
      selectedId={selectedId}
      onSelect={onSelect}
      renderObject={(o, box, s) => <Placed table={o as TableObjectDoc} box={box} host={host} active={s.selected} ws={ws} workbookId={workbookId} header={described.get(o.id) ?? null} mode={mode} canWrite={canWrite} gridlines={gridlines} />}
    />
  );
}

function Placed({ table, box, host, active, ...rest }: { table: TableObjectDoc; box: Box; host: HostGeometry; active: boolean } & Pick<SheetTablesProps, "ws" | "workbookId" | "mode" | "canWrite" | "gridlines"> & { header: ObjectHeader | null }) {
  const { r, c } = table.anchor;
  const { cols } = table.size;
  const { columns } = host;
  const colWidths = useMemo(() => columns.slice(c, c + Math.max(1, cols)).map(x => x.width), [columns, c, cols]);
  return <TableObject {...rest} table={table} box={box} active={active} colWidths={colWidths} captionHeight={host.rowHeight(r)} headerHeight={host.rowHeight(r + 1)} zoom={host.zoom} />;
}
