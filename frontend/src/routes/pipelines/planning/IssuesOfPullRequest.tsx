import { useState } from "react";
import { Link } from "react-router-dom";
import { Plus, X } from "lucide-react";
import type { DbtPlanningIssue } from "@/api/generated/model";
import { useDbtIssuesOfPullRequest } from "@/api/generated/dbt/dbt";
import {
  planningKeys,
  usePlanningIssues,
  usePlanningLinkPullRequest,
  usePlanningUnlinkPullRequest,
} from "@/api/planning";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { StateIcon, issueStateText } from "./IssueBadges";
import { issuePath, planErrorMessage } from "./planUi";

function linkageSentence(merged: boolean, items: readonly { issue: { state: string } }[]): string | null {
  if (items.length === 0) return null;
  if (!merged) return "Successfully merging this pull request may close these issues.";
  const open = items.filter((item) => item.issue.state !== "closed").length;
  if (open === 0) return "These issues were closed by this pull request.";
  if (open === items.length) return "These issues were not closed by this pull request.";
  return "Some of these issues were not closed by this pull request.";
}

/** Linked issues on a pull request (spec 7.1, 10.6): the sentence, the list, add and remove. */
export function IssuesOfPullRequest({
  ws,
  projectId,
  crNumber,
  merged,
}: {
  ws: string;
  projectId: string;
  crNumber: number;
  merged: boolean;
}) {
  const can = useWorkspacePermission();
  const canPlan = can("dbt:plan:read");
  const canWrite = can("dbt:plan:write");
  const link = usePlanningLinkPullRequest(ws);
  const unlink = usePlanningUnlinkPullRequest(ws);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [error, setError] = useState<string | null>(null);
  const q = useDbtIssuesOfPullRequest(ws, projectId, crNumber, {
    query: {
      retry: false,
      enabled: canPlan,
      queryKey: planningKeys.ofPullRequest(ws, projectId, crNumber) as never,
    },
  });
  const issuesQ = usePlanningIssues(ws, search.trim(), open && canWrite && canPlan);
  const links = q.data?.status === 200 ? q.data.data : undefined;
  const busy = link.isPending || unlink.isPending;

  if (!canPlan) return null;

  const linkedNumbers = new Set((links?.items ?? []).map((item) => item.issue.number));
  const candidates = (issuesQ.data?.pages.flatMap((page) => page.items) ?? [])
    .filter((issue) => !linkedNumbers.has(issue.number))
    .slice(0, 20);

  const run = async (action: () => Promise<unknown>, fallback: string) => {
    setError(null);
    try {
      await action();
      setOpen(false);
    } catch (e) {
      setError(planErrorMessage(e, fallback));
    }
  };

  const add = (issue: DbtPlanningIssue) =>
    void run(
      () => link.mutateAsync({ workspace: ws, n: issue.number, project: projectId, cr: crNumber }),
      "Could not link the issue.",
    );

  const remove = (number: number, key: string) =>
    void run(
      () => unlink.mutateAsync({ workspace: ws, n: number, project: projectId, cr: crNumber }),
      `Could not unlink ${key}.`,
    );

  return (
    <section data-name="Linked issues" className="space-y-2">
      <div className="flex items-center justify-between gap-2">
        <h2 className="text-base font-semibold">Linked issues</h2>
        {links?.can_edit && canWrite ? (
          <Popover open={open} onOpenChange={setOpen}>
            <PopoverTrigger asChild>
              <IconButton aria-label="Link an issue">
                <Plus aria-hidden="true" className="size-4" />
              </IconButton>
            </PopoverTrigger>
            <PopoverContent align="end" className="w-80 p-2">
              <Label htmlFor="cr-issue-search" className="sr-only">
                Search issues
              </Label>
              <Input
                id="cr-issue-search"
                aria-label="Search issues"
                placeholder="Search issues"
                value={search}
                onChange={(event) => setSearch(event.target.value)}
              />
              <div role="menu" className="mt-2 max-h-72 overflow-y-auto">
                {issuesQ.isLoading ? (
                  <p className="px-2 py-3 text-sm text-muted-foreground">Searching…</p>
                ) : issuesQ.isError ? (
                  <p role="alert" className="px-2 py-3 text-sm text-destructive">
                    {planErrorMessage(issuesQ.error, "Could not search issues. Try again.")}
                  </p>
                ) : candidates.length === 0 ? (
                  <p className="px-2 py-3 text-sm text-muted-foreground">No issues to link</p>
                ) : (
                  candidates.map((issue) => (
                    <button
                      key={issue.number}
                      type="button"
                      disabled={busy}
                      onClick={() => add(issue)}
                      className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent disabled:opacity-70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                    >
                      <StateIcon issue={issue} size={14} />
                      <span className="min-w-0 truncate">
                        {issue.key} {issue.title.trim() || "Deleted issue"}
                      </span>
                    </button>
                  ))
                )}
              </div>
            </PopoverContent>
          </Popover>
        ) : null}
      </div>
      {q.isError ? (
        <div className="grid gap-2">
          <Alert variant="destructive">
            <AlertDescription>{errorText(q.error, "Could not load the linked issues.")}</AlertDescription>
          </Alert>
          <Button type="button" variant="outline" size="sm" className="justify-self-start" onClick={() => void q.refetch()}>
            Retry
          </Button>
        </div>
      ) : !links ? (
        <Skeleton className="h-16 w-full" />
      ) : (
        <>
          {(() => {
            const sentence = linkageSentence(merged, links.items);
            return sentence ? <p className="text-sm text-muted-foreground">{sentence}</p> : null;
          })()}
          {links.items.length === 0 ? (
            <p className="text-sm text-muted-foreground">No linked issues.</p>
          ) : (
            <ul className="grid gap-2">
              {links.items.map((item) => (
                <li key={item.issue.number} className="flex items-start gap-2 text-sm">
                  <span className="mt-0.5 inline-flex shrink-0">
                    <StateIcon issue={item.issue} size={16} />
                  </span>
                  <div className="min-w-0 flex-1">
                    <Link
                      to={issuePath(ws, item.issue.number)}
                      className="break-words font-medium hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                    >
                      {item.issue.key} {item.issue.title.trim() || "Deleted issue"}
                    </Link>
                    <span className="ml-1 text-xs text-muted-foreground">{issueStateText(item.issue)}</span>
                    {item.from_description ? (
                      <span className="mt-0.5 block text-xs text-muted-foreground">
                        Linked by the description. Edit it to remove the link.
                      </span>
                    ) : null}
                  </div>
                  {!item.from_description && links.can_edit && canWrite ? (
                    <IconButton
                      aria-label={`Unlink ${item.issue.key}`}
                      disabled={busy}
                      onClick={() => remove(item.issue.number, item.issue.key)}
                    >
                      <X aria-hidden="true" className="size-4" />
                    </IconButton>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
        </>
      )}
      {error ? (
        <p role="alert" className="text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </section>
  );
}
