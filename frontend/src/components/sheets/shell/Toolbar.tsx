import { AlignLeft, AlignVerticalJustifyCenter, Baseline, Grid2x2, Merge, MoreHorizontal, PaintBucket, WrapText, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { actionKeys } from "./ActionItem";
import { BorderPicker } from "./format/BorderPicker";
import { ColorPicker } from "./format/ColorPicker";
import { availability, bordersAvailability, formatAvailability, formatTitle, type ShellAction, type ShellContext, type ToolbarSpec } from "./menuModel";
import { ActionDropdown, FontBox, SizeBox, TOOLBAR_BUTTON } from "./ToolbarFont";

type Group = ToolbarSpec["group"];
type Overflow = NonNullable<ToolbarSpec["overflow"]>;

/** Left to right, as Google Sheets lays them out: history | zoom | number formats | font | size | text | cells | align | insert | refresh. */
const GROUPS: Group[] = ["history", "zoom", "numfmt", "font", "size", "text", "cells", "align", "insert", "data"];
const OVERFLOW_ICON: Partial<Record<Overflow, LucideIcon>> = { Align: AlignLeft, "Vertical align": AlignVerticalJustifyCenter, Wrap: WrapText, Merge: Merge };

/** Widths used before a group has been measured (and in tests, where nothing has a size). */
const EST = { button: 30, text: 44, dropdown: 40, zoom: 56, font: 108, size: 96, separator: 9, more: 34 };

interface ToolbarProps {
  actions: readonly ShellAction[];
  ctx: ShellContext;
}

/**
 * One row of the actions people reach for most. It never wraps or scrolls: groups that do not fit move,
 * from the right end, into a More button.
 */
export function Toolbar({ actions, ctx }: ToolbarProps) {
  const root = useRef<HTMLDivElement | null>(null);
  const [rover, setRover] = useState(0);
  const [width, setWidth] = useState(0);
  // Each group's real width once it has been on the row; a group in More keeps its last one.
  const [measured, setMeasured] = useState<Partial<Record<Group, number>>>({});
  const items = () => Array.from(root.current?.querySelectorAll<HTMLElement>("[data-toolbar-item]") ?? []);

  const own = (group: Group) => {
    const list = actions.filter(a => a.toolbar?.group === group && a.toolbar.overflow === undefined);
    // The menu lists pivot first; the toolbar puts the chart first, as Google Sheets does.
    return group === "insert" ? [...list].reverse() : list;
  };
  // A group can hold several dropdowns (Align, Vertical align, Wrap): one per overflow name, in table order.
  const dropdowns = (group: Group) => {
    const list = actions.filter(a => a.toolbar?.group === group && a.toolbar.overflow !== undefined);
    const names = [...new Set(list.map(a => a.toolbar!.overflow!))];
    return names.map(name => ({ name, list: list.filter(a => a.toolbar!.overflow === name) }));
  };
  const groups = GROUPS.filter(g => own(g).length > 0 || dropdowns(g).length > 0);

  const estimate = (group: Group, first: boolean) => {
    let w = first ? 0 : EST.separator;
    for (const a of own(group)) w += a.toolbar!.text !== undefined ? EST.text : EST.button;
    for (const d of dropdowns(group)) w += d.name === "Font" ? EST.font : d.name === "Font size" ? EST.size : d.name === "Zoom" ? EST.zoom : EST.dropdown;
    if (group === "text") w += EST.button;
    if (group === "cells") w += 2 * EST.button;
    return w;
  };
  const widthOf = (group: Group, i: number) => measured[group] ?? estimate(group, i === 0);

  // How many groups fit, from the left; the rest go into More. Width 0 means not laid out yet: show all.
  let fit = groups.length;
  if (width > 0) {
    let used = 0;
    fit = 0;
    for (let i = 0; i < groups.length; i++) {
      const w = widthOf(groups[i]!, i);
      const room = i === groups.length - 1 ? width : width - EST.more;
      if (used + w > room) break;
      used += w;
      fit++;
    }
  }
  const shown = groups.slice(0, fit);
  const hidden = groups.slice(fit);

  useEffect(() => {
    const el = root.current;
    if (el === null || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(entries => {
      // The groups on the row are measured as the row resizes (the first call comes with every group shown).
      const seen: Partial<Record<Group, number>> = {};
      el.querySelectorAll<HTMLElement>(":scope > [data-group]").forEach(g => {
        if (g.offsetWidth > 0) seen[g.dataset.group as Group] = g.offsetWidth;
      });
      setMeasured(prev => (Object.entries(seen).every(([g, w]) => Math.abs((prev[g as Group] ?? 0) - w) <= 1) ? prev : { ...prev, ...seen }));
      const next = Math.floor(entries[0]?.contentRect.width ?? 0);
      setWidth(prev => (prev === next ? prev : next));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);


  // Roving tabindex: exactly one control is a tab stop, whichever the arrows last reached.
  useEffect(() => {
    const list = items();
    const at = rover < list.length ? rover : 0;
    list.forEach((el, i) => el.setAttribute("tabindex", i === at ? "0" : "-1"));
  });

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement;
    if (target.closest('[role="menu"], [role="dialog"], [role="listbox"]') !== null) return;
    if (event.key === "Escape") {
      if (ctx.sheetGrid === null) return;
      event.preventDefault();
      ctx.sheetGrid.focus();
      return;
    }
    // In the size box Home, End and the arrows move the caret; an arrow at that end of the text moves on to the next control.
    if (target instanceof HTMLInputElement) {
      if (event.key === "Home" || event.key === "End") return;
      const { selectionStart: from, selectionEnd: to, value } = target;
      const atEnd = from === to && from === (event.key === "ArrowLeft" ? 0 : value.length);
      if (!atEnd) return;
    }
    const list = items();
    const at = list.indexOf(target);
    if (at === -1) return;
    const to = event.key === "ArrowRight" ? (at + 1) % list.length : event.key === "ArrowLeft" ? (at - 1 + list.length) % list.length : event.key === "Home" ? 0 : event.key === "End" ? list.length - 1 : null;
    if (to === null) return;
    event.preventDefault();
    setRover(to);
    list[to]!.focus();
  };

  const renderGroup = (group: Group, separator: boolean): ReactNode => (
    <>
      {separator && <div role="separator" aria-orientation="vertical" className="mx-1 h-5 w-px shrink-0 bg-border" />}
      {own(group).map(a => (
        <ActionButton key={a.id} action={a} ctx={ctx} />
      ))}
      {group === "text" && <ColorButton label="Text colour" icon={Baseline} ctx={ctx} pick={color => ctx.sheetGrid?.format({ color })} value={ctx.sheetGrid?.style.color ?? null} empty="currentColor" />}
      {group === "cells" && (
        <>
          <ColorButton label="Fill colour" icon={PaintBucket} ctx={ctx} pick={color => ctx.sheetGrid?.format({ fill: color })} value={ctx.sheetGrid?.style.fill ?? null} empty="transparent" />
          <BordersButton ctx={ctx} />
        </>
      )}
      {dropdowns(group).map(m => {
        if (m.name === "Font") return <FontBox key={m.name} ctx={ctx} list={m.list} />;
        if (m.name === "Font size") return <SizeBox key={m.name} ctx={ctx} />;
        if (m.name === "Zoom") return <ActionDropdown key={m.name} label="Zoom" shown={`${ctx.zoom}%`} ctx={ctx} list={m.list} always className="w-14 justify-between" trigger={<span className="text-xs tabular-nums">{ctx.zoom}%</span>} />;
        if (m.name === "More number formats") return <ActionDropdown key={m.name} label={m.name} shown="123" ctx={ctx} list={m.list} trigger={<span className="text-xs font-medium">123</span>} />;
        const Icon = OVERFLOW_ICON[m.name] ?? AlignLeft;
        return <ActionDropdown key={m.name} label={m.name} ctx={ctx} list={m.list} trigger={<Icon aria-hidden className="h-4 w-4" />} />;
      })}
    </>
  );

  return (
    <div ref={root} role="toolbar" aria-label="Formatting" className="flex w-full min-w-0 basis-full flex-nowrap items-center gap-0.5 overflow-hidden" onKeyDown={onKeyDown}>
      {shown.map((group, i) => (
        <div key={group} className="flex shrink-0 items-center gap-0.5" data-group={group}>
          {renderGroup(group, i > 0)}
        </div>
      ))}
      {hidden.length > 0 && (
        <Popover>
          <PopoverTrigger asChild>
            <button type="button" data-toolbar-item aria-label="More" title="More" className={cn(TOOLBAR_BUTTON, "ml-1 shrink-0")}>
              <MoreHorizontal aria-hidden className="h-4 w-4" />
            </button>
          </PopoverTrigger>
          <PopoverContent align="end" className="flex w-auto max-w-[calc(100vw-1rem)] flex-wrap items-center gap-1 p-1" aria-label="More formatting">
            {hidden.map(group => (
              <div key={group} className="flex items-center gap-0.5" data-panel-group={group}>
                {renderGroup(group, false)}
              </div>
            ))}
          </PopoverContent>
        </Popover>
      )}
    </div>
  );
}

function ActionButton({ action: a, ctx }: { action: ShellAction; ctx: ShellContext }) {
  const spec = a.toolbar!;
  const why = availability(a, ctx);
  const Icon = spec.icon;
  const name = spec.label ?? a.label;
  const keys = actionKeys(a);
  return (
    <button
      type="button"
      data-toolbar-item
      aria-label={spec.text === undefined ? name : `${name} (${spec.text})`}
      aria-disabled={why !== null ? true : undefined}
      aria-pressed={spec.pressed === undefined ? undefined : spec.pressed(ctx)}
      title={why ?? (a.menu === "Format" && a.id !== "format.paint" ? formatTitle(ctx, keys === undefined ? name : `${name} (${keys.text})`) : keys === undefined ? name : `${name} (${keys.text})`)}
      className={TOOLBAR_BUTTON}
      onClick={event => {
        if (why !== null) return;
        // A double click is two clicks and then a dblclick: the second click's detail says it.
        if (event.detail >= 2 && a.runSticky !== undefined) a.runSticky(ctx);
        else a.run(ctx);
      }}
    >
      {spec.text !== undefined && <span className="text-xs font-medium leading-none">{spec.text}</span>}
      <Icon aria-hidden className={spec.text !== undefined ? "h-3 w-3" : "h-4 w-4"} />
    </button>
  );
}

function BordersButton({ ctx }: { ctx: ShellContext }) {
  const why = bordersAvailability(ctx);
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button type="button" data-toolbar-item aria-label="Borders" aria-disabled={why !== null ? true : undefined} title={why ?? "Borders"} className={TOOLBAR_BUTTON} onClick={event => why !== null && event.preventDefault()}>
          <Grid2x2 aria-hidden className="h-4 w-4" />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-auto">
        <BorderPicker onApply={(preset, side) => ctx.sheetGrid?.borders(preset, side)} />
      </PopoverContent>
    </Popover>
  );
}

/**
 * A colour button with its palette in a popover; off for a viewer, with the reason as its title. The colour
 * is a bar under the icon with a thin ring, so white text and a white fill still show in either theme.
 */
function ColorButton({ label, icon: Icon, ctx, pick, value, empty }: { label: string; icon: LucideIcon; ctx: ShellContext; pick: (color: string | null) => void; value: string | null; empty: string }) {
  const why = formatAvailability(ctx);
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button type="button" data-toolbar-item aria-label={label} aria-disabled={why !== null ? true : undefined} title={why ?? formatTitle(ctx, label)} className={cn(TOOLBAR_BUTTON, "flex-col gap-0.5")} onClick={event => why !== null && event.preventDefault()}>
          <Icon aria-hidden className="h-3.5 w-3.5" />
          <span aria-hidden data-testid="colour-bar" className="h-[3px] w-4 rounded-sm ring-1 ring-inset ring-foreground/25" style={{ backgroundColor: value ?? empty }} />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-auto">
        <ColorPicker label={label} value={value} onPick={pick} />
      </PopoverContent>
    </Popover>
  );
}
