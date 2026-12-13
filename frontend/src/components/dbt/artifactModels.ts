/**
 * Read models for the run artifacts the docs and results viewers show. Pure and defensive: an
 * artifact is JSON written by dbt, so every field may be missing and nothing is trusted as markup.
 */

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj => (v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {});
const str = (v: unknown): string => (typeof v === "string" ? v : "");
const strs = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);

export const DOC_KINDS = ["model", "seed", "snapshot", "source"] as const;
export type DocKind = (typeof DOC_KINDS)[number];

export interface DocColumn {
  name: string;
  type: string;
  description: string;
}
export interface DocNode {
  id: string;
  kind: DocKind;
  name: string;
  /** `source_name.table` for a source, else the node name. */
  label: string;
  pkg: string;
  description: string;
  path: string;
  schema: string;
  materialized: string;
  tags: string[];
  dependsOn: string[];
  columns: DocColumn[];
}

/** Models, seeds, snapshots and sources of a manifest, with column types joined from the catalog. */
export function buildDocs(manifestRaw: unknown, catalogRaw: unknown): DocNode[] {
  const manifest = obj(manifestRaw);
  const catalog = obj(catalogRaw);
  const catalogCols = (id: string): Obj => {
    const c = obj(obj(catalog.nodes)[id] ?? obj(catalog.sources)[id]);
    return obj(c.columns);
  };
  const out: DocNode[] = [];
  for (const section of ["nodes", "sources"] as const) {
    for (const [id, raw] of Object.entries(obj(manifest[section]))) {
      const n = obj(raw);
      const kind = str(n.resource_type) as DocKind;
      if (!DOC_KINDS.includes(kind)) continue;
      const cat = catalogCols(id);
      const declared = obj(n.columns);
      const names = [...new Set([...Object.keys(cat), ...Object.keys(declared)])];
      const columns = names
        .map((name) => {
          const c = obj(cat[name] ?? cat[name.toUpperCase()] ?? cat[name.toLowerCase()]);
          const d = obj(declared[name]);
          return { name, type: str(c.type) || str(d.data_type), description: str(d.description), index: Number(c.index ?? 1e6) };
        })
        .sort((a, b) => a.index - b.index || a.name.localeCompare(b.name))
        .map(({ index: _i, ...c }) => c);
      const name = str(n.name);
      out.push({
        id,
        kind,
        name,
        label: kind === "source" && n.source_name ? `${str(n.source_name)}.${name}` : name,
        pkg: str(n.package_name),
        description: str(n.description),
        path: str(n.original_file_path),
        schema: str(n.schema),
        materialized: str(obj(n.config).materialized),
        tags: strs(n.tags),
        dependsOn: strs(obj(n.depends_on).nodes),
        columns,
      });
    }
  }
  return out.sort((a, b) => a.kind.localeCompare(b.kind) || a.label.localeCompare(b.label));
}

export interface ResultRow {
  id: string;
  status: string;
  /** Seconds, or null when dbt did not report it. */
  seconds: number | null;
  rows: number | null;
  message: string;
}

/** Statuses that need a look, worst first. */
const ORDER = ["error", "fail", "runtime error", "warn", "skipped", "success", "pass"];
const rank = (s: string) => {
  const i = ORDER.indexOf(s.toLowerCase());
  return i < 0 ? ORDER.length : i;
};
export const isBadStatus = (s: string) => rank(s) <= 3;

/** `run_results.json` as table rows: failing first, then by name. */
export function buildResults(raw: unknown): { rows: ResultRow[]; seconds: number | null } {
  const doc = obj(raw);
  const results = Array.isArray(doc.results) ? doc.results : [];
  const rows = results.map((r): ResultRow => {
    const o = obj(r);
    const rowsAffected = obj(o.adapter_response).rows_affected;
    return {
      id: str(o.unique_id),
      status: str(o.status),
      seconds: typeof o.execution_time === "number" ? o.execution_time : null,
      rows: typeof rowsAffected === "number" && rowsAffected >= 0 ? rowsAffected : null, // dbt reports -1 when the adapter does not know
      message: str(o.message),
    };
  });
  rows.sort((a, b) => rank(a.status) - rank(b.status) || a.id.localeCompare(b.id));
  return { rows, seconds: typeof doc.elapsed_time === "number" ? doc.elapsed_time : null };
}
