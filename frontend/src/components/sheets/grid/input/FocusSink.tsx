import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  type FocusEvent,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MutableRefObject,
  type RefObject,
} from "react";
import { reduceKey, type KeyEventLike, type KeymapState } from "./keymap.js";
import { matchesPendingBackspaceTarget } from "./pendingBackspace.js";

export interface CellBounds {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface FocusSinkProps<S extends KeymapState = KeymapState> {
  state: S;
  stateRef: MutableRefObject<S>;
  onChange: (next: S) => void;
  bounds: CellBounds | null;
  textareaRef: RefObject<HTMLTextAreaElement | null>;
  containerRef: RefObject<HTMLElement | null>;
  reduce?: (state: S, event: KeyEventLike) => S;
}

interface PendingBackspace<S extends KeymapState> {
  state: S;
  shiftKey: boolean;
  keyCode: number;
  timer: number;
}

const IME_REPLACEMENT_INPUT_TYPES = new Set(["insertReplacementText", "insertCompositionText", "deleteCompositionText"]);

function isEditableOrFormControl(active: Element | null): boolean {
  const tag = active?.tagName ?? "";
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || tag === "BUTTON" || tag === "A") return true;
  return active instanceof HTMLElement && active.isContentEditable;
}

export function FocusSink<S extends KeymapState = KeymapState>({
  state,
  stateRef,
  onChange,
  bounds,
  textareaRef,
  containerRef,
  reduce: reduceFn,
}: FocusSinkProps<S>) {
  const reduce = useCallback(
    (current: S, event: KeyEventLike): S => {
      if (reduceFn !== undefined) return reduceFn(current, event);
      return reduceKey(current, event) as S;
    },
    [reduceFn]
  );
  const composingRef = useRef(false);
  const imeTaskRef = useRef(false);
  const imeTimerRef = useRef<number | null>(null);
  const blurTimerRef = useRef<number | null>(null);
  const pendingBackspaceRef = useRef<PendingBackspace<S> | null>(null);
  const pendingFlushedBeforeInputRef = useRef(false);

  const syncDom = useCallback(
    (next: S): void => {
      const el = textareaRef.current;
      if (el === null) return;
      const target = next.mode === "ready" ? "" : next.buffer;
      if (el.value !== target) el.value = target;
      const caret = next.mode === "ready" ? 0 : Math.max(0, Math.min(next.caret, target.length));
      if (el.selectionStart !== caret || el.selectionEnd !== caret) {
        el.setSelectionRange(caret, caret);
      }
    },
    [textareaRef]
  );

  const commit = useCallback(
    (next: S, updateDom = true): void => {
      onChange(next);
      if (updateDom && !composingRef.current) syncDom(next);
    },
    [onChange, syncDom]
  );

  const markImeTask = useCallback((): void => {
    imeTaskRef.current = true;
    if (imeTimerRef.current !== null) window.clearTimeout(imeTimerRef.current);
    imeTimerRef.current = window.setTimeout(() => {
      imeTaskRef.current = false;
      imeTimerRef.current = null;
    }, 0);
  }, []);

  const cancelPendingBackspace = useCallback((): void => {
    const pending = pendingBackspaceRef.current;
    if (pending === null) return;
    pendingBackspaceRef.current = null;
    window.clearTimeout(pending.timer);
  }, []);

  const applyPendingBackspace = useCallback(
    (pending: PendingBackspace<S>, reason: "timer" | "flush", updateDom = true): boolean => {
      if (pendingBackspaceRef.current !== pending) return false;
      pendingBackspaceRef.current = null;
      window.clearTimeout(pending.timer);
      if (reason === "timer" && imeTaskRef.current) return false;
      const current = stateRef.current;
      const snapshot = pending.state;
      if (!matchesPendingBackspaceTarget(snapshot, current)) {
        return false;
      }
      const next = reduce(current, { key: "Backspace", shiftKey: pending.shiftKey, keyCode: pending.keyCode });
      if (next === current) return false;
      commit(next, updateDom);
      return true;
    },
    [commit, reduce, stateRef]
  );

  const flushPendingBackspace = useCallback(
    (updateDom = true): boolean => {
      const pending = pendingBackspaceRef.current;
      if (pending === null) return false;
      return applyPendingBackspace(pending, "flush", updateDom);
    },
    [applyPendingBackspace]
  );

  const schedulePendingBackspace = useCallback(
    (snapshot: S, shiftKey: boolean, keyCode: number): void => {
      cancelPendingBackspace();
      const pending: PendingBackspace<S> = { state: snapshot, shiftKey, keyCode, timer: 0 };
      pending.timer = window.setTimeout(() => {
        applyPendingBackspace(pending, "timer");
      }, 0);
      pendingBackspaceRef.current = pending;
    },
    [applyPendingBackspace, cancelPendingBackspace]
  );

  useLayoutEffect(() => {
    if (!composingRef.current && !pendingFlushedBeforeInputRef.current) syncDom(state);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.mode, state.row, state.col, state.buffer, state.caret]);

  useEffect(() => {
    const el = textareaRef.current;
    if (el === null) return;
    const onBeforeInput = (event: Event): void => {
      const inputType = (event as InputEvent).inputType;
      if (IME_REPLACEMENT_INPUT_TYPES.has(inputType)) {
        cancelPendingBackspace();
        pendingFlushedBeforeInputRef.current = false;
        markImeTask();
        return;
      }
      if (inputType === "insertText") {
        const flushed = flushPendingBackspace(false);
        if (flushed) pendingFlushedBeforeInputRef.current = true;
        return;
      }
      flushPendingBackspace(true);
    };
    el.addEventListener("beforeinput", onBeforeInput);
    return () => el.removeEventListener("beforeinput", onBeforeInput);
  }, [cancelPendingBackspace, flushPendingBackspace, markImeTask, textareaRef]);

  useEffect(() => {
    const el = textareaRef.current;
    const container = containerRef.current;
    if (el === null || container === null) return;
    const onFocusIn = (event: Event): void => {
      const target = event.target instanceof Element ? event.target : null;
      if (target === el || isEditableOrFormControl(target)) return;
      el.focus({ preventScroll: true });
    };
    container.addEventListener("focusin", onFocusIn, true);
    return () => container.removeEventListener("focusin", onFocusIn, true);
  }, [containerRef, textareaRef]);

  useEffect(() => {
    return () => {
      if (pendingBackspaceRef.current !== null) window.clearTimeout(pendingBackspaceRef.current.timer);
      if (imeTimerRef.current !== null) window.clearTimeout(imeTimerRef.current);
      if (blurTimerRef.current !== null) window.clearTimeout(blurTimerRef.current);
    };
  }, []);

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>): void => {
    if (pendingFlushedBeforeInputRef.current) {
      pendingFlushedBeforeInputRef.current = false;
      syncDom(stateRef.current);
    }
    flushPendingBackspace();
    const native = event.nativeEvent;
    if (composingRef.current || native.isComposing) {
      return;
    }

    if (event.key === "Backspace") {
      if (event.keyCode === 229) {
        const next = reduce(stateRef.current, {
          key: "Backspace",
          shiftKey: event.shiftKey,
          isComposing: native.isComposing,
          keyCode: event.keyCode,
          imeReplacement: imeTaskRef.current,
        });
        if (next !== stateRef.current) {
          event.preventDefault();
          commit(next);
        }
        return;
      }
      event.preventDefault();
      if (imeTaskRef.current) {
        const untouched = reduce(stateRef.current, { key: "Backspace", imeReplacement: true });
        if (untouched !== stateRef.current) commit(untouched);
        return;
      }
      schedulePendingBackspace(stateRef.current, event.shiftKey, event.keyCode);
      return;
    }

    const next = reduce(stateRef.current, {
      key: event.key,
      shiftKey: event.shiftKey,
      ctrlKey: event.ctrlKey,
      metaKey: event.metaKey,
      altKey: event.altKey,
      isComposing: native.isComposing,
      keyCode: event.keyCode,
      imeReplacement: imeTaskRef.current,
    });
    if (next !== stateRef.current) {
      event.preventDefault();
      commit(next);
    }
  };

  const handleInput = (event: FormEvent<HTMLTextAreaElement>): void => {
    const el = event.currentTarget;
    const native = event.nativeEvent as InputEvent;
    if (IME_REPLACEMENT_INPUT_TYPES.has(native.inputType)) {
      cancelPendingBackspace();
      pendingFlushedBeforeInputRef.current = false;
      markImeTask();
    } else {
      const hadPending = pendingFlushedBeforeInputRef.current || pendingBackspaceRef.current !== null;
      pendingFlushedBeforeInputRef.current = false;
      if (pendingBackspaceRef.current !== null) flushPendingBackspace(false);
      if (hadPending) {
        const base = stateRef.current;
        const data = native.data;
        if (native.inputType === "insertText" && data !== null && data !== undefined) {
          const insertedText = base.buffer.slice(0, base.caret) + data + base.buffer.slice(base.caret);
          const next = reduce(base, {
            key: "",
            inputText: insertedText,
            inputCaret: base.caret + data.length,
            isComposing: native.isComposing || composingRef.current,
          });
          if (next !== base) {
            commit(next);
            return;
          }
        }
      }
    }
    const base = stateRef.current;
    const next = reduce(base, {
      key: "",
      inputText: el.value,
      inputCaret: el.selectionStart ?? el.value.length,
      isComposing: native.isComposing || composingRef.current,
    });
    if (next !== base) commit(next);
  };

  const handleCompositionStart = (): void => {
    pendingFlushedBeforeInputRef.current = false;
    flushPendingBackspace();
    composingRef.current = true;
    markImeTask();
    const el = textareaRef.current;
    if (el !== null && stateRef.current.mode === "ready") {
      el.value = "";
    }
  };

  const handleCompositionUpdate = (): void => {
    flushPendingBackspace();
  };

  const handleCompositionEnd = (event: FormEvent<HTMLTextAreaElement>): void => {
    pendingFlushedBeforeInputRef.current = false;
    flushPendingBackspace();
    composingRef.current = false;
    const el = event.currentTarget;
    const base = stateRef.current;
    if (base.mode !== "ready" || el.value !== "") {
      const next = reduce(base, {
        key: "",
        inputText: el.value,
        inputCaret: el.selectionStart ?? el.value.length,
      });
      if (next !== base) onChange(next);
    }
    syncDom(stateRef.current);
    markImeTask();
  };

  const handleBlur = (_event: FocusEvent<HTMLTextAreaElement>): void => {
    if (blurTimerRef.current !== null) window.clearTimeout(blurTimerRef.current);
    blurTimerRef.current = window.setTimeout(() => {
      blurTimerRef.current = null;
      const el = textareaRef.current;
      if (el === null) return;
      const active = document.activeElement;
      const container = containerRef.current;
      if (active !== null && container !== null && !container.contains(active)) return;
      if (!isEditableOrFormControl(active)) el.focus({ preventScroll: true });
    }, 0);
  };

  const style = bounds === null
    ? { left: 0, top: 0, width: 1, height: 1 }
    : { left: bounds.left, top: bounds.top, width: bounds.width, height: bounds.height };

  const before = state.buffer.slice(0, state.caret);
  const after = state.buffer.slice(state.caret);

  return (
    <>
      <textarea
        ref={textareaRef}
        data-testid="focus-sink"
        className="focus-sink"
        aria-label="Cell input"
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        wrap="off"
        style={style}
        onKeyDown={handleKeyDown}
        onInput={handleInput}
        onCompositionStart={handleCompositionStart}
        onCompositionUpdate={handleCompositionUpdate}
        onCompositionEnd={handleCompositionEnd}
        onBlur={handleBlur}
      />
      {bounds !== null && state.mode !== "ready" ? (
        <div
          className="cell-editor"
          data-testid="cell-editor"
          style={{ left: bounds.left, top: bounds.top, width: bounds.width, height: bounds.height }}
        >
          <span data-testid="edit-buffer-text">
            <span>{before}</span>
            <span className="cell-editor-caret" aria-hidden="true" />
            <span>{after}</span>
          </span>
        </div>
      ) : null}
    </>
  );
}
