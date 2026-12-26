import { useCallback, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type Ref } from "react";
import { flushSync } from "react-dom";
import { errorText } from "@/lib/errorText";
import { cn } from "@/lib/utils";
import { ArgTooltip } from "./ArgTooltip";
import { Autocomplete } from "./Autocomplete";
import { argContext, completionContext, matchFunctions } from "./editorState";
import { cycleRefAtCaret } from "./f4";
import { canPoint, createPointState, reducePointCells, reducePointHeader, reducePointKey, type HeaderPick, type PointState } from "./pointMode";
import { colorRefs, REF_PALETTE, type EditorRef } from "./refColors";
import { tokenize, type Token } from "./tokenize";
import type { FormulaCheckFn, FormulaCheckResponse, FunctionDoc } from "./types";

/** The check call waits this long after the last keystroke (spec §9). */
export const CHECK_DEBOUNCE_MS = 250;

export interface CommitMove {
  dRow: number;
  dCol: number;
}

export interface FormulaEditorHandle {
  /** A click on a column header while editing: inserts `[@Col]` or `Tab[Col]` where a reference may go. */
  pickHeader: (pick: HeaderPick) => void;
  /** A press (or a drag from `anchor` to `focus`) on cells: inserts their address where a reference may go; false when it may not. */
  pickCells?: (anchor: { row: number; col: number }, focus: { row: number; col: number }) => boolean;
  focus: () => void;
  /** Goes on with this text, as typed: the caret at its end. */
  setText?: (text: string) => void;
}

export interface FormulaEditorProps {
  initialValue: string;
  /** `enter`: typing replaced the cell, so arrows point; `edit`: F2 / double-click, so left and right move the caret. */
  startMode: "enter" | "edit";
  /** The tab being edited; sent to the check call and used to tell `[@Col]` from `Tab[Col]`. */
  tab: string;
  at: { r: number; c: number } | null;
  grid: { rows: number; cols: number; row: number; col: number };
  functions: readonly FunctionDoc[];
  /** `POST /formula/check`. Absent: no underline. A rejected call shows nothing and leaves the editor usable. */
  check?: FormulaCheckFn;
  onCommit: (value: string, move: CommitMove) => void;
  /** Ctrl/Cmd+Enter: put the text into every selected cell. Absent: the key does nothing (formula bar, add dialog). */
  onFill?: (value: string) => void;
  /** A cell editor: Alt+Enter puts a newline at the caret. */
  multiline?: boolean;
  /** The box's accessible name when two editors can be on screen (the cell and the bar over the grid). */
  label?: string;
  onCancel: () => void;
  /** Called whenever the references in the text change; the grid draws one coloured border per entry. */
  onRefsChange?: (refs: EditorRef[]) => void;
  handleRef?: Ref<FormulaEditorHandle>;
  className?: string;
  /**
   * Where the autocomplete list and argument help go. `below` floats them under the box over what follows; `inline` puts them in
   * the layout, for a box inside a scrolling dialog whose edge would clip a floating list.
   */
  popup?: "below" | "inline";
  /** Called with the whole text after every change (a host with its own Add button needs it before Enter). */
  onChange?: (buffer: string) => void;
  /** Take focus on mount (default). A host that mounts the editor only to show a value, like a formula bar, turns it off. */
  autoFocus?: boolean;
}

type Mode = "enter" | "edit" | "point";

function sameRefs(a: EditorRef[], b: EditorRef[]): boolean {
  return a.length === b.length && a.every((r, i) => r.text === b[i].text && r.start === b[i].start && r.color === b[i].color);
}

interface Segment {
  token: Token;
  start: number;
  end: number;
  text: string;
}

function segmentsOf(buffer: string, error: { start: number; end: number } | null): { before: Segment[]; inside: Segment[]; after: Segment[] } {
  const cuts = new Set<number>();
  if (error !== null) {
    cuts.add(error.start);
    cuts.add(error.end);
  }
  const before: Segment[] = [];
  const inside: Segment[] = [];
  const after: Segment[] = [];
  for (const token of tokenize(buffer)) {
    let from = token.start;
    const points = [...cuts].filter((p) => p > token.start && p < token.end).sort((a, b) => a - b);
    for (const to of [...points, token.end]) {
      const seg = { token, start: from, end: to, text: buffer.slice(from, to) };
      if (error === null || seg.end <= error.start) before.push(seg);
      else if (seg.start >= error.end) after.push(seg);
      else inside.push(seg);
      from = to;
    }
  }
  return { before, inside, after };
}

