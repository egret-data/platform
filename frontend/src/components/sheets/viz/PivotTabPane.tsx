import { createPortal } from "react-dom";
import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useParams } from "react-router-dom";

import { ApiError } from "@/api/client";
import { sheetsDrillViz } from "@/api/generated/sheets/sheets";
import type { SheetTab, SheetViz, VizDrillResponse } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { Button } from "@/components/ui/button";
import { SourceForbidden } from "../SourceForbidden";
import { useSourceSession } from "./linking";
import { PivotPane } from "./PivotPane";
import { forgetRows } from "./useSheetViz";

export interface PivotTabPaneProps {
  workbookId: string;
  /** The pivot tab (`kind: pivot`). */
  tab: SheetTab;
  /** Every tab of the workbook: finds the data tab the pivot reads. */
  tabs: readonly SheetTab[];
  writable: boolean;
  /** A whole new viz for this tab (the caller writes it into the doc, which autosaves). */
  onChange: (viz: SheetViz) => void;
  /** The workbook's tab limit (`sheets.max_tabs`): a drill needs a free slot. */
  maxTabs: number;
  /** The data tab a drill-through returned; the caller adds it to the document and switches to it (one undo step). */
  onDrilled: (tab: SheetTab) => void;
  /** The saved document holds this tab: the server runs and drills a viz from there. Default true. */
  persisted?: boolean;
  /** Changes with each save. */
  savedRev?: number | null;
  /** The side panel's body, where the editor is drawn (`null`: closed). Omitted: inline. */
  editorHost?: HTMLElement | null;
  /** Reopens the editor in the side panel; given only while it is closed. */
  onOpenEditor?: () => void;
}

const SOURCE_DELETED = "The data tab this pivot uses was deleted. Delete this pivot or pick another source.";

function Notice({ children }: { children: React.ReactNode }) {
  return <p role="alert" className="m-4 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">{children}</p>;
}

/**
 * A pivot tab in the workbook: finds the data tab the pivot reads, takes that tab's shared session (`linking.ts`, so a
 * chart on the same tab and the grid itself use the same one) and hands both to `PivotPane`.
 */
export function PivotTabPane({ workbookId, tab, tabs, writable, onChange, maxTabs, onDrilled, persisted = true, savedRev = null, editorHost, onOpenEditor }: PivotTabPaneProps) {
  const ws = useParams().workspace ?? "";
  const source = tab.viz?.source;
  const sourceTab = source !== undefined && "tab" in source ? tabs.find((t) => t.key === source.tab && (t.kind ?? "data") === "data") : undefined;
  const session = useSourceSession(workbookId, sourceTab?.key ?? null);
  const [drillProblem, setDrillProblem] = useState<{ text: string; changed: boolean } | null>(null);
  const drilling = useRef(false);
  const sessionId = session.data?.session;
  const forbidden = session.error ? sourceForbiddenObject(session.error) : null;
  // The pane that runs the pivot is not there then, so it cannot do this itself.
  const queryClient = useQueryClient();
  const refused = forbidden !== null;
  useEffect(() => {
    if (refused) forgetRows(queryClient, ws, workbookId, tab.key);
  }, [refused, queryClient, ws, workbookId, tab.key]);

  const drill = async (cell: Record<string, string | null>) => {
    if (drilling.current || sessionId == null || !persisted) return;
    if (tabs.length >= maxTabs) {
      setDrillProblem({ text: `A workbook can have at most ${maxTabs} tabs. Delete one to open these rows.`, changed: false });
      return;
    }
    drilling.current = true;
    setDrillProblem(null);
    try {
      const reply = await sheetsDrillViz(ws, workbookId, tab.key, { session: sessionId, cell });
      onDrilled((reply.data as VizDrillResponse).tab);
    } catch (error) {
      // 410: the source changed since the session was pinned (spec §4.5); anything else gets one fixed sentence.
      const changed = error instanceof ApiError && error.status === 410;
      setDrillProblem({ text: changed ? "The data changed since this pivot was calculated. Refresh to open these rows." : "The rows behind this cell could not be opened. Try again.", changed });
    } finally {
      drilling.current = false;
    }
  };

  if (tab.viz === undefined || sourceTab === undefined) {
    // The editor lives in the side panel: with no pane to draw it, the panel would be an empty box, so it says the same there.
    return (
      <>
        <Notice>{SOURCE_DELETED}</Notice>
        {editorHost != null && createPortal(<Notice>{SOURCE_DELETED}</Notice>, editorHost)}
      </>
    );
  }
  if (forbidden !== null) return <div className="p-4"><SourceForbidden ws={ws} object={forbidden} /></div>;
  if (session.error) return <Notice>The data tab could not be opened. Try again.</Notice>;
  if (session.data === undefined) return <p className="p-4 text-sm text-muted-foreground" role="status">Opening {sourceTab.name}…</p>;
  return (
    <>
      {drillProblem !== null && (
        <div role="alert" className="mx-3 mt-3 flex flex-wrap items-center gap-2 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">
          <p className="min-w-0 flex-1">{drillProblem.text}</p>
          {drillProblem.changed && (
            <Button type="button" size="sm" variant="outline" onClick={() => { setDrillProblem(null); void session.refresh(); }}>Refresh</Button>
          )}
        </div>
      )}
      <PivotPane
        workbookId={workbookId}
        tab={tab}
        sourceTab={sourceTab}
        columns={session.data.columns}
        session={session.data.session ?? null}
        canWrite={writable}
        onChange={onChange}
        onDrill={writable ? drill : undefined}
        persisted={persisted}
        savedRev={savedRev}
        editorHost={editorHost}
        onOpenEditor={writable ? onOpenEditor : undefined}
      />
    </>
  );
}
