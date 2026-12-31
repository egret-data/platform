import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtListCrCommits } from "@/api/generated/dbt/dbt";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { shortSha } from "@/components/dbt/review/reviewStatus";

/** The commits of a pull request as the Git host lists them, oldest first. */
export function CommitsPanel({ ws, projectId, n }: { ws: string; projectId: string; n: number }) {
  const q = useDbtListCrCommits(ws, projectId, n, { query: { retry: false } });
  if (q.isLoading) return <ListSkeleton rows={3} cols={2} />;
  const data = q.data?.status === 200 ? q.data.data : undefined;
  if (q.isError || !data) {
    return (
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load the commits.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  if (data.items.length === 0) return <p className="text-sm text-muted-foreground">This pull request has no commits.</p>;
  return (
    <div className="space-y-3">
      <ol className="divide-y rounded-md border" aria-label="Commits">
        {data.items.map((c) => (
          <li key={c.sha} className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 px-3 py-2">
            <div className="min-w-0">
              <p className="break-words text-sm font-medium">{c.message_first_line || "(no message)"}</p>
              <p className="text-xs text-muted-foreground">
                {c.author_login ? `@${c.author_login}` : c.author_name} · <RelativeTime iso={c.committed_at} />
              </p>
            </div>
            <span className="font-mono text-xs" title={c.sha}>
              {shortSha(c.sha)}
            </span>
          </li>
        ))}
      </ol>
      {data.truncated ? (
        <p className="text-sm text-muted-foreground">Only the first {data.items.length} commits are shown. The Git host has the rest.</p>
      ) : null}
    </div>
  );
}
