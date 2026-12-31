import { useState } from "react";
import { Link } from "react-router-dom";
import { keepPreviousData, useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import {
  dbtChangeRequestTimeline,
  getDbtChangeRequestTimelineQueryKey,
  getDbtGetChangeRequestQueryKey,
  useDbtCreateCrComment,
  useDbtDeleteCrComment,
  useDbtListReviews,
  useDbtUpdateCrComment,
} from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDetailDto, DbtCrEvent, DbtCrReview, DbtCrTimelineReview } from "@/api/generated/model";
import { useMe } from "@/api/hooks";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { NOT_COUNTED_TEXT, VERDICT_LABEL, VERDICT_TONE, shortSha } from "@/components/dbt/review/reviewStatus";
import { eventText } from "@/routes/dbt/changes/crStatus";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { CommentCard, EventRow } from "@/routes/pipelines/planning/Timeline";
import { CommentComposer } from "@/routes/pipelines/planning/CommentBox";
import { planDraftKey } from "@/routes/pipelines/planning/planDrafts";
import { issuePath } from "@/routes/pipelines/planning/planUi";
import { timeAgo } from "@/lib/relativeTime";

/** After a comment changes, both the newest page and the older ones are read again. */
function useRefreshTimeline(ws: string, projectId: string, n: number) {
  const qc = useQueryClient();
  return () =>
    Promise.all(
      [getDbtGetChangeRequestQueryKey(ws, projectId, n), getDbtChangeRequestTimelineQueryKey(ws, projectId, n)].map((queryKey) =>
        qc.invalidateQueries({ queryKey }),
      ),
    );
}

const reviewerName = (r: DbtCrTimelineReview) =>
  r.reviewer.user ? personName(r.reviewer.user) : r.reviewer.host_login ? `@${r.reviewer.host_login}` : "Unknown";

/** A review as an entry of the timeline; `listed` says whether it counts for the merge gate. */
function ReviewEntry({ r, listed }: { r: DbtCrTimelineReview; listed: DbtCrReview | undefined }) {
  const stale = r.state !== "active";
  return (
    <li className="my-2 space-y-1 rounded-md border border-border p-3" data-testid={`review-${r.id}`}>
      <p className="flex flex-wrap items-center gap-2 text-sm">
        <span className="font-semibold">{reviewerName(r)}</span>
        <StatusBadge tone={stale ? "inactive" : VERDICT_TONE[r.verdict]}>{VERDICT_LABEL[r.verdict]}</StatusBadge>
        {r.state === "stale" ? <StatusBadge tone="neutral">Out of date</StatusBadge> : null}
        {r.state === "dismissed" ? <StatusBadge tone="neutral">Dismissed</StatusBadge> : null}
        <span className="text-xs text-muted-foreground">
          on <span className="font-mono">{shortSha(r.head_sha)}</span> · {timeAgo(r.submitted_at)}
        </span>
      </p>
      {r.body ? <p className="whitespace-pre-wrap break-words text-sm">{r.body}</p> : null}
      {listed && !listed.counts_toward_gate && listed.not_counted_reason && r.verdict !== "comment" ? (
        <p className="text-xs text-muted-foreground">{NOT_COUNTED_TEXT[listed.not_counted_reason]}</p>
      ) : null}
      {r.dismiss_reason ? <p className="text-xs text-muted-foreground">Dismissed: {r.dismiss_reason}</p> : null}
    </li>
  );
}

function CommentEntryRow({ ws, projectId, n, e }: { ws: string; projectId: string; n: number; e: DbtCrEvent }) {
  const update = useDbtUpdateCrComment();
  const remove = useDbtDeleteCrComment();
  const refresh = useRefreshTimeline(ws, projectId, n);
  const c = e.comment!;
  return (
    <CommentCard
      ws={ws}
      entry={{
        id: e.id,
        actor: e.actor ? { ...e.actor, hint: null } : null,
        body_md: c.body_md,
        created_at: e.at,
        edited_at: c.edited_at,
        deleted: c.deleted,
        can_edit: c.can_edit,
        can_delete: c.can_delete,
      }}
      onSave={async (body) => {
        await update.mutateAsync({ workspace: ws, id: projectId, n, comment: e.id, data: { body_md: body } });
        await refresh();
      }}
      onDelete={async () => {
        await remove.mutateAsync({ workspace: ws, id: projectId, n, comment: e.id });
        await refresh();
      }}
    />
  );
}

function PlainEntry({ ws, e }: { ws: string; e: DbtCrEvent }) {
  const data = (e.data ?? {}) as Record<string, unknown>;
  const rawIssue = data.issue;
  const linked =
    (e.kind === "issue_linked" || e.kind === "issue_unlinked") && rawIssue && typeof rawIssue === "object"
      ? (rawIssue as { number?: unknown; key?: unknown; title?: unknown; state?: unknown; close_reason?: unknown })
      : null;
  return (
    <EventRow name={e.kind}>
      <span>
        {eventText(e)}
        {linked && typeof linked.number === "number" && typeof linked.title === "string" ? (
          <>
            {": "}
            <Link to={issuePath(ws, linked.number)} className="underline hover:text-primary">
              {typeof linked.key === "string" ? linked.key : `EG-${linked.number}`} {linked.title}
            </Link>
            {typeof linked.state === "string" ? (
              <span>
                {" "}
                (
                {linked.state === "closed"
                  ? linked.close_reason === "completed" || !linked.close_reason
                    ? "Closed"
                    : `Closed as ${String(linked.close_reason).replace("_", " ")}`
                  : "Open"}
                )
              </span>
            ) : null}
          </>
        ) : null}
        {e.actor ? <span> by {personName(e.actor)}</span> : null}
      </span>{" "}
      <span>{timeAgo(e.at)}</span>
    </EventRow>
  );
}

