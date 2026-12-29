/** The commands a job step may run (P3 spec): `dbt` is implied, so a step is `build --select tag:daily`. */
export const STEP_COMMANDS = ["build", "run", "test", "seed", "snapshot", "source freshness", "compile"] as const;
export const MAX_STEPS = 20;
export const MIN_TIMEOUT_MIN = 1;
export const MAX_TIMEOUT_MIN = 1440;

/** Why one step is not accepted, or null. */
export function stepProblem(step: string): string | null {
  const s = step.trim();
  if (!s) return "Empty step.";
  if (/^dbt\s/i.test(s)) return "Write the command without the leading dbt, for example build --select tag:daily.";
  // Docs are a switch on the job, not a step: the server refuses `docs generate` here.
  if (/^docs(\s|$)/i.test(s)) return "Remove this step and turn on Generate docs after the run instead.";
  const ok = STEP_COMMANDS.some((c) => s === c || s.startsWith(`${c} `));
  return ok ? null : `Use one of: ${STEP_COMMANDS.join(", ")}.`;
}

/** One step per line; blank lines are dropped. */
export function parseSteps(text: string): string[] {
  return text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
}

export function stepsProblem(steps: string[]): string | null {
  if (steps.length === 0) return "Add at least one step.";
  if (steps.length > MAX_STEPS) return `A job has at most ${MAX_STEPS} steps.`;
  for (const [i, s] of steps.entries()) {
    const p = stepProblem(s);
    if (p) return `Step ${i + 1}: ${p}`;
  }
  return null;
}

export function timeoutProblem(minutes: number): string | null {
  return Number.isInteger(minutes) && minutes >= MIN_TIMEOUT_MIN && minutes <= MAX_TIMEOUT_MIN
    ? null
    : `Use a whole number of minutes from ${MIN_TIMEOUT_MIN} to ${MAX_TIMEOUT_MIN}.`;
}

/** The server's name rule for an environment. */
export const ENV_NAME_RE = /^[a-z][a-z0-9_]{0,31}$/;


/** Whether a step builds models (and is stopped while safe publish is on). */
export function stepBuildsModels(step: string): boolean {
  return /^(build|run|seed|snapshot)(\s|$)/.test(step.trim());
}

export function stepsBuildModels(steps: string[]): boolean {
  return steps.some(stepBuildsModels);
}

/** The server's one sentence for `wap_build_refused`. */
export const WAP_JOB_REFUSAL =
  "This environment audits dbt data before publishing it, so a run that builds models is stopped here; use Run the current release again or its schedule to refresh its data.";
