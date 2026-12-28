import { ChevronDown } from "lucide-react";
import { useId, useRef, useState, type KeyboardEvent } from "react";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { parseNameBox, type Jump, type NameBoxLimits, type NamedTable } from "./nameBoxParse";

export interface NameBoxProps {
  /** The active cell (`B5`), range (`A1:D20`) or the name of the table the cursor is in, shown while the box is not being typed in. */
  address: string;
  tabNames: string[];
  /** The workbook's connected tables; without any the box is about cells and tabs only. */
  tables?: readonly NamedTable[];
  /** The charts on its sheets. */
  charts?: readonly NamedTable[];
  limits: NameBoxLimits;
  onJump: (jump: Jump) => void;
  /** Enter that jumps (`jumps`), or Esc: the grid takes focus back. */
  onDone: (jumps: boolean) => void;
}

const NO_TABLES: readonly NamedTable[] = [];

/** The box left of the formula bar: shows where the cursor is, and jumps to a typed address, table, chart or tab. */
export function NameBox({ address, tabNames, tables = NO_TABLES, charts = NO_TABLES, limits, onJump, onDone }: NameBoxProps) {
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const errorId = useId();
  const went = useRef(false);
  const kinds = [...(tables.length > 0 ? ["table"] : []), ...(charts.length > 0 ? ["chart"] : [])];
  const jumpTo = (jump: Jump) => {
    went.current = jump.kind === "table" || jump.kind === "chart";
    onJump(jump);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      setDraft(null);
      setError(null);
      onDone(false);
    } else if (event.key === "Enter") {
      event.preventDefault();
      const result = parseNameBox(draft ?? address, tabNames, limits, tables, charts);
      if (!result.ok) {
        setError(result.error);
        return;
      }
      setDraft(null);
      setError(null);
      // Focus first: the grid reselects its first cell when it takes focus, which would undo the jump.
      onDone(true);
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
        title={address}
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
        <DropdownMenuTrigger aria-label={`Go to ${[...kinds, "tab"].join(", ").replace(/, tab$/, " or tab")}`} className="h-7 w-5 shrink-0 rounded text-muted-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <ChevronDown aria-hidden className="mx-auto h-3 w-3" />
        </DropdownMenuTrigger>
        <DropdownMenuContent
          align="start"
          className="max-h-[60vh] overflow-y-auto"
          onCloseAutoFocus={event => {
            // The table or chart that was picked has the focus; the menu must not take it back to its button.
            if (went.current) event.preventDefault();
            went.current = false;
          }}
        >
          {tables.length > 0 && (
            <DropdownMenuGroup aria-labelledby={`${errorId}-tables`}>
              <DropdownMenuLabel id={`${errorId}-tables`}>Tables</DropdownMenuLabel>
              {tables.map(table => (
                <DropdownMenuItem key={table.id} onSelect={() => jumpTo({ kind: "table", tab: table.tab, id: table.id })}>
                  {table.name}
                </DropdownMenuItem>
              ))}
            </DropdownMenuGroup>
          )}
          {charts.length > 0 && (
            <DropdownMenuGroup aria-labelledby={`${errorId}-charts`}>
              <DropdownMenuLabel id={`${errorId}-charts`}>Charts</DropdownMenuLabel>
              {charts.map(chart => (
                <DropdownMenuItem key={chart.id} onSelect={() => jumpTo({ kind: "chart", tab: chart.tab, id: chart.id })}>
                  {chart.name}
                </DropdownMenuItem>
              ))}
            </DropdownMenuGroup>
          )}
          <DropdownMenuGroup aria-labelledby={kinds.length > 0 ? `${errorId}-tabs` : undefined}>
            {kinds.length > 0 && <DropdownMenuLabel id={`${errorId}-tabs`}>Sheets</DropdownMenuLabel>}
            {tabNames.map(name => (
              <DropdownMenuItem key={name} onSelect={() => jumpTo({ kind: "tab", tab: name })}>
                {name}
              </DropdownMenuItem>
            ))}
          </DropdownMenuGroup>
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
