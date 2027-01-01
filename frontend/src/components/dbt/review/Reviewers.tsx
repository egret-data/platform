import { useState } from "react";
import { keepPreviousData, useQueryClient } from "@tanstack/react-query";
import { Check, Clock, Eye, Settings, X, type LucideIcon } from "lucide-react";
import {
  getDbtGetChangeRequestQueryKey,
  getDbtListCrReviewersQueryKey,
  useDbtListCrReviewerCandidates,
  useDbtListCrReviewers,
  useDbtSetCrReviewers,
} from "@/api/generated/dbt/dbt";
import type { DbtCrReview, DbtCrReviewer, DbtCrReviewerState, DbtMergeGate } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { useDebounced } from "@/components/perm/useSuggestionCombobox";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { waitingText } from "@/components/dbt/review/reviewStatus";
import { PersonAvatar } from "@/routes/pipelines/planning/IssueBadges";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { errorStatus } from "@/lib/httpStatus";

interface Mark {
  icon: LucideIcon;
  label: string;
  className: string;
}

const MARK: Record<DbtCrReviewerState, Mark> = {
  approved: { icon: Check, label: "Approved", className: "text-success" },
  changes_requested: { icon: X, label: "Asked for changes", className: "text-destructive" },
  commented: { icon: Eye, label: "Commented", className: "text-muted-foreground" },
  waiting: { icon: Clock, label: "Awaiting review", className: "text-highlight" },
};

interface Row {
  key: string;
  name: string;
  why: string;
  mark: Mark;
}

const reviewerName = (r: DbtCrReviewer) => (r.person ? personName(r.person) : `@${r.login ?? "unknown"}`);

function saveError(e: unknown): string {
  const kind = dbtErrorKind(e);
  if (kind === "plan_person_not_allowed") return "That person cannot be asked to review. Choose someone else.";
  if (kind === "plan_too_many") return "At most 10 people can be asked. Untick someone first.";
  return dbtErrorMessage(e, "Could not save the reviewers.");
}

function searchError(e: unknown): string {
  // The server's 429 says only "too many requests".
  if (errorStatus(e) === 429) return "Too many searches in a minute. Wait a moment, then type again.";
  return dbtErrorMessage(e, "Could not load people.");
}

/** The gear: search the people who may be asked, and tick them. Each tick saves. */
function AskMenu({ ws, projectId, n, items, open, onOpenChange }: { ws: string; projectId: string; n: number; items: readonly DbtCrReviewer[]; open: boolean; onOpenChange: (open: boolean) => void }) {
  const qc = useQueryClient();
  const [q, setQ] = useState("");
  const [error, setError] = useState<string | null>(null);
  // One request when typing pauses; each word has its own query, so a late answer stays with its word.
  const search = useDebounced(q.trim());
  const found = useDbtListCrReviewerCandidates(ws, projectId, n, search ? { q: search } : undefined, {
    query: { enabled: open, retry: false, placeholderData: keepPreviousData },
  });
  const save = useDbtSetCrReviewers();
  const asked = items.flatMap((r) => (r.asked && r.person ? [r.person] : []));
  const candidates = found.data?.status === 200 ? found.data.data.people : undefined;
  // Someone asked who has since lost access is no candidate, but must stay removable.
  const gone = asked.filter((p) => !candidates?.some((c) => c.id === p.id) && p.display_name.toLowerCase().includes(search.toLowerCase()));
  const people = [...gone, ...(candidates ?? [])];

  async function toggle(id: string) {
    setError(null);
    const ids = asked.map((p) => p.id);
    try {
      await save.mutateAsync({ workspace: ws, id: projectId, n, data: { user_ids: ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id] } });
    } catch (e) {
      setError(saveError(e));
    }
    await Promise.all(
      [getDbtListCrReviewersQueryKey(ws, projectId, n), getDbtGetChangeRequestQueryKey(ws, projectId, n)].map((queryKey) => qc.invalidateQueries({ queryKey })),
    );
  }

  return (
    <Popover
      open={open}
      onOpenChange={(o) => {
        onOpenChange(o);
        if (!o) {
          setQ("");
          setError(null);
        }
      }}
    >
      <PopoverTrigger asChild>
        <Button variant="ghost" size="icon" className="size-8" aria-label="Ask for a review">
          <Settings aria-hidden="true" className="size-4" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-72 max-w-[calc(100vw-2rem)] space-y-2 p-3">
        <p className="text-sm font-semibold">Ask up to 10 people</p>
        <Input type="search" aria-label="Search people" placeholder="Search people" value={q} onChange={(e) => setQ(e.target.value)} />
        {error ? (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        ) : null}
        {found.isError ? <p className="text-sm text-destructive">{searchError(found.error)}</p> : null}
        <ul className="max-h-64 overflow-y-auto">
          {people.map((p) => (
            <li key={p.id}>
              <label className="flex min-h-9 cursor-pointer items-center gap-2 rounded-sm px-1 text-sm hover:bg-muted">
                <Checkbox
                  checked={asked.some((a) => a.id === p.id)}
                  disabled={save.isPending}
                  onCheckedChange={() => void toggle(p.id)}
                  aria-label={p.hint ? `${p.display_name} (${p.hint})` : p.display_name}
                />
                <PersonAvatar person={p} decorative />
                <span className="min-w-0 break-words">
                  {p.display_name}
                  {p.hint ? <span className="text-xs text-muted-foreground"> {p.hint}</span> : null}
                </span>
              </label>
            </li>
          ))}
        </ul>
        {candidates && people.length === 0 ? <p className="text-sm text-muted-foreground">Nobody found.</p> : null}
      </PopoverContent>
    </Popover>
  );
}

