import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import { Ban, RotateCcw } from "lucide-react";
import MonacoEditor from "@/components/monaco/MonacoEditor";
import { ResultsGrid } from "@/components/sqllab/ResultsGrid";
import type { ResultsPage } from "@/api/sqllab";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { ScrollCue, useHorizontalOverflow } from "@/components/ui/scroll-cue";
import { useDbtListEnvironments, useDbtManifestLineage } from "@/api/generated/dbt/dbt";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import type { DbtInvocationDto, DbtInvocationStatus, DbtLineageNodeDto } from "@/api/generated/model";
import { toProblems } from "../lintMarkers";
import { modelNameFromPath } from "../modelRef";
import { MAX_LIMIT, type StudioRuns } from "./useStudioRuns";
import { LogViewer } from "./LogViewer";
import { UpstreamNotBuilt } from "./UpstreamNotBuilt";
import { durationText } from "./durationText";
import { TryPanel } from "./try/TryPanel";
import type { LintState } from "./useStudioLint";

/** The graph is its own chunk: xyflow and dagre load when the Lineage tab opens. */
const LineageGraph = lazy(() => import("./LineageGraph"));

export type ConsoleTab = "results" | "compiled" | "lineage" | "commands" | "problems" | "try";

const STATUS_TONE_OF: Record<DbtInvocationStatus, StatusTone> = {
  queued: "neutral",
  running: "primary",
  success: "success",
  error: "destructive",
  cancelled: "inactive",
};

export function ConsolePanel({
  ws,
  projectId,
  runs,
  tab,
  onTab,
  activePath,
  activeText,
  lint,
  onGoTo,
  onOpenNode,
  tryRun,
}: {
  ws: string;
  projectId: string;
  runs: StudioRuns;
  tab: ConsoleTab;
  onTab: (t: ConsoleTab) => void;
  activePath: string | null;
  /** The editor's text now: a lint of an older text is flagged, not shown as current. */
  activeText: string;
  lint: LintState;
  /** A Problems row was clicked: 1-based line and column. */
  onGoTo: (line: number, column: number) => void;
  onOpenNode: (node: DbtLineageNodeDto) => void;
  /** The branch and the environment a try of it runs on; without it there is no tab. */
  tryRun?: { envId: string; branch: string } | null;
}) {
  const count = lint.status === "done" && lint.path === activePath && lint.text === activeText ? lint.diagnostics.length : 0;
  // FE-PAGE-10: an underline strip scrolls sideways with a shade on the clipped edge, so at
  // 390px the tabs past Lineage (Problems, Commands) are visibly reachable (KI-439).
  const { setScroller, start, end } = useHorizontalOverflow<HTMLDivElement>();
  return (
    <Tabs value={tab} onValueChange={(v) => onTab(v as ConsoleTab)} className="flex h-full min-h-0 flex-col" data-testid="dbt-console">
      <div className="relative shrink-0">
        <TabsList ref={setScroller} variant="underline" aria-label="Console" className="shrink-0">
          <TabsTrigger value="results">Results</TabsTrigger>
          <TabsTrigger value="compiled">Compiled code</TabsTrigger>
          <TabsTrigger value="lineage">Lineage</TabsTrigger>
          <TabsTrigger value="problems">
            Problems
            {count > 0 ? (
              <span className="ml-1.5 rounded-full bg-muted px-1.5 text-xs tabular-nums" aria-label={`${count} problem${count === 1 ? "" : "s"}`}>
                {count}
              </span>
            ) : null}
          </TabsTrigger>
          {tryRun ? <TabsTrigger value="try">Try run</TabsTrigger> : null}
          <TabsTrigger value="commands">
            Commands
            {runs.anyRunning ? <span className="ml-1.5 h-2 w-2 animate-pulse rounded-full bg-primary" aria-label="A command is running" /> : null}
          </TabsTrigger>
        </TabsList>
        <ScrollCue start={start} end={end} />
      </div>
      <TabsContent value="results" className="mt-0 min-h-0 flex-1 overflow-hidden">
        <ResultsTab runs={runs} />
      </TabsContent>
      <TabsContent value="compiled" className="relative mt-0 min-h-0 flex-1 overflow-hidden">
        <CompiledTab runs={runs} />
      </TabsContent>
      <TabsContent value="lineage" className="mt-0 min-h-0 flex-1 overflow-hidden">
        {tab === "lineage" ? <LineageTab ws={ws} projectId={projectId} activePath={activePath} onOpenNode={onOpenNode} /> : null}
      </TabsContent>
      <TabsContent value="problems" className="mt-0 min-h-0 flex-1 overflow-hidden">
        <ProblemsTab lint={lint} activePath={activePath} activeText={activeText} onGoTo={onGoTo} />
      </TabsContent>
      {tryRun ? (
        <TabsContent value="try" className="mt-0 min-h-0 flex-1 overflow-auto">
          <TryPanel ws={ws} projectId={projectId} envId={tryRun.envId} branch={tryRun.branch} />
        </TabsContent>
      ) : null}
      <TabsContent value="commands" className="mt-0 min-h-0 flex-1 overflow-hidden">
        <CommandsTab ws={ws} projectId={projectId} runs={runs} />
      </TabsContent>
    </Tabs>
  );
}