/** Events, comments and reviews in one order, oldest first; the older pages load on demand. */
export function PrTimeline({
  ws,
  projectId,
  cr,
  showIssues,
}: {
  ws: string;
  projectId: string;
  cr: DbtChangeRequestDetailDto;
  showIssues: boolean;
}) {
  const n = cr.number;
  const cursor = cr.timeline.next_cursor ?? null;
  const [wantsOlder, setWantsOlder] = useState(false);
  // The generated fetcher, not the hook: the older pages follow a cursor.
  const older = useInfiniteQuery({
    queryKey: [...getDbtChangeRequestTimelineQueryKey(ws, projectId, n), "older", cursor],
    enabled: wantsOlder && cursor !== null,
    retry: false,
    placeholderData: keepPreviousData,
    initialPageParam: cursor ?? "",
    queryFn: ({ pageParam, signal }) => dbtChangeRequestTimeline(ws, projectId, n, { cursor: pageParam }, { signal }),
    getNextPageParam: (last) => (last.status === 200 ? (last.data.next_cursor ?? undefined) : undefined),
  });
  const reviews = useDbtListReviews(ws, projectId, n, { query: { retry: false } });
  const listed = new Map((reviews.data?.status === 200 ? reviews.data.data.items : []).map((r) => [r.id, r]));

  const loaded = cursor !== null && wantsOlder ? (older.data?.pages.flatMap((p) => (p.status === 200 ? p.data.items : [])) ?? []) : [];
  const newestFirst = [...new Map([...cr.timeline.items, ...loaded].map((e) => [e.id, e])).values()];
  // A review the host sent again has two entries; the card stands at the newest one.
  const cards = new Set<string>();
  const carded = new Set<string>();
  for (const e of newestFirst) {
    if (e.review && !carded.has(e.review.id)) {
      carded.add(e.review.id);
      cards.add(e.id);
    }
  }
  const events = newestFirst
    .filter((e) => showIssues || (e.kind !== "issue_linked" && e.kind !== "issue_unlinked"))
    .reverse();
  const hasOlder = cursor !== null && (!wantsOlder || older.hasNextPage || older.isError);
  const loading = wantsOlder && older.isFetching;

  return (
    <div className="space-y-2">
      {older.isError ? (
        <Alert variant="destructive">
          <AlertDescription>{dbtErrorMessage(older.error, "Could not load more of the timeline.")}</AlertDescription>
        </Alert>
      ) : null}
      {reviews.isError ? (
        <Alert variant="destructive">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{dbtErrorMessage(reviews.error, "Could not load reviews.")}</span>
            <Button size="sm" variant="outline" onClick={() => void reviews.refetch()}>
              Try again
            </Button>
          </AlertDescription>
        </Alert>
      ) : null}
      {hasOlder ? (
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={loading}
          onClick={() => {
            if (!wantsOlder) setWantsOlder(true);
            else if (older.isError) void older.refetch();
            else void older.fetchNextPage();
          }}
        >
          Show older entries
        </Button>
      ) : null}
      {events.length === 0 ? (
        <p className="text-sm text-muted-foreground">Nothing has happened yet.</p>
      ) : (
        <ol className="grid" data-testid="cr-timeline">
          {events.map((e) =>
            e.comment ? (
              <CommentEntryRow key={e.id} ws={ws} projectId={projectId} n={n} e={e} />
            ) : e.review && cards.has(e.id) ? (
              <ReviewEntry key={e.id} r={e.review} listed={listed.get(e.review.id)} />
            ) : (
              <PlainEntry key={e.id} ws={ws} e={e} />
            ),
          )}
        </ol>
      )}
    </div>
  );
}

/** The comment box of a pull request. Comments are kept in Egret and count for nothing. */
export function PrCommentBox({ ws, projectId, n }: { ws: string; projectId: string; n: number }) {
  const create = useDbtCreateCrComment();
  const refresh = useRefreshTimeline(ws, projectId, n);
  const me = useMe();
  const key = me.data?.user_id ? planDraftKey(me.data.user_id, `${ws}:pr:${projectId}`, n, "comment") : null;
  return (
    <div>
      <CommentComposer
        key={`${projectId}:${n}`}
        id={`pr-comment-${n}`}
        draftKey={key}
        onSend={async (body) => {
          await create.mutateAsync({ workspace: ws, id: projectId, n, data: { body_md: body } });
          await refresh();
        }}
      />
      <p className="mt-2 text-xs text-muted-foreground">Comments stay in Egret.</p>
    </div>
  );
}
