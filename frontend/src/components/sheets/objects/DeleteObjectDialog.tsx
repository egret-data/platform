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
  kind: "table" | "pivot";
  name: string;
  /** The pivots and charts that read it, which go with it. */
  readers: readonly Named[];
  onDelete: () => void;
  onClose: () => void;
  onCloseFocus: () => void;
}

/** Asks before a table or a pivot goes, and names what goes with it. */
export function DeleteObjectDialog({ workbookId, kind, name, readers, onDelete, onClose, onCloseFocus }: DeleteObjectDialogProps) {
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
              <DashboardWarnings workbookId={workbookId} going={readers} />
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
