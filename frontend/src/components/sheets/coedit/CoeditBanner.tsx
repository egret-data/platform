// Co-editing T16: what an edited-together sheet says above the grid — offline, 20 people editing, lost write access,
// and the text kept for the person to copy. Imported with the screens: offline it must already be there.
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import type { CoeditWorkbookSnapshot } from "./useCoedit";

const KEEP_FAILED_TEXT =
  "Some of your changes are only in this tab: they are not kept if this page reloads or closes, because this browser cannot store them all. Keep typing as usual; they are saved as they are sent.";

/**
 * Kept text and waits of the workbook's sheet tabs whose pane is not on screen (deleted, closed, or never opened
 * since a reload). The open tab's own banner shows its own; this lists the rest.
 */
export function CoeditWorkbookBanner({
  state,
  excludeTab = null,
  tabNames = {},
  onDiscard,
}: {
  state: CoeditWorkbookSnapshot;
  excludeTab?: string | null;
  tabNames?: Record<string, string>;
  onDiscard: (tabs: string[]) => void;
}) {
  const kept = state.kept.filter(item => item.tab !== excludeTab);
  const problems = state.problems.filter(item => item.tab !== excludeTab);
  const trimmed = (state.trimmed ?? []).filter(item => item.tab !== excludeTab);
  const keptTabs = kept.map(item => item.tab);
  const label = (item: { tab: string; name?: string | null }) => tabNames[item.tab] ?? item.name ?? item.tab;
  const [copied, setCopied] = useState<"no" | "yes" | "failed">("no");
  const copyText =
    kept.length === 0
      ? null
      : kept
          .map(item => item.kept.copyText.split("\n").map(line => `${label(item)}!${line}`).join("\n"))
          .join("\n");
  useEffect(() => setCopied("no"), [copyText]);
  const seen = new Set<string>();
  const alerts = problems.filter(item => {
    const key = `${item.message}\u0000${item.readOnly ?? ""}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
  if (kept.length === 0 && alerts.length === 0 && trimmed.length === 0) return null;
  const total = kept.reduce((n, item) => n + item.kept.total, 0);
  return (
    <div data-name="coedit-workbook-banner" className="mt-2 flex flex-col gap-1">
      {alerts.map((item, i) => (
        <div key={i} role="alert" className="flex items-center gap-2 rounded-md border border-destructive/40 bg-background p-2 text-sm shadow">
          <span className="flex-1">{label(item)}: {item.message}</span>
        </div>
      ))}
      {trimmed.map(item => (
        <p key={`${item.tab}-trimmed`} role="status" className="rounded-md border bg-background p-2 text-sm shadow">
          {label(item)}: {KEEP_FAILED_TEXT}
        </p>
      ))}
      {kept.length > 0 && (
        <section aria-label="Unsaved changes" className="rounded-md border bg-background p-2 text-sm shadow">
          <p className="font-medium">
            {total} unsaved {total === 1 ? "change" : "changes"} that did not reach the workbook.
          </p>
          <ul className="max-h-32 overflow-auto font-mono text-xs">
            {kept.flatMap(item =>
              item.kept.rows.map((r, i) => (
                <li key={`${item.tab}-${i}`}>
                  {label(item)}{r.tab === "" ? "" : `!${r.tab}`}!{r.cell}: {r.text}
                  {r.now !== "" && r.now !== r.text ? <span className="text-muted-foreground"> (now: {r.now})</span> : null}
                </li>
              )),
            )}
          </ul>
          {kept.map(item =>
            item.kept.why === null ? null : (
              <p key={`${item.tab}-why`} className="mt-1 text-xs text-muted-foreground">
                {label(item)}: {item.kept.why}
              </p>
            ),
          )}
          <div className="mt-1 flex flex-wrap gap-2">
            <Button
              type="button"
              size="sm"
              onClick={() => {
                const text = copyText;
                const write = navigator.clipboard === undefined ? Promise.reject(new Error("no clipboard")) : navigator.clipboard.writeText(text ?? "");
                void write.then(
                  () => setCopied("yes"),
                  () => setCopied("failed"),
                );
              }}
            >
              Copy all
            </Button>
            <Button type="button" size="sm" variant="ghost" onClick={() => onDiscard(keptTabs)}>
              Discard
            </Button>
            {copied === "yes" && (
              <span role="status" className="self-center text-xs text-muted-foreground">
                Copied
              </span>
            )}
            {copied === "failed" && (
              <span role="alert" className="self-center text-xs text-destructive">
                Could not copy: this browser did not allow it. Select the list above and copy it by hand before you discard it.
              </span>
            )}
          </div>
        </section>
      )}
    </div>
  );
}

export function CoeditBanner({ ops }: { ops: SheetOps }) {
  const kept = ops.kept ?? null;
  const keepFailed = ops.keepFailed === true;
  const problem = ops.problem;
  const readOnly = ops.readOnly ?? null;
  const message = readOnly ?? problem?.message ?? null;
  const [copied, setCopied] = useState<"no" | "yes" | "failed">("no");
  const copyText = kept?.copyText ?? null;
  useEffect(() => setCopied("no"), [copyText]);
  if (message === null && kept === null && !keepFailed) return null;
  return (
    <div data-name="coedit-banner" className="absolute inset-x-0 top-0 z-30 flex flex-col gap-1 p-2">
      {message !== null && (
        <div role="alert" className="flex items-center gap-2 rounded-md border border-destructive/40 bg-background p-2 text-sm shadow">
          <span className="flex-1">{message}</span>
          {(problem?.code === "version_too_old" || problem?.code === "coedit_off") && (
            <Button type="button" size="sm" onClick={ops.reload}>
              Reload
            </Button>
          )}
        </div>
      )}
      {keepFailed && (
        <p role="status" className="rounded-md border bg-background p-2 text-sm shadow">
          {KEEP_FAILED_TEXT}
        </p>
      )}
      {kept !== null && (
        <section aria-label="Unsaved changes" className="rounded-md border bg-background p-2 text-sm shadow">
          <p className="font-medium">
            {kept.total} unsaved {kept.total === 1 ? "change" : "changes"} that did not reach the workbook.
          </p>
          <ul className="max-h-32 overflow-auto font-mono text-xs">
            {kept.rows.map((r, i) => (
              <li key={i}>
                {r.tab === "" ? "" : `${r.tab}!`}
                {r.cell}: {r.text}
                {r.now !== "" && r.now !== r.text ? <span className="text-muted-foreground"> (now: {r.now})</span> : null}
              </li>
            ))}
          </ul>
          {kept.why !== null && <p className="mt-1 text-xs text-muted-foreground">{kept.why}</p>}
          <div className="mt-1 flex flex-wrap gap-2">
            <Button
              type="button"
              size="sm"
              onClick={() => {
                const text = kept.copyText;
                const write = navigator.clipboard === undefined ? Promise.reject(new Error("no clipboard")) : navigator.clipboard.writeText(text);
                void write.then(
                  () => setCopied("yes"),
                  () => setCopied("failed"),
                );
              }}
            >
              Copy all
            </Button>
            <Button type="button" size="sm" variant="ghost" onClick={() => ops.discardKept?.()}>
              Discard
            </Button>
            {copied === "yes" && (
              <span role="status" className="self-center text-xs text-muted-foreground">
                Copied
              </span>
            )}
            {copied === "failed" && (
              <span role="alert" className="self-center text-xs text-destructive">
                Could not copy: this browser did not allow it. Select the list above and copy it by hand before you discard it.
              </span>
            )}
          </div>
        </section>
      )}
    </div>
  );
}
