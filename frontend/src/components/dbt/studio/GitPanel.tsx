import { useState } from "react";
import { toast } from "sonner";
import { Link, useLocation } from "react-router-dom";
import { ChevronDown, GitBranch, Lock } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import {
  AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { DbtGitSummaryDto } from "@/api/generated/model";
import { dbtErrorMessage, pushFailure } from "../dbtErrors";
import { gitMenu, gitPrimaryAction } from "../gitActions";
import type { GitResult, StudioGit } from "./useStudioGit";

const FLAG_CLASS: Record<string, string> = {
  M: "text-warning",
  A: "text-success",
  D: "text-destructive",
  "?": "text-muted-foreground",
};

/** A git ref name a person can type: no spaces, no `..`, no leading dash. Git itself has the last word. */
export function validateBranchName(name: string): string | null {
  const n = name.trim();
  if (n === "") return "Enter a branch name.";
  if (/\s/.test(n)) return "A branch name cannot contain spaces. Use dashes.";
  if (n.startsWith("-") || n.includes("..") || /[~^:?*[\\]/.test(n) || n.endsWith("/") || n.endsWith(".lock")) {
    return "That is not a valid branch name.";
  }
  return null;
}

export function GitPanel({
  git,
  summary,
  onOpenDiff,
  activeDiff,
}: {
  git: StudioGit;
  summary: DbtGitSummaryDto | null;
  onOpenDiff: (path: string) => void;
  activeDiff: string | null;
}) {
  const [dialog, setDialog] = useState<null | "commit" | "branch" | "revert">(null);
  const [protectedNote, setProtectedNote] = useState(false);
  /** The commit went through but the push did not: the next submit only pushes. */
  const [pushPending, setPushPending] = useState(false);
  const { pathname } = useLocation();
  const settingsTo = pathname.replace(/\/studio(\/.*)?$/, "/settings");
  const primary = gitPrimaryAction(summary);
  const menu = gitMenu(summary);
  const changes = git.status?.changes ?? [];

  const report = (r: GitResult, ok: string) => {
    if (r.ok) toast.success(r.message || ok);
    else toast.error(dbtErrorMessage(r.error, "The git action failed."));
  };

  const runPrimary = async () => {
    switch (primary.kind) {
      case "commit_sync":
        setProtectedNote(false);
        setDialog("commit");
        break;
      case "create_branch":
        setProtectedNote(true);
        setDialog("branch");
        break;
      case "pull":
        report(await git.pull(), "Pulled");
        break;
      case "push":
        report(await git.push(), "Pushed");
        break;
    }
  };

  const runMenu = async (id: string) => {
    if (id === "pull") report(await git.pull(), "Pulled");
    else if (id === "push") report(await git.push(), "Pushed");
    else if (id === "create_branch") {
      setProtectedNote(false);
      setDialog("branch");
    } else if (id === "revert") setDialog("revert");
    else if (id === "prune") report(await git.prune(), "Pruned stale branches");
  };

  const branchNames = Array.from(new Set((git.branches?.branches ?? []).map((b) => b.name)));
  const current = git.branches?.current ?? summary?.branch ?? "";

  return (
    <section aria-label="Git" className="flex min-h-0 flex-col border-b">
      <div className="space-y-2 p-2">
        <div className="flex items-center gap-1.5">
          <GitBranch className="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden />
          <Select
            value={current}
            onValueChange={async (b) => {
              if (b !== current) report(await git.checkout(b), `Switched to ${b}`);
            }}
            disabled={git.busy}
          >
            <SelectTrigger aria-label="Branch" className="h-8 min-w-0 flex-1 font-mono text-xs">
              <SelectValue placeholder="Branch" />
            </SelectTrigger>
            <SelectContent>
              {(branchNames.length ? branchNames : current ? [current] : []).map((b) => (
                <SelectItem key={b} value={b} className="font-mono text-xs">
                  {b}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {summary?.protected_branch ? (
            <span title="Protected branch: commits go on a branch of your own" className="text-muted-foreground">
              <Lock className="h-4 w-4" aria-label="Protected branch" />
            </span>
          ) : null}
        </div>

        <div className="flex gap-1">
          <Button
            size="sm"
            className="h-8 flex-1"
            disabled={primary.kind === "none" || git.busy}
            title={primary.reason}
            onClick={runPrimary}
          >
            {primary.label}
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button size="sm" variant="outline" className="h-8 w-8 p-0" aria-label="More git actions">
                <ChevronDown className="h-4 w-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {menu.map((m) => (
                <DropdownMenuItem key={m.id} disabled={m.disabled} title={m.reason} onSelect={() => runMenu(m.id)}>
                  {m.label}
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
        {summary && (summary.ahead > 0 || summary.behind > 0) ? (
          <p className="text-xs text-muted-foreground">
            {summary.ahead > 0 ? `${summary.ahead} ahead` : null}
            {summary.ahead > 0 && summary.behind > 0 ? " · " : null}
            {summary.behind > 0 ? `${summary.behind} behind` : null}
          </p>
        ) : null}
      </div>

      <div className="min-h-0 overflow-y-auto border-t" data-testid="dbt-changes">
        <h2 className="px-2 pt-2 text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Changes{changes.length ? ` (${changes.length})` : ""}
        </h2>
        {changes.length === 0 ? (
          <p className="px-2 py-2 text-xs text-muted-foreground">No changes.</p>
        ) : (
          <ul className="max-h-48 py-1">
            {changes.map((c) => (
              <li key={c.path}>
                <button
                  type="button"
                  onClick={() => onOpenDiff(c.path)}
                  aria-current={activeDiff === c.path ? "true" : undefined}
                  title={c.path}
                  className={
                    "flex w-full items-center gap-2 px-2 py-1 text-left text-xs hover:bg-accent " +
                    (activeDiff === c.path ? "bg-accent" : "")
                  }
                >
                  <span className={`w-3 shrink-0 text-center font-mono font-semibold ${FLAG_CLASS[c.status] ?? ""}`} aria-label={`Status ${c.status}`}>
                    {c.status}
                  </span>
                  <span className="min-w-0 flex-1 truncate font-mono">{c.path}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>

      <CommitDialog
        open={dialog === "commit"}
        count={changes.length}
        pushPending={pushPending}
        settingsTo={settingsTo}
        onClose={() => setDialog(null)}
        onSubmit={async (message) => {
          const r = pushPending ? await git.push() : await git.commitAndSync(message);
          if (r.ok) {
            toast.success(pushPending ? "Pushed" : r.message || "Committed and pushed");
            setPushPending(false);
            setDialog(null);
            return null;
          }
          if (pushPending || r.stage === "push") {
            setPushPending(true);
            const f = pushFailure(r.error);
            return { text: f.message, detail: f.detail, credentialHint: f.credential !== false };
          }
          if (r.protectedBranch) {
            // The summary can lag the server: ask for a branch instead of a dead end.
            setProtectedNote(true);
            setDialog("branch");
            return null;
          }
          return { text: dbtErrorMessage(r.error, "The commit failed.") };
        }}
      />
      <BranchDialog
        open={dialog === "branch"}
        protectedNote={protectedNote}
        from={current}
        onClose={() => setDialog(null)}
        onSubmit={async (name) => {
          const r = await git.createBranch(name);
          if (r.ok) {
            toast.success(`Created ${name}`);
            setDialog(changes.length ? "commit" : null);
            return null;
          }
          return dbtErrorMessage(r.error, "The branch could not be created.");
        }}
      />
      <AlertDialog open={dialog === "revert"} onOpenChange={(o) => !o && setDialog(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Revert all changes?</AlertDialogTitle>
            <AlertDialogDescription>
              {changes.length} changed file{changes.length === 1 ? "" : "s"} go back to the last commit. This cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              onClick={async () => {
                report(await git.revert(), "Reverted");
                setDialog(null);
              }}
            >
              Revert
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}

type CommitFailure = { text: string; detail?: string | null; credentialHint?: boolean };

function CommitDialog({
  open, count, pushPending, settingsTo, onClose, onSubmit,
}: {
  open: boolean;
  count: number;
  pushPending: boolean;
  settingsTo: string;
  onClose: () => void;
  /** Resolves to what went wrong, or null when done. */
  onSubmit: (message: string) => Promise<CommitFailure | null>;
}) {
  const [message, setMessage] = useState("");
  const [error, setError] = useState<CommitFailure | null>(null);
  const [busy, setBusy] = useState(false);
  // The count is taken when the dialog opens: a commit empties the change list while the dialog still shows.
  const [frozen, setFrozen] = useState(count);
  const [wasOpen, setWasOpen] = useState(open);
  if (open !== wasOpen) {
    setWasOpen(open);
    if (open) setFrozen(count);
  }
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            setBusy(true);
            setError(null);
            const err = await onSubmit(message.trim());
            setBusy(false);
            if (err) setError(err);
            else setMessage("");
          }}
        >
          <DialogHeader>
            <DialogTitle>Commit and sync</DialogTitle>
            <DialogDescription>
              {pushPending
                ? "Your changes are committed. Push them to the remote."
                : `Commits ${frozen} changed file${frozen === 1 ? "" : "s"} and pushes them.`}
            </DialogDescription>
          </DialogHeader>
          <div className="my-4 space-y-2">
            <Label htmlFor="dbt-commit-message">Commit message</Label>
            <Textarea id="dbt-commit-message" value={message} onChange={(e) => setMessage(e.target.value)} rows={3} autoFocus disabled={pushPending} />
            {error ? (
              <Alert variant="destructive">
                <AlertDescription>
                  <p>{error.text}</p>
                  {error.credentialHint ? (
                    <p className="mt-2">
                      <Link className="font-medium underline" to={settingsTo}>
                        Open project settings to attach a git credential
                      </Link>
                    </p>
                  ) : null}
                  {error.detail ? (
                    <details className="mt-2">
                      <summary className="cursor-pointer text-xs">Details from git</summary>
                      <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap text-xs">{error.detail}</pre>
                    </details>
                  ) : null}
                </AlertDescription>
              </Alert>
            ) : null}
          </div>
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={(message.trim() === "" && !pushPending) || busy}>
              {busy ? (pushPending ? "Pushing…" : "Committing…") : pushPending ? "Try push again" : "Commit and sync"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function BranchDialog({
  open, protectedNote, from, onClose, onSubmit,
}: {
  open: boolean;
  protectedNote: boolean;
  from: string;
  onClose: () => void;
  onSubmit: (name: string) => Promise<string | null>;
}) {
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const invalid = name === "" ? null : validateBranchName(name);
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            const v = validateBranchName(name);
            if (v) return setError(v);
            setBusy(true);
            setError(null);
            const err = await onSubmit(name.trim());
            setBusy(false);
            if (err) setError(err);
            else setName("");
          }}
        >
          <DialogHeader>
            <DialogTitle>Create branch</DialogTitle>
            <DialogDescription>
              {protectedNote
                ? `${from || "This branch"} is protected, so changes cannot be committed to it. Create a branch of your own; your changes come with you.`
                : `A new branch from ${from || "the current branch"}.`}
            </DialogDescription>
          </DialogHeader>
          <div className="my-4 space-y-2">
            <Label htmlFor="dbt-branch-name">Branch name</Label>
            <Input id="dbt-branch-name" value={name} onChange={(e) => setName(e.target.value)} placeholder="feature/orders-revenue" autoFocus />
            {invalid || error ? <p className="text-xs text-destructive">{invalid ?? error}</p> : null}
          </div>
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={name.trim() === "" || !!invalid || busy}>
              {busy ? "Creating…" : "Create branch"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
