import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import type { DbtDesignState, DbtPipelineStage } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";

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
  const err = e as { code?: string; message?: string } | null;
  switch (err?.code) {
    case "design_stale": return "Someone else changed this design. Reload to see the latest version, then apply your edit again.";
    case "design_exists": return "A design with this name already exists in the project.";
    case "design_in_use": return "A change request still links this design. Unlink it first.";
    case "design_self_approval": return "You can't approve a design you wrote or submitted.";
    case "design_reason_required": return "Say what needs to change.";
    case "design_bad_state": return "The design is in another state now. Reload and try again.";
    case "design_not_editor": return "Only the author, an owner or a project manager can change this design.";
    case "design_not_found": return "This design no longer exists.";
    case "design_revision_not_found": return "This version of the design does not exist.";
    case "design_project_mismatch": return "This design belongs to another project than the change request.";
    case "design_invalid_name": return "Use 1–63 lowercase letters, digits, hyphens or underscores, starting with a letter or digit.";
    case "design_invalid_title": return "Give the design a title.";
    case "design_deadline_invalid": return "The deadline is not a valid date.";
    case "design_too_many_items": return "Too many owners or pipelines.";
    case "design_owner_invalid": return "An owner is not a member of this workspace.";
    case "design_body_too_large": return "The design is too long. Shorten it.";
    case "design_empty": return "Write the design before you submit it.";
    case "design_comment_empty": return "Write a comment first.";
    case "design_comment_too_long": return "The comment is too long. Shorten it.";
    default: return errorText(e, fallback);
  }
}

/** The lifecycle chip of a pipeline. `designing` reads "In design": a design exists, the pipeline is not live yet. */
export const PIPELINE_STAGE_LABEL: Record<DbtPipelineStage, string> = {
  designing: "In design",
  in_review: "In review",
  deployed: "Deployed",
  failing: "Failing",
};

export const PIPELINE_STAGE_TONE: Record<DbtPipelineStage, StatusTone> = {
  designing: "neutral",
  in_review: "primary",
  deployed: "success",
  failing: "destructive",
};

export function PipelineStageBadge({ stage }: { stage: DbtPipelineStage }) {
  return <StatusBadge tone={PIPELINE_STAGE_TONE[stage]}>{PIPELINE_STAGE_LABEL[stage]}</StatusBadge>;
}
