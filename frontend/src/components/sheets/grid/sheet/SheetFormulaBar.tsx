import { useState } from "react";
import { FormulaEditor, type CommitMove } from "../../formula/FormulaEditor";
import type { FormulaCheckFn, FunctionDoc } from "../../formula/types";

export interface SheetFormulaBarProps {
  /** The active cell, as the sheet's own `B5`. */
  address: string;
  row: number;
  col: number;
  rows: number;
  cols: number;
  /** The active cell's typed input (a formula keeps its `=`). */
  input: string;
  tab: string;
  functions: readonly FunctionDoc[];
  check?: FormulaCheckFn;
  canWrite: boolean;
  /** Enter or Tab on a changed input; `move` is where the active cell goes next. */
  onCommit: (value: string, move: CommitMove) => void;
  /** Esc or a commit that moved on: the grid takes focus back. */
  onDone: () => void;
}

/** The formula bar above a sheet tab's grid: the active cell's address and input, edited in place with the same editor as the cell. */
export function SheetFormulaBar({ address, row, col, rows, cols, input, tab, functions, check, canWrite, onCommit, onDone }: SheetFormulaBarProps) {
  const [reset, setReset] = useState(0);
  return (
    <div data-name="sheet-formula-bar" className="flex min-h-9 items-start gap-2 border-b bg-background px-2 py-1 text-sm">
      <span data-name="sheet-cell-address" aria-label="Active cell" className="w-14 shrink-0 py-1 font-medium">
        {address}
      </span>
      <span aria-hidden className="select-none py-1 font-mono text-xs font-semibold text-muted-foreground">
        fx
      </span>
      <div className="min-w-0 flex-1">
        {canWrite ? (
          <FormulaEditor
            key={`${row}:${col}:${input}:${reset}`}
            initialValue={input}
            startMode="edit"
            tab={tab}
            at={{ r: row, c: col }}
            grid={{ rows, cols, row, col }}
            functions={functions}
            check={check}
            autoFocus={false}
            multiline
            label="Formula bar"
            onCommit={(value, move) => {
              if (value !== input) onCommit(value, move);
              else onDone();
            }}
            onCancel={() => {
              setReset(n => n + 1);
              onDone();
            }}
          />
        ) : (
          <code className="block py-1 font-mono">{input}</code>
        )}
      </div>
    </div>
  );
}
