import { X } from "lucide-react";
import type { FilterSpec } from "@/api/generated/model";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { chipText, FilterChips } from "../ColumnsPanel";

/** One chip's widest, at 100 %. */
const CHIP = 150;
/** What the caption keeps for the table's name, source, row count and menu, at 100 %. */
const KEPT = 250;

/** How many of `count` chips stand in a caption this wide (at 100 %); the rest are behind "+3". */
export function chipsThatFit(width: number, count: number): number {
  const room = Math.max(0, Math.floor((width - KEPT) / CHIP));
  return Math.min(room, count);
}

export interface TableFiltersProps {
  filters: readonly FilterSpec[];
  titles: ReadonlyMap<string, string>;
  canWrite: boolean;
  /** The caption's width on screen, and the viewer's zoom. */
  width: number;
  zoom: number;
  onRemove: (column: string) => void;
}

/** A table's filters in its caption: as many chips as fit, then "+3", which lists them all. */
export function TableFilters({ filters, titles, canWrite, width, zoom, onRemove }: TableFiltersProps) {
  if (filters.length === 0) return null;
  const fit = chipsThatFit(width / zoom, filters.length);
  const rest = filters.length - fit;
  return (
    <>
      {fit > 0 && (
        <ul aria-label="Filters" className="flex shrink-0 items-center gap-1 self-center leading-none">
          {filters.slice(0, fit).map(filter => {
            const text = chipText(filter, titles);
            return (
              <li key={filter.column} title={text} className="inline-flex items-center gap-0.5 rounded-full border bg-muted px-1.5 py-px text-foreground" style={{ maxWidth: (CHIP - 4) * zoom, fontSize: "0.85em" }}>
                <span className="truncate">{text}</span>
                {canWrite && (
                  <button type="button" aria-label={`Remove filter on ${filter.column}`} onClick={() => onRemove(filter.column)} className="shrink-0 rounded-full hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                    <X aria-hidden className="h-3 w-3" />
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {rest > 0 && (
        <Popover>
          <PopoverTrigger asChild>
            <button type="button" aria-label={filters.length === 1 ? "1 filter" : `All ${filters.length} filters`} className="shrink-0 self-center rounded-full border bg-muted px-1.5 leading-tight text-foreground hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" style={{ fontSize: "0.85em" }}>
              +{rest}
            </button>
          </PopoverTrigger>
          {/* The list is the table's child to React: a press in it would reach the table, which takes the focus and so closes it. */}
          <PopoverContent align="end" className="w-72 p-3" onPointerDown={event => event.stopPropagation()}>
            <FilterChips filters={filters} titles={titles} onRemove={onRemove} canWrite={canWrite} />
          </PopoverContent>
        </Popover>
      )}
    </>
  );
}
