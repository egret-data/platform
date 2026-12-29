import { ChevronDown, Minus, Plus } from "lucide-react";
import { useId, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import { cn } from "@/lib/utils";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Popover, PopoverAnchor, PopoverContent } from "@/components/ui/popover";
import { ActionItem, actsOnGrid } from "./ActionItem";
import { DEFAULT_FONT_LABEL, DEFAULT_FONT_SIZE, FONT_SIZES, MAX_FONT_SIZE, MIN_FONT_SIZE, formatAvailability, type ShellAction, type ShellContext } from "./menuModel";

export const TOOLBAR_BUTTON =
  "inline-flex h-7 min-w-7 items-center justify-center rounded px-1 text-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-not-allowed aria-disabled:opacity-50 aria-pressed:bg-muted";

/**
 * A toolbar dropdown of shell actions. It stays shut while formatting is off, and after an action that
 * changes the grid it gives the grid back its focus, so typing goes to the cell again (as the menu bar does).
 */
export function ActionDropdown({ label, ctx, list, trigger, shown, className, contentClassName, always = false }: { label: string; ctx: ShellContext; list: readonly ShellAction[]; trigger: React.ReactNode; /** The text the trigger shows, which the button's name has to carry. */ shown?: string; className?: string; contentClassName?: string; always?: boolean }) {
  // A formatting dropdown is off where formatting is; one that is not formatting (Zoom) is never off.
  const why = always ? null : formatAvailability(ctx);
  const [open, setOpen] = useState(false);
  const toGrid = useRef(false);
  return (
    <DropdownMenu modal={false} open={open && why === null} onOpenChange={next => setOpen(next && why === null)}>
      <DropdownMenuTrigger asChild>
        <button type="button" data-toolbar-item aria-label={shown === undefined ? label : `${label}: ${shown}`} aria-disabled={why !== null ? true : undefined} title={why ?? label} className={cn(TOOLBAR_BUTTON, "gap-0.5", className)}>
          {trigger}
          <ChevronDown aria-hidden className="h-3 w-3 shrink-0" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="start"
        className={cn("max-h-80 overflow-y-auto", contentClassName)}
        onCloseAutoFocus={event => {
          if (!toGrid.current || ctx.sheetGrid === null) return;
          toGrid.current = false;
          event.preventDefault();
          ctx.sheetGrid.focus();
        }}
      >
        {list.map(a => (
          <ActionItem
            key={a.id}
            action={{ ...a, separatorBefore: false }}
            ctx={ctx}
            onRan={ran => {
              if (actsOnGrid(ran)) toGrid.current = true;
            }}
          />
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** The font box: the active cell's font by name, or "Default" for the grid's own, which is the app's. */
export function FontBox({ ctx, list }: { ctx: ShellContext; list: readonly ShellAction[] }) {
  const font = ctx.sheetGrid?.style.font ?? null;
  return (
    <ActionDropdown
      label="Font"
      shown={font ?? DEFAULT_FONT_LABEL}
      ctx={ctx}
      list={list}
      className="w-[100px] justify-between"
      trigger={<span className="truncate text-left text-xs">{font ?? DEFAULT_FONT_LABEL}</span>}
    />
  );
}

/** A whole size from 6 to 72 in points, or null for anything else (10.5, 73, "abc", empty). */
export function parseSize(text: string): number | null {
  if (!/^\d+$/.test(text.trim())) return null;
  const n = Number(text.trim());
  return n >= MIN_FONT_SIZE && n <= MAX_FONT_SIZE ? n : null;
}

/** `-`, the size as a number box that also opens the size list, `+`. */
export function SizeBox({ ctx }: { ctx: ShellContext }) {
  const why = formatAvailability(ctx);
  const size = ctx.sheetGrid?.style.size ?? DEFAULT_FONT_SIZE;
  const [draft, setDraft] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const input = useRef<HTMLInputElement | null>(null);
  const list = useRef<HTMLDivElement | null>(null);
  const listId = useId();

  const apply = (next: number) => {
    if (why !== null) return;
    ctx.sheetGrid?.format({ size: next });
  };
  const toGrid = () => ctx.sheetGrid?.focus();
  const commit = () => {
    // Nothing typed: nothing to apply, least of all the active cell's size to a selection of mixed ones.
    if (draft === null) {
      setOpen(false);
      toGrid();
      return;
    }
    const next = parseSize(draft);
    setDraft(null);
    if (next === null) {
      input.current?.select();
      return;
    }
    setOpen(false);
    apply(next);
    toGrid();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      if (why === null) commit();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      setDraft(null);
      setOpen(false);
      toGrid();
    } else if (event.key === "ArrowDown" && why === null) {
      event.preventDefault();
      setOpen(true);
      requestAnimationFrame(() => (list.current?.querySelector<HTMLElement>('[aria-selected="true"]') ?? list.current?.querySelector<HTMLElement>('[role="option"]'))?.focus());
    }
  };

  const onListKey = (event: KeyboardEvent<HTMLDivElement>) => {
    const options = Array.from(list.current?.querySelectorAll<HTMLElement>('[role="option"]') ?? []);
    const at = options.indexOf(event.target as HTMLElement);
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      options[Math.min(options.length - 1, Math.max(0, at + (event.key === "ArrowDown" ? 1 : -1)))]?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      input.current?.focus();
    }
  };

  const step = (by: number, event: MouseEvent<HTMLButtonElement>) => {
    const next = size + by;
    if (next < MIN_FONT_SIZE || next > MAX_FONT_SIZE) return;
    apply(next);
    // A format gives the grid the focus. Pressed with Enter or Space (a click with no pointer: detail 0) the button keeps it, to be pressed again.
    if (event.detail === 0) event.currentTarget.focus();
  };
  const stepWhy = (by: number) => why ?? (size + by < MIN_FONT_SIZE || size + by > MAX_FONT_SIZE ? `Font size is ${size}, the ${by < 0 ? "smallest" : "largest"} there is` : null);

  return (
    <Popover open={open && why === null} onOpenChange={setOpen}>
      <PopoverAnchor asChild>
        <div className="flex items-center">
          <StepButton label="Decrease font size" why={stepWhy(-1)} onClick={event => step(-1, event)}>
            <Minus aria-hidden className="h-3.5 w-3.5" />
          </StepButton>
          <input
            ref={input}
            type="text"
            inputMode="numeric"
            role="combobox"
            data-toolbar-item
            aria-label="Font size"
            aria-haspopup="listbox"
            aria-controls={listId}
            aria-expanded={open && why === null}
            aria-disabled={why !== null ? true : undefined}
            readOnly={why !== null}
            title={why ?? "Font size"}
            value={draft ?? String(size)}
            className="h-6 w-9 rounded border bg-background text-center text-xs focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
            onChange={event => setDraft(event.target.value)}
            onClick={() => why === null && setOpen(true)}
            onFocus={event => event.target.select()}
            onBlur={event => {
              if (list.current?.contains(event.relatedTarget as Node | null) === true) return;
              setDraft(null);
            }}
            onKeyDown={onKeyDown}
          />
          <StepButton label="Increase font size" why={stepWhy(1)} onClick={event => step(1, event)}>
            <Plus aria-hidden className="h-3.5 w-3.5" />
          </StepButton>
        </div>
      </PopoverAnchor>
      <PopoverContent
        align="start"
        className="w-20 p-1"
        onOpenAutoFocus={event => event.preventDefault()}
        onCloseAutoFocus={event => event.preventDefault()}
        onInteractOutside={event => {
          if (event.target === input.current) event.preventDefault();
        }}
      >
        <div ref={list} id={listId} role="listbox" tabIndex={-1} aria-label="Font sizes" className="flex max-h-72 flex-col overflow-y-auto" onKeyDown={onListKey}>
          {FONT_SIZES.map(s => (
            <button
              key={s}
              type="button"
              role="option"
              aria-selected={s === size}
              className="rounded px-2 py-0.5 text-left text-sm hover:bg-muted focus-visible:bg-muted focus-visible:outline-none aria-selected:font-semibold"
              onClick={() => {
                setDraft(null);
                setOpen(false);
                apply(s);
                toGrid();
              }}
            >
              {s}
            </button>
          ))}
        </div>
      </PopoverContent>
    </Popover>
  );
}

function StepButton({ label, why, onClick, children }: { label: string; why: string | null; onClick: (event: MouseEvent<HTMLButtonElement>) => void; children: React.ReactNode }) {
  return (
    <button type="button" data-toolbar-item aria-label={label} aria-disabled={why !== null ? true : undefined} title={why ?? label} className={cn(TOOLBAR_BUTTON, "h-6 min-w-6 px-0")} onClick={event => why === null && onClick(event)}>
      {children}
    </button>
  );
}
