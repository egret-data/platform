import { LEGACY_READONLY_REASON } from "@/components/workflows/legacy";
import { useId, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Loader2 } from "lucide-react";
import {
  useWorkflowKillExecutionsByIds,
  useWorkflowKillExecutionsByQuery,
  useWorkflowUnqueueExecutionsByIds,
  useWorkflowUnqueueExecutionsByQuery,
} from "@/api/generated/workflow/workflow";
import type { BulkResponse, ExecutionListItemDto, Invalid } from "@/api/generated/model";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { DisabledReasons, ReasonButton } from "@/components/workflows/ReasonButton";
import { BULK_ACTIONS, bulkEligibility, bulkErrorOf, queryFilterParams, type BulkAction } from "@/components/workflows/executions/bulkModel";
import { workflowsKeys } from "@/routes/workflows/queryKeys";
import { errorText } from "@/lib/errorText";

/** The filter, as the by-query routes take it (no paging). */
type QueryFilter = ReturnType<typeof queryFilterParams>;

/** "1 execution", "3 executions" (FE-COPY-4: the page writes its own plural). */
const executions = (n: number) => `${n} ${n === 1 ? "execution" : "executions"}`;

const DONE: Record<BulkAction, string> = {
  restart: "Restarted",
  kill: "Killed",
  delete: "Deleted",
  status: "Changed the status of",
  replay: "Replayed",
  resume: "Resumed",
  pause: "Paused",
  labels: "Edited the labels of",
  unqueue: "Unqueued",
  forceRun: "Force-ran",
};

/** Unqueue drops a queued execution to this terminal state (the server default). */
const UNQUEUE_TARGET = "CANCELLED";

/** The actions that ask first: both kill and unqueue need confirmation. */
type DialogAction = "kill" | "unqueue";

interface Failure {
  message: string;
  invalids: Invalid[];
}

/** The 400 `BulkErrorResponse` or any other failure, as the toolbar words it. The backend is all or none. */
function failureOf(e: unknown): Failure {
  const bulk = bulkErrorOf(e);
  if (bulk) return { message: bulk.message, invalids: bulk.invalids };
  return { message: errorText(e, "The request failed. Try again."), invalids: [] };
}

/**
 * The bulk-action toolbar over the executions list (package 7f). `mode` says what is acted on:
 * the chosen `ids` (the `*_by_ids` routes), or every execution the filter matches (the
 * `*_by_query` routes). It is all or none: on a 400 nothing was applied, and the refused ids come
 * back. Legacy workflows are read-only, so only Kill and Unqueue are enabled.
 */
