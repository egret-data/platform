import { useState } from "react";
import { Link } from "react-router-dom";
import { ChevronDown, Search, X } from "lucide-react";
import type { DbtPlanningIssue, DbtPlanningIssueDetail } from "@/api/generated/model";
import { usePlanningIssues, useUpdatePlanningIssue } from "@/api/planning";
import { Button } from "@/components/ui/button";
import { IconButton } from "@/components/ui/icon-button";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { PersonAvatar, PullRequestIcon, StateIcon, SubIssueProgress } from "./IssueBadges";
import { NewIssueDialog } from "./NewIssueDialog";
import { deliveryText, issuePath, planErrorMessage, pullRequestName } from "./planUi";

function excludedNumbers(issue: DbtPlanningIssueDetail, items: readonly DbtPlanningIssue[]): Set<number> {
  const parentOf = new Map<number, number | null>();
  for (const item of items) parentOf.set(item.number, item.parent);
  parentOf.set(issue.number, issue.parent?.number ?? null);
  for (const child of issue.children) parentOf.set(child.number, issue.number);
  const excluded = new Set<number>([issue.number]);
  let ancestor = issue.parent?.number ?? null;
  while (ancestor !== null && !excluded.has(ancestor)) {
    excluded.add(ancestor);
    ancestor = parentOf.get(ancestor) ?? null;
  }
  let frontier = [issue.number];
  while (frontier.length > 0) {
    const next: number[] = [];
    for (const [number, parent] of parentOf) {
      if (parent !== null && frontier.includes(parent) && !excluded.has(number)) {
        excluded.add(number);
        next.push(number);
      }
    }
    frontier = next;
  }
  return excluded;
}

function AddExistingIssue({ ws, issue, onAdd }: { ws: string; issue: DbtPlanningIssueDetail; onAdd: (n: number) => Promise<boolean> }) {
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const term = search.trim();
  const found = usePlanningIssues(ws, term, open);
  const items = found.data?.pages.flatMap((page) => page.items) ?? [];
  const excluded = excludedNumbers(issue, items);
  const options = items.filter((item) => !excluded.has(item.number));

  const pick = async (number: number) => {
    setOpen(false);
    setSearch("");
    await onAdd(number);
  };

  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (!next) setSearch("");
      }}
    >
      <PopoverTrigger asChild>
        <Button type="button" variant="outline" size="sm" className="gap-1">
          Add existing issue
          <ChevronDown aria-hidden="true" className="size-3.5" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-80 p-2">
        <div className="grid gap-2 border-b border-border pb-2">
          <p className="text-sm font-semibold">Add existing issue</p>
          <div className="relative">
            <Search aria-hidden="true" className="pointer-events-none absolute left-2 top-2.5 size-3.5 text-muted-foreground" />
            <Input
              aria-label="Search issues to add"
              placeholder="Search issues"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              className="h-8 pl-7"
            />
          </div>
        </div>
        <div role="menu" className="mt-1 max-h-72 overflow-y-auto">
          {options.length === 0 ? (
            <p className="px-2 py-3 text-sm text-muted-foreground">
              {found.isFetching ? "Searching…" : "Nothing to choose"}
            </p>
          ) : (
            options.map((item) => (
              <button
                key={item.number}
                type="button"
                role="menuitem"
                onClick={() => void pick(item.number)}
                className="flex w-full items-start gap-2 rounded-sm px-2 py-1.5 text-left text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
              >
                <span className="pt-0.5">
                  <StateIcon issue={item} size={14} />
                </span>
                <span className="min-w-0">
                  <span className="block break-words">{item.title}</span>
                  <span className="block text-xs text-muted-foreground">{item.key}</span>
                </span>
              </button>
            ))
          )}
        </div>
      </PopoverContent>
    </Popover>
  );
}

export function SubIssues({ ws, issue, canEdit }: { ws: string; issue: DbtPlanningIssueDetail; canEdit: boolean }) {
  const update = useUpdatePlanningIssue(ws);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [newOpen, setNewOpen] = useState(false);

  const setParent = async (child: number, parent: number | null): Promise<boolean> => {
    if (busy) return false;
    setBusy(true);
    setError(null);
    try {
      await update.mutateAsync({ workspace: ws, n: child, data: { parent } });
      return true;
    } catch (e) {
      setError(planErrorMessage(e, "Could not change the sub-issues. Try again."));
      return false;
    } finally {
      setBusy(false);
    }
  };

  return (
    <section data-name="Sub-issues" className="rounded-md border border-border">
      <h2 className="flex h-11 flex-wrap items-center gap-2 px-4 font-semibold">
        Sub-issues
        <SubIssueProgress counts={issue.sub_issues} variant="of" />
      </h2>
      {issue.children.map((child) => {
        const prs = child.pull_requests;
        return (
          <div
            key={child.number}
            data-name={`sub ${child.key}`}
            className="flex min-w-0 flex-wrap items-center gap-2 border-t border-border px-4 py-2"
          >
            <StateIcon issue={child} />
            <Link
              to={issuePath(ws, child.number)}
              className="min-w-0 break-words text-sm hover:text-primary hover:underline"
            >
              {child.title.trim() || "Deleted issue"}
            </Link>
            <span className="shrink-0 text-xs text-muted-foreground">{child.key}</span>
            <SubIssueProgress counts={child.sub_issues} />
            <span className="ml-auto flex flex-wrap items-center gap-3">
              {prs === null ? (
                child.pull_requests_count > 0 ? (
                  <span className="text-xs text-muted-foreground">
                    {child.pull_requests_count} linked pull request{child.pull_requests_count === 1 ? "" : "s"}
                  </span>
                ) : null
              ) : prs.length > 0 ? (
                prs.map((pr) => {
                  const stage = deliveryText(pr);
                  return (
                    <Link
                      key={`${pr.project.id}-${pr.number}`}
                      to={pr.href}
                      title={stage ? `${pr.title} · ${stage}` : pr.title}
                      aria-label={`${pullRequestName(pr.state, stage)}, #${pr.number}`}
                      className="inline-flex items-center gap-1 text-xs text-muted-foreground hover:underline"
                    >
                      <PullRequestIcon state={pr.state} delivery={stage} />
                      #{pr.number}
                    </Link>
                  );
                })
              ) : null}
              <span className="flex -space-x-1.5">
                {child.assignees.map((person) => (
                  <PersonAvatar
                    key={person.id}
                    person={person}
                    className="h-5 w-5 ring-2 ring-background"
                  />
                ))}
              </span>
              {canEdit ? (
                <IconButton
                  aria-label={`Remove ${child.key} from sub-issues`}
                  disabled={busy}
                  onClick={() => void setParent(child.number, null)}
                >
                  <X aria-hidden="true" className="size-3.5" />
                </IconButton>
              ) : null}
            </span>
          </div>
        );
      })}
      {error ? (
        <p role="alert" className="border-t border-border px-4 py-2 text-sm text-destructive">
          {error}
        </p>
      ) : null}
      {canEdit ? (
        <div className="flex flex-wrap items-center gap-2 border-t border-border p-2">
          <Button type="button" variant="outline" size="sm" onClick={() => setNewOpen(true)}>
            Create sub-issue
          </Button>
          <AddExistingIssue ws={ws} issue={issue} onAdd={(n) => setParent(n, issue.number)} />
        </div>
      ) : null}
      {newOpen ? <NewIssueDialog ws={ws} parent={issue.number} onOpenChange={(open) => !open && setNewOpen(false)} /> : null}
    </section>
  );
}
