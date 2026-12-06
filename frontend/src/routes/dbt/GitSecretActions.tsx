import { useState, type FormEvent } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import {
  getDbtListGitSecretsQueryKey,
  useDbtCreateGitSecret,
  useDbtDeleteGitSecret,
} from "@/api/generated/dbt/dbt";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";

type Kind = "token" | "deploy_key";

/**
 * Create and delete a workspace git credential from the project form's picker. The value is write-only:
 * it is sent once and never shown again, and the field is emptied the moment the request is sent.
 */
export function GitSecretActions({
  ws,
  canManage,
  selected,
  selectedName,
  onCreated,
  onDeleted,
}: {
  ws: string;
  canManage: boolean;
  /** The picker's current secret id, or null for "None". */
  selected: string | null;
  selectedName: string | null;
  onCreated: (id: string) => void;
  onDeleted: () => void;
}) {
  const qc = useQueryClient();
  // The request carries the secret value. react-query keeps a finished mutation's `variables` until gcTime
  // (5 min), so the value would sit in the cache after we cleared the field: gcTime 0 drops it as soon as
  // reset() detaches the observer.
  const create = useDbtCreateGitSecret({ mutation: { gcTime: 0 } });
  const remove = useDbtDeleteGitSecret({ mutation: { gcTime: 0 } });
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [name, setName] = useState("");
  const [kind, setKind] = useState<Kind>("token");
  const [username, setUsername] = useState("");
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);

  if (!canManage) return null;

  function reset() {
    setName("");
    setKind("token");
    setUsername("");
    setValue("");
    setError(null);
  }

  async function onSubmit(e: FormEvent) {
    // The dialog is portalled but React still bubbles its submit to the project form around it.
    e.preventDefault();
    e.stopPropagation();
    setError(null);
    if (!name.trim()) return setError("Name is required.");
    if (kind === "token" && !username.trim()) return setError("Username is required for a token.");
    if (!value) return setError(kind === "token" ? "Paste the personal access token." : "Paste the private key.");
    const sent = value;
    setValue("");
    try {
      const res = await create.mutateAsync({
        workspace: ws,
        data: { name: name.trim(), kind, username: kind === "token" ? username.trim() : null, value: sent },
      });
      await qc.invalidateQueries({ queryKey: getDbtListGitSecretsQueryKey(ws) });
      toast.success("Git secret created");
      if (res.status === 201) onCreated(res.data.id);
      setAdding(false);
      reset();
    } catch (err) {
      // The value was cleared above: it is never kept after a failure, so the user pastes it again.
      setError(dbtErrorMessage(err, "Could not create the git secret."));
    } finally {
      create.reset();
    }
  }

  async function onDelete() {
    if (!selected) return;
    try {
      await remove.mutateAsync({ workspace: ws, id: selected });
      await qc.invalidateQueries({ queryKey: getDbtListGitSecretsQueryKey(ws) });
      toast.success("Git secret deleted");
      onDeleted();
    } catch (err) {
      if (dbtErrorKind(err) === "not_found") {
        await qc.invalidateQueries({ queryKey: getDbtListGitSecretsQueryKey(ws) });
        onDeleted();
      }
      toast.error(dbtErrorMessage(err, "Could not delete the git secret."));
    } finally {
      remove.reset();
    }
  }

  return (
    <>
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant="outline" size="sm" onClick={() => setAdding(true)}>
          Add git secret
        </Button>
        {selected ? (
          <Button type="button" variant="ghost" size="sm" onClick={() => setDeleting(true)}>
            Delete {selectedName ?? "secret"}
          </Button>
        ) : null}
      </div>

      <Dialog
        open={adding}
        onOpenChange={(o) => {
          setAdding(o);
          if (!o) reset();
        }}
      >
        <DialogContent>
          <form onSubmit={onSubmit} className="space-y-4" aria-label="New git secret">
            <DialogHeader>
              <DialogTitle>Add git secret</DialogTitle>
              <DialogDescription>
                A credential for a private repository. Its value is stored encrypted and cannot be shown again.
              </DialogDescription>
            </DialogHeader>
            {error ? (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            ) : null}
            <div className="space-y-1.5">
              <Label htmlFor="gs-name">Name</Label>
              <Input id="gs-name" value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="gs-kind">Kind</Label>
              <Select value={kind} onValueChange={(v) => setKind(v as Kind)}>
                <SelectTrigger id="gs-kind" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="token">Token (HTTPS)</SelectItem>
                  <SelectItem value="deploy_key">Deploy key (SSH)</SelectItem>
                </SelectContent>
              </Select>
            </div>
            {kind === "token" ? (
              <div className="space-y-1.5">
                <Label htmlFor="gs-username">Username</Label>
                <Input id="gs-username" value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" />
              </div>
            ) : null}
            <div className="space-y-1.5">
              <Label htmlFor="gs-value">{kind === "token" ? "Personal access token" : "Private key"}</Label>
              {kind === "token" ? (
                <Input id="gs-value" type="password" value={value} onChange={(e) => setValue(e.target.value)} autoComplete="new-password" />
              ) : (
                <Textarea id="gs-value" value={value} onChange={(e) => setValue(e.target.value)} rows={6} className="font-mono" autoComplete="off" spellCheck={false} />
              )}
              <p className="text-xs text-muted-foreground">Write-only: it is never shown again, here or anywhere else.</p>
            </div>
            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => setAdding(false)}>
                Cancel
              </Button>
              <Button type="submit" disabled={create.isPending}>
                {create.isPending ? "Creating…" : "Create"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <ConfirmDeleteDialog
        open={deleting}
        onOpenChange={setDeleting}
        title="Delete git secret"
        description={
          <>
            Delete <strong>{selectedName}</strong>? Projects cannot use it afterwards. It is refused while a project still uses it.
          </>
        }
        confirmText={selectedName ?? "delete"}
        onConfirm={onDelete}
      />
    </>
  );
}
