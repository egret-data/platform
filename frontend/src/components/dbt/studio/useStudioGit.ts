import { useCallback } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  useDbtGitBranches,
  useDbtGitCheckout,
  useDbtGitCommit,
  useDbtGitCreateBranch,
  useDbtGitPrune,
  useDbtGitPull,
  useDbtGitPush,
  useDbtGitRevert,
  useDbtGitStatus,
} from "@/api/generated/dbt/dbt";
import { dbtErrorKind } from "../dbtErrors";
import { invalidateSession, useNotReadyRefresh } from "./session";

/** What a git action ended in, so the caller can pick the right next step. */
export type GitResult =
  | { ok: true; message?: string | null }
  | { ok: false; protectedBranch: boolean; error: unknown; stage?: "commit" | "push" };

/**
 * Git status, branches and the actions on them. A commit the server refuses on
 * the default branch (422 `protected_branch`) is a RESULT, not a toast: the UI
 * invites creating a new branch instead.
 */
export function useStudioGit(ws: string, id: string, onFilesChanged: () => void) {
  const qc = useQueryClient();
  const notReady = useNotReadyRefresh(ws, id);
  const status = useDbtGitStatus(ws, id, { query: { retry: false } });
  const branches = useDbtGitBranches(ws, id, { query: { retry: false } });
  const commit = useDbtGitCommit();
  const push = useDbtGitPush();
  const pull = useDbtGitPull();
  const createBranch = useDbtGitCreateBranch();
  const checkout = useDbtGitCheckout();
  const revert = useDbtGitRevert();
  const prune = useDbtGitPrune();

  const refresh = useCallback(async () => {
    await invalidateSession(qc, ws, id, "");
  }, [qc, ws, id]);

  const run = useCallback(
    async <T extends { status: number; data: unknown }>(
      fn: () => Promise<T>,
      opts: { filesChanged?: boolean } = {},
    ): Promise<GitResult> => {
      try {
        const r = await fn();
        await refresh();
        if (opts.filesChanged) onFilesChanged();
        const m = (r.data as { message?: string | null } | undefined)?.message;
        return { ok: true, message: m };
      } catch (error) {
        notReady(error);
        return { ok: false, protectedBranch: dbtErrorKind(error) === "protected_branch", error };
      }
    },
    [refresh, onFilesChanged, notReady],
  );

  return {
    status: status.data?.status === 200 ? status.data.data : null,
    branches: branches.data?.status === 200 ? branches.data.data : null,
    commit: (message: string, paths?: string[]) =>
      run(() => commit.mutateAsync({ workspace: ws, id, data: { message, paths: paths ?? null } })),
    /** Commit, then push: "Commit and sync". Stops at the first refusal. */
    commitAndSync: async (message: string, paths?: string[]): Promise<GitResult> => {
      const c = await run(() => commit.mutateAsync({ workspace: ws, id, data: { message, paths: paths ?? null } }));
      if (!c.ok) return c;
      const p = await run(() => push.mutateAsync({ workspace: ws, id, data: {} }));
      // The commit is already made: a failed push is its own stage, so the UI can offer a retry of the push only.
      return p.ok ? p : { ...p, stage: "push" };
    },
    push: () => run(() => push.mutateAsync({ workspace: ws, id, data: {} })),
    pull: () => run(() => pull.mutateAsync({ workspace: ws, id, data: {} }), { filesChanged: true }),
    createBranch: (name: string, from?: string) =>
      run(() => createBranch.mutateAsync({ workspace: ws, id, data: { name, from: from ?? null } }), { filesChanged: true }),
    checkout: (branch: string) =>
      run(() => checkout.mutateAsync({ workspace: ws, id, data: { branch } }), { filesChanged: true }),
    revert: (paths?: string[]) =>
      run(() => revert.mutateAsync({ workspace: ws, id, data: { paths: paths ?? null } }), { filesChanged: true }),
    prune: () => run(() => prune.mutateAsync({ workspace: ws, id })),
    busy:
      commit.isPending || push.isPending || pull.isPending || createBranch.isPending || checkout.isPending || revert.isPending || prune.isPending,
  };
}

export type StudioGit = ReturnType<typeof useStudioGit>;
