import { useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, type LucideIcon } from "lucide-react";
import type { DbtChangeRequestDetailDto, DbtCrAuthor } from "@/api/generated/model";
import { useDbtListCrCommits } from "@/api/generated/dbt/dbt";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { ApiError } from "@/api/client";
import { BackLink } from "@/components/layout/DetailHeader";
import { PageTitle } from "@/components/layout/PageTitle";
import { crLabel } from "@/routes/dbt/changes/crStatus";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { deliveryText } from "@/routes/pipelines/planning/planUi";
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

/** The title the host has now, carried by a `change_request_text_stale` refusal. */
function titleNow(e: unknown): string | undefined {
  if (!(e instanceof ApiError) || dbtErrorKind(e) !== "change_request_text_stale") return undefined;
  const title = (e.body as { details?: { title?: unknown } } | undefined)?.details?.title;
  return typeof title === "string" ? title : undefined;
}

/** The title with its Edit, in place. */
function Title({ cr, onRename }: { cr: DbtChangeRequestDetailDto; onRename?: (title: string, expected: string) => Promise<void> }) {
  // `from`: the title the draft was made from, or the newer one a refused save showed.
  const [edit, setEdit] = useState<{ draft: string; from: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  if (!edit || !onRename) {
    return (
      <div className="flex min-w-0 flex-1 basis-64 items-start gap-2">
        <PageTitle className="min-w-0 break-words">
          {cr.title} <span className="font-light text-muted-foreground">{crLabel(cr.number)}</span>
        </PageTitle>
        {onRename ? (
          <Button
            variant="ghost"
            size="sm"
            aria-label="Edit title"
            onClick={() => {
              setError(null);
              setEdit({ draft: cr.title, from: cr.title });
            }}
          >
            Edit
          </Button>
        ) : null}
      </div>
    );
  }

  async function save(e: { draft: string; from: string }) {
    const title = e.draft.trim();
    if (!title) {
      setError("A pull request needs a title.");
      return;
    }
    if (title === e.from) {
      setEdit(null);
      return;
    }
    setSaving(true);
    setError(null);
    try {
      await onRename?.(title, e.from);
      setEdit(null);
    } catch (refused) {
      const theirs = titleNow(refused);
      if (theirs === undefined) {
        setError(dbtErrorMessage(refused, "Could not save the title."));
      } else {
        setEdit({ draft: e.draft, from: theirs });
        setError(`The title changed since you opened it, to “${theirs}”. Save again to replace it, or Cancel to keep it.`);
      }
    } finally {
      setSaving(false);
    }
  }

  return (
    <form
      className="min-w-0 flex-1 basis-64 space-y-2"
      onSubmit={(ev) => {
        ev.preventDefault();
        void save(edit);
      }}
    >
      <Input aria-label="Title" autoFocus value={edit.draft} maxLength={256} onChange={(ev) => setEdit({ ...edit, draft: ev.target.value })} />
      {error ? (
        <Alert variant="destructive" role="alert">
          <AlertDescription className="break-words">{error}</AlertDescription>
        </Alert>
      ) : null}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={saving} aria-label="Save title">
          Save
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={() => setEdit(null)}>
          Cancel
        </Button>
      </div>
    </form>
  );
}

/** The top of a pull request: its title and number, its state, and who wants to merge what into what. */
export function PrHeader({
  back,
  cr,
  commits,
  actions,
  onRename,
  pullHref,
}: {
  back: { to: string; label: string };
  cr: DbtChangeRequestDetailDto;
  commits: { text: string; one: boolean } | null;
  actions?: ReactNode;
  /** Set for who may edit an open pull request. */
  onRename?: (title: string, expected: string) => Promise<void>;
  /** The page of another pull request of the same dbt project. */
  pullHref: (number: number) => string;
}) {
  const state: PrState = cr.status === "open" && cr.draft ? "draft" : cr.status;
  const look = STATE_LOOK[state];
  const what = commits ? `${commits.text} commit${commits.one ? "" : "s"}` : "commits";
  // Only the person the merge is recorded under is said to have merged.
  const merger = cr.timeline.items.find((e) => e.kind === "merged")?.actor;
  const who = cr.status === "merged" ? (merger ? personName(merger) : null) : authorName(cr.author);
  const stage = cr.status === "merged" ? deliveryText(cr) : null;
  const revertedBy = cr.delivery === "reverted" ? cr.reverted_by : null;
  const verb = cr.status === "merged" ? `merged ${what} into` : `wants to merge ${what} into`;
  const branch = (name: string) => <code className="inline-block max-w-full break-all rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-foreground">{name}</code>;
  return (
    <header className="mb-4">
      <div className="mb-1">
        <BackLink to={back.to}>{back.label}</BackLink>
      </div>
      <div className="flex flex-wrap-reverse items-start gap-3">
        <Title cr={cr} onRename={onRename} />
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
      {stage ? (
        <p data-testid="cr-delivery" className="mt-2 text-sm text-muted-foreground">
          {revertedBy === null ? (
            stage
          ) : (
            <>
              Reverted by{" "}
              <Link to={pullHref(revertedBy)} className="font-medium text-foreground underline">
                #{revertedBy}
              </Link>
            </>
          )}
        </p>
      ) : null}
    </header>
  );
}
