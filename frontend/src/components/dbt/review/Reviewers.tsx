import type { DbtMergeGate } from "@/api/generated/model";
import { waitingText } from "@/components/dbt/review/reviewStatus";

/** Who the merge rules are waiting on. Read only: asking a person comes later. */
export function Reviewers({ gate, noReviews }: { gate: DbtMergeGate | undefined; noReviews: boolean }) {
  const reviewers = (gate?.requirements ?? [])
    .filter((r) => r.status !== "met" && (r.id === "approvals" || r.id.startsWith("owners:") || r.id === "no_changes_requested"))
    .flatMap((r) => r.waiting_on.map((w) => ({ key: `${r.id}:${waitingText(w)}`, text: waitingText(w), why: r.title })));
  const canReview = gate?.viewer.can_review ?? false;
  return (
    <section aria-labelledby="reviewers-h" className="space-y-2">
      <h2 id="reviewers-h" className="text-base font-semibold">
        Reviewers
      </h2>
      {reviewers.length === 0 ? (
        <p className="text-sm text-muted-foreground">{gate ? "Nobody is being waited on." : "Loading the merge rules…"}</p>
      ) : (
        <ul className="flex flex-wrap gap-2" data-testid="reviewer-list">
          {reviewers.map((r) => (
            <li key={r.key} className="rounded-md border px-3 py-1 text-xs">
              <span className="font-medium">{r.text}</span> <span className="text-muted-foreground">· {r.why}</span>
            </li>
          ))}
        </ul>
      )}
      {noReviews ? (
        <p className="text-sm text-muted-foreground" data-testid="reviews-empty">
          No reviews yet. {canReview ? "Be the first." : "Reviewers will show here."}
        </p>
      ) : null}
    </section>
  );
}
