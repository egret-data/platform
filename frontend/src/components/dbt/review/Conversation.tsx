import { useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import {
  Ban,
  Check,
  Clock,
  Database,
  Eye,
  GitCommitHorizontal,
  GitFork,
  GitMerge,
  GitPullRequest,
  GitPullRequestClosed,
  GitPullRequestDraft,
  Info,
  Link2,
  Pencil,
  PencilRuler,
  Play,
  RefreshCw,
  TriangleAlert,
  X,
  type LucideIcon,
} from "lucide-react";
import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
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
import { CommentCard, EventCircle, EventRow } from "@/routes/pipelines/planning/Timeline";
import { PersonAvatar } from "@/routes/pipelines/planning/IssueBadges";
import { CommentComposer } from "@/routes/pipelines/planning/CommentBox";
import { pullRequestMentionFinder } from "@/routes/pipelines/planning/mentions";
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

const VERDICT_EVENT: Record<DbtCrTimelineReview["verdict"], { words: string; icon: LucideIcon; circle: string }> = {
  approve: { words: "approved these changes", icon: Check, circle: "bg-issue-open text-issue-open-foreground" },
  request_changes: { words: "asked for changes", icon: X, circle: "bg-destructive text-white dark:bg-destructive/60" },
  comment: { words: "reviewed", icon: Eye, circle: "bg-muted text-muted-foreground" },
};

function reviewerPerson(r: DbtCrTimelineReview) {
  const name = r.reviewer.user ? personName(r.reviewer.user) : (r.reviewer.host_login ?? "Unknown");
  return { id: r.reviewer.user?.id ?? name, display_name: name, hint: null };
}

/**
 * A review: the line of its verdict, and under it a card when it says something.
 * `listed` says whether it counts for the merge gate.
 */
function ReviewEntry({ r, listed }: { r: DbtCrTimelineReview; listed: DbtCrReview | undefined }) {
  const event = VERDICT_EVENT[r.verdict];
  const stale = r.state !== "active";
  return (
    <li className="py-2 text-sm" data-testid={`review-${r.id}`}>
      <div className="flex items-start gap-2 pl-4">
        <EventCircle icon={event.icon} className={stale ? undefined : event.circle} />
        <p className="flex min-h-7 min-w-0 flex-1 flex-wrap items-center gap-1.5 break-words text-muted-foreground">
          <strong className="font-semibold text-foreground">{reviewerName(r)}</strong>
          <span>{event.words}</span>
          {r.state === "stale" ? <StatusBadge tone="neutral">Out of date</StatusBadge> : null}
          {r.state === "dismissed" ? <StatusBadge tone="neutral">Dismissed</StatusBadge> : null}
          <span>
            on <span className="font-mono text-xs">{shortSha(r.head_sha)}</span> · {timeAgo(r.submitted_at)}
          </span>
        </p>
      </div>
      {r.body ? (
        <div className="mt-2 rounded-md border border-border">
          <div className="flex flex-wrap items-center gap-2 rounded-t-md border-b border-border bg-muted/40 px-3 py-2">
            <PersonAvatar person={reviewerPerson(r)} decorative className="h-6 w-6 text-xs" />
            <span className="font-semibold">{reviewerName(r)}</span>
            <StatusBadge tone={stale ? "inactive" : VERDICT_TONE[r.verdict]}>{VERDICT_LABEL[r.verdict]}</StatusBadge>
          </div>
          <p className="whitespace-pre-wrap break-words p-4">{r.body}</p>
        </div>
      ) : null}
      {listed && !listed.counts_toward_gate && listed.not_counted_reason && r.verdict !== "comment" ? (
        <p className="mt-1 pl-13 text-xs text-muted-foreground">{NOT_COUNTED_TEXT[listed.not_counted_reason]}</p>
      ) : null}
      {r.dismiss_reason ? <p className="mt-1 pl-13 text-xs text-muted-foreground">Dismissed: {r.dismiss_reason}</p> : null}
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
        mentions: e.mentions,
        created_at: e.at,
        edited_at: c.edited_at,
        deleted: c.deleted,
        can_edit: c.can_edit,
        can_delete: c.can_delete,
      }}
      find={pullRequestMentionFinder(ws, projectId, n)}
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

/** The icon of each kind of event, and the colour of its circle where the outcome has one. */
const PASSED = "bg-issue-open text-issue-open-foreground";
const FAILED = "bg-destructive text-white dark:bg-destructive/60";
const DONE = "bg-issue-closed text-issue-closed-foreground";
const EVENT_LOOK: Record<string, { icon: LucideIcon; circle?: string }> = {
  opened: { icon: GitPullRequest },
  edited: { icon: Pencil },
  draft_changed: { icon: GitPullRequestDraft },
  head_updated: { icon: GitCommitHorizontal },
  ci_queued: { icon: Clock },
  ci_started: { icon: Play },
  ci_passed: { icon: Check, circle: PASSED },
  ci_failed: { icon: X, circle: FAILED },
  ci_errored: { icon: TriangleAlert, circle: FAILED },
  ci_cancelled: { icon: Ban },
  ci_superseded: { icon: RefreshCw },
  status_publish_failed: { icon: TriangleAlert },
  sync_conflict: { icon: TriangleAlert },
  merged: { icon: GitMerge, circle: DONE },
  closed: { icon: GitPullRequestClosed, circle: FAILED },
  reopened: { icon: GitPullRequest, circle: PASSED },
  schema_dropped: { icon: Database },
  webhook_ignored_fork: { icon: GitFork },
  issue_linked: { icon: Link2 },
  issue_unlinked: { icon: Link2 },
  design_linked: { icon: PencilRuler },
  design_unlinked: { icon: PencilRuler },
  review_submitted: { icon: Eye },
  review_synced: { icon: Eye },
  review_dismissed: { icon: Ban },
  review_requested: { icon: Eye },
  review_request_removed: { icon: Eye },
};

/** What a person did, to read after their name. */
const BY_PERSON: Record<string, string> = {
  opened: "opened this pull request",
  edited: "edited the title or description",
  draft_changed: "changed between draft and ready for review",
  head_updated: "pushed a new commit",
  merged: "merged this pull request",
  closed: "closed this pull request",
  reopened: "reopened this pull request",
  issue_linked: "linked an issue that may be closed by this pull request",
  issue_unlinked: "unlinked an issue that may be closed by this pull request",
};

function sentence(e: DbtCrEvent): string {
  if (e.kind === "review_requested" || e.kind === "review_request_removed") {
    const who = (e.data as { reviewer?: { display_name?: string } } | null | undefined)?.reviewer?.display_name ?? "someone";
    return e.kind === "review_requested" ? `requested a review from ${who}` : `removed the review request for ${who}`;
  }
  if (!e.actor) return eventText(e);
  const words = BY_PERSON[e.kind];
  if (!words) {
    const text = eventText(e);
    return text.charAt(0).toLowerCase() + text.slice(1);
  }
  const sha = (e.data as Record<string, unknown> | null | undefined)?.sha;
  return (e.kind === "head_updated" || e.kind === "merged") && typeof sha === "string" ? `${words} (${sha.slice(0, 7)})` : words;
}

function PlainEntry({ ws, e }: { ws: string; e: DbtCrEvent }) {
  const data = (e.data ?? {}) as Record<string, unknown>;
  const rawIssue = data.issue;
  const linked =
    (e.kind === "issue_linked" || e.kind === "issue_unlinked") && rawIssue && typeof rawIssue === "object"
      ? (rawIssue as { number?: unknown; key?: unknown; title?: unknown; state?: unknown; close_reason?: unknown })
      : null;
  return (
    <EventRow name={e.kind} icon={EVENT_LOOK[e.kind]?.icon ?? Info} circleClass={EVENT_LOOK[e.kind]?.circle}>
      {e.actor ? <strong className="font-semibold text-foreground">{personName(e.actor)}</strong> : null}{" "}
      <span>
        {sentence(e)}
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
  // The generated fetcher, not the hook: the older pages follow a cursor. The cursor is not part of
  // the key: it moves with every new event, and the pages already open must stay open.
  const older = useInfiniteQuery({
    queryKey: [...getDbtChangeRequestTimelineQueryKey(ws, projectId, n), "older"],
    enabled: wantsOlder && cursor !== null,
    retry: false,
    initialPageParam: "",
    queryFn: ({ pageParam, signal }) => dbtChangeRequestTimeline(ws, projectId, n, { cursor: pageParam || cursor! }, { signal }),
    getNextPageParam: (last) => (last.status === 200 ? (last.data.next_cursor ?? undefined) : undefined),
  });
  const reviews = useDbtListReviews(ws, projectId, n, { query: { retry: false } });
  const listed = new Map((reviews.data?.status === 200 ? reviews.data.data.items : []).map((r) => [r.id, r]));

  const loaded = cursor !== null && wantsOlder ? (older.data?.pages.flatMap((p) => (p.status === 200 ? p.data.items : [])) ?? []) : [];
  const newestFirst = [...new Map([...cr.timeline.items, ...loaded].map((e) => [e.id, e])).values()];
  // A new event moves the newest page on: read the open pages again from where it now ends, and
  // go a page further while an entry the reader has had on screen is missing.
  const readFrom = useRef(cursor);
  const had = useRef({ n, ids: new Set<string>() });
  const { refetch, fetchNextPage, hasNextPage, isFetching, isError } = older;
  useEffect(() => {
    if (had.current.n !== n) had.current = { n, ids: new Set() };
    const here = new Set(newestFirst.map((e) => e.id));
    const moved = readFrom.current !== cursor;
    readFrom.current = cursor;
    if (wantsOlder && cursor !== null) {
      if (moved) void refetch();
      else if (!isFetching && !isError && hasNextPage && [...had.current.ids].some((id) => !here.has(id))) void fetchNextPage();
    }
    for (const id of here) had.current.ids.add(id);
  });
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
export function PrCommentBox({ ws, projectId, n, onClose }: { ws: string; projectId: string; n: number; onClose?: () => void }) {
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
        find={pullRequestMentionFinder(ws, projectId, n)}
        onSend={async (body) => {
          await create.mutateAsync({ workspace: ws, id: projectId, n, data: { body_md: body } });
          await refresh();
        }}
        actions={
          onClose
            ? () => (
                <Button type="button" variant="outline" size="sm" onClick={onClose}>
                  <GitPullRequestClosed aria-hidden="true" className="size-3.5 text-destructive" />
                  Close pull request
                </Button>
              )
            : undefined
        }
      />
      <p className="mt-2 text-xs text-muted-foreground">Comments stay in Egret.</p>
    </div>
  );
}
