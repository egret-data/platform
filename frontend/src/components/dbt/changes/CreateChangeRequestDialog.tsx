import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { Checkbox } from "@/components/ui/checkbox";
import { getDbtListChangeRequestsQueryKey, useDbtCreateChangeRequest, useDbtGitPush } from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";

/**
 * Create a change request from a branch. The branch must already be on the remote: when the server
 * says it is not (`branch_not_on_remote`) the dialog offers Push, which needs the Studio session
 * (`canPush`), and creates the request again once the push went through.
 */
export function CreateChangeRequestDialog({
  ws,
  projectId,
  branch,
  defaultBase,
  open,
  onOpenChange,
  onCreated,
  canPush,
  initialDescription = "",
}: {
  ws: string;
  projectId: string;
  branch: string;
  defaultBase: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (cr: DbtChangeRequestDto) => void;
  /** The Studio session can push the branch; without one the dialog can only say so. */
  canPush: boolean;
  initialDescription?: string;
}) {
  const qc = useQueryClient();
  const create = useDbtCreateChangeRequest();
  const push = useDbtGitPush();
  const [title, setTitle] = useState(branch.replace(/[-_/]+/g, " ").trim());
  const [description, setDescription] = useState(initialDescription);
  const [base, setBase] = useState(defaultBase);
  const [draft, setDraft] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const needsPush = dbtErrorKind(error) === "branch_not_on_remote";
  const busy = create.isPending || push.isPending;
  const titleProblem = title.trim() === "" ? "Give the pull request a title." : null;

  async function submit() {
    setError(null);
    try {
      const r = await create.mutateAsync({
        workspace: ws,
        id: projectId,
        data: { branch, base: base.trim() || null, title: title.trim(), description: description.trim() || null, draft },
      });
      if (r.status !== 201) throw new Error("Unexpected answer from the server.");
      await qc.invalidateQueries({ queryKey: getDbtListChangeRequestsQueryKey(ws, projectId) });
      toast.success(`Pull request #${r.data.number} created`);
      onCreated(r.data);
    } catch (e) {
      setError(e);
    }
  }

  async function pushAndRetry() {
    setError(null);
    try {
      await push.mutateAsync({ workspace: ws, id: projectId, data: {} });
    } catch (e) {
      setError(e);
      return;
    }
    toast.success(`Pushed ${branch}`);
    await submit();
  }

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    if (!titleProblem && !busy) void submit();
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={onSubmit} className="space-y-4">
          <DialogHeader>
            <DialogTitle>Open a pull request</DialogTitle>
            <DialogDescription>
              Opens a pull request for <span className="font-mono">{branch}</span> on the Git host and starts CI on it.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-1.5">
            <Label htmlFor="cr-title">Title</Label>
            <Input id="cr-title" value={title} onChange={(e) => setTitle(e.target.value)} autoFocus aria-invalid={titleProblem ? true : undefined} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="cr-desc">Description (optional)</Label>
            <Textarea id="cr-desc" rows={4} value={description} onChange={(e) => setDescription(e.target.value)} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="cr-base">Base branch</Label>
            <Input id="cr-base" className="font-mono" value={base} onChange={(e) => setBase(e.target.value)} />
          </div>
          <div className="flex items-center gap-2">
            <Checkbox id="cr-draft" checked={draft} onCheckedChange={(v) => setDraft(v === true)} />
            <Label htmlFor="cr-draft" className="font-normal">
              Open as a draft
            </Label>
          </div>
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>
                {dbtErrorMessage(error, "Could not create the pull request.")}
                {needsPush && !canPush ? " Push it from the Studio's Git panel." : null}
              </AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            {needsPush && canPush ? (
              <Button type="button" disabled={busy} onClick={() => void pushAndRetry()}>
                {push.isPending ? "Pushing…" : "Push branch and create"}
              </Button>
            ) : (
              <Button type="submit" disabled={busy || titleProblem !== null} title={titleProblem ?? undefined}>
                {create.isPending ? "Creating…" : "Create pull request"}
              </Button>
            )}
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
