import { useId, useState, type ReactNode } from "react";
import { AlignLeft, ChevronDown, FileCode2, Hammer, ListChecks, Play, Wrench } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSub, DropdownMenuSubContent,
  DropdownMenuSubTrigger, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { DbtCommand } from "@/api/generated/model";
import { useStorageUser } from "./useStorageUser";
import { loadHistory, parseCommandLine } from "../commandBar";
import { isModelPath, selectorFor, type BuildScope } from "../modelRef";

const BUILD_COMMANDS: { command: DbtCommand; label: string }[] = [
  { command: "build", label: "Build" },
  { command: "run", label: "Run" },
  { command: "test", label: "Test" },
];

const SCOPES: { scope: BuildScope; label: string; needsModel: boolean }[] = [
  { scope: "this", label: "This model", needsModel: true },
  { scope: "upstream", label: "+ Upstream (+model)", needsModel: true },
  { scope: "downstream", label: "+ Downstream (model+)", needsModel: true },
  { scope: "all", label: "All models", needsModel: false },
];

const hasSqlFile = (p: string | null) => p !== null && p.toLowerCase().endsWith(".sql");

export function Toolbar({
  activePath,
  previewing,
  compiling,
  onPreview,
  onCompile,
  onBuild,
  onCommandLine,
  lintReady,
  lintBusy,
  lintOnSave,
  onLint,
  onFix,
  onFormat,
  onLintOnSave,
  extra,
}: {
  activePath: string | null;
  previewing: boolean;
  compiling: boolean;
  onPreview: () => void;
  onCompile: () => void;
  onBuild: (command: DbtCommand, select: string | undefined) => void;
  /** Resolves to an error message, or null when the command started. */
  onCommandLine: (line: string) => Promise<string | null>;
  /** The session is ready: Lint, Fix and Format call it. */
  lintReady: boolean;
  lintBusy: boolean;
  lintOnSave: boolean;
  onLint: () => void;
  onFix: () => void;
  onFormat: () => void;
  onLintOnSave: (on: boolean) => void;
  /** More controls after Build (the Defer menu). */
  extra?: ReactNode;
}) {
  const lintOk = hasSqlFile(activePath) && lintReady && !lintBusy;
  const lintTitle = (what: string, keys = "") =>
    !hasSqlFile(activePath) ? "Open a .sql file first" : !lintReady ? "The session is not ready yet" : what + keys;
  const hasSql = activePath !== null && activePath.toLowerCase().endsWith(".sql");
  const hasModel = activePath !== null && isModelPath(activePath);
  const user = useStorageUser();
  const [line, setLine] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [history, setHistory] = useState<string[]>(() => loadHistory(user));
  const listId = useId();
  const lintOnSaveId = useId();

  const submit = async () => {
    const text = line.trim();
    if (!text) return;
    const parsed = parseCommandLine(text);
    if (!parsed.ok) return setError(parsed.error);
    const err = await onCommandLine(text);
    setError(err);
    if (!err) {
      setLine("");
      setHistory(loadHistory(user));
    }
  };

  return (
    <div className="shrink-0 border-b px-2 py-1.5">
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" className="h-8" onClick={onPreview} disabled={!hasSql || previewing} title={hasSql ? "Preview (Ctrl/Cmd-Enter). Select SQL to preview only that." : "Open a .sql file to preview it"}>
          <Play className="mr-1 h-4 w-4" /> {previewing ? "Running…" : "Preview"}
        </Button>
        <Button size="sm" variant="outline" className="h-8" onClick={onCompile} disabled={!hasSql || compiling} title={hasSql ? "Compile (Ctrl/Cmd-Shift-Enter)" : "Open a .sql file to compile it"}>
          <FileCode2 className="mr-1 h-4 w-4" /> Compile
        </Button>
        <Button size="sm" variant="outline" className="h-8" onClick={onFormat} disabled={!lintOk} title={lintTitle("Format this file with the project's SQL style", " (Shift-Alt-F). Undo with Ctrl/Cmd-Z.")}>
          <AlignLeft className="mr-1 h-4 w-4" /> Format
        </Button>
        <Button size="sm" variant="outline" className="h-8" onClick={onLint} disabled={!lintOk} title={lintTitle("Check this file for style problems")}>
          <ListChecks className="mr-1 h-4 w-4" /> Lint
        </Button>
        <Button size="sm" variant="outline" className="h-8" onClick={onFix} disabled={!lintOk} title={lintTitle("Apply the automatic fixes to this file", ". Undo with Ctrl/Cmd-Z.")}>
          <Wrench className="mr-1 h-4 w-4" /> Fix
        </Button>
        <div className="flex items-center gap-1.5 text-xs text-muted-foreground" title="Check the file for problems each time you save it">
          <Checkbox id={lintOnSaveId} checked={lintOnSave} onCheckedChange={(c) => onLintOnSave(c === true)} />
          <label htmlFor={lintOnSaveId}>Lint on save</label>
        </div>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button size="sm" variant="outline" className="h-8">
              <Hammer className="mr-1 h-4 w-4" /> Build <ChevronDown className="ml-1 h-3.5 w-3.5" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start">
            {BUILD_COMMANDS.map((c) => (
              <DropdownMenuSub key={c.command}>
                <DropdownMenuSubTrigger>{c.label}</DropdownMenuSubTrigger>
                <DropdownMenuSubContent>
                  {SCOPES.map((s) => (
                    <DropdownMenuItem
                      key={s.scope}
                      disabled={s.needsModel && !hasModel}
                      title={s.needsModel && !hasModel ? "Open a model under models/ first" : undefined}
                      onSelect={() => onBuild(c.command, selectorFor(s.scope, activePath))}
                    >
                      {s.label}
                    </DropdownMenuItem>
                  ))}
                </DropdownMenuSubContent>
              </DropdownMenuSub>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
        {extra}

        <form
          className="flex min-w-[14rem] flex-1 items-center gap-1"
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
        >
          <span className="font-mono text-xs text-muted-foreground" aria-hidden>
            $
          </span>
          <Input
            aria-label="dbt command"
            list={listId}
            value={line}
            onChange={(e) => {
              setLine(e.target.value);
              setError(null);
            }}
            placeholder="dbt build --select my_model+"
            className="h-8 flex-1 font-mono text-xs"
            autoComplete="off"
            spellCheck={false}
          />
          <datalist id={listId}>
            {history.map((h) => (
              <option key={h} value={h} />
            ))}
          </datalist>
          <Button type="submit" size="sm" variant="outline" className="h-8" disabled={line.trim() === ""}>
            Run
          </Button>
        </form>
      </div>
      {error ? (
        <p role="alert" className="mt-1 text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}
