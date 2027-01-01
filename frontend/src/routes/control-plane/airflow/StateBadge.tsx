import { Loader2 } from "lucide-react";

import type { AirflowPhase } from "@/api/generated/model";
import { StatusBadge } from "@/components/ui/status-badge";
import { isCreating, PHASE_BADGE } from "./airflowTexts";

export function StateBadge({ phase }: { phase: AirflowPhase }) {
  const badge = PHASE_BADGE[phase];
  const busy = isCreating(phase) || phase === "stopping" || phase === "deleting";
  return (
    <StatusBadge tone={badge.tone} icon={busy ? Loader2 : undefined} className={busy ? "motion-safe:[&>svg]:animate-spin" : undefined}>
      {badge.text}
    </StatusBadge>
  );
}
