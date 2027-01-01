import type { DbtPlanningIssue, DbtPlanningIssueType, DbtPlanningLabel, DbtPlanningLabelColor, DbtPlanningPerson, DbtPlanningPullState, DbtPlanningSubIssueCounts } from "@/api/generated/model";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { cn } from "@/lib/utils";
import { CircleCheck, CircleDot, CircleSlash, GitMerge, GitPullRequest } from "lucide-react";
import { REASON_LABEL, TYPE_LABEL, labelName, personName, pullRequestName } from "./planUi";

/** "Open", "Closed", "Closed as not planned" or "Closed as duplicate" (FE-A11Y-4). */
export function issueStateText(issue: Pick<DbtPlanningIssue, "state" | "close_reason">): string {
  if (issue.state !== "closed") return "Open";
  if (issue.close_reason && issue.close_reason !== "completed") return `Closed as ${REASON_LABEL[issue.close_reason]}`;
  return "Closed";
}

export function StateIcon({ issue, size = 16 }: { issue: Pick<DbtPlanningIssue, "state" | "close_reason">; size?: number }) {
  const label = issueStateText(issue);
  const closed = issue.state === "closed";
  const completed = closed && (!issue.close_reason || issue.close_reason === "completed");
  const Icon = !closed ? CircleDot : completed ? CircleCheck : CircleSlash;
  return (
    <span role="img" aria-label={label} className="inline-flex shrink-0 items-center">
      <Icon
        aria-hidden="true"
        width={size}
        height={size}
        className={!closed ? "text-success" : completed ? "text-issue-closed" : "text-muted-foreground"}
      />
    </span>
  );
}

/** The issue's state as GitHub and the mock draw it: a solid green Open, purple Closed, neutral other. */
export function IssueStateBadge({
  issue,
  className,
}: {
  issue: Pick<DbtPlanningIssue, "state" | "close_reason">;
  className?: string;
}) {
  const closed = issue.state === "closed";
  const completed = closed && (!issue.close_reason || issue.close_reason === "completed");
  const Icon = !closed ? CircleDot : completed ? CircleCheck : CircleSlash;
  return (
    <span
      data-name="state"
      className={cn(
        "inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-sm font-semibold",
        !closed
          ? "bg-issue-open text-issue-open-foreground"
          : completed
            ? "bg-issue-closed text-issue-closed-foreground"
            : "bg-issue-neutral text-issue-neutral-foreground",
        className,
      )}
    >
      <Icon aria-hidden="true" className="size-4" />
      {issueStateText(issue)}
    </span>
  );
}

const TYPE_TONE: Record<DbtPlanningIssueType, string> = {
  bug: "border-destructive/50 bg-destructive/10",
  feature: "border-primary/50 bg-primary/10",
  task: "border-highlight/60 bg-highlight/15",
};

export function TypeBadge({ type, className }: { type: DbtPlanningIssueType | null | undefined; className?: string }) {
  if (!type) return null;
  return (
    <span
      className={cn(
        "inline-block rounded-full border px-2 text-xs font-semibold leading-[18px] text-foreground",
        TYPE_TONE[type],
        className,
      )}
    >
      {TYPE_LABEL[type]}
    </span>
  );
}

const LABEL_TONE: Record<DbtPlanningLabelColor, string> = {
  gray: "bg-label-gray text-label-gray-foreground",
  red: "bg-label-red text-label-red-foreground",
  orange: "bg-label-orange text-label-orange-foreground",
  yellow: "bg-label-yellow text-label-yellow-foreground",
  green: "bg-label-green text-label-green-foreground",
  teal: "bg-label-teal text-label-teal-foreground",
  blue: "bg-label-blue text-label-blue-foreground",
  purple: "bg-label-purple text-label-purple-foreground",
};

export function LabelChip({ label, className }: { label: Pick<DbtPlanningLabel, "name" | "color">; className?: string }) {
  return (
    <span
      className={cn(
        "inline-block rounded-full px-2 text-xs font-semibold leading-5",
        LABEL_TONE[label.color],
        className,
      )}
    >
      {labelName(label)}
    </span>
  );
}

/** The sub-issue ring: closed of all, as "1 / 3" in the list or "1 of 3" on the page. */
export function SubIssueProgress({
  counts,
  variant = "slash",
  className,
}: {
  counts: DbtPlanningSubIssueCounts;
  variant?: "slash" | "of";
  className?: string;
}) {
  if (counts.total <= 0) return null;
  const ratio = counts.total > 0 ? counts.closed / counts.total : 0;
  const label = `${counts.closed} of ${counts.total} sub-issues closed`;
  return (
    <span
      role="img"
      aria-label={label}
      title="Sub-issues"
      className={cn(
        "inline-flex items-center gap-1 rounded-full border border-border px-2 text-xs font-semibold leading-5 text-muted-foreground",
        className,
      )}
    >
      <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true" className="-rotate-90">
        <circle cx="7" cy="7" r="5" fill="none" strokeWidth="2.5" className="stroke-border" />
        <circle
          cx="7"
          cy="7"
          r="5"
          fill="none"
          strokeWidth="2.5"
          strokeDasharray={`${31.4 * ratio} 32`}
          className="stroke-primary"
        />
      </svg>
      <span className="tabular-nums">
        {counts.closed} {variant === "of" ? "of" : "/"} {counts.total}
      </span>
    </span>
  );
}

function presenceIndex(id: string): number {
  let hash = 0;
  for (let i = 0; i < id.length; i++) hash = (hash * 31 + id.charCodeAt(i)) >>> 0;
  return hash % 8;
}

export function PersonAvatar({
  person,
  decorative = false,
  className,
}: {
  person: DbtPlanningPerson;
  decorative?: boolean;
  className?: string;
}) {
  const name = personName(person);
  const initial = name.charAt(0).toUpperCase();
  const index = presenceIndex(person.id);
  const style = { backgroundColor: `var(--presence-${index})`, color: "var(--presence-ink)" };
  return (
    <Avatar
      role={decorative ? undefined : "img"}
      aria-hidden={decorative ? "true" : undefined}
      aria-label={decorative ? undefined : name}
      title={decorative ? undefined : name}
      className={cn("h-5 w-5 shrink-0", className)}
      style={style}
    >
      <AvatarFallback className="bg-transparent text-xs font-semibold" style={{ color: "var(--presence-ink)" }}>
        {initial}
      </AvatarFallback>
    </Avatar>
  );
}

const PULL_ICON_CLASS: Record<DbtPlanningPullState, string> = {
  open: "text-success",
  draft: "text-muted-foreground",
  merged: "text-primary",
  closed: "text-destructive",
};

export function PullRequestIcon({
  state,
  delivery,
  name,
  size = 14,
}: {
  state: DbtPlanningPullState;
  delivery?: string | null;
  /** Replaces the name made of state and stage, for an icon that stands for several. */
  name?: string;
  size?: number;
}) {
  const label = name ?? pullRequestName(state, delivery);
  const Icon = state === "merged" ? GitMerge : GitPullRequest;
  return (
    <span role="img" aria-label={label} className="inline-flex shrink-0 items-center">
      <Icon aria-hidden="true" width={size} height={size} className={PULL_ICON_CLASS[state]} />
    </span>
  );
}
