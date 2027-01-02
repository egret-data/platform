import { useEffect, useId, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { Play } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import { runPath } from "./airflowPaths";
import type { AirflowPipeline } from "./airflowRunTypes";
import { clock, detailsOf, NOT_DONE, refusalSentence } from "./runTexts";
import { startRun, usePipeline } from "./runsApi";
import { useAction } from "./useAction";

/** Nothing when the button is not meant for the state; reachable, and saying why, when it may not be used. */
export function RunButton({
  pipeline,
  onRun,
  variant = "outline",
}: {
  pipeline: AirflowPipeline;
  onRun: (p: AirflowPipeline) => void;
  variant?: "outline" | "default";
}) {
  const reasonId = useId();
  const { allowed, refusal } = pipeline.actions.run;
  if (!allowed && !refusal) return null;
  return (
    <>
      <Button
        variant={variant}
        size="sm"
        aria-disabled={!allowed || undefined}
        aria-describedby={refusal ? reasonId : undefined}
        title={refusal?.message}
        className="whitespace-nowrap aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
        onClick={() => allowed && onRun(pipeline)}
      >
        <Play className="h-4 w-4" aria-hidden="true" />
        Run now
      </Button>
      {refusal ? <span id={reasonId} className="sr-only">{refusal.message}</span> : null}
    </>
  );
}

const waiting = (n: number) =>
  n === 1 ? "1 run that was waiting goes on as well." : `${n} runs that were waiting go on as well.`;

export function RunNowDialog({
  ws,
  envType,
  pipeline,
  onClose,
}: {
  ws: string;
  envType: "production" | "staging" | null;
  pipeline: AirflowPipeline;
  onClose: () => void;
}) {
  const navigate = useNavigate();
  const write = useAction(ws);
  // The release the reader was shown; only "Run with r9" changes it.
  const [release, setRelease] = useState(pipeline.release);
  const detail = usePipeline(ws, pipeline.environment.id, pipeline.dag_id);
  const standing = detail.data?.standing_runs ?? 0;
  const { action, error, busy } = write;
  const doneRun = action?.state === "done" ? action.run : null;

  useEffect(() => {
    if (!doneRun) return;
    onClose();
    navigate(runPath(ws, doneRun));
  }, [doneRun, navigate, onClose, ws]);

  const send = (version: string, alsoIfRunning: boolean) =>
    write.start((action_id) =>
      startRun(ws, pipeline.environment.id, {
        action_id, dag_id: pipeline.dag_id, version, also_if_running: alsoIfRunning,
      }),
    );

  const details = error ? detailsOf(error) : {};
  const active = error?.code === "airflow_run_active";
  const newer = error?.code === "airflow_release_changed" ? details.release : null;
  const started = action?.state === "done" && !action.run;
  const unsure = action?.state === "unsure" && !busy;

  let words: string | null = null;
  if (active) {
    const since = details.since ? ` since ${clock(details.since)}` : "";
    const by = details.started_by ? `, started by ${details.started_by}` : "";
    words = `${pipeline.dag_id} is running${since}${by}.`;
  } else if (newer) words = `${pipeline.environment.name} runs ${newer.label} now.`;
  else if (error) words = refusalSentence(error);
  else if (action?.state === "refused") words = action.message ?? "Airflow refused it.";
  else if (action?.state === "not_done") words = NOT_DONE;
  else if (unsure) words = "Airflow did not confirm the start. Look at the runs before you start it again.";
  else if (started) words = "Started. It appears in the list in a few seconds.";

  const button = () => {
    if (started || unsure) return null;
    if (active) {
      return (
        <>
          {details.run ? (
            <Button asChild variant="outline">
              <Link to={runPath(ws, details.run)}>Open the run</Link>
            </Button>
          ) : null}
          <Button
            onClick={() => {
              if (!release) return;
              write.reset();
              send(release.id, true);
            }}
          >
            Run anyway
          </Button>
        </>
      );
    }
    if (newer) {
      return (
        <Button
          onClick={() => {
            setRelease(newer);
            write.reset();
            send(newer.id, false);
          }}
        >
          {`Run with ${newer.label}`}
        </Button>
      );
    }
    return (
      <Button disabled={busy || !release} onClick={() => release && send(release.id, false)}>
        {busy ? "Starting…" : "Run now"}
      </Button>
    );
  };

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle className="break-all">{`Run ${pipeline.dag_id} now?`}</DialogTitle>
          <DialogDescription>
            {[pipeline.environment.name, release ? `Release ${release.label}` : null].filter(Boolean).join(" · ")}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-2 text-sm">
          <p>{`It really runs: it writes ${envType ? `${envType} ` : ""}tables.`}</p>
          {pipeline.switch !== "on" ? (
            <>
              <p>The pipeline is off. It runs once and stays off.</p>
              {standing > 0 ? <p>{waiting(standing)}</p> : null}
            </>
          ) : null}
          {words ? <p role="alert" className="font-medium">{words}</p> : null}
        </div>
        <DialogFooter className="gap-2">
          <Button variant="outline" onClick={onClose}>{started || unsure ? "Close" : "Cancel"}</Button>
          {button()}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
