import { Check, Clock, Eye, X, type LucideIcon } from "lucide-react";
import type { DbtCrReview, DbtMergeGate, DbtReviewVerdict } from "@/api/generated/model";
import { waitingText } from "@/components/dbt/review/reviewStatus";
import { PersonAvatar } from "@/routes/pipelines/planning/IssueBadges";
import { personName } from "@/routes/dbt/deploy/deployStatus";

const MARK: Record<DbtReviewVerdict, { icon: LucideIcon; label: string; className: string }> = {
  approve: { icon: Check, label: "Approved", className: "text-success" },
  request_changes: { icon: X, label: "Asked for changes", className: "text-destructive" },
  comment: { icon: Eye, label: "Commented", className: "text-muted-foreground" },
};
const AWAITING = { icon: Clock, label: "Awaiting review", className: "text-highlight" };

interface Row {
  key: string;
  name: string;
  why: string;
  mark: { icon: LucideIcon; label: string; className: string };
}

/** One row per person who reviewed: their newest verdict, a comment never hiding a verdict. */
function reviewed(reviews: readonly DbtCrReview[]): Row[] {
  const byPerson = new Map<string, DbtCrReview>();
  for (const r of [...reviews].sort((a, b) => a.submitted_at.localeCompare(b.submitted_at))) {
    const key = r.reviewer.user?.id ?? `@${r.reviewer.host_login ?? ""}`;
    if (r.verdict === "comment" && byPerson.has(key)) continue;
    byPerson.set(key, r);
  }
  return [...byPerson].map(([key, r]) => ({
    key,
    name: r.reviewer.user ? personName(r.reviewer.user) : `@${r.reviewer.host_login ?? "unknown"}`,
    why: r.state === "stale" ? "Out of date" : r.state === "dismissed" ? "Dismissed" : "",
    mark: r.state === "dismissed" ? { ...MARK.comment, label: "Dismissed" } : MARK[r.verdict],
  }));
}

/**
 * Who reviewed and, while the pull request is open, who the merge rules are waiting on. Read only:
 * asking a person comes later.
 */
export function Reviewers({ gate, reviews, open }: { gate: DbtMergeGate | undefined; reviews: readonly DbtCrReview[] | undefined; open: boolean }) {
  const done = reviewed(reviews ?? []);
  const names = new Set(done.map((r) => r.name));
  const waiting: Row[] = ((open && gate?.requirements) || [])
    .filter((r) => r.status !== "met" && (r.id === "approvals" || r.id.startsWith("owners:") || r.id === "no_changes_requested"))
    .flatMap((r) => r.waiting_on.map((w) => ({ key: `${r.id}:${waitingText(w)}`, name: waitingText(w), why: r.title, mark: AWAITING })))
    .filter((r) => !names.has(r.name));
  const rows = [...done, ...waiting];
  const canReview = gate?.viewer?.can_review ?? false;
  return (
    <section aria-labelledby="reviewers-h" className="space-y-2">
      <h2 id="reviewers-h" className="text-base font-semibold">
        Reviewers
      </h2>
      {rows.length === 0 ? (
        !open && reviews?.length === 0 ? null : (
        <p className="text-sm text-muted-foreground">{!open ? "" : gate ? "Nobody is being waited on." : "Loading the merge rules…"}</p>
        )
      ) : (
        <ul className="grid gap-2" data-testid="reviewer-list">
          {rows.map((r) => (
            <li key={r.key} className="flex items-center gap-2 text-sm">
              <PersonAvatar person={{ id: r.key, display_name: r.name.replace(/^@/, "") }} decorative />
              <span className="min-w-0 flex-1 break-words">
                <span className="font-semibold">{r.name}</span>
                {r.why ? <span className="block text-xs text-muted-foreground">{r.why}</span> : null}
              </span>
              <span role="img" aria-label={r.mark.label} title={r.mark.label} className="inline-flex shrink-0">
                <r.mark.icon aria-hidden="true" className={`size-4 ${r.mark.className}`} />
              </span>
            </li>
          ))}
        </ul>
      )}
      {reviews?.length === 0 ? (
        <p className="text-sm text-muted-foreground" data-testid="reviews-empty">
          {!open ? "No reviews." : canReview ? "No reviews yet. Be the first." : "No reviews yet. Reviewers will show here."}
        </p>
      ) : null}
    </section>
  );
}
