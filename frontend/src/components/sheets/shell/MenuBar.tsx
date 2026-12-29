import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { DropdownMenu, DropdownMenuContent, DropdownMenuSub, DropdownMenuSubContent, DropdownMenuSubTrigger, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { ActionItem, actsOnGrid } from "./ActionItem";
import { ColorPicker } from "./format/ColorPicker";
import { ariaKeys, isMacPlatform, match } from "./keymap";
import { availability, isHidden, MENU_ORDER, type MenuName, type ShellAction, type ShellContext } from "./menuModel";
import { overlayOpen } from "./overlay";

type Entry = { kind: "item"; action: ShellAction } | { kind: "color"; action: ShellAction } | { kind: "sub"; name: string; entries: Entry[] };

/**
 * A menu's rows in table order; the items of one submenu fold into a single entry where the first of them stands.
 * `Text/Font` puts the item in the Font submenu inside Text.
 */
function menuEntries(list: readonly ShellAction[]): Entry[] {
  const root: Entry[] = [];
  for (const action of list) {
    let level = root;
    for (const name of action.sub === undefined ? [] : action.sub.split("/")) {
      let sub = level.find((e): e is Extract<Entry, { kind: "sub" }> => e.kind === "sub" && e.name === name);
      if (sub === undefined) {
        sub = { kind: "sub", name, entries: [] };
        level.push(sub);
      }
      level = sub.entries;
    }
    level.push(action.colorKey === undefined ? { kind: "item", action } : { kind: "color", action });
  }
  return root;
}

interface MenuBarProps {
  actions: readonly ShellAction[];
  ctx: ShellContext;
  /** Presence of other people, after the menus (outside the menubar role so it stays one roving tab stop). */
  trailing?: ReactNode;
}

/**
 * File Edit View Insert Format Data Help. One tab stop (roving tabindex): Left/Right move between the menus,
 * Down/Enter/Space open one, Left/Right inside an open menu open its neighbour, Esc closes and returns focus.
 * Alt+Shift+letter (Mac Ctrl+Option+letter) opens a menu from anywhere but a text field, a dialog or another menu; Esc then gives focus back to
 * where the key was pressed, the same grid cell. Typing a letter in an open menu moves to the matching item.
 */
export function MenuBar({ actions, ctx, trailing }: MenuBarProps) {
  const [open, setOpen] = useState<MenuName | null>(null);
  const [rover, setRover] = useState<MenuName>(MENU_ORDER[0]!);
  const triggers = useRef(new Map<MenuName, HTMLButtonElement>());
  // Set while one menu closes because its neighbour opens, and after a grid action: focus must not go back to the trigger.
  const keepFocus = useRef<"neighbour" | "grid" | null>(null);
  // Where focus was when a menu chord opened the bar, until the bar closes; Esc gives focus back there.
  const returnTo = useRef<HTMLElement | null>(null);
  const escaped = useRef(false);

  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented) return;
      const id = match(event, "shell", isMacPlatform());
      const name = id?.startsWith("menu.") ? MENU_ORDER.find(n => `menu.${n.toLowerCase()}` === id) : undefined;
      if (name === undefined || overlayOpen()) return;
      event.preventDefault();
      const from = document.activeElement;
      if (from instanceof HTMLElement && from !== document.body && !from.closest('[role="menubar"], [role="menu"]')) returnTo.current = from;
      setRover(name);
      setOpen(name);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Radix closes a menu on Escape from its own document listener, before React sees the key: the window's capture
  // phase runs first, so it notes the Escape, from a submenu too, before the close asks where focus goes.
  const isOpen = open !== null;
  useEffect(() => {
    if (!isOpen) return;
    const onEscape = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") escaped.current = true;
    };
    window.addEventListener("keydown", onEscape, true);
    return () => window.removeEventListener("keydown", onEscape, true);
  }, [isOpen]);

  const go = (from: MenuName, step: number) => MENU_ORDER[(MENU_ORDER.indexOf(from) + step + MENU_ORDER.length) % MENU_ORDER.length]!;

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as Element;
    const inMenu = target.closest('[role="menu"]') !== null;
    if (inMenu) {
      // A submenu trigger took ArrowRight to open its submenu (and a submenu ArrowLeft to close itself).
      if (event.defaultPrevented) return;
      if ((event.key === "ArrowRight" || event.key === "ArrowLeft") && open !== null) {
        event.preventDefault();
        const next = go(open, event.key === "ArrowRight" ? 1 : -1);
        keepFocus.current = "neighbour";
        setRover(next);
        setOpen(next);
      }
      return;
    }
    const at = MENU_ORDER.find(n => triggers.current.get(n) === target);
    if (at === undefined) return;
    const to = event.key === "ArrowRight" ? go(at, 1) : event.key === "ArrowLeft" ? go(at, -1) : event.key === "Home" ? MENU_ORDER[0]! : event.key === "End" ? MENU_ORDER[MENU_ORDER.length - 1]! : null;
    if (to === null) return;
    event.preventDefault();
    setRover(to);
    triggers.current.get(to)?.focus();
  };

  const onRan = (ran: ShellAction) => {
    if (actsOnGrid(ran) && ctx.sheetGrid !== null) keepFocus.current = "grid";
  };

  const renderEntries = (entries: readonly Entry[]): ReactNode =>
    entries.map(entry => {
      if (entry.kind === "item") return <ActionItem key={entry.action.id} action={entry.action} ctx={ctx} onRan={onRan} />;
      if (entry.kind === "color") {
        const key = entry.action.colorKey!;
        const why = availability(entry.action, ctx);
        return (
          <DropdownMenuSub key={entry.action.id}>
            <DropdownMenuSubTrigger
              // Off but still reachable, so its reason is read: no `disabled`, which would take it out of the arrow order.
              aria-disabled={why !== null ? true : undefined}
              onPointerMove={event => why !== null && event.preventDefault()}
              onClick={event => why !== null && event.preventDefault()}
              onKeyDown={event => why !== null && ["Enter", " ", "ArrowRight"].includes(event.key) && event.preventDefault()}
              aria-labelledby={`${entry.action.id}-label`} aria-describedby={why !== null && why !== "" ? `${entry.action.id}-why` : undefined} className="items-start aria-disabled:opacity-50">
              <span className="flex min-w-0 flex-col">
                <span id={`${entry.action.id}-label`}>{entry.action.label}</span>
                {why !== null && why !== "" && (
                  <span id={`${entry.action.id}-why`} className="max-w-56 text-xs text-muted-foreground">
                    {why}
                  </span>
                )}
              </span>
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent className="p-2">
              {/* A menu steals typed letters for its typeahead and ArrowLeft for closing: the palette keeps its own keys. */}
              <div role="presentation" onKeyDown={event => event.stopPropagation()}>
                <ColorPicker
                  label={entry.action.label}
                  value={ctx.sheetGrid?.style[key] ?? null}
                  onPick={color => {
                    ctx.sheetGrid?.format({ [key]: color });
                    keepFocus.current = "grid";
                    setOpen(null);
                  }}
                />
              </div>
            </DropdownMenuSubContent>
          </DropdownMenuSub>
        );
      }
      return (
        <DropdownMenuSub key={`sub-${entry.name}`}>
          <DropdownMenuSubTrigger>{entry.name}</DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="max-h-80 overflow-y-auto">
            {renderEntries(entry.entries.map(e => (e.kind === "item" ? { ...e, action: { ...e.action, separatorBefore: false } } : e)))}
          </DropdownMenuSubContent>
        </DropdownMenuSub>
      );
    });

  return (
    <div className="flex flex-wrap items-center gap-0.5">
    <div role="menubar" tabIndex={-1} aria-label="Workbook menu" className="flex items-center gap-0.5" onKeyDown={onKeyDown}>
      {MENU_ORDER.map(name => (
        <DropdownMenu
          key={name}
          modal={false}
          open={open === name}
          onOpenChange={next => {
            if (next) {
              escaped.current = false;
              setRover(name);
              setOpen(name);
            } else setOpen(current => (current === name ? null : current));
          }}
        >
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              role="menuitem"
              aria-haspopup="menu"
              aria-keyshortcuts={ariaKeys(`menu.${name.toLowerCase()}`, isMacPlatform())}
              tabIndex={rover === name ? 0 : -1}
              ref={el => {
                if (el === null) triggers.current.delete(name);
                else triggers.current.set(name, el);
              }}
              onFocus={() => setRover(name)}
              className={cn("rounded px-2 py-1 text-sm hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring", open === name && "bg-muted")}
            >
              {name}
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent
            align="start"
            className="max-h-[var(--radix-dropdown-menu-content-available-height)] min-w-52 overflow-y-auto"
            onCloseAutoFocus={event => {
              const keep = keepFocus.current;
              keepFocus.current = null;
              const back = returnTo.current;
              const esc = escaped.current;
              escaped.current = false;
              if (keep === "neighbour") {
                event.preventDefault();
                return;
              }
              returnTo.current = null;
              if (esc && back !== null && back.isConnected) {
                event.preventDefault();
                // The grid's own focus keeps its active cell; any other control is focused again as it was.
                if (ctx.sheetGrid !== null && back.closest('[data-name="sheet-tab-grid"]') !== null) ctx.sheetGrid.focus();
                else back.focus();
              } else if (keep === "grid" && ctx.sheetGrid !== null) {
                event.preventDefault();
                ctx.sheetGrid.focus();
              }
            }}
          >
            {renderEntries(menuEntries(actions.filter(a => a.menu === name && !isHidden(a, ctx))))}
          </DropdownMenuContent>
        </DropdownMenu>
      ))}
    </div>
    {trailing !== undefined && (
      <div data-name="menubar-trailing" className="ml-1 flex shrink-0 items-center">
        {trailing}
      </div>
    )}
    </div>
  );
}
