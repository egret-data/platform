import { ChevronDown, AlignLeft, Type, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { cn } from "@/lib/utils";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { ActionItem } from "./ActionItem";
import { availability, type ShellAction, type ShellContext, type ToolbarSpec } from "./menuModel";

const GROUPS: ToolbarSpec["group"][] = ["history", "numfmt", "text", "align", "insert", "data"];
const OVERFLOW_ICON: Record<NonNullable<ToolbarSpec["overflow"]>, LucideIcon> = { "More number formats": Type, Align: AlignLeft };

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
  const overflow = (group: ToolbarSpec["group"]) => {
    const list = actions.filter(a => a.toolbar?.group === group && a.toolbar.overflow !== undefined);
    return list.length === 0 ? null : { name: list[0]!.toolbar!.overflow!, list };
  };

  return (
    <div ref={root} role="toolbar" aria-label="Formatting" className="flex flex-wrap items-center gap-0.5" onKeyDown={onKeyDown}>
      {GROUPS.map((group, g) => {
        const more = overflow(group);
        const own = buttons(group);
        if (own.length === 0 && more === null) return null;
        return (
          <div key={group} className="flex items-center gap-0.5" data-group={group}>
            {g > 0 && <div role="separator" aria-orientation="vertical" className="mx-1 h-5 w-px bg-border" />}
            {own.map(a => {
              const spec = a.toolbar!;
              const why = availability(a, ctx);
              const Icon = spec.icon;
              const name = spec.label ?? a.label;
              return (
                <button
                  key={a.id}
                  type="button"
                  data-toolbar-item
                  aria-label={name}
                  aria-disabled={why !== null ? true : undefined}
                  aria-pressed={spec.pressed === undefined ? undefined : spec.pressed(ctx)}
                  title={why ?? (a.shortcut === undefined ? name : `${name} (${a.shortcut})`)}
                  className={BUTTON}
                  onClick={() => why === null && a.run(ctx)}
                >
                  <Icon aria-hidden className="h-4 w-4" />
                </button>
              );
            })}
            {more !== null && (
              <DropdownMenu modal={false}>
                <DropdownMenuTrigger asChild>
                  <button type="button" data-toolbar-item aria-label={more.name} title={more.name} className={cn(BUTTON, "w-9 gap-0.5")}>
                    {(() => {
                      const Icon = OVERFLOW_ICON[more.name];
                      return <Icon aria-hidden className="h-4 w-4" />;
                    })()}
                    <ChevronDown aria-hidden className="h-3 w-3" />
                  </button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="start">
                  {more.list.map(a => (
                    <ActionItem key={a.id} action={{ ...a, separatorBefore: false }} ctx={ctx} />
                  ))}
                </DropdownMenuContent>
              </DropdownMenu>
            )}
          </div>
        );
      })}
    </div>
  );
}
