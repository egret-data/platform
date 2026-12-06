/**
 * Environment variables of a deployment environment (P3 spec: non-secret only).
 * The server is the real guard; this is the early, readable refusal.
 */
export interface EnvVarRow {
  name: string;
  value: string;
}

const SECRET_SUFFIX = /_(TOKEN|SECRET|PASSWORD)$/i;

/** The reason a variable name is refused, or null. Mirrors the server's rule: `*_TOKEN|*_SECRET|*_PASSWORD` any case, or `EGRET_*`. */
export function envVarNameProblem(raw: string): string | null {
  const name = raw.trim();
  if (!name) return null;
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) {
    return "Use letters, digits and _, starting with a letter or _.";
  }
  if (SECRET_SUFFIX.test(name) || /^EGRET_/i.test(name)) {
    return "Names ending in _TOKEN, _SECRET or _PASSWORD, or starting with EGRET_, are not allowed: secrets do not belong in environment variables.";
  }
  return null;
}

export function toRows(vars: Record<string, string> | null | undefined): EnvVarRow[] {
  return Object.entries(vars ?? {}).map(([name, value]) => ({ name, value }));
}

/** Rows to the request map; blank rows are dropped. Returns an error text for a bad or duplicate name. */
export function fromRows(rows: EnvVarRow[]): { vars: Record<string, string>; error: string | null } {
  const vars: Record<string, string> = {};
  for (const r of rows) {
    const name = r.name.trim();
    if (!name && !r.value) continue;
    if (!name) return { vars, error: "A variable needs a name." };
    const problem = envVarNameProblem(name);
    if (problem) return { vars, error: `${name}: ${problem}` };
    if (name in vars) return { vars, error: `${name} is listed twice.` };
    vars[name] = r.value;
  }
  return { vars, error: null };
}
