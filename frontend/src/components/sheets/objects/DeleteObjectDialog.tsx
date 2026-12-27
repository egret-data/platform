import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import type { Named } from "../doc/docOps";
import { DashboardWarnings } from "../viz/DashboardWarnings";
import { alsoDeleteText } from "../viz/linking";

export interface DeleteObjectDialogProps {
  workbookId: string;
  kind: "table" | "pivot" | "chart";
  /** The object itself: a chart may be on dashboards of its own. */
  id: string;
  name: string;
  /** The pivots and charts that read it, which go with it. */
  readers: readonly Named[];
  /** It is not known whether dashboards show it. */
  unknown?: boolean;
  onDelete: () => void;
  onClose: () => void;
  onCloseFocus: () => void;
}

/** Asks before a table or a pivot goes, or a chart that a dashboard shows, and names what goes with it. */
export function DeleteObjectDialog({ workbookId, kind, id, name, readers, unknown = false, onDelete, onClose, onCloseFocus }: DeleteObjectDialogProps) {
  const more = readers.length === 0 ? "" : readers.length === 1 ? ` and ${readers[0]!.kind}` : ` and ${readers.length} more`;
  return (
    <AlertDialog open onOpenChange={open => !open && onClose()}>
      <AlertDialogContent
        onCloseAutoFocus={event => {
          event.preventDefault();
          onCloseFocus();
        }}
      >
        <AlertDialogHeader>
          <AlertDialogTitle className="[overflow-wrap:anywhere]">Delete {name}?</AlertDialogTitle>
          <AlertDialogDescription asChild>
            <div className="space-y-2">
              <p>It leaves this workbook. Undo brings it back until you leave the screen.</p>
              {readers.length > 0 && <p className="font-medium text-foreground">{alsoDeleteText(readers.map(r => r.name))}</p>}
              <DashboardWarnings workbookId={workbookId} going={[{ key: id, name, kind: kind === "chart" ? "chart" : "data" }, ...readers]} />
              {unknown && <p>It could not be checked whether dashboards show this chart. If one does, its tile stops working.</p>}
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction onClick={onDelete}>
            Delete {kind}
            {more}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
