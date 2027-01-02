import { Info } from "lucide-react";
import type { AirflowSourceState } from "./airflowRunTypes";
import { clock } from "./runTexts";

/** How much the data below can be trusted, in one line; nothing while it is current. */
export function SourceNote({ state, asOf }: { state: AirflowSourceState; asOf: string | null }) {
  const at = asOf ? `As of ${clock(asOf)}.` : "";
  const words = new Map<string, string[]>([
    ["late", [at, "Airflow does not answer."]],
    ["catching_up", [at, "Catching up."]],
    ["starting", ["Airflow is starting."]],
    ["stopped", ["Airflow is stopped. Schedules do not run.", at]],
    ["blocked", ["Airflow is blocked. Schedules do not run.", at]],
    ["deleted", ["This Airflow was deleted. Its history stays.", at]],
    ["unmapped", ["This environment no longer uses Airflow. Its history stays."]],
  ]).get(state);
  if (!words) return null;
  return (
    <p role="status" className="flex items-start gap-2 rounded-md bg-highlight/15 px-3 py-2 text-sm text-foreground">
      <Info className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
      <span>{words.filter(Boolean).join(" ")}</span>
    </p>
  );
}
