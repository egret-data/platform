import { toast } from "sonner";
import { useCallback, useEffect, useRef, useState } from "react";
import { Group, Panel, Separator } from "react-resizable-panels";
import type { DbtProjectDto, DbtSessionDto } from "@/api/generated/model";
import type { DbtLineageNodeDto } from "@/api/generated/model";
import { resolveLineageFile } from "../lineageTarget";
import type { DefinitionTarget } from "../jinjaContext";
import { resolveDefinition } from "../manifestIndex";
import { parseCommandLine } from "../commandBar";
import { shortcutFor, type StudioShortcut } from "../shortcuts";
import { ConsolePanel, type ConsoleTab } from "./ConsolePanel";
import { EditorArea, type EditorHandle } from "./EditorArea";
import { FileExplorer } from "./FileExplorer";
import { GitPanel } from "./GitPanel";
import { StatusBar } from "./StatusBar";
import { Toolbar } from "./Toolbar";
import { useManifestIndex } from "./useManifestIndex";
import { useStudioFiles } from "./useStudioFiles";
import { useStudioGit } from "./useStudioGit";
import { useStudioRuns } from "./useStudioRuns";

const GUTTER = "bg-border transition-colors hover:bg-primary/60 active:bg-primary";

/**
 * The Studio once its session is `ready`: panes, toolbar, shortcuts and status bar.
 * Keyed by branch: a checkout starts from a clean slate (no tabs from the old
 * branch, no stale preview or compiled SQL).
 */
export function StudioShell(props: StudioShellProps) {
  const branch = props.session.branch ?? props.session.git?.branch ?? "";
  return <StudioShellBody key={branch} {...props} />;
}

type StudioShellProps = {
  ws: string;
  projectId: string;
  session: DbtSessionDto;
  project: DbtProjectDto | null;
  engineName: string | null;
  onRestart: () => void;
  restarting: boolean;
};

function StudioShellBody({
  ws,
  projectId,
  session,
  project,
  engineName,
  onRestart,
  restarting,
}: {
  ws: string;
  projectId: string;
  session: DbtSessionDto;
  project: DbtProjectDto | null;
  engineName: string | null;
  onRestart: () => void;
  restarting: boolean;
}) {
  const branch = session.branch ?? session.git?.branch ?? "";
  const filesRef = useRef<ReturnType<typeof useStudioFiles> | null>(null);
  const git = useStudioGit(ws, projectId, () => filesRef.current?.reloadClean());
  const files = useStudioFiles(ws, projectId, branch);
  useEffect(() => {
    filesRef.current = files;
  });
  const runs = useStudioRuns(ws, projectId);
  const manifest = useManifestIndex(ws, projectId);
  const editor = useRef<EditorHandle>(null);
  const [consoleTab, setConsoleTab] = useState<ConsoleTab>("results");
  const [diffPath, setDiffPath] = useState<string | null>(null);

  const activePath = files.active;
  const activeText = files.activeTab?.text ?? "";

  const doPreview = useCallback(() => {
    if (!activePath?.toLowerCase().endsWith(".sql")) return;
    setConsoleTab("results");
    void runs.runPreview({ path: activePath, sql: activeText, selection: editor.current?.getSelection() ?? "" });
  }, [activePath, activeText, runs]);

  const doCompile = useCallback(() => {
    if (!activePath?.toLowerCase().endsWith(".sql")) return;
    setConsoleTab("compiled");
    void runs.runCompile({ path: activePath, sql: activeText });
  }, [activePath, activeText, runs]);

  const doSave = useCallback(() => {
    if (activePath) void files.save(activePath);
  }, [activePath, files]);

  const onShortcut = useCallback(
    (s: StudioShortcut) => {
      if (s === "save") doSave();
      else if (s === "preview") doPreview();
      else doCompile();
    },
    [doSave, doPreview, doCompile],
  );

  // Outside the editor (a button focused, the tree) the same shortcuts apply.
  // The editor's own commands run first and mark the event handled.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      const s = shortcutFor(e);
      if (!s) return;
      e.preventDefault();
      onShortcut(s);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onShortcut]);

  const openFile = useCallback(
    (path: string) => {
      setDiffPath(null);
      files.open(path);
    },
    [files],
  );

  const openNode = useCallback(
    (node: DbtLineageNodeDto) => {
      const path = resolveLineageFile(node, files.paths);
      if (path) openFile(path);
      else toast.info(`${node.name} has no file in this repository to open.`);
    },
    [files.paths, openFile],
  );

  const openDefinition = useCallback(
    (target: DefinitionTarget) => {
      const r = resolveDefinition(manifest, target, files.paths);
      if (r.ok) openFile(r.path);
      else toast.info(r.message);
    },
    [manifest, files.paths, openFile],
  );

  const commandLine = useCallback(
    async (line: string): Promise<string | null> => {
      const parsed = parseCommandLine(line);
      if (!parsed.ok) return parsed.error;
      const ok = await runs.start(parsed.request);
      if (ok) setConsoleTab("commands");
      return ok ? null : "The command could not be started.";
    },
    [runs],
  );

  const quick = useCallback(
    async (command: Parameters<typeof runs.start>[0]["command"], select?: string) => {
      const ok = await runs.start({ command, select: select ?? null });
      if (ok) setConsoleTab("commands");
    },
    [runs],
  );

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden rounded-md border bg-background" data-testid="dbt-studio">
      <Group orientation="horizontal" className="min-h-0 flex-1">
        <Panel defaultSize="24%" minSize="16%" maxSize="45%">
          <div className="flex h-full min-h-0 flex-col">
            <GitPanel git={git} summary={session.git ?? null} onOpenDiff={setDiffPath} activeDiff={diffPath} />
            <div className="min-h-0 flex-1 overflow-auto border-t">
              <FileExplorer files={files} onOpen={openFile} />
            </div>
          </div>
        </Panel>
        <Separator className={`w-1.5 ${GUTTER}`} />
        <Panel defaultSize="76%" minSize="30%">
          <div className="flex h-full min-h-0 flex-col">
            <Toolbar
              activePath={activePath}
              previewing={runs.preview.status === "running"}
              compiling={runs.compiled.status === "running"}
              onPreview={doPreview}
              onCompile={doCompile}
              onBuild={(c, s) => void quick(c, s)}
              onCommandLine={commandLine}
            />
            <Group orientation="vertical" className="min-h-0 flex-1">
              <Panel defaultSize="60%" minSize="20%">
                <EditorArea
                  ref={editor}
                  ws={ws}
                  projectId={projectId}
                  files={files}
                  diffPath={diffPath}
                  onCloseDiff={() => setDiffPath(null)}
                  onShortcut={onShortcut}
                  onDefinition={openDefinition}
                />
              </Panel>
              <Separator className={`h-1.5 ${GUTTER}`} />
              <Panel defaultSize="40%" minSize="15%">
                <ConsolePanel
                  ws={ws}
                  projectId={projectId}
                  runs={runs}
                  tab={consoleTab}
                  onTab={setConsoleTab}
                  activePath={activePath}
                  onOpenNode={openNode}
                />
              </Panel>
            </Group>
          </div>
        </Panel>
      </Group>
      <StatusBar
        session={session}
        project={project}
        engineName={engineName}
        busy={restarting || runs.starting}
        onRestart={onRestart}
        onDeps={() => void quick("deps")}
        onClean={() => void quick("clean")}
      />
    </div>
  );
}

