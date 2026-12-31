import { useState, type ReactNode } from "react";
import { ExternalLink } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import type { StatusTone } from "@/components/ui/status-badge";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { getDbtGetCrDiffQueryKey, getDbtListCrFilesQueryKey, useDbtGetCrDiff, useDbtListCrFiles } from "@/api/generated/dbt/dbt";
import { NewCommitsNotice } from "@/components/dbt/review/NewCommitsNotice";
import type { DbtCrFile, DbtFileChangeStatus } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { Forbidden } from "@/routes/Forbidden";
import { safeHostUrl } from "@/routes/dbt/changes/crStatus";
import { ownerLabel } from "@/components/dbt/review/reviewStatus";

const STATUS_LABEL: Record<DbtFileChangeStatus, string> = { added: "Added", modified: "Modified", removed: "Removed", renamed: "Renamed" };
const STATUS_TONE: Record<DbtFileChangeStatus, StatusTone> = { added: "success", modified: "primary", removed: "destructive", renamed: "neutral" };

/** The file list of one head commit. */
export const filesKey = (ws: string, projectId: string, n: number, sha: string) => [...getDbtListCrFilesQueryKey(ws, projectId, n), sha];

/** A patch, one line per row, tinted by `+` and `-`. The patch is text from the host; it is never parsed as HTML. */
export function PatchView({ patch }: { patch: string }) {
  const lines = patch.replace(/\n$/, "").split("\n");
  return (
    <pre className="overflow-x-auto rounded-md border bg-muted/30 py-2 font-mono text-xs leading-5" data-testid="patch">
      {lines.map((l, i) => {
        const tone = l.startsWith("+") ? "bg-success/15" : l.startsWith("-") ? "bg-destructive/15" : l.startsWith("@@") ? "text-muted-foreground" : "";
        return (
          // The line text is the key's only stable part; a patch has no ids.
          <code key={i} className={`block min-w-max px-3 ${tone}`}>
            {l === "" ? " " : l}
          </code>
        );
      })}
    </pre>
  );
}

/** The commit on screen, and how to move on once newer ones arrived. */
export interface ShownCommit {
  sha: string;
  moved: boolean;
  onReload: () => void;
}

/** Reload, and ask again should the commit on screen turn out to be the same. */
function reloadAnd(shown: ShownCommit, refetch: () => unknown) {
  return () => {
    shown.onReload();
    void refetch();
  };
}

