import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Textarea } from "@/components/ui/textarea";
import {
  getDbtChangeRequestTimelineQueryKey,
  getDbtGetChangeRequestQueryKey,
  getDbtGetGateQueryKey,
  getDbtListReviewsQueryKey,
  useDbtSubmitReview,
} from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto, DbtMergeGate, DbtReviewVerdict } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { shortSha } from "@/components/dbt/review/reviewStatus";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";

/** What is typed into the review form. The page holds it, so both places of the form share it. */
export function useReviewDraft() {
  const [verdict, setVerdict] = useState<DbtReviewVerdict>("approve");
  const [body, setBody] = useState("");
  const [error, setError] = useState<string | null>(null);
  useUnsavedChangesWarning(body.trim().length > 0);
  return { verdict, setVerdict, body, setBody, error, setError };
}

/** Submit review: the one form of the conversation and of "Review changes" on Files changed. */
export function ReviewForm({
  ws,
  projectId,
  cr,
  gate,
  draft,
}: {
  ws: string;
  projectId: string;
  cr: DbtChangeRequestDto;
  gate: DbtMergeGate | undefined;
  draft: ReturnType<typeof useReviewDraft>;
}) {
  const qc = useQueryClient();
  const submit = useDbtSubmitReview();
  const { verdict, setVerdict, body, setBody, error, setError } = draft;
  const needsBody = verdict === "request_changes" && body.trim() === "";
  const canReview = gate?.viewer.can_review ?? false;

  if (cr.status !== "open") return null;

  async function send() {
    if (!gate) return;
    setError(null);
    try {
      await submit.mutateAsync({ workspace: ws, id: projectId, n: cr.number, data: { verdict, body: body.trim() || null, head_sha: gate.head_sha } });
      setBody("");
      toast.success(verdict === "approve" ? "Approval sent" : verdict === "request_changes" ? "Changes requested" : "Comment added");
      await Promise.all(
        [
          getDbtListReviewsQueryKey(ws, projectId, cr.number),
          getDbtGetGateQueryKey(ws, projectId, cr.number),
          getDbtGetChangeRequestQueryKey(ws, projectId, cr.number),
          getDbtChangeRequestTimelineQueryKey(ws, projectId, cr.number),
        ].map((queryKey) => qc.invalidateQueries({ queryKey })),
      );
    } catch (e) {
      if (dbtErrorKind(e) === "review_head_changed") void qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) });
      setError(dbtErrorMessage(e, "Could not send the review."));
    }
  }

  return (
    <section aria-labelledby="your-review-h" className="space-y-3" data-testid="review-form">
      <h2 id="your-review-h" tabIndex={-1} className="text-base font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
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
  );
}
