import type {
  DbtDeploymentDto,
  DbtDeploymentStatus,
  DbtEnvironmentDto,
  DbtInboxKind,
  DbtPromotionPolicy,
  DbtReleaseDto,
} from "@/api/generated/model";
import dayjs from "dayjs";
import type { StatusTone } from "@/components/ui/status-badge";

export const DEPLOYMENT_STATUS_LABEL: Record<DbtDeploymentStatus, string> = {
  pending_approval: "Waiting for approval",
  approved: "Approved",
  deploying: "Deploying",
  active: "Active",
  failed: "Failed",
  rejected: "Rejected",
  cancelled: "Cancelled",
  superseded: "Superseded",
};

export const DEPLOYMENT_STATUS_TONE: Record<DbtDeploymentStatus, StatusTone> = {
  pending_approval: "highlight",
  approved: "primary",
  deploying: "primary",
  active: "success",
  failed: "destructive",
  rejected: "destructive",
  cancelled: "inactive",
  superseded: "neutral",
};

export const DEPLOYMENT_STATUSES = Object.keys(DEPLOYMENT_STATUS_LABEL) as DbtDeploymentStatus[];

/** A deployment that still blocks the next one (the server allows one per environment). */
export const isOpenDeployment = (s: DbtDeploymentStatus) => s === "pending_approval" || s === "approved" || s === "deploying";

// Approve, Reject and Cancel are offered by the deployment's own `viewer_can`: the server knows the
// permission, self-approval and authorship rules, so the client never works them out again.

export const INBOX_KIND_LABEL: Record<DbtInboxKind, string> = {
  deployment_approval: "Deployment approval",
  failed_run: "Failed run",
  change_request: "Pull request",
  pipeline_failed: "Pipeline failed",
  backfill_failed: "Backfill failed",
  backfill_approval: "Backfill approval",
  freshness_late: "Freshness late",
  plan_notice: "Mention or assignment",
};

/** `r43`, or a short id when the release is not in the loaded page. */
export function releaseLabel(releases: readonly DbtReleaseDto[], id: string | null | undefined): string {
  if (!id) return "—";
  return releases.find((r) => r.id === id)?.label ?? id.slice(0, 8);
}

/** The newest deployment of each environment; the list arrives newest first. */
export function latestByEnvironment(deployments: readonly DbtDeploymentDto[]): Map<string, DbtDeploymentDto> {
  const out = new Map<string, DbtDeploymentDto>();
  for (const d of deployments) if (!out.has(d.environment_id)) out.set(d.environment_id, d);
  return out;
}

/** One line for the Policy column: `Manual, 2 approvals`, `Automatic from staging`. */
export function policySummary(p: DbtPromotionPolicy, envs: readonly DbtEnvironmentDto[]): string {
  const from = envs.find((e) => e.id === p.source_env)?.name;
  const parts: string[] = [];
  if (p.mode === "auto") parts.push(from ? `Automatic from ${from}` : "Automatic");
  else parts.push("Manual");
  if (p.required_approvals > 0) parts.push(`${p.required_approvals} ${p.required_approvals === 1 ? "approval" : "approvals"}`);
  if (p.freeze_windows.length > 0) parts.push(`${p.freeze_windows.length} freeze ${p.freeze_windows.length === 1 ? "window" : "windows"}`);
  return parts.join(", ");
}

/** A run of an environment with no pinned release executes the branch head. */
export const RUNNING_HEAD = "Running HEAD";
export const RUNNING_HEAD_HINT = "No release is pinned: runs use the latest commit of the branch.";

/**
 * The page of one commit on the project's Git host, or null when the URL is not a host we know
 * how to link (GitHub, GitLab and Bitbucket style `…/commit/<sha>`); never a guess.
 */
