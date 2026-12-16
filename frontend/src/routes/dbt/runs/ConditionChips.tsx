import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import type { DbtConditionStatus } from "@/api/generated/model";

/** A missing leaf is only a failure once its step ended failed or timed out; while it waits it is neutral. */
const missingTone = (stepStatus?: string): StatusTone =>
  stepStatus === "timed_out" || stepStatus === "error" ? "destructive" : "neutral";

/**
 * A `wait_asset` step's condition, leaf by leaf: which assets the environment has for the run's
 * partition (`satisfied`) and which it lacks (`missing`). The server sends `condition_status`
 * only for a `wait_asset` with a condition; an older server sends none and this renders nothing.
 */
export function ConditionChips({ status, stepStatus }: { status: DbtConditionStatus; stepStatus?: string }) {
  const groups = [
    { key: "satisfied", label: "Satisfied", names: status.satisfied, tone: "success" as const },
    { key: "missing", label: "Missing", names: status.missing, tone: missingTone(stepStatus) },
  ].filter((g) => g.names.length > 0);
  if (groups.length === 0) return null;
  return (
    <div className="flex flex-wrap items-start gap-x-4 gap-y-2 border-b px-3 py-2" data-testid="condition-status">
      {groups.map((g) => (
        <div
          key={g.key}
          role="group"
          aria-label={`${g.label} assets`}
          data-testid={`condition-${g.key}`}
          className="flex min-w-0 flex-wrap items-center gap-1.5"
        >
          <span className="text-xs font-medium text-muted-foreground">{g.label}</span>
          {g.names.map((name) => (
            <StatusBadge key={name} tone={g.tone} title={name} className="max-w-64 min-w-0">
              <span className="block min-w-0 truncate font-mono">{name}</span>
            </StatusBadge>
          ))}
        </div>
      ))}
    </div>
  );
}
