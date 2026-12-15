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

/** One line of the secret editor: the variable the run sees and the NAME of a workspace secret (never its value). */
export interface SecretRow {
  name: string;
  secret: string;
}

export const MAX_SECRET_ENV = 20;

/** The reason a secret variable name is refused, or null. Mirrors the server: `^[A-Z][A-Z0-9_]{0,63}$`, no `DBT_ENV_SECRET_` prefix. */
export function secretVarProblem(raw: string): string | null {
  const name = raw.trim();
  if (!name) return null;
  if (name.startsWith("DBT_ENV_SECRET_")) return "Leave out DBT_ENV_SECRET_: dbt adds it for you.";
  if (!/^[A-Z][A-Z0-9_]{0,63}$/.test(name)) return "Use capital letters, digits and _, starting with a letter, up to 64 characters.";
  return null;
}

export function toSecretRows(m: Record<string, string> | null | undefined): SecretRow[] {
  return Object.entries(m ?? {}).map(([name, secret]) => ({ name, secret }));
}

/** Rows to the request map; blank rows are dropped. Returns an error text for a bad, duplicate or unfinished line. */
export function fromSecretRows(rows: SecretRow[]): { map: Record<string, string>; error: string | null } {
  const map: Record<string, string> = {};
  for (const r of rows) {
    const name = r.name.trim();
    if (!name && !r.secret) continue;
    if (!name) return { map, error: "A secret variable needs a name." };
    const problem = secretVarProblem(name);
    if (problem) return { map, error: `${name}: ${problem}` };
    if (!r.secret) return { map, error: `${name}: choose a secret.` };
    if (name in map) return { map, error: `${name} is listed twice.` };
    map[name] = r.secret;
  }
  if (Object.keys(map).length > MAX_SECRET_ENV) return { map, error: `An environment can bind up to ${MAX_SECRET_ENV} secrets.` };
  return { map, error: null };
}
