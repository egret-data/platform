import { useEffect, useRef } from "react";
import type { DiffEditorProps, EditorProps } from "@monaco-editor/react";

/** A textarea standing in for Monaco (which cannot load in jsdom), for the Studio's tests. */
export const stub = {
  commands: new Map<string, () => void>(),
  mouseDown: null as null | ((e: unknown) => void),
};

export function runEditorCommand(name: "save" | "preview" | "compile" | "definition") {
  stub.commands.get(name)?.();
}

export default function MonacoStub(props: EditorProps) {
  const area = useRef<HTMLTextAreaElement>(null);
  const onMount = useRef(props.onMount);
  useEffect(() => {
    const editor = {
      getSelection: () => {
        const el = area.current!;
        return { isEmpty: () => el.selectionStart === el.selectionEnd };
      },
      getPosition: () => ({ lineNumber: 1, column: area.current!.selectionStart + 1 }),
      onMouseDown: (cb: (e: unknown) => void) => {
        stub.mouseDown = cb;
      },
      getModel: () => ({
        getValue: () => area.current!.value,
        // The stub's "position" carries the offset in `column - 1`: one line, whatever the text.
        getOffsetAt: (p: { column: number }) => p.column - 1,
        getValueInRange: () => area.current!.value.slice(area.current!.selectionStart, area.current!.selectionEnd),
      }),
      focus: () => area.current?.focus(),
      addCommand: (key: number, cb: () => void) => {
        // KeyMod.CtrlCmd = 1, Shift = 2, KeyS = 10, Enter = 20 in the fake `monaco` below.
        const name = key === 30 ? "definition" : key === 1 + 10 ? "save" : key === 1 + 20 ? "preview" : "compile";
        stub.commands.set(name, cb);
      },
    };
    const monaco = { KeyMod: { CtrlCmd: 1, Shift: 2 }, KeyCode: { KeyS: 10, Enter: 20, F12: 30 } };
    onMount.current?.(editor as never, monaco as never);
  }, []);
  return (
    <textarea
      ref={area}
      aria-label={`Editor ${String(props.path ?? "")}`}
      value={props.value ?? ""}
      onChange={(e) => props.onChange?.(e.target.value, undefined as never)}
    />
  );
}

export function MonacoDiffEditor(props: DiffEditorProps) {
  return (
    <div data-testid="monaco-diff">
      <pre data-testid="diff-old">{props.original}</pre>
      <pre data-testid="diff-new">{props.modified}</pre>
    </div>
  );
}
