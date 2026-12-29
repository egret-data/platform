import { useState } from "react";

import type { VersionSummary, WorkbookDoc } from "@/api/generated/model";
import { useSheetsGetVersion, useSheetsListVersions } from "@/api/generated/sheets/sheets";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";

import { sourceTabs } from "./doc/objects";
import { copyOrRestoreErrorText } from "./sheetErrors";

import type { UnsavedCopy } from "./doc/useWorkbookEditor";

/** One line about a document, for previews: tabs, hidden columns, sort and filters. */
export function describeDoc(doc: WorkbookDoc): string {
  const tabs = doc.tabs ?? [];
  // The tables on sheets (schema 2) count as the data tabs they were.
  const read = sourceTabs(doc);
  const hidden = read.reduce((n, t) => n + (t.columns ?? []).filter(c => c.hidden === true).length, 0);
  const sorts = read.reduce((n, t) => n + (t.sort ?? []).length, 0);
  const filters = read.reduce((n, t) => n + (t.filters ?? []).length, 0);
  const parts = [`${tabs.length} ${tabs.length === 1 ? "tab" : "tabs"}`];
  if (hidden > 0) parts.push(`${hidden} ${hidden === 1 ? "column" : "columns"} hidden`);
  if (sorts > 0) parts.push(`${sorts} sorted`);
  if (filters > 0) parts.push(`${filters} ${filters === 1 ? "filter" : "filters"}`);
  return parts.join(" · ");
}

const formatDate = (iso: string) =>
  new Date(iso).toLocaleString(undefined, { year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });

/** The author names of a version; the old single `author` id is the fallback for an older server. */
function authorNames(v: VersionSummary): string[] {
  const names = (v.authors ?? []).map(a => a.display_name).filter(name => name !== "");
  return names.length > 0 ? names : [v.author];
}

/** "Lan", "Lan and Minh", "Lan, Minh and 2 others". */
function shortAuthors(names: readonly string[]): string {
  if (names.length <= 1) return names[0] ?? "";
  if (names.length === 2) return `${names[0]} and ${names[1]}`;
  const rest = names.length - 2;
  return `${names[0]}, ${names[1]} and ${rest} ${rest === 1 ? "other" : "others"}`;
}

interface VersionHistoryProps {
  ws: string;
  id: string;
  currentVersion: number;
  canRestore: boolean;
  unsavedCopies: readonly UnsavedCopy[];
  onRestore: (version: number) => Promise<void>;
  onApplyCopy: (id: number) => void;
}

/** The pane the side panel hosts (the panel gives it its title and close button): saved versions (preview, restore) and the local copies a conflict left behind. */
export function VersionHistory({ ws, id, currentVersion, canRestore, unsavedCopies, onRestore, onApplyCopy }: VersionHistoryProps) {
  const [preview, setPreview] = useState<{ kind: "version"; version: number } | { kind: "copy"; id: number } | null>(null);
  const [restoreError, setRestoreError] = useState<string | null>(null);
  const list = useSheetsListVersions(ws, id, { query: { retry: false } });
  const items = ((list.data?.data as { items?: VersionSummary[] } | undefined)?.items ?? []) as VersionSummary[];
  // Cell writes move the version without the editor adopting it: the newest saved row is the one that is current.
  const current = items.reduce((newest, v) => Math.max(newest, v.version), currentVersion);
  const detail = useSheetsGetVersion(ws, id, preview?.kind === "version" ? preview.version : 0, {
    query: { enabled: preview?.kind === "version", retry: false },
  });
  const copy = preview?.kind === "copy" ? unsavedCopies.find(c => c.id === preview.id) : undefined;
  const previewDoc = preview?.kind === "version" ? (detail.data?.data as { doc?: WorkbookDoc } | undefined)?.doc : copy?.value.doc;

  return (
    <div className="flex h-full min-w-0 flex-col" data-name="version-history">
      <div className="min-h-0 flex-1 overflow-y-auto">
        {list.isLoading ? (
          <div className="space-y-2 p-3">
            <Skeleton className="h-10 w-full" />
            <Skeleton className="h-10 w-full" />
          </div>
        ) : list.isError ? (
          <p role="alert" className="p-3 text-sm text-destructive">
            {errorText(list.error, "Failed to load the versions.")}
          </p>
        ) : (
          <ul>
            {unsavedCopies.map(c => (
              <li key={`copy-${c.id}`} className="border-b px-3 py-2 text-sm">
                <p className="font-medium">Unsaved copy</p>
                <p className="text-xs text-muted-foreground">Your edit before the reload, {formatDate(c.at.toISOString())}</p>
                <div className="mt-1.5 flex gap-1.5">
                  <Button type="button" size="sm" variant="outline" onClick={() => setPreview({ kind: "copy", id: c.id })}>
                    Preview unsaved copy
                  </Button>
                  <Button type="button" size="sm" variant="outline" disabled={!canRestore} onClick={() => onApplyCopy(c.id)}>
                    Restore unsaved copy
                  </Button>
                </div>
              </li>
            ))}
            {items.map(v => {
              const names = authorNames(v);
              const allNames = names.join(", ");
              return (
                <li key={v.version} className="min-w-0 border-b px-3 py-2 text-sm">
                  <p className="font-medium tabular-nums">
                    Version {v.version}
                    {v.version === current && <span className="ml-1.5 rounded bg-muted px-1.5 py-0.5 text-xs font-normal text-muted-foreground">current</span>}
                  </p>
                  <p className="min-w-0 break-words text-xs text-muted-foreground">
                    <span title={allNames}>
                      {names.length > 2 ? (
                        <>
                          <span aria-hidden="true">{shortAuthors(names)}</span>
                          <span className="sr-only">{allNames}</span>
                        </>
                      ) : (
                        shortAuthors(names)
                      )}
                    </span>{" "}
                    · {formatDate(v.created_at)}
                    {v.label !== null && v.label !== undefined && v.label !== "" ? ` · ${v.label}` : ""}
                  </p>
                  <div className="mt-1.5 flex gap-1.5">
                    <Button type="button" size="sm" variant="outline" aria-label={`Preview version ${v.version}`} onClick={() => setPreview({ kind: "version", version: v.version })}>
                      Preview
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      aria-label={`Restore version ${v.version}`}
                      disabled={!canRestore || v.version === current}
                      onClick={() => {
                        setRestoreError(null);
                        onRestore(v.version).catch((error: unknown) => setRestoreError(copyOrRestoreErrorText(error, "Failed to restore the version.")));
                      }}
                    >
                      Restore
                    </Button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
        {restoreError !== null && (
          <p role="alert" className="p-3 text-sm text-destructive">
            {restoreError}
          </p>
        )}
      </div>
      {preview !== null && (
        <div className="border-t bg-muted/30 px-3 py-2 text-sm" aria-live="polite">
          <p className="text-xs font-medium text-muted-foreground">{preview.kind === "version" ? `Preview of version ${preview.version}` : "Preview of the unsaved copy"}</p>
          {previewDoc !== undefined ? <p className="mt-0.5">{describeDoc(previewDoc)}</p> : <Skeleton className="mt-1 h-4 w-40" />}
        </div>
      )}
    </div>
  );
}
