import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import type { DbtDesignState } from "@/api/designs.contract";

/** The word carries the state, never the colour alone (FE-A11Y-4). `rejected` reads "Changes requested". */
export const DESIGN_STATE_LABEL: Record<DbtDesignState, string> = {
  draft: "Draft",
  in_review: "In review",
  approved: "Approved",
  rejected: "Changes requested",
};

export const DESIGN_STATE_TONE: Record<DbtDesignState, StatusTone> = {
  draft: "neutral",
  in_review: "primary",
  approved: "success",
  rejected: "highlight",
};

export function DesignStateBadge({ state }: { state: DbtDesignState }) {
  return <StatusBadge tone={DESIGN_STATE_TONE[state]}>{DESIGN_STATE_LABEL[state]}</StatusBadge>;
}

export const designPath = (ws: string, projectId: string, name: string) =>
  `/pipelines/${ws}/designs/${encodeURIComponent(projectId)}/${encodeURIComponent(name)}`;

export const NAME_RE = /^[a-z0-9][a-z0-9_-]{0,62}$/;

/** The server's sentence for a design error code, so a toast says what to do (FE-ACTION-3). */
export function designErrorText(e: unknown, fallback: string): string {
  const err = e as { code?: string; message?: string; body?: { details?: Record<string, unknown> } } | null;
  switch (err?.code) {
    case "design_stale": return "Someone else changed this design. Reload to see the latest version, then apply your edit again.";
    case "design_exists": return "A design with this name already exists in the project.";
    case "design_in_use": return "A change request still links this design. Unlink it first.";
    case "design_self_approval": return "You can't approve a design you wrote or submitted.";
    case "design_reason_required": return "Say what needs to change.";
    default: return err?.message?.trim() || fallback;
  }
}
