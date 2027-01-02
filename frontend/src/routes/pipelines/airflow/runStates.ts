import {
  Ban, CircleAlert, CircleArrowUp, CircleCheck, CircleDashed, CircleHelp, CirclePause, CircleStop, CircleX, Clock,
  LoaderCircle, RotateCw, SkipForward, type LucideIcon,
} from "lucide-react";
import type { StatusTone } from "@/components/ui/status-badge";
import type { AirflowRunSummary, AirflowTaskKind, AirflowTaskState } from "./airflowRunTypes";

export type Shown = { label: string; tone: StatusTone; icon: LucideIcon };

const shown = (label: string, tone: StatusTone, icon: LucideIcon): Shown => ({ label, tone, icon });

const UNKNOWN = shown("Unknown", "neutral", CircleHelp);

// Maps, not objects: a state is a server's word, and "constructor" must be as unknown as any other.
const RUN = new Map<string, Shown>([
  ["queued", shown("Queued", "neutral", Clock)],
  ["running", shown("Running", "primary", LoaderCircle)],
  ["success", shown("Success", "success", CircleCheck)],
  ["failed", shown("Failed", "destructive", CircleX)],
]);

export function runState(r: Pick<AirflowRunSummary, "state" | "interrupted" | "stopping">): Shown {
  const finished = r.state === "success" || r.state === "failed";
  if (r.stopping && !finished) return shown("Stopping", "highlight", CircleStop);
  if (r.interrupted) return shown("Interrupted", "highlight", CircleAlert);
  return RUN.get(r.state) ?? UNKNOWN;
}

const TASK = new Map<string, Shown>([
  ["none", shown("Not started", "neutral", CircleDashed)],
  ["scheduled", shown("Scheduled", "neutral", Clock)],
  ["queued", shown("Queued", "neutral", Clock)],
  ["running", shown("Running", "primary", LoaderCircle)],
  ["success", shown("Success", "success", CircleCheck)],
  ["failed", shown("Failed", "destructive", CircleX)],
  ["skipped", shown("Skipped", "inactive", SkipForward)],
  ["upstream_failed", shown("Upstream failed", "highlight", CircleArrowUp)],
  ["up_for_retry", shown("Up for retry", "highlight", RotateCw)],
  ["up_for_reschedule", shown("Waiting to look again", "neutral", Clock)],
  ["deferred", shown("Deferred", "neutral", CirclePause)],
  ["restarting", shown("Restarting", "primary", RotateCw)],
  ["removed", shown("Removed", "inactive", Ban)],
  ["awaiting_input", shown("Awaiting input", "highlight", CirclePause)],
  ["unknown", UNKNOWN],
]);

export function taskState(s: string | null): Shown {
  return TASK.get(s ?? "none") ?? UNKNOWN;
}

export const GRID_LETTER: Record<string, AirflowTaskState> = {
  n: "none", c: "scheduled", q: "queued", r: "running", s: "success", f: "failed", k: "skipped",
  u: "upstream_failed", t: "up_for_retry", e: "up_for_reschedule", d: "deferred", x: "restarting",
  m: "removed", w: "awaiting_input", "?": "unknown",
};

export function taskType(t: { kind: AirflowTaskKind; operator: string | null }): string {
  if (t.kind === "dbt_model") return "dbt model";
  if (t.kind === "dbt_test") return "dbt tests";
  return t.operator ?? "Unknown";
}
