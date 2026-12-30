import { useRef, useState } from "react";
import { Pencil, Trash2 } from "lucide-react";
import type { DbtPlanningLabel, DbtPlanningLabelColor } from "@/api/generated/model";
import {
  usePlanningDeleteLabel,
  usePlanningLabels,
  usePlanningUpdateLabel,
} from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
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
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";
import { LabelChip } from "./IssueBadges";
import { invalidNameReason, labelName, planErrorMessage } from "./planUi";

const COLORS: DbtPlanningLabelColor[] = ["gray", "red", "orange", "yellow", "green", "teal", "blue", "purple"];
const COLOR_LABEL: Record<DbtPlanningLabelColor, string> = {
  gray: "Gray",
  red: "Red",
  orange: "Orange",
  yellow: "Yellow",
  green: "Green",
  teal: "Teal",
  blue: "Blue",
  purple: "Purple",
};
const SWATCH: Record<DbtPlanningLabelColor, string> = {
  gray: "bg-label-gray",
  red: "bg-label-red",
  orange: "bg-label-orange",
  yellow: "bg-label-yellow",
  green: "bg-label-green",
  teal: "bg-label-teal",
  blue: "bg-label-blue",
  purple: "bg-label-purple",
};

/** Rename, recolour and delete the workspace's labels. */
export function LabelsDialog({ ws, onOpenChange }: { ws: string; onOpenChange: (open: boolean) => void }) {
  const labelsQ = usePlanningLabels(ws);
  const update = usePlanningUpdateLabel(ws);
  const remove = usePlanningDeleteLabel(ws);
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [rowError, setRowError] = useState<{ id: string; text: string } | null>(null);
  const [deleting, setDeleting] = useState<DbtPlanningLabel | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [busy, setBusy] = useState(false);
  const composing = useRef(false);
  const labels = labelsQ.data?.items ?? [];

  const startRename = (label: DbtPlanningLabel) => {
    setEditing(label.id);
    setDraft(labelName(label));
    setRowError(null);
  };

  const saveName = async (label: DbtPlanningLabel) => {
    if (busy) return;
    const clean = draft.trim();
    if (!clean) {
      setRowError({ id: label.id, text: "Add a name." });
      return;
    }
    const invalid = invalidNameReason("label", clean);
    if (invalid) {
      setRowError({ id: label.id, text: invalid });
      return;
    }
    setRowError(null);
    setBusy(true);
    try {
      await update.mutateAsync({ workspace: ws, label: label.id, data: { name: clean } });
      setEditing(null);
    } catch (e) {
      setRowError({ id: label.id, text: planErrorMessage(e, "Could not rename the label. Try again.") });
    } finally {
      setBusy(false);
    }
  };

  const recolour = async (label: DbtPlanningLabel, color: DbtPlanningLabelColor) => {
    if (color === label.color) return;
    setRowError(null);
    try {
      await update.mutateAsync({ workspace: ws, label: label.id, data: { color } });
    } catch (e) {
      setRowError({ id: label.id, text: planErrorMessage(e, "Could not change the colour. Try again.") });
    }
  };

  const confirmDelete = async () => {
    if (!deleting || deleteBusy) return;
    setDeleteError(null);
    setDeleteBusy(true);
    try {
      await remove.mutateAsync({ workspace: ws, label: deleting.id });
      setDeleting(null);
    } catch (e) {
      setDeleteError(planErrorMessage(e, "Could not delete the label. Try again."));
    } finally {
      setDeleteBusy(false);
    }
  };

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent
        className="sm:max-w-lg"
        onEscapeKeyDown={(event) => {
          if (editing !== null) {
            event.preventDefault();
            setEditing(null);
            setRowError(null);
          }
        }}
      >
        <DialogHeader>
          <DialogTitle>Labels</DialogTitle>
          <DialogDescription className="sr-only">
            Rename a label, change its colour or delete it from every issue.
          </DialogDescription>
        </DialogHeader>
        <div className="max-h-[60vh] overflow-y-auto rounded-md border border-border">
          {labelsQ.isLoading ? (
            <div className="grid gap-2 p-3" aria-hidden="true">
              <Skeleton className="h-6 w-2/3" />
              <Skeleton className="h-6 w-1/2" />
            </div>
          ) : labelsQ.isError ? (
            <div className="grid gap-2 p-3">
              <Alert variant="destructive">
                <AlertDescription>Could not load labels.</AlertDescription>
              </Alert>
              <div>
                <Button type="button" variant="outline" size="sm" onClick={() => void labelsQ.refetch()}>
                  Retry
                </Button>
              </div>
            </div>
          ) : labels.length === 0 ? (
            <p className="p-4 text-sm text-muted-foreground">No labels yet.</p>
          ) : (
            <ul className="grid">
              {labels.map((label) => {
                const name = labelName(label);
                const error = rowError?.id === label.id ? rowError.text : null;
                return (
                  <li
                    key={label.id}
                    data-name={`label ${name}`}
                    className="grid gap-2 border-b border-border px-3 py-2.5 last:border-0"
                  >
                    {editing === label.id ? (
                      <form
                        className="flex flex-wrap items-start gap-2"
                        onSubmit={(event) => {
                          event.preventDefault();
                          void saveName(label);
                        }}
                      >
                        <div className="grid min-w-0 flex-1 gap-1">
                          <Label htmlFor={`label-name-${label.id}`} className="sr-only">
                            Label name
                          </Label>
                          <Input
                            id={`label-name-${label.id}`}
                            aria-label="Label name"
                            autoFocus
                            value={draft}
                            onChange={(event) => setDraft(event.target.value)}
                            onCompositionStart={() => {
                              composing.current = true;
                            }}
                            onCompositionEnd={() => {
                              composing.current = false;
                            }}
                            onKeyDown={(event) => {
                              if (event.key === "Escape") {
                                event.preventDefault();
                                setEditing(null);
                                setRowError(null);
                                return;
                              }
                              if (event.key !== "Enter") return;
                              if (event.nativeEvent.isComposing || composing.current || event.keyCode === 229) {
                                event.preventDefault();
                                return;
                              }
                              event.preventDefault();
                              void saveName(label);
                            }}
                            aria-invalid={error ? true : undefined}
                          />
                        </div>
                        <Button type="submit" size="sm" disabled={busy}>
                          Save
                        </Button>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => {
                            setEditing(null);
                            setRowError(null);
                          }}
                        >
                          Cancel
                        </Button>
                      </form>
                    ) : (
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <LabelChip label={label} />
                        <span className="ml-auto flex items-center gap-1">
                          <DropdownMenu>
                            <DropdownMenuTrigger asChild>
                              <IconButton aria-label={`Colour of ${name}`}>
                                <span
                                  aria-hidden="true"
                                  className={cn("size-3.5 rounded-full border border-border", SWATCH[label.color])}
                                />
                              </IconButton>
                            </DropdownMenuTrigger>
                            <DropdownMenuContent align="end">
                              <DropdownMenuLabel className="text-xs font-semibold text-muted-foreground">
                                Colour
                              </DropdownMenuLabel>
                              <DropdownMenuRadioGroup
                                value={label.color}
                                onValueChange={(value) => void recolour(label, value as DbtPlanningLabelColor)}
                              >
                                {COLORS.map((color) => (
                                  <DropdownMenuRadioItem key={color} value={color}>
                                    <span
                                      aria-hidden="true"
                                      className={cn("mr-1 size-3 rounded-full border border-border", SWATCH[color])}
                                    />
                                    {COLOR_LABEL[color]}
                                  </DropdownMenuRadioItem>
                                ))}
                              </DropdownMenuRadioGroup>
                            </DropdownMenuContent>
                          </DropdownMenu>
                          <IconButton aria-label={`Rename ${name}`} onClick={() => startRename(label)}>
                            <Pencil aria-hidden="true" className="size-3.5" />
                          </IconButton>
                          <IconButton
                            aria-label={`Delete ${name}`}
                            onClick={() => {
                              setDeleteError(null);
                              setDeleting(label);
                            }}
                          >
                            <Trash2 aria-hidden="true" className="size-3.5" />
                          </IconButton>
                        </span>
                      </div>
                    )}
                    {error ? (
                      <p role="alert" className="text-xs text-destructive">
                        {error}
                      </p>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
            Close
          </Button>
        </DialogFooter>
      </DialogContent>

      <AlertDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) {
            setDeleting(null);
            setDeleteError(null);
          }
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {deleting ? labelName(deleting) : "label"}?</AlertDialogTitle>
            <AlertDialogDescription>
              This label will be removed from every issue. Its place in timelines is kept.
            </AlertDialogDescription>
          </AlertDialogHeader>
          {deleteError ? (
            <Alert variant="destructive">
              <AlertDescription>{deleteError}</AlertDescription>
            </Alert>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-destructive-foreground hover:bg-destructive/90"
              disabled={deleteBusy}
              onClick={(event) => {
                event.preventDefault();
                void confirmDelete();
              }}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Dialog>
  );
}
