import type { DbtGitSummaryDto } from "@/api/generated/model";

/**
 * What the Git actions button offers, from the session's git summary (spec §7:
 * "state-driven: Pull / Commit and sync / Create branch"), the way dbt Studio
 * does it:
 *
 * - on a protected branch with changes you cannot commit, so the button is
 *   **Create branch** (the commit would be refused with 422 `protected_branch`);
 * - on any other branch with changes it is **Commit and sync** (commit, then push);
 * - clean and behind the remote it is **Pull**; clean and ahead it is **Push**;
 * - clean and level there is nothing to do.
 *
 * Pull comes before everything on a branch that is behind with no changes, and
 * stays in the menu otherwise.
 */
export type GitPrimaryKind = "create_branch" | "commit_sync" | "pull" | "push" | "none";

export interface GitPrimary {
  kind: GitPrimaryKind;
  label: string;
  /** Why nothing is offered, for a disabled button (FE-ACTION-4). */
  reason?: string;
}

export function gitPrimaryAction(git: DbtGitSummaryDto | null | undefined): GitPrimary {
  if (!git) return { kind: "none", label: "Git actions", reason: "The session has not reported its git status yet." };
  if (git.changed > 0) {
    return git.protected_branch
      ? { kind: "create_branch", label: "Create branch" }
      : { kind: "commit_sync", label: "Commit and sync" };
  }
  if (git.behind > 0) return { kind: "pull", label: "Pull" };
  if (git.ahead > 0) return { kind: "push", label: "Push" };
  return { kind: "none", label: "Git actions", reason: "Nothing to commit, pull or push." };
}

/** The secondary menu: which entries are enabled, and why not when they are not. */
export interface GitMenuItem {
  id: "pull" | "push" | "create_branch" | "revert" | "prune";
  label: string;
  disabled: boolean;
  reason?: string;
}

export function gitMenu(git: DbtGitSummaryDto | null | undefined): GitMenuItem[] {
  const none = !git;
  const waiting = "The session has not reported its git status yet.";
  return [
    { id: "pull", label: "Pull from remote", disabled: none, reason: none ? waiting : undefined },
    {
      id: "push",
      label: "Push",
      disabled: none || git.ahead === 0,
      reason: none ? waiting : git.ahead === 0 ? "No commits to push." : undefined,
    },
    { id: "create_branch", label: "Create branch…", disabled: none, reason: none ? waiting : undefined },
    {
      id: "revert",
      label: "Revert all changes",
      disabled: none || git.changed === 0,
      reason: none ? waiting : git.changed === 0 ? "There are no changes to revert." : undefined,
    },
    { id: "prune", label: "Prune deleted branches", disabled: none, reason: none ? waiting : undefined },
  ];
}
