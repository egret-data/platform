import { useParams } from "react-router-dom";

import type { SheetTab, SheetViz } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { SourceForbidden } from "../SourceForbidden";
import { useSourceSession } from "./linking";
import { PivotPane } from "./PivotPane";

export interface PivotTabPaneProps {
  workbookId: string;
  /** The pivot tab (`kind: pivot`). */
  tab: SheetTab;
  /** Every tab of the workbook: finds the data tab the pivot reads. */
  tabs: readonly SheetTab[];
  writable: boolean;
  /** A whole new viz for this tab (the caller writes it into the doc, which autosaves). */
  onChange: (viz: SheetViz) => void;
}

function Notice({ children }: { children: React.ReactNode }) {
  return <p role="alert" className="m-4 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">{children}</p>;
}

/**
 * A pivot tab in the workbook: finds the data tab the pivot reads, takes that tab's shared session (`linking.ts`, so a
 * chart on the same tab and the grid itself use the same one) and hands both to `PivotPane`.
 */
export function PivotTabPane({ workbookId, tab, tabs, writable, onChange }: PivotTabPaneProps) {
  const ws = useParams().workspace ?? "";
  const source = tab.viz?.source;
  const sourceTab = source !== undefined && "tab" in source ? tabs.find((t) => t.key === source.tab && (t.kind ?? "data") === "data") : undefined;
  const session = useSourceSession(workbookId, sourceTab?.key ?? null);

  if (tab.viz === undefined || sourceTab === undefined) return <Notice>The data tab this pivot uses was deleted. Delete this pivot or pick another source.</Notice>;
  const forbidden = session.error ? sourceForbiddenObject(session.error) : null;
  if (forbidden !== null) return <div className="p-4"><SourceForbidden ws={ws} object={forbidden} /></div>;
  if (session.error) return <Notice>The data tab could not be opened. Try again.</Notice>;
  if (session.data === undefined) return <p className="p-4 text-sm text-muted-foreground" role="status">Opening {sourceTab.name}…</p>;
  return (
    <PivotPane
      workbookId={workbookId}
      tab={tab}
      sourceTab={sourceTab}
      columns={session.data.columns}
      session={session.data.session}
      canWrite={writable}
      onChange={onChange}
    />
  );
}
