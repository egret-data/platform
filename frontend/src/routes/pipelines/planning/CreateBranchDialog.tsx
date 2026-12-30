import { useRef, useState, type FormEvent } from "react";
import type { DbtPlanningProjectRef } from "@/api/generated/model";
import { usePlanningCreateBranch } from "@/api/planning";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { planErrorMessage } from "./planUi";

/** Mount it to open it: the fields start from the props. */
export function CreateBranchDialog({
  ws,
  issueNumber,
  projects,
  suggestedName,
  onClose,
  onCreated,
  onCloseAutoFocus,
}: {
  ws: string;
  issueNumber: number;
  projects: DbtPlanningProjectRef[];
  suggestedName: string;
  onClose: () => void;
  onCreated?: () => void;
  onCloseAutoFocus?: (event: Event) => void;
}) {
  const create = usePlanningCreateBranch(ws);
  const [name, setName] = useState(suggestedName);
  const [project, setProject] = useState(projects.length === 1 ? projects[0]!.id : "");
  const [error, setError] = useState<string | null>(null);
  // `isPending` reaches the button a tick late, so a double click needs its own guard.
  const sending = useRef(false);
  const problem = project === "" ? "Choose a dbt project." : null;

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (problem || sending.current) return;
    sending.current = true;
    setError(null);
    try {
      await create.mutateAsync({
        workspace: ws,
        n: issueNumber,
        data: { project_id: project, name: name.trim() || undefined },
      });
      onCreated?.();
      onClose();
    } catch (failure) {
      setError(planErrorMessage(failure, "Could not create the branch."));
    } finally {
      sending.current = false;
    }
  }

  return (
    <Dialog open onOpenChange={(open) => (open ? undefined : onClose())}>
      <DialogContent onCloseAutoFocus={onCloseAutoFocus}>
        <form onSubmit={(e) => void submit(e)} className="space-y-4">
          <DialogHeader>
            <DialogTitle>Create a branch</DialogTitle>
            <DialogDescription>
              Starts from the default branch on GitHub. The first pull request opened from it is linked to this issue.
            </DialogDescription>
          </DialogHeader>
          {projects.length > 1 ? (
            <div className="space-y-1.5">
              <Label htmlFor="branch-project">dbt project</Label>
              <Select value={project} onValueChange={setProject}>
                <SelectTrigger id="branch-project" className="w-full">
                  <SelectValue placeholder="Choose a dbt project" />
                </SelectTrigger>
                <SelectContent>
                  {projects.map((p) => (
                    <SelectItem key={p.id} value={p.id}>
                      {p.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          ) : null}
          <div className="space-y-1.5">
            <Label htmlFor="branch-name">Branch name</Label>
            <Input
              id="branch-name"
              className="font-mono"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoFocus
              autoComplete="off"
              spellCheck={false}
              aria-invalid={error ? true : undefined}
              aria-describedby={error ? "branch-name-error" : undefined}
            />
            {error ? (
              <p id="branch-name-error" role="alert" className="text-xs text-destructive">
                {error}
              </p>
            ) : null}
          </div>
          <DialogFooter className="gap-2">
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={create.isPending || problem !== null} title={problem ?? undefined}>
              {create.isPending ? "Creating…" : "Create branch"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