function ProblemsTab({
  lint,
  activePath,
  activeText,
  onGoTo,
}: {
  lint: LintState;
  activePath: string | null;
  activeText: string;
  onGoTo: (line: number, column: number) => void;
}) {
  const note = (text: string) => <p className="p-4 text-sm text-muted-foreground">{text}</p>;
  if (activePath === null || !activePath.toLowerCase().endsWith(".sql")) return note("Open a .sql file and choose Lint to check it.");
  if (lint.status === "idle" || lint.path !== activePath) return note("No lint results for this file yet. Choose Lint to check it.");
  if (lint.status === "running") return <p role="status" className="p-4 text-sm text-muted-foreground">Linting {lint.path}…</p>;
  if (lint.status === "error") {
    return (
      <p role="alert" className="p-4 text-sm text-destructive">
        {lint.message}
      </p>
    );
  }
  if (lint.fixed) return note("Fixes applied. Choose Lint to see what is left.");
  const stale = lint.text !== activeText;
  const problems = toProblems(lint.diagnostics, lint.text);
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="dbt-problems">
      <p role="status" className="shrink-0 border-b px-3 py-1 text-xs text-muted-foreground">
        {stale
          ? "You edited this file after linting, so the positions may have moved. Choose Lint again."
          : problems.length === 0
            ? "No problems found."
            : `${problems.length} problem${problems.length === 1 ? "" : "s"}`}
      </p>
      {problems.length > 0 ? (
        <ul aria-label="Problems" className="min-h-0 flex-1 overflow-auto text-sm">
          {problems.map((p, i) => (
            <li key={i}>
              <button
                type="button"
                disabled={stale}
                onClick={() => onGoTo(p.line, p.column)}
                className="flex w-full items-baseline gap-3 px-3 py-1 text-left hover:bg-accent disabled:cursor-default disabled:opacity-60 disabled:hover:bg-transparent"
              >
                <span className="shrink-0 font-mono text-xs text-muted-foreground">{p.rule}</span>
                <span className="min-w-0 flex-1">{p.message}</span>
                <span className="shrink-0 font-mono text-xs tabular-nums text-muted-foreground">
                  {p.line}:{p.column}
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function ResultsTab({ runs }: { runs: StudioRuns }) {
  const r = runs.preview;
  const [draft, setDraft] = useState(String(runs.limit));
  const page = useMemo<ResultsPage | null>(
    () =>
      r.status === "done"
        ? {
            columns: r.data.columns,
            rows: r.data.rows as unknown[][],
            page: 1,
            page_size: Math.max(r.data.rows.length, 1),
            row_count: r.data.row_count,
            truncated: r.data.truncated,
          }
        : null,
    [r],
  );
  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b px-3 py-1 text-xs text-muted-foreground">
        <label htmlFor="dbt-limit">Row limit</label>
        <Input
          id="dbt-limit"
          type="number"
          min={1}
          max={MAX_LIMIT}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onBlur={() => {
            runs.setLimit(Number(draft));
            setDraft(String(Math.min(MAX_LIMIT, Math.max(1, Math.trunc(Number(draft)) || runs.limit))));
          }}
          className="h-6 w-20 px-1.5 text-xs"
        />
        <span>max {MAX_LIMIT.toLocaleString()}</span>
        {r.status === "done" ? (
          <span className="ml-auto" role="status">
            {r.data.row_count.toLocaleString()} row{r.data.row_count === 1 ? "" : "s"} · {r.data.elapsed_ms} ms
            {r.data.truncated ? ` · limited to ${runs.limit.toLocaleString()}` : ""}
          </span>
        ) : null}
      </div>
      <div className="min-h-0 flex-1 overflow-auto">
        {r.status === "idle" ? (
          <p className="p-4 text-sm text-muted-foreground">
            Run Preview (Ctrl/Cmd-Enter) to see the rows this model returns. Select part of the SQL to preview just that.
          </p>
        ) : r.status === "error" && r.kind === "upstream_not_built" && r.missing ? (
          <UpstreamNotBuilt runs={runs} missing={r.missing} buildSelect={r.buildSelect ?? r.missing.map((m) => `+${m}`).join(" ")} />
        ) : (
          <ResultsGrid
            page={page}
            csvHref={null}
            truncated={r.status === "done" ? r.data.truncated : false}
            loading={r.status === "running"}
            error={r.status === "error" ? r.message : null}
            errorTitle="Preview failed"
          />
        )}
      </div>
    </div>
  );
}

function CompiledTab({ runs }: { runs: StudioRuns }) {
  // The latest of the two sources the user asked for: Compile's own answer, or the SQL a Preview ran.
  const sql =
    runs.compiled.status === "done"
      ? runs.compiled.data.compiled_sql
      : runs.preview.status === "done"
        ? runs.preview.data.compiled_sql
        : null;
  if (runs.compiled.status === "running") return <p className="p-4 text-sm text-muted-foreground">Compiling…</p>;
  if (runs.compiled.status === "error") {
    return (
      <div role="alert" className="p-4 text-sm text-destructive">
        {runs.compiled.message}
      </div>
    );
  }
  if (sql === null) {
    return <p className="p-4 text-sm text-muted-foreground">Compile (Ctrl/Cmd-Shift-Enter) to see the SQL the engine receives.</p>;
  }
  return (
    // Monaco sizes to its parent's height: a flex item has none a percentage can use, so fill an absolute box.
    <div className="absolute inset-0">
      <MonacoEditor
        path="dbt-compiled:///compiled.sql"
        language="sql"
        value={sql}
        options={{ readOnly: true, minimap: { enabled: false }, fontSize: 13, scrollBeyondLastLine: false, automaticLayout: true }}
      />
    </div>
  );
}

function LineageTab({
  ws, projectId, activePath, onOpenNode,
}: {
  ws: string;
  projectId: string;
  activePath: string | null;
  onOpenNode: (node: DbtLineageNodeDto) => void;
}) {
  const name = activePath ? modelNameFromPath(activePath) : null;
  // `2+model+2`: two levels each way, the Studio's neighbourhood (spec §7).
  const select = name ? `2+${name}+2` : undefined;
  const q = useDbtManifestLineage(ws, projectId, select ? { select } : undefined, { query: { enabled: name !== null, retry: false } });
  if (!name) return <p className="p-4 text-sm text-muted-foreground">Open a model to see what it depends on and what depends on it.</p>;
  if (q.isLoading) return <p className="p-4 text-sm text-muted-foreground">Loading lineage…</p>;
  if (q.data?.status !== 200) {
    return (
      <div role="alert" className="p-4 text-sm text-destructive">
        The lineage could not be loaded. Run Compile or Parse so the project has a manifest.
      </div>
    );
  }
  const data = q.data.data;
  const focus = data.nodes.find((n) => n.name === name && n.resource_type === "model")?.unique_id ?? null;
  return (
    <div className="flex h-full min-h-0 flex-col">
      {data.stale ? (
        <p role="status" className="shrink-0 border-b bg-highlight/15 px-3 py-1 text-xs">
          This graph is from an older parse. Compile to refresh it.
        </p>
      ) : null}
      <div className="relative min-h-0 flex-1">
        {data.nodes.length === 0 ? (
          <p className="p-4 text-sm text-muted-foreground">{name} is not in the manifest yet.</p>
        ) : (
          <Suspense fallback={<p className="p-4 text-sm text-muted-foreground">Loading graph…</p>}>
            <LineageGraph data={data} focusId={focus} onOpen={onOpenNode} />
          </Suspense>
        )}
      </div>
    </div>
  );
}

function CommandsTab({ ws, projectId, runs }: { ws: string; projectId: string; runs: StudioRuns }) {
  const sel = runs.selectedRow;
  return (
    <div className="flex h-full min-h-0 flex-col md:flex-row">
      <ul aria-label="Command history" className="max-h-28 shrink-0 overflow-y-auto border-b md:max-h-none md:w-64 md:border-b-0 md:border-r">
        {runs.invocations.length === 0 ? (
          <li className="p-3 text-sm text-muted-foreground">No commands yet. Run one from Build or the command bar.</li>
        ) : (
          runs.invocations.map((i) => (
            <li key={i.id}>
              <button
                type="button"
                onClick={() => runs.select(i.id)}
                aria-current={runs.selected === i.id ? "true" : undefined}
                className={"flex w-full flex-col gap-0.5 px-3 py-1.5 text-left text-xs hover:bg-accent " + (runs.selected === i.id ? "bg-accent" : "")}
              >
                <span className="truncate font-mono">{commandText(i)}</span>
                <span className="flex items-center gap-2 text-muted-foreground">
                  <StatusBadge tone={STATUS_TONE_OF[i.status]}>{i.status}</StatusBadge>
                  <span>{durationText(i.started_at, i.finished_at)}</span>
                </span>
                {i.status === "error" && i.error ? <span className="line-clamp-3 break-words text-destructive" title={i.error} data-testid="dbt-invocation-error-row">{i.error}</span> : null}
              </button>
            </li>
          ))
        )}
      </ul>
      <div className="min-h-0 min-w-0 flex-1">
        {sel ? (
          <InvocationView ws={ws} projectId={projectId} runs={runs} inv={sel} />
        ) : (
          <p className="p-4 text-sm text-muted-foreground">Select a command to see its log and results.</p>
        )}
      </div>
    </div>
  );
}

const commandText = (i: DbtInvocationDto) => (i.argv.length ? i.argv.join(" ") : i.kind);

function InvocationView({ ws, projectId, runs, inv }: { ws: string; projectId: string; runs: StudioRuns; inv: DbtInvocationDto }) {
  const running = inv.status === "running" || inv.status === "queued";
  const [filter, setFilter] = useState("");
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!running) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [running]);

  // `deferred_to` is an environment id; the name needs the environment list (`dbt:environment:read`).
  const canListEnvs = useWorkspacePermission()("dbt:environment:read");
  const envs = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: canListEnvs && !!inv.deferred_to } });
  const deferName = inv.deferred_to && envs.data?.status === 200 ? envs.data.data.find((e) => e.id === inv.deferred_to)?.name : undefined;

  const q = filter.trim().toLowerCase();
  const results = (runs.selectedDetail?.id === inv.id ? runs.selectedDetail.results : []).filter(
    (r) => !q || r.name.toLowerCase().includes(q) || r.status.toLowerCase().includes(q),
  );

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b px-3 py-1.5 text-xs">
        <StatusBadge tone={STATUS_TONE_OF[inv.status]}>{inv.status}</StatusBadge>
        <span className="font-mono">{commandText(inv)}</span>
        <span className="text-muted-foreground">{durationText(inv.started_at, inv.finished_at, now)}</span>
        {inv.deferred_to ? (
          <span className="text-muted-foreground" data-testid="dbt-invocation-deferred">deferred to {deferName ?? "another environment"}</span>
        ) : null}
        {inv.summary ? (
          <span className="text-muted-foreground">
            {inv.summary.success} ok · {inv.summary.error} error · {inv.summary.skipped} skipped
            {inv.summary.warn ? ` · ${inv.summary.warn} warn` : ""}
          </span>
        ) : null}
        <span className="flex-1" />
        <Input
          aria-label="Filter nodes and log"
          placeholder="Filter by node or text"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          className="h-7 w-44 text-xs"
        />
        {running ? (
          <Button size="sm" variant="outline" className="h-7" onClick={() => void runs.cancel(inv.id)}>
            <Ban className="mr-1 h-3.5 w-3.5" /> Cancel
          </Button>
        ) : (
          <Button size="sm" variant="outline" className="h-7" disabled={inv.kind !== "command"} onClick={() => void runs.rerun(inv)} title={inv.kind !== "command" ? "Only commands can be re-run here" : undefined}>
            <RotateCcw className="mr-1 h-3.5 w-3.5" /> Re-run
          </Button>
        )}
      </div>
      {inv.status === "error" && inv.error ? (
        // Why the run ended, from the server. The log below stays as it is.
        <p role="alert" data-testid="dbt-invocation-error" className="shrink-0 border-b bg-destructive/10 px-3 py-1 text-xs text-destructive">
          {inv.error}
        </p>
      ) : null}
      {results.length > 0 ? (
        <ul aria-label="Node results" className="max-h-32 shrink-0 overflow-y-auto border-b text-xs">
          {results.map((r) => (
            <li key={r.unique_id} className="flex items-center gap-2 px-3 py-0.5">
              <StatusBadge tone={r.status === "success" || r.status === "pass" ? "success" : r.status === "error" || r.status === "fail" ? "destructive" : "neutral"}>
                {r.status}
              </StatusBadge>
              <span className="font-mono">{r.name}</span>
              <span className="text-muted-foreground">{r.execution_time_s.toFixed(1)}s</span>
              {r.message ? <span className="truncate text-muted-foreground">{r.message}</span> : null}
            </li>
          ))}
        </ul>
      ) : null}
      <LogViewer ws={ws} projectId={projectId} invocationId={inv.id} running={running} filter={filter} />
    </div>
  );
}
