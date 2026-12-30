import { useRef, useState } from "react";
import type { DbtPlanningMilestone, DbtPlanningUpdateMilestone } from "@/api/generated/model";
import { usePlanningCreateMilestone, usePlanningUpdateMilestone } from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { invalidNameReason, planErrorMessage } from "./planUi";

/** New milestone or edit one: title, description and an optional due date. */
export function MilestoneDialog({
  ws,
  milestone,
  onOpenChange,
}: {
  ws: string;
  milestone?: DbtPlanningMilestone;
  onOpenChange: (open: boolean) => void;
}) {
  const create = usePlanningCreateMilestone(ws);
  const update = usePlanningUpdateMilestone(ws);
  const [title, setTitle] = useState(milestone?.title ?? "");
  const [description, setDescription] = useState(milestone?.description ?? "");
  const [dueDate, setDueDate] = useState(milestone?.due_date ?? "");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const composing = useRef(false);
  const editing = milestone !== undefined;
  const initial = {
    title: milestone?.title ?? "",
    description: milestone?.description ?? "",
    due: milestone?.due_date ?? "",
  };
  useUnsavedChangesWarning(title !== initial.title || description !== initial.description || dueDate !== initial.due);

  const submit = async () => {
    if (busy) return;
    const cleanTitle = title.trim();
    if (!cleanTitle) {
      setError("Add a title.");
      return;
    }
    const invalid = invalidNameReason("milestone", cleanTitle);
    if (invalid) {
      setError(invalid);
      return;
    }
    setError(null);
    setBusy(true);
    try {
      if (milestone) {
        const patch: DbtPlanningUpdateMilestone = {};
        if (cleanTitle !== initial.title) patch.title = cleanTitle;
        if (description !== initial.description) patch.description = description;
        const nextDue = dueDate || null;
        if (nextDue !== (initial.due || null)) patch.due_date = nextDue;
        if (Object.keys(patch).length === 0) {
          onOpenChange(false);
          return;
        }
        await update.mutateAsync({
          workspace: ws,
          milestone: milestone.id,
          data: patch,
        });
      } else {
        await create.mutateAsync({
          workspace: ws,
          data: {
            title: cleanTitle,
            ...(description.trim() ? { description } : {}),
            ...(dueDate ? { due_date: dueDate } : {}),
          },
        });
      }
      onOpenChange(false);
    } catch (e) {
      setError(planErrorMessage(e, "Could not save the milestone. Try again."));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{editing ? "Edit milestone" : "New milestone"}</DialogTitle>
          <DialogDescription className="sr-only">
            Write a title, an optional description and an optional due date.
          </DialogDescription>
        </DialogHeader>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          {error ? (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <div className="grid gap-1.5">
            <Label htmlFor="milestone-title">Title</Label>
            <Input
              id="milestone-title"
              aria-label="Title"
              autoFocus
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              onCompositionStart={() => {
                composing.current = true;
              }}
              onCompositionEnd={() => {
                composing.current = false;
              }}
              onKeyDown={(event) => {
                if (event.key !== "Enter") return;
                if (event.nativeEvent.isComposing || composing.current || event.keyCode === 229) {
                  event.preventDefault();
                  return;
                }
                event.preventDefault();
                void submit();
              }}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="milestone-description">Description</Label>
            <Textarea
              id="milestone-description"
              aria-label="Description"
              rows={4}
              value={description}
              onChange={(event) => setDescription(event.target.value)}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="milestone-due-date">Due date</Label>
            <Input
              id="milestone-due-date"
              aria-label="Due date"
              type="date"
              value={dueDate}
              onChange={(event) => setDueDate(event.target.value)}
            />
          </div>
          <DialogFooter className="gap-2">
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" disabled={busy}>
              {editing ? "Save" : "Create"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
