import { useEffect, useId, useMemo, useRef } from "react";
import type { Monaco } from "@monaco-editor/react";
import { Link, useSearchParams } from "react-router-dom";
import { History, RotateCw } from "lucide-react";
import { useWorkflowListFlowVersions } from "@/api/generated/workflow/workflow";
import type { FlowVersionDto } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { EmptyState } from "@/components/explore/EmptyState";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import Editor from "@/components/monaco/MonacoEditor";
import { RevisionDiff, type DiffSide } from "@/components/workflows/RevisionDiff";
import { versionSourceOf } from "@/components/workflows/draftState";
import { useIsDark } from "@/hooks/useIsDark";
import { workflowsKeys } from "@/routes/workflows/queryKeys";

/** `?compare=` value naming the saved draft rather than a version. */
export const COMPARE_DRAFT = "draft";
/** The compare picker's "no comparison" item; never written to the URL. */
const COMPARE_NONE = "none";

const errorMessage = (e: unknown, fallback: string) => (e instanceof Error && e.message ? e.message : fallback);
const parseVersion = (s: string | null): number | null => (s !== null && /^[1-9]\d*$/.test(s) ? Number(s) : null);

/**
 * The flow's Revisions tab (spec §3, §5.3): its versions, one version's YAML,
 * a diff of two versions or of a version against the saved draft, and
 * "Restore to draft".
 *
 * Kestra's `Revisions.vue` is the model for the interaction: a revision is
 * picked, a second one is picked to compare, the diff is Monaco's, the pair is
 * in the URL, and restoring asks first. The selected version (`?v=`) and the
 * comparison (`?compare=`, a version number or `draft`) are in the URL
 * (FE-PAGE-2), pushed so that Back walks them.
 *
 * **What "draft" means here.** The saved draft, `savedSource`: the text every
 * run, schedule, webhook and subflow call uses (the user's ruling,
 * 2026-10-10). The editor's unsaved edits are not part of a comparison; the
 * tab says so while there are some.
 *
 * Restore is the page's save path (`onRestore`), never a publish.
 */
