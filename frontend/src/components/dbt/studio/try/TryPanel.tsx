import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Check, Circle, Loader2, MinusCircle, RotateCw, Square, X, type LucideIcon } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { getDbtDbtListTriesQueryKey, useDbtDbtStopTry } from "@/api/generated/dbt/dbt";
import type { DbtTry, DbtTryOutcome, DbtTryTaskState } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { StepList, type StepItem } from "../../deploy/StepList";
import { durationText } from "../durationText";
import { TASK_WORD, endText, lineTitle, shortCommit } from "./tryTexts";
import { refusalOf, useBranchTry } from "./useTry";

const OUTCOME_BADGE: Record<DbtTryOutcome, [string, StatusTone]> = {
  passed: ["Passed", "success"],
  run_failed: ["Failed", "destructive"],
  not_loaded: ["Not loaded", "destructive"],
  stopped: ["Stopped", "inactive"],
  time_limit: ["Timed out", "destructive"],
  error: ["Not finished", "destructive"],
};

function badge(t: DbtTry): [string, StatusTone] {
  if (t.state === "done") return t.outcome ? OUTCOME_BADGE[t.outcome] : ["Done", "neutral"];
  if (t.state === "loading") return ["Loading", "primary"];
  if (t.state === "running") return ["Running", "primary"];
  return [t.release_before ? "Putting back" : "Clearing", "primary"];
}

const TASK_ICON: Record<DbtTryTaskState, [LucideIcon, string]> = {
  not_started: [Circle, "text-muted-foreground"],
  queued: [Circle, "text-muted-foreground"],
  running: [Loader2, "animate-spin text-primary motion-reduce:animate-none"],
  success: [Check, "text-success"],
  failed: [X, "text-destructive"],
  skipped: [MinusCircle, "text-muted-foreground"],
  retrying: [RotateCw, "text-primary"],
  upstream_failed: [MinusCircle, "text-destructive"],
};

const span = (from?: string | null, to?: string | null, running = false) => (from && (to || running) ? durationText(from, to) : "");

function steps(t: DbtTry): StepItem[] {
  return t.lines.map((l) => ({
    key: l.line,
    title: lineTitle(l, t.release_before?.label ?? null, t.environment_name),
    state: l.state,
    time: span(l.started_at, l.finished_at, l.state === "running"),
  }));
}

/** The newest try of the branch: its four lines, its tasks, how it ended, and the way to stop it. */
export function TryPanel({ ws, projectId, envId, branch }: { ws: string; projectId: string; envId: string; branch: string }) {
  const { loaded, latest, error, retry } = useBranchTry(ws, projectId, envId, branch);
  if (error) {
    return (
      <div className="flex flex-wrap items-center gap-3 p-4">
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
        <Button type="button" variant="outline" size="sm" onClick={retry}>
          Try again
        </Button>
      </div>
    );
  }
  if (!loaded) return <p role="status" className="p-4 text-sm text-muted-foreground">Loading…</p>;
  if (!latest) return <p className="p-4 text-sm text-muted-foreground">No try of this branch yet.</p>;
  return <TryView key={latest.id} ws={ws} projectId={projectId} t={latest} />;
}

function TryView({ ws, projectId, t }: { ws: string; projectId: string; t: DbtTry }) {
  const queryClient = useQueryClient();
  const stop = useDbtDbtStopTry();
  const [asking, setAsking] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const [word, tone] = badge(t);
  const release = t.release_before?.label ?? null;
  const stopText = release ? `Stop and put ${release} back` : `Stop and clear ${t.environment_name}`;
  const done = t.state === "done";
  const stopping = !done && (!!t.stopped_by || stop.isPending || stop.isSuccess);
  const canStop = !done && !stopping && t.viewer_can.stop;
  const end = endText(t);

  const doStop = async () => {
    setRefused(null);
    try {
      await stop.mutateAsync({ workspace: ws, id: projectId, _try: t.id });
    } catch (e) {
      setRefused(refusalOf(e, "The try could not be stopped.").message);
    } finally {
      void queryClient.invalidateQueries({ queryKey: getDbtDbtListTriesQueryKey(ws, projectId) });
    }
  };

  return (
    <div className="space-y-3 p-4 text-sm">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <h3 className="min-w-0 break-words font-semibold">
          {done ? "Tried" : "Trying"} {shortCommit(t.commit)} on {t.environment_name}
        </h3>
        <StatusBadge tone={tone}>{word}</StatusBadge>
        <span className="min-w-0 break-words text-muted-foreground">
          Started by {t.started_by?.display_name ?? "someone"}, <RelativeTime iso={t.created_at} />
        </span>
        {canStop ? (
          <Button type="button" variant="outline" size="sm" className="ml-auto" onClick={() => setAsking(true)}>
            <Square aria-hidden="true" />
            {stopText}
          </Button>
        ) : null}
        {stopping ? (
          <span role="status" className="ml-auto text-muted-foreground">
            Stopping…
          </span>
        ) : null}
      </div>
      {refused ? (
        <Alert variant="destructive">
          <AlertDescription>{refused}</AlertDescription>
        </Alert>
      ) : null}
      {end ? (
        <p role="status" className="break-words font-medium">
          {end}
        </p>
      ) : null}
      <div className="grid items-start gap-4 lg:grid-cols-2">
        <StepList items={steps(t)} label="Progress of the try" />
        {t.tasks.length > 0 ? (
          <table aria-label={`Tasks of ${t.dag_id}`} className="w-full table-fixed rounded-md border">
            <thead>
              <tr className="border-b text-left text-muted-foreground">
                <th scope="col" className="px-3 py-1.5 font-medium">
                  Task
                </th>
                <th scope="col" className="w-32 px-3 py-1.5 font-medium">
                  State
                </th>
                <th scope="col" className="w-20 px-3 py-1.5 text-right font-medium">
                  Time
                </th>
              </tr>
            </thead>
            <tbody>
              {t.tasks.map((task) => {
                const [Icon, className] = TASK_ICON[task.state];
                return (
                  <tr key={task.task_id} className="border-b last:border-0">
                    <td className="break-all px-3 py-1.5 font-mono text-xs">{task.task_id}</td>
                    <td className="px-3 py-1.5">
                      <span className="flex items-center gap-1.5">
                        <Icon aria-hidden="true" className={cn("h-4 w-4 shrink-0", className)} />
                        {TASK_WORD[task.state]}
                      </span>
                    </td>
                    <td className="px-3 py-1.5 text-right tabular-nums text-muted-foreground">{span(task.started_at, task.finished_at, task.state === "running")}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        ) : null}
      </div>
      <AlertDialog open={asking && canStop} onOpenChange={setAsking}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Stop the try?</AlertDialogTitle>
            <AlertDialogDescription>
              The run of {t.dag_id} is stopped. {release ? `Egret puts ${release} back.` : `Egret clears ${t.environment_name}.`}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Keep running</AlertDialogCancel>
            <AlertDialogAction onClick={() => void doStop()}>{stopText}</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
