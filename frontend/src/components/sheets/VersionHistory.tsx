import { History as HistoryIcon, X } from "lucide-react";
import { useState } from "react";

import type { VersionSummary, WorkbookDoc } from "@/api/generated/model";
import { useSheetsGetVersion, useSheetsListVersions } from "@/api/generated/sheets/sheets";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";

import { copyOrRestoreErrorText } from "./sheetErrors";

import type { UnsavedCopy } from "./doc/useWorkbookEditor";

/** One line about a document, for previews: tabs, hidden columns, sort and filters. */
export function describeDoc(doc: WorkbookDoc): string {
  const tabs = doc.tabs ?? [];
  const hidden = tabs.reduce((n, t) => n + (t.columns ?? []).filter(c => c.hidden === true).length, 0);
  const sorts = tabs.reduce((n, t) => n + (t.sort ?? []).length, 0);
  const filters = tabs.reduce((n, t) => n + (t.filters ?? []).length, 0);
  const parts = [`${tabs.length} ${tabs.length === 1 ? "tab" : "tabs"}`];
  if (hidden > 0) parts.push(`${hidden} ${hidden === 1 ? "column" : "columns"} hidden`);
  if (sorts > 0) parts.push(`${sorts} sorted`);
  if (filters > 0) parts.push(`${filters} ${filters === 1 ? "filter" : "filters"}`);
  return parts.join(" · ");
}

const formatDate = (iso: string) =>
  new Date(iso).toLocaleString(undefined, { year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });

interface VersionHistoryProps {
  ws: string;
  id: string;
  currentVersion: number;
  canRestore: boolean;
  unsavedCopies: readonly UnsavedCopy[];
  onRestore: (version: number) => Promise<void>;
  onApplyCopy: (id: number) => void;
  onClose: () => void;
}

/** The side panel: saved versions (preview, restore) and the local copies a conflict left behind. */
export function VersionHistory({ ws, id, currentVersion, canRestore, unsavedCopies, onRestore, onApplyCopy, onClose }: VersionHistoryProps) {
  const [preview, setPreview] = useState<{ kind: "version"; version: number } | { kind: "copy"; id: number } | null>(null);
  const [restoreError, setRestoreError] = useState<string | null>(null);
  const list = useSheetsListVersions(ws, id, { query: { retry: false } });
  const items = ((list.data?.data as { items?: VersionSummary[] } | undefined)?.items ?? []) as VersionSummary[];
  const detail = useSheetsGetVersion(ws, id, preview?.kind === "version" ? preview.version : 0, {
    query: { enabled: preview?.kind === "version", retry: false },
  });
  const copy = preview?.kind === "copy" ? unsavedCopies.find(c => c.id === preview.id) : undefined;
  const previewDoc = preview?.kind === "version" ? (detail.data?.data as { doc?: WorkbookDoc } | undefined)?.doc : copy?.value.doc;

  return (
    <aside aria-label="Version history" className="flex w-72 shrink-0 flex-col border-l bg-background">
      <div className="flex items-center justify-between border-b px-3 py-2">
        <h2 className="flex items-center gap-1.5 text-sm font-semibold">
          <HistoryIcon aria-hidden className="h-4 w-4" /> Version history
        </h2>
        <Button type="button" variant="ghost" size="icon" aria-label="Close version history" onClick={onClose}>
          <X aria-hidden className="h-4 w-4" />
        </Button>
      </div>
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
            {items.map(v => (
              <li key={v.version} className="border-b px-3 py-2 text-sm">
                <p className="font-medium tabular-nums">
                  Version {v.version}
                  {v.version === currentVersion && <span className="ml-1.5 rounded bg-muted px-1.5 py-0.5 text-xs font-normal text-muted-foreground">current</span>}
                </p>
                <p className="text-xs text-muted-foreground">
                  {v.author} · {formatDate(v.created_at)}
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
                    disabled={!canRestore || v.version === currentVersion}
                    onClick={() => {
                      setRestoreError(null);
                      onRestore(v.version).catch((error: unknown) => setRestoreError(copyOrRestoreErrorText(error, "Failed to restore the version.")));
                    }}
                  >
                    Restore
                  </Button>
                </div>
              </li>
            ))}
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
    </aside>
  );
}
