import type { ReactNode } from "react";
import { CircleCheck, CircleSlash, CircleX, Clock, type LucideIcon } from "lucide-react";
import type { DbtGateRequirement, DbtRequirementStatus } from "@/api/generated/model";
import { REQ_LABEL, scrubIds, waitingId, waitingText } from "@/components/dbt/review/reviewStatus";

const STATUS_LOOK: Record<DbtRequirementStatus, { icon: LucideIcon; className: string }> = {
  met: { icon: CircleCheck, className: "text-success" },
  unmet: { icon: CircleX, className: "text-destructive" },
  pending: { icon: Clock, className: "text-highlight" },
  blocked: { icon: CircleSlash, className: "text-destructive" },
  skipped: { icon: CircleSlash, className: "text-muted-foreground" },
};

/** One rule of the merge box: the icon of its state, its name, what the server says, and its fix. */
export function PrRuleRow({ r, hideFixText, action }: { r: DbtGateRequirement; hideFixText?: boolean; action?: ReactNode }) {
  const look = STATUS_LOOK[r.status];
  return (
    <li className="flex flex-wrap items-start gap-3 px-4 py-3" data-testid={`req-${r.id}`}>
      <look.icon className={`mt-0.5 size-5 shrink-0 ${look.className}`} aria-hidden />
      <div className="min-w-0 flex-1 basis-48">
        <p className="break-words text-sm font-semibold">
          {r.title} <span className="sr-only">{REQ_LABEL[r.status]}</span>
        </p>
        <p className="text-xs text-muted-foreground">{scrubIds(r.summary)}</p>
        {r.waiting_on.length > 0 && r.status !== "met" ? (
          <p className="text-xs text-muted-foreground" data-testid={`waiting-${r.id}`}>
            Waiting on{" "}
            {r.waiting_on.map((w, i) => (
              <span key={i} title={waitingId(w) ? `User id ${waitingId(w)}` : undefined}>
                {i > 0 ? ", " : ""}
                {waitingText(w)}
              </span>
            ))}
          </p>
        ) : null}
        {r.fix && r.status !== "met" && !hideFixText ? <p className="text-xs">{r.fix.text}</p> : null}
      </div>
      {action ? <div className="shrink-0">{action}</div> : null}
    </li>
  );
}

export interface MergeLine {
  id: "reviews" | "checks" | "conflicts";
  title: string;
  text: string;
  /** The rules of this line that still stop it; when there are any, they are shown instead. */
  open: DbtGateRequirement[];
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

/** The first lines of the merge box, in this order: reviews, checks, conflicts. A rule the policy skips is not counted. */
export function mergeLines(requirements: readonly DbtGateRequirement[]): MergeLine[] {
  const group = (match: (id: string) => boolean) => requirements.filter((r) => r.status !== "skipped" && match(r.id));
  const stopping = (rs: DbtGateRequirement[]) => rs.filter((r) => r.status !== "met");
  const reviews = group((id) => id === "approvals" || id === "no_changes_requested" || id.startsWith("owners:"));
  const checks = group((id) => id.startsWith("checks:"));
  const conflicts = group((id) => id === "mergeable");
  const approvals = reviews.find((r) => r.id === "approvals")?.evidence.have ?? 0;
  const lines: MergeLine[] = [];
  if (reviews.length > 0) {
    lines.push({ id: "reviews", title: approvals > 0 ? "Changes approved" : "No review is required", text: plural(approvals, "approving review") + ".", open: stopping(reviews) });
  }
  if (checks.length > 0) lines.push({ id: "checks", title: "All checks have passed", text: plural(checks.length, "successful check"), open: stopping(checks) });
  if (conflicts.length > 0) lines.push({ id: "conflicts", title: "No conflicts with base branch", text: "Merging can be performed automatically.", open: stopping(conflicts) });
  return lines;
}
