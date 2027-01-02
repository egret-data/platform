import { useEffect, useId, useState, type ReactNode } from "react";
import { Switch } from "@/components/ui/switch";
import type { AirflowPipeline } from "./airflowRunTypes";
import { NOT_DONE, refusalSentence } from "./runTexts";
import { setSwitch } from "./runsApi";
import { useAction } from "./useAction";

/**
 * The switch of one pipeline, and the sentence that goes under its row. It shows what Airflow has: it keeps its
 * old place while the action is under way and moves only once the action is done.
 */
export function useSwitch(ws: string, p: AirflowPipeline): { control: ReactNode; note: ReactNode } {
  const write = useAction(ws);
  const [asked, setAsked] = useState<{ from: boolean; to: boolean } | null>(null);
  const reasonId = useId();
  const on = p.switch === "on";
  const done = write.action?.state === "done";

  // The read has caught up: from here on the server's value alone is shown.
  useEffect(() => {
    if (done && asked && on === asked.to) setAsked(null);
  }, [done, asked, on]);

  const shown = asked && write.busy ? asked.from : asked && done ? asked.to : on;
  const { allowed, refusal } = p.actions.switch;

  const flip = (to: boolean) => {
    if (!allowed || write.busy) return;
    setAsked({ from: shown, to });
    write.reset();
    write.start((action_id) => setSwitch(ws, p.environment.id, { action_id, dag_id: p.dag_id, on: to }));
  };

  const control =
    !allowed && !refusal ? (
      <span>{on ? "On" : "Off"}</span>
    ) : (
      <div>
        <Switch
          checked={shown}
          onCheckedChange={flip}
          aria-label={`${p.dag_id} runs on its schedule`}
          aria-disabled={!allowed || write.busy || undefined}
          aria-describedby={refusal ? reasonId : undefined}
          title={refusal?.message}
          className="aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
        />
        {refusal ? <span id={reasonId} className="sr-only">{refusal.message}</span> : null}
        {write.busy && asked ? (
          <p role="status" className="text-xs text-muted-foreground">{asked.to ? "Switching on…" : "Switching off…"}</p>
        ) : null}
      </div>
    );

  const words = write.error
    ? refusalSentence(write.error)
    : write.action?.state === "refused"
      ? (write.action.message ?? "Airflow refused it.")
      : write.action?.state === "not_done"
        ? NOT_DONE
        : write.action?.state === "unsure" && !write.busy
          ? "Airflow did not confirm it. Look again before you try once more."
          : null;

  return { control, note: words ? <p role="alert" className="text-sm text-destructive">{words}</p> : null };
}

/** The switch with its words, for the head of one pipeline. */
export function PipelineSwitch({ ws, pipeline }: { ws: string; pipeline: AirflowPipeline }) {
  const { control, note } = useSwitch(ws, pipeline);
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      {control}
      {pipeline.actions.switch.allowed || pipeline.actions.switch.refusal ? (
        <span aria-hidden="true">{pipeline.switch === "on" ? "On" : "Off"}</span>
      ) : null}
      {note}
    </div>
  );
}