export function FlowRevisions({
  ws,
  flowId,
  savedSource,
}: {
  ws: string;
  flowId: string;
  /** The saved draft's text. */
  savedSource: string;
}) {
  const query = useWorkflowListFlowVersions(ws, flowId, { query: { queryKey: workflowsKeys.versions(flowId) } });
  const versions = query.data?.status === 200 ? query.data.data : undefined;

  // Error first (FE-STATE-1): a failed read is never shown as "no versions".
  if (query.isError) {
    return (
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center gap-3">
          <span>The versions could not be loaded: {errorMessage(query.error, "the request failed")}. Try again.</span>
          <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
            <RotateCw aria-hidden />
            Retry
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  if (!versions) return <ListSkeleton cols={4} rows={4} />;
  if (versions.length === 0) {
    return (
      <EmptyState
        variant="dashed"
        icon={History}
        title="No versions yet"
        description="This flow has no versions. Legacy workflows are read-only, so none are created."
      />
    );
  }
  return (
    <RevisionsView
      flowId={flowId}
      versions={versions}
      savedSource={savedSource}
    />
  );
}

function RevisionsView({
  flowId,
  versions,
  savedSource,
}: {
  flowId: string;
  versions: FlowVersionDto[];
  savedSource: string;
}) {
  const [params, setParams] = useSearchParams();
  // Newest first, whatever order the server sent.
  const sorted = useMemo(() => [...versions].sort((a, b) => b.version - a.version), [versions]);
  const latest = sorted[0];
  const byNumber = (n: number | null) => (n === null ? undefined : sorted.find((v) => v.version === n));

  const vParam = params.get("v");
  const asked = byNumber(parseVersion(vParam));
  // No `?v=` selects the latest version; one that names no version says so and shows the latest.
  const selected = asked ?? latest;
  const missingV = vParam !== null && !asked ? vParam : null;

  const compareParam = params.get("compare");
  const compareVersion = compareParam === COMPARE_DRAFT ? undefined : byNumber(parseVersion(compareParam));
  const compareTarget: "draft" | FlowVersionDto | null =
    compareParam === COMPARE_DRAFT ? "draft" : compareVersion && compareVersion.version !== selected.version ? compareVersion : null;
  const missingCompare = compareParam !== null && compareTarget === null ? compareParam : null;

  /** The search string that selects version `n`, keeping a comparison that still makes sense. */
  const selectHref = (n: number) => {
    const next = new URLSearchParams(params);
    next.set("v", String(n));
    if (next.get("compare") === String(n)) next.delete("compare");
    return `?${next.toString()}`;
  };
  const setCompare = (value: string) => {
    const next = new URLSearchParams(params);
    next.set("v", String(selected.version));
    if (value === COMPARE_NONE) next.delete("compare");
    else next.set("compare", value);
    setParams(next);
  };

  // A version whose text equals the saved draft: content, never a timestamp (FE-STATE-4).

  const matchesDraft = (v: FlowVersionDto) => versionSourceOf(v) === savedSource;
  const selectedSource = versionSourceOf(selected);
  const compareId = useId();
  const reasonsId = useId();

  let viewer;
  if (selectedSource === undefined) {
    viewer = (
      <Alert>
        <AlertDescription>v{selected.version}'s text is unavailable: its snapshot carries no source.</AlertDescription>
      </Alert>
    );
  } else if (compareTarget !== null) {
    const other: DiffSide | undefined =
      compareTarget === "draft"
        ? { label: "Current draft", source: savedSource }
        : versionSourceOf(compareTarget) !== undefined
          ? { label: `v${compareTarget.version}`, source: versionSourceOf(compareTarget)! }
          : undefined;
    const mine: DiffSide = { label: `v${selected.version}`, source: selectedSource };
    // The older text on the left; the draft is newer than every version.
    const [left, right] =
      other === undefined
        ? [mine, mine]
        : compareTarget === "draft" || (compareTarget as FlowVersionDto).version > selected.version
          ? [mine, other]
          : [other, mine];
    viewer =
      other === undefined ? (
        <Alert>
          <AlertDescription>v{(compareTarget as FlowVersionDto).version}'s text is unavailable: its snapshot carries no source.</AlertDescription>
        </Alert>
      ) : (
        <RevisionDiff left={left} right={right} />
      );
  } else {
    viewer = <VersionSource key={selected.version} flowId={flowId} version={selected.version} source={selectedSource} />;
  }

  // The list sits beside the pane from `xl`: from `lg`, a 1024px screen left the diff 222px wide (W7a Task 8).
  return (
    <div className="flex h-full min-h-0 flex-col gap-4 xl:flex-row">
      <section aria-label="Versions" className="min-h-0 shrink-0 overflow-auto xl:w-[30rem]">
        <p className="mb-2 text-sm text-muted-foreground">
          Versions are snapshots of the draft. Runs use the saved draft, never a version.
        </p>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Version</TableHead>
              <TableHead>Note</TableHead>
              <TableHead>Author</TableHead>
              <TableHead>Created</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {sorted.map((v) => {
              const isSelected = v.version === selected.version;
              return (
                <TableRow key={v.id} data-state={isSelected ? "selected" : undefined} className={isSelected ? "bg-muted" : undefined}>
                  <TableCell className="whitespace-nowrap">
                    <Link
                      to={{ search: selectHref(v.version) }}
                      aria-current={isSelected ? "true" : undefined}
                      className="font-medium tabular-nums hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      v{v.version}
                    </Link>
                    <span className="ml-2 inline-flex gap-1">
                      {v.version === latest.version && <Badge variant="secondary">Latest</Badge>}
                      {matchesDraft(v) && <Badge variant="outline">Matches draft</Badge>}
                    </span>
                  </TableCell>
                  <TableCell className="max-w-48 truncate" title={v.note || undefined}>
                    {v.note || <span className="text-muted-foreground">—</span>}
                  </TableCell>
                  <TableCell className="whitespace-nowrap">{v.created_by_name ?? <span className="text-muted-foreground">—</span>}</TableCell>
                  <TableCell className="whitespace-nowrap tabular-nums">{new Date(v.created_at).toLocaleString()}</TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </section>

      <section aria-labelledby={`${reasonsId}-title`} className="flex min-h-[28rem] min-w-0 flex-1 flex-col gap-3">
        {missingV && (
          <Alert>
            <AlertDescription>There is no version {missingV}; showing v{selected.version}, the latest.</AlertDescription>
          </Alert>
        )}
        {missingCompare && (
          <Alert>
            <AlertDescription>
              Cannot compare with {missingCompare === String(selected.version) ? "the same version" : `version ${missingCompare}`}; showing v
              {selected.version} alone.
            </AlertDescription>
          </Alert>
        )}
        <div className="flex flex-wrap items-end justify-between gap-3">
          <div className="min-w-0">
            <h2 id={`${reasonsId}-title`} className="text-lg font-semibold tabular-nums">
              v{selected.version}
            </h2>
            <p className="text-sm text-muted-foreground">
              {selected.created_by_name ?? "—"} · <span className="tabular-nums">{new Date(selected.created_at).toLocaleString()}</span>
              {selected.note ? ` · ${selected.note}` : ""}
            </p>
          </div>
          <div className="flex flex-wrap items-end gap-3">
            <div className="flex flex-col gap-1">
              <Label htmlFor={compareId}>Compare with</Label>
              <Select
                value={compareTarget === null ? COMPARE_NONE : compareTarget === "draft" ? COMPARE_DRAFT : String(compareTarget.version)}
                onValueChange={setCompare}
              >
                <SelectTrigger id={compareId} className="w-48">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={COMPARE_NONE}>Nothing</SelectItem>
                  <SelectItem value={COMPARE_DRAFT}>Current draft</SelectItem>
                  {sorted
                    .filter((v) => v.version !== selected.version)
                    .map((v) => (
                      <SelectItem key={v.id} value={String(v.version)}>
                        v{v.version}
                      </SelectItem>
                    ))}
                </SelectContent>
              </Select>
            </div>
          </div>
        </div>
        <div className="min-h-0 flex-1">{viewer}</div>
      </section>

    </div>
  );
}

/**
 * Dispose the models at `paths` that no editor shows. A model still mounted is
 * left alone: `@monaco-editor/react` disposes the one it shows on unmount, and
 * disposing it under a live editor is what the diff editor refuses.
 */
function disposeUnshownModels(monaco: Monaco | null, paths: Iterable<string>): void {
  if (!monaco) return;
  const shown = new Set(monaco.editor.getEditors().map((e: { getModel(): unknown }) => e.getModel()));
  for (const path of paths) {
    const model = monaco.editor.getModel(monaco.Uri.parse(path));
    if (model && !shown.has(model)) model.dispose();
  }
}

/**
 * One version's YAML, read-only, in Monaco (outside the flow model glob, so no schema markers).
 *
 * Each version has its own model path. `@monaco-editor/react` switches models on a path change
 * but never disposes the one it leaves, so every version viewed would keep a model until the
 * page reloads (final review, M2). The caller keys this component by version, which remounts it
 * and lets the library dispose the model it shows; this component does not rely on that key: it
 * disposes the model it leaves on a path change, and any it left unshown on unmount.
 */
function VersionSource({ flowId, version, source }: { flowId: string; version: number; source: string }) {
  const isDark = useIsDark();
  const path = `inmemory://egret/revision/${encodeURIComponent(flowId)}/v${version}.yaml`;
  const monacoRef = useRef<Monaco | null>(null);
  const visited = useRef(new Set<string>());
  useEffect(() => {
    // Runs after the editor's own effect has switched to `path`'s model.
    disposeUnshownModels(monacoRef.current, [...visited.current].filter((p) => p !== path));
    visited.current = new Set([path]);
  }, [path]);
  useEffect(() => () => disposeUnshownModels(monacoRef.current, visited.current), []);
  return (
    <div className="h-full min-h-[24rem] rounded border border-border">
      <Editor
        height="100%"
        path={path}
        onMount={(_editor, monaco) => {
          monacoRef.current = monaco;
          visited.current.add(path);
        }}
        defaultLanguage="yaml"
        defaultValue={source}
        theme={isDark ? "vs-dark" : "vs"}
        options={{
          readOnly: true,
          domReadOnly: true,
          minimap: { enabled: false },
          fontSize: 13,
          scrollBeyondLastLine: false,
          automaticLayout: true,
          ariaLabel: `v${version} source`,
        }}
      />
    </div>
  );
}
