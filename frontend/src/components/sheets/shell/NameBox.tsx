import { ChevronDown } from "lucide-react";
import { useId, useState, type KeyboardEvent } from "react";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { parseNameBox, type Jump, type NameBoxLimits } from "./nameBoxParse";

export interface NameBoxProps {
  /** The active cell (`B5`) or range (`A1:D20`), shown while the box is not being typed in. */
  address: string;
  tabNames: string[];
  limits: NameBoxLimits;
  onJump: (jump: Jump) => void;
  /** Enter that jumped, or Esc: the grid takes focus back. */
  onDone: () => void;
}

/** The box left of the formula bar: shows where the cursor is, and jumps to a typed address or tab. */
export function NameBox({ address, tabNames, limits, onJump, onDone }: NameBoxProps) {
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const errorId = useId();

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      setDraft(null);
      setError(null);
      onDone();
    } else if (event.key === "Enter") {
      event.preventDefault();
      const result = parseNameBox(draft ?? address, tabNames, limits);
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setDraft(null);
      setError(null);
      // Focus first: the grid reselects its first cell when it takes focus, which would undo the jump.
      onDone();
      onJump(result.jump);
    }
  };

  return (
    <div data-name="name-box" className="relative flex w-28 shrink-0 items-start">
      <input
        aria-label="Name box"
        data-name="sheet-cell-address"
        aria-invalid={error !== null ? true : undefined}
        aria-describedby={error !== null ? errorId : undefined}
        spellCheck={false}
        autoComplete="off"
        value={draft ?? address}
        onFocus={event => event.currentTarget.select()}
        onChange={event => {
          setDraft(event.target.value);
          setError(null);
        }}
        onBlur={() => {
          setDraft(null);
          setError(null);
        }}
        onKeyDown={onKeyDown}
        className="h-7 min-w-0 flex-1 rounded-md border bg-background px-2 text-sm font-medium aria-invalid:border-destructive focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      />
      <DropdownMenu>
        <DropdownMenuTrigger aria-label="Go to tab" className="h-7 w-5 shrink-0 rounded text-muted-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <ChevronDown aria-hidden className="mx-auto h-3 w-3" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start">
          {tabNames.map(name => (
            <DropdownMenuItem key={name} onSelect={() => onJump({ kind: "tab", tab: name })}>
              {name}
            </DropdownMenuItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
      {error !== null && (
        <p id={errorId} role="alert" className="absolute left-0 top-8 z-10 w-64 rounded border bg-background px-2 py-1 text-xs text-destructive shadow">
          {error}
        </p>
      )}
    </div>
  );
}
