import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { getDbtListReleasesQueryKey, useDbtCreateRelease } from "@/api/generated/dbt/dbt";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";

const FULL_SHA = /^[0-9a-f]{40}$/i;

/** The reason a commit id cannot be sent, or null. The server checks that the commit exists. */
export function shaProblem(sha: string): string | null {
  const v = sha.trim();
  if (v === "") return "Enter the commit SHA.";
  if (!FULL_SHA.test(v)) return "Use the full 40-character commit SHA (letters a to f and digits).";
  return null;
}

/**
 * Create a release from one commit (`POST …/releases`, `dbt:release:create`). P4.1 has no list of
 * recent commits to pick from, so the SHA is typed or pasted. CI creates releases on its own later.
 */
export function CreateReleaseDialog({ ws, projectId, onClose }: { ws: string; projectId: string; onClose: () => void }) {
  const qc = useQueryClient();
  const create = useDbtCreateRelease();
  const [sha, setSha] = useState("");
  const [error, setError] = useState<string | null>(null);
  const problem = shaProblem(sha);

  async function onSubmit(e: FormEvent) {
    e.preventDefault();
    setError(null);
    if (problem) {
      setError(problem);
      return;
    }
    try {
      const res = await create.mutateAsync({ workspace: ws, id: projectId, data: { sha: sha.trim().toLowerCase() } });
      await qc.invalidateQueries({ queryKey: getDbtListReleasesQueryKey(ws, projectId) });
      toast.success(res.status === 201 ? `Release ${res.data.label} created` : "Release created");
      onClose();
    } catch (err) {
      setError(dbtErrorMessage(err, "Could not create the release."));
    }
  }

  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>Create release</DialogTitle>
          <DialogDescription>A release freezes one commit of the project so every environment can run exactly that code.</DialogDescription>
        </DialogHeader>
        <form onSubmit={onSubmit} className="space-y-4" noValidate>
          <div className="space-y-1.5">
            <Label htmlFor="release-sha">Commit SHA</Label>
            <Input
              id="release-sha"
              value={sha}
              onChange={(e) => setSha(e.target.value)}
              className="font-mono text-xs focus-visible:ring-2 focus-visible:ring-ring"
              placeholder="40 characters"
              spellCheck={false}
              autoComplete="off"
              maxLength={40}
            />
            <p className="text-xs text-muted-foreground">Copy it from Develop → Git, or from your Git host.</p>
          </div>
          {error ? (
            <Alert variant="destructive" role="alert">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={create.isPending}>
              {create.isPending ? "Creating…" : "Create release"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
