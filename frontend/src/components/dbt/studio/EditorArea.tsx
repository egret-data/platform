import { forwardRef, useEffect, useImperativeHandle, useRef, useState } from "react";
import type { OnMount } from "@monaco-editor/react";
import { ChevronRight, Circle, Save, X } from "lucide-react";
import MonacoEditor, { MonacoDiffEditor } from "@/components/monaco/MonacoEditor";
import { Button } from "@/components/ui/button";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { useDbtGitDiff } from "@/api/generated/dbt/dbt";
import { baseName } from "../fileTree";
import { languageFor } from "../fileTree";
import { definitionAt, type DefinitionTarget } from "../jinjaContext";
import type { LintMarker } from "../lintMarkers";
import { isDirty } from "../openFiles";
import type { StudioShortcut } from "../shortcuts";
import { CsvPreviewTable, MarkdownPreview } from "./FilePreview";
import { setupDbtMonaco } from "./monacoDbt";
import type { StudioFiles } from "./useStudioFiles";

/** What the toolbar asks the editor: the selected text, for a selection-aware Preview. */
export interface EditorHandle {
  getSelection(): string;
  focus(): void;
  /** Replace the whole text as one undoable edit (Ctrl/Cmd-Z brings the old text back). False when no editor is open. */
  replaceAll(text: string): boolean;
  /** Squiggles for the file at `path`; `[]` clears them. */
  setMarkers(path: string, markers: LintMarker[]): void;
  /** Put the cursor at a 1-based position and scroll to it. */
  reveal(line: number, column: number): void;
}

/** Marker owner: Lint's squiggles only, so clearing them leaves every other owner alone. */
const MARKER_OWNER = "dbt-lint";

const OPTIONS = {
  minimap: { enabled: false },
  fontSize: 13,
  scrollBeyondLastLine: false,
  automaticLayout: true,
  tabSize: 2,
  renderWhitespace: "selection",
} as const;

export const EditorArea = forwardRef<
  EditorHandle,
  {
    ws: string;
    projectId: string;
    files: StudioFiles;
    /** A changed file open as a diff instead of a tab, until a tab is picked. */
    diffPath: string | null;
    onCloseDiff: () => void;
    onShortcut: (s: StudioShortcut) => void;
    /** F12 or Ctrl/Cmd+click on a `ref`, `source` or macro. */
    onDefinition: (target: DefinitionTarget) => void;
  }
