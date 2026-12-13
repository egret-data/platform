import type { DbtCiNoBaseline, DbtCiSettings } from "@/api/generated/model";

/** One `--vars` row of the form. */
export interface CiVarRow {
  name: string;
  value: string;
}

/** The value of the defer select when no environment is named: the server then uses production. */
export const DEFER_DEFAULT = "__default__";

export interface CiForm {
  environment: string;
  defer: string;
  noBaseline: DbtCiNoBaseline;
  vars: CiVarRow[];
  maxConcurrent: string;
  staleDays: string;
}

export const NONE = "__none__";
export const MAX_CONCURRENT = { min: 1, max: 10 } as const;
export const STALE_DAYS = { min: 1, max: 365 } as const;

export function toForm(s: DbtCiSettings): CiForm {
  return {
    environment: s.environment_id ?? NONE,
    defer: s.defer_environment_id ?? DEFER_DEFAULT,
    noBaseline: s.no_baseline,
    vars: Object.entries(s.vars ?? {}).map(([name, value]) => ({ name, value })),
    maxConcurrent: String(s.max_concurrent),
    staleDays: String(s.stale_days),
  };
}

const whole = (raw: string, lo: number, hi: number, label: string): string | null => {
  if (!/^\d+$/.test(raw.trim())) return `${label} must be a whole number from ${lo} to ${hi}.`;
  const n = Number(raw);
  return n < lo || n > hi ? `${label} must be a whole number from ${lo} to ${hi}.` : null;
};

export interface CiProblems {
  maxConcurrent: string | null;
  staleDays: string | null;
  vars: string | null;
}

export function problemsOf(f: CiForm): CiProblems {
  const seen = new Set<string>();
  let vars: string | null = null;
  for (const r of f.vars) {
    const name = r.name.trim();
    if (!name && !r.value) continue;
    if (!name) {
      vars = "A variable needs a name.";
      break;
    }
    if (seen.has(name)) {
      vars = `${name} is listed twice.`;
      break;
    }
    seen.add(name);
  }
  return {
    maxConcurrent: whole(f.maxConcurrent, MAX_CONCURRENT.min, MAX_CONCURRENT.max, "Concurrent runs"),
    staleDays: whole(f.staleDays, STALE_DAYS.min, STALE_DAYS.max, "Idle days"),
    vars,
  };
}

export const hasProblem = (p: CiProblems) => !!(p.maxConcurrent || p.staleDays || p.vars);

/** The PUT body. `PUT` replaces every field, so the form always sends all of them. */
export function toSettings(f: CiForm): DbtCiSettings {
  const vars: Record<string, string> = {};
  for (const r of f.vars) {
    const name = r.name.trim();
    if (name) vars[name] = r.value;
  }
  return {
    environment_id: f.environment === NONE ? null : f.environment,
    defer_environment_id: f.defer === DEFER_DEFAULT ? null : f.defer,
    no_baseline: f.noBaseline,
    vars,
    max_concurrent: Number(f.maxConcurrent),
    stale_days: Number(f.staleDays),
  };
}

export const sameForm = (a: CiForm, b: CiForm) => JSON.stringify(toSettings(a)) === JSON.stringify(toSettings(b));

/** Where "Open CI settings" goes. */
export const ciSettingsPath = (ws: string, projectId: string) => `/pipelines/${ws}/projects/${projectId}?tab=ci`;
