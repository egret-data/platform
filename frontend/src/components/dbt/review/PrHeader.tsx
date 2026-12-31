import type { ReactNode } from "react";
import { GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, type LucideIcon } from "lucide-react";
import type { DbtChangeRequestDetailDto, DbtCrAuthor } from "@/api/generated/model";
import { useDbtListCrCommits } from "@/api/generated/dbt/dbt";
import { BackLink } from "@/components/layout/DetailHeader";
import { PageTitle } from "@/components/layout/PageTitle";
import { crLabel } from "@/routes/dbt/changes/crStatus";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { cn } from "@/lib/utils";

type PrState = "open" | "draft" | "merged" | "closed";

const STATE_LOOK: Record<PrState, { label: string; icon: LucideIcon; className: string }> = {
  open: { label: "Open", icon: GitPullRequest, className: "bg-issue-open text-issue-open-foreground" },
  draft: { label: "Draft", icon: GitPullRequestDraft, className: "bg-issue-neutral text-issue-neutral-foreground" },
  merged: { label: "Merged", icon: GitMerge, className: "bg-issue-closed text-issue-closed-foreground" },
  closed: { label: "Closed", icon: GitPullRequestClosed, className: "bg-destructive text-white dark:bg-destructive/60" },
};

export const authorName = (author: DbtCrAuthor) => (author.user ? personName(author.user) : (author.host_login ?? "Unknown"));

/** How many commits the Commits tab found. It asks the host, so this only reads what that tab loaded. */
export function useKnownCommitCount(ws: string, projectId: string, n: number): { text: string; one: boolean } | null {
  const q = useDbtListCrCommits(ws, projectId, n, { query: { enabled: false, retry: false } });
  const data = q.data?.status === 200 ? q.data.data : undefined;
  if (!data) return null;
  return { text: `${data.items.length}${data.truncated ? "+" : ""}`, one: data.items.length === 1 && !data.truncated };
}

/** The top of a pull request: its title and number, its state, and who wants to merge what into what. */
export function PrHeader({
  back,
  cr,
  commits,
  actions,
}: {
  back: { to: string; label: string };
  cr: DbtChangeRequestDetailDto;
  commits: { text: string; one: boolean } | null;
  actions?: ReactNode;
}) {
  const state: PrState = cr.status === "open" && cr.draft ? "draft" : cr.status;
  const look = STATE_LOOK[state];
  const what = commits ? `${commits.text} commit${commits.one ? "" : "s"}` : "commits";
  // Only the person the merge is recorded under is said to have merged.
  const merger = cr.timeline.items.find((e) => e.kind === "merged")?.actor;
  const who = cr.status === "merged" ? (merger ? personName(merger) : null) : authorName(cr.author);
  const verb = cr.status === "merged" ? `merged ${what} into` : `wants to merge ${what} into`;
  const branch = (name: string) => <code className="inline-block max-w-full break-all rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-foreground">{name}</code>;
  return (
    <header className="mb-4">
      <div className="mb-1">
        <BackLink to={back.to}>{back.label}</BackLink>
      </div>
      <div className="flex flex-wrap-reverse items-start gap-3">
        <PageTitle className="min-w-0 flex-1 basis-64 break-words">
          {cr.title} <span className="font-light text-muted-foreground">{crLabel(cr.number)}</span>
        </PageTitle>
        {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <span data-testid="cr-state" className={cn("inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-sm font-semibold", look.className)}>
          <look.icon aria-hidden="true" className="size-4" />
          {look.label}
        </span>
        <p className="min-w-0 flex-1 basis-64 text-sm text-muted-foreground">
          {who ? (
            <>
              <strong className="font-semibold text-foreground">{who}</strong> {verb}
            </>
          ) : (
            `Merged ${commits ? `${what} ` : ""}into`
          )}{" "}
          {branch(cr.base_branch)} from {branch(cr.head_branch)}
        </p>
      </div>
    </header>
  );
}
