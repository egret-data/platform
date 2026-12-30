/** The search text of the pull request list (spec 9.3): what the old addresses and the buttons mean. */
import { terms, toggleTerm } from "@/routes/pipelines/planning/searchTerms";

const STATE_TERM = /^is:(open|closed|merged)$/i;

/** `q` with its open/closed/merged term replaced; `is:draft` stays. */
export function withState(q: string, state: "open" | "closed" | "merged"): string {
  return [`is:${state}`, ...terms(q).filter((t) => !STATE_TERM.test(t))].join(" ");
}

/** Whether a term narrows the list beyond open, closed or merged. */
export const isNarrowed = (q: string) => terms(q).some((t) => !STATE_TERM.test(t));

/**
 * The search an address written before the list had a search box stands for
 * (`?status=`, `?mine=1`, `?branch=`, `?project=`).
 */
export function legacyQuery(params: URLSearchParams, projectName: string | undefined): string {
  const status = params.get("status");
  let q = `is:${status === "closed" || status === "merged" ? status : "open"}`;
  if (params.get("mine") === "1") q = toggleTerm(q, "author", "@me");
  const branch = params.get("branch");
  if (branch) q = toggleTerm(q, "head", branch);
  if (projectName) q = toggleTerm(q, "project", projectName);
  return q;
}