>(function EditorArea({ ws, projectId, files, diffPath, onCloseDiff, onShortcut, onDefinition }, ref) {
  const editorRef = useRef<Parameters<OnMount>[0] | null>(null);
  const monacoRef = useRef<Parameters<OnMount>[1] | null>(null);
  const shortcut = useRef(onShortcut);
  const definition = useRef(onDefinition);
  useEffect(() => {
    shortcut.current = onShortcut;
    definition.current = onDefinition;
  });
  // `csv` and `md` open as a preview first/second; the choice is per file and per visit.
  const [modes, setModes] = useState<Record<string, "preview" | "source">>({});

  useImperativeHandle(ref, () => ({
    getSelection: () => {
      const ed = editorRef.current;
      const sel = ed?.getSelection();
      if (!ed || !sel || sel.isEmpty()) return "";
      return ed.getModel()?.getValueInRange(sel) ?? "";
    },
    focus: () => editorRef.current?.focus(),
    replaceAll: (text) => {
      const ed = editorRef.current;
      const model = ed?.getModel();
      if (!ed || !model) return false;
      ed.pushUndoStop();
      ed.executeEdits("dbt-format", [{ range: model.getFullModelRange(), text, forceMoveMarkers: true }]);
      ed.pushUndoStop();
      return true;
    },
    setMarkers: (path, markers) => {
      const monaco = monacoRef.current;
      if (!monaco) return;
      const model = monaco.editor.getModel(monaco.Uri.parse(`dbt:///${path}`));
      if (model) monaco.editor.setModelMarkers(model, MARKER_OWNER, markers);
    },
    reveal: (line, column) => {
      const ed = editorRef.current;
      if (!ed) return;
      ed.setPosition({ lineNumber: line, column });
      ed.revealPositionInCenterIfOutsideViewport({ lineNumber: line, column });
      ed.focus();
    },
  }));

  const tab = files.activeTab;
  const showDiff = diffPath !== null;
  const lang = tab ? languageFor(tab.path) : null;
  const previewable = lang === "csv" || lang === "markdown";
  const mode = tab ? (modes[tab.path] ?? (lang === "csv" ? "preview" : "source")) : "source";

  const onMount: OnMount = (editor, monaco) => {
    editorRef.current = editor;
    monacoRef.current = monaco;
    setupDbtMonaco(monaco);
    const M = monaco.KeyMod;
    editor.addCommand(M.CtrlCmd | monaco.KeyCode.KeyS, () => shortcut.current("save"));
    editor.addCommand(M.CtrlCmd | monaco.KeyCode.Enter, () => shortcut.current("preview"));
    editor.addCommand(M.CtrlCmd | M.Shift | monaco.KeyCode.Enter, () => shortcut.current("compile"));
    // Monaco's own Shift-Alt-F (Format Document) has no provider for dbt-sql: the server formats.
    editor.addCommand(M.Shift | M.Alt | monaco.KeyCode.KeyF, () => shortcut.current("format"));

    const goTo = (pos: { lineNumber: number; column: number } | null): boolean => {
      const model = editor.getModel();
      if (!model || !pos) return false;
      const target = definitionAt(model.getValue(), model.getOffsetAt(pos));
      if (target) definition.current(target);
      return target !== null;
    };
    editor.addCommand(monaco.KeyCode.F12, () => void goTo(editor.getPosition()));
    editor.onMouseDown((e) => {
      const ev = e.event;
      if ((ev.ctrlKey || ev.metaKey) && e.target.position && goTo(e.target.position)) ev.preventDefault();
    });
  };

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col" data-testid="dbt-editor-area">
      <div role="tablist" aria-label="Open files" className="flex shrink-0 overflow-x-auto border-b bg-muted/30">
        {files.tabs.map((t) => {
          const active = !showDiff && t.path === files.active;
          const dirty = isDirty(t);
          return (
            <div
              key={t.path}
              className={
                "group flex shrink-0 items-center border-r text-sm " +
                (active ? "bg-background font-medium" : "text-muted-foreground hover:bg-accent")
              }
            >
              <button
                type="button"
                role="tab"
                aria-selected={active}
                title={t.path}
                onClick={() => {
                  onCloseDiff();
                  files.activate(t.path);
                }}
                className="flex items-center gap-1.5 py-1.5 pl-3 pr-1"
              >
                <span>{baseName(t.path)}</span>
                {dirty ? <Circle className="h-2 w-2 fill-current" aria-label="Unsaved changes" /> : null}
              </button>
              <button
                type="button"
                aria-label={`Close ${baseName(t.path)}`}
                title={dirty ? "Close (unsaved changes stay in this browser)" : "Close"}
                onClick={() => files.close(t.path)}
                className="mr-1 rounded p-0.5 hover:bg-accent"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          );
        })}
        {showDiff ? (
          <div className="flex shrink-0 items-center border-r bg-background text-sm font-medium">
            <span role="tab" aria-selected className="py-1.5 pl-3 pr-1">
              {baseName(diffPath)} <span className="font-normal text-muted-foreground">(changes)</span>
            </span>
            <button type="button" aria-label="Close diff" onClick={onCloseDiff} className="mr-1 rounded p-0.5 hover:bg-accent">
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        ) : null}
      </div>

      {showDiff ? (
        <DiffPane ws={ws} projectId={projectId} path={diffPath} />
      ) : tab ? (
        <>
          <div className="flex shrink-0 items-center gap-1 border-b px-3 py-1 text-xs text-muted-foreground" aria-label="Breadcrumb">
            {tab.path.split("/").map((seg, i, all) => (
              <span key={i} className="flex items-center gap-1">
                {i > 0 ? <ChevronRight className="h-3 w-3" aria-hidden /> : null}
                <span className={i === all.length - 1 ? "text-foreground" : ""}>{seg}</span>
              </span>
            ))}
            <span className="flex-1" />
            {previewable && tab.status === "ready" && !tab.binary ? (
              <Tabs value={mode} onValueChange={(v) => setModes((m) => ({ ...m, [tab.path]: v as "preview" | "source" }))}>
                <TabsList variant="underline" aria-label="View">
                  <TabsTrigger value="preview">{lang === "csv" ? "Table" : "Preview"}</TabsTrigger>
                  <TabsTrigger value="source">Source</TabsTrigger>
                </TabsList>
              </Tabs>
            ) : null}
            <Button
              size="sm"
              variant="ghost"
              className="h-6 gap-1 px-2 text-xs"
              disabled={!isDirty(tab)}
              onClick={() => void files.save(tab.path)}
              title="Save (Ctrl/Cmd-S)"
            >
              <Save className="h-3.5 w-3.5" /> Save
            </Button>
          </div>
          <div className="relative min-h-0 flex-1">
            {tab.status === "loading" ? (
              <p className="p-4 text-sm text-muted-foreground">Loading {tab.path}…</p>
            ) : tab.status === "error" ? (
              <div role="alert" className="p-4 text-sm text-destructive">
                {tab.error}
                <Button size="sm" variant="outline" className="ml-3" onClick={() => files.open(tab.path)}>
                  Retry
                </Button>
              </div>
            ) : tab.binary ? (
              <p className="p-4 text-sm text-muted-foreground">This is a binary file ({tab.path}); it cannot be edited here.</p>
            ) : previewable && mode === "preview" ? (
              <div className="absolute inset-0">
                {lang === "csv" ? <CsvPreviewTable text={tab.text} /> : <MarkdownPreview text={tab.text} />}
              </div>
            ) : (
              // Monaco sizes to its parent's height, which a flex item does not give a percentage: fill an absolute box.
              <div className="absolute inset-0">
                <MonacoEditor
                  // One model per path: switching tabs keeps each file's undo stack and cursor.
                  path={`dbt:///${tab.path}`}
                  language={languageFor(tab.path) === "csv" ? "plaintext" : languageFor(tab.path)}
                  value={tab.text}
                  onChange={(v) => files.edit(tab.path, v ?? "")}
                  onMount={onMount}
                  options={OPTIONS}
                />
              </div>
            )}
          </div>
        </>
      ) : (
        <div className="flex flex-1 items-center justify-center p-6 text-sm text-muted-foreground">
          Open a file from the explorer to start editing.
        </div>
      )}

      <AlertDialog open={files.conflict !== null} onOpenChange={(o) => !o && files.dismissConflict()}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{files.conflict ? baseName(files.conflict.path) : "File"} changed on the server</AlertDialogTitle>
            <AlertDialogDescription>
              Someone, or a Git pull, changed this file after you opened it. Keep your version and overwrite theirs, or
              load theirs and drop your unsaved edits.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Decide later</AlertDialogCancel>
            <Button variant="outline" onClick={() => files.conflict && void files.reloadFromServer(files.conflict.path)}>
              Load theirs
            </Button>
            <AlertDialogAction onClick={() => files.conflict && void files.save(files.conflict.path, { overwrite: true })}>
              Keep mine
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
});

function DiffPane({ ws, projectId, path }: { ws: string; projectId: string; path: string }) {
  const q = useDbtGitDiff(ws, projectId, { path }, { query: { retry: false } });
  if (q.isLoading) return <p className="p-4 text-sm text-muted-foreground">Loading changes…</p>;
  if (q.data?.status !== 200) {
    return (
      <div role="alert" className="p-4 text-sm text-destructive">
        The changes of {path} could not be loaded.
      </div>
    );
  }
  const d = q.data.data;
  return (
    <div className="relative min-h-0 flex-1" data-testid="dbt-diff">
      <div className="absolute inset-0">
      <MonacoDiffEditor
        original={d.old_text ?? ""}
        modified={d.new_text ?? ""}
        language={languageFor(path) === "csv" ? "plaintext" : languageFor(path)}
        originalModelPath={`dbt-diff:///old/${path}`}
        modifiedModelPath={`dbt-diff:///new/${path}`}
        options={{ ...OPTIONS, readOnly: true, renderSideBySide: true }}
      />
      </div>
    </div>
  );
}
