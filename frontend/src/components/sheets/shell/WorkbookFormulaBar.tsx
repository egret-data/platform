import { useEffect, useImperativeHandle, useRef, useState, type ReactNode, type Ref } from "react";
import { columnProblemText, FORMULA_HELP_UNAVAILABLE } from "../calc/formulaTools";
import { columnTitle, type ViewColumn } from "../doc/docOps";
import { FormulaEditor, type CommitMove, type FormulaEditorHandle } from "../formula/FormulaEditor";
import type { FormulaCheckFn, FunctionDoc } from "../formula/types";
import { NameBox, type NameBoxProps } from "./NameBox";

// As high with a sentence in it as with the box: the grid below must not move when the cursor goes from one cell to the next.
const BAR = "flex min-h-[43px] items-start gap-2 border-b bg-background px-2 py-1 text-sm";

interface Shared {
  /** The name box on the left; absent where there is nothing to jump in. */
  nameBox?: NameBoxProps;
  tab: string;
  functions: readonly FunctionDoc[];
  check?: FormulaCheckFn;
  canWrite: boolean;
}

/** A sheet tab: the active cell's input, edited in place with the same editor as the cell. */
export interface CellBarProps extends Shared {
  mode: "cell";
  row: number;
  col: number;
  rows: number;
  cols: number;
  /** What the cell is when nothing can be typed in it (a pivot's output); said in place of the box. */
  readOnly?: string;
  /** The active cell's typed input (a formula keeps its `=`). */
  input: string;
  /** Enter or Tab on a changed input; `move` is where the active cell goes next. */
  onCommit: (value: string, move: CommitMove) => void;
  /** The first change of a draft in the bar. */
  onDraft?: () => void;
  /** Each change of the bar's text: null when it is the cell's own again. */
  onText?: (text: string | null) => void;
  onFocus?: () => void;
  editorRef?: Ref<FormulaEditorHandle>;
  /** Esc or a commit that moved on: the grid takes focus back. */
  onDone: () => void;
}

/** A data tab: the formula of the selected calculated column, saved with Enter, undone with Esc. */
export interface ColumnBarProps extends Shared {
  mode: "column";
  /** The selected column; only a calculated one has a formula to edit. */
  column: ViewColumn | null;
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

/** A pivot or chart tab has no cells: the bar names what the tab is. */
export interface VizBarProps {
  mode: "viz";
  kind: "Pivot table" | "Chart";
  nameBox?: NameBoxProps;
}

export type WorkbookFormulaBarProps = CellBarProps | ColumnBarProps | VizBarProps;

/** The one formula bar above every tab's grid, in three modes: sheet cell, calculated column, pivot/chart. */
export function WorkbookFormulaBar(props: WorkbookFormulaBarProps) {
  if (props.mode === "cell") return <CellBar {...props} />;
  if (props.mode === "column") return <ColumnBar {...props} />;
  return (
    <Frame name="formula-bar" nameBox={props.nameBox}>
      <p className="py-1 text-muted-foreground">{props.kind}</p>
    </Frame>
  );
}

function Frame({ name, nameBox, children, onFocus, onBlur }: { name: string; nameBox?: NameBoxProps; children: ReactNode; onFocus?: () => void; onBlur?: (event: React.FocusEvent<HTMLDivElement>) => void }) {
  return (
    <div className={BAR} data-name={name} onFocus={onFocus} onBlur={onBlur}>
      {nameBox !== undefined && <NameBox {...nameBox} />}
      <span aria-hidden className="select-none py-1 font-mono text-xs font-semibold text-muted-foreground">
        fx
      </span>
      {children}
    </div>
  );
}

function CellBar({ nameBox, readOnly, row, col, rows, cols, input, tab, functions, check, canWrite, onCommit, onDraft, onText, onFocus, editorRef, onDone }: CellBarProps) {
  const [reset, setReset] = useState(0);
  // While the box holds unsaved text, a new value of the cell under it (someone else's, or a re-open's) must not replace the text.
  const [draft, setDraft] = useState<{ at: string; over: string } | null>(null);
  const at = `${row}:${col}:${reset}`;
  const shown = draft?.at === at ? draft.over : input;
  return (
    <Frame name="sheet-formula-bar" nameBox={nameBox}>
      <div className="min-w-0 flex-1" onFocus={canWrite ? onFocus : undefined}>
        {readOnly !== undefined ? (
          // As high as the box it stands for: the grid below must not move when the selection does.
          <p className="flex min-h-[34px] items-center text-muted-foreground">{readOnly}</p>
        ) : canWrite ? (
          <FormulaEditor
            key={`${at}:${shown}`}
            initialValue={shown}
            startMode="edit"
            tab={tab}
            at={{ r: row, c: col }}
            grid={{ rows, cols, row, col }}
            functions={functions}
            check={check}
            autoFocus={false}
            multiline
            label="Formula bar"
            handleRef={editorRef}
            onChange={value => {
              onText?.(value === shown ? null : value);
              if (value === shown) setDraft(null);
              else if (draft?.at !== at) {
                setDraft({ at, over: shown });
                onDraft?.();
              }
            }}
            onCommit={(value, move) => {
              setDraft(null);
              if (value !== shown) onCommit(value, move);
              else onDone();
            }}
            onCancel={() => {
              setDraft(null);
              setReset(n => n + 1);
              onDone();
            }}
          />
        ) : (
          <code className="block py-1 font-mono">{input}</code>
        )}
      </div>
    </Frame>
  );
}

function ColumnBar({ nameBox, column, tab, functions, check, canWrite, onSave, unavailable = false, focusKey, handleRef, onEditingChange }: ColumnBarProps) {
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
      <Frame name="formula-bar" nameBox={nameBox}>
        <p className="py-1 text-muted-foreground">Select a calculated column to see and edit its formula.</p>
      </Frame>
    );
  }

  if (!canWrite) {
    return (
      <Frame name="formula-bar" nameBox={nameBox}>
        <span className="py-1 font-medium">{columnTitle(column)}</span>
        <code className="py-1 font-mono">{formula}</code>
      </Frame>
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
    <Frame name="formula-bar" nameBox={nameBox} onFocus={() => onEditingChange?.(true)} onBlur={event => !event.currentTarget.contains(event.relatedTarget as Node | null) && onEditingChange?.(false)}>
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
    </Frame>
  );
}