export function commitUrl(repoUrl: string | null | undefined, sha: string): string | null {
  if (!repoUrl) return null;
  const ssh = /^git@([^:]+):(.+?)(?:\.git)?\/?$/.exec(repoUrl.trim());
  const base = ssh ? `https://${ssh[1]}/${ssh[2]}` : repoUrl.trim().replace(/\.git\/?$/, "").replace(/\/$/, "");
  let url: URL;
  try {
    url = new URL(base);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;
  url.username = "";
  url.password = "";
  const path = url.hostname.includes("bitbucket") ? "commits" : "commit";
  return `${url.origin}${url.pathname.replace(/\/$/, "")}/${path}/${sha}`;
}

/** An id cut to its first eight characters: only a fallback for something the page cannot name. */
export const shortUser = (id: string) => id.slice(0, 8);

/** A person by name; the short id only when the server sent no name. */
export const personName = (ref: { display_name?: string | null } | null | undefined, id?: string | null) =>
  ref?.display_name?.trim() || (id ? shortUser(id) : "someone");

/** Inbox statuses of change requests: the CI went red, or someone else ended the request. */
const INBOX_ONLY_STATUS: Record<string, string> = {
  ci_failed: "CI failed",
  ci_errored: "CI could not run",
  merged: "Merged by someone else",
  closed: "Closed by someone else",
};

/** "Waiting for approval", never `pending_approval`; a status we do not know is humanized, not hidden. */
export function statusLabel(status: string, kind?: string): string {
  // A late source says how late: "Late (warn)" / "Late (error)", the words the Health page uses.
  if (kind === "freshness_late" && (status === "warn" || status === "error")) return status === "warn" ? "Late (warn)" : "Late (error)";
  const known = INBOX_ONLY_STATUS[status] ?? (DEPLOYMENT_STATUS_LABEL as Record<string, string>)[status];
  if (known) return known;
  const words = status.replace(/_/g, " ").trim();
  return words ? words.charAt(0).toUpperCase() + words.slice(1) : "—";
}

/** `Activates at Dec 8, 15:30 (in 23 minutes)`; a time already past reads "Activates any moment now". */
export function activatesText(iso: string, now: number = Date.now()): string {
  const at = dayjs(iso);
  if (at.valueOf() <= now) return "Activates any moment now";
  return `Activates at ${at.format("MMM D, HH:mm")} (${at.from(dayjs(now))})`;
}

/** Status for a list cell: an approved deployment says when it goes live. */
export function statusDetail(d: Pick<DbtDeploymentDto, "status" | "activates_at">): string | null {
  return d.status === "approved" && d.activates_at ? activatesText(d.activates_at) : null;
}

/** Deployments of one environment that a rollback would cancel. */
export const waitingDeployments = (deployments: readonly DbtDeploymentDto[], envId: string) =>
  deployments.filter((d) => d.environment_id === envId && (d.status === "pending_approval" || d.status === "approved"));

/** The approvals still missing, never below zero. */
export const approvalsMissing = (required: number, decisions: readonly { decision: string }[]) =>
  Math.max(0, required - decisions.filter((a) => a.decision === "approve").length);

/** Promotion mode, approvals, wait and freeze windows in full sentences, one per line. */
export function policyLines(p: DbtPromotionPolicy, envs: readonly DbtEnvironmentDto[]): string[] {
  const from = envs.find((e) => e.id === p.source_env)?.name;
  const lines = [p.mode === "auto" ? `Promoted automatically${from ? ` from ${from}` : ""}.` : "Someone deploys a release by hand."];
  lines.push(p.required_approvals > 0 ? `Needs ${p.required_approvals} ${p.required_approvals === 1 ? "approval" : "approvals"}.` : "Needs no approval.");
  if (p.wait_minutes > 0) lines.push(`Waits ${p.wait_minutes} min after approval.`);
  for (const w of p.freeze_windows) lines.push(`Frozen for ${w.duration_minutes} min from ${w.cron} (${w.tz}).`);
  return lines;
}
