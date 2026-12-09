import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { StatusBadge } from "@/components/ui/status-badge";
import { Textarea } from "@/components/ui/textarea";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { getDbtGetGateQueryKey, getDbtListReviewsQueryKey, useDbtListReviews, useDbtSubmitReview } from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto, DbtCrReview, DbtMergeGate, DbtReviewVerdict } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { NOT_COUNTED_TEXT, VERDICT_LABEL, VERDICT_TONE, shortSha, waitingText } from "@/components/dbt/review/reviewStatus";
import { personName } from "@/routes/dbt/deploy/deployStatus";

const reviewerName = (r: DbtCrReview) => (r.reviewer.user ? personName(r.reviewer.user) : r.reviewer.host_login ? `@${r.reviewer.host_login}` : "Unknown");

function ReviewRow({ r }: { r: DbtCrReview }) {
  const stale = r.state !== "active";
  return (
    <li className="space-y-1 py-3" data-testid={`review-${r.id}`}>
      <p className="flex flex-wrap items-center gap-2 text-sm">
        <span className="font-medium">{reviewerName(r)}</span>
        <StatusBadge tone={stale ? "inactive" : VERDICT_TONE[r.verdict]}>{VERDICT_LABEL[r.verdict]}</StatusBadge>
        {r.state === "stale" ? <StatusBadge tone="neutral">Out of date</StatusBadge> : null}
        {r.state === "dismissed" ? <StatusBadge tone="neutral">Dismissed</StatusBadge> : null}
        <span className="text-xs text-muted-foreground">
          on <span className="font-mono">{shortSha(r.head_sha)}</span> · <RelativeTime iso={r.submitted_at} />
        </span>
      </p>
      {r.body ? <p className="whitespace-pre-wrap break-words text-sm">{r.body}</p> : null}
      {!r.counts_toward_gate && r.not_counted_reason && r.verdict !== "comment" ? <p className="text-xs text-muted-foreground">{NOT_COUNTED_TEXT[r.not_counted_reason]}</p> : null}
      {r.dismiss_reason ? <p className="text-xs text-muted-foreground">Dismissed: {r.dismiss_reason}</p> : null}
    </li>
  );
}

/** Who may review this change, the reviews so far, and the form to add one. */
export function ReviewsPanel({ ws, projectId, cr, gate }: { ws: string; projectId: string; cr: DbtChangeRequestDto; gate: DbtMergeGate | undefined }) {
  const qc = useQueryClient();
  const q = useDbtListReviews(ws, projectId, cr.number, { query: { retry: false } });
  const submit = useDbtSubmitReview();
  const [verdict, setVerdict] = useState<DbtReviewVerdict>("approve");
  const [body, setBody] = useState("");
  const [error, setError] = useState<string | null>(null);
  const items = q.data?.status === 200 ? q.data.data.items : [];
  const needsBody = verdict === "request_changes" && body.trim() === "";
  const canReview = gate?.viewer.can_review ?? false;
  const reviewers = (gate?.requirements ?? []).filter((r) => r.status !== "met" && (r.id === "approvals" || r.id.startsWith("owners:") || r.id === "no_changes_requested")).flatMap((r) => r.waiting_on.map((w) => ({ key: `${r.id}:${waitingText(w)}`, text: waitingText(w), why: r.title })));

  async function send() {
    if (!gate) return;
    setError(null);
    try {
      await submit.mutateAsync({ workspace: ws, id: projectId, n: cr.number, data: { verdict, body: body.trim() || null, head_sha: gate.head_sha } });
      setBody("");
      toast.success(verdict === "approve" ? "Approval sent" : verdict === "request_changes" ? "Changes requested" : "Comment added");
      await Promise.all([qc.invalidateQueries({ queryKey: getDbtListReviewsQueryKey(ws, projectId, cr.number) }), qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) })]);
    } catch (e) {
      if (dbtErrorKind(e) === "review_head_changed") void qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) });
      setError(dbtErrorMessage(e, "Could not send the review."));
    }
  }

  return (
    <div className="space-y-8" data-testid="reviews-panel">
      <section aria-labelledby="reviewers-h" className="space-y-2">
        <h2 id="reviewers-h" className="text-base font-semibold">
          Waiting on
        </h2>
        {reviewers.length === 0 ? (
          <p className="text-sm text-muted-foreground">{gate ? "Nobody is being waited on." : "Loading the merge rules…"}</p>
        ) : (
          <ul className="flex flex-wrap gap-2" data-testid="reviewer-list">
            {reviewers.map((r) => (
              <li key={r.key} className="rounded-full border px-3 py-1 text-xs">
                <span className="font-medium">{r.text}</span> <span className="text-muted-foreground">· {r.why}</span>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section aria-labelledby="reviews-h" className="space-y-2">
        <h2 id="reviews-h" className="text-base font-semibold">
          Reviews
        </h2>
        {q.isLoading ? (
          <ListSkeleton rows={3} cols={2} />
        ) : q.isError ? (
          <Alert variant="destructive">
            <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
              <span>{dbtErrorMessage(q.error, "Could not load reviews.")}</span>
              <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
                Try again
              </Button>
            </AlertDescription>
          </Alert>
        ) : items.length === 0 ? (
          <p className="text-sm text-muted-foreground" data-testid="reviews-empty">
            No reviews yet. {canReview ? "Be the first." : "Reviewers will show here."}
          </p>
        ) : (
          <ul className="divide-y" aria-label="Reviews">
            {items.map((r) => (
              <ReviewRow key={r.id} r={r} />
            ))}
          </ul>
        )}
      </section>

      {cr.status === "open" ? (
        <section aria-labelledby="your-review-h" className="space-y-3">
          <h2 id="your-review-h" className="text-base font-semibold">
            Your review
          </h2>
          {!canReview ? (
            <p className="text-sm text-muted-foreground" data-testid="review-no-permission">
              {cr.author.user && gate && !gate.viewer.can_review ? "You cannot review this change. You wrote it, or you do not have the dbt:review permission." : "Loading…"}
            </p>
          ) : (
            <>
              {error ? (
                <Alert variant="destructive" role="alert">
                  <AlertDescription>{error}</AlertDescription>
                </Alert>
              ) : null}
              <RadioGroup value={verdict} onValueChange={(v) => setVerdict(v as DbtReviewVerdict)} aria-label="Verdict" className="gap-2">
                {(["approve", "request_changes", "comment"] as const).map((v) => (
                  <div key={v} className="flex items-center gap-2">
                    <RadioGroupItem id={`verdict-${v}`} value={v} />
                    <Label htmlFor={`verdict-${v}`} className="font-normal">
                      {v === "approve" ? "Approve" : v === "request_changes" ? "Request changes" : "Comment only"}
                    </Label>
                  </div>
                ))}
              </RadioGroup>
              <div className="space-y-1">
                <Label htmlFor="review-body">{verdict === "request_changes" ? "What should change?" : "Note (optional)"}</Label>
                <Textarea id="review-body" value={body} onChange={(e) => setBody(e.target.value)} />
              </div>
              <Button size="sm" disabled={needsBody || submit.isPending} onClick={() => void send()}>
                {submit.isPending ? "Sending…" : verdict === "approve" ? "Approve" : verdict === "request_changes" ? "Request changes" : "Comment"}
              </Button>
              <p className="text-xs text-muted-foreground">
                Applies to commit <span className="font-mono">{shortSha(gate?.head_sha)}</span>. A new commit makes it out of date.
              </p>
            </>
          )}
        </section>
      ) : null}
    </div>
  );
}
