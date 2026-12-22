import { useEffect, useRef } from "react";
import type { FunctionDoc } from "./types";

export interface AutocompleteProps {
  id: string;
  items: FunctionDoc[];
  prefix: string;
  active: number;
  onPick: (fn: FunctionDoc) => void;
  onHover: (index: number) => void;
}

/** The matched part of a name is bold, like the Google Sheets list. */
function Name({ name, prefix }: { name: string; prefix: string }) {
  const at = name.indexOf(prefix.toUpperCase());
  if (at < 0 || prefix === "") return <>{name}</>;
  return (
    <>
      {name.slice(0, at)}
      <b className="font-semibold text-foreground">{name.slice(at, at + prefix.length)}</b>
      {name.slice(at + prefix.length)}
    </>
  );
}

export function Autocomplete({ id, items, prefix, active, onPick, onHover }: AutocompleteProps) {
  const activeRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    activeRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [active]);
  if (items.length === 0) return null;
  const current = items[active] ?? items[0];
  return (
    <div className="flex w-[420px] max-w-[90vw] overflow-hidden rounded-md border bg-popover text-popover-foreground shadow-md">
      <div id={id} role="listbox" aria-label="Functions" className="max-h-64 w-52 shrink-0 overflow-y-auto border-r py-1">
        {items.map((fn, i) => (
          <div
            key={fn.name}
            id={`${id}-${fn.name}`}
            role="option"
            tabIndex={-1}
            aria-selected={i === active}
            ref={i === active ? activeRef : undefined}
            // mousedown, not click: a click would blur the textarea first and cancel the edit.
            onMouseDown={(e) => {
              e.preventDefault();
              onPick(fn);
            }}
            onMouseEnter={() => onHover(i)}
            className={`flex cursor-pointer items-center justify-between gap-2 px-3 py-1 text-sm font-mono ${i === active ? "bg-accent text-accent-foreground" : "text-muted-foreground"}`}
          >
            <span>
              <Name name={fn.name} prefix={prefix} />
            </span>
            <span className="text-2xs text-muted-foreground">{fn.category}</span>
          </div>
        ))}
      </div>
      <div className="min-w-0 flex-1 space-y-1 p-3 text-sm" aria-hidden>
        <div className="font-mono text-xs text-foreground">{current.syntax}</div>
        <p className="text-muted-foreground">{current.summary}</p>
      </div>
    </div>
  );
}
