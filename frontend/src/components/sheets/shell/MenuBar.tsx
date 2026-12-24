import { useRef, useState, type KeyboardEvent } from "react";
import { cn } from "@/lib/utils";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { ActionItem, actsOnGrid } from "./ActionItem";
import { isHidden, MENU_ORDER, type MenuName, type ShellAction, type ShellContext } from "./menuModel";

interface MenuBarProps {
  actions: readonly ShellAction[];
  ctx: ShellContext;
}

/**
 * File Edit View Insert Format Data Help. One tab stop (roving tabindex): Left/Right move between the menus,
 * Down/Enter/Space open one, Left/Right inside an open menu open its neighbour, Esc closes and returns focus.
 */
export function MenuBar({ actions, ctx }: MenuBarProps) {
  const [open, setOpen] = useState<MenuName | null>(null);
  const [rover, setRover] = useState<MenuName>(MENU_ORDER[0]!);
  const triggers = useRef(new Map<MenuName, HTMLButtonElement>());
  // Set while one menu closes because its neighbour opens, and after a grid action: focus must not go back to the trigger.
  const keepFocus = useRef<"neighbour" | "grid" | null>(null);

  const go = (from: MenuName, step: number) => MENU_ORDER[(MENU_ORDER.indexOf(from) + step + MENU_ORDER.length) % MENU_ORDER.length]!;

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as Element;
    const inMenu = target.closest('[role="menu"]') !== null;
    if (inMenu) {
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

  return (
    <div role="menubar" tabIndex={-1} aria-label="Workbook menu" className="flex items-center gap-0.5" onKeyDown={onKeyDown}>
      {MENU_ORDER.map(name => (
        <DropdownMenu
          key={name}
          modal={false}
          open={open === name}
          onOpenChange={next => {
            if (next) {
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
            className="min-w-52"
            onCloseAutoFocus={event => {
              const keep = keepFocus.current;
              keepFocus.current = null;
              if (keep === "neighbour") event.preventDefault();
              else if (keep === "grid" && ctx.sheetGrid !== null) {
                event.preventDefault();
                ctx.sheetGrid.focus();
              }
            }}
          >
            {actions
              .filter(a => a.menu === name && !isHidden(a, ctx))
              .map(a => (
                <ActionItem
                  key={a.id}
                  action={a}
                  ctx={ctx}
                  onRan={ran => {
                    if (actsOnGrid(ran) && ctx.sheetGrid !== null) keepFocus.current = "grid";
                  }}
                />
              ))}
          </DropdownMenuContent>
        </DropdownMenu>
      ))}
    </div>
  );
}
