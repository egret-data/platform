import { useCallback, useSyncExternalStore, type ReactNode } from "react";
import type { Theme } from "@glide-grid";
import { cn } from "@/lib/utils";
import type { TabSource } from "@/api/generated/model";
import type { ServerWindowSource } from "../grid/source/ServerWindowSource";

/** Where the rows come from, in the words of the person: a table's full name, or what kind of query it is. */
export function sourceLabel(source: TabSource): string {
  switch (source.type) {
    case "table":
      return [source.catalog, source.schema, source.table].filter(p => p !== "").join(".");
    case "dataset":
      return "Dataset";
    case "saved_query":
      return "Saved query";
    case "sql":
      return "SQL query";
  }
}

/** `counting…` until the server counted, then the number, or that there is none; the rows do not wait for it. */
export function useRowCountText(source: ServerWindowSource | null): string {
  return useSyncExternalStore(
    useCallback(notify => source?.subscribeTotal(notify) ?? (() => {}), [source]),
    () => {
      const total = source?.rowCount() ?? null;
      if (total !== null) return `${total.toLocaleString("en-US")} ${total === 1 ? "row" : "rows"}`;
      return source?.countState() === "unavailable" ? "row count unavailable" : "counting…";
    },
  );
}

export interface TableCaptionProps {
  name: string;
  from: TabSource;
  source: ServerWindowSource | null;
  /** Nothing can be read: no row count is on its way. */
  failed: boolean;
  height: number;
  /** The grid's theme at the viewer's zoom: its font, size and colours. */
  theme: Theme;
  /** Dragging it moves the table. */
  movable?: boolean;
  /** The filters, beside the name: the end of the line is off the screen when the table is wider. */
  chips?: ReactNode;
  /** The table's own menu, at the end of the line. */
  menu?: ReactNode;
}

/** The first line of a connected table: its name, where it reads from and how many rows there are. */
export function TableCaption({ name, from, source, failed, height, theme, movable = false, chips, menu }: TableCaptionProps) {
  const label = sourceLabel(from);
  const count = useRowCountText(source);
  return (
    <div
      data-name="table-caption"
      title={`${name} · ${label}`}
      className={cn("flex shrink-0 items-center gap-2 overflow-hidden whitespace-nowrap", movable && "cursor-move select-none")}
      style={{ height, fontFamily: theme.fontFamily, font: `${theme.baseFontStyle} ${theme.fontFamily}`, lineHeight: `${height}px`, padding: `0 ${theme.cellHorizontalPadding}px`, background: theme.bgHeader, color: theme.textHeader }}
    >
      <span className="min-w-0 truncate font-semibold">{name}</span>
      {chips}
      <span className="min-w-0 flex-1 truncate" style={{ color: theme.textMedium }}>
        {label}
      </span>
      {!failed && (
        <span data-name="table-row-count" className="shrink-0" style={{ color: theme.textMedium }}>
          {count}
        </span>
      )}
      {menu}
    </div>
  );
}