function tokenClass(t: Token): string {
  switch (t.kind) {
    case "string":
      return "text-success";
    case "number":
    case "bool":
      return "text-primary";
    case "function":
      return "font-semibold";
    case "paren":
    case "comma":
      return "text-muted-foreground";
    default:
      return "";
  }
}

export function FormulaEditor({ initialValue, startMode, tab, at, grid, functions, check, onCommit, onFill, multiline = false, label = "Formula", onCancel, onRefsChange, handleRef, className, onChange, autoFocus = true, popup = "below" }: FormulaEditorProps) {
  const uid = useId();
  const boxRef = useRef<HTMLTextAreaElement | null>(null);
  const [ps, setPs] = useState<PointState>(() =>
    createPointState({ rows: grid.rows, cols: grid.cols, row: grid.row, col: grid.col, original: initialValue, buffer: initialValue, caret: initialValue.length, mode: startMode }),
  );
  const psRef = useRef(ps);
  const [composing, setComposing] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const [active, setActive] = useState(0);
  const navigated = useRef(false);
  // The answer is tied to the text it was for, so a stale one is never shown against newer text.
  const [answer, setAnswer] = useState<{ formula: string; res: FormulaCheckResponse } | null>(null);

  const apply = useCallback((next: PointState) => {
    psRef.current = next;
    setPs(next);
  }, []);

  // keep the DOM caret where the reducer put it (arrows in point mode, F4, a Tab completion)
  useLayoutEffect(() => {
    const el = boxRef.current;
    if (el !== null && document.activeElement === el && (el.selectionStart !== ps.caret || el.selectionEnd !== ps.caret)) el.setSelectionRange(ps.caret, ps.caret);
  }, [ps.buffer, ps.caret]);

  const focus = useCallback(() => boxRef.current?.focus(), []);
  // A layout effect: the keydown that opens the editor commits synchronously, so focus is here before the next key event is
  // dispatched (an effect runs after paint, and a key typed in between still goes to the canvas).
  useLayoutEffect(() => {
    if (!autoFocus) return;
    focus();
    // A textarea mounted with a value keeps its caret at 0 in Chromium; put it where the reducer has it (the end), or the
    // keys typed right after the first land in front of it.
    const el = boxRef.current;
    if (el !== null) el.setSelectionRange(psRef.current.caret, psRef.current.caret);
  }, [autoFocus, focus]);
  const onChangeRef = useRef(onChange);
  useLayoutEffect(() => {
    onChangeRef.current = onChange;
  });
  useEffect(() => {
    onChangeRef.current?.(ps.buffer);
  }, [ps.buffer]);

  const ctx = composing || ps.pointing ? null : completionContext(ps.buffer, ps.caret);
  const prefix = ctx?.prefix ?? null;
  const items = useMemo(() => (prefix === null || dismissed ? [] : matchFunctions(functions, prefix)), [prefix, dismissed, functions]);
  const listOpen = items.length > 0;
  const activeIndex = Math.min(active, Math.max(items.length - 1, 0));

  const call = composing ? null : argContext(ps.buffer, ps.caret);
  const callDoc = call === null ? undefined : functions.find((f) => f.name === call.fn);
  const showTip = callDoc !== undefined;

  const refs = useMemo(() => colorRefs(ps.buffer), [ps.buffer]);
  const lastRefs = useRef<EditorRef[]>([]);
  useEffect(() => {
    if (!sameRefs(lastRefs.current, refs)) {
      lastRefs.current = refs;
      onRefsChange?.(refs);
    }
  }, [refs, onRefsChange]);

  // live check: 250 ms after the last keystroke, never mid-composition, newest answer wins
  const seq = useRef(0);
  // `check` and `at` come from the host as fresh objects on every render; read them through refs so a host
  // re-render inside the debounce window does not restart it.
  const checkRef = useRef(check);
  const atRef = useRef(at);
  useLayoutEffect(() => {
    checkRef.current = check;
    atRef.current = at;
  });
  const hasCheck = check !== undefined;
  const atR = at?.r;
  const atC = at?.c;
  useEffect(() => {
    const formula = ps.buffer;
    const mine = ++seq.current;
    if (!hasCheck || composing || !formula.trimStart().startsWith("=")) return;
    const timer = setTimeout(() => {
      const run = checkRef.current;
      if (run === undefined) return;
      run({ tab, formula, at: atRef.current }).then(
        (r) => {
          if (seq.current === mine) setAnswer({ formula, res: r });
        },
        () => {
          if (seq.current === mine) setAnswer(null);
        },
      );
    }, CHECK_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [ps.buffer, composing, hasCheck, tab, atR, atC]);
  useEffect(
    () => () => {
      seq.current++;
    },
    [],
  );

  const error = !composing && answer?.formula === ps.buffer ? answer.res.error : null;
  const span = error === null ? null : { start: Math.max(0, error.start), end: Math.min(ps.buffer.length, Math.max(error.end, error.start + 1)) };

  const accept = (fn: FunctionDoc) => {
    if (ctx === null) return;
    const buffer = `${ps.buffer.slice(0, ctx.start)}${fn.name}(${ps.buffer.slice(ctx.end)}`;
    apply({ ...ps, buffer, caret: ctx.start + fn.name.length + 1, pointing: false, ref: null, headerRef: undefined });
    setDismissed(false);
    setActive(0);
  };

  const commit = (move: CommitMove) => onCommit(psRef.current.buffer, move);

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    const el = e.currentTarget;
    const cur: PointState = { ...psRef.current, caret: el.selectionStart ?? psRef.current.caret };
    const { key } = e;
    const plain = !e.ctrlKey && !e.metaKey && !e.altKey;

    if (listOpen && plain) {
      if (key === "ArrowDown" || key === "ArrowUp") {
        e.preventDefault();
        navigated.current = true;
        setActive((activeIndex + (key === "ArrowDown" ? 1 : items.length - 1)) % items.length);
        return;
      }
      if (key === "Tab" && !e.shiftKey) {
        e.preventDefault();
        accept(items[activeIndex]);
        return;
      }
      if (key === "Enter" && navigated.current) {
        e.preventDefault();
        accept(items[activeIndex]);
        return;
      }
      if (key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setDismissed(true);
        return;
      }
    }

    if (key === "Escape") {
      e.preventDefault();
      onCancel();
      return;
    }
    if (key === "Enter" && (e.ctrlKey || e.metaKey) && !e.altKey) {
      e.preventDefault();
      onFill?.(psRef.current.buffer);
      return;
    }
    if (key === "Enter" && e.altKey && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      if (multiline) {
        const { buffer, caret } = cur;
        apply({ ...cur, buffer: `${buffer.slice(0, caret)}\n${buffer.slice(caret)}`, caret: caret + 1, pointing: false, ref: null, headerRef: undefined, commit: null });
      }
      return;
    }
    if (key === "Enter" && !e.altKey && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      commit({ dRow: e.shiftKey ? -1 : 1, dCol: 0 });
      return;
    }
    if (key === "Tab") {
      e.preventDefault();
      commit({ dRow: 0, dCol: e.shiftKey ? -1 : 1 });
      return;
    }
    if (!plain) return;

    if (key === "F4") {
      e.preventDefault();
      const next = cycleRefAtCaret(cur.buffer, cur.caret);
      if (next !== null) apply({ ...cur, ...next, headerRef: undefined, ref: cur.pointing ? cur.ref && { ...cur.ref, end: next.caret } : null });
      return;
    }
    if (key === "F2") {
      e.preventDefault();
      apply(reducePointKey(cur, { key: "F2" }));
      return;
    }
    if (key.startsWith("Arrow")) {
      const vertical = key === "ArrowUp" || key === "ArrowDown";
      const formula = cur.buffer.trimStart().startsWith("=");
      const wantsPoint = formula && (cur.pointing || (canPoint(cur.buffer, cur.caret) && (vertical || cur.mode === "enter")));
      if (wantsPoint) {
        e.preventDefault();
        apply(reducePointKey(cur, { key, shiftKey: e.shiftKey }));
        return;
      }
      if (cur.mode === "enter" && !e.shiftKey) {
        // Enter mode: an arrow that cannot point commits and moves, as in a spreadsheet.
        e.preventDefault();
        commit({ dRow: key === "ArrowUp" ? -1 : key === "ArrowDown" ? 1 : 0, dCol: key === "ArrowLeft" ? -1 : key === "ArrowRight" ? 1 : 0 });
      }
    }
  };

  const sync = (el: HTMLTextAreaElement) => {
    const base = psRef.current;
    const buffer = el.value;
    if (buffer === base.buffer && (el.selectionStart ?? base.caret) === base.caret) return;
    apply({ ...base, buffer, caret: el.selectionStart ?? buffer.length, pointing: buffer === base.buffer ? base.pointing : false, ref: buffer === base.buffer ? base.ref : null, headerRef: buffer === base.buffer ? base.headerRef : undefined, commit: null });
    if (buffer !== base.buffer) {
      setDismissed(false);
      setActive(0);
      navigated.current = false;
    }
  };

  useImperativeHandle(
    handleRef,
    () => ({
      focus,
      // In the box at once: the focus that brought it reads the text from there.
      setText: text => flushSync(() => apply({ ...psRef.current, buffer: text, caret: text.length, pointing: false, ref: null })),
      // In the box at once, from the caret of the box, as `pickCells` below.
      pickHeader: (pick: HeaderPick) => flushSync(() => apply(reducePointHeader({ ...psRef.current, caret: boxRef.current?.selectionStart ?? psRef.current.caret }, { ...pick, tab: pick.tab === tab ? null : pick.tab }))),
      pickCells: (anchor, to) => {
        const box = boxRef.current;
        const now = psRef.current;
        const next = reducePointCells({ ...now, caret: box?.selectionStart ?? now.caret }, anchor, to);
        if (!next.pointing) return false;
        // In the box before this press goes on: the grid takes the focus next, and the editor, taking it back, reads its text from the box.
        flushSync(() => apply(next));
        return true;
      },
    }),
    [focus, apply, tab],
  );

  const mode: Mode = ps.pointing ? "point" : ps.mode === "enter" ? "enter" : "edit";
  const parts = segmentsOf(ps.buffer, span);
  const renderSegs = (segs: Segment[]) =>
    segs.map((s) => {
      const info = s.token.ref;
      const ref = info === undefined ? undefined : refs.find((r) => r.start === s.token.start);
      const color = ref === undefined ? undefined : REF_PALETTE[ref.color];
      return (
        <span
          key={`${s.start}-${s.end}`}
          className={cn(tokenClass(s.token), color !== undefined && "text-(--ref-l) dark:text-(--ref-d)")}
          style={color === undefined ? undefined : ({ "--ref-l": color.light, "--ref-d": color.dark } as React.CSSProperties)}
        >
          {s.text}
        </span>
      );
    });

  const textCls = "px-2 py-1.5 font-mono text-sm leading-5 whitespace-pre-wrap break-words";
  return (
    <div className={cn("relative min-w-0", className)}>
      <div className="relative rounded-sm border bg-background focus-within:ring-2 focus-within:ring-ring">
        <div aria-hidden className={cn("pointer-events-none min-h-8", textCls)}>
          {renderSegs(parts.before)}
          {parts.inside.length > 0 && (
            <span data-formula-error="" className="underline decoration-destructive decoration-wavy underline-offset-2">
              {renderSegs(parts.inside)}
            </span>
          )}
          {renderSegs(parts.after)}
          {"\n"}
        </div>
        <textarea
          ref={boxRef}
          aria-label={label}
          aria-multiline="true"
          aria-autocomplete="list"
          aria-controls={listOpen ? `${uid}-list` : undefined}
          aria-activedescendant={listOpen ? `${uid}-list-${items[activeIndex].name}` : undefined}
          data-mode={mode}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          value={ps.buffer}
          onChange={(e) => sync(e.currentTarget)}
          onSelect={(e) => {
            if (!composing) sync(e.currentTarget);
          }}
          onKeyDown={onKeyDown}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={(e) => {
            setComposing(false);
            sync(e.currentTarget);
          }}
          className={cn("absolute inset-0 size-full resize-none overflow-hidden bg-transparent text-transparent caret-foreground outline-none", textCls)}
        />
      </div>
      {(showTip || listOpen) && (
        <div className={cn("mt-1 flex flex-col gap-1", popup === "below" && "absolute left-0 top-full z-50")}>
          {showTip && call !== null && <ArgTooltip doc={callDoc} index={call.index} />}
          {listOpen && ctx !== null && <Autocomplete id={`${uid}-list`} items={items} prefix={ctx.prefix} active={activeIndex} onPick={accept} onHover={setActive} />}
        </div>
      )}
      {error !== null && (
        <p role="status" className="mt-1 text-xs text-destructive">
          {errorText(error)}
        </p>
      )}
    </div>
  );
}