export function BulkActionBar({
  ws,
  rows,
  count,
  mode,
  filter,
  onDone,
}: {
  ws: string;
  /** The chosen rows (their states decide which actions are on). */
  rows: ExecutionListItemDto[];
  /** What the action reaches: the chosen rows, or the whole match. */
  count: number;
  mode: "ids" | "query";
  /** The list's filter, resolved now; read only in `query` mode. */
  filter: () => QueryFilter;
  /** The action succeeded: clear the selection. */
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const reasonsId = useId();
  const [dialog, setDialog] = useState<DialogAction | null>(null);
  const [failure, setFailure] = useState<Failure | null>(null);
  const [pending, setPending] = useState(false);

  const killIds = useWorkflowKillExecutionsByIds();
  const killQuery = useWorkflowKillExecutionsByQuery();
  const unqueueIds = useWorkflowUnqueueExecutionsByIds();
  const unqueueQuery = useWorkflowUnqueueExecutionsByQuery();

  // In `query` mode the rows beyond the page are unknown: every action is offered, and the server's
  // all-or-none check names the ids it refuses.
  const raw = bulkEligibility(mode === "ids" ? rows : []);
  // Legacy workflows are read-only: only the actions that stop work stay (Kill, Unqueue).
  const readOnly = { ok: false as const, reason: LEGACY_READONLY_REASON };
  const eligibility = Object.fromEntries(
    BULK_ACTIONS.map(({ action }) => [action, action === "kill" || action === "unqueue" ? raw[action] : readOnly]),
  ) as typeof raw;

  /** Sends the action: the id list, or the filter. Returns how many executions it reached. */
  async function submit(action: DialogAction): Promise<number> {
    const workspace = ws;
    const ids = rows.map((r) => r.id);
    const params = mode === "query" ? filter() : {};
    const q = mode === "query";
    let res: { status: number; data: unknown };
    switch (action) {
      case "unqueue":
        // The by-query filter already owns `state`, so its target is `target_state`.
        res = q
          ? await unqueueQuery.mutateAsync({ workspace, params: { ...params, target_state: UNQUEUE_TARGET } })
          : await unqueueIds.mutateAsync({ workspace, data: { ids }, params: { state: UNQUEUE_TARGET } });
        break;
      case "kill":
        res = q ? await killQuery.mutateAsync({ workspace, params }) : await killIds.mutateAsync({ workspace, data: { ids } });
        break;
    }
    if (res.status !== 200) throw new Error("The server did not confirm the change. Refresh and check the executions.");
    return (res.data as BulkResponse).count;
  }

  async function run(action: DialogAction) {
    setPending(true);
    setFailure(null);
    try {
      const n = await submit(action);
      void queryClient.invalidateQueries({ queryKey: workflowsKeys.executions(ws) });
      toast.success(`${DONE[action]} ${executions(n)}`);
      setDialog(null);
      onDone();
    } catch (e) {
      // All or none: a refusal means nothing was applied, so the selection stays for the user to adjust.
      setFailure(failureOf(e));
    } finally {
      setPending(false);
    }
  }

  const choose = (action: BulkAction) => {
    setFailure(null);
    if (action === "kill" || action === "unqueue") setDialog(action);
  };

  const closeDialog = () => {
    if (pending) return;
    setDialog(null);
    setFailure(null);
  };

  return (
    <div className="mb-3 grid gap-2">
      <div role="toolbar" aria-label="Bulk actions" className="flex flex-wrap items-center gap-2 rounded-md border bg-muted/40 p-2">
        <span className="text-sm font-medium tabular-nums">{`${count} selected`}</span>
        {BULK_ACTIONS.map(({ action, label }) => (
          <ReasonButton
            key={action}
            enablement={eligibility[action]}
            reasonId={`${reasonsId}-${action}`}
            variant={action === "delete" || action === "kill" ? "destructive" : "outline"}
            busy={pending}
            onClick={() => choose(action)}
          >
            {label}
          </ReasonButton>
        ))}
      </div>
      <DisabledReasons actions={BULK_ACTIONS.map(({ action, label }) => ({ id: `${reasonsId}-${action}`, label, enablement: eligibility[action] }))} />
      {failure && dialog === null ? <FailureAlert failure={failure} /> : null}
      {dialog ? (
        <BulkDialog action={dialog} count={count} pending={pending} failure={failure} onClose={closeDialog} onConfirm={() => void run(dialog)} />
      ) : null}
    </div>
  );
}

/** A by-query refusal can name thousands of ids; the list shows this many and scrolls. */
const MAX_LISTED_INVALIDS = 50;

/** Which ids the server refused and why, and that nothing was applied (the routes are all or none). */
function FailureAlert({ failure }: { failure: Failure }) {
  return (
    <Alert variant="destructive">
      <AlertDescription>
        <p>{failure.message}</p>
        {failure.invalids.length > 0 ? (
          <>
            <p className="mt-1">Nothing was changed. Remove these executions from the selection, or fix what blocks them, and try again.</p>
            <ul role="list" className="mt-1 grid max-h-48 gap-0.5 overflow-auto">
              {failure.invalids.slice(0, MAX_LISTED_INVALIDS).map((i) => (
                <li key={i.id} className="flex flex-wrap gap-x-2">
                  <span className="font-mono text-xs">{i.id}</span>
                  <span>{i.reason}</span>
                </li>
              ))}
              {failure.invalids.length > MAX_LISTED_INVALIDS ? (
                <li className="tabular-nums">{`and ${failure.invalids.length - MAX_LISTED_INVALIDS} more`}</li>
              ) : null}
            </ul>
          </>
        ) : null}
      </AlertDescription>
    </Alert>
  );
}

const TITLES: Record<DialogAction, (n: number) => string> = {
  kill: (n) => `Kill ${executions(n)}?`,
  unqueue: (n) => `Unqueue ${executions(n)}?`,
};

const BODIES: Record<DialogAction, string> = {
  kill: "Stops every running task of the executions. This cannot be undone.",
  unqueue: "Takes every queued execution out of its flow's queue and ends it as Cancelled. This cannot be undone.",
};

function BulkDialog({
  action,
  count,
  pending,
  failure,
  onClose,
  onConfirm,
}: {
  action: DialogAction;
  count: number;
  pending: boolean;
  failure: Failure | null;
  onClose: () => void;
  onConfirm: () => void;
}) {
  const destructive = action === "kill";
  return (
    <AlertDialog open onOpenChange={(o) => (o ? undefined : onClose())}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{TITLES[action](count)}</AlertDialogTitle>
          <AlertDialogDescription>{BODIES[action]}</AlertDialogDescription>
        </AlertDialogHeader>
        {failure ? <FailureAlert failure={failure} /> : null}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={pending}>Cancel</AlertDialogCancel>
          <Button type="button" variant={destructive ? "destructive" : "default"} disabled={pending} onClick={onConfirm}>
            {pending ? <Loader2 aria-hidden className="animate-spin" /> : null}
            {BULK_ACTIONS.find((a) => a.action === action)!.label}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
