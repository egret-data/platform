import { useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import type { DbtPlanningIssueDetail, DbtPlanningIssueType } from "@/api/generated/model";
import { DbtPlanningIssueType as ISSUE_TYPES } from "@/api/generated/model";
import { useCreatePlanningIssue } from "@/api/planning";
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
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { MentionTextarea } from "@/components/mentions/MentionTextarea";
import { issueMentionFinder } from "./mentions";
import { TYPE_LABEL, issuePath, planErrorMessage } from "./planUi";

const NO_TYPE = "none";

export function NewIssueDialog({
  ws,
  parent,
  onOpenChange,
}: {
  ws: string;
  parent?: number;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const create = useCreatePlanningIssue(ws);
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [type, setType] = useState<DbtPlanningIssueType | "">(parent !== undefined ? "task" : "");
  const [titleError, setTitleError] = useState<string | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const busy = useRef(false);
  const mentioning = useRef(false);
  const composing = useRef(false);

  const submit = async () => {
    if (busy.current) return;
    const cleanTitle = title.trim();
    if (!cleanTitle) {
      setTitleError("Add a title.");
      return;
    }
    setTitleError(null);
    setSubmitError(null);
    busy.current = true;
    try {
      const response = await create.mutateAsync({
        workspace: ws,
        data: {
          title: cleanTitle,
          ...(description ? { description } : {}),
          ...(type ? { type } : {}),
          ...(parent !== undefined ? { parent } : {}),
        },
      });
      const created = (response as { data: DbtPlanningIssueDetail }).data;
      onOpenChange(false);
      navigate(issuePath(ws, created.number));
    } catch (error) {
      setSubmitError(planErrorMessage(error, "Could not create the issue. Try again."));
    } finally {
      busy.current = false;
    }
  };

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent
        onEscapeKeyDown={(event) => {
          if (mentioning.current) event.preventDefault();
        }}
      >
        <DialogHeader>
          <DialogTitle>{parent !== undefined ? "Create sub-issue" : "Create new issue"}</DialogTitle>
          <DialogDescription className="sr-only">Write a title, an optional description and a type.</DialogDescription>
        </DialogHeader>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            void submit();
          }}
        >
          {submitError ? (
            <Alert variant="destructive">
              <AlertDescription>{submitError}</AlertDescription>
            </Alert>
          ) : null}
          <div className="grid gap-1.5">
            <Label htmlFor="new-issue-title">Add a title</Label>
            <Input
              id="new-issue-title"
              value={title}
              autoFocus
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
              aria-invalid={titleError ? true : undefined}
              aria-describedby={titleError ? "new-issue-title-error" : undefined}
            />
            {titleError ? (
              <p id="new-issue-title-error" role="alert" className="text-xs text-destructive">
                {titleError}
              </p>
            ) : null}
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="new-issue-description">Add a description</Label>
            <MentionTextarea
              find={issueMentionFinder(ws)}
              onPickerOpen={(open) => {
                mentioning.current = open;
              }}
              id="new-issue-description"
              rows={6}
              value={description}
              onChange={setDescription}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="new-issue-type">Type</Label>
            <Select
              value={type || NO_TYPE}
              onValueChange={(value) => setType(value === NO_TYPE ? "" : (value as DbtPlanningIssueType))}
            >
              <SelectTrigger id="new-issue-type" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NO_TYPE}>No type</SelectItem>
                {(Object.values(ISSUE_TYPES) as DbtPlanningIssueType[]).map((value) => (
                  <SelectItem key={value} value={value}>
                    {TYPE_LABEL[value]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <DialogFooter className="gap-2">
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit">Create</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
