import { baseName } from "./fileTree";

/** `models/staging/stg_orders.sql` → `stg_orders`. Anything that is not a `.sql` file has no model name. */
export function modelNameFromPath(path: string): string | null {
  const base = baseName(path);
  return base.toLowerCase().endsWith(".sql") ? base.slice(0, -4) : null;
}

/** Whether `path` is in a folder dbt treats as models (`models/…`, at any depth in the project). */
export function isModelPath(path: string): boolean {
  return /(^|\/)models\//.test(path) && modelNameFromPath(path) !== null;
}

/** What "Copy as ref" puts on the clipboard: `{{ ref('stg_orders') }}`. Null for a file that is not a model. */
export function refFor(path: string): string | null {
  if (!isModelPath(path)) return null;
  const name = modelNameFromPath(path);
  return name ? `{{ ref('${name}') }}` : null;
}

export type BuildScope = "this" | "upstream" | "downstream" | "all";

/** The `--select` for Build ▾: the model alone, with its parents, with its children, or no selector. */
export function selectorFor(scope: BuildScope, path: string | null): string | undefined {
  if (scope === "all") return undefined;
  const name = path ? modelNameFromPath(path) : null;
  if (!name) return undefined;
  if (scope === "upstream") return `+${name}`;
  if (scope === "downstream") return `${name}+`;
  return name;
}
