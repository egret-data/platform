import type {
  DbtDeploymentDto,
  DbtDeploymentStatus,
  DbtEnvironmentDto,
  DbtInboxKind,
  DbtPromotionPolicy,
  DbtReleaseDto,
} from "@/api/generated/model";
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

/** Approve and Reject are offered only while the deployment waits for a decision. */
export const canDecide = (s: DbtDeploymentStatus) => s === "pending_approval";

/** Cancel is offered until the deployment starts. */
export const canCancel = (s: DbtDeploymentStatus) => s === "pending_approval" || s === "approved";

export const INBOX_KIND_LABEL: Record<DbtInboxKind, string> = {
  deployment_approval: "Deployment approval",
  failed_run: "Failed run",
  change_request: "Change request",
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

/** Approvers are known by id only: the first eight characters, enough to tell them apart. */
export const shortUser = (id: string) => id.slice(0, 8);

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
