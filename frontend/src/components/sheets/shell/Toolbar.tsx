import { ALargeSmall, AlignLeft, AlignVerticalJustifyCenter, Baseline, ChevronDown, Grid2x2, Merge, PaintBucket, Type, WrapText, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { cn } from "@/lib/utils";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { ActionItem, actionKeys } from "./ActionItem";
import { BorderPicker } from "./format/BorderPicker";
import { ColorPicker } from "./format/ColorPicker";
import { availability, formatAvailability, type ShellAction, type ShellContext, type ToolbarSpec } from "./menuModel";

const GROUPS: ToolbarSpec["group"][] = ["history", "numfmt", "font", "text", "align", "cells", "insert", "data"];
const OVERFLOW_ICON: Record<NonNullable<ToolbarSpec["overflow"]>, LucideIcon> = { "More number formats": Type, Align: AlignLeft, Font: Type, "Font size": ALargeSmall, "Vertical align": AlignVerticalJustifyCenter, Wrap: WrapText, Merge: Merge };

const BUTTON = "inline-flex h-7 w-7 items-center justify-center rounded text-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-not-allowed aria-disabled:opacity-50 aria-pressed:bg-muted";

interface ToolbarProps {
  actions: readonly ShellAction[];
  ctx: ShellContext;
}

/** One row of the actions people reach for most: history, number formats, text style, align, insert, refresh. */
export function Toolbar({ actions, ctx }: ToolbarProps) {
  const root = useRef<HTMLDivElement | null>(null);
  const [rover, setRover] = useState(0);
  const items = () => Array.from(root.current?.querySelectorAll<HTMLElement>("[data-toolbar-item]") ?? []);

  // Roving tabindex: exactly one button is a tab stop, whichever the arrows last reached.
  useEffect(() => {
    items().forEach((el, i) => el.setAttribute("tabindex", i === rover ? "0" : "-1"));
  });

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if ((event.target as Element).closest('[role="menu"]') !== null) return;
    const list = items();
    const at = list.indexOf(event.target as HTMLElement);
    if (at === -1) return;
    const to = event.key === "ArrowRight" ? (at + 1) % list.length : event.key === "ArrowLeft" ? (at - 1 + list.length) % list.length : event.key === "Home" ? 0 : event.key === "End" ? list.length - 1 : null;
    if (to === null) return;
    event.preventDefault();
    setRover(to);
    list[to]!.focus();
  };

  const buttons = (group: ToolbarSpec["group"]) => actions.filter(a => a.toolbar?.group === group && a.toolbar.overflow === undefined);
  // A group can hold several dropdowns (Font and Font size): one per overflow name, in table order.
  const overflow = (group: ToolbarSpec["group"]) => {
    const list = actions.filter(a => a.toolbar?.group === group && a.toolbar.overflow !== undefined);
    const names = [...new Set(list.map(a => a.toolbar!.overflow!))];
    return names.map(name => ({ name, list: list.filter(a => a.toolbar!.overflow === name) }));
  };

  return (
    <div ref={root} role="toolbar" aria-label="Formatting" className="flex items-center gap-0.5 overflow-x-auto md:flex-wrap md:overflow-visible" onKeyDown={onKeyDown}>
      {GROUPS.map((group, g) => {
        const more = overflow(group);
        const own = buttons(group);
        if (own.length === 0 && more.length === 0) return null;
        return (
          <div key={group} className="flex shrink-0 items-center gap-0.5" data-group={group}>
            {g > 0 && <div role="separator" aria-orientation="vertical" className="mx-1 h-5 w-px bg-border" />}
            {own.map(a => {
              const spec = a.toolbar!;
              const why = availability(a, ctx);
              const Icon = spec.icon;
              const name = spec.label ?? a.label;
              const keys = actionKeys(a);
              return (
                <button
                  key={a.id}
                  type="button"
                  data-toolbar-item
                  aria-label={name}
                  aria-disabled={why !== null ? true : undefined}
                  aria-pressed={spec.pressed === undefined ? undefined : spec.pressed(ctx)}
                  title={why ?? (keys === undefined ? name : `${name} (${keys.text})`)}
                  className={BUTTON}
                  onClick={event => {
                    if (why !== null) return;
                    // A double click is two clicks and then a dblclick: the second click's detail says it.
                    if (event.detail >= 2 && a.runSticky !== undefined) a.runSticky(ctx);
                    else a.run(ctx);
                  }}
                >
                  <Icon aria-hidden className="h-4 w-4" />
                </button>
              );
            })}
            {group === "text" && (
              <>
                <ColorButton label="Text colour" icon={Baseline} ctx={ctx} pick={color => ctx.sheetGrid?.format({ color })} value={ctx.sheetGrid?.style.color ?? null} />
                <ColorButton label="Fill colour" icon={PaintBucket} ctx={ctx} pick={color => ctx.sheetGrid?.format({ fill: color })} value={ctx.sheetGrid?.style.fill ?? null} />
              </>
            )}
            {more.map(m => (
              <DropdownMenu modal={false} key={m.name}>
                <DropdownMenuTrigger asChild>
                  <button type="button" data-toolbar-item aria-label={m.name} title={m.name} className={cn(BUTTON, "w-9 gap-0.5")}>
                    {(() => {
                      const Icon = OVERFLOW_ICON[m.name];
                      return <Icon aria-hidden className="h-4 w-4" />;
                    })()}
                    <ChevronDown aria-hidden className="h-3 w-3" />
                  </button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start" className="max-h-80 overflow-y-auto">
                  {m.list.map(a => (
                    <ActionItem key={a.id} action={{ ...a, separatorBefore: false }} ctx={ctx} />
                  ))}
                </DropdownMenuContent>
              </DropdownMenu>
            ))}
            {group === "cells" && (
              <Popover>
                <PopoverTrigger asChild>
                  <button
                    type="button"
                    data-toolbar-item
                    aria-label="Borders"
                    aria-disabled={formatAvailability(ctx) !== null ? true : undefined}
                    title={formatAvailability(ctx) ?? "Borders"}
                    className={BUTTON}
                    onClick={event => formatAvailability(ctx) !== null && event.preventDefault()}
                  >
                    <Grid2x2 aria-hidden className="h-4 w-4" />
                  </button>
                </PopoverTrigger>
                <PopoverContent align="start" className="w-auto">
                  <BorderPicker onApply={(preset, side) => ctx.sheetGrid?.borders(preset, side)} />
                </PopoverContent>
              </Popover>
            )}
          </div>
        );
      })}
    </div>
  );
}

/** A colour button with its palette in a popover; off for a viewer, with the reason as its title. */
function ColorButton({ label, icon: Icon, ctx, pick, value }: { label: string; icon: LucideIcon; ctx: ShellContext; pick: (color: string | null) => void; value: string | null }) {
  const why = formatAvailability(ctx);
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button type="button" data-toolbar-item aria-label={label} aria-disabled={why !== null ? true : undefined} title={why ?? label} className={BUTTON} onClick={event => why !== null && event.preventDefault()}>
          <Icon aria-hidden className="h-4 w-4" style={value === null ? undefined : { color: value }} />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-auto">
        <ColorPicker label={label} value={value} onPick={pick} />
      </PopoverContent>
    </Popover>
  );
}