/**
 * Who was asked, who a rule requires and who reviewed, then the groups and roles the merge rules are
 * waiting on. Who may ask gets a gear.
 */
export function Reviewers({
  ws,
  projectId,
  n,
  gate,
  gateSettled,
  reviews,
  open,
  askOpen,
  onAskOpenChange,
}: {
  ws: string;
  projectId: string;
  n: number;
  gate: DbtMergeGate | undefined;
  /** The gate request answered. Reading it loads the changed files, which say who a rule requires. */
  gateSettled: boolean;
  reviews: readonly DbtCrReview[] | undefined;
  open: boolean;
  /** The ask menu is held by the page: the merge box opens it too. */
  askOpen: boolean;
  onAskOpenChange: (open: boolean) => void;
}) {
  // A push or a new review changes the answer.
  const stamp = [gate?.head_sha, ...(reviews ?? []).map((r) => `${r.id}:${r.state}`)].join();
  const query = useDbtListCrReviewers(ws, projectId, n, {
    query: {
      queryKey: [...getDbtListCrReviewersQueryKey(ws, projectId, n), stamp],
      enabled: gateSettled,
      retry: false,
      placeholderData: keepPreviousData,
    },
  });
  const data = query.data?.status === 200 ? query.data.data : undefined;
  const items = data?.items ?? [];
  const people: Row[] = items.map((r) => ({
    key: r.person?.id ?? `@${r.login ?? ""}`,
    name: reviewerName(r),
    why: r.by_rule ?? "",
    mark: MARK[r.state],
  }));
  const listed = new Set(items.map((r) => r.person?.id));
  const names = new Set(people.map((r) => r.name));
  const waiting: Row[] = ((open && gate?.requirements) || [])
    .filter((r) => r.status !== "met" && (r.id === "approvals" || r.id.startsWith("owners:") || r.id === "no_changes_requested"))
    .flatMap((r) =>
      r.waiting_on
        .filter((w) => !(w.user && listed.has(w.user.id)))
        .map((w) => ({ key: `${r.id}:${waitingText(w)}`, name: waitingText(w), why: r.title, mark: MARK.waiting })),
    )
    .filter((r) => !names.has(r.name));
  const rows = [...people, ...waiting];
  const canReview = gate?.viewer?.can_review ?? false;
  return (
    <section aria-labelledby="reviewers-h" className="space-y-2">
      <div className="flex items-center justify-between gap-2">
        <h2 id="reviewers-h" className="text-base font-semibold">
          Reviewers
        </h2>
        {data?.can_edit && open ? <AskMenu ws={ws} projectId={projectId} n={n} items={items} open={askOpen} onOpenChange={onAskOpenChange} /> : null}
      </div>
      {query.isError ? <p className="text-sm text-destructive">{dbtErrorMessage(query.error, "Could not load the reviewers.")}</p> : null}
      {rows.length === 0 ? (
        open ? <p className="text-sm text-muted-foreground">{gate && data ? "Nobody is being waited on." : "Loading the reviewers…"}</p> : null
      ) : (
        <ul className="grid gap-2" data-testid="reviewer-list">
          {rows.map((r) => (
            <li key={r.key} className="flex items-center gap-2 text-sm">
              <PersonAvatar person={{ id: r.key, display_name: r.name.replace(/^@/, ""), hint: null }} decorative />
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
