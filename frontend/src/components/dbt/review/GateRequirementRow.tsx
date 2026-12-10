import type { ReactNode } from "react";
import { StatusBadge } from "@/components/ui/status-badge";
import type { DbtGateRequirement } from "@/api/generated/model";
import { REQ_LABEL, REQ_TONE, scrubIds, waitingId, waitingText } from "@/components/dbt/review/reviewStatus";

/**
 * One rule of a gate: title, state, the server's sentence, progress and who it waits on. The merge gate
 * and the deploy gate share it, so both read the same. `action` is the fix button, if the caller has one.
 */
export function GateRequirementRow({ r, hideFixText, action }: { r: DbtGateRequirement; hideFixText?: boolean; action?: ReactNode }) {
  return (
    <li className="flex flex-col gap-2 p-4 sm:flex-row sm:items-start sm:justify-between" data-testid={`req-${r.id}`}>
      <div className="min-w-0 space-y-1">
        <p className="flex flex-wrap items-center gap-2 text-sm font-medium">
          {r.title}
          <StatusBadge tone={REQ_TONE[r.status]}>{REQ_LABEL[r.status]}</StatusBadge>
        </p>
        <p className="text-sm text-muted-foreground">{scrubIds(r.summary)}</p>
        {r.evidence.need != null && r.evidence.have != null ? (
          <div className="flex items-center gap-2" aria-hidden="true">
            <div className="h-1.5 w-24 overflow-hidden rounded-full bg-muted">
              <div className="h-full bg-primary" style={{ width: `${Math.min(100, Math.round((r.evidence.have / Math.max(1, r.evidence.need)) * 100))}%` }} />
            </div>
            <span className="text-xs tabular-nums text-muted-foreground">
              {r.evidence.have}/{r.evidence.need}
            </span>
          </div>
        ) : null}
        {r.waiting_on.length > 0 && r.status !== "met" ? (
          <p className="text-xs text-muted-foreground" data-testid={`waiting-${r.id}`}>
            Waiting on{" "}
            {r.waiting_on.map((w, i) => (
              <span key={i} title={waitingId(w) ? `User id ${waitingId(w)}` : undefined}>
                {i > 0 ? ", " : ""}
                {waitingText(w)}
              </span>
            ))}
          </p>
        ) : null}
        {r.fix && r.status !== "met" && !hideFixText ? <p className="text-sm">{r.fix.text}</p> : null}
      </div>
      {action ? <div className="shrink-0">{action}</div> : null}
    </li>
  );
}
