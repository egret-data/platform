import type { DbtGateWaitingOn, DbtMergeGate, DbtRequirementStatus, DbtReviewNotCounted, DbtReviewVerdict } from "@/api/generated/model";
import type { StatusTone } from "@/components/ui/status-badge";

/** Words and tones of one merge requirement. `unmet` is "needs someone to act", `blocked` is "cannot proceed until something else changes". */
export const REQ_LABEL: Record<DbtRequirementStatus, string> = {
  met: "Met",
  unmet: "Not met",
  pending: "Waiting",
  blocked: "Blocked",
  skipped: "Skipped",
};

export const REQ_TONE: Record<DbtRequirementStatus, StatusTone> = {
  met: "success",
  unmet: "highlight",
  pending: "primary",
  blocked: "destructive",
  skipped: "inactive",
};

export const VERDICT_LABEL: Record<DbtReviewVerdict, string> = {
  approve: "Approved",
  request_changes: "Asked for changes",
  comment: "Commented",
};

export const VERDICT_TONE: Record<DbtReviewVerdict, StatusTone> = {
  approve: "success",
  request_changes: "destructive",
  comment: "neutral",
};

/** Why a review that was submitted does not count toward the gate, in a sentence. */
export const NOT_COUNTED_TEXT: Record<DbtReviewNotCounted, string> = {
  stale: "Not counted: new commits were pushed after this review.",
  author: "Not counted: the author cannot approve their own change.",
  missing_permission: "Not counted: this person lacks the dbt:review permission.",
  unmapped_login: "Not counted: this GitHub login is not linked to an Egret user. An admin can link it.",
  dismissed: "Not counted: dismissed.",
};

const RAW_USER = /^user:/i;
const UUID = /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi;

/** The id behind an unresolved owner, for a tooltip. */
export function waitingId(w: DbtGateWaitingOn): string | null {
  return !w.user && w.group && RAW_USER.test(w.group) ? w.group.replace(RAW_USER, "") : null;
}

/** An owner as the policy writes it (`group:x`, `role:x`, `user:<uuid>`) in words; a user id is never shown. */
export function ownerLabel(o: string): string {
  if (RAW_USER.test(o)) return "Unknown user";
  return o.replace(/^(role|group):/, (_, k: string) => `${k} `);
}

/** A requirement sentence from the server with any raw `user:<uuid>` or bare uuid replaced by "an unknown user". */
export function scrubIds(text: string): string {
  return text.replace(/user:[0-9a-f-]{36}/gi, "an unknown user").replace(UUID, "an unknown user");
}

/** `finance-data` for a group, `admin` for a role, a person's name for a user. */
export function waitingText(w: DbtGateWaitingOn): string {
  if (w.user) return w.user.display_name;
  if (w.group && RAW_USER.test(w.group)) return "Unknown user";
  if (w.group) return `${w.group} (group)`;
  if (w.role) return `${w.role} (role)`;
  return "Someone";
}

/** Requirements that stop the merge: everything not met and not skipped. */
export function openRequirements(gate: Pick<DbtMergeGate, "requirements">) {
  return gate.requirements.filter((r) => r.status !== "met" && r.status !== "skipped");
}

/** "3 of 7 rules met" counts the skipped ones out. */
export function gateProgress(gate: Pick<DbtMergeGate, "requirements">): { met: number; total: number } {
  const counted = gate.requirements.filter((r) => r.status !== "skipped");
  return { met: counted.filter((r) => r.status === "met").length, total: counted.length };
}

export const shortSha = (sha: string | null | undefined) => (sha ? sha.slice(0, 7) : "");

/** The project page opened on one of its tabs. */
export const projectTabPath = (ws: string, projectId: string, tab: string) => `/pipelines/${ws}/projects/${projectId}?tab=${tab}`;

/** The one line that says the state of a pull request's merge, on the merge box and above the tabs. */
export function gateHeadline(cr: { status: string }, gate: { can_merge: boolean; next_step?: { text: string } | null }): string {
  if (cr.status === "merged") return "Merged";
  if (cr.status === "closed") return "Closed, not merged";
  return gate.can_merge ? "Ready to merge" : (gate.next_step?.text ?? "Not ready to merge");
}

/** The green button of a pull request (Merge, Review changes). */
export const GREEN_BUTTON = "bg-success-solid text-success-foreground hover:bg-success-solid-hover";
