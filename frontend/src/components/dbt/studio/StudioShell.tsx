import { toast } from "sonner";
import { useCallback, useEffect, useRef, useState } from "react";
import { Group, Panel, Separator } from "react-resizable-panels";
import type { DbtProjectDto, DbtSessionDto } from "@/api/generated/model";
import type { DbtLineageNodeDto } from "@/api/generated/model";
import { resolveLineageFile } from "../lineageTarget";
import type { DefinitionTarget } from "../jinjaContext";
import { resolveDefinition } from "../manifestIndex";
import { parseCommandLine } from "../commandBar";
import { diagnosticsToMarkers, loadLintOnSave, saveLintOnSave } from "../lintMarkers";
import { shortcutFor, type StudioShortcut } from "../shortcuts";
import { ConsolePanel, type ConsoleTab } from "./ConsolePanel";
import { DeferControl } from "./DeferControl";
import { EditorArea, type EditorHandle } from "./EditorArea";
import { FileExplorer } from "./FileExplorer";
import { GitPanel } from "./GitPanel";
import { SessionWarning } from "./SessionWarning";
import { StatusBar } from "./StatusBar";
import { TryButton } from "./try/TryButton";
import { Toolbar } from "./Toolbar";
import { useManifestIndex } from "./useManifestIndex";
import { useStudioFiles } from "./useStudioFiles";
import { useStorageUser } from "./useStorageUser";
import { useStudioGit } from "./useStudioGit";
import { useStudioLint } from "./useStudioLint";
import { useStudioRuns } from "./useStudioRuns";
import { PHONE_VIEWPORT_PX, useIsNarrowViewport } from "@/lib/useIsNarrowViewport";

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
  // Below the lg breakpoint the file tree starts wider, so names are not cut; the gutter still resizes it.
  const narrow = useIsNarrowViewport(1024);
  // A phone stacks the explorer above the editor: side by side, 38% of 390px left the tree
  // ~120px and truncated every name (KI-439).
  const phone = useIsNarrowViewport(PHONE_VIEWPORT_PX);
  const branch = session.branch ?? session.git?.branch ?? "";
  const filesRef = useRef<ReturnType<typeof useStudioFiles> | null>(null);
  const git = useStudioGit(ws, projectId, () => filesRef.current?.reloadClean());
  const files = useStudioFiles(ws, projectId, branch);
  useEffect(() => {
    filesRef.current = files;
  });
  const runs = useStudioRuns(ws, projectId);
  const manifest = useManifestIndex(ws, projectId);
  const lintApi = useStudioLint(ws, projectId);
  const user = useStorageUser();
  const [lintOnSave, setLintOnSave] = useState(() => loadLintOnSave(user));
  const editor = useRef<EditorHandle>(null);
  const [consoleTab, setConsoleTab] = useState<ConsoleTab>("results");
  const [diffPath, setDiffPath] = useState<string | null>(null);

  const activePath = files.active;
  const activeText = files.activeTab?.text ?? "";

  const doPreview = useCallback(() => {
    if (!activePath?.toLowerCase().endsWith(".sql")) return;
    setConsoleTab("results");
    void runs.runPreview({ sql: activeText, selection: editor.current?.getSelection() ?? "" });
  }, [activePath, activeText, runs]);

  const doCompile = useCallback(() => {
    if (!activePath?.toLowerCase().endsWith(".sql")) return;
    setConsoleTab("compiled");
    void runs.runCompile({ sql: activeText });
  }, [activePath, activeText, runs]);

  // What a slow answer is checked against: Lint, Fix or Format of text the user has since changed must not land.
  const latest = useRef({ path: activePath, text: activeText });
  useEffect(() => {
    latest.current = { path: activePath, text: activeText };
  });
  const isSql = activePath?.toLowerCase().endsWith(".sql") ?? false;
  const lintReady = session.state === "ready";

  const showMarkers = useCallback(
    (path: string, text: string, diagnostics: Parameters<typeof diagnosticsToMarkers>[0]) =>
      editor.current?.setMarkers(path, diagnosticsToMarkers(diagnostics, text)),
    [],
  );

  const doLint = useCallback(async () => {
    if (!activePath || !isSql || !lintReady) return;
    const path = activePath;
    const text = activeText;
    setConsoleTab("problems");
    const ok = await lintApi.runLint(path, text);
    if (!ok) editor.current?.setMarkers(path, []);
  }, [activePath, activeText, isSql, lintReady, lintApi]);

  /** The editor's text changed under a slow request: say so instead of overwriting the user's typing. */
  const stillCurrent = (path: string, text: string) => latest.current.path === path && latest.current.text === text;

  const doFormat = useCallback(async () => {
    if (!activePath || !isSql || !lintReady || lintApi.running) return;
    const path = activePath;
    const text = activeText;
    const r = await lintApi.runFormat(path, text);
    if (r.kind === "error") return void toast.error(r.message);
    if (!stillCurrent(path, text)) return void toast.info("The file changed while it was being formatted, so nothing was replaced. Format again.");
    if (r.kind === "unchanged") return void toast.info("Already formatted.");
    editor.current?.replaceAll(r.formatted);
    editor.current?.setMarkers(path, []);
    toast.success("Formatted. Undo with Ctrl/Cmd-Z; the file is not saved yet.");
  }, [activePath, activeText, isSql, lintReady, lintApi]);

  const doFix = useCallback(async () => {
    if (!activePath || !isSql || !lintReady) return;
    const path = activePath;
    const text = activeText;
    setConsoleTab("problems");
    const r = await lintApi.runFix(path, text);
    if (r.kind === "error") return;
    if (!stillCurrent(path, text)) return void toast.info("The file changed while fixes were computed, so nothing was replaced. Fix again.");
    if (r.kind === "nothing") return void toast.info("Nothing to fix.");
    editor.current?.replaceAll(r.fixed);
    editor.current?.setMarkers(path, []);
    toast.success("Fixes applied. Undo with Ctrl/Cmd-Z; the file is not saved yet.");
  }, [activePath, activeText, isSql, lintReady, lintApi]);

  // Squiggles follow the list: they are cleared once the text moves on, never left on the wrong lines.
  const lintDone = lintApi.lint;
  useEffect(() => {
    if (lintDone.status !== "done") return;
    if (lintDone.text !== (latest.current.path === lintDone.path ? latest.current.text : lintDone.text)) return;
    showMarkers(lintDone.path, lintDone.text, lintDone.diagnostics);
  }, [lintDone, showMarkers]);
  useEffect(() => {
    if (lintDone.status === "done" && lintDone.path === activePath && lintDone.text !== activeText) {
      editor.current?.setMarkers(activePath, []);
    }
  }, [lintDone, activePath, activeText]);

  const doSave = useCallback(async () => {
    if (!activePath) return;
    const path = activePath;
    const text = activeText;
    const saved = await files.save(path);
    // Opt-in: lint the text that was just written, never on typing.
    if (saved && lintOnSave && isSql && lintReady && stillCurrent(path, text)) void doLint();
  }, [activePath, activeText, files, lintOnSave, isSql, lintReady, doLint]);

  const onShortcut = useCallback(
    (s: StudioShortcut) => {
      if (s === "save") void doSave();
      else if (s === "preview") doPreview();
      else if (s === "format") void doFormat();
      else doCompile();
    },
    [doSave, doPreview, doCompile, doFormat],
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
      <SessionWarning warning={session.warning} onRestart={onRestart} busy={restarting || runs.starting} />
      <Group orientation={phone ? "vertical" : "horizontal"} className="min-h-0 flex-1">
        <Panel defaultSize={phone ? "35%" : narrow ? "38%" : "24%"} minSize={phone ? "18%" : "16%"} maxSize={phone ? "55%" : "50%"}>
          <div className="flex h-full min-h-0 flex-col">
            <GitPanel git={git} summary={session.git ?? null} onOpenDiff={setDiffPath} activeDiff={diffPath} />
            <div className="min-h-0 flex-1 overflow-auto border-t">
              <FileExplorer files={files} onOpen={openFile} />
            </div>
          </div>
        </Panel>
        <Separator className={phone ? `h-1.5 ${GUTTER}` : `w-1.5 ${GUTTER}`} />
        <Panel defaultSize={phone ? "65%" : narrow ? "62%" : "76%"} minSize={phone ? "40%" : "30%"}>
          <div className="flex h-full min-h-0 flex-col">
            <Toolbar
              activePath={activePath}
              previewing={runs.preview.status === "running"}
              compiling={runs.compiled.status === "running"}
              onPreview={doPreview}
              onCompile={doCompile}
              onBuild={(c, s) => void quick(c, s)}
              onCommandLine={commandLine}
              lintReady={lintReady}
              lintBusy={lintApi.running}
              lintOnSave={lintOnSave}
              onLint={() => void doLint()}
              onFix={() => void doFix()}
              onFormat={() => void doFormat()}
              extra={
                <>
                  <DeferControl ws={ws} projectId={projectId} session={session} />
                  <TryButton ws={ws} projectId={projectId} project={project} branch={branch} files={files} git={git} onStarted={() => setConsoleTab("try")} />
                </>
              }
              onLintOnSave={(on) => {
                setLintOnSave(on);
                saveLintOnSave(user, on);
              }}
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
                  activeText={activeText}
                  lint={lintApi.lint}
                  onGoTo={(line, column) => editor.current?.reveal(line, column)}
                  onOpenNode={openNode}
                  tryRun={project?.try_environment_id ? { envId: project.try_environment_id, branch } : null}
                />
              </Panel>
            </Group>
          </div>
        </Panel>
      </Group>
      <StatusBar
        ws={ws}
        projectId={projectId}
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

