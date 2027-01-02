import * as React from "react";

import { cn } from "@/lib/utils";
import { ScrollCue, useHorizontalOverflow } from "@/components/ui/scroll-cue";

/**
 * A table wider than its room scrolls sideways inside its container, and a
 * shade on the clipped edge says so (KI-233): at 390px a list's last columns
 * used to sit past the edge with nothing to show they were there.
 */
function Table({
  className,
  scrollLabel,
  ...props
}: React.ComponentProps<"table"> & {
  /** Names the scrolling region, which then takes the keyboard while there is something to scroll to. */
  scrollLabel?: string;
}) {
  const { setScroller, start, end } = useHorizontalOverflow<HTMLDivElement>();
  return (
    <div className="relative w-full">
      <div
        ref={setScroller}
        data-slot="table-container"
        className="w-full overflow-x-auto"
        {...(scrollLabel && (start || end) ? { tabIndex: 0, role: "region", "aria-label": scrollLabel } : {})}
      >
        <table
          data-slot="table"
          className={cn("w-full caption-bottom text-sm", className)}
          {...props}
        />
      </div>
      <ScrollCue start={start} end={end} />
    </div>
  );
}

function TableHeader({ className, ...props }: React.ComponentProps<"thead">) {
  return (
    <thead
      data-slot="table-header"
      className={cn("[&_tr]:border-b", className)}
      {...props}
    />
  );
}

function TableBody({ className, ...props }: React.ComponentProps<"tbody">) {
  return (
    <tbody
      data-slot="table-body"
      className={cn("[&_tr:last-child]:border-0", className)}
      {...props}
    />
  );
}

function TableFooter({ className, ...props }: React.ComponentProps<"tfoot">) {
  return (
    <tfoot
      data-slot="table-footer"
      className={cn(
        "bg-muted/50 border-t font-medium [&>tr]:last:border-b-0",
        className,
      )}
      {...props}
    />
  );
}

/**
 * Hover fill for a pinned (`sticky right-0`) action cell of a `ui/table` row.
 * The row hovers with `bg-muted/50`; a pinned cell carries an opaque
 * `bg-background` so scrolled columns cannot show through it, which would hide
 * that hover state. Painting the same translucent fill on a pseudo-element
 * above the cell's own background and below its content makes the pinned cell
 * read as the rest of the hovered row instead of staying a white box (and
 * without stacking a second tint on the row).
 */
const PINNED_HOVER_CELL =
  "before:pointer-events-none before:absolute before:inset-0 before:-z-10 before:content-[''] before:bg-muted/50 before:opacity-0 before:transition-opacity group-hover:before:opacity-100";

function TableRow({ className, ...props }: React.ComponentProps<"tr">) {
  return (
    <tr
      data-slot="table-row"
      className={cn(
        "group hover:bg-muted/50 data-[state=selected]:bg-muted border-b transition-colors",
        className,
      )}
      {...props}
    />
  );
}

function TableHead({ className, ...props }: React.ComponentProps<"th">) {
  return (
    <th
      data-slot="table-head"
      className={cn(
        "text-foreground h-10 px-2 py-0.5 text-left align-middle font-medium whitespace-nowrap [&:has([role=checkbox])]:pr-0 [&>[role=checkbox]]:translate-y-[2px]",
        "font-bold",
        className,
      )}
      {...props}
    />
  );
}

function TableCell({ className, ...props }: React.ComponentProps<"td">) {
  return (
    <td
      data-slot="table-cell"
      className={cn(
        "px-2 py-0.5 align-middle whitespace-nowrap [&:has([role=checkbox])]:pr-0 [&>[role=checkbox]]:translate-y-[2px]",
        className,
      )}
      {...props}
    />
  );
}

function TableCaption({
  className,
  ...props
}: React.ComponentProps<"caption">) {
  return (
    <caption
      data-slot="table-caption"
      className={cn("text-muted-foreground mt-2 text-sm", className)}
      {...props}
    />
  );
}

export {
  PINNED_HOVER_CELL, Table, TableBody, TableCaption, TableCell, TableFooter,
  TableHead, TableHeader, TableRow
};