function DiffOf({ ws, projectId, n, path, fallbackUrl, shown }: { ws: string; projectId: string; n: number; path: string; fallbackUrl: string | null; shown: ShownCommit }) {
  // Kept per commit on screen, so a push does not rewrite a diff somebody is reading.
  const q = useDbtGetCrDiff(ws, projectId, n, { path }, {
    query: { queryKey: [...getDbtGetCrDiffQueryKey(ws, projectId, n, { path }), shown.sha], retry: false, staleTime: Infinity },
  });
  if (q.isLoading) return <ListSkeleton rows={4} cols={1} />;
  if (dbtErrorKind(q.error) === "review_head_changed") return <NewCommitsNotice onReload={reloadAnd(shown, q.refetch)} />;
  const d = q.data?.status === 200 ? q.data.data : undefined;
  if (q.isError || !d) {
    return (
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load this diff.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  // First opened after the push: what the host answers is not the commit on screen.
  if (shown.moved && d.head_sha !== shown.sha) return <NewCommitsNotice onReload={shown.onReload} />;
  const host = safeHostUrl(d.host_url) ?? fallbackUrl;
  if (d.language === "redacted") {
    // The server never serves credentials or keys as a diff (`.env`, `profiles.yml`, `*.pem`, `secrets/`).
    return (
      <p className="text-sm text-muted-foreground" data-testid="diff-redacted">
        This file can hold credentials, so its changes are not shown here.{" "}
        {host ? (
          <a className="inline-flex items-center gap-1 text-primary hover:underline" href={host} target="_blank" rel="noreferrer">
            View it on the Git host <ExternalLink className="h-3.5 w-3.5" aria-hidden />
          </a>
        ) : null}
      </p>
    );
  }
  if (d.too_large || d.patch == null) {
    return (
      <p className="text-sm text-muted-foreground" data-testid="diff-too-large">
        {d.too_large ? "This file is too large to show here." : "There is no text diff for this file."}{" "}
        {host ? (
          <a className="inline-flex items-center gap-1 text-primary hover:underline" href={host} target="_blank" rel="noreferrer">
            View it on the Git host <ExternalLink className="h-3.5 w-3.5" aria-hidden />
          </a>
        ) : null}
      </p>
    );
  }
  return (
    <div className="space-y-2">
      <PatchView patch={d.patch} />
      {d.truncated ? <p className="text-xs text-muted-foreground">Showing the first part of this diff.</p> : null}
    </div>
  );
}

function FileRow({ f, open, onToggle, ws, projectId, n, hostUrl, shown }: { f: DbtCrFile; open: boolean; onToggle: () => void; ws: string; projectId: string; n: number; hostUrl: string | null; shown: ShownCommit }) {
  return (
    <li className="py-2" data-testid={`file-${f.path}`}>
      <button type="button" onClick={onToggle} aria-expanded={open} className="flex w-full flex-wrap items-center gap-x-3 gap-y-1 rounded-md px-1 py-1 text-left hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
        <StatusBadge tone={STATUS_TONE[f.status]}>{STATUS_LABEL[f.status]}</StatusBadge>
        <span className="min-w-0 break-all font-mono text-xs">{f.previous_path ? `${f.previous_path} → ${f.path}` : f.path}</span>
        <span className="ml-auto flex items-center gap-2 text-xs tabular-nums">
          <span className="text-success">+{f.additions}</span>
          <span className="text-destructive">−{f.deletions}</span>
        </span>
      </button>
      {f.owners_hit.length > 0 ? (
        <p className="px-1 pt-1 text-xs text-muted-foreground" data-testid="owners-hit">
          Needs approval from {f.owners_hit.map(ownerLabel).join(", ")}
        </p>
      ) : null}
      {open ? (
        <div className="px-1 pt-2">
          {f.too_large ? (
            <p className="text-sm text-muted-foreground" data-testid="diff-too-large">
              This file is too large to show here.{" "}
              {hostUrl ? (
                <a className="inline-flex items-center gap-1 text-primary hover:underline" href={hostUrl} target="_blank" rel="noreferrer">
                  View it on the Git host <ExternalLink className="h-3.5 w-3.5" aria-hidden />
                </a>
              ) : null}
            </p>
          ) : (
            <DiffOf ws={ws} projectId={projectId} n={n} path={f.path} fallbackUrl={hostUrl} shown={shown} />
          )}
        </div>
      ) : null}
    </li>
  );
}

/**
 * Files changed by the change request, each opening its diff. `action` stands on the line of the file
 * count, and `below` right under that line.
 */
export function FilesPanel({ ws, projectId, n, hostUrl, shown, action, below }: { ws: string; projectId: string; n: number; hostUrl: string | null; shown: ShownCommit; action?: ReactNode; below?: ReactNode }) {
  const q = useDbtListCrFiles(ws, projectId, n, { query: { queryKey: filesKey(ws, projectId, n, shown.sha), retry: false, staleTime: Infinity } });
  const [openPath, setOpenPath] = useState<string | null>(null);
  // The line stays while the files load, fail or are none: a review does not wait for them.
  const framed = (summary: ReactNode, content: ReactNode) => (
    <div className="space-y-3">
      {summary || action ? (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>{summary}</div>
          {action}
        </div>
      ) : null}
      {shown.moved ? <NewCommitsNotice onReload={shown.onReload} /> : null}
      {below}
      {content}
    </div>
  );
  if (q.isLoading) return framed(null, <ListSkeleton rows={5} cols={2} />);
  const data = q.data?.status === 200 ? q.data.data : undefined;
  if (q.isError || !data) {
    // The host has a push the page does not know of yet: the server took it in, so a reload shows it.
    if (dbtErrorKind(q.error) === "review_head_changed") return framed(null, shown.moved ? null : <NewCommitsNotice onReload={reloadAnd(shown, q.refetch)} />);
    if (dbtErrorKind(q.error) === "forbidden") return <Forbidden level="section" reason="You need the dbt:cr:read permission to see the files of a pull request." />;
    return framed(
      null,
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load the files.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>,
    );
  }
  if (data.files.length === 0) return framed(null, <p className="text-sm text-muted-foreground" data-testid="files-empty">This pull request has no file changes yet.</p>);
  const adds = data.files.reduce((a, f) => a + f.additions, 0);
  const dels = data.files.reduce((a, f) => a + f.deletions, 0);
  return framed(
    <p className="text-sm text-muted-foreground">
      {data.files.length} file{data.files.length === 1 ? "" : "s"} changed, <span className="text-success">+{adds}</span> <span className="text-destructive">−{dels}</span>
    </p>,
    <>
      {data.truncated ? (
        <Alert>
          <AlertDescription>The host lists at most 3000 files. The rest are on the Git host.</AlertDescription>
        </Alert>
      ) : null}
      <ul className="divide-y rounded-md border px-3" aria-label="Changed files">
        {data.files.map((f) => (
          <FileRow key={f.path} f={f} open={openPath === f.path} onToggle={() => setOpenPath(openPath === f.path ? null : f.path)} ws={ws} projectId={projectId} n={n} hostUrl={hostUrl} shown={shown} />
        ))}
      </ul>
    </>,
  );
}
