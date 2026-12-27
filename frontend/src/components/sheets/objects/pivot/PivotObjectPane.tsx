import type { ReactNode } from "react";
import type { SheetViz } from "@/api/generated/model";
import { sourceForbiddenObject } from "@/api/sheets";
import { Button } from "@/components/ui/button";
import { useParams } from "react-router-dom";
import { tableTab, type TableObject } from "../../doc/objects";
import { SourceForbidden } from "../../SourceForbidden";
import { metricTitle } from "../../viz/fields";
import { useSourceSession } from "../../viz/linking";
import { PivotEditor } from "../../viz/PivotEditor";
import { withValueTitles } from "../../viz/pivotOps";
import type { PivotObject } from "./pivotParts";

export interface PivotObjectPaneProps {
  workbookId: string;
  pivot: PivotObject;
  /** The table it reads; null when there is none by that id any more. */
  source: TableObject | null;
  canWrite: boolean;
  /** Why the last change was taken back. */
  problem: string | null;
  onChange: (viz: SheetViz) => void;
  onDelete: () => void;
}

const Note = ({ children }: { children: ReactNode }) => (
  <p role="alert" className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">
    {children}
  </p>
);

/** The editor of a pivot that stands on a sheet, in the side panel. Its values are cells of the sheet, so nothing of them is here. */
export function PivotObjectPane({ workbookId, pivot, source, canWrite, problem, onChange, onDelete }: PivotObjectPaneProps) {
  const ws = useParams().workspace ?? "";
  const session = useSourceSession(workbookId, source?.id ?? null);
  const forbidden = session.error ? sourceForbiddenObject(session.error) : null;
  const editor = () => {
    if (source === null) return <Note>The table this pivot reads was deleted.</Note>;
    if (forbidden !== null) return <SourceForbidden ws={ws} object={forbidden} />;
    if (session.error) {
      return (
        <div className="space-y-2">
          <Note>The columns of {source.name} could not be read.</Note>
          <Button type="button" size="sm" variant="outline" onClick={() => void session.refresh()}>
            Try again
          </Button>
        </div>
      );
    }
    if (session.data === undefined) {
      return (
        <p role="status" className="text-sm text-muted-foreground">
          Opening {source.name}…
        </p>
      );
    }
    const { columns } = session.data;
    const tab = tableTab(source);
    return <PivotEditor viz={pivot.viz} sourceTab={tab} columns={columns} canWrite={canWrite} onChange={viz => onChange(withValueTitles(viz, m => metricTitle(m, columns, tab)))} />;
  };
  return (
    <div className="space-y-3 p-3" data-name="pivot-editor">
      <p className="truncate text-sm font-medium" title={pivot.name}>
        {pivot.name}
      </p>
      {problem !== null && <Note>{problem}</Note>}
      {editor()}
      {canWrite && (
        <Button type="button" size="sm" variant="ghost" className="text-destructive" onClick={onDelete}>
          Delete pivot…
        </Button>
      )}
    </div>
  );
}
