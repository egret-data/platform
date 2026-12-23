import { useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";

import { FormulaEditor, type FormulaEditorHandle } from "../formula/FormulaEditor";
import type { FormulaCheckFn, FunctionDoc } from "../formula/types";
import type { ViewColumn } from "../doc/docOps";
import { columnTitle } from "../doc/docOps";
import { columnProblemText, FORMULA_HELP_UNAVAILABLE } from "../calc/formulaTools";

export interface FormulaBarProps {
  /** The selected column; only a calculated one has a formula to edit. */
  column: ViewColumn | null;
  /** The tab's key, sent with every check. */
  tab: string;
  functions: readonly FunctionDoc[];
  check?: FormulaCheckFn;
  canWrite: boolean;
  /** Enter on a changed, valid formula. */
  onSave: (id: string, formula: string) => void;
  /** The check and function endpoints answered 501 or are off: say so, keep editing possible. */
  unavailable?: boolean;
  /** A new value moves focus into the box (Fix on a broken column, Edit formula in the menu). */
  focusKey?: number;
  handleRef?: Ref<FormulaEditorHandle>;
  /** Whether the box holds focus; the grid turns a header click into `[@Col]` while it does. */
  onEditingChange?: (editing: boolean) => void;
}

const BAR = "flex min-h-9 items-start gap-2 border-b bg-background px-2 py-1 text-sm";

/** The formula bar of a data tab: the formula of the selected calculated column, saved with Enter, undone with Esc. */
export function FormulaBar({ column, tab, functions, check, canWrite, onSave, unavailable = false, focusKey, handleRef, onEditingChange }: FormulaBarProps) {
  const own = useRef<FormulaEditorHandle | null>(null);
  const [reset, setReset] = useState(0);
  const [problem, setProblem] = useState<string | null>(null);
  const initialKey = useRef(focusKey);

  useEffect(() => {
    if (focusKey !== undefined && focusKey !== initialKey.current) own.current?.focus();
  }, [focusKey]);

  useImperativeHandle(handleRef, () => ({ pickHeader: pick => own.current?.pickHeader(pick), focus: () => own.current?.focus() }), []);

  const id = column?.calc === true ? column.id : null;
  const formula = column?.formula ?? "";

  if (column === null || id === null) {
    return (
      <div className={BAR} data-name="formula-bar">
        <FxMark />
        <p className="py-1 text-muted-foreground">Select a calculated column to see and edit its formula.</p>
      </div>
    );
  }

  if (!canWrite) {
    return (
      <div className={BAR} data-name="formula-bar">
        <FxMark />
        <span className="py-1 font-medium">{columnTitle(column)}</span>
        <code className="py-1 font-mono">{formula}</code>
      </div>
    );
  }

  const commit = (value: string) => {
    const next = value.trim();
    if (next === formula) {
      setProblem(null);
      return;
    }
    if (!next.startsWith("=") || next === "=") {
      setProblem(next.startsWith("=") ? "Enter a formula after the = sign." : "A formula must start with =.");
      return;
    }
    setProblem(null);
    onSave(id, next);
  };

  return (
    <div className={BAR} data-name="formula-bar" onFocus={() => onEditingChange?.(true)} onBlur={event => !event.currentTarget.contains(event.relatedTarget as Node | null) && onEditingChange?.(false)}>
      <FxMark />
      <span className="py-1 font-medium">{columnTitle(column)}</span>
      <div className="min-w-0 flex-1">
        <FormulaEditor
          key={`${id}:${formula}:${reset}`}
          initialValue={formula}
          startMode="edit"
          tab={tab}
          at={null}
          grid={{ rows: 1, cols: 1, row: 0, col: 0 }}
          functions={functions}
          check={check}
          autoFocus={false}
          handleRef={own}
          onCommit={commit}
          onCancel={() => {
            setProblem(null);
            setReset(n => n + 1);
          }}
        />
        {problem !== null && (
          <p role="alert" className="mt-1 text-xs text-destructive">
            {problem}
          </p>
        )}
        {column.error !== null && (
          <p role="status" className="mt-1 text-xs text-destructive">
            {columnProblemText(column.error)}
          </p>
        )}
        {unavailable && <p className="mt-1 text-xs text-muted-foreground">{FORMULA_HELP_UNAVAILABLE}</p>}
      </div>
    </div>
  );
}

function FxMark() {
  return (
    <span aria-hidden className="select-none py-1 font-mono text-xs font-semibold text-muted-foreground">
      fx
    </span>
  );
}
