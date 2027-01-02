import { Link } from "react-router-dom";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtDbtListTries } from "@/api/generated/dbt/dbt";
import type { DbtTryOutcome } from "@/api/generated/model";

const WORD: Record<DbtTryOutcome, string> = {
  passed: "passed",
  run_failed: "failed",
  not_loaded: "not loaded",
  stopped: "stopped",
  time_limit: "timed out",
  error: "not finished",
};

/** The last try of the head commit, if anyone made one. */
export function LastTry({ ws, projectId, commit }: { ws: string; projectId: string; commit: string }) {
  const read = useDbtDbtListTries(ws, projectId, { commit, limit: 1 }, { query: { retry: false } });
  const t = read.data?.status === 200 ? read.data.data.items[0] : undefined;
  if (!t) return null;
  return (
    <p data-testid="last-try" className="break-words text-sm text-muted-foreground">
      Tried on {t.environment_name} by {t.started_by?.display_name ?? "someone"}, <RelativeTime iso={t.created_at} />: {t.outcome ? WORD[t.outcome] : "still running"}.{" "}
      <Link to={`/pipelines/${ws}/projects/${projectId}/studio`} className="text-primary underline underline-offset-2">
        Open Studio
      </Link>
    </p>
  );
}
