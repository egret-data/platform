import { MoreVertical } from "lucide-react";
import { useEffect, useRef } from "react";
import type { SheetObject } from "@/api/generated/model";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import type { CellOp } from "../../grid/sheet/types";
import { chartOps, type ChartObjectDoc, type Restack } from "./chartOps";
import type { ChartHost } from "./ChartObject";

const STACK: [Restack, string, string, string][] = [
  ["front", "Bring to front", "This chart is in front already", "Brought to front"],
  ["back", "Send to back", "This chart is at the back already", "Sent to back"],
  ["forward", "Bring forward", "This chart is in front already", "Brought forward"],
  ["backward", "Send backward", "This chart is at the back already", "Sent backward"],
];

/** What the menu of a chart offers this person: nothing that would not work for them. */
export function chartMenuParts(host: ChartHost, canWrite: boolean) {
  return { edit: canWrite && host.onEdit !== undefined, change: canWrite, ownSheet: canWrite && host.onOwnSheet !== undefined, save: host.onSave !== undefined };
}

export interface ChartMenuProps {
  chart: ChartObjectDoc;
  objects: readonly SheetObject[];
  host: ChartHost;
  canWrite: boolean;
  filled?: boolean;
  open: boolean;
  onOpen: (open: boolean) => void;
  /** Opens the rows of the chart, and why there are none to open. */
  onData: () => void;
  dataWhy: string | null;
}

/** The menu of a chart on a sheet, on its name bar; a right click anywhere on the chart opens it too. */
export function ChartMenu({ chart, objects, host, canWrite, filled = false, open, onOpen: setOpen, onData, dataWhy }: ChartMenuProps) {
  const button = useRef<HTMLButtonElement | null>(null);
  // What a pick opens takes the focus, and a chart that is gone cannot get it back.
  const left = useRef(false);
  useEffect(() => {
    const frame = button.current?.closest("[data-object-id]");
    const onContextMenu = (event: Event) => {
      event.preventDefault();
      setOpen(true);
    };
    frame?.addEventListener("contextmenu", onContextMenu);
    return () => frame?.removeEventListener("contextmenu", onContextMenu);
  }, [setOpen]);
  const parts = chartMenuParts(host, canWrite);
  const away = (run: () => void) => () => {
    left.current = true;
    run();
  };
  const restack = (ops: CellOp[], said: string) => {
    host.act(ops);
    host.say(said);
  };
  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger asChild>
        <button ref={button} type="button" aria-label={`Actions for ${chart.name}`} className="flex size-5 shrink-0 items-center justify-center rounded-sm hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
          <MoreVertical aria-hidden className="size-3.5" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="end"
        // On a short screen it scrolls.
        className="max-h-(--radix-dropdown-menu-content-available-height) overflow-y-auto"
        onCloseAutoFocus={event => {
          // Back to the chart, not to this button: the chart's keys go on.
          event.preventDefault();
          if (!left.current) button.current?.closest<HTMLElement>("[data-name='chart-object']")?.focus({ preventScroll: true });
          left.current = false;
        }}
      >
        {parts.edit && <DropdownMenuItem onSelect={away(() => host.onEdit!(chart.id))}>Edit chart</DropdownMenuItem>}
        {parts.change && !filled && (
          <>
            {parts.edit && <DropdownMenuSeparator />}
            {STACK.map(([to, label, why, said]) => {
              const ops = chartOps.order(objects, chart.id, to);
              return (
                // Still in the arrow order when it is off, so everyone reaches it and hears why.
                <DropdownMenuItem key={to} aria-disabled={ops.length === 0 ? true : undefined} title={ops.length === 0 ? why : undefined} className="aria-disabled:opacity-50" onSelect={event => (ops.length === 0 ? event.preventDefault() : restack(ops, said))}>
                  {label}
                </DropdownMenuItem>
              );
            })}
          </>
        )}
        {parts.change && <DropdownMenuSeparator />}
        {parts.ownSheet && !filled && (
          <DropdownMenuItem aria-disabled={host.ownSheetWhy !== null ? true : undefined} title={host.ownSheetWhy ?? undefined} className="aria-disabled:opacity-50" onSelect={host.ownSheetWhy !== null ? event => event.preventDefault() : away(() => host.onOwnSheet!(chart.id))}>
            Move to own sheet
          </DropdownMenuItem>
        )}
        {filled && parts.change && host.back !== undefined && <DropdownMenuItem onSelect={away(() => host.back!.run(chart.id))}>{host.back.label}</DropdownMenuItem>}
        <DropdownMenuItem aria-disabled={dataWhy !== null ? true : undefined} title={dataWhy ?? undefined} className="aria-disabled:opacity-50" onSelect={dataWhy !== null ? event => event.preventDefault() : away(onData)}>
          Show data
        </DropdownMenuItem>
        {parts.save && <DropdownMenuItem onSelect={away(() => host.onSave!(chart))}>Save to dashboard</DropdownMenuItem>}
        {parts.change && (
          <>
            <DropdownMenuSeparator />
            {!filled && <DropdownMenuItem onSelect={() => host.duplicate(chart)}>Duplicate</DropdownMenuItem>}
            <DropdownMenuItem onSelect={away(() => host.remove(chart))}>Delete</DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
