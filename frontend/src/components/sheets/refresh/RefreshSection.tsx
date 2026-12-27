import { Loader2 } from "lucide-react";
import type { RefreshPolicy } from "@/api/generated/model";
import { useSheetsGetRefresh } from "@/api/generated/sheets/sheets";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { errorText } from "@/lib/errorText";
import { formatUtc } from "../chrome/StatusBar";
import { LastRun } from "./LastRun";
import { losesWrite } from "./refreshForm";
import { inZone, OWNER_ONLY_TEXT, runRefusedText, runResultText, whenText, WHOLE_WORKBOOK_TEXT } from "./refreshText";
import { useRunRefresh } from "./useRunRefresh";

export interface RefreshSectionProps {
  ws: string;
  id: string;
  canWrite: boolean;
  /** Names for the tables a failed run lists by key. */
  tabs: readonly { key: string; name: string }[];
  /** The refresh point moved: open what is on screen again. */
  onRefreshed: () => void;
  /** The workbook has no refresh point (it reads the latest data on each open): read again now. */
  onReadAgain: () => void;
  /** Opens the refresh settings, where the mode and the schedule are changed. */
  onSettings: () => void;
}

/** When the workbook's tables get new data, Refresh now and how the last run went. Changing any of it is the settings dialog's. */
export function RefreshSection(props: RefreshSectionProps) {
  const query = useSheetsGetRefresh(props.ws, props.id, { query: { retry: false, refetchOnWindowFocus: false } });
  if (query.isError && query.data === undefined) {
    return (
      <div className="grid justify-items-start gap-2">
        <p role="alert" className="text-sm text-destructive">
          {errorText(query.error, "The refresh settings could not be loaded.")}
        </p>
        <Button type="button" size="sm" variant="outline" onClick={() => void query.refetch()}>
          Retry
        </Button>
      </div>
    );
  }
  if (query.data?.status !== 200) return <Skeleton className="h-20 w-full" />;
  return <Loaded {...props} policy={query.data.data} />;
}

function Loaded({ ws, id, canWrite, tabs, onRefreshed, onReadAgain, onSettings, policy }: RefreshSectionProps & { policy: RefreshPolicy }) {
  const run = useRunRefresh(ws, id, onRefreshed);
  const { mode, schedule, status } = policy;
  const mayRun = canWrite && !losesWrite(run.error);
  const ended = run.data?.status === 200 ? run.data.data.state : null;
  const problem = run.isError ? runRefusedText(run.error) : ended === null ? null : runResultText(ended);
  return (
    <div className="grid gap-3 text-sm">
      <p className="text-xs text-muted-foreground">{WHOLE_WORKBOOK_TEXT}</p>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
        <dt className="text-muted-foreground">New data</dt>
        <dd>{whenText(policy)}</dd>
        {policy.next_run_at !== null && policy.enabled && schedule !== null && (
          <>
            <dt className="text-muted-foreground">Next run</dt>
            <dd className="tabular-nums">{inZone(policy.next_run_at, schedule.timezone)}</dd>
          </>
        )}
        {mode !== "on_open" && (
          <>
            <dt className="text-muted-foreground">Data as of</dt>
            <dd className="tabular-nums">{policy.point_at === null ? "No refresh yet" : formatUtc(policy.point_at)}</dd>
          </>
        )}
        {status !== null && (
          <>
            <dt className="text-muted-foreground">Last run</dt>
            <dd className="tabular-nums">
              <LastRun status={status} tabs={tabs} />
            </dd>
          </>
        )}
      </dl>
      {canWrite && !policy.can_edit_schedule && <p className="text-xs text-muted-foreground">{OWNER_ONLY_TEXT}</p>}
      <div className="flex flex-wrap gap-2">
        {mode === "on_open" ? (
          <Button type="button" size="sm" variant="outline" onClick={onReadAgain}>
            Refresh now
          </Button>
        ) : (
          // Not `disabled`: it would drop the focus, and with it Escape for the pane.
          mayRun && (
            <Button type="button" size="sm" variant="outline" aria-disabled={run.isPending ? true : undefined} className="aria-disabled:opacity-50" onClick={() => !run.isPending && run.mutate({ ws, id })}>
              {run.isPending && <Loader2 aria-hidden className="animate-spin" />}
              {run.isPending ? "Refreshing…" : "Refresh now"}
            </Button>
          )
        )}
        <Button type="button" size="sm" variant="ghost" onClick={onSettings}>
          Refresh settings…
        </Button>
      </div>
      {problem !== null && !run.isPending && (
        <p role="alert" className="text-destructive">
          {problem}
        </p>
      )}
      <p role="status" className="text-muted-foreground empty:hidden">
        {run.isPending ? "Refreshing the data of every table…" : ended === "ok" ? "Data refreshed." : null}
      </p>
    </div>
  );
}
